use super::*;
use crate::live::{Client, media::Preview};
use vesper_client_scenes::embeds::*;
use vesper_transport::Method;

pub(super) enum Content {
    Mockup(EmMockupCard),
    App(String),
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
                        previous: String::new(),
                        image: None,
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
            Content::App(source) => {
                #[cfg(target_os = "macos")]
                {
                    embed::inline(source, ws.hide_preview(), w, cx)
                }
                #[cfg(not(target_os = "macos"))]
                panel()
                    .child("Interactive preview requires WebKit on macOS")
                    .child(source_code("html", source, "html"))
            }
        }
    }
}

struct Review {
    card: EmMockupCard,
    reply: Reply,
    client: Client,
    note: Entity<InputState>,
    standing: EmMockupStanding,
    title: String,
    previous: String,
    image: Option<Arc<Image>>,
    busy: bool,
    error: Option<&'static str>,
    decision: Option<bool>,
    large: bool,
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
        let needs_image = self.image.is_none();
        let submitted = submission.is_some();
        cx.spawn_in(w, async move |this, cx| {
            let path = format!("/api/v1/artifacts/{}", card.artifact_id);
            let version = format!("{path}/versions/{}", card.version_id);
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
                        .request(Method::POST, format!("{version}/review"), Some(body))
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
                        .preview(format!("{version}/content"))
                        .recv()
                        .await
                        .map_err(|_| "Disconnected")??
                    else {
                        return Err("Preview unavailable");
                    };
                    Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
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
                            s.image = Some(image)
                        }
                        s.title = data["title"].as_str().unwrap_or(&s.card.title).into();
                        s.previous = data["current_version"]["review"]["note"]
                            .as_str()
                            .unwrap_or_default()
                            .into();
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

    fn panel(&self, state: &Entity<Self>, cx: &App) -> Div {
        let button = |id: &'static str,
                      label: &'static str,
                      action: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let target = state.clone();
            let b = Button::new(id);
            #[cfg(all(test, feature = "snapshots"))]
            let b = b.debug_selector(move || format!("mockup-{id}"));
            b.small()
                .label(label)
                .disabled(self.busy)
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    target.update(cx, |s, cx| {
                        action(s, w, cx);
                        s.refresh(w, cx)
                    });
                })
        };
        let mut header = div().flex().items_center().gap_2().child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(self.title.clone()),
        );
        if self.image.is_some() {
            header = header.child(button(
                "zoom",
                if self.large { "Fit" } else { "Enlarge" },
                |s, _, _| s.large = !s.large,
            ));
        }
        let mut base = panel()
            .child(header.child(button("refresh", "Refresh", |s, w, cx| s.load(None, w, cx))));
        if let Some(image) = &self.image {
            base = base.child(
                img(image.clone())
                    .object_fit(ObjectFit::Contain)
                    .w_full()
                    .h(px(if self.large { 650. } else { 345. })),
            );
        }
        if self.busy {
            return base.child(muted("Loading mockup…".into()));
        }
        if let Some(e) = self.error {
            return base.child(e);
        }
        let (label, review) = match &self.standing {
            EmMockupStanding::Missing => return base,
            EmMockupStanding::Superseded {
                label,
                current_label,
            } => return base.child(muted(format!("{label} · Superseded by {current_label}"))),
            EmMockupStanding::Current { label, review } => (label, *review),
        };
        let status = muted(format!("{label} · {}", em_mockup_review_pill(review).label)).flex_1();
        if !self.previous.is_empty() {
            base = base.child(muted(self.previous.clone()))
        }
        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(status);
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
            base.child(Input::new(&self.note))
                .child(muted("Submitting a review may resume waiting runs.".into()))
                .child(
                    actions
                        .child(button("cancel", "Cancel", |s, _, _| s.decision = None))
                        .child(submit),
                )
        } else {
            base.child(
                actions
                    .child(button("changes", "Request changes…", |s, w, cx| {
                        s.decision = Some(true);
                        s.note.update(cx, |n, cx| n.focus(w, cx))
                    }))
                    .child(
                        button("approve", "Approve…", |s, _, _| s.decision = Some(false)).primary(),
                    ),
            )
        }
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
