use super::*;
use crate::live::{Client, media::Preview};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use std::collections::HashMap;
use vesper_client_scenes::embeds::*;
use vesper_transport::Method;

pub(super) enum Content {
    Mockup(EmMockupCard),
    App(String),
    SavedApp(String),
    Pdf(String),
    Canvas(String),
}

pub(super) fn parse(language: &str, source: &str) -> Option<Content> {
    if matches!(language, "canvas" | "pdf") {
        use vesper_client_store::chat_stream::transcript::{
            CsSegment, cs_parse_transcript_segments,
        };
        if source.len() > 128 {
            return None;
        }
        let code = format!("~~~{language}\n{source}\n~~~");
        return match cs_parse_transcript_segments(code, vec![], false, false)
            .segments
            .as_slice()
        {
            [CsSegment::Canvas { id }] => Some(Content::Canvas(id.clone())),
            [CsSegment::Pdf { id }] => Some(Content::Pdf(id.clone())),
            _ => None,
        };
    }
    match em_block_classify(Some(language.to_owned()))? {
        EmBlockKind::Mockup => em_mockup_parse(source.to_owned()).map(Content::Mockup),
        EmBlockKind::App
            if !source.trim().is_empty() && source.len() <= crate::live::media::MAX_HTML =>
        {
            if let Some(id) = source.trim().strip_prefix("library:") {
                if id.len() > 64
                    || id.is_empty()
                    || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
                return Some(Content::SavedApp(id.into()));
            }
            Some(Content::App(source.into()))
        }
        _ => None,
    }
}

#[derive(IntoElement)]
pub(super) struct View(pub(super) Arc<Content>, pub(super) Reply);

impl RenderOnce for View {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(owner) = self.1.owner.upgrade() else {
            return div();
        };
        let ws = owner.read(cx);
        if self.1.current(ws).is_none() {
            return div();
        }
        match self.0.as_ref() {
            Content::Canvas(id) => references::canvas(self.1, id, ws),
            Content::Pdf(id) => references::pdf(self.1, id, w, cx),
            Content::Mockup(card) => {
                let Some(client) = ws.client.clone() else {
                    return panel().child("Sign in to view this mockup");
                };
                let me = ws.account.name.clone();
                let state = w.use_state(cx, |w, cx| {
                    let note = cx.new(|cx| InputState::new(w, cx).placeholder("Review note"));
                    cx.observe_in(&note, w, |_: &mut Review, _, w, _| w.refresh())
                        .detach();
                    let mut review = Review {
                        card: card.clone(),
                        reply: self.1,
                        client,
                        note,
                        standing: EmMockupStanding::Missing,
                        title: card.title.clone(),
                        data: Value::Null,
                        me,
                        shown: card.version_id.clone(),
                        zoom: 0.,
                        images: HashMap::new(),
                        busy: false,
                        error: None,
                        requesting: false,
                    };
                    review.load(None, w, cx);
                    review
                });
                let viewer = viewer::Viewer::new(w, cx);
                viewer.wrap(state.read(cx).panel(&state, &viewer, cx), cx)
            }
            Content::SavedApp(id) => {
                if ws.client.is_none() {
                    return panel()
                        .child(muted("Reconnect to load the preview.".into()))
                        .child(
                            Button::new("connect-preview")
                                .small()
                                .label("Reconnect")
                                .on_click(move |_, w, cx| {
                                    owner.update(cx, |ws, cx| ws.hub_open("/setup", w, cx));
                                }),
                        );
                }
                let attempt = w.use_state(cx, |_, _| 0usize);
                let item = references::lookup(
                    format!("/api/v1/library/{id}"),
                    &self.1,
                    *attempt.read(cx),
                    w,
                    cx,
                );
                if item["unavailable"] == true {
                    return panel()
                        .child(muted("Couldn’t load this preview.".into()))
                        .child(
                            Button::new("retry-preview")
                                .small()
                                .label("Retry")
                                .debug_selector(|| "retry-preview".into())
                                .on_click(move |_, w, cx| {
                                    attempt.update(cx, |n, cx| {
                                        *n += 1;
                                        cx.notify();
                                    });
                                    w.refresh();
                                }),
                        );
                }
                let ws = owner.read(cx);
                if item.is_null() {
                    return panel().child(muted("Loading interactive preview…".into()));
                }
                let chat = self.1.current(ws).and_then(|d| d.existing.as_deref());
                let Some(path) = saved_app_path(&item, id, chat) else {
                    return panel().child(muted(
                        "This preview is unavailable in this conversation.".into(),
                    ));
                };
                {
                    let Some(client) = ws.client.clone() else {
                        return panel().child("Reconnect to load the preview");
                    };
                    div().child(inline::Attachment {
                        path,
                        client,
                        hidden: ws.hide_preview(),
                    })
                }
            }
            Content::App(source) => embed::inline(source, ws.hide_preview(), w, cx),
        }
    }
}

// Only a generated HTML result from this conversation can be embedded.
// A Markdown URL, an upload or a reference to a different chat is inert.
fn saved_app_path(item: &Value, id: &str, chat: Option<&str>) -> Option<String> {
    let chat = chat.filter(|v| !v.is_empty())?;
    if item["id"] != id
        || item["chat_id"] != chat
        || item["source"] != "generated"
        || item["kind"] != "file"
        || !(1..=crate::live::media::MAX_HTML as u64).contains(&item["size_bytes"].as_u64()?)
    {
        return None;
    }
    let path = format!("/api/v1/library/{id}/content");
    let mut file = item.clone();
    file["url"] = Value::String(path);
    crate::live::media::assistant_html(&file, "assistant")
}

#[cfg(test)]
#[test]
fn saved_app_requires_an_explicit_reference_and_this_chats_generated_html() {
    use serde_json::json;
    assert!(matches!(
        parse("app", "library:abc-1"),
        Some(Content::SavedApp(_))
    ));
    assert!(parse("app", "library:../x").is_none());
    assert!(parse("html", "library:abc-1").is_none());
    let mut file = json!({"id":"abc-1","chat_id":"a","kind":"file","source":"generated","size_bytes":1024,"content_type":"text/plain; charset=utf-8","filename":"example.HTML"});
    let path = |v: &Value| saved_app_path(v, "abc-1", Some("a"));
    assert_eq!(
        path(&file).as_deref(),
        Some("/api/v1/library/abc-1/content")
    );
    assert!(saved_app_path(&file, "abc-1", Some("b")).is_none());
    assert!(saved_app_path(&file, "abc-1", None).is_none());
    for (key, value) in [
        ("id", json!("other")),
        ("source", json!("upload")),
        ("kind", json!("image")),
        ("filename", json!("note.txt")),
        ("size_bytes", json!(1048577)),
    ] {
        let last = file[key].take();
        file[key] = value;
        assert!(path(&file).is_none());
        file[key] = last;
    }
}

struct Review {
    card: EmMockupCard,
    reply: Reply,
    client: Client,
    note: Entity<InputState>,
    standing: EmMockupStanding,
    title: String,
    /// The last artifact response: versions, notes, reviews and pins.
    data: Value,
    /// The signed-in person's name, so their own review reads "by you".
    me: String,
    /// The version on screen. Reviews still post only to `card.version_id`.
    shown: String,
    zoom: f32,
    images: HashMap<String, Drawing>,
    busy: bool,
    error: Option<&'static str>,
    requesting: bool,
}

#[derive(Clone)]
struct Drawing {
    image: Arc<Image>,
    /// Width over height, from the PNG header; pins are placed against it.
    ratio: f32,
    width: f32,
}

fn png_ratio(bytes: &[u8]) -> Option<f32> {
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let side = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap_or_default());
    let (w, h) = (side(16), side(20));
    (w > 0 && h > 0).then(|| w as f32 / h as f32)
}

/// "just now", "12m ago", "2:14 PM" today, otherwise "Dec 16".
fn stamp(at: &Value, relative: bool) -> String {
    let Some(t) = at.as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()) else {
        return String::new();
    };
    let elapsed = jiff::Timestamp::now().duration_since(t).as_secs();
    if relative && elapsed < 60 {
        return "just now".into();
    }
    if relative && elapsed < 3600 {
        return format!("{}m ago", elapsed / 60);
    }
    let local = t.to_zoned(jiff::tz::TimeZone::system());
    let today = local.date() == jiff::Zoned::now().date();
    local
        .strftime(if today { "%-I:%M %p" } else { "%b %-d" })
        .to_string()
}

fn standing(card: &EmMockupCard, data: &Value) -> EmMockupStanding {
    if data["type"] != "mockup" || data["id"] != card.artifact_id {
        return EmMockupStanding::Missing;
    }
    let versions = data["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            Some(EmMockupVersion {
                id: v["id"].as_str()?.into(),
                label: v["label"].as_str()?.into(),
                review: v["review"]["state"].as_str().map(str::to_string),
            })
        })
        .collect();
    em_mockup_standing(
        card.version_id.clone(),
        data["current_version"]["id"]
            .as_str()
            .unwrap_or_default()
            .into(),
        versions,
    )
}

impl Review {
    fn load(&mut self, submission: Option<Value>, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.error = None;
        self.busy = true;
        let card = self.card.clone();
        let client = self.client.clone();
        let reply = self.reply.clone();
        let expected = self.standing.clone();
        let shown = self.shown.clone();
        let needs_image = !self.images.contains_key(&shown);
        let submitted = submission.is_some();
        cx.spawn_in(w, async move |this, cx| {
            let path = format!("/api/v1/artifacts/{}", card.artifact_id);
            let reviewed = format!("{path}/versions/{}/review", card.version_id);
            let preview = format!("{path}/versions/{shown}/content");
            let result = async {
                let fetch = || client.request(Method::GET, path.clone(), None);
                let mut data = fetch().recv().await.map_err(|_| "Disconnected")??;
                if let Some(body) = submission {
                    let current = standing(&card, &data);
                    if current != expected || !matches!(current, EmMockupStanding::Current { .. }) {
                        return Err("The version or review changed. Refresh before reviewing.");
                    }
                    let valid = reply
                        .owner
                        .read_with(cx, |ws, _| reply.current(ws).is_some())
                        .unwrap_or(false);
                    if !valid || this.upgrade().is_none() {
                        return Err("Chat changed");
                    }
                    client
                        .request(Method::POST, reviewed, Some(body))
                        .recv()
                        .await
                        .map_err(|_| "Disconnected")??;
                    data = fetch()
                        .recv()
                        .await
                        .map_err(|_| "Refresh to check review status")??;
                }
                let status = standing(&card, &data);
                if status == EmMockupStanding::Missing {
                    return Err("Mockup version unavailable");
                }
                let image = if needs_image {
                    let Preview::Png(bytes) = client
                        .preview(preview)
                        .recv()
                        .await
                        .map_err(|_| "Disconnected")??
                    else {
                        return Err("Preview unavailable");
                    };
                    let ratio = png_ratio(&bytes).ok_or("Preview unavailable")?;
                    Some(Drawing {
                        width: u32::from_be_bytes(
                            bytes[16..20]
                                .try_into()
                                .map_err(|_| "Preview unavailable")?,
                        ) as f32,
                        image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                        ratio,
                    })
                } else {
                    None
                };
                Ok((data, status, image))
            }
            .await;
            let _ = this.update_in(cx, |s, w, cx| {
                s.busy = false;
                match result {
                    Ok((data, status, image)) => {
                        s.standing = status;
                        if let Some(image) = image {
                            s.images.insert(shown, image);
                        }
                        s.title = data["title"].as_str().unwrap_or(&s.card.title).into();
                        s.data = data;
                        if submitted {
                            s.requesting = false;
                            s.note.update(cx, |n, cx| n.set_value("", w, cx))
                        }
                        // The person switched versions while this load ran.
                        if !s.images.contains_key(&s.shown) {
                            s.load(None, w, cx)
                        }
                    }
                    Err(e) => s.error = Some(e),
                }
                s.refresh(w, cx);
            });
        })
        .detach();
    }
    fn refresh(&self, w: &mut Window, cx: &mut App) {
        if let Some(owner) = self.reply.owner.upgrade()
            && let Some(doc) = self.reply.current(owner.read(cx))
        {
            doc.scroll.invalidate()
        }
        w.refresh();
    }

    fn send(&mut self, changes: bool, w: &mut Window, cx: &mut Context<Self>) {
        let note = if changes {
            self.note.read(cx).value().trim().to_string()
        } else {
            String::new()
        };
        if em_mockup_can_send(changes, note.clone()) {
            let decision = if changes {
                "changes_requested"
            } else {
                "approved"
            };
            self.load(
                Some(serde_json::json!({"decision":decision,"note":note})),
                w,
                cx,
            )
        }
    }

    fn show(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        self.zoom = 0.;
        self.shown = id;
        self.requesting = false;
        if !self.images.contains_key(&self.shown) {
            self.load(None, w, cx)
        }
    }

    /// Versions oldest first, for the switch.
    fn versions(&self) -> Vec<&Value> {
        let mut versions: Vec<&Value> = self.data["versions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["id"].is_string())
            .collect();
        versions.sort_by_key(|v| v["seq"].as_i64().unwrap_or_default());
        versions
    }

    fn version(&self, id: &str) -> Option<&Value> {
        self.versions().into_iter().find(|v| v["id"] == id)
    }

    fn panel(&self, state: &Entity<Self>, viewer: &viewer::Viewer, cx: &App) -> Div {
        let act = |action: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let target = state.clone();
            move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                target.update(cx, |s, cx| {
                    action(s, w, cx);
                    s.refresh(w, cx)
                });
            }
        };
        let button = |id: &'static str, label: &'static str| {
            let b = Button::new(id);
            #[cfg(all(test, feature = "snapshots"))]
            let b = b.debug_selector(move || format!("mockup-{id}"));
            b.label(label).disabled(self.busy)
        };
        let shown = self.version(&self.shown);
        fn label(v: Option<&Value>) -> &str {
            v.and_then(|v| v["label"].as_str()).unwrap_or_default()
        }
        let author = shown
            .and_then(|v| v["created_by"]["name"].as_str())
            .or(self.data["author"]["name"].as_str())
            .unwrap_or_default();
        let byline = [
            "Mockup".to_string(),
            author.to_string(),
            stamp(
                &shown.map_or(Value::Null, |v| v["created_at"].clone()),
                true,
            ),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");

        // Header: one compact row of identity, versions and the two quiet tools.
        let mut controls = div().flex().flex_none().items_center().gap(px(8.));
        let versions = self.versions();
        if versions.len() > 1 {
            let mut switch = div()
                .flex()
                .items_center()
                .gap(px(2.))
                .p(px(3.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(style::LINE))
                .bg(rgb(style::SUNKEN));
            for (index, v) in versions.iter().enumerate() {
                let id = v["id"].as_str().unwrap_or_default().to_string();
                let selected = id == self.shown;
                let target = state.clone();
                switch = switch.child(
                    div()
                        .id(("mockup-version", index))
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .when(selected, |d| {
                            d.bg(rgb(style::SELECTED))
                                .text_color(rgb(style::BLUE))
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!selected, |d| {
                            d.text_color(rgb(style::SOFT))
                                .font_weight(FontWeight::MEDIUM)
                                .hover(|d| d.text_color(rgb(TEXT)))
                        })
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            let id = id.clone();
                            target.update(cx, |s, cx| {
                                s.show(id, w, cx);
                                s.refresh(w, cx)
                            });
                        })
                        .child(label(Some(*v)).to_string()),
                );
            }
            controls = controls.child(switch);
        } else if !label(shown).is_empty() {
            controls = controls.child(
                div()
                    .px(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(style::SOFT))
                    .child(label(shown).to_string()),
            );
        }
        if viewer.full || self.images.contains_key(&self.shown) {
            controls = controls.child(viewer.button());
        }
        let target = state.clone();
        controls = controls.child(viewer::more().dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |menu, _, _| {
                let target = target.clone();
                menu.item(PopupMenuItem::new("Refresh").on_click(move |_, w, cx| {
                    target.update(cx, |s, cx| {
                        s.load(None, w, cx);
                        s.refresh(w, cx)
                    })
                }))
            },
        ));
        let header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(34.))
                    .rounded(px(9.))
                    .bg(rgb(style::SELECTED))
                    .child(style::icon(
                        gpui_kit_assets::IconName::Sparkles,
                        style::BLUE,
                        18.,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(style::SOFT))
                            .child(byline),
                    ),
            )
            .child(controls);
        let mut base = style::review_panel(style::BLUE)
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .child(header);

        // What changed: the version's own note, only when there is one.
        if let Some(v) = shown
            && let Some(note) = v["note"].as_str().map(str::trim).filter(|n| !n.is_empty())
        {
            base = base.child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .rounded(px(8.))
                    .bg(rgb(style::RAISED))
                    .overflow_hidden()
                    .child(div().flex_none().w(px(3.)).h(px(30.)).bg(rgb(style::BLUE)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .px(px(11.))
                            .py(px(7.))
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(
                                StyledText::new(format!(
                                    "What changed in {}  ·  {note}",
                                    label(shown)
                                ))
                                .with_highlights([(
                                    0.."What changed in ".len() + label(shown).len(),
                                    HighlightStyle {
                                        color: Some(rgb(TEXT).into()),
                                        font_weight: Some(FontWeight::SEMIBOLD),
                                        ..Default::default()
                                    },
                                )]),
                            ),
                    ),
            );
        }

        // Preview: the whole card width, pins numbered on the drawing itself.
        let pins: Vec<(f32, f32, String)> = shown
            .and_then(|v| v["review"]["pins"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some((
                    p["x"].as_f64()?.clamp(0., 1.) as f32,
                    p["y"].as_f64()?.clamp(0., 1.) as f32,
                    p["text"].as_str()?.to_string(),
                ))
            })
            .collect();
        let frame = div()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(style::LINE))
            .bg(rgb(style::SUNKEN))
            .overflow_hidden();
        base = base.child(match self.images.get(&self.shown) {
            Some(drawing) => {
                // Compact cards cap tall drawings at 60% of the card width.
                let available = (f32::from(viewer.size.width) - 36.).max(1.);
                let height = (f32::from(viewer.size.height) - 236.).max(140.);
                let intrinsic = drawing.width;
                let fit = available.min(height * drawing.ratio) / intrinsic;
                let ratio = if self.zoom == 0. { fit } else { self.zoom };
                let mut sheet = div()
                    .relative()
                    .flex_none()
                    .when(viewer.full, |v| v.w(px(intrinsic * ratio)))
                    .when(!viewer.full, |v| {
                        v.w(relative((drawing.ratio * 0.6).min(1.)))
                    })
                    .aspect_ratio(drawing.ratio)
                    .child(
                        img(drawing.image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    );
                for (index, (x, y, text)) in pins.into_iter().enumerate() {
                    sheet = sheet.child(
                        div()
                            .id(("mockup-pin", index))
                            .absolute()
                            .left(relative(x))
                            .top(relative(y))
                            .ml(px(-11.))
                            .mt(px(-11.))
                            .size(px(22.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(style::BLUE))
                            .text_color(rgb(BG))
                            .text_size(px(12.))
                            .font_weight(FontWeight::BOLD)
                            .tooltip(move |w, cx| {
                                gpui_component::tooltip::Tooltip::new(text.clone()).build(w, cx)
                            })
                            .child((index + 1).to_string()),
                    );
                }
                let frame = frame.id("mockup-preview").relative().flex();
                if viewer.full {
                    let target = state.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .items_center()
                        .w_full()
                        .child(style::contain_scroll(
                            "scroll-mockup-preview",
                            frame.h(px(height)).overflow_scroll().child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(available.max(intrinsic * ratio)))
                                    .h(px(height.max(intrinsic * ratio / drawing.ratio)))
                                    .child(sheet),
                            ),
                        ))
                        .child(viewer::zoom_controls(self.zoom, fit, move |zoom, w, cx| {
                            target.update(cx, |s, cx| {
                                s.zoom = zoom;
                                s.refresh(w, cx)
                            })
                        }))
                        .into_any_element()
                } else {
                    let viewer = viewer.clone();
                    frame
                        .justify_center()
                        .cursor_pointer()
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            viewer.toggle(w, cx)
                        })
                        .child(sheet)
                        .into_any_element()
                }
            }
            None => frame
                .h(px(200.))
                .flex()
                .items_center()
                .justify_center()
                .child(muted(if self.busy {
                    "Loading mockup…".into()
                } else {
                    "Preview unavailable".into()
                }))
                .into_any_element(),
        });
        if let Some(note) = shown
            .and_then(|v| v["review"]["note"].as_str())
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            base = base.child(muted(note.to_string()));
        }

        // Footer: where the review stands on the left, the decision on the right.
        let mut footer = div().flex().flex_wrap().items_center().gap(px(10.));
        let reviewable = self.shown == self.card.version_id;
        let review = match &self.standing {
            EmMockupStanding::Current { review, .. } if reviewable => Some(*review),
            _ => None,
        };
        if let Some(v) = shown {
            let state = match v["review"]["state"].as_str() {
                Some("approved") => EmMockupReview::Approved,
                Some("changes_requested") => EmMockupReview::ChangesRequested,
                _ => EmMockupReview::Pending,
            };
            let current = &self.data["current_version"];
            let superseded = (current["id"] != v["id"]).then(|| label(Some(current)).to_string());
            let reviewer = match v["review"]["reviewed_by"]["name"].as_str() {
                Some(name) if name == self.me => "you",
                Some(name) => name,
                None => "",
            };
            let text = em_mockup_status_label(
                state,
                superseded.clone(),
                reviewer.into(),
                stamp(&v["review"]["reviewed_at"], false),
            );
            let (fill, ink, mark) = match (state, &superseded) {
                (EmMockupReview::Approved, _) => (style::POSITIVE, style::GREEN, true),
                (EmMockupReview::ChangesRequested, _) => (style::NEGATIVE, style::RED, false),
                (EmMockupReview::Pending, None) => (style::CAUTION, style::ORANGE, false),
                (EmMockupReview::Pending, Some(_)) => (style::RAISED, style::SOFT, false),
            };
            footer = footer.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(7.))
                    .h(px(26.))
                    .px(px(11.))
                    .rounded_full()
                    .bg(rgb(fill))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(ink))
                    .child(if mark {
                        style::icon(gpui_kit_assets::IconName::Check, ink, 13.).into_any_element()
                    } else {
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(rgb(ink))
                            .into_any_element()
                    })
                    .child(text),
            );
            let comments = em_mockup_comment_count(
                v["review"]["pins"].as_array().map_or(0, |p| p.len()) as u32,
            );
            if !comments.is_empty() {
                footer = footer.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(style::SOFT))
                        .child(comments),
                );
            }
        }
        footer = footer.child(div().flex_1());
        if let Some(e) = self.error {
            footer = footer.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(style::RED))
                    .child(e),
            );
        } else if self.busy {
            footer = footer.child(muted("Loading…".into()));
        }
        if !reviewable && self.version(&self.card.version_id).is_some() {
            let back = format!("Back to {}", label(self.version(&self.card.version_id)));
            let target = state.clone();
            let id = self.card.version_id.clone();
            footer = footer.child(Button::new("mockup-back").ghost().label(back).on_click(
                move |_, w, cx| {
                    cx.stop_propagation();
                    let id = id.clone();
                    target.update(cx, |s, cx| {
                        s.show(id, w, cx);
                        s.refresh(w, cx)
                    });
                },
            ));
            return base.child(footer);
        }
        let Some(review) = review else {
            return base.child(footer);
        };
        if self.requesting {
            let note = self.note.read(cx).value().trim().to_string();
            let valid = em_mockup_can_send(true, note);
            return base
                .child(Input::new(&self.note))
                .child(muted("Submitting a review may resume waiting runs.".into()))
                .child(
                    footer
                        .child(
                            button("cancel", "Cancel")
                                .outline()
                                .on_click(act(|s, _, _| s.requesting = false)),
                        )
                        .child(
                            button("submit", "Send request")
                                .primary()
                                .disabled(self.busy || !valid)
                                .on_click(act(|s, w, cx| s.send(true, w, cx))),
                        ),
                );
        }
        let start = act(|s, w, cx| {
            s.requesting = true;
            s.note.update(cx, |n, cx| n.focus(w, cx))
        });
        if review == EmMockupReview::Approved {
            // Approved: only a quiet way back.
            return base.child(
                footer.child(
                    button("changes", "Request changes")
                        .ghost()
                        .text_color(rgb(style::SOFT))
                        .on_click(start),
                ),
            );
        }
        base.child(
            footer
                .child(
                    button("changes", "Request changes")
                        .outline()
                        .on_click(start),
                )
                .child(
                    button("approve", "Approve")
                        .primary()
                        .on_click(act(|s, w, cx| s.send(false, w, cx))),
                ),
        )
    }
}

#[cfg(test)]
#[test]
fn reviews_are_bound_to_the_artifact_and_exact_version() {
    use serde_json::json;
    let mut card = EmMockupCard {
        artifact_id: "a".into(),
        version_id: "one".into(),
        title: String::new(),
    };
    let data = json!({"id":"a","type":"mockup","current_version":{"id":"two"},"versions":[{"id":"one","label":"1"},{"id":"two","label":"2","review":{"state":"approved"}}]});
    assert!(matches!(
        standing(&card, &data),
        EmMockupStanding::Superseded { .. }
    ));
    card.version_id = "two".into();
    assert!(matches!(
        standing(&card, &data),
        EmMockupStanding::Current {
            review: EmMockupReview::Approved,
            ..
        }
    ));
    card.artifact_id = "b".into();
    assert_eq!(standing(&card, &data), EmMockupStanding::Missing);
    assert!(parse("mockup", r#"{"artifact_id":"../","version_id":"a"}"#).is_none());
    assert!(parse("html-app", "<div>Hi</div>").is_some());
    assert!(parse("html", "<script/>").is_none());
}

#[cfg(test)]
#[test]
fn pins_are_placed_against_the_png_header_size() {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(1520u32.to_be_bytes());
    png.extend(686u32.to_be_bytes());
    assert!((png_ratio(&png).unwrap() - 1520. / 686.).abs() < 1e-4);
    assert!(png_ratio(&png[..20]).is_none());
    let mut empty = png.clone();
    empty[20..24].copy_from_slice(&0u32.to_be_bytes());
    assert!(png_ratio(&empty).is_none());
    assert!(png_ratio(b"GIF89a not a png at all.").is_none());
    assert_eq!(stamp(&Value::Null, true), "");
    let now = jiff::Timestamp::now().to_string();
    assert_eq!(stamp(&Value::String(now), true), "just now");
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn assistant_fence_requires_confirmation_and_posts_to_the_shown_version(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(gpui_component::init);
    let id = "12345678-1234-4012-8111-123456789012";
    let version = "22222222-1234-4012-8111-123456789012";
    let mut requests = None;
    let handle = cx.open_window(size(px(1120.), px(1040.)), |w, cx| {
        let (client, rx) = crate::live::review_fixture(
            cx,
            json!({
                "type":"mockup","id":id,"title":"Release review","current_version":{"id":version},
                "versions":[{"id":version,"label":"v1","review":{"state":"pending"}}]
            }),
        );
        requests = Some(rx);
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            let card = json!({"artifact_id":id,"version_id":version});
            ws.pages[0].page.messages[1].body = format!("Review this\n\n~~~mockup\n{card}\n~~~");
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let requests = requests.unwrap();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    // A blank change request must not send a decision, even on click;
    // Approve is the one primary action and sends at once.
    for id in [
        "mockup-changes",
        "mockup-submit",
        "mockup-cancel",
        "mockup-approve",
    ] {
        assert!(requests.is_empty());
        let bounds = visual
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    }
    let (path, body) = requests.try_recv().unwrap();
    assert_eq!(
        path,
        format!("/api/v1/artifacts/{id}/versions/{version}/review")
    );
    assert_eq!(body, json!({"decision":"approved","note":""}));
    assert!(requests.is_empty());
}

#[cfg(test)]
#[test]
fn references_accept_only_the_swift_transcript_id_format() {
    let id = "12345678-1234-4012-8111-123456789012";
    assert!(matches!(parse("pdf",id),Some(Content::Pdf(v)) if v==id));
    assert!(matches!(parse("canvas",id),Some(Content::Canvas(v)) if v==id));
    for bad in ["https://example.com/file", "../secrets", "id", ""] {
        assert!(parse("pdf", bad).is_none());
        assert!(parse("canvas", bad).is_none());
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn failed_metadata_waits_for_explicit_retry(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    use std::{cell::Cell, rc::Rc};
    cx.update(gpui_component::init);
    let reads = Rc::new(Cell::new(0));
    let seen = reads.clone();
    let handle=cx.open_window(size(px(1000.),px(870.)),|w,cx|{
 let client=crate::live::documents_fixture_result(cx,move|_,path,_|{
 if path=="/api/v1/library/sample"{
 seen.set(seen.get()+1);
 if seen.get()==1{return Err("network timeout");}
 return Ok(json!({"id":"sample","source":"generated","kind":"file","chat_id":"fixture","size_bytes":80,"content_type":"text/html","filename":"demo.html"}))
 }
 Ok(json!({}))
 },|_|vec![]);
 let ws=cx.new(|cx|{
 let mut ws=Workspace::new(w,cx);ws.reference(false,w,cx);ws.client=Some(client);ws.hub.appearance.still=true;
 let d=&mut ws.pages[0];
 let body="```app\nlibrary:sample\n```".to_owned();d.meta[1]["body_md"]=json!(body);d.items[1].body_md=body;d.rebuild();ws
 });
 gpui_component::Root::new(ws,w,cx)
 });
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for _ in 0..3 {
        ui.update(|w, _| w.refresh());
        ui.run_until_parked();
    }

    assert_eq!(reads.get(), 1);
    let retry = ui.debug_bounds("retry-preview").unwrap();
    ui.simulate_click(retry.center(), Default::default());
    ui.run_until_parked();
    assert_eq!(reads.get(), 2);
}
