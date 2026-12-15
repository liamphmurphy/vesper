use super::*;
use crate::live::{self, Intent, Proposal, Update};
use crate::model::Message;

pub(super) struct Session {
    commands: async_channel::Sender<Intent>,
    online: bool,
    busy: bool,
    error: Option<&'static str>,
    pub(super) proposal: Option<Proposal>,
    pub(super) partial: Option<String>,
}

impl Session {
    pub(super) fn status(&self) -> &'static str {
        if let Some(error) = self.error {
            error
        } else if !self.online {
            "Connecting…"
        } else if self.busy {
            "Working…"
        } else if self.proposal.is_some() {
            "Waiting for your decision"
        } else {
            "Connected · scripted replies"
        }
    }

    pub(super) fn activity(&self, unread: bool, active: bool) -> Option<String> {
        vesper_client_shell::nav::tab_list::sh_nav_chat_tab_activity(
            self.busy.then(|| "running".into()),
            i64::from(unread),
            self.proposal.is_some() || self.error.is_some(),
            active,
        )
    }

    pub(super) fn ready(&self) -> bool {
        self.online && !self.busy
    }

    fn submit(&mut self, command: Intent) {
        if !self.ready() {
            return;
        }
        self.busy = self.commands.try_send(command).is_ok();
        self.error = (!self.busy).then_some("Session closed");
    }
}

impl Workspace {
    pub fn connect(
        &mut self,
        port: u16,
        token: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (client, recent) = live::Client::start(port, token);
        self.client = Some(client);
        cx.spawn_in(window, async move |this, cx| {
            let result = recent.recv().await;
            let _ = this.update_in(cx, |view, w, cx| {
                match result {
                    Ok(chats) => {
                        for chat in chats.into_iter().rev() {
                            let mut doc = Document::new(Page::chat(&chat.title), false, w, cx);
                            doc.existing = Some(chat.id);
                            view.pages.push(doc);
                        }
                    }
                    Err(_) => view.history_failed = true,
                }
                cx.notify();
            });
        })
        .detach();
        self.pages[0].page = Page::chat("Live chat");
        self.attach_chat(0, window, cx);
        #[cfg(feature = "snapshots")]
        match std::env::args().nth(3).as_deref() {
            Some(mode @ ("--smoke" | "--decline")) => self.smoke(mode == "--smoke", window, cx),
            Some("--multi") => self.multi_check(window, cx),
            Some("--resume") => self.resume_check(window, cx),
            _ => {}
        }
    }

    pub(super) fn attach_chat(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        let (commands, updates) = client.conversation(self.pages[page].existing.clone());
        let tab = &mut self.pages[page];
        tab.editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(2)
                .placeholder("Message Nova…")
        });
        cx.observe(&tab.editor, |_, _, cx| cx.notify()).detach();
        tab.session = Some(Session {
            commands,
            online: false,
            busy: false,
            error: None,
            proposal: None,
            partial: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this
                    .update_in(cx, |view, window, cx| {
                        view.receive(page, update, window, cx)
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
        let tab = &mut self.pages[page];
        let Some(session) = tab.session.as_mut() else {
            return;
        };

        let mut follow = tab.scroll.max_offset().y + tab.scroll.offset().y <= px(4.);
        match update {
            Update::Connection(connected) => session.online = connected,
            Update::Accepted(text) => {
                if tab.editor.read(cx).value().as_ref() == text {
                    tab.editor.update(cx, |s, cx| s.set_value("", window, cx));
                }
                if tab.page.messages.is_empty() {
                    tab.page.title = text
                        .trim()
                        .lines()
                        .next()
                        .unwrap_or("Chat")
                        .chars()
                        .take(64)
                        .collect();
                }
                tab.page.messages.push(Message {
                    author: "You".into(),
                    body: text,
                });
                follow = true;
            }
            Update::Partial(text) => session.partial = Some(text),
            Update::Settled(messages, proposal) => {
                tab.unread = session.busy && self.nav.current() != page;
                session.busy = false;
                session.proposal = proposal;
                session.partial = None;
                tab.page.messages = messages
                    .into_iter()
                    .map(|m| Message {
                        author: match m.role.as_str() {
                            "user" => "You".into(),
                            "assistant" => m.persona_name.unwrap_or_else(|| "Assistant".into()),
                            _ => "Vesper".into(),
                        },
                        body: m.body_md,
                    })
                    .collect();
            }
            Update::Failed(error) => {
                session.error = Some(error);
                session.busy = false;
            }
        }
        if follow {
            tab.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.nav.current();
        let tab = &mut self.pages[index];
        let text = tab.editor.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        if let Some(session) = &mut tab.session {
            if session.proposal.is_some() {
                return;
            }
            session.submit(Intent::Send(text));
        } else if tab.page.post(&text) {
            tab.editor.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
            tab.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(super) fn decide(&mut self, approve: bool, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.pages[self.nav.current()].session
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
        div()
            .mx_5()
            .mb_3()
            .p_3()
            .bg(rgb(0x242e3c))
            .rounded_lg()
            .flex()
            .items_center()
            .gap_2()
            .child(character::nova(usize::MAX - 1, false, true))
            .child(
                div()
                    .flex_1()
                    .child(format!("Add {} to this chat?", p.name))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Creates a persona with all capabilities off."),
                    ),
            )
            .child(
                Button::new("decline")
                    .label("Decline")
                    .disabled(!session.ready())
                    .on_click(cx.listener(|this, _, _, cx| this.decide(false, cx))),
            )
            .child(
                Button::new("approve")
                    .primary()
                    .label("Approve")
                    .disabled(!session.ready())
                    .on_click(cx.listener(|this, _, _, cx| this.decide(true, cx))),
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
    fn reading_position_and_selection_survive_stream_updates(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut view = Workspace::new(w, cx);
                view.pages[0].session = Some(Session {
                    commands: async_channel::bounded(1).0,
                    online: true,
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
        assert!(scroll.max_offset().y > px(300.));
        let body = visual.debug_bounds("body-0").unwrap();
        let start = body.origin + point(px(1.), px(9.));
        let end = start + point(px(135.), px(0.));
        visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        let before = scroll.offset();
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
        assert_eq!(scroll.offset(), before);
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
        assert!((scroll.offset().y + scroll.max_offset().y).abs() <= px(1.));
    }
}
