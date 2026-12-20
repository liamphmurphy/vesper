//! Only render interactive references from an authenticated assistant row.
//! Text inside quoted code and in user messages stays literal.
use super::*;
use gpui_kit_assets::IconName as Glyph;
use source_editor::{Editor, Mode};
use std::{cell::Cell, rc::Rc, time::Duration};
use vesper_client_chat::chat::entity_ref::{CcChatEntityRef, cc_chat_entity_ref_extract};
use vesper_client_store::chat_stream::transcript::{
    cs_extract_gallery_sources, cs_split_source_list,
};
use vesper_transport::Method;

type DismissFn = Rc<dyn Fn(&mut Window, &mut App)>;

pub(super) struct Stripped {
    pub card: Option<Div>,
    pub preview: Entity<CitationSelection>,
    pub overlay: Option<AnyElement>,
}

pub(super) struct CitationSelection {
    pub number: Option<i64>,
    pub index: Option<usize>,
    pub anchor: Option<Point<Pixels>>,
    pub expanded: bool,
    pub seq: u64,
    pub focus: FocusHandle,
    pub return_focus: Option<FocusHandle>,
    pub needs_focus: bool,
    dismissed: Option<(i64, Point<Pixels>, Instant)>,
}

impl CitationSelection {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            number: None,
            index: None,
            anchor: None,
            expanded: false,
            seq: 0,
            focus: cx.focus_handle(),
            return_focus: None,
            needs_focus: false,
            dismissed: None,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.number.is_some() || self.index.is_some()
    }

    pub(super) fn toggle(
        &mut self,
        number: i64,
        anchor: Point<Pixels>,
        w: &mut Window,
        cx: &mut App,
    ) {
        if let Some((prev_num, prev_pos, at)) = self.dismissed.take()
            && prev_num == number
            && at.elapsed() < Duration::from_millis(400)
            && (prev_pos.x - anchor.x).abs() <= px(10.)
            && (prev_pos.y - anchor.y).abs() <= px(10.)
        {
            return;
        }
        if self.number == Some(number) && self.index.is_none() {
            self.dismiss(true, None, w, cx);
        } else {
            self.open(number, anchor, w, cx);
        }
    }

    fn open(&mut self, number: i64, anchor: Point<Pixels>, w: &mut Window, cx: &mut App) {
        if !self.is_open() {
            let focused = w.focused(cx);
            self.return_focus = focused.filter(|h| h != &self.focus);
        }
        self.number = Some(number);
        self.index = None;
        self.anchor = Some(anchor);
        self.expanded = false;
        self.seq = self.seq.wrapping_add(1);
        self.needs_focus = true;
        self.dismissed = None;
    }

    fn step(&mut self, current: usize, delta: isize, numbers: &[Option<i64>]) {
        if numbers.len() <= 1 {
            return;
        }
        let next = (current as isize + delta).rem_euclid(numbers.len() as isize) as usize;
        self.index = Some(next);
        self.number = numbers[next];
        self.expanded = false;
    }

    fn dismiss(
        &mut self,
        restore_focus: bool,
        out_click: Option<Point<Pixels>>,
        w: &mut Window,
        cx: &mut App,
    ) {
        if let Some(pos) = out_click
            && let Some(num) = self.number
        {
            self.dismissed = Some((num, pos, Instant::now()));
        } else {
            self.dismissed = None;
        }
        self.number = None;
        self.index = None;
        self.expanded = false;
        self.needs_focus = false;
        let prev = self.return_focus.take();
        if restore_focus && let Some(prev) = prev {
            w.defer(cx, move |w, cx| prev.focus(w, cx));
        }
    }
}

fn web_meta(raw: &str) -> String {
    let Ok(parsed) = url::Url::parse(raw) else {
        return String::new();
    };
    let host = parsed.host_str().unwrap_or_default();
    if host.is_empty() {
        return String::new();
    }
    let trimmed = parsed.path().trim_matches('/');
    if trimmed.is_empty() {
        return host.to_owned();
    }
    let short = trimmed.split('/').take(2).collect::<Vec<_>>().join("/");
    format!("{host} · {short}")
}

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
            inline: Some(viewer::files::Inline::Document(links)),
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

#[derive(Clone)]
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
    if text.contains("http") && (text.contains("```") || text.contains("~~~")) {
        for source in cs_extract_gallery_sources(text.clone()) {
            if safe_link(&source.url) {
                refs.push(Reference {
                    number: None,
                    title: source.title,
                    to: Destination::Web(source.url),
                });
            }
        }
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
) -> Option<Stripped> {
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
                } else {
                    Destination::Page(s.ref_name?)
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
        let preview = w.use_keyed_state(format!("citation-stream-{id}"), cx, |_, cx| {
            CitationSelection::new(cx)
        });
        let titles: Vec<(Option<i64>, String)> =
            refs.into_iter().map(|r| (r.number, r.title)).collect();
        return Some(Stripped {
            card: Some(div().my_1().flex().items_start().child(bubble::Sources {
                id: format!("sources-stream-{id}"),
                count,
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
            overlay: None,
        });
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
        |_, cx| CitationSelection::new(cx),
    );
    if !refs.is_empty() {
        *text = vesper_client_store::chat_stream::transcript::cs_link_citations(
            std::mem::take(text),
            refs.iter().filter_map(|r| r.number).collect(),
        );
    }
    let overlay = (!refs.is_empty() && preview.read(cx).is_open())
        .then(|| {
            citation_bubble(
                id,
                refs.clone(),
                reply.clone(),
                preview.clone(),
                still,
                w,
                cx,
            )
        })
        .flatten();
    let card = (!refs.is_empty()).then(|| {
        let badges = refs
            .iter()
            .take(3)
            .map(|r| bubble::identity(r.to.kind()).0)
            .collect();
        div().my_1().flex().items_start().child(bubble::Sources {
            id: format!(
                "sources-{id}-{}",
                reply.message.as_deref().unwrap_or_default()
            ),
            count: refs.len(),
            title: "Sources",
            label: None,
            inline: false,
            still,
            badges,
            rows: move |state, w, cx| {
                let dismiss: DismissFn = Rc::new(move |w, cx| bubble::dismiss(&state, w, cx));
                source_rows(id, refs, reply, dismiss, None, w, cx)
            },
        })
    });
    Some(Stripped {
        card,
        preview,
        overlay,
    })
}

struct ResolvedSource {
    to: Destination,
    label: String,
    detail: String,
    description: String,
    hint: String,
    web: bool,
    saved: bool,
    failed: bool,
    image: Option<Arc<Image>>,
    custom_image: bool,
    image_key: (u64, String, String),
    attempts: Entity<usize>,
}

struct ResolveContext<'a> {
    id: usize,
    reply: &'a Reply,
    owner: &'a Entity<Workspace>,
    epoch: u64,
    message: &'a str,
    previews: &'a Value,
}

fn resolve_reference(
    ctx: &ResolveContext<'_>,
    index: usize,
    r: Reference,
    w: &mut Window,
    cx: &mut App,
) -> ResolvedSource {
    let ResolveContext {
        id,
        reply,
        owner,
        epoch,
        message,
        previews,
    } = *ctx;
    let key = format!("reference-{id}-{:?}-{index}", r.number);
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
    let mut description = String::new();
    if let Destination::Page(path) = &to {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("ref", path)
            .finish();
        let info = lookup(
            format!("/api/v1/knowledge/resolve?{query}"),
            reply,
            attempt,
            w,
            cx,
        );
        let link = &info["links"][0]["target"];
        if matches!(field(link, "kind"), "artifact" | "section") && !field(link, "id").is_empty() {
            to = Destination::Local(format!("/knowledge/{}", field(link, "id")));
            let page = if let Some(path) = link["path"].as_str().filter(|s| !s.is_empty()) {
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("path", path)
                    .finish();
                lookup(format!("/api/v1/wiki/page?{query}"), reply, attempt, w, cx)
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
    let mut saved = false;
    let mut image = None;
    let mut custom_image = false;
    let image_key = (epoch, message.to_owned(), hint.clone());
    if web {
        let meta = previews["previews"]
            .as_array()
            .and_then(|rows| rows.iter().find(|p| p["url"] == hint))
            .unwrap_or(&Value::Null);
        detail = web_meta(&hint);
        description = field(meta, "description").trim().to_owned();
        if (label.is_empty() || label == hint) && !field(meta, "title").is_empty() {
            label = field(meta, "title").into();
        }
        saved = meta["saved"] == true;
        let ws = owner.read(cx);
        let client = ws.client.clone();
        image = ws.hub.source_images.get(&image_key).cloned();
        custom_image = image.is_some();
        if !custom_image
            && let Some(client) = client
            && let Some(path) = briefing::preview_path(meta)
        {
            image = ws
                .media
                .previews
                .clone()
                .image(&client, epoch, &path, w, cx)
                .ready();
        }
    } else {
        let name = bubble::identity(to.kind()).2;
        detail = if detail.is_empty() {
            name.into()
        } else {
            format!("{name} · {detail}")
        };
    }
    if label.is_empty() {
        label = hint.clone();
    }
    ResolvedSource {
        to,
        label,
        detail,
        description,
        hint,
        web,
        saved,
        failed,
        image,
        custom_image,
        image_key,
        attempts,
    }
}

fn web_options_bar(
    n: usize,
    mode: Entity<Mode>,
    reply: Reply,
    image_key: (u64, String, String),
    has_image: bool,
    custom: bool,
) -> Div {
    let preview = mode.clone();
    let edit = mode.clone();
    let reset = mode.clone();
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
                .label(if has_image {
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
                        let _ = reply.owner.update(cx, |ws, cx| {
                            if reply.current(ws).is_some() {
                                ws.hub.source_images.remove(&image_key);
                                cx.notify();
                            }
                        });
                        reset.update(cx, |m, _| *m = Mode::List);
                        w.refresh();
                    }),
            )
        })
}

fn web_detail_view(
    id: usize,
    n: usize,
    source: &ResolvedSource,
    mode: Entity<Mode>,
    reply: &Reply,
    cx: &App,
) -> Div {
    let url = source.hint.clone();
    let edit = mode.clone();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_2()
        .children(
            source
                .image
                .clone()
                .map(|im| style::preview(im, 135.).rounded_lg()),
        )
        .child(muted(source.detail.clone()))
        .child(bubble::title(source.label.clone()))
        .child(muted(source.description.clone()).line_clamp(4))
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
                .when(source.saved, |v| {
                    v.child(style::icon(Glyph::Check, style::BLUE, 16.))
                })
                .when(!source.saved, |v| {
                    v.children(reply.save_link(format!("save-detail-{id}"), &source.hint, cx))
                })
                .child(
                    Button::new("open-source")
                        .small()
                        .primary()
                        .label("Open")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                ),
        )
}

fn open_local_destination(
    to: &Destination,
    reply: &Reply,
    dismiss: &DismissFn,
    w: &mut Window,
    cx: &mut App,
) {
    let _ = reply.owner.update(cx, |ws, cx| {
        if reply.current(ws).is_none() {
            return;
        }
        dismiss(w, cx);
        match to {
            Destination::Web(url) => cx.open_url(url),
            Destination::Local(href) => ws.hub_open(href, w, cx),
            Destination::Page(path) => {
                let tab = ws.wants_tab(w, cx);
                ws.navigate_to(NOTE, tab, w, cx);
                ws.resolve_wiki(path.clone(), false, w, cx);
            }
        }
    });
}

fn citation_bubble(
    id: usize,
    refs: Vec<Reference>,
    reply: Reply,
    selection: Entity<CitationSelection>,
    still: bool,
    w: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let owner = reply.owner.upgrade()?;
    let epoch = owner.read(cx).account.epoch;
    let message = reply.message.clone().unwrap_or_default();
    let sel = selection.read(cx);
    let current_idx = if let Some(idx) = sel.index.filter(|i| *i < refs.len()) {
        idx
    } else {
        let num = sel.number?;
        refs.iter().position(|r| r.number == Some(num))?
    };
    let anchor = sel.anchor.unwrap_or_else(|| w.mouse_position());
    let expanded = sel.expanded;
    let seq = sel.seq;
    let focus = sel.focus.clone();
    let needs_focus = sel.needs_focus;
    let _ = sel;
    if needs_focus {
        selection.update(cx, |s, _| s.needs_focus = false);
        let focus_to = focus.clone();
        w.defer(cx, move |w, cx| focus_to.focus(w, cx));
    }

    let mode = w.use_keyed_state(
        format!("citation-mode-{epoch}-{id}-{message}"),
        cx,
        |_, _| Mode::List,
    );
    let mode_key = w.use_keyed_state(
        format!("citation-mode-key-{epoch}-{id}-{message}"),
        cx,
        |_, _| (seq, current_idx),
    );
    let reset_mode = mode_key.update(cx, |last, _| {
        if *last != (seq, current_idx) {
            *last = (seq, current_idx);
            true
        } else {
            false
        }
    });
    if reset_mode {
        mode.update(cx, |m, _| *m = Mode::List);
    }

    let total = refs.len();
    let numbers: Vec<Option<i64>> = refs.iter().map(|r| r.number).collect();
    let viewport = w.viewport_size();
    let bubble_w = (viewport.width - px(42.)).min(px(392.));
    let preferred = if anchor.y > viewport.height * 0.5 {
        gpui_base::Placement::Top
    } else {
        gpui_base::Placement::Bottom
    };
    let initial_above = preferred == gpui_base::Placement::Top;
    let placed_above = Rc::new(Cell::new(initial_above));
    let placed_above_cb = placed_above.clone();
    let tip = Rc::new(Cell::new(anchor.x));

    let dismiss_restore: DismissFn = {
        let selection = selection.clone();
        let mode = mode.clone();
        Rc::new(move |w, cx| {
            mode.update(cx, |m, _| *m = Mode::List);
            selection.update(cx, |s, cx| s.dismiss(true, None, w, cx));
            w.refresh();
        })
    };
    let dismiss_navigate: DismissFn = {
        let selection = selection.clone();
        let mode = mode.clone();
        Rc::new(move |w, cx| {
            mode.update(cx, |m, _| *m = Mode::List);
            selection.update(cx, |s, cx| s.dismiss(false, None, w, cx));
            w.refresh();
        })
    };

    let body = if expanded {
        let back_sel = selection.clone();
        let back_mode = mode.clone();
        let scroll = w.use_keyed_state(
            format!("citation-scroll-{epoch}-{id}-{message}"),
            cx,
            |_, _| ScrollHandle::new(),
        );
        let handle = scroll.read(cx).clone();
        let rows = source_rows(
            id,
            refs,
            reply,
            dismiss_navigate.clone(),
            Some(mode.clone()),
            w,
            cx,
        );
        div()
            .w(bubble_w)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        Button::new("citation-single-back")
                            .debug_selector(|| "citation-single-back".into())
                            .small()
                            .ghost()
                            .icon(Glyph::ChevronLeft)
                            .tooltip("Back to citation")
                            .accessibility_label("Back to citation")
                            .on_click(move |_, w, cx| {
                                back_mode.update(cx, |m, _| *m = Mode::List);
                                back_sel.update(cx, |s, _| s.expanded = false);
                                w.refresh();
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child("Sources")
                            .child(div().text_color(rgb(MUTED)).child(total.to_string())),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("close-popup")
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .debug_selector(|| "bubble-close".into())
                            .text_color(rgb(MUTED))
                            .tooltip("Close")
                            .accessibility_label("Close")
                            .on_click({
                                let dismiss = dismiss_restore.clone();
                                move |_, w, cx| dismiss(w, cx)
                            }),
                    ),
            )
            .child(style::stop_scroll_bleed(
                rows.id("citation-source-list")
                    .track_scroll(&handle)
                    .max_h((viewport.height * 0.5 - px(85.)).clamp(px(80.), px(400.)))
                    .overflow_y_scroll(),
                &handle,
            ))
    } else {
        let previews = if briefing::identifier(&message)
            && refs.iter().any(|r| matches!(r.to, Destination::Web(_)))
        {
            reply.previews(w, cx)
        } else {
            Value::Null
        };
        let active_ref = refs[current_idx].clone();
        let active_num = active_ref.number;
        let resolve_ctx = ResolveContext {
            id,
            reply: &reply,
            owner: &owner,
            epoch,
            message: &message,
            previews: &previews,
        };
        let source = resolve_reference(&resolve_ctx, current_idx, active_ref, w, cx);
        if let Mode::Edit(index, editor) = mode.read(cx)
            && *index == current_idx
        {
            div().w(bubble_w).child(Editor::view(
                editor.clone(),
                mode.clone(),
                reply,
                source.image_key,
                source.image,
                cx,
            ))
        } else if matches!(mode.read(cx), Mode::Detail(i) if *i == current_idx) && source.web {
            div().w(bubble_w).child(web_detail_view(
                id,
                current_idx,
                &source,
                mode.clone(),
                &reply,
                cx,
            ))
        } else {
            let kind = source.to.kind();
            let (kind_glyph, kind_color, kind_name) = bubble::identity(kind);
            let options = (source.web
                && matches!(mode.read(cx), Mode::Options(i) if *i == current_idx))
            .then(|| {
                web_options_bar(
                    current_idx,
                    mode.clone(),
                    reply.clone(),
                    source.image_key.clone(),
                    source.image.is_some(),
                    source.custom_image,
                )
            });

            let mut header_row = div()
                .flex()
                .items_center()
                .gap_2()
                .pb_1()
                .children(active_num.map(|num| {
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(rgb(kind_color))
                        .text_color(rgb(BG))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(num.to_string())
                }))
                .child(style::badge(kind_name, kind_color, kind_glyph))
                .child(div().flex_1());
            if total > 1 {
                let prev_sel = selection.clone();
                let next_sel = selection.clone();
                let prev_nums = numbers.clone();
                let next_nums = numbers.clone();
                let prev_mode = mode.clone();
                let next_mode = mode.clone();
                header_row = header_row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .rounded(px(7.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(
                            Button::new("citation-prev")
                                .debug_selector(|| "citation-prev".into())
                                .small()
                                .ghost()
                                .icon(Glyph::ChevronLeft)
                                .text_color(rgb(MUTED))
                                .tooltip("Previous citation")
                                .accessibility_label("Previous citation")
                                .on_click(move |_, w, cx| {
                                    prev_mode.update(cx, |m, _| *m = Mode::List);
                                    prev_sel.update(cx, |s, _| s.step(current_idx, -1, &prev_nums));
                                    w.refresh();
                                }),
                        )
                        .child(
                            div()
                                .debug_selector(|| "citation-counter".into())
                                .px_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .child(format!("{} / {}", current_idx + 1, total)),
                        )
                        .child(
                            Button::new("citation-next")
                                .debug_selector(|| "citation-next".into())
                                .small()
                                .ghost()
                                .icon(Glyph::ChevronRight)
                                .text_color(rgb(MUTED))
                                .tooltip("Next citation")
                                .accessibility_label("Next citation")
                                .on_click(move |_, w, cx| {
                                    next_mode.update(cx, |m, _| *m = Mode::List);
                                    next_sel.update(cx, |s, _| s.step(current_idx, 1, &next_nums));
                                    w.refresh();
                                }),
                        ),
                );
            }
            header_row = header_row.child(
                Button::new("close-popup")
                    .small()
                    .ghost()
                    .icon(IconName::Close)
                    .debug_selector(|| "bubble-close".into())
                    .text_color(rgb(MUTED))
                    .tooltip("Close")
                    .accessibility_label("Close")
                    .on_click({
                        let dismiss = dismiss_restore.clone();
                        move |_, w, cx| dismiss(w, cx)
                    }),
            );

            let meta_row = div()
                .flex()
                .items_center()
                .gap_1()
                .mt_0p5()
                .child(muted(source.detail.clone()).truncate())
                .when(source.web, |v| {
                    v.child(style::icon(Glyph::ArrowUpRight, MUTED, 11.))
                });

            let mut footer = div().flex().items_center().gap_1().pt_1();
            if source.web {
                if source.saved {
                    footer = footer.child(style::icon(Glyph::Check, style::BLUE, 16.));
                } else {
                    footer = footer.children(reply.save_button(
                        format!("save-citation-{id}-{current_idx}"),
                        &source.hint,
                        true,
                        cx,
                    ));
                }
                let menu = mode.clone();
                footer = footer.child(bubble::more(current_idx).on_click(move |_, w, cx| {
                    menu.update(cx, |m, _| {
                        *m = if matches!(m, Mode::Options(i) if *i == current_idx) {
                            Mode::List
                        } else {
                            Mode::Options(current_idx)
                        }
                    });
                    w.refresh();
                }));
            }
            if source.failed {
                let attempts = source.attempts.clone();
                footer = footer.child(
                    Button::new(("source-retry", current_idx))
                        .debug_selector(|| "retry-source".into())
                        .small()
                        .label("Retry")
                        .on_click(move |_, w, cx| {
                            attempts.update(cx, |count, _| *count += 1);
                            w.refresh();
                        }),
                );
            }
            if total > 1 {
                let expand_sel = selection.clone();
                let expand_mode = mode.clone();
                footer = footer.child(
                    Button::new("citation-all-sources")
                        .debug_selector(|| "citation-all-sources".into())
                        .small()
                        .ghost()
                        .text_color(rgb(kind_color))
                        .label(format!("All {total} sources"))
                        .on_click(move |_, w, cx| {
                            expand_mode.update(cx, |m, _| *m = Mode::List);
                            expand_sel.update(cx, |s, _| s.expanded = true);
                            w.refresh();
                        }),
                );
            }
            let open_label = match source.to {
                Destination::Web(_) => "Open ↗",
                Destination::Page(_) => "Open page →",
                Destination::Local(ref p) if p.starts_with("/knowledge/") => "Open page →",
                Destination::Local(_) => "Open →",
            };
            let open_to = source.to.clone();
            let open_reply = reply.clone();
            let open_dismiss = dismiss_navigate.clone();
            footer = footer.child(div().flex_1()).child(
                Button::new("citation-open")
                    .debug_selector(|| "citation-open".into())
                    .small()
                    .primary()
                    .label(open_label)
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        open_local_destination(&open_to, &open_reply, &open_dismiss, w, cx);
                    }),
            );

            div()
                .flex()
                .flex_col()
                .gap_2()
                .w(bubble_w)
                .p_1()
                .child(header_row)
                .child(div().h(px(1.)).bg(rgb(style::LINE)))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .min_w_0()
                        .child(bubble::thumbnail(kind, source.image))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(bubble::title(source.label))
                                .child(meta_row),
                        ),
                )
                .when(!source.description.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_stretch()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(2.5))
                                    .rounded_full()
                                    .bg(rgb(kind_color).opacity(0.65))
                                    .flex_none(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .line_clamp(2)
                                    .child(source.description),
                            ),
                    )
                })
                .children(options)
                .child(footer)
        }
    };

    let key_sel = selection.clone();
    let key_mode = mode.clone();
    let key_nums = numbers;
    let out_sel = selection;
    let out_mode = mode;
    let card = bubble::surface_frame(placed_above, tip, body)
        .id("citation-bubble")
        .debug_selector(|| "citation-bubble".into())
        .role(Role::Dialog)
        .occlude()
        .tab_group()
        .track_focus(&focus)
        .on_key_down(move |e: &KeyDownEvent, w, cx| {
            let key = e.keystroke.key.as_str();
            if key == "escape" {
                cx.stop_propagation();
                key_mode.update(cx, |m, _| *m = Mode::List);
                key_sel.update(cx, |s, cx| s.dismiss(true, None, w, cx));
                w.refresh();
                return;
            }
            if matches!(key_mode.read(cx), Mode::Edit(..)) {
                return;
            }
            match key {
                "left" => {
                    cx.stop_propagation();
                    key_mode.update(cx, |m, _| *m = Mode::List);
                    key_sel.update(cx, |s, _| s.step(current_idx, -1, &key_nums));
                    w.refresh();
                }
                "right" => {
                    cx.stop_propagation();
                    key_mode.update(cx, |m, _| *m = Mode::List);
                    key_sel.update(cx, |s, _| s.step(current_idx, 1, &key_nums));
                    w.refresh();
                }
                _ => {}
            }
        })
        .on_mouse_down_out(move |e: &MouseDownEvent, w, cx| {
            out_mode.update(cx, |m, _| *m = Mode::List);
            out_sel.update(cx, |s, cx| s.dismiss(false, Some(e.position), w, cx));
            w.refresh();
        });

    let trigger_bounds = Bounds::centered_at(anchor, size(px(12.), px(18.)));
    let animated = bubble::animate(
        card,
        ("citation-bubble-enter", seq),
        initial_above,
        still,
        cx,
    );
    Some(
        deferred(
            gpui_base::Positioner::side(trigger_bounds)
                .placement(preferred)
                .align(gpui_base::Align::Center)
                .offset(px(11.))
                .margin(px(12.))
                .occlude()
                .on_position(move |resolved| {
                    if let Some(p) = resolved.placement {
                        placed_above_cb.set(p == gpui_base::Placement::Top);
                    }
                })
                .child(animated),
        )
        .with_priority(gpui_base::POPUP_PRIORITY)
        .into_any_element(),
    )
}

fn source_rows(
    id: usize,
    refs: Vec<Reference>,
    reply: Reply,
    dismiss: DismissFn,
    shared_mode: Option<Entity<Mode>>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let numbered = refs.iter().filter(|r| r.number.is_some()).count();
    let Some(owner) = reply.owner.upgrade() else {
        return div();
    };
    let epoch = owner.read(cx).account.epoch;
    let message = reply.message.clone().unwrap_or_default();
    let mode = shared_mode.unwrap_or_else(|| {
        w.use_keyed_state(format!("source-mode-{epoch}-{id}-{message}"), cx, |_, _| {
            Mode::List
        })
    });
    let previews = if briefing::identifier(&message)
        && refs.iter().any(|r| matches!(r.to, Destination::Web(_)))
    {
        reply.previews(w, cx)
    } else {
        Value::Null
    };
    let resolve_ctx = ResolveContext {
        id,
        reply: &reply,
        owner: &owner,
        epoch,
        message: &message,
        previews: &previews,
    };
    let mut row = div();
    for (n, r) in refs.into_iter().enumerate() {
        let popup = dismiss.clone();
        let target = reply.clone();
        let key = format!("reference-{id}-{:?}-{n}", r.number);
        let number = r.number;
        if n == numbered && r.number.is_none() {
            row = row.child(muted("Related references".into()));
        }
        let source = resolve_reference(&resolve_ctx, n, r, w, cx);
        let kind = source.to.kind().to_owned();
        let mut actions = div().flex().items_center();
        let mut options = None;
        if source.web {
            if let Mode::Edit(index, editor) = mode.read(cx)
                && *index == n
            {
                return Editor::view(
                    editor.clone(),
                    mode.clone(),
                    reply,
                    source.image_key,
                    source.image,
                    cx,
                );
            }
            if source.saved {
                actions = actions.child(style::icon(Glyph::Check, style::BLUE, 16.));
            } else {
                actions = actions.children(reply.save_button(
                    format!("save-reference-{id}-{n}"),
                    &source.hint,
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
                options = Some(web_options_bar(
                    n,
                    mode.clone(),
                    reply.clone(),
                    source.image_key.clone(),
                    source.image.is_some(),
                    source.custom_image,
                ));
            }
            if matches!(mode.read(cx), Mode::Detail(i) if *i == n) {
                return web_detail_view(id, n, &source, mode.clone(), &reply, cx);
            }
        }
        let meta = div()
            .flex()
            .items_center()
            .gap_1()
            .mt_0p5()
            .children(number.map(|number| {
                div()
                    .px_1()
                    .rounded_sm()
                    .text_size(px(12.))
                    .bg(rgb(style::SELECTED))
                    .text_color(rgb(style::BLUE))
                    .child(number.to_string())
            }))
            .child(muted(source.detail.clone()).truncate())
            .when(source.web, |v| {
                v.child(style::icon(Glyph::ArrowUpRight, MUTED, 11.))
            });
        let preview = mode.clone();
        let web = source.web;
        let to = source.to;
        let failed = source.failed;
        let attempts = source.attempts;
        let card = div()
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
                    .tooltip(source.hint)
                    .accessibility_label(format!(
                        "{} {} · {}",
                        number.map(|n| n.to_string()).unwrap_or_default(),
                        source.label,
                        source.detail
                    ))
                    .child(bubble::thumbnail(&kind, source.image))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(bubble::title(source.label))
                            .child(meta),
                    )
                    .when(!web, |v| {
                        v.child(style::icon(Glyph::ChevronRight, MUTED, 13.))
                    })
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        if web {
                            let valid = target
                                .owner
                                .read_with(cx, |ws, _| target.current(ws).is_some())
                                .unwrap_or(false);
                            if valid {
                                preview.update(cx, |m, _| *m = Mode::Detail(n));
                                w.refresh();
                            }
                        } else {
                            open_local_destination(&to, &target, &popup, w, cx);
                        }
                    }),
            );
        row = row.child(
            div()
                .child(card.when(web, |v| v.child(actions)).when(failed, |v| {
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
                }))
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

#[cfg(test)]
#[test]
fn gallery_publisher_urls_enter_sources_once_and_prefer_existing_citations() {
    let url = "https://www.wmagazine.com/fashion/florence-pugh-dune-part-3-red-carpet-looks-photos";
    let mut text = format!(
        "Two premiere looks:\n\n~~~gallery\n{{\"items\":[{{\"image\":\"https://cdn.example.com/1.jpg\",\"url\":\"{url}\",\"source\":\"W Magazine\"}},{{\"image\":\"https://cdn.example.com/2.jpg\",\"url\":\"{url}\",\"source\":\"Jane Doe / W Magazine\"}}]}}\n~~~\n\n[Source — W Magazine]({url})"
    );
    let refs = collect(&mut text, &[]);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].to, Destination::Web(url.into()));
    assert_eq!(refs[0].number, None);

    // Existing numbered citation takes precedence and prevents duplicate rows.
    let mut with_numbered = format!(
        "See [1].\n\n~~~gallery\n{{\"items\":[{{\"url\":\"{url}\",\"source\":\"W Magazine\"}}]}}\n~~~\n\nSources:\n1. [Florence Pugh Looks]({url})"
    );
    let refs = collect(&mut with_numbered, &[]);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].number, Some(1));
    assert_eq!(refs[0].title, "Florence Pugh Looks");

    // Structured citations also take precedence over unnumbered gallery entries.
    let mut with_structured =
        format!("~~~gallery\n{{\"items\":[{{\"url\":\"{url}\",\"source\":\"W Magazine\"}}]}}\n~~~");
    let refs = collect(
        &mut with_structured,
        &[serde_json::json!({"title":"Structured W","target":{"href":url}})],
    );
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].title, "Structured W");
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

#[cfg(test)]
#[test]
fn web_meta_formats_host_and_short_path() {
    assert_eq!(
        web_meta("https://postgres.dev/docs/pooling/retries"),
        "postgres.dev · docs/pooling"
    );
    assert_eq!(web_meta("https://example.org/"), "example.org");
    assert_eq!(web_meta("https://example.org"), "example.org");
    assert_eq!(web_meta("not a url"), "");
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn citation_selection_toggle_step_and_dismiss_guard(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(640.), px(480.)), |w, cx| {
        let state = cx.new(|cx| CitationSelection::new(cx));
        let sel = state.clone();
        w.defer(cx, move |w, cx| {
            sel.update(cx, |s, cx| {
                s.toggle(4, point(px(120.), px(200.)), w, cx);
                assert!(s.is_open());
                assert_eq!(s.number, Some(4));
                assert_eq!(s.anchor, Some(point(px(120.), px(200.))));
                let seq1 = s.seq;

                // Simulate mouse-down-out on the same [4] chip right before on_link_click.
                s.dismiss(false, Some(point(px(120.), px(200.))), w, cx);
                assert!(!s.is_open());
                s.toggle(4, point(px(122.), px(201.)), w, cx);
                assert!(!s.is_open());

                // Fresh click opens again with a new animation sequence.
                s.toggle(4, point(px(122.), px(201.)), w, cx);
                assert!(s.is_open());
                assert_ne!(s.seq, seq1);

                // Step wraps forward and backward across numbered and unnumbered refs.
                let nums = [Some(4), Some(7), None];
                s.step(0, 1, &nums);
                assert_eq!((s.index, s.number), (Some(1), Some(7)));
                s.step(1, 1, &nums);
                assert_eq!((s.index, s.number), (Some(2), None));
                s.step(2, 1, &nums);
                assert_eq!((s.index, s.number), (Some(0), Some(4)));
                s.step(0, -1, &nums);
                assert_eq!((s.index, s.number), (Some(2), None));

                // Click-away on a different spot does not suppress re-opening [4].
                s.dismiss(false, Some(point(px(500.), px(400.))), w, cx);
                s.toggle(4, point(px(120.), px(200.)), w, cx);
                assert!(s.is_open());
            });
        });
        gpui_component::Root::new(cx.new(|_| EmptyView), w, cx)
    });
    struct EmptyView;
    impl Render for EmptyView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    let ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn citation_bubble_opens_near_click_steps_expands_and_dismisses(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(900.), px(860.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            |_, path, _| {
                if path.starts_with("/api/v1/knowledge/resolve?") {
                    return json!({"links":[{"target":{"id":"page","kind":"artifact","title":"Roadmap","path":"Plans/Roadmap"}}]});
                }
                if path.starts_with("/api/v1/wiki/page?") {
                    return json!({"id":"page","title":"Roadmap","path":"Plans/Roadmap","updated_at":"2026-12-01T15:04:05Z"});
                }
                json!({})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            ws.client = Some(client);
            ws.hub.appearance.still = true;
            let doc = &mut ws.pages[0];
            let body = "Benchmark report [4] and release roadmap [7].\n\nSources:\n4. [Benchmark report](https://example.org/benchmark)\n7. [[Roadmap]]".to_owned();
            doc.meta[1]["body_md"] = json!(body);
            doc.items[1].body_md = body;
            doc.rebuild();
            ws
        });
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    let pill = ui.debug_bounds("sources-pill").unwrap();
    // Locate a real inline citation chip right above the collapsed sources pill.
    let mut clicked = None;
    'search: for dy in [12., 20., 28., 36., 44., 52., 60.] {
        let y = pill.top() - px(dy);
        if y < px(0.) {
            continue;
        }
        let mut x = pill.left() + px(8.);
        while x < pill.left() + px(420.) {
            ui.simulate_click(point(x, y), Default::default());
            ui.run_until_parked();
            if ui.debug_bounds("citation-bubble").is_some() {
                clicked = Some(point(x, y));
                break 'search;
            }
            x += px(8.);
        }
    }
    let click_at = clicked.expect("expected clicking an inline citation chip to open bubble");
    // Bottom pill stays collapsed with zero layout shift.
    assert!(ui.debug_bounds("sources-popup").is_none());
    assert_eq!(ui.debug_bounds("sources-pill").unwrap(), pill);

    let bubble = ui.debug_bounds("citation-bubble").unwrap();
    assert!(bubble.top() >= px(0.) && bubble.bottom() <= px(860.));
    assert!(bubble.left() >= px(0.) && bubble.right() <= px(900.));
    // Anchored near the clicked citation (above or below it).
    assert!(bubble.bottom() <= click_at.y + px(2.) || bubble.top() >= click_at.y - px(2.));
    assert!(ui.debug_bounds("citation-open").is_some());

    // Step with buttons and keyboard arrows.
    let next = ui.debug_bounds("citation-next").unwrap();
    ui.simulate_click(next.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("citation-bubble").is_some());
    let prev = ui.debug_bounds("citation-prev").unwrap();
    ui.simulate_click(prev.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("citation-bubble").is_some());

    ui.simulate_keystrokes("right");
    ui.run_until_parked();
    assert!(ui.debug_bounds("citation-bubble").is_some());
    ui.simulate_keystrokes("left");
    ui.run_until_parked();
    assert!(ui.debug_bounds("citation-bubble").is_some());

    // Expand all sources inside the bubble, then go back to focused card.
    let all = ui.debug_bounds("citation-all-sources").unwrap();
    ui.simulate_click(all.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("source-card-0").is_some());
    assert!(ui.debug_bounds("sources-popup").is_none());
    let back = ui.debug_bounds("citation-single-back").unwrap();
    ui.simulate_click(back.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("citation-open").is_some());

    // Escape dismisses the bubble without opening the bottom pill.
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(ui.debug_bounds("citation-bubble").is_none());
    assert!(ui.debug_bounds("sources-popup").is_none());
    assert_eq!(ui.debug_bounds("sources-pill").unwrap(), pill);
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn citation_bubble_flips_above_near_bottom_and_clamps_near_edge(cx: &mut TestAppContext) {
    struct AnchorHarness {
        selection: Entity<CitationSelection>,
        still: bool,
    }
    impl Render for AnchorHarness {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let sel = self.selection.read(cx);
            let overlay = sel.is_open().then(|| {
                let anchor = sel.anchor.unwrap_or_else(|| point(px(320.), px(260.)));
                let viewport = w.viewport_size();
                let preferred = if anchor.y > viewport.height * 0.5 {
                    gpui_base::Placement::Top
                } else {
                    gpui_base::Placement::Bottom
                };
                let placed_above = Rc::new(Cell::new(preferred == gpui_base::Placement::Top));
                let placed_above_cb = placed_above.clone();
                let tip = Rc::new(Cell::new(anchor.x));
                let body = div()
                    .w((viewport.width - px(42.)).min(px(392.)))
                    .h(px(140.))
                    .child("Citation preview");
                let card = bubble::surface_frame(placed_above, tip, body)
                    .id("citation-bubble")
                    .debug_selector(|| "citation-bubble".into())
                    .role(Role::Dialog);
                let animated = bubble::animate(
                    card,
                    ("citation-bubble-enter", sel.seq),
                    preferred == gpui_base::Placement::Top,
                    self.still,
                    cx,
                );
                deferred(
                    gpui_base::Positioner::side(Bounds::centered_at(
                        anchor,
                        size(px(12.), px(18.)),
                    ))
                    .placement(preferred)
                    .align(gpui_base::Align::Center)
                    .offset(px(11.))
                    .margin(px(12.))
                    .occlude()
                    .on_position(move |resolved| {
                        if let Some(p) = resolved.placement {
                            placed_above_cb.set(p == gpui_base::Placement::Top);
                        }
                    })
                    .child(animated),
                )
                .with_priority(gpui_base::POPUP_PRIORITY)
            });
            div().size_full().children(overlay)
        }
    }

    cx.update(gpui_component::init);
    let selection = cx.new(|cx| CitationSelection::new(cx));
    let sel = selection.clone();
    let handle = cx.open_window(size(px(640.), px(520.)), |w, cx| {
        let view = cx.new(|_| AnchorHarness {
            selection: sel,
            still: true,
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);

    // Lower half -> flips above anchor.
    let _ = ui.update_window(handle.into(), |_, w, cx| {
        selection.update(cx, |s, cx| s.open(2, point(px(320.), px(440.)), w, cx));
        w.refresh();
    });
    ui.run_until_parked();
    let b = ui.debug_bounds("citation-bubble").unwrap();
    assert!(b.bottom() < px(440.), "expected above 440, got {b:?}");
    assert!(b.top() >= px(0.));

    // Upper half -> opens below anchor.
    let _ = ui.update_window(handle.into(), |_, w, cx| {
        selection.update(cx, |s, cx| s.open(2, point(px(320.), px(90.)), w, cx));
        w.refresh();
    });
    ui.run_until_parked();
    let b = ui.debug_bounds("citation-bubble").unwrap();
    assert!(b.top() > px(90.), "expected below 90, got {b:?}");
    assert!(b.bottom() <= px(520.));

    // Near right edge -> clamps horizontally inside the viewport.
    let _ = ui.update_window(handle.into(), |_, w, cx| {
        selection.update(cx, |s, cx| s.open(2, point(px(620.), px(120.)), w, cx));
        w.refresh();
    });
    ui.run_until_parked();
    let b = ui.debug_bounds("citation-bubble").unwrap();
    assert!(b.right() <= px(640.), "expected clamped <= 640, got {b:?}");
    assert!(b.left() >= px(0.));
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn citation_bubble_retry_keeps_bubble_open(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(gpui_component::init);
    let reads = Rc::new(Cell::new(0));
    let attempts = reads.clone();
    let handle = cx.open_window(size(px(900.), px(860.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |_, path, _| {
                if path.starts_with("/api/v1/knowledge/resolve?") {
                    attempts.set(attempts.get() + 1);
                    if attempts.get() == 1 {
                        return json!({"unavailable":true});
                    }
                    return json!({"links":[{"target":{"id":"page","kind":"artifact","title":"Roadmap"}}]});
                }
                json!({})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            ws.client = Some(client);
            ws.hub.appearance.still = true;
            let doc = &mut ws.pages[0];
            let body = "Release roadmap [7].\n\nSources:\n7. [[Roadmap]]".to_owned();
            doc.meta[1]["body_md"] = json!(body);
            doc.items[1].body_md = body;
            doc.rebuild();
            ws
        });
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    let pill = ui.debug_bounds("sources-pill").unwrap();
    let mut opened = false;
    'search: for dy in [12., 20., 28., 36., 44., 52., 60.] {
        let y = pill.top() - px(dy);
        if y < px(0.) {
            continue;
        }
        let mut x = pill.left() + px(8.);
        while x < pill.left() + px(280.) {
            ui.simulate_click(point(x, y), Default::default());
            ui.run_until_parked();
            if ui.debug_bounds("citation-bubble").is_some() {
                opened = true;
                break 'search;
            }
            x += px(8.);
        }
    }
    assert!(opened, "expected clicking [7] to open citation bubble");
    let retry = ui.debug_bounds("retry-source").unwrap();
    ui.simulate_click(retry.center(), Default::default());
    ui.run_until_parked();
    assert_eq!(reads.get(), 2);
    assert!(ui.debug_bounds("retry-source").is_none());
    assert!(ui.debug_bounds("citation-bubble").is_some());
    assert!(ui.debug_bounds("sources-popup").is_none());

    // Clicking outside dismisses the bubble without opening the bottom pill.
    ui.simulate_click(point(px(820.), px(120.)), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("citation-bubble").is_none());
    assert!(ui.debug_bounds("sources-popup").is_none());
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
