//! Only render interactive references from an authenticated assistant row.
//! Text inside quoted code and in user messages stays literal.
use super::*;
use gpui_kit_assets::IconName as Glyph;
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
    ws.pages[ws.nav.current()]
        .canvases
        .iter()
        .any(|v| v["id"] == id)
}

// Window-local element state is keyed by the message and target. A stale read
// cannot redirect a later message, and no arbitrary URL receives credentials.
fn metadata(path: String, reply: &Reply, w: &mut Window, cx: &mut App) -> Value {
    let Some(client) = reply
        .owner
        .upgrade()
        .and_then(|o| o.read(cx).client.clone())
    else {
        return Value::Null;
    };
    let mut hash = DefaultHasher::new();
    (reply, &path).hash(&mut hash);
    let state = w.use_keyed_state(("chat-reference", hash.finish() as usize), cx, |w, cx| {
        let rx = client.request(Method::GET, path, None);
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(data)) = rx.recv().await {
                let _ = this.update_in(cx, |state, w, cx| {
                    *state = data;
                    cx.notify();
                    w.refresh()
                });
            }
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
    panel()
        .child(style::badge("PDF", style::RED, Glyph::BookOpen))
        .child(title.clone())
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
        )
}

#[derive(Clone, Debug, PartialEq)]
enum Destination {
    Page(String),
    Web(String),
    Local(String),
}
struct Reference {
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
            title: title.to_owned(),
            to,
        });
    }
    let mut unique = Vec::new();
    for r in refs {
        if !unique.iter().any(|o: &Reference| o.to == r.to) {
            unique.push(r)
        }
    }
    unique
}

pub(super) fn strip(
    text: &mut String,
    id: usize,
    streaming: bool,
    w: &mut Window,
    cx: &mut App,
) -> Option<Div> {
    if streaming {
        return None;
    }
    let reply = Reply::for_body(id, text, w, cx)?;
    let owner = reply.owner.upgrade()?;
    let ws = owner.read(cx);
    let d = reply.current(ws)?;
    let meta = d.meta.get(id)?;
    let refs = collect(
        text,
        meta["citations"].as_array().map_or(&[], Vec::as_slice),
    );
    if refs.is_empty() {
        return None;
    }
    let mut row = div().flex().flex_wrap().gap_2().w_full();
    for (n, r) in refs.into_iter().enumerate() {
        let target = reply.clone();
        let key = format!("reference-{id}-{n}");
        let mut label = r.title;
        let mut badge = style::BLUE;
        let mut to = r.to;
        if let Destination::Page(path) = &to {
            badge = style::VIOLET;
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("ref", path)
                .finish();
            let info = metadata(format!("/api/v1/knowledge/resolve?{query}"), &reply, w, cx);
            let link = &info["links"][0]["target"];
            if matches!(field(link, "kind"), "artifact" | "section")
                && !field(link, "id").is_empty()
            {
                to = Destination::Local(format!("/knowledge/{}", field(link, "id")));
                if !field(link, "title").is_empty() {
                    label = field(link, "title").to_owned()
                }
            }
        }
        let hint = match &to {
            Destination::Page(s) | Destination::Web(s) | Destination::Local(s) => s.clone(),
        };
        row = row.child(
            Button::new(key)
                .small()
                .tooltip(hint)
                .child(style::icon(Glyph::BookOpen, badge, 13.))
                .label(label.chars().take(60).collect::<String>())
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    let _ = target.owner.update(cx, |ws, cx| {
                        if target.current(ws).is_none() {
                            return;
                        }
                        match &to {
                            Destination::Web(url) => cx.open_url(url),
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
    }
    Some(row)
}

#[cfg(test)]
#[cfg(test)]
#[test]
fn references_are_deduplicated_and_inert_in_code() {
    let mut text="See [[Roadmap]].\n\n~~~text\n[[Hidden]]\n~~~\n\nSources:\n1. [Docs](https://example.com/docs)\n2. [[Roadmap]]".to_string();
    let refs = collect(
        &mut text,
        &[serde_json::json!({"target":{"href":"file:///bad"}})],
    );
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0].to, Destination::Page("Roadmap".into()));
    assert_eq!(
        refs[1].to,
        Destination::Web("https://example.com/docs".into())
    );
    assert!(!text.contains("Sources:"));
}
