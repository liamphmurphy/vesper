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
        let (commands, updates) = live::start(port, token);
        self.tabs[0].page = Page::chat("Live chat");
        self.tabs[0].editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(2)
                .placeholder("Message Nova…")
        });
        self.session = Some(Session {
            commands,
            online: false,
            busy: false,
            error: None,
            proposal: None,
            partial: None,
        });
        #[cfg(feature = "snapshots")]
        if let Some(mode @ ("--smoke" | "--decline")) = std::env::args().nth(3).as_deref() {
            self.smoke(mode == "--smoke", window, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this
                    .update_in(cx, |view, window, cx| view.receive(update, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn receive(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let tab = &mut self.tabs[0];
        let mut follow = tab.scroll.max_offset().y + tab.scroll.offset().y <= px(4.);
        match update {
            Update::Connection(connected) => session.online = connected,
            Update::Accepted(text) => {
                if tab.editor.read(cx).value().as_ref() == text {
                    tab.editor.update(cx, |s, cx| s.set_value("", window, cx));
                }
                tab.page.messages.push(Message {
                    author: "You".into(),
                    body: text,
                });
                follow = true;
            }
            Update::Partial(text) => session.partial = Some(text),
            Update::Settled(messages, proposal) => {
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
        let index = self.history.current();
        let tab = &mut self.tabs[index];
        let text = tab.editor.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        if index == 0
            && let Some(session) = &mut self.session
        {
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
        if let Some(session) = &mut self.session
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
