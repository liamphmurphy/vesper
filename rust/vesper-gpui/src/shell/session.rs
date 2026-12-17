use super::*;
use crate::live::{Intent, Proposal, Update};
use crate::model::Message;
use crate::shell::style as hig;
impl Document {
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

pub(super) struct Session {
    commands: async_channel::Sender<Intent>,
    online: bool,
    syncing: bool,
    pub(super) busy: bool,
    pub(super) error: Option<&'static str>,
    pub(super) proposal: Option<Proposal>,
    pub(super) partial: Option<String>,
}

impl Session {
    #[cfg(feature = "snapshots")]
    pub(super) fn fixture() -> Self {
        Self {
            commands: async_channel::bounded(1).0,
            online: true,
            syncing: false,
            busy: false,
            error: None,
            proposal: None,
            partial: None,
        }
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

    pub(super) fn ready(&self) -> bool {
        self.online && !self.busy && !self.syncing
    }

    pub(super) fn submit(&mut self, command: Intent) {
        if !self.ready() {
            return;
        }
        self.enqueue(command)
    }

    // A brand new conversation subscribes asynchronously. Queue the explicit
    // Home send now. The transport checks connectivity and never retries it.
    pub(super) fn enqueue(&mut self, command: Intent) {
        let syncing = matches!(command, Intent::Refresh);
        let queued = self.commands.try_send(command).is_ok();
        self.busy = queued && !syncing;
        self.syncing = queued && syncing;
        self.error = (!queued).then_some("Session closed");
    }
}

impl Workspace {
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
            Some("--workflows") => self.workflows(window, cx),
            Some("--resume") => self.resume_check(window, cx),
            _ => {}
        }
    }

    pub(super) fn attach_chat(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        let epoch = self.account.epoch;
        let (commands, updates) = client.conversation(self.pages[page].existing.clone());
        let tab = &mut self.pages[page];
        if self.account.demo && tab.existing.is_none() {
            tab.options.harness = Some("claude-code".into());
        }
        tab.editor = cx.new(|cx| TextareaState::new(window, cx).rows(2));
        cx.observe(&tab.editor, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &tab.editor,
            window,
            move |this, editor, event: &gpui_component::input::InputEvent, w, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change)
                    && this.pages[page].editor == *editor
                {
                    this.observe_draft(page, w, cx);
                }
            },
        )
        .detach();
        tab.dock_send = None;
        tab.session = Some(Session {
            commands,
            online: false,
            syncing: false,
            busy: false,
            error: None,
            proposal: None,
            partial: None,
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

    fn receive(
        &mut self,
        page: usize,
        update: Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.receive_dock(page, &update, window, cx);
        let tab = &mut self.pages[page];
        if tab.deleted {
            return;
        }
        if let Update::Opened(chat) = update {
            let first = tab.existing.is_none();
            tab.adopt(chat);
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
            Update::Running | Update::Accepted(..) | Update::Settled(..) | Update::Failed(..)
        );
        let settled = matches!(update, Update::Settled(..));
        #[cfg(target_os = "linux")]
        if settled
            && session.busy
            && !window.is_window_active()
            && let Some(chat) = &tab.existing
        {
            linux::notify(chat, "A conversation has finished.", cx);
        }
        // Initial transcript loads also settle, without changing usage.
        let usage_changed = matches!(update, Update::Running | Update::Accepted(..))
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
            Update::Connection(connected) => session.online = connected,
            Update::Opened(_) => unreachable!(),
            Update::Invalidated => {
                if !tab.deleted
                    && !tab.mutating
                    && (session.error.is_none()
                        || session.error == Some("Could not load conversation"))
                {
                    session.submit(Intent::Refresh);
                }
            }
            Update::Running => session.busy = true,
            Update::Accepted(text, edit) => {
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
                let submitted = tab.pending_command.take().filter(|(_, body)| body == &text);
                let original = submitted
                    .as_ref()
                    .map_or(text.as_str(), |(draft, _)| draft.as_str());
                if !local && !retry && !dock && tab.editor.read(cx).value().as_ref() == original {
                    tab.editor.update(cx, |s, cx| s.set_value("", window, cx));
                }
                tab.page.messages.push(Message {
                    author: "You".into(),
                    body: text,
                });
                // Move the chat to the top now, not when the reply settles.
                tab.last_activity = Some(jiff::Timestamp::now());
                follow |= !local;
            }
            Update::Partial(text) => {
                let scanner = &mut tab.activity.fences;
                if !session
                    .partial
                    .as_ref()
                    .is_some_and(|old| text.starts_with(old.as_str()))
                {
                    scanner.reset()
                }
                scanner.advance(&text);
                session.partial = Some(text)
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
            Update::Settled(messages, proposal) => {
                if tab
                    .outgoing
                    .as_mut()
                    .is_some_and(|o| o.reconcile(&messages))
                {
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
                session.busy = false;
                tab.running = false;
                session.proposal = proposal;
                session.partial = None;
                tab.activity.fences.reset();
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
                session.partial = None;
                tab.activity.fences.reset();
                session.syncing = false;
                session.busy = false;
            }
        }
        if follow {
            tab.scroll.scroll_to_bottom();
        }
        if usage_changed {
            self.refresh_usage(window, cx);
        }
        if sync {
            self.sync_activity(page, window, cx);
            self.sync_permissions(page, window, cx);
            self.sync_cards(page, window, cx);
        }
        if settled {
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
        let Some(text) = self.command_body(index, draft, window, cx) else {
            cx.notify();
            return;
        };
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
                v.receive(0, Update::Accepted("Hello".into(), false), w, cx);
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
    fn reading_position_and_selection_survive_stream_updates(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut view = Workspace::new(w, cx);
                view.pages[0].session = Some(Session {
                    commands: async_channel::bounded(1).0,
                    online: true,
                    syncing: false,
                    busy: true,
                    error: None,
                    proposal: None,
                    partial: None,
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
                    v.receive(0, Update::Partial(text.into()), w, cx)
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
