//! Only render interactive references from an authenticated assistant row.
//! Text inside quoted code and in user messages stays literal.
use super::*;
use gpui_kit_assets::IconName as Glyph;
use source_editor::{Editor, Mode};
use vesper_client_chat::chat::entity_ref::{CcChatEntityRef, cc_chat_entity_ref_extract};
use vesper_client_store::chat_stream::transcript::cs_split_source_list;
use vesper_transport::Method;

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

fn link_button(
    reply: Reply,
    id: String,
    label: &'static str,
    action: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            let _ = reply.owner.update(cx, |ws, cx| {
                if reply.current(ws).is_some() {
                    action(ws, w, cx)
                }
            });
        })
}

pub(super) fn canvas(reply: Reply, id: &str, ws: &Workspace) -> Div {
    let item = reply
        .current(ws)
        .and_then(|d| d.canvases.iter().find(|c| c["id"] == id));
    let title = item
        .map(|c| field(c, "title"))
        .filter(|s| !s.is_empty())
        .unwrap_or("Canvas");
    let mut card = panel()
        .child(style::badge("Canvas", style::BLUE, Glyph::BookOpen))
        .child(title.to_owned());
    if let Some(c) = item {
        card = card.child(muted(format!(
            "{} · Version {}",
            field(c, "kind"),
            c["seq"]
        )));
    }
    let target = id.to_owned();
    card.child(link_button(
        reply,
        format!("canvas-{id}"),
        "Open canvas",
        move |ws, w, cx| {
            if item_present(ws, &target) {
                ws.open_chat_canvas(&target, w, cx)
            } else {
                ws.inspect_chat(false, w, cx)
            }
        },
    ))
}

fn item_present(ws: &Workspace, id: &str) -> bool {
    ws.pages[ws.visible_chat()]
        .canvases
        .iter()
        .any(|v| v["id"] == id)
}

// Window-local element state is keyed by the message and target. A stale read
// cannot redirect a later message, and no arbitrary URL receives credentials.
pub(super) fn metadata(path: String, reply: &Reply, w: &mut Window, cx: &mut App) -> Value {
    lookup(path, reply, 0, w, cx)
}

pub(super) fn lookup(
    path: String,
    reply: &Reply,
    attempt: usize,
    w: &mut Window,
    cx: &mut App,
) -> Value {
    let Some(client) = reply
        .owner
        .upgrade()
        .and_then(|o| o.read(cx).client.clone())
    else {
        return Value::Null;
    };
    let mut hash = DefaultHasher::new();
    (reply, &path, attempt).hash(&mut hash);
    let state = w.use_keyed_state(("chat-reference", hash.finish() as usize), cx, |w, cx| {
        let page = path.starts_with("/api/v1/wiki/page?");
        let rx = client.request(Method::GET, path, None);
        cx.spawn_in(w, async move |this, cx| {
            let mut data = rx
                .recv()
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_else(|| serde_json::json!({"unavailable":true}));
            // Retain only the card metadata, never an entire Knowledge document.
            if page && let Some(map) = data.as_object_mut() {
                map.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "title" | "updated_at" | "path" | "id" | "unavailable"
                    )
                });
            }
            let _ = this.update_in(cx, |state, w, cx| {
                *state = data;
                cx.notify();
                w.refresh()
            });
        })
        .detach();
        Value::Null
    });
    state.read(cx).clone()
}

pub(super) fn pdf(reply: Reply, id: &str, w: &mut Window, cx: &mut App) -> Div {
    let v = metadata(format!("/api/v1/library/{id}"), &reply, w, cx);
    let info = if v["id"] == id { &v } else { &Value::Null };
    let title = ["title", "filename"]
        .into_iter()
        .map(|k| field(info, k))
        .find(|s| !s.is_empty())
        .unwrap_or("PDF document")
        .to_owned();
    let library = format!("/library/{id}");
    let target = id.to_string();
    let client = reply
        .owner
        .upgrade()
        .and_then(|ws| ws.read(cx).client.clone());
    let name = title.clone();
    let links = panel()
        .child(style::badge("PDF", style::RED, Glyph::BookOpen))
        .children(
            info["size_bytes"]
                .as_u64()
                .map(|n| muted(format!("{:.1} KB", n as f64 / 1024.))),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(link_button(
                    reply.clone(),
                    format!("pdf-{id}"),
                    "Open PDF",
                    move |ws, w, cx| ws.open_pdf_reader(target.clone(), true, title.clone(), w, cx),
                ))
                .child(link_button(
                    reply,
                    format!("library-{id}"),
                    "View in Library",
                    move |ws, w, cx| ws.hub_open(&library, w, cx),
                )),
        );
    if let Some(client) = client {
        div().w_full().child(viewer::files::Files {
            entries: vec![(name, viewer::files::File::Pdf(client, id.to_string(), true))],
            remove: vec![],
            inline: Some(links),
        })
    } else {
        links.child(name)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Destination {
    Page(String),
    Web(String),
    Local(String),
}
impl Destination {
    fn kind(&self) -> &str {
        match self {
            Self::Web(_) => "web",
            Self::Page(_) => "page",
            Self::Local(path) => path.split('/').nth(1).unwrap_or("page"),
        }
    }
}

struct Reference {
    number: Option<i64>,
    title: String,
    to: Destination,
}

fn collect(text: &mut String, citations: &[Value]) -> Vec<Reference> {
    let mut refs = vec![];
    if text.contains("[[") || text.contains("](") || text.contains("http") {
        let split = cs_split_source_list(text.clone());
        // Leave the original list intact if a link can't become a safe chip.
        if split
            .sources
            .iter()
            .all(|s| s.ref_name.is_some() || safe_link(&s.url))
        {
            *text = split.body;
        }
        for CcChatEntityRef::Page { ref_path } in cc_chat_entity_ref_extract(text.clone()) {
            refs.push(Reference {
                number: None,
                title: ref_path.clone(),
                to: Destination::Page(ref_path),
            });
        }
        for source in split.sources {
            let to = if safe_link(&source.url) {
                Destination::Web(source.url)
            } else if let Some(name) = source.ref_name {
                Destination::Page(name)
            } else {
                continue;
            };
            refs.push(Reference {
                number: source.number,
                title: source.title,
                to,
            });
        }
    }
    for c in citations {
        let target = &c["target"];
        let href = field(target, "href");
        let path = field(c, "path");
        let to = if safe_link(href) {
            Destination::Web(href.into())
        } else if !path.is_empty() {
            Destination::Page(path.into())
        } else if ["/wiki/", "/knowledge/", "/library/", "/chats/", "/tickets/"]
            .iter()
            .any(|s| href.starts_with(s))
        {
            Destination::Local(href.into())
        } else {
            continue;
        };
        let title = [field(c, "title"), field(target, "title"), path, href]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("Source");
        refs.push(Reference {
            number: c["number"].as_i64(),
            title: title.to_owned(),
            to,
        });
    }
    refs.sort_by_key(|r| r.number.is_none());
    let mut unique = Vec::new();
    for r in refs {
        if !unique
            .iter()
            .any(|o: &Reference| o.to == r.to && (r.number.is_none() || o.number == r.number))
        {
            unique.push(r)
        }
    }
    unique
}

fn page_details(link: &Value, page: &Value) -> (String, String) {
    use vesper_client_chat::chat::entity_ref::cc_chat_entity_ref_folder_path;
    let mut title = field(link, "title");
    let mut path = field(link, "path");
    let mut edited = None;
    if !field(link, "id").is_empty() && page["id"] == link["id"] {
        if !field(page, "title").is_empty() {
            title = field(page, "title");
        }
        if !field(page, "path").is_empty() {
            path = field(page, "path");
        }
        if let Some(raw) = page["updated_at"].as_str().filter(|s| !s.is_empty()) {
            edited = Some(format!("edited {}", knowledge::when_written(raw)));
        }
    }
    let folder = cc_chat_entity_ref_folder_path(Some(path.to_owned()));
    (
        title.into(),
        folder
            .into_iter()
            .chain(edited)
            .collect::<Vec<_>>()
            .join(" · "),
    )
}

fn escaped_wiki_label(label: &str) -> String {
    let mut escaped = String::with_capacity(label.len());
    for c in label.chars() {
        if c.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// Rewrites `[[target]]` / `[[target|label]]` outside code spans and fences
/// into `[label](wikilink:...)` links so brackets disappear and links open the
/// target Knowledge page, matching Knowledge preview rendering.
pub(super) fn linkify_wiki_links(md: &str) -> String {
    use vesper_client_knowledge::editor::{
        markdown_source::encode_uri_component,
        syntax::{self, SyntaxKind},
        utf16,
    };
    if !md.contains("[[") {
        return md.to_owned();
    }
    let mut rendered = String::with_capacity(md.len());
    let (mut start, mut unit) = (0usize, 0usize);
    for token in syntax::scan(md) {
        let SyntaxKind::WikiLink { target } = token.kind else {
            continue;
        };
        if token.range.location < unit {
            continue;
        }
        let offset = start + utf16::utf16_to_byte(&md[start..], token.range.location - unit);
        let end = offset + target.raw.len();
        if md.get(offset..end) != Some(target.raw.as_str()) {
            continue;
        }
        rendered.push_str(&md[start..offset]);
        let label = escaped_wiki_label(&target.display_label(None));
        rendered.push_str(&format!(
            "[{label}](wikilink:{})",
            encode_uri_component(&target.ref_str)
                .replace('(', "%28")
                .replace(')', "%29")
        ));
        start = end;
        unit = token.range.end();
    }
    if start == 0 {
        return md.to_owned();
    }
    rendered.push_str(&md[start..]);
    rendered
}

pub(super) fn decode_wiki_link(
    url: &str,
) -> Option<vesper_client_knowledge::editor::syntax::WikiTarget> {
    use vesper_client_knowledge::editor::{markdown_source::percent_decode, syntax};
    let raw = url.strip_prefix("wikilink:")?;
    syntax::parse_wiki_target(&format!("[[{}]]", percent_decode(raw)?))
}

pub(super) fn strip(
    text: &mut String,
    id: usize,
    streaming: bool,
    w: &mut Window,
    cx: &mut App,
) -> Option<(Option<Div>, Entity<Option<i64>>)> {
    if streaming {
        let horizon = vesper_client_store::chat_stream::transcript::cs_split_streaming_source_list(
            text.clone(),
        );
        if !horizon.in_sources_horizon {
            return None;
        }
        *text = horizon.body;
        let refs: Vec<Reference> = horizon
            .sources
            .into_iter()
            .filter_map(|s| {
                let to = if safe_link(&s.url) {
                    Destination::Web(s.url)
                } else if let Some(name) = s.ref_name {
                    Destination::Page(name)
                } else {
                    return None;
                };
                Some(Reference {
                    number: s.number,
                    title: s.title,
                    to,
                })
            })
            .collect();
        let count = refs.len();
        let label = if count == 0 {
            "Linking sources…".to_owned()
        } else {
            format!("Linking sources · {count}")
        };
        let badges: Vec<Glyph> = if refs.is_empty() {
            vec![bubble::identity("web").0]
        } else {
            refs.iter()
                .take(3)
                .map(|r| bubble::identity(r.to.kind()).0)
                .collect()
        };
        let numbers = refs.iter().map(|r| r.number).collect();
        let preview = w.use_keyed_state(format!("citation-stream-{id}"), cx, |_, _| None::<i64>);
        let titles: Vec<(Option<i64>, String)> =
            refs.into_iter().map(|r| (r.number, r.title)).collect();
        return Some((
            Some(div().my_1().flex().items_start().child(bubble::Sources {
                citation: Some(preview.clone()),
                id: format!("sources-stream-{id}"),
                count,
                numbers,
                title: "Sources",
                label: Some(label),
                inline: false,
                still: cx.reduce_motion(),
                badges,
                rows: move |_, _, _| {
                    let mut list = div();
                    for (num, title) in titles {
                        let prefix = num.map(|n| format!("[{n}] ")).unwrap_or_default();
                        list = list.child(muted(format!("{prefix}{title}")));
                    }
                    list
                },
            })),
            preview,
        ));
    }
    let reply = Reply::for_body(id, text, w, cx)?;
    let owner = reply.owner.upgrade()?;
    let ws = owner.read(cx);
    let d = reply.current(ws)?;
    let meta = d.meta.get(id).unwrap_or(&Value::Null);
    let refs = collect(
        text,
        meta["citations"].as_array().map_or(&[], Vec::as_slice),
    );
    let linked_wiki = linkify_wiki_links(text);
    let has_wiki = linked_wiki != *text;
    if has_wiki {
        *text = linked_wiki;
    }
    if refs.is_empty() && !has_wiki {
        return None;
    }
    let still = ws.hub.appearance.still;
    let preview = w.use_keyed_state(
        format!(
            "citation-{id}-{}",
            reply.message.as_deref().unwrap_or_default()
        ),
        cx,
        |_, _| None::<i64>,
    );
    let selected = *preview.read(cx);
    if !refs.is_empty() {
        *text = vesper_client_store::chat_stream::transcript::cs_link_citations(
            std::mem::take(text),
            refs.iter().filter_map(|r| r.number).collect(),
        );
    }
    let card = (!refs.is_empty()).then(|| {
        let badges = refs
            .iter()
            .take(3)
            .map(|r| bubble::identity(r.to.kind()).0)
            .collect();
        div().my_1().flex().items_start().child(bubble::Sources {
            citation: Some(preview.clone()),
            id: format!(
                "sources-{id}-{}",
                reply.message.as_deref().unwrap_or_default()
            ),
            count: refs.len(),
            numbers: refs.iter().map(|r| r.number).collect(),
            title: "Sources",
            label: None,
            inline: false,
            still,
            badges,
            rows: move |state, w, cx| source_rows(id, refs, reply, state, selected, w, cx),
        })
    });
    Some((card, preview))
}

fn source_rows(
    id: usize,
    refs: Vec<Reference>,
    reply: Reply,
    state: Entity<gpui_base::PopoverState>,
    selected: Option<i64>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let numbered = refs.iter().filter(|r| r.number.is_some()).count();
    let Some(owner) = reply.owner.upgrade() else {
        return div();
    };
    let epoch = owner.read(cx).account.epoch;
    let message = reply.message.clone().unwrap_or_default();
    let mode = w.use_keyed_state(format!("source-mode-{epoch}-{id}-{message}"), cx, |_, _| {
        Mode::List
    });
    let previews = if briefing::identifier(&message)
        && refs.iter().any(|r| matches!(r.to, Destination::Web(_)))
    {
        lookup(
            format!("/api/v1/chat-messages/{message}/link-previews"),
            &reply,
            0,
            w,
            cx,
        )
    } else {
        Value::Null
    };
    let mut row = div();
    for (n, r) in refs.into_iter().enumerate() {
        let popup = state.clone();
        let target = reply.clone();
        let key = format!("reference-{id}-{:?}-{n}", r.number);
        if n == numbered && r.number.is_none() {
            row = row.child(muted("Related references".into()));
        }
        let attempts = w.use_keyed_state(
            format!(
                "{key}-retry-{}",
                reply.message.as_deref().unwrap_or_default()
            ),
            cx,
            |_, _| 0usize,
        );
        let attempt = *attempts.read(cx);
        let mut failed = false;
        let mut label = r.title;

        let mut to = r.to;
        let mut detail = String::new();
        if let Destination::Page(path) = &to {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("ref", path)
                .finish();
            let info = lookup(
                format!("/api/v1/knowledge/resolve?{query}"),
                &reply,
                attempt,
                w,
                cx,
            );
            let link = &info["links"][0]["target"];
            if matches!(field(link, "kind"), "artifact" | "section")
                && !field(link, "id").is_empty()
            {
                to = Destination::Local(format!("/knowledge/{}", field(link, "id")));
                let page = if let Some(path) = link["path"].as_str().filter(|s| !s.is_empty()) {
                    let query = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("path", path)
                        .finish();
                    lookup(format!("/api/v1/wiki/page?{query}"), &reply, attempt, w, cx)
                } else {
                    Value::Null
                };
                let (title, meta) = page_details(link, &page);
                if !title.is_empty() {
                    label = title;
                }
                failed = page["unavailable"] == true;
                detail = if failed {
                    "Page details unavailable".into()
                } else if attempt > 0 && !page.is_null() {
                    format!("Restored · {meta}")
                } else {
                    meta
                };
            } else if info.is_null() {
                detail = "Loading…".into();
            } else if info["unavailable"] == true {
                failed = true;
                detail = "Unavailable".into();
            } else {
                detail = "Not found".into();
            }
        }
        let hint = match &to {
            Destination::Page(s) | Destination::Web(s) | Destination::Local(s) => s.clone(),
        };
        let web = matches!(to, Destination::Web(_));
        let kind = to.kind();
        let mut image = None;
        let mut actions = div().flex().items_center();
        let mut options = None;
        if web {
            let meta = previews["previews"]
                .as_array()
                .and_then(|rows| rows.iter().find(|p| p["url"] == hint))
                .unwrap_or(&Value::Null);
            detail = url::Url::parse(&hint)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            if (label.is_empty() || label == hint) && !field(meta, "title").is_empty() {
                label = field(meta, "title").into();
            }
            let image_key = (epoch, message.clone(), hint.clone());
            let ws = owner.read(cx);
            let client = ws.client.clone();
            image = ws.hub.source_images.get(&image_key).cloned();
            let custom = image.is_some();
            if !custom
                && let Some(client) = client
                && let Some(path) = briefing::preview_path(meta)
            {
                image = briefing::preview_image(&client, epoch, &path, w, cx);
            }
            if let Mode::Edit(index, editor) = mode.read(cx)
                && *index == n
            {
                return Editor::view(editor.clone(), mode.clone(), reply, image_key, image, cx);
            }
            if meta["saved"] == true {
                actions = actions.child(style::icon(Glyph::Check, style::BLUE, 16.));
            } else {
                actions = actions.children(reply.save_button(
                    format!("save-reference-{id}-{n}"),
                    &hint,
                    true,
                    cx,
                ));
            }
            let menu = mode.clone();
            actions = actions.child(bubble::more(n).on_click(move |_, w, cx| {
                menu.update(cx, |m, _| {
                    *m = if matches!(m, Mode::Options(i) if *i == n) {
                        Mode::List
                    } else {
                        Mode::Options(n)
                    }
                });
                w.refresh();
            }));
            if matches!(mode.read(cx), Mode::Options(i) if *i == n) {
                let preview = mode.clone();
                let edit = mode.clone();
                let reset = mode.clone();
                let target = reply.clone();
                options = Some(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .p_1()
                        .bg(rgb(SURFACE))
                        .rounded_lg()
                        .child(
                            Button::new(("preview-source", n))
                                .small()
                                .ghost()
                                .label("Preview source")
                                .on_click(move |_, w, cx| {
                                    preview.update(cx, |m, _| *m = Mode::Detail(n));
                                    w.refresh();
                                }),
                        )
                        .child(
                            Button::new(("change-source", n))
                                .small()
                                .ghost()
                                .debug_selector(|| "source-edit".into())
                                .label(if image.is_some() {
                                    "Change image from URL"
                                } else {
                                    "Add image from URL"
                                })
                                .on_click(move |_, w, cx| {
                                    let input = Editor::new(w, cx);
                                    edit.update(cx, |m, _| *m = Mode::Edit(n, input));
                                    w.refresh();
                                }),
                        )
                        .when(custom, |d| {
                            d.child(
                                Button::new(("reset-source", n))
                                    .debug_selector(|| "reset-source".into())
                                    .small()
                                    .ghost()
                                    .label("Reset image")
                                    .on_click(move |_, w, cx| {
                                        let _ = target.owner.update(cx, |ws, cx| {
                                            if target.current(ws).is_some() {
                                                ws.hub.source_images.remove(&image_key);
                                                cx.notify();
                                            }
                                        });
                                        reset.update(cx, |m, _| *m = Mode::List);
                                        w.refresh();
                                    }),
                            )
                        }),
                );
            }
            if matches!(mode.read(cx), Mode::Detail(i) if *i == n) {
                let url = hint.clone();
                let edit = mode.clone();
                return div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .children(image.map(|im| style::preview(im, 135.).rounded_lg()))
                    .child(muted(detail))
                    .child(bubble::title(label))
                    .child(muted(field(meta, "description").to_string()).line_clamp(4))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                Button::new("back-sources")
                                    .debug_selector(|| "source-back".into())
                                    .small()
                                    .ghost()
                                    .label("Back")
                                    .on_click(move |_, w, cx| {
                                        mode.update(cx, |m, _| *m = Mode::List);
                                        w.refresh();
                                    }),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("detail-image")
                                    .small()
                                    .ghost()
                                    .label("Change image")
                                    .on_click(move |_, w, cx| {
                                        let input = Editor::new(w, cx);
                                        edit.update(cx, |m, _| *m = Mode::Edit(n, input));
                                        w.refresh();
                                    }),
                            )
                            .when(meta["saved"] == true, |v| {
                                v.child(style::icon(Glyph::Check, style::BLUE, 16.))
                            })
                            .when(meta["saved"] != true, |v| {
                                v.children(reply.save_link(format!("save-detail-{id}"), &hint, cx))
                            })
                            .child(
                                Button::new("open-source")
                                    .small()
                                    .primary()
                                    .label("Open")
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            ),
                    );
            }
        } else {
            let name = bubble::identity(kind).2;
            detail = if detail.is_empty() {
                name.into()
            } else {
                format!("{name} · {detail}")
            };
        }
        if label.is_empty() {
            label = hint.clone();
        }
        let highlighted = r.number.is_some() && r.number == selected;
        let meta = div()
            .flex()
            .items_center()
            .gap_1()
            .mt_0p5()
            .children(r.number.map(|number| {
                div()
                    .px_1()
                    .rounded_sm()
                    .text_size(px(10.))
                    .bg(rgb(if highlighted {
                        style::BLUE
                    } else {
                        style::SELECTED
                    }))
                    .text_color(rgb(if highlighted { BG } else { style::BLUE }))
                    .child(number.to_string())
            }))
            .child(muted(detail.clone()).truncate())
            .when(web, |v| {
                v.child(style::icon(Glyph::ArrowUpRight, MUTED, 11.))
            });
        let preview = mode.clone();
        let source = div()
            .flex()
            .items_center()
            .rounded(px(10.))
            .hover(|v| v.bg(rgb(style::HOVER)))
            .min_w_0()
            .child(
                Button::new(key)
                    .debug_selector(move || format!("source-card-{n}"))
                    .small()
                    .ghost()
                    .h(px(65.))
                    .gap(px(10.))
                    .flex_1()
                    .min_w_0()
                    .justify_start()
                    .tooltip(hint)
                    .accessibility_label(format!(
                        "{} {label} · {detail}",
                        r.number.map(|n| n.to_string()).unwrap_or_default()
                    ))
                    .child(bubble::thumbnail(kind, image))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(bubble::title(label))
                            .child(meta),
                    )
                    .when(!web, |v| {
                        v.child(style::icon(Glyph::ChevronRight, MUTED, 13.))
                    })
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let _ = target.owner.update(cx, |ws, cx| {
                            if target.current(ws).is_none() {
                                return;
                            }
                            if !web {
                                bubble::dismiss(&popup, w, cx);
                            }
                            match &to {
                                Destination::Web(_) => {
                                    preview.update(cx, |m, _| *m = Mode::Detail(n));
                                    w.refresh();
                                }
                                Destination::Local(href) => ws.hub_open(href, w, cx),
                                Destination::Page(path) => {
                                    let tab = ws.wants_tab(w, cx);
                                    ws.navigate_to(NOTE, tab, w, cx);
                                    ws.resolve_wiki(path.clone(), false, w, cx);
                                }
                            }
                        });
                    }),
            );
        row = row.child(
            div()
                .child(
                    source
                        .when(highlighted, |v| v.bg(rgb(style::SELECTED)).rounded_md())
                        .when(web, |v| v.child(actions))
                        .when(failed, |v| {
                            v.child(
                                Button::new(("source-retry", n))
                                    .debug_selector(|| "retry-source".into())
                                    .small()
                                    .label("Retry")
                                    .on_click(move |_, w, cx| {
                                        attempts.update(cx, |count, _| *count += 1);
                                        w.refresh();
                                    }),
                            )
                        }),
                )
                .children(options),
        );
    }
    row
}

#[cfg(test)]
#[test]
fn page_metadata_only_overrides_the_matching_reference() {
    use serde_json::json;
    let target = json!({"id":"a","path":"Design/Notes","title":"Notes"});
    let mut page =
        json!({"id":"b","path":"New/Plans","title":"Plans","updated_at":"2026-12-01T15:04:05Z"});
    assert_eq!(
        page_details(&target, &page),
        ("Notes".into(), "Design".into())
    );
    page["id"] = json!("a");
    let (title, detail) = page_details(&target, &page);
    assert_eq!(title, "Plans");
    assert!(detail.starts_with("New · edited "));
}

#[cfg(test)]
#[test]
fn wiki_links_render_without_brackets_and_stay_inert_in_code() {
    let md = "Saved:\n\n- [[Patterns/Testing/Verification map for Vesper: formal proofs, PBT, and fuzzing]]\n- [[Architecture/ADR - Push run branches|Push ADR]]\n- [[Guide#Setup]]\n- `[[Code/Literal]]`\n- ![[attachment:a1/Spec.pdf]]\n\n```\n[[Fenced/Literal]]\n```";
    let linked = linkify_wiki_links(md);
    assert!(!linked.contains("[[Patterns/Testing/"));
    assert!(linked.contains("](wikilink:Patterns%2FTesting%2FVerification%20map%20for%20Vesper%3A%20formal%20proofs%2C%20PBT%2C%20and%20fuzzing)"));
    assert!(linked.contains(
        "[Push ADR](wikilink:Architecture%2FADR%20-%20Push%20run%20branches%7CPush%20ADR)"
    ));
    assert!(linked.contains("](wikilink:Guide%23Setup)"));
    assert!(linked.contains("`[[Code/Literal]]`"));
    assert!(linked.contains("![[attachment:a1/Spec.pdf]]"));
    assert!(linked.contains("[[Fenced/Literal]]"));
    let decoded = decode_wiki_link(
        "wikilink:Patterns%2FTesting%2FVerification%20map%20for%20Vesper%3A%20formal%20proofs%2C%20PBT%2C%20and%20fuzzing",
    )
    .expect("decode wikilink");
    assert_eq!(
        decoded.target,
        "Patterns/Testing/Verification map for Vesper: formal proofs, PBT, and fuzzing"
    );
    assert_eq!(decoded.anchor, None);
    assert!(decode_wiki_link("https://example.com").is_none());
}

#[cfg(test)]
#[test]
fn references_are_deduplicated_and_inert_in_code() {
    let mut text="See [[Roadmap]].\n\n~~~text\n[[Hidden]]\n~~~\n\nSources:\n1. [Docs](https://example.com/docs)\n2. [[Roadmap]]".to_string();
    let refs = collect(
        &mut text,
        &[serde_json::json!({"target":{"href":"file:///bad"}})],
    );
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[1].to, Destination::Page("Roadmap".into()));
    assert_eq!(
        refs[0].to,
        Destination::Web("https://example.com/docs".into())
    );
    assert!(!text.contains("Sources:"));
    assert_eq!(refs[1].number, Some(2));
    let mut text="See [[Plan]] and [7].\n\nSources:\n4. [One](https://example.org)\n7. [Two](https://example.org)".to_owned();
    let refs = collect(&mut text, &[]);
    assert_eq!(
        refs.iter().map(|r| r.number).collect::<Vec<_>>(),
        [Some(4), Some(7), None]
    );
}
impl Reply {
    pub(super) fn save_link(&self, key: String, url: &str, cx: &App) -> Option<Button> {
        self.save_button(key, url, false, cx)
    }
    fn save_button(&self, key: String, url: &str, compact: bool, cx: &App) -> Option<Button> {
        let message = self.message.clone()?;
        let owner = self.owner.upgrade()?;
        let ws = owner.read(cx);
        let d = self.current(ws)?;
        if !safe_link(url)
            || !d
                .items
                .iter()
                .any(|m| m.id == message && m.body_md.contains(url))
        {
            return None;
        }
        let target = self.clone();
        let url = url.to_string();
        let label = ws
            .hub
            .link_receipts
            .get(&url)
            .map_or("Save", String::as_str);
        Some(
            Button::new(key)
                .small()
                .ghost()
                .when(!compact, |b| b.label(label.to_owned()))
                .when(compact, |b| {
                    b.icon(match label {
                        "Saved" => Glyph::Check,
                        "Saving…" => Glyph::Clock,
                        "Retry" => Glyph::RotateCcw,
                        _ => Glyph::Bookmark,
                    })
                })
                .accessibility_label(format!("{label} · Library"))
                .tooltip(
                    if label == "Save" {
                        "Save to Library"
                    } else {
                        label
                    }
                    .to_owned(),
                )
                .disabled(matches!(label, "Saving…" | "Saved"))
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    let url = url.clone();
                    let _ = target.owner.update(cx, |s, cx| {
                        target.change_bookmark(url, None, s, w, cx);
                    });
                }),
        )
    }
    pub(super) fn change_bookmark(
        &self,
        url: String,
        remove: Option<&str>,
        ws: &mut Workspace,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let Some(message) = &self.message else { return };
        if !safe_link(&url)
            || !self.current(ws).is_some_and(|d| {
                d.items
                    .iter()
                    .any(|m| m.id == *message && m.body_md.contains(&url))
            })
            || ws
                .hub
                .link_receipts
                .get(&url)
                .is_some_and(|x| x == "Saving…")
        {
            return;
        }
        let removing = remove.is_some();
        let (method, path, body) = match remove {
            Some(id) if briefing::identifier(id) => {
                (Method::DELETE, format!("/api/v1/library/{id}"), None)
            }
            Some(_) => return,
            None => (
                Method::POST,
                "/api/v1/library/links".into(),
                Some(serde_json::json!({"message_id":message,"url":url})),
            ),
        };
        let epoch = ws.account.epoch;
        ws.hub.link_receipts.insert(url.clone(), "Saving…".into());
        cx.notify();
        ws.request(method, path, body, w, cx, move |s, result, _, cx| {
            if s.account.epoch != epoch {
                return;
            }
            match result {
                Ok(value) => {
                    let id = if removing {
                        None
                    } else {
                        value["id"]
                            .as_str()
                            .filter(|id| briefing::identifier(id))
                            .map(str::to_owned)
                    };
                    s.hub.saved_links.insert(url.clone(), id);
                    s.hub
                        .link_receipts
                        .insert(url, if removing { "Save" } else { "Saved" }.into());
                }
                Err(_) => {
                    s.hub.link_receipts.insert(url, "Retry".into());
                }
            }
            cx.notify()
        });
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn sources_open_above_or_below_without_moving_the_reply(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle=cx.open_window(size(px(760.),px(820.)), |w,cx|{
        let ws=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.reference(true,w,cx);
            ws.hub.appearance.still=true;
            let doc=&mut ws.pages[0];
            doc.meta[1]["citations"]=Value::Array((0..12).map(|i|serde_json::json!({"title":format!("Source {i}"),"target":{"href":format!("https://example.org/{i}")}})).collect());
            ws
        });
        gpui_component::Root::new(ws,w,cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let pill = ui.debug_bounds("sources-pill").unwrap();
    assert!(pill.size.height <= px(32.));
    for close in ["bubble-close", "outside"] {
        assert!(ui.debug_bounds("sources-popup").is_none());
        ui.simulate_click(pill.center(), Default::default());
        ui.run_until_parked();
        let popup = ui.debug_bounds("sources-popup").unwrap();
        assert!(popup.bottom() < pill.top() || popup.top() > pill.bottom());
        assert!(popup.top() >= px(0.) && popup.bottom() <= px(820.));
        assert_eq!(pill, ui.debug_bounds("sources-pill").unwrap());
        let pt = if close == "outside" {
            point(px(690.), px(500.))
        } else {
            ui.debug_bounds(close)
                .expect("source close button")
                .center()
        };
        ui.simulate_click(pt, Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("sources-popup").is_none());
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn retry_failed_source_keeps_popover_and_following_rows(cx: &mut TestAppContext) {
    use serde_json::json;
    use std::{cell::Cell, rc::Rc};
    cx.update(gpui_component::init);
    let reads = Rc::new(Cell::new(0));
    let attempts = reads.clone();
    let handle=cx.open_window(size(px(900.),px(860.)),|w,cx|{
        let client=crate::live::documents_fixture(cx,move|_,path,_|{
            if path.starts_with("/api/v1/knowledge/resolve?"){
                attempts.set(attempts.get()+1);
                if attempts.get()==1{return json!({"unavailable":true});}
                return json!({"links":[{"target":{"id":"page","kind":"artifact","title":"Roadmap"}}]});
            }
            json!({})
        }, |_|vec![]);
        let ws=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.reference(false,w,cx);
            ws.client=Some(client);
            ws.hub.appearance.still=true;
            let doc=&mut ws.pages[0];
            let body=super::samples::fixture("sources");
            doc.meta[1]["body_md"]=json!(body);
            doc.items[1].body_md=body;
            doc.rebuild();
            ws
        });
        gpui_component::Root::new(ws,w,cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let pill = ui.debug_bounds("sources-pill").unwrap();
    ui.simulate_click(pill.center(), Default::default());
    ui.run_until_parked();
    let retry = ui.debug_bounds("retry-source").unwrap();
    ui.simulate_click(retry.center(), Default::default());
    ui.run_until_parked();
    assert_eq!(reads.get(), 2);
    assert!(ui.debug_bounds("retry-source").is_none());
    assert!(ui.debug_bounds("sources-popup").is_some());
    assert_eq!(ui.debug_bounds("sources-pill").unwrap(), pill);
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn source_image_requires_a_preview_and_can_be_reset(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(900.), px(900.)), |w, cx| {
        let client =
            crate::live::documents_fixture(cx, |_, _, _| serde_json::json!({}), |_| vec![]);
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            ws.client = Some(client);
            ws.hub.appearance.still = true;
            let doc = &mut ws.pages[0];
            let body = super::samples::fixture("sources");
            doc.meta[1]["body_md"] = body.clone().into();
            doc.items[1].body_md = body;
            doc.rebuild();
            ws
        });
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let click = |ui: &mut VisualTestContext, id: &'static str| {
        let bounds = ui
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    };
    for id in [
        "sources-pill",
        "source-card-0",
        "source-back",
        "source-options-0",
        "source-edit",
        "source-url",
    ] {
        click(&mut ui, id);
    }
    ui.simulate_input("https://example.org/photo.jpg");
    click(&mut ui, "apply-url");
    assert!(ui.debug_bounds("source-url").is_some());
    for id in [
        "preview-url",
        "apply-url",
        "source-options-0",
        "reset-source",
        "source-options-0",
    ] {
        click(&mut ui, id);
    }
    assert!(ui.debug_bounds("source-edit").is_some());
    assert!(ui.debug_bounds("reset-source").is_none());
}
