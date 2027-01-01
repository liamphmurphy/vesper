use super::*;
use crate::live::{Intent, Proposal, Update};
use crate::model::Message;
use crate::shell::style as hig;
use vesper_client_store::chat_stream::stream_store::CsStreamStore;

/// A node keeps a parked session for at least two minutes, so asking to warm
/// the same chat more often than this can't help.
const WARM_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

impl Document {
    fn preparation_selection(&self) -> Option<serde_json::Value> {
        (self.existing.is_none()
            && self.options.repo.is_none()
            && self.options.files.is_empty()
            && self.options.context_refs.is_empty())
        .then(|| self.options.preparation(self.space_id.clone()))
    }

    pub(super) fn refresh_preparation(&self) {
        if let Some(tx) = self.session.as_ref().and_then(|s| s.preparation.as_ref()) {
            let next = self.preparation_selection();
            tx.send_if_modified(|current| {
                if *current == next {
                    return false;
                }
                *current = next;
                true
            });
        }
    }

    pub(super) fn rebuild(&mut self) {
        if let Some(time) = self
            .meta
            .last()
            .and_then(|v| v["created_at"].as_str()?.parse::<jiff::Timestamp>().ok())
        {
            self.last_activity = Some(time);
        }
        self.scroll.invalidate();
        self.index_results();
        self.activity.group_notes(&self.meta);
        self.proposals.place(&self.meta, self.more);
        self.page.messages = self
            .items
            .iter()
            .map(|m| Message {
                author: match m.role.as_str() {
                    "user" => "You".into(),
                    "assistant" => m
                        .persona_name
                        .clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| self.speaker(false)),
                    _ => "Vesper".into(),
                },
                body: m.body_md.clone(),
            })
            .collect();
    }

    /// The status light shown on the chat's tab and sidebar row: "running",
    /// "needsAttention" or "unread".
    pub(super) fn activity(&self, active: bool) -> Option<String> {
        let session = self.session.as_ref();
        vesper_client_shell::nav::tab_list::sh_nav_chat_tab_activity(
            (self.running || session.is_some_and(|s| s.busy)).then(|| "running".into()),
            i64::from(self.unread),
            session.is_some_and(|s| s.proposal.is_some() || s.error.is_some())
                || (!self.archived
                    && !self.deleted
                    && (self.permissions.needs_attention() || self.proposals.needs_attention())),
            active,
        )
    }
}

// The paint callback runs after Markdown layout. A per-send handle keeps
// a late paint from being attributed to the next message in this tab.
#[derive(Clone)]
pub(super) struct ReplyTiming {
    sent: std::time::Instant,
    first_delta: std::cell::Cell<Option<std::time::Duration>>,
    painted: std::rc::Rc<std::cell::Cell<bool>>,
}

impl ReplyTiming {
    fn start() -> Self {
        Self {
            sent: std::time::Instant::now(),
            first_delta: Default::default(),
            painted: Default::default(),
        }
    }

    pub(super) fn painted(&self) {
        if !self.painted.replace(true) {
            eprintln!(
                "chat_timing send_to_first_paint_ms={} send_to_first_delta_ms={}",
                self.sent.elapsed().as_millis(),
                self.first_delta.get().unwrap_or_default().as_millis()
            );
        }
    }
}

pub(super) struct Session {
    pub(super) timing: Option<ReplyTiming>,
    commands: async_channel::Sender<Intent>,
    preparation: Option<tokio::sync::watch::Sender<Option<serde_json::Value>>>,
    online: bool,
    syncing: bool,
    pub(super) busy: bool,
    pub(super) error: Option<&'static str>,
    pub(super) proposal: Option<Proposal>,
    pub(super) partial: Option<String>,
    /// The text written before each tool call of the live turn. The reply's
    /// rail shows each one until the run's notes catch up with it.
    pub(super) closed: Vec<String>,
    /// Where the segment being written starts in `partial`.
    pub(super) current_from: usize,
    // Keep the replay cursor across a failed observation and a manual refresh.
    stream: std::sync::Arc<CsStreamStore>,
    pub(super) accepted_question: Option<(usize, vesper_app_core::ChatMessageItem)>,
    pub(super) partial_run: Option<String>,
    pub(super) partial_turn: Option<(String, i64)>,
    pub(super) live_cards: Option<Entity<rich::CardStates>>,
}

impl Session {
    #[cfg(all(test, feature = "snapshots"))]
    pub(super) fn watch_preparation(
        &mut self,
    ) -> tokio::sync::watch::Receiver<Option<serde_json::Value>> {
        let (tx, rx) = tokio::sync::watch::channel(None);
        self.preparation = Some(tx);
        rx
    }

    #[cfg(feature = "snapshots")]
    pub(super) fn fixture() -> Self {
        Self {
            commands: async_channel::bounded(1).0,
            preparation: None,
            online: true,
            syncing: false,
            busy: false,
            error: None,
            proposal: None,
            partial: None,
            closed: Vec::new(),
            current_from: 0,
            stream: CsStreamStore::new(),
            timing: None,
            accepted_question: None,
            partial_run: None,
            partial_turn: None,
            live_cards: None,
        }
    }
    /// The segment being written now, after the text of earlier tool calls.
    pub(super) fn current(&self) -> &str {
        let text = self.partial.as_deref().unwrap_or_default();
        text.get(self.current_from..).unwrap_or(text)
    }
    // Prepare Markdown only for a visible reply, using the same incremental
    // fence scanner that consumed the deltas and any replay or reset.
    pub(super) fn display(
        &self,
        chat: Option<&str>,
        text: &str,
    ) -> Option<vesper_client_rich_blocks::streaming::RbStreamingMarkdownDisplay> {
        if text.is_empty() {
            return None;
        }
        Some(
            chat.and_then(|id| self.stream.flush_turn(id.to_owned()))
                .unwrap_or_else(|| {
                    vesper_client_rich_blocks::streaming::rb_streaming_prepare_for_display(
                        text.to_owned(),
                    )
                }),
        )
    }

    pub(super) fn preview_revision(&self, chat: &str) -> usize {
        self.stream.preview_revision(chat)
    }

    pub(super) fn interrupted(&self) -> bool {
        self.partial.is_some() && (!self.online || self.error.is_some() || self.syncing)
    }

    pub(super) fn status(&self) -> &'static str {
        if let Some(error) = self.error {
            error
        } else if !self.online {
            "Connecting…"
        } else if self.proposal.is_some() {
            "Waiting for your decision"
        } else if self.busy {
            ""
        } else if self.syncing {
            "Refreshing…"
        } else {
            "Connected · scripted replies"
        }
    }

    pub(super) fn can_send_now(&self) -> bool {
        self.online
            && !self.syncing
            && self.proposal.is_none()
            && (self.busy || self.partial.is_none())
    }
    pub(super) fn ready(&self) -> bool {
        self.online && !self.busy && !self.syncing && self.partial.is_none()
    }

    /// No turn is running, recovering or awaiting a decision here. Unlike
    /// [`Self::ready`], a transcript refresh (as on window activation)
    /// doesn't count: it isn't a turn.
    pub(super) fn between_turns(&self) -> bool {
        self.online && !self.busy && self.partial.is_none() && self.proposal.is_none()
    }

    pub(super) fn submit(&mut self, command: Intent) {
        if !self.online
            || self.busy
            || self.syncing
            || (self.partial.is_some() && !matches!(command, Intent::Refresh))
        {
            return;
        }
        self.enqueue(command)
    }

    // A brand new conversation subscribes asynchronously. Queue the explicit
    // Home send now. The transport checks connectivity and never retries it.
    pub(super) fn enqueue(&mut self, command: Intent) {
        let syncing = matches!(command, Intent::Refresh | Intent::Check(_));
        let sending = matches!(command, Intent::Send { .. });
        let queued = self.commands.try_send(command).is_ok();
        if sending && queued {
            self.timing = Some(ReplyTiming::start());
        }
        self.busy = queued && !syncing;
        self.syncing = queued && syncing;
        self.error = (!queued).then_some("Session closed");
    }
}

impl Workspace {
    pub(super) fn recovery(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let Some(session) = self.pages[i].session.as_ref().filter(|s| s.interrupted()) else {
            return div();
        };
        let syncing = session.syncing;
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .text_sm()
            .text_color(rgb(MUTED))
            .debug_selector(|| "reply-recovery".into())
            .child(if syncing {
                "Reconnecting… · Partial reply kept"
            } else {
                "Connection lost · Partial reply kept"
            })
            .child(
                Button::new(("reconnect-reply", i))
                    .small()
                    .label("Reconnect")
                    .debug_selector(|| "reconnect-reply".into())
                    .tooltip("Check this reply without resending your message")
                    .disabled(syncing)
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let d = &mut ws.pages[i];
                        if let Some(s) =
                            d.session.as_mut().filter(|s| s.interrupted() && !s.syncing)
                        {
                            if s.online {
                                s.submit(Intent::Refresh);
                            } else if !ws
                                .client
                                .as_ref()
                                .is_some_and(crate::live::Client::reconnect)
                            {
                                d.notice =
                                    Some("Couldn’t reconnect. Try again in a moment.".into());
                            }
                            cx.notify();
                        }
                    })),
            )
    }

    pub(super) fn mark_read(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.pages[i];
        let (Some(id), Some(seq)) = (
            d.existing.clone(),
            d.meta.last().and_then(|m| m["seq"].as_u64()),
        ) else {
            return;
        };
        if self.nav.current() != i
            || !w.is_window_active()
            || seq <= d.read_seq
            || d.archived
            || d.deleted
            || !d.scroll.at_end()
        {
            return;
        }
        d.read_seq = seq;
        self.request(
            vesper_transport::Method::POST,
            format!("/api/v1/chats/{id}/read"),
            Some(serde_json::json!({"seq":seq})),
            w,
            cx,
            move |this, result, _, _| {
                if result.is_err() && this.pages[i].read_seq == seq {
                    this.pages[i].read_seq = 0;
                }
            },
        );
    }

    /// Asks the server to reopen an existing chat's harness session when the
    /// person focuses or types in its composer, so a session that expired
    /// while they read the last reply is warm again by Send. Best effort and
    /// never awaited: the server skips ineligible chats and busy nodes, a node
    /// with the session still parked does nothing, and a real turn always
    /// preempts a preparation. Returns whether it sent a request.
    pub(super) fn warm_session(
        &mut self,
        page: usize,
        now: std::time::Instant,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let demo = self.account.demo;
        let Some(d) = self.pages.get_mut(page) else {
            return false;
        };
        let Some(id) = d.existing.clone() else {
            return false;
        };
        if demo
            || d.archived
            || d.deleted
            || d.dock_only
            || !d.session.as_ref().is_some_and(Session::between_turns)
            || d.warmed.as_ref().is_some_and(|(chat, at)| {
                *chat == id && now.saturating_duration_since(*at) < WARM_EVERY
            })
        {
            return false;
        }
        d.warmed = Some((id.clone(), now));
        self.request_background(
            vesper_transport::Method::POST,
            "/api/v1/chats/prepare".into(),
            Some(serde_json::json!({ "chat_id": id })),
            w,
            cx,
            |_, _, _, _| {},
        );
        true
    }

    pub fn connect(
        &mut self,
        port: u16,
        token: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use vesper_transport::{AuthConfig, Profile};
        self.begin(
            Profile {
                url: format!("http://127.0.0.1:{port}"),
                auth: AuthConfig::Cookie {
                    cookie_name: "vesper_session".into(),
                    token,
                },
                ..Default::default()
            },
            true,
            window,
            cx,
        );
    }

    #[cfg(feature = "snapshots")]
    pub(super) fn check_demo(&self, window: &Window, cx: &mut Context<Self>) {
        match std::env::args().nth(3).as_deref() {
            Some(mode @ ("--smoke" | "--decline")) => self.smoke(mode == "--smoke", window, cx),
            Some("--destinations") => self.destination_check(window, cx),
            Some("--engineering") => self.engineering_check(window, cx),
            Some("--pages") => self.hub_check(window, cx),
            #[cfg(target_os = "macos")]
            Some(mode @ ("--saved-preview" | "--reopen-preview")) => {
                self.preview_check(mode == "--reopen-preview", window, cx)
            }
            Some("--linked-data") => self.linked_check(window, cx),
            Some("--multi") => self.multi_check(window, cx),
            Some("--spaces") => self.spaces_check(window, cx),
            Some("--interrupt") => self.interrupt_check(window, cx),
            Some("--settle") => self.settle_check(window, cx),
            Some("--workflows") => self.workflows(window, cx),
            Some("--resume") => self.resume_check(window, cx),
            _ => {}
        }
    }

    pub(super) fn attach_chat(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.attach_conversation(page, false, window, cx);
    }

    pub(super) fn attach_conversation(
        &mut self,
        page: usize,
        new_chat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = &self.client else {
            return;
        };
        let epoch = self.account.epoch;
        let tab = &self.pages[page];
        let prepare = if self.account.demo {
            None
        } else if let Some(id) = &tab.existing {
            Some(serde_json::json!({"chat_id": id}))
        } else if new_chat {
            tab.preparation_selection()
        } else {
            None
        };
        // Selection changes must never compete with Send for the one command slot.
        let (selection, prepare) = tokio::sync::watch::channel(prepare);
        // Restoring a draft alone leaves it cold. An explicit picker change
        // on that draft can still request the selected session.
        let preparation = (!self.account.demo && tab.existing.is_none()).then_some(selection);
        let attached_warm = tab.existing.clone().filter(|_| !self.account.demo);
        let (commands, updates) = client.conversation(tab.existing.clone(), prepare);
        let tab = &mut self.pages[page];
        // Attaching already asks to prepare an idle chat.
        tab.warmed = attached_warm.map(|id| (id, std::time::Instant::now()));
        if self.account.demo && tab.existing.is_none() && tab.options.harness.is_none() {
            tab.options.harness = Some("claude-code".into());
        }
        tab.editor = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 7));
        cx.observe(&tab.editor, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &tab.editor,
            window,
            move |this, editor, event: &gpui_component::input::InputEvent, w, cx| {
                use gpui_component::input::InputEvent;
                if this.pages[page].editor != *editor {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        this.observe_draft(page, w, cx);
                        this.warm_session(page, std::time::Instant::now(), w, cx);
                    }
                    InputEvent::Focus => {
                        this.warm_session(page, std::time::Instant::now(), w, cx);
                    }
                    _ => {}
                }
            },
        )
        .detach();
        tab.dock_send = None;
        tab.session = Some(Session {
            commands,
            preparation,
            online: false,
            syncing: false,
            busy: false,
            error: None,
            proposal: None,
            partial: None,
            closed: Vec::new(),
            current_from: 0,
            stream: CsStreamStore::new(),
            timing: None,
            accepted_question: None,
            partial_run: None,
            partial_turn: None,
            live_cards: None,
        });
        self.refresh_speaker(page, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this
                    .update_in(cx, |view, window, cx| {
                        if view.account.epoch == epoch {
                            view.receive(page, update, window, cx)
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn receive(
        &mut self,
        page: usize,
        update: Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.receive_dock(page, &update, window, cx);
        // What the draft's chat starts with, shown until its own settings load.
        let draft_execution = matches!(update, Update::Opened(_))
            .then(|| self.draft_chat_execution(page))
            .flatten();
        let tab = &mut self.pages[page];
        if tab.deleted {
            return;
        }
        if let Update::Title(title) = update {
            if !tab.mutating && !title.trim().is_empty() && tab.page.title != title {
                tab.page.title = title;
                cx.notify();
            }
            return;
        }
        if let Update::ContextChanged = update {
            if !tab.mutating {
                self.refresh_context(page, window, cx);
            }
            return;
        }
        if let Update::Speaker(speaker) = update {
            // An @mention routes the message to another persona; the reply
            // that starts now is theirs, not the chat host's.
            tab.extra["speaker"] = speaker;
            self.refresh_speaker(page, window, cx);
            cx.notify();
            return;
        }
        if let Update::Opened(chat) = update {
            let first = tab.existing.is_none();
            if let Some(session) = &mut tab.session {
                session.preparation = None;
            }
            tab.adopt(chat);
            if first {
                // The draft's mode went with the chat's creation and first
                // message; later messages leave the chat's mode alone.
                tab.options.plan = None;
                tab.options.approval = None;
                if let Some(execution) = draft_execution {
                    tab.execution = execution;
                }
            }
            self.refresh_speaker(page, window, cx);
            if first {
                #[cfg(target_os = "macos")]
                self.bind_spoken_chat(page, cx);
                self.refresh_context(page, window, cx);
            }
            cx.notify();
            return;
        }
        let Some(session) = tab.session.as_mut() else {
            return;
        };

        if matches!(update, Update::Failed(_)) {
            tab.dock_send = None;
            tab.pending_command = None;
        }
        let mut follow = tab.scroll.at_end();
        let sync = matches!(
            update,
            Update::Accepted(..) | Update::Settled(..) | Update::Failed(..)
        );
        let settled = matches!(&update, Update::Settled(t, _) if t.active_run.is_none());
        let loaded = matches!(update, Update::Settled(..));
        // A refresh while composing a steer must not silently queue it.
        let same_run = matches!(&update, Update::Settled(t, _)
            if session.busy && session.partial_run.is_some() && t.active_run == session.partial_run);
        #[cfg(target_os = "linux")]
        if settled
            && session.busy
            && !window.is_window_active()
            && let Some(chat) = &tab.existing
        {
            linux::notify(chat, "A conversation has finished.", cx);
        }
        // Initial transcript loads also settle, without changing usage.
        let usage_changed = matches!(update, Update::Accepted(..))
            || (loaded && !settled)
            || (session.busy && matches!(update, Update::Settled(..) | Update::Failed(..)));
        match update {
            event @ (Update::Uploading { .. }
            | Update::Uploaded(_)
            | Update::Posting
            | Update::Rejected) => {
                if let Some(o) = tab.outgoing.as_mut().filter(|o| o.waiting()) {
                    o.progress(event)
                }
            }
            Update::Connection(connected) => {
                session.online = connected;
                if connected && session.partial.is_some() && !session.busy {
                    session.submit(Intent::Refresh);
                }
            }
            Update::Opened(_) | Update::Title(_) | Update::Speaker(_) | Update::ContextChanged => {
                unreachable!()
            }
            Update::Invalidated => {
                if !tab.deleted
                    && !tab.mutating
                    && (session.error.is_none()
                        || session.error == Some("Could not load conversation"))
                {
                    session.submit(Intent::Refresh);
                }
            }
            Update::Accepted(text, edit, receipt) => {
                tab.resume_reply = None;
                tab.interruptions = Default::default();
                if edit && let Some(i) = tab.page.messages.iter().rposition(|m| m.author == "You") {
                    tab.page.messages.truncate(i);
                    tab.items.truncate(i);
                    tab.meta.truncate(i);
                }
                let dock = tab.dock_send.as_ref() == Some(&text);
                if dock {
                    tab.dock_send = None;
                    session.busy = true;
                }
                let retry = edit && !tab.editing;
                if !dock {
                    tab.editing = false;
                }
                let local = !edit
                    && !dock
                    && tab
                        .outgoing
                        .as_ref()
                        .is_some_and(outgoing::Outgoing::waiting);
                if local {
                    tab.outgoing.as_mut().unwrap().acknowledge();
                }
                if !local && !retry && !dock {
                    tab.options.files.clear();
                    tab.options.context_refs.clear();
                    tab.options.research = false;
                }
                tab.dismissed = false;
                let submitted = (!retry)
                    .then(|| tab.pending_command.take())
                    .flatten()
                    .filter(|(_, body)| body == &text);
                let original = submitted
                    .as_ref()
                    .map_or(text.as_str(), |(draft, _)| draft.as_str());
                if !local && !retry && !dock && tab.editor.read(cx).value().as_ref() == original {
                    tab.editor.update(cx, |s, cx| s.set_value("", window, cx));
                }
                session.accepted_question = receipt.map(|m| (tab.page.messages.len(), m));
                tab.page.messages.push(Message {
                    author: "You".into(),
                    body: text,
                });
                // Move the chat to the top now, not when the reply settles.
                tab.last_activity = Some(jiff::Timestamp::now());
                follow |= !local;
            }
            Update::Text(delta) => {
                // Never copy a growing transcript through the UI queue. Replay,
                // reset and turn boundaries use the same reducer as other clients.
                let chunk = delta.delta.clone();
                let Some(turn) = session
                    .stream
                    .apply_delta_incremental(
                        delta,
                        jiff::Timestamp::now().as_second() as f64,
                        false,
                    )
                    .turn
                else {
                    return;
                };
                // Whether the segment after the latest tool call has text yet. The
                // draft keeps earlier segments, so it is not the same as `partial`.
                let writing;
                if let Some(raw) = turn.raw_text_override {
                    writing = !raw.is_empty();
                    // A tool start sends an empty reset that closes the segment
                    // written so far. Keep closed segments in the draft so the
                    // bubble stays mounted instead of vanishing until the next chunk.
                    // While the new segment is empty, end on a paragraph break so
                    // its appended chunks start a new paragraph.
                    session.closed = turn.closed_segments_override.unwrap_or_default();
                    let mut text = session.closed.join("\n\n");
                    if !session.closed.is_empty() {
                        text.push_str("\n\n");
                    }
                    session.current_from = text.len();
                    text.push_str(&raw);
                    session.live_cards = Some(cx.new(|_| rich::CardStates::default()));
                    session.partial = (!text.is_empty()).then_some(text);
                } else if !chunk.is_empty() {
                    writing = true;
                    session.partial.get_or_insert_default().push_str(&chunk);
                } else {
                    return;
                }
                if let Some(timing) = &session.timing
                    && timing.first_delta.get().is_none()
                    && !chunk.trim().is_empty()
                {
                    timing.first_delta.set(Some(timing.sent.elapsed()));
                }
                tab.activity.streaming = writing;
                session.partial_turn = Some((turn.turn_id, turn.segment_generation));
                session.partial_run = Some(turn.run_id);
                // GPUI coalesces notifications into the next display frame. A
                // detached reader never needs to lay out the offscreen tail.
                let row = tab.page.messages.len() + usize::from(tab.more);
                if row < tab.scroll.state.item_count() {
                    tab.scroll.state.remeasure_items(row..row + 1);
                }
            }
            Update::GateProgress(run, progress) => {
                if !session.busy || !tab.activity.gate_progress(&run, *progress) {
                    return;
                }
                let row = tab.page.messages.len() + usize::from(tab.more);
                if row < tab.scroll.state.item_count() {
                    tab.scroll.state.remeasure_items(row..row + 1);
                }
            }
            Update::Receipt(id, delivered) => {
                if tab
                    .outgoing
                    .as_mut()
                    .is_some_and(|o| o.receipt(&id, delivered))
                {
                    tab.outgoing = None;
                }
            }
            Update::Settled(messages, proposal) => {
                session.accepted_question = None;
                if tab.outgoing.as_mut().is_some_and(|o| o.accepted()) {
                    tab.outgoing = None;
                }
                // Sending or editing can advance the chat revision. Never
                // PATCH using the pre-turn value while refresh_context is
                // still fetching the matching server version.
                if let Some(extra) = tab.extra.as_object_mut() {
                    extra.remove("revision");
                }
                tab.unread = self.nav.current() != page
                    && (tab.unread
                        || session.busy
                        || (!tab.items.is_empty()
                            && tab.items.last().map(|m| &m.id)
                                != messages.items.last().map(|m| &m.id)));
                session.syncing = false;
                session.error = None;
                if messages.active_run.is_some()
                    && (!session.busy
                        || (session.partial_run.is_some()
                            && session.partial_run != messages.active_run))
                {
                    // Another client or a queued follow-up started a new turn.
                    tab.interruptions = Default::default();
                }
                if session.busy && settled && session.error.is_none() {
                    tab.activity.settled = Some(std::time::Instant::now());
                }
                // Only offer the new reply when the reader was following the tail.
                // An earlier scroll position, search hit or explicit jump takes priority.
                let last = messages.items.last();
                if messages.active_run.is_some() || last.map(|m| &m.id) != tab.resume_reply.as_ref()
                {
                    tab.resume_reply = None;
                }
                if session.busy
                    && settled
                    && follow
                    && tab.jump.is_none()
                    && (self.nav.current() != page || !window.is_window_active())
                    && let Some(m) = last
                    && m.role == "assistant"
                    && tab.items.last().is_none_or(|old| old.id != m.id)
                    && (m.body_md.chars().nth(600).is_some() || m.body_md.lines().nth(12).is_some())
                {
                    tab.resume_reply = Some(m.id.clone());
                }
                session.busy = messages.active_run.is_some();
                tab.running = session.busy;
                session.proposal = proposal;
                if !session.busy {
                    if let Some(timing) = session.timing.take()
                        && !timing.painted.get()
                    {
                        eprintln!(
                            "chat_timing settled_before_live_paint=true received_text={}",
                            timing.first_delta.get().is_some()
                        );
                    }
                    tab.interruptions
                        .settle(session.partial.as_deref(), &messages.items);
                }
                if !session.busy || session.partial_run != messages.active_run {
                    // Keep the parsed reply, chart inspection, expansion and
                    // source mode across settlement. The saved answer is the
                    // run's newest assistant message: the server strips
                    // follow-ups and fills in data, so its text may differ.
                    if let Some(cards) = session.live_cards.take()
                        && session.partial.is_some()
                        && let Some(run) = &session.partial_run
                        && let Some(item) = messages.items.iter().rev().find(|m| {
                            m.role == "assistant"
                                && m.run_id.as_ref() == Some(run)
                                && !tab.items.iter().any(|old| old.id == m.id)
                        })
                    {
                        tab.card_states.adopt(cards.read(cx), &item.id);
                        if let (Some(chat), Some((turn, segment))) =
                            (&tab.existing, &session.partial_turn)
                        {
                            self.media.previews.adopt(
                                self.account.epoch,
                                chat,
                                turn,
                                *segment,
                                &item.id,
                            );
                        }
                    }
                    session.partial = None;
                    session.closed.clear();
                    session.current_from = 0;
                    session.partial_run = None;
                    session.partial_turn = None;
                    session.stream.clear_all();
                }
                // Preserve earlier pages only when the fresh window overlaps them.
                let keep = if messages.more {
                    messages
                        .items
                        .first()
                        .and_then(|first| tab.items.iter().position(|m| m.id == first.id))
                        .unwrap_or(0)
                } else {
                    0
                };
                if keep == 0 {
                    tab.more = messages.more;
                }
                tab.meta.truncate(keep);
                tab.items.truncate(keep);
                tab.meta.extend(messages.meta);
                tab.items.extend(messages.items);
                tab.rebuild();
            }
            Update::Failed(error) => {
                session.timing = None;
                if let Some(o) = tab.outgoing.as_mut().filter(|o| o.waiting()) {
                    o.fail(error);
                    session.error = None;
                } else {
                    if tab
                        .outgoing
                        .as_ref()
                        .is_some_and(outgoing::Outgoing::accepted)
                    {
                        tab.outgoing = None;
                    }
                    session.error = Some(error);
                }
                // A transport failure is not an authoritative end of turn.
                // Keep the visible reply, fence state and sequence for retry.
                session.syncing = false;
                session.busy = false;
            }
        }
        if follow && !tab.scroll.state.is_following_tail() {
            tab.scroll.scroll_to_bottom();
        }
        if usage_changed {
            self.refresh_usage(window, cx);
        }
        if sync {
            if !same_run {
                self.pages[page].mode = composer::Mode::Queue;
            }
            self.refresh_speaker(page, window, cx);
            self.sync_activity(page, window, cx);
            self.sync_permissions(page, window, cx);
            self.sync_cards(page, window, cx);
        }
        if loaded {
            self.reveal_match(page, window, cx);
            self.preview_recent(page, window, cx);
            self.refresh_context(page, window, cx);
            if follow {
                self.mark_read(page, window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.composer_page();
        if index == SPACES {
            return;
        }
        let inline = self.nav.current() == SPACES;
        let draft = self.pages[index].editor.read(cx).value().to_string();
        let Some(mut text) = self.command_body(index, draft, window, cx) else {
            cx.notify();
            return;
        };
        if self.pages[index].is_stream()
            && self.pages[index].stream.task_mode
            && !text.trim().is_empty()
        {
            text = stream::format_task_mode_prompt(&text);
            self.pages[index].stream.task_mode = false;
        }
        if self.pages[index].session.as_ref().is_some_and(|s| s.busy) && !text.trim().is_empty() {
            if let Some(issue) = self.mode_issue(index) {
                self.pages[index].notice = Some(issue);
                cx.notify();
                return;
            }
            let d = &mut self.pages[index];
            if d.editor.read(cx).is_composing()
                || d.pasting > 0
                || d.pending_send()
                || d.mutating
                || d.archived
                || d.deleted
                || d.interruptions.stopping()
            {
                return;
            }
            match d.mode {
                composer::Mode::Interrupt => {
                    if d.existing.is_none()
                        || d.dock_send.is_some()
                        || d.outgoing.as_ref().is_some_and(|o| !o.accepted())
                        || !d
                            .session
                            .as_ref()
                            .is_some_and(|s| s.online && !s.syncing && s.proposal.is_none())
                    {
                        d.notice = Some("Interrupt unavailable. Your draft is kept.".into());
                    } else {
                        let raw = d.editor.read(cx).value().to_string();
                        d.begin_send(raw, text, window, cx);
                        d.mode = composer::Mode::Queue;
                    }
                    cx.notify()
                }
                mode => self.intervene_with(
                    index,
                    match mode {
                        composer::Mode::Aside => "asides",
                        composer::Mode::Steer => "steer",
                        _ => "followups",
                    },
                    Some(text),
                    window,
                    cx,
                ),
            }
            return;
        }
        let tab = &mut self.pages[index];
        if tab.pasting > 0 || text.trim().is_empty() {
            return;
        }
        if let Some(session) = &tab.session {
            if session.proposal.is_some()
                || tab.deleted
                || tab.archived
                || tab.mutating
                || tab.dock_send.is_some()
                || !session.ready()
            {
                return;
            }
            if tab.outgoing.is_some() && !tab.editing_unsent() {
                tab.notice =
                    Some("Resolve the unsent message before sending your next draft.".into());
                cx.notify();
                return;
            }
            let original = tab.editor.read(cx).value().to_string();
            if tab.editing {
                let mut options = tab.options.clone();
                options.space = tab.space_id.clone();
                tab.pending_command = (original != text).then(|| (original, text.clone()));
                tab.session.as_mut().unwrap().submit(Intent::Send {
                    text,
                    options: Box::new(options),
                    edit: true,
                    delivery: None,
                });
            } else {
                tab.begin_send(original, text, window, cx);
            }
            if inline {
                self.open_space_draft(index, window, cx);
            }
        } else if tab.page.post(&text) {
            tab.editor.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
            tab.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    // An explicit Live Voice session can post only to the same active, empty composer.
    #[cfg(target_os = "macos")]
    pub(super) fn send_spoken(
        &mut self,
        i: usize,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !w.is_window_active()
            || self.nav.current() != i
            || text.trim().is_empty()
            || self.searching
            || self.account.showing
        {
            return false;
        }
        let d = &mut self.pages[i];
        if d.archived
            || d.deleted
            || d.mutating
            || d.editing
            || d.outgoing.is_some()
            || d.prompt.is_some()
            || d.notice.is_some()
            || d.options.research
            || !d.options.files.is_empty()
            || !d.options.context_refs.is_empty()
            || !d.editor.read(cx).value().is_empty()
            || d.permissions.needs_attention()
            || d.proposals.needs_attention()
        {
            return false;
        }
        let Some(session) = d
            .session
            .as_mut()
            .filter(|s| s.ready() && s.proposal.is_none() && s.error.is_none())
        else {
            return false;
        };
        let mut options = d.options.clone();
        options.space = d.space_id.clone();
        options.voice = true;
        session.submit(Intent::Send {
            delivery: None,
            text,
            options: Box::new(options),
            edit: false,
        });
        cx.notify();
        session.busy
    }
    pub(super) fn decide(&mut self, approve: bool, cx: &mut Context<Self>) {
        let i = self.visible_chat();
        if let Some(session) = &mut self.pages[i].session
            && let Some(p) = &session.proposal
        {
            session.submit(Intent::Decide {
                id: p.id.clone(),
                approve,
            });
            cx.notify();
        }
    }

    pub(super) fn approval(
        &self,
        session: &Session,
        p: &Proposal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let decision = |approve| {
            let page = self.visible_chat();
            let id = p.id.clone();
            cx.listener(move |ws, _, _, cx| {
                if ws.visible_chat() == page
                    && ws.pages[page]
                        .session
                        .as_ref()
                        .and_then(|s| s.proposal.as_ref())
                        .is_some_and(|q| q.id == id)
                {
                    ws.decide(approve, cx);
                }
            })
        };
        div()
            .mx_5()
            .mb_3()
            .p_3()
            .bg(rgb(hig::SELECTED))
            .rounded_lg()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(character::nova(usize::MAX - 1, false, true))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Create {} and add to this chat?", p.name)),
                    )
                    .child(div().text_sm().child(format!(
                        "Proposed by {}. This saves a persona you can use in other chats.",
                        p.proposer.as_deref().unwrap_or("an unknown proposer")
                    )))
                    .child(
                        div()
                            .id("persona-details")
                            .max_h(rems(4.))
                            .overflow_y_scroll()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(p.detail.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_end()
                    .when(
                        self.pane_width < 700.
                            || gpui_component::Theme::global(cx).font_size > px(16.),
                        |r| r.w_full(),
                    )
                    .child(
                        Button::new("decline")
                            .label("Decline")
                            .disabled(!session.ready())
                            .on_click(decision(false)),
                    )
                    .child(
                        Button::new("approve")
                            .primary()
                            .label("Create and add")
                            .disabled(!session.ready())
                            .on_click(decision(true)),
                    ),
            )
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod interaction_tests {
    use super::{Session, Update, Workspace};
    use gpui::{
        AppContext, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
    };
    fn recording_prepares(
        cx: &mut gpui::App,
    ) -> (
        crate::live::Client,
        async_channel::Receiver<serde_json::Value>,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let client = crate::live::documents_fixture_result(
            cx,
            move |method, path, body| {
                if method == vesper_transport::Method::POST && path == "/api/v1/chats/prepare" {
                    tx.try_send(body).unwrap();
                }
                Ok(serde_json::json!({}))
            },
            |_| vec![],
        );
        (client, rx)
    }

    fn drain(rx: &async_channel::Receiver<serde_json::Value>) -> Vec<serde_json::Value> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// A session that expired while the person read the last reply is warmed
    /// again when they come back to the composer, before they press Send.
    #[gpui::test]
    fn focusing_or_typing_in_an_existing_chat_warms_its_session(cx: &mut TestAppContext) {
        use std::time::Duration;
        cx.update(gpui_component::init);
        let mut prepares = None;
        let mut workspace = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |v, cx| {
                let (client, rx) = recording_prepares(cx);
                prepares = Some(rx);
                v.client = Some(client);
                // Render the composer, so its focus handle is in the frame.
                v.area = crate::shell::sidebar::Area::Chats;
                v.pages[0].existing = Some("chat".into());
                v.attach_chat(0, w, cx);
                v.pages[0].session.as_mut().unwrap().online = true;
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let (view, prepares) = (workspace.unwrap(), prepares.unwrap());
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        // GPUI only reports focus changes in the active window. Activation
        // also starts a transcript refresh, which this fixture never answers:
        // the chat stays syncing, as it briefly does after switching back.
        ui.update(|w, _| w.activate_window());
        ui.run_until_parked();
        ui.read(|cx| assert!(view.read(cx).pages[0].session.as_ref().unwrap().syncing));
        let backdate = |ui: &mut VisualTestContext| {
            ui.update(|_, cx| {
                view.update(cx, |v, _| {
                    let at = &mut v.pages[0].warmed.as_mut().unwrap().1;
                    *at = at.checked_sub(Duration::from_secs(61)).unwrap();
                });
            });
        };
        let editor = ui.read(|cx| view.read(cx).pages[0].editor.clone());
        let type_text = |ui: &mut VisualTestContext, text: &str| {
            ui.simulate_input(text);
            ui.run_until_parked();
        };

        // Attaching already asked, so focusing right away doesn't ask again.
        ui.update(|w, cx| editor.update(cx, |e, cx| e.focus(w, cx)));
        ui.run_until_parked();
        assert!(drain(&prepares).is_empty());

        // Restoring a draft programmatically isn't the person coming back.
        backdate(&mut ui);
        ui.update(|w, cx| editor.update(cx, |e, cx| e.set_value("Restored", w, cx)));
        ui.run_until_parked();
        assert!(drain(&prepares).is_empty());

        type_text(&mut ui, " and");
        assert_eq!(drain(&prepares), [serde_json::json!({"chat_id": "chat"})]);
        type_text(&mut ui, " more");
        assert!(drain(&prepares).is_empty(), "once a minute at most");

        backdate(&mut ui);
        ui.update(|_, cx| view.update(cx, |v, _| v.pages[0].session.as_mut().unwrap().busy = true));
        type_text(&mut ui, " steer");
        assert!(drain(&prepares).is_empty(), "never while a turn runs");

        ui.update(|_, cx| {
            view.update(cx, |v, _| v.pages[0].session.as_mut().unwrap().busy = false)
        });
        // Coming back to the composer later is a focus in a new frame.
        ui.update(|w, cx| w.blur(cx));
        ui.run_until_parked();
        ui.update(|w, cx| editor.update(cx, |e, cx| e.focus(w, cx)));
        ui.run_until_parked();
        assert_eq!(drain(&prepares), [serde_json::json!({"chat_id": "chat"})]);
    }

    #[gpui::test]
    fn warming_skips_new_archived_and_offline_chats(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut prepares = None;
        cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |v, cx| {
                let (client, rx) = recording_prepares(cx);
                prepares = Some(rx);
                v.client = Some(client);
                let now = std::time::Instant::now();
                let d = &mut v.pages[0];
                d.session = Some(Session::fixture());
                assert!(!v.warm_session(0, now, w, cx), "a new chat prepares itself");

                v.pages[0].existing = Some("chat".into());
                v.pages[0].archived = true;
                assert!(!v.warm_session(0, now, w, cx), "archived");
                v.pages[0].archived = false;
                v.pages[0].session.as_mut().unwrap().online = false;
                assert!(!v.warm_session(0, now, w, cx), "offline");
                v.pages[0].session.as_mut().unwrap().online = true;
                assert!(v.warm_session(0, now, w, cx));

                // The throttle belongs to the chat, not the tab.
                v.pages[0].existing = Some("other".into());
                assert!(v.warm_session(0, now, w, cx));
            });
            gpui_component::Root::new(view, w, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            drain(&prepares.unwrap()),
            [
                serde_json::json!({"chat_id": "chat"}),
                serde_json::json!({"chat_id": "other"})
            ]
        );
    }

    #[gpui::test]
    fn finished_turn_refreshes_harness_usage_before_the_next_poll(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (tx, rx) = async_channel::unbounded();
        cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |v, cx| {
                v.client = Some(
                    crate::live::review_fixture_with(cx, move |path| {
                        if path == "/api/v1/persona-dock" {
                            tx.try_send(()).unwrap();
                        }
                        serde_json::json!({"harnesses":[]})
                    })
                    .0,
                );
                let mut session = Session::fixture();
                session.busy = true;
                v.pages[0].session = Some(session);
                let fresh =
                    crate::live::Transcript::parse(&serde_json::json!({"messages":[]})).unwrap();
                v.receive(0, Update::Settled(fresh, None), w, cx);
            });
            gpui_component::Root::new(view, w, cx)
        });
        cx.run_until_parked();
        assert_eq!(rx.len(), 1);
    }

    #[gpui::test]
    fn settled_turn_invalidates_old_revision_before_a_rename(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |v, cx| {
                let d = &mut v.pages[0];
                d.session = Some(Session::fixture());
                d.extra = serde_json::json!({"revision":7,"effort":"high"});
                let fresh =
                    crate::live::Transcript::parse(&serde_json::json!({"messages":[]})).unwrap();
                v.receive(0, Update::Settled(fresh, None), w, cx);
                assert!(v.pages[0].extra.get("revision").is_none());
                assert_eq!(v.pages[0].extra["effort"], "high");
            });
            gpui_component::Root::new(view, w, cx)
        });
    }

    #[gpui::test]
    fn a_sent_message_moves_the_chat_up_and_a_settled_turn_ends_its_light(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |v, cx| {
                let earlier = "2026-01-01T00:00:00Z".parse().unwrap();
                let d = &mut v.pages[0];
                d.session = Some(Session::fixture());
                d.last_activity = Some(earlier);
                d.running = true;
                v.receive(0, Update::Accepted("Hello".into(), false, None), w, cx);
                assert!(v.pages[0].last_activity > Some(earlier));
                assert_eq!(v.pages[0].activity(true).as_deref(), Some("running"));
                let fresh =
                    crate::live::Transcript::parse(&serde_json::json!({"messages":[]})).unwrap();
                v.receive(0, Update::Settled(fresh, None), w, cx);
                assert_eq!(v.pages[0].activity(true), None);
            });
            gpui_component::Root::new(view, w, cx)
        });
    }

    #[gpui::test]
    fn a_mentioned_persona_answers_under_its_own_name(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |v, cx| {
                let people = serde_json::json!({"personas":[{"id":"iris","name":"Iris"},{"id":"judy","name":"Judy"}]});
                let d = &mut v.pages[0];
                d.existing = Some("chat".into());
                d.persona = Some("Iris".into());
                d.options.persona = Some("iris".into());
                d.session = Some(Session::fixture());
                d.page.messages.clear();
                v.update_personas(&people, w, cx);
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        let deliver = |ui: &mut VisualTestContext, update| {
            ui.update(|w, cx| view.update(cx, |v, cx| v.receive(0, update, w, cx)));
            ui.run_until_parked();
        };
        assert_eq!(ui.read(|cx| view.read(cx).pages[0].speaker(false)), "Iris");
        // The server routed "@Judy …" to Judy: the reply that streams is hers.
        deliver(
            &mut ui,
            Update::Speaker(serde_json::json!({"id":"judy","name":"Judy"})),
        );
        deliver(
            &mut ui,
            Update::Accepted("@Judy can you take a look?".into(), false, None),
        );
        deliver(
            &mut ui,
            Update::Text(
                vesper_client_store::chat_stream::stream_store::CsDeltaInput {
                    chat_id: "chat".into(),
                    run_id: "run".into(),
                    turn_id: "turn".into(),
                    seq: 1,
                    delta: "On it.".into(),
                    reset: true,
                    done: false,
                },
            ),
        );
        ui.read(|cx| {
            let d = &view.read(cx).pages[0];
            // The live row, the activity orbit and the composer all name
            // the speaker.
            assert_eq!(d.speaker(false), "Judy");
            // The chat still belongs to its host; only the speaker moved.
            assert_eq!(d.persona.as_deref(), Some("Iris"));
            assert_eq!(
                d.page.messages.last().map(|m| m.author.as_str()),
                Some("You")
            );
        });
        // A chat whose server sends no speaker keeps its own persona.
        ui.update(|_, cx| view.update(cx, |v, _| v.pages[0].extra = serde_json::Value::Null));
        assert_eq!(ui.read(|cx| view.read(cx).pages[0].speaker(false)), "Iris");
    }

    #[gpui::test]
    fn reading_position_and_selection_survive_stream_updates(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut view = Workspace::new(w, cx);
                view.pages[0].session = Some(Session {
                    busy: true,
                    ..Session::fixture()
                });
                for _ in 0..22 {
                    view.pages[0].page.post("More history");
                }
                view
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let scroll = cx.read(|cx| view.read(cx).pages[0].scroll.clone());
        assert!(!scroll.at_end());
        let body = visual.debug_bounds("body-0").unwrap();
        let start = body.origin + point(px(1.), px(9.));
        let end = start + point(px(135.), px(0.));
        visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        let before = scroll.state.logical_scroll_top();
        let update = |text: &str, visual: &mut VisualTestContext| {
            visual.update(|w, cx| {
                view.update(cx, |v, cx| {
                    v.receive(
                        0,
                        Update::Text(
                            vesper_client_store::chat_stream::stream_store::CsDeltaInput {
                                chat_id: "chat".into(),
                                run_id: "run".into(),
                                turn_id: "turn".into(),
                                seq: 0,
                                delta: text.into(),
                                reset: true,
                                done: false,
                            },
                        ),
                        w,
                        cx,
                    )
                })
            });
            visual.run_until_parked();
        };
        update("New reply", &mut visual);
        update("New reply with a second line\n\nAnd another.", &mut visual);
        assert_eq!(scroll.state.logical_scroll_top(), before);
        visual.simulate_keystrokes("secondary-c");
        let copied = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default();
        assert!(copied.contains("How"), "Clipboard contained {copied:?}");
        scroll.scroll_to_bottom();
        visual.update(|w, _| w.refresh());
        visual.run_until_parked();
        update(&"Next paragraph\n\n".repeat(10), &mut visual);
        assert!(scroll.at_end());
        let state = &scroll.state;
        let tail = state.bounds_for_item(state.item_count() - 1).unwrap();
        assert!((tail.bottom() - state.viewport_bounds().bottom()).abs() <= px(1.));
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[test]
fn activity_dock_owns_running_status_but_errors_stay_visible() {
    let mut s = Session::fixture();
    s.busy = true;
    assert_eq!(s.status(), "");
    s.error = Some("Connection lost");
    assert_eq!(s.status(), "Connection lost");
}

#[cfg(all(test, feature = "snapshots"))]
mod delivery_tests;

#[cfg(all(test, feature = "snapshots"))]
mod streaming_tests;

#[cfg(all(test, feature = "snapshots"))]
mod interruption_tests;
