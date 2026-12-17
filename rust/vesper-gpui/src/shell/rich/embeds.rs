use super::*;
use crate::live::{Client, media::Preview};
use gpui_component::Selectable;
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
                let you = ws.account.name.clone();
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
                        you,
                        viewing: card.version_id.clone(),
                        shots: HashMap::new(),
                        busy: false,
                        error: None,
                        decision: None,
                        large: false,
                    };
                    review.load(None, w, cx);
                    review
                });
                state.read(cx).panel(&state, cx)
            }
            Content::SavedApp(id) => {
                let item = references::metadata(format!("/api/v1/library/{id}"), &self.1, w, cx);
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
    /// The last artifact payload: versions, authors, reviews and pins.
    data: Value,
    /// The signed-in person's name, so their own reviews read "by you".
    you: String,
    /// The version in the preview. Reviews only ever go to `card.version_id`.
    viewing: String,
    shots: HashMap<String, Shot>,
    busy: bool,
    error: Option<&'static str>,
    decision: Option<bool>,
    large: bool,
}

#[derive(Clone)]
struct Shot {
    image: Arc<Image>,
    /// Width over height, read from the PNG header so pins line up.
    aspect: f32,
}

/// The preview's height before and after Enlarge.
const FIT_HEIGHT: f32 = 320.;
const LARGE_HEIGHT: f32 = 640.;
const PIN: f32 = 22.;

fn png_aspect(bytes: &[u8]) -> Option<f32> {
    let header = bytes.get(..24)?;
    if &header[..8] != b"\x89PNG\r\n\x1a\n" || &header[12..16] != b"IHDR" {
        return None;
    }
    let dim = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap_or_default());
    let (w, h) = (dim(16), dim(20));
    (w > 0 && h > 0).then(|| w as f32 / h as f32)
}

/// "just now", "12m ago", "2:14 PM", "Dec 16": a card's author and review times.
fn when(raw: &str, now: jiff::Timestamp) -> Option<String> {
    use vesper_client_shell::nav::api_date::{ShNavTimelineFormat, sh_nav_timeline_format};
    let at = raw.parse::<jiff::Timestamp>().ok()?;
    let zone = jiff::tz::TimeZone::system();
    let (local, today) = (at.to_zoned(zone.clone()), now.to_zoned(zone));
    let elapsed = (now.as_second() - at.as_second()).max(0) as f64;
    Some(
        match sh_nav_timeline_format(elapsed, local.date() == today.date()) {
            ShNavTimelineFormat::Literal { text } => text,
            ShNavTimelineFormat::TimeOnly => local.strftime("%-I:%M %p").to_string(),
            ShNavTimelineFormat::DayAndTime | ShNavTimelineFormat::DayOnly => {
                local.strftime("%b %-d").to_string()
            }
        },
    )
}

fn version<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    data["versions"].as_array()?.iter().find(|v| v["id"] == id)
}

/// Pins as fractions of the drawing, numbered by position like the API.
fn pins(version: &Value) -> Vec<(f32, f32)> {
    version["review"]["pins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["x"].as_f64()? as f32, p["y"].as_f64()? as f32)))
        .filter(|(x, y)| (0. ..=1.).contains(x) && (0. ..=1.).contains(y))
        .collect()
}

fn shown(data: &Value, id: &str, you: &str, now: jiff::Timestamp) -> Option<EmMockupShown> {
    let v = version(data, id)?;
    let review = &v["review"];
    let oldest = data["versions"]
        .as_array()?
        .iter()
        .min_by_key(|v| v["seq"].as_i64().unwrap_or(i64::MAX))?;
    let reviewer = review["reviewed_by"]["name"].as_str().map(|name| {
        if !you.is_empty() && name == you {
            "you".to_string()
        } else {
            name.to_string()
        }
    });
    Some(EmMockupShown {
        label: v["label"].as_str()?.into(),
        note: v["note"].as_str().unwrap_or_default().into(),
        is_first: oldest["id"] == id,
        review: match review["state"].as_str() {
            Some("approved") => EmMockupReview::Approved,
            Some("changes_requested") => EmMockupReview::ChangesRequested,
            _ => EmMockupReview::Pending,
        },
        reviewer,
        reviewed_at: review["reviewed_at"].as_str().and_then(|t| when(t, now)),
        pins: pins(v).len() as u32,
    })
}

fn tone(tone: &str) -> (u32, u32) {
    match tone {
        "done" => (style::GREEN, style::POSITIVE),
        "human" => (style::RED, style::NEGATIVE),
        _ => (style::ORANGE, style::CAUTION),
    }
}

fn status_pill(pill: &EmReviewPill) -> Div {
    let (fg, bg) = tone(&pill.tone);
    let mark = if pill.tone == "done" {
        style::icon(gpui_kit_assets::IconName::Check, fg, 13.).into_any_element()
    } else {
        div()
            .size(px(7.))
            .rounded_full()
            .bg(rgb(fg))
            .into_any_element()
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(4.))
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(mark)
        .child(pill.label.clone())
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
        let viewing = self.viewing.clone();
        let needs_image = !self.shots.contains_key(&viewing);
        let submitted = submission.is_some();
        cx.spawn_in(w, async move |this, cx| {
            let path = format!("/api/v1/artifacts/{}", card.artifact_id);
            let reviewed = format!("{path}/versions/{}", card.version_id);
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
                        .request(Method::POST, format!("{reviewed}/review"), Some(body))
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
                if version(&data, &viewing).is_none() {
                    return Err("Mockup version unavailable");
                }
                let shot = if needs_image {
                    let Preview::Png(bytes) = client
                        .preview(format!("{path}/versions/{viewing}/content"))
                        .recv()
                        .await
                        .map_err(|_| "Disconnected")??
                    else {
                        return Err("Preview unavailable");
                    };
                    let aspect = png_aspect(&bytes).ok_or("Preview unavailable")?;
                    Some(Shot {
                        image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                        aspect,
                    })
                } else {
                    None
                };
                Ok((data, status, shot))
            }
            .await;
            let _ = this.update_in(cx, |s, w, cx| {
                s.busy = false;
                match result {
                    Ok((data, status, shot)) => {
                        s.standing = status;
                        if let Some(shot) = shot {
                            s.shots.insert(viewing, shot);
                        }
                        s.title = data["title"].as_str().unwrap_or(&s.card.title).into();
                        s.data = data;
                        s.decision = None;
                        if submitted {
                            s.note.update(cx, |n, cx| n.set_value("", w, cx))
                        }
                    }
                    Err(e) => s.error = Some(e),
                }
                s.refresh(w, cx);
            });
        })
        .detach();
    }

    fn view(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.viewing == id {
            return;
        }
        self.viewing = id;
        self.decision = None;
        if !self.shots.contains_key(&self.viewing) {
            self.load(None, w, cx)
        }
    }

    fn refresh(&self, w: &mut Window, cx: &mut App) {
        if let Some(owner) = self.reply.owner.upgrade()
            && let Some(doc) = self.reply.current(owner.read(cx))
        {
            doc.scroll.invalidate()
        }
        w.refresh();
    }

    fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(changes) = self.decision else { return };
        let note = self.note.read(cx).value().trim().to_string();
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

    fn header(&self, state: &Entity<Self>, now: jiff::Timestamp) -> Div {
        let shown = version(&self.data, &self.viewing);
        let author = shown
            .and_then(|v| v["created_by"]["name"].as_str())
            .or_else(|| self.data["author"]["name"].as_str());
        let at = shown
            .and_then(|v| v["created_at"].as_str())
            .and_then(|t| when(t, now));
        let byline = std::iter::once("Mockup".to_string())
            .chain(author.map(str::to_string))
            .chain(at)
            .collect::<Vec<_>>()
            .join(" · ");
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(style::tile(
                gpui_kit_assets::IconName::Sparkles,
                style::VIOLET,
                34.,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(self.title.clone()),
                    )
                    .child(muted(byline).truncate()),
            );
        let versions = self.data["versions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if versions.len() > 1 {
            let mut ordered = versions;
            ordered.sort_by_key(|v| v["seq"].as_i64().unwrap_or_default());
            // The newest few; the Knowledge page keeps the full history.
            let recent = ordered.split_off(ordered.len().saturating_sub(4));
            header = header.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(style::SUNKEN))
                    .children(recent.into_iter().enumerate().filter_map(|(i, v)| {
                        let id = v["id"].as_str()?.to_string();
                        let selected = id == self.viewing;
                        let target = state.downgrade();
                        let b = Button::new(("mockup-version", i));
                        #[cfg(all(test, feature = "snapshots"))]
                        let b = b.debug_selector(move || format!("mockup-version-{i}"));
                        Some(
                            b.xsmall()
                                .ghost()
                                .label(v["label"].as_str()?.to_string())
                                .selected(selected)
                                .disabled(self.busy)
                                .on_click(move |_, w, cx| {
                                    cx.stop_propagation();
                                    let id = id.clone();
                                    let _ = target.update(cx, |s, cx| {
                                        s.view(id, w, cx);
                                        s.refresh(w, cx)
                                    });
                                }),
                        )
                    })),
            );
        }
        if self.shots.contains_key(&self.viewing) {
            let target = state.downgrade();
            header = header.child(
                Button::new("mockup-zoom")
                    .small()
                    .ghost()
                    .icon(if self.large {
                        gpui_kit_assets::IconName::ZoomOut
                    } else {
                        gpui_kit_assets::IconName::ZoomIn
                    })
                    .tooltip(if self.large { "Fit" } else { "Enlarge" })
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let _ = target.update(cx, |s, cx| {
                            s.large = !s.large;
                            s.refresh(w, cx)
                        });
                    }),
            );
        }
        let target = state.downgrade();
        header.child(
            Button::new("mockup-more")
                .small()
                .ghost()
                .icon(gpui_kit_assets::IconName::Ellipsis)
                .tooltip("Mockup options")
                .dropdown_menu(move |menu, _, _| {
                    let target = target.clone();
                    menu.item(PopupMenuItem::new("Refresh").on_click(move |_, w, cx| {
                        let _ = target.update(cx, |s, cx| {
                            s.load(None, w, cx);
                            s.refresh(w, cx)
                        });
                    }))
                }),
        )
    }

    /// The picture at its own aspect ratio, so pins sit where they were dropped.
    fn preview(&self, state: &Entity<Self>, shot: &Shot) -> impl IntoElement {
        let height = if self.large { LARGE_HEIGHT } else { FIT_HEIGHT };
        let numbered = version(&self.data, &self.viewing)
            .map(pins)
            .unwrap_or_default();
        let target = state.downgrade();
        let frame = div()
            .id("mockup-preview")
            .relative()
            .flex_none()
            .w(px(height * shot.aspect))
            .max_w_full()
            .aspect_ratio(shot.aspect)
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(BORDER))
            .cursor_pointer()
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                let _ = target.update(cx, |s, cx| {
                    s.large = !s.large;
                    s.refresh(w, cx)
                });
            })
            .child(
                img(shot.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
            .children(numbered.into_iter().enumerate().map(|(i, (x, y))| {
                let pin = div();
                #[cfg(all(test, feature = "snapshots"))]
                let pin = pin.debug_selector(move || format!("mockup-pin-{}", i + 1));
                pin.absolute()
                    .left(relative(x))
                    .top(relative(y))
                    .ml(px(-PIN / 2.))
                    .mt(px(-PIN / 2.))
                    .size(px(PIN))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(style::BLUE))
                    .text_color(rgb(style::SUNKEN))
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .child((i + 1).to_string())
            }))
            .child(
                div()
                    .absolute()
                    .right(px(10.))
                    .bottom(px(10.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded_full()
                    .bg(gpui::black().opacity(0.55))
                    .text_color(rgb(TEXT))
                    .text_size(px(11.))
                    .child(if self.large {
                        "Click to fit"
                    } else {
                        "Click to enlarge"
                    }),
            );
        #[cfg(all(test, feature = "snapshots"))]
        let frame = frame.debug_selector(|| "mockup-preview".into());
        div().flex().justify_center().child(frame)
    }

    fn panel(&self, state: &Entity<Self>, cx: &App) -> Div {
        let button = |id: &'static str,
                      label: &'static str,
                      action: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let target = state.clone();
            let b = Button::new(id);
            #[cfg(all(test, feature = "snapshots"))]
            let b = b.debug_selector(move || format!("mockup-{id}"));
            b.label(label)
                .disabled(self.busy)
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    target.update(cx, |s, cx| {
                        action(s, w, cx);
                        s.refresh(w, cx)
                    });
                })
        };
        let now = jiff::Timestamp::now();
        let mut base = panel()
            .gap(px(14.))
            .p(px(18.))
            .rounded(px(14.))
            .child(self.header(state, now));
        let text = shown(&self.data, &self.viewing, &self.you, now).map(em_mockup_card_text);
        if let Some(change) = text.as_ref().and_then(|t| t.change.clone()) {
            base = base.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pl(px(11.))
                    .pr(px(12.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .border_l_2()
                    .border_color(rgb(style::BLUE))
                    .bg(rgb(style::RAISED))
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(change.heading),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(MUTED))
                            .child(change.note),
                    ),
            );
        }
        if let Some(shot) = self.shots.get(&self.viewing) {
            base = base.child(self.preview(state, shot));
        }
        if self.busy {
            return base.child(muted("Loading mockup…".into()));
        }
        if let Some(e) = self.error {
            return base.child(e);
        }
        let reviewed_note = version(&self.data, &self.viewing)
            .and_then(|v| v["review"]["note"].as_str())
            .filter(|n| !n.trim().is_empty());
        if let Some(note) = reviewed_note {
            base = base.child(muted(note.to_string()));
        }
        let footer = div().flex().flex_wrap().items_center().gap(px(10.));
        let (label, review) = match &self.standing {
            EmMockupStanding::Missing => return base,
            EmMockupStanding::Superseded {
                label,
                current_label,
            } => {
                return base.child(muted(format!("{label} · Superseded by {current_label}")));
            }
            EmMockupStanding::Current { label, review } => (label, *review),
        };
        if self.viewing != self.card.version_id {
            let back = self.card.version_id.clone();
            let target = state.clone();
            let back_button = Button::new("mockup-back");
            #[cfg(all(test, feature = "snapshots"))]
            let back_button = back_button.debug_selector(|| "mockup-back".into());
            return base.child(
                footer
                    .child(muted("Reviews apply to the version this card shows.".into()).flex_1())
                    .child(back_button.label(format!("Back to {label}")).on_click(
                        move |_, w, cx| {
                            cx.stop_propagation();
                            let back = back.clone();
                            target.update(cx, |s, cx| {
                                s.view(back, w, cx);
                                s.refresh(w, cx)
                            });
                        },
                    )),
            );
        }
        let mut lead = div().flex_1().flex().items_center().gap(px(10.));
        if let Some(text) = &text {
            lead = lead
                .child(status_pill(&text.status))
                .children(text.comments.clone().map(muted));
        }
        let footer = footer.child(lead);
        // Its own group, pushed right, so a wrapped footer keeps the buttons right.
        let actions = div().ml_auto().flex().items_center().gap(px(10.));
        if let Some(changes) = self.decision {
            let note = self.note.read(cx).value().trim().to_string();
            let valid = em_mockup_can_send(changes, note);
            let label = if changes {
                "Submit changes request"
            } else {
                "Confirm approval"
            };
            let submit = button("submit", label, Self::submit)
                .primary()
                .disabled(!valid);
            return base
                .child(Input::new(&self.note))
                .child(muted("Submitting a review may resume waiting runs.".into()))
                .child(
                    footer.child(
                        actions
                            .child(
                                button("cancel", "Cancel", |s, _, _| s.decision = None).outline(),
                            )
                            .child(submit),
                    ),
                );
        }
        let changes = |s: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
            s.decision = Some(true);
            s.note.update(cx, |n, cx| n.focus(w, cx))
        };
        let approve =
            |s: &mut Self, _: &mut Window, _: &mut Context<Self>| s.decision = Some(false);
        let quiet = |b: Button| b.ghost().text_color(rgb(MUTED));
        base.child(
            footer.child(match review {
                // Once decided, the opposite call stays available but quiet.
                EmMockupReview::Approved => {
                    actions.child(quiet(button("changes", "Request changes…", changes)))
                }
                EmMockupReview::ChangesRequested => {
                    actions.child(quiet(button("approve", "Approve…", approve)))
                }
                EmMockupReview::Pending => actions
                    .child(button("changes", "Request changes…", changes).outline())
                    .child(button("approve", "Approve…", approve).primary()),
            }),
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
    // A blank change request must not send a decision, even on click.
    for id in [
        "mockup-changes",
        "mockup-submit",
        "mockup-cancel",
        "mockup-approve",
        "mockup-submit",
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

#[cfg(test)]
#[path = "embeds_tests.rs"]
mod view_tests;
