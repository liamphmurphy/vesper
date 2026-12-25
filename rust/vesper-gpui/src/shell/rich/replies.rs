use super::*;
use serde_json::json;
use vesper_client_chat::chat::{
    followup::{CcChatFollowupState, CcChatMessageRole},
    suggested_prompts::{
        CcChatSuggestedPromptItem, CcChatSuggestedPromptMessageInput, CcChatSuggestedPromptsQuery,
        cc_chat_suggested_prompts_active, cc_chat_suggested_prompts_subtitle_preview,
    },
};
use vesper_transport::Method;

// Markdown renderers run outside the Workspace context. Bind the original row
// and editor, even when the same fence appears in several open chats.
#[derive(Clone, Hash)]
pub(super) struct Reply {
    pub(super) owner: WeakEntity<Workspace>,
    page: usize,
    editor: EntityId,
    row: usize,
    pub(super) offset: usize,
    pub(super) message: Option<String>,
    pub(super) live: Option<(String, i64)>,
}

impl Reply {
    /// The open page this reply belongs to. Check [`Self::current`] first.
    pub(super) fn page(&self) -> usize {
        self.page
    }
    pub(super) fn new(
        owner: WeakEntity<Workspace>,
        page: usize,
        d: &Document,
        row: usize,
    ) -> Option<Self> {
        let m = d.page.messages.get(row)?;
        let message = match d.items.get(row) {
            Some(item) if item.role == "assistant" && item.body_md == m.body => {
                Some(item.id.clone())
            }
            None if d.existing.is_none() && m.author != "You" => None,
            _ => return None,
        };
        Some(Self {
            owner,
            page,
            editor: d.editor.entity_id(),
            row,
            offset: 0,
            message,
            live: None,
        })
    }

    /// A live row may read previews. It never owns a saved message or its
    /// submission actions. A new turn or segment invalidates this binding.
    pub(super) fn for_stream(row: usize, w: &Window, cx: &App) -> Option<Self> {
        let owner = w
            .root::<gpui_component::Root>()??
            .read(cx)
            .view()
            .clone()
            .downcast::<Workspace>()
            .ok()?;
        let ws = owner.read(cx);
        let page = ws.visible_chat();
        let d = ws.pages.get(page)?;
        let session = d.session.as_ref()?;
        if row != d.page.messages.len() || session.partial.is_none() || d.deleted {
            return None;
        }
        Some(Self {
            owner: owner.downgrade(),
            page,
            editor: d.editor.entity_id(),
            row,
            offset: 0,
            message: None,
            live: Some(session.partial_turn.clone()?),
        })
    }

    pub(super) fn for_body(row: usize, text: &str, w: &Window, cx: &App) -> Option<Self> {
        let owner = w
            .root::<gpui_component::Root>()??
            .read(cx)
            .view()
            .clone()
            .downcast::<Workspace>()
            .ok()?;
        let workspace = owner.read(cx);
        let page = workspace.visible_chat();
        let d = workspace.pages.get(page)?;
        if d.page.messages.get(row)?.body != text {
            return None;
        }
        Self::new(owner.downgrade(), page, d, row)
    }

    /// The Markdown the live reply already parsed, when this saved row is the
    /// message that reply became.
    pub(super) fn settled_text(
        row: usize,
        text: &str,
        w: &Window,
        cx: &App,
    ) -> Option<Entity<gpui_base::text::TextViewState>> {
        let owner = w
            .root::<gpui_component::Root>()??
            .read(cx)
            .view()
            .clone()
            .downcast::<Workspace>()
            .ok()?;
        let workspace = owner.read(cx);
        let d = workspace.pages.get(workspace.visible_chat())?;
        if d.page.messages.get(row)?.body != text {
            return None;
        }
        d.card_states.settled_text(&d.items.get(row)?.id)
    }

    /// The photos the server chose for this stored reply, when it has run.
    pub(super) fn served(&self, cx: &App) -> Option<served::Served> {
        let owner = self.owner.upgrade()?;
        let ws = owner.read(cx);
        let d = self.current(ws)?;
        served::parse(d.meta.get(self.row)?.get("photos")?)
    }

    pub(super) fn current<'a>(&self, workspace: &'a Workspace) -> Option<&'a Document> {
        let d = workspace.pages.get(self.page)?;
        if workspace.visible_chat() != self.page
            || d.editor.entity_id() != self.editor
            || d.deleted
            || (self.live.is_some()
                && (d.page.messages.len() != self.row
                    || d.session.as_ref()?.partial_turn != self.live))
            || d.items.get(self.row).map(|m| &m.id) != self.message.as_ref()
        {
            return None;
        }
        Some(d)
    }

    pub(super) fn picture(
        &self,
        raw: &str,
        key: usize,
        cx: &App,
    ) -> Option<(Option<Arc<Image>>, AnyElement)> {
        let owner = self.owner.upgrade()?;
        let ws = owner.read(cx);
        let doc = self.current(ws)?;
        let path = picture_path(raw, &doc.meta)?;
        let (caption, loading) = match ws.media.picture(&path) {
            Ok(Some(image)) => return Some((Some(image), div().into_any_element())),
            Ok(None) => ("Load image".into(), false),
            Err("Loading image…") => ("Loading image…".into(), true),
            Err(e) => (format!("{e} · Retry"), false),
        };
        let target = self.clone();
        let button = Button::new(("load-image", key))
            .small()
            .label(caption)
            .disabled(loading)
            .on_click(move |_, w, cx| {
                let _ = target.owner.update(cx, |ws, cx| {
                    if target.current(ws).is_some() {
                        ws.load_preview(path.clone(), w, cx)
                    }
                });
            });
        Some((None, button.into_any_element()))
    }

    pub(super) fn next_user(&self, cx: &App) -> Option<String> {
        let owner = self.owner.upgrade()?;
        let d = self.current(owner.read(cx))?;
        let next = d.items.get(self.row + 1)?;
        (next.role == "user").then(|| next.body_md.clone())
    }

    pub(super) fn update_draft(
        &self,
        w: &mut Window,
        cx: &mut App,
        apply: impl FnOnce(&mut Document, bool, &mut Window, &mut Context<Workspace>),
    ) {
        let _ = self.owner.update(cx, |ws, cx| {
            if self.current(ws).is_none() || ws.nav.current() != self.page {
                return;
            }
            let vision = ws.active_harness().is_some_and(|name| {
                ws.models
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|g| g["harness"] == name && g["capabilities"]["vision"] == true)
            });
            let d = &mut ws.pages[self.page];
            if d.archived || d.editing || d.mutating || d.session.is_none() {
                d.notice = Some("Open a writable reply to add this reference.".into());
            } else {
                apply(d, vision, w, cx);
                d.editor.update(cx, |e, cx| e.focus(w, cx));
            }
            cx.notify();
        });
    }
    pub(super) fn reference(&self, button: Button, title: String, body: String) -> Button {
        let reply = self.clone();
        button
            .tooltip("Add a reference to your draft")
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                reply.update_draft(w, cx, |d, _, _, _| {
                    d.add_excerpt(&title, &body);
                });
            })
    }

    pub(super) fn bind(&self, button: Button, text: String) -> Button {
        let target = self.clone();
        button
            .tooltip(format!("Draft reply · {text}"))
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                target.apply_reply(&text, false, w, cx);
            })
    }

    pub(super) fn send_choice(&self, text: &str, send: bool, w: &mut Window, cx: &mut App) {
        self.apply_reply(text, send, w, cx);
    }

    fn suggestion(&self, button: Button, text: String, send: bool) -> Button {
        let target = self.clone();
        button
            .tooltip(if send {
                "Send · Option-click to edit"
            } else {
                "Edit · Option-click to send"
            })
            .on_click(move |event, w, cx| {
                cx.stop_propagation();
                target.apply_reply(&text, send ^ event.modifiers().alt, w, cx);
            })
    }

    fn apply_reply(&self, text: &str, send: bool, w: &mut Window, cx: &mut App) {
        let _ = self.owner.update(cx, |this, cx| {
            let Some(d) = self.current(this) else {
                return;
            };
            if this.nav.current() != self.page {
                this.dock_reply(text, send, w, cx);
                return;
            }
            if !can_draft(d, cx) {
                this.pages[self.page].notice = Some(
                    "Finish the current turn or clear the draft before adding a reply.".into(),
                );
                cx.notify();
                return;
            }
            d.editor.update(cx, |editor, cx| {
                editor.set_value(text.to_owned(), w, cx);
                editor.focus(w, cx);
            });
            if send {
                this.send(w, cx)
            }
        });
    }

    pub(super) fn checklist(
        &self,
        text: &mut String,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<Checklist> {
        let id = self.message.as_ref()?;
        if !text.contains('[') {
            return None;
        }
        let owner = self.owner.upgrade()?;
        let d = self.current(owner.read(cx))?;
        let chat = d.existing.clone()?;
        let meta = d.meta.get(self.row)?;
        if meta["id"] != *id {
            return None;
        }
        let markers = apply_checks(text, &meta["checklist_state"]);
        if markers.is_empty() || d.mutating || d.archived {
            return None;
        }
        let pending = w.use_keyed_state(
            SharedString::from(format!("checklist-{chat}-{id}")),
            cx,
            |_, _| false,
        );
        if *pending.read(cx) {
            return None;
        }
        Some(Checklist {
            reply: self.clone(),
            chat,
            markers,
            pending,
        })
    }
}

fn can_draft(d: &Document, cx: &App) -> bool {
    !d.deleted
        && !d.archived
        && !d.editing
        && !d.mutating
        && d.options.files.is_empty()
        && d.options.context_refs.is_empty()
        && d.editor.read(cx).value().is_empty()
        && d.session
            .as_ref()
            .is_none_or(|s| s.ready() && s.proposal.is_none())
}

// Keep byte offsets in the original source. A longer example fence can
// contain both task markers and shorter fences that look like prompts.
#[derive(Default)]
struct Fence(Option<(u8, usize)>);
impl Fence {
    fn consume(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start_matches(' ');
        if line.len() - trimmed.len() > 3 {
            return self.0.is_some();
        }
        let Some(ch @ (b'`' | b'~')) = trimmed.bytes().next() else {
            return self.0.is_some();
        };
        let len = trimmed.bytes().take_while(|b| *b == ch).count();
        let rest = &trimmed[len..];
        if let Some((open, min)) = self.0 {
            if open == ch && len >= min && rest.trim().is_empty() {
                self.0 = None;
            }
            return true;
        }
        if len < 3 || (ch == b'`' && rest.contains('`')) {
            return false;
        }
        self.0 = Some((ch, len));
        true
    }
}

fn apply_checks(text: &mut String, state: &Value) -> Vec<usize> {
    let mut markers = Vec::new();
    let mut fence = Fence::default();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if !fence.consume(line)
            && let Some(pos) = line.find('[')
            && cards::parse_rb_checklist_task_line(line.trim_end_matches(['\r', '\n']).to_owned())
                .is_some()
        {
            markers.push(start + pos);
            if markers.len() == 501 {
                break;
            }
        }
        start += line.len();
    }
    for (index, pos) in markers.iter().copied().enumerate() {
        if let Some(checked) = state.get(index.to_string()).and_then(Value::as_bool) {
            text.replace_range(pos + 1..pos + 2, if checked { "x" } else { " " });
        }
    }
    markers
}

pub(super) struct Checklist {
    reply: Reply,
    chat: String,
    markers: Vec<usize>,
    pending: Entity<bool>,
}

impl Checklist {
    pub(super) fn toggle(&self, offset: usize, checked: bool, w: &mut Window, cx: &mut App) {
        let Ok(index) = self.markers.binary_search(&offset) else {
            return;
        };
        let Some(id) = self.reply.message.clone() else {
            return;
        };
        let chat = self.chat.clone();
        let editor = self.reply.editor;
        let pending = self.pending.clone();
        let _ = self.reply.owner.update(cx, |this, cx| {
            let Some(d) = self.reply.current(this) else {
                return;
            };
            if d.existing.as_ref() != Some(&chat) || d.archived || d.mutating || *pending.read(cx) {
                return;
            }
            pending.update(cx, |p, cx| {
                *p = true;
                cx.notify();
            });
            this.request(
                Method::PATCH,
                format!("/api/v1/chats/{chat}/messages/{id}/checklist"),
                Some(json!({"index":index,"checked":checked})),
                w,
                cx,
                move |this, result, _, cx| {
                    pending.update(cx, |p, cx| {
                        *p = false;
                        cx.notify();
                    });
                    let Some(d) = this.pages.iter_mut().find(|d| {
                        !d.deleted
                            && d.editor.entity_id() == editor
                            && d.existing.as_ref() == Some(&chat)
                    }) else {
                        return;
                    };
                    match result {
                        Ok(response) => {
                            if let Some(meta) = d.meta.iter_mut().find(|m| m["id"] == id)
                                && !merge_checks(meta, response)
                            {
                                d.notice = Some("Could not confirm checklist update.".into());
                            }
                        }
                        Err(e) => d.notice = Some(e.into()),
                    }
                },
            );
        });
    }
}

fn merge_checks(meta: &mut Value, mut response: Value) -> bool {
    if !meta["id"].is_string()
        || response["message_id"] != meta["id"]
        || !response["checklist_state"]
            .as_object()
            .is_some_and(|s| s.values().all(Value::is_boolean))
    {
        return false;
    }
    meta["checklist_state"] = response["checklist_state"].take();
    true
}

fn suggestions(
    meta: &Value,
    body: &str,
    state: Option<CcChatFollowupState>,
    queued: bool,
    live_plan: bool,
) -> Vec<CcChatSuggestedPromptItem> {
    let prompts = meta["suggested_prompts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some(CcChatSuggestedPromptItem {
                label: p["label"].as_str()?.to_owned(),
                prompt: p["prompt"].as_str()?.to_owned(),
                subtitle: p["subtitle"].as_str().map(str::to_owned),
            })
        })
        .collect();
    // Only the latest non-system message can be eligible. The caller has
    // already checked the active draft, dismissal and edit permissions.
    cc_chat_suggested_prompts_active(CcChatSuggestedPromptsQuery {
        messages: vec![CcChatSuggestedPromptMessageInput {
            id: meta["id"].as_str().unwrap_or_default().to_owned(),
            role: CcChatMessageRole::Assistant,
            body_md: body.to_owned(),
            suggested_prompts: Some(prompts),
        }],
        session_state: state,
        archived: false,
        has_draft_text: false,
        is_sending: false,
        has_queued_followups: queued,
        has_live_plan: live_plan,
        dismissed_message_id: None,
        enabled: true,
    })
    .map(|v| v.items)
    .unwrap_or_default()
}

impl Workspace {
    pub(in crate::shell) fn reply_controls(
        &self,
        i: usize,
        n: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let empty = div();
        let d = &self.pages[i];
        let (Some(item), Some(meta)) = (d.items.get(n), d.meta.get(n)) else {
            return empty;
        };
        if self.desktop.preferences["chat"]["suggest"] == false
            || item.role != "assistant"
            || meta["id"] != item.id
            || !meta["suggested_prompts"].is_array()
            || d.dismissed
            || d.items[n + 1..].iter().any(|m| m.role != "system")
            || !can_draft(d, cx)
        {
            return empty;
        }
        let Some(reply) = Reply::new(cx.entity().downgrade(), i, d, n) else {
            return empty;
        };
        let state = d.session.as_ref().map(|s| {
            if s.error.is_some() {
                CcChatFollowupState::Failed
            } else if s.busy {
                CcChatFollowupState::Running
            } else {
                CcChatFollowupState::Idle
            }
        });
        let prompts = suggestions(
            meta,
            &item.body_md,
            state,
            !d.followups.is_empty(),
            d.session.as_ref().is_some_and(|s| s.proposal.is_some()),
        );
        if prompts.is_empty() {
            return empty;
        }
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .w_full()
            .max_w(px(self.hub.appearance.column()))
            .pl(px(self.hub.appearance.diameter() + 10.))
            .pt(px(12.))
            .pb_2()
            .children(prompts.into_iter().enumerate().map(|(k, item)| {
                let subtitle = cc_chat_suggested_prompts_subtitle_preview(item.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        reply.suggestion(
                            Button::new(("reply-suggestion", k))
                                .rounded(px(7.))
                                .ghost()
                                .text_color(rgb(MUTED))
                                .small()
                                .h(px(31.))
                                .px_3()
                                .border_1()
                                .border_color(rgb(crate::shell::BORDER))
                                .label(item.label),
                            item.prompt,
                            self.desktop.preferences["chat"]["action"] == "send",
                        ),
                    )
                    .children(subtitle.map(|s| muted(s).max_w(px(215.)).truncate()))
            }))
            .child(
                Button::new(("dismiss-suggestions", n))
                    .small()
                    .ghost()
                    .size(px(31.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(crate::shell::BORDER))
                    .icon(IconName::Close)
                    .accessibility_label("Dismiss suggestions")
                    .tooltip("Dismiss suggestions")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if reply.current(this).is_some() {
                            this.pages[i].dismissed = true;
                            cx.notify();
                        }
                    })),
            )
    }
}

// Only local image content routes are eligible for an authenticated preview.
// Never turn a model-supplied arbitrary API path into an authenticated request.
pub(super) fn note_picture(
    raw: &str,
    i: usize,
    w: &Window,
    cx: &App,
) -> Option<(Option<Arc<Image>>, AnyElement)> {
    let owner = w
        .root::<gpui_component::Root>()??
        .read(cx)
        .view()
        .clone()
        .downcast::<Workspace>()
        .ok()?;
    let path = picture_path(raw, &[])?;
    let ws = owner.read(cx);
    let epoch = ws.account.epoch;
    let label = match ws.media.picture(&path) {
        Ok(Some(image)) => return Some((Some(image), div().into_any_element())),
        Ok(None) => "Load image",
        Err(e) => e,
    };
    let owner = owner.downgrade();
    Some((
        None,
        Button::new(("load-note-image", i))
            .small()
            .label(label)
            .on_click(move |_, w, cx| {
                let _ = owner.update(cx, |ws, cx| {
                    if ws.account.epoch == epoch {
                        ws.load_preview(path.clone(), w, cx)
                    }
                });
            })
            .into_any_element(),
    ))
}
pub(super) fn picture_path(raw: &str, meta: &[Value]) -> Option<String> {
    let library = raw.strip_prefix("library:").or_else(|| {
        raw.strip_prefix("/api/v1/library/")?
            .strip_suffix("/content")
    });
    let attachment = raw.strip_prefix("attachment:").or_else(|| {
        raw.strip_prefix("/api/v1/chat-attachments/")?
            .strip_suffix("/content")
    });
    let id = library.or(attachment).unwrap_or(raw);
    if id.is_empty() || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    if library.is_none()
        && let Some(file) = meta
            .iter()
            .flat_map(|m| m["attachments"].as_array().into_iter().flatten())
            .find(|f| f["id"] == id)
    {
        return crate::live::media::attachment_path(file);
    }
    if attachment.is_some() {
        return None;
    }
    Some(format!("/api/v1/library/{id}/content"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_only_use_content_routes_and_chat_attachments() {
        let meta = [json!({"attachments":[{"id":"image-1"}]})];
        assert_eq!(
            picture_path("image-1", &meta).as_deref(),
            Some("/api/v1/chat-attachments/image-1/content")
        );
        assert_eq!(
            picture_path("library:image-1", &meta).as_deref(),
            Some("/api/v1/library/image-1/content")
        );
        for raw in [
            "attachment:unknown",
            "/api/v1/secrets",
            "library:../secrets",
            "https://example.org/file",
            "/api/v1/library/x/content?key=y",
        ] {
            assert!(picture_path(raw, &meta).is_none());
        }
    }
    #[test]
    fn tasks_use_message_wide_byte_offsets_and_preserve_defaults() {
        let mut body = "π\r\n- [x] one\r\n  * [ ] two\r\n\n~~~~md\n- [x] example\n~~~\n- [ ] example\n~~~~\n\n12. [X] three\n- [ ] four".to_owned();
        let offsets = apply_checks(&mut body, &json!({"0":false,"1":true,"3":true}));
        let labels: Vec<_> = offsets
            .iter()
            .map(|&pos| body[pos..].lines().next().unwrap())
            .collect();
        assert_eq!(labels, ["[ ] one", "[x] two", "[X] three", "[x] four"]);
        assert!(body.contains("- [x] example\n~~~\n- [ ] example"));
        assert_eq!(
            offsets
                .binary_search(&body.find("[x] example").unwrap())
                .ok(),
            None
        );
    }

    #[test]
    fn checkbox_indices_stop_at_api_limit() {
        let mut body = "- [ ] task\n".repeat(502);
        let markers = apply_checks(&mut body, &json!({"500":true,"501":true}));
        assert_eq!(markers.len(), 501);
        assert!(body.ends_with("- [x] task\n- [ ] task\n"));
    }

    #[test]
    fn checklist_only_accepts_matching_server_state() {
        let mut meta = json!({"id":"a","bookmarked":true,"checklist_state":{"0":true}});
        for response in [
            json!({"message_id":"b","checklist_state":{}}),
            json!({"message_id":"a","checklist_state":{"0":"false"}}),
        ] {
            assert!(!merge_checks(&mut meta, response));
            assert_eq!(meta["checklist_state"]["0"], true);
        }
        assert!(merge_checks(
            &mut meta,
            json!({"message_id":"a","checklist_state":{"1":false}})
        ));
        assert_eq!(
            meta,
            json!({"id":"a","bookmarked":true,"checklist_state":{"1":false}})
        );
    }

    #[test]
    fn suggestions_filter_before_limiting_and_preserve_multiline_prompt() {
        let meta = json!({"suggested_prompts":[
            {"label":" ","prompt":"bad"}, {"label":"missing"},
            {"label":"  A\n B ","subtitle":"  more    info ","prompt":"  a\nb  "},
            {"label":"C","prompt":"c"},{"label":"D","prompt":"d"},{"label":"E","prompt":"e"}
        ]});
        let active = |body: &str| suggestions(&meta, body, None, false, false);
        let items = active("");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label, "A B");
        assert_eq!(items[0].prompt, "a\nb");
        assert_eq!(items[0].subtitle.as_deref(), Some("more info"));
        assert_eq!(items[2].label, "D");
        assert!(active("~~~ASK\n{}\n~~~").is_empty());
        assert!(active("```choices\n- yes\n```").is_empty());
        assert_eq!(active("````markdown\n```choices\n```\n````").len(), 3);
        assert!(suggestions(&meta, "", Some(CcChatFollowupState::Failed), false, false).is_empty());
        assert!(suggestions(&meta, "", None, true, false).is_empty());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn prefill_never_sends_or_replaces_a_draft(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(760.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            gpui_component::Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|w, cx| {
            let d = &view.read(cx).pages[0];
            let reply = Reply::for_body(1, &d.page.messages[1].body, w, cx).unwrap();
            assert!(Reply::for_body(0, &d.page.messages[0].body, w, cx).is_none());
            let editor = d.editor.clone();
            reply.apply_reply("first", false, w, cx);
            reply.apply_reply("second", false, w, cx);
            assert_eq!(editor.read(cx).value().as_ref(), "first");
            assert_eq!(view.read(cx).pages[0].page.messages.len(), 2);
            editor.update(cx, |s, cx| s.set_value("  ", w, cx));
            reply.apply_reply("third", false, w, cx);
            assert_eq!(editor.read(cx).value().as_ref(), "  ");
            editor.update(cx, |s, cx| s.set_value("", w, cx));
            view.update(cx, |workspace, _| workspace.nav.open(NOTE));
            reply.apply_reply("stale", false, w, cx);
            assert!(editor.read(cx).value().is_empty());
        });
    }
}
