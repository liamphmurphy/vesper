//! One unconfirmed send per document, independent of both server history and
//! the next composer draft. Only explicit user actions enqueue a POST.
use super::*;
use crate::live::{Choices, Delivery, Intent, Update};
use serde::{Deserialize, Serialize};
mod view;

/// What Execute plan sends: the plan itself is already in the conversation.
pub(super) const EXECUTE_PLAN_PROMPT: &str = "Execute the plan.";
/// What it sends once follow-ups have amended the plan.
pub(super) const EXECUTE_REVISED_PLAN_PROMPT: &str =
    "Execute the plan, including the changes agreed in the follow-ups.";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Draft {
    pub text: String,
    pub choices: Choices,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Saved {
    pub draft: Draft,
    body: String,
    #[serde(default)]
    id: Option<String>,
    check: bool,
    // Park the follow-up draft while editing an unsent message.
    pub next: Option<Draft>,
}

#[derive(PartialEq, Eq)]
enum State {
    Sending,
    Uploading { bytes: usize, total: usize },
    Posting,
    Accepted,
    Failed(&'static str),
    Unconfirmed,
}

pub(super) struct Outgoing {
    saved: Saved,
    uploaded: Vec<String>,
    sizes: Vec<usize>,
    state: State,
    cancel: Option<async_channel::Sender<()>>,
}

impl Outgoing {
    pub(super) fn restored(saved: Saved) -> Self {
        let state = if saved.check {
            State::Unconfirmed
        } else {
            State::Failed("Recovered unsent message")
        };
        Self {
            saved,
            uploaded: vec![],
            sizes: vec![],
            state,
            cancel: None,
        }
    }

    pub(super) fn snapshot(&self, has_chat: bool) -> Option<Saved> {
        if self.state == State::Accepted {
            return None;
        }
        let mut saved = self.saved.clone();
        // The request could reach the server between this write and a crash.
        saved.check = has_chat
            && matches!(
                self.state,
                State::Sending | State::Uploading { .. } | State::Posting | State::Unconfirmed
            );
        Some(saved)
    }

    pub(super) fn temporary(&self) -> bool {
        self.saved.draft.choices.temporary
            || self
                .saved
                .next
                .as_ref()
                .is_some_and(|d| d.choices.temporary)
    }
    pub(super) fn accepted(&self) -> bool {
        self.state == State::Accepted
    }
    pub(super) fn waiting(&self) -> bool {
        matches!(
            self.state,
            State::Sending | State::Uploading { .. } | State::Posting
        )
    }

    fn dispatch(&mut self, session: &mut Session) {
        let (stop, cancel) = async_channel::bounded(1);
        self.state = State::Sending;
        self.cancel = Some(stop);
        let mut options = self.saved.draft.choices.clone();
        options
            .context_refs
            .retain(|r| r["kind"] != composer::excerpts::EXCERPT);
        session.enqueue(Intent::Send {
            text: self.saved.body.clone(),
            options: Box::new(options),
            edit: false,
            delivery: Some(Delivery {
                id: self
                    .saved
                    .id
                    .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
                    .clone(),
                uploaded: self.uploaded.clone(),
                cancel,
            }),
        });
        if !session.busy {
            self.state = State::Failed("Session closed");
            self.cancel = None;
        }
    }

    pub(super) fn progress(&mut self, update: Update) {
        match update {
            Update::Uploading {
                index,
                bytes,
                total,
            } if index == self.uploaded.len() => {
                self.sizes.resize(index + 1, total);
                self.sizes[index] = total;
                self.state = State::Uploading { bytes, total };
            }
            Update::Uploaded(id) => {
                self.uploaded.push(id);
                self.state = State::Sending;
            }
            Update::Posting => {
                self.cancel = None;
                self.state = State::Posting;
            }
            Update::Rejected => self.state = State::Sending,
            _ => {}
        }
    }

    pub(super) fn acknowledge(&mut self) {
        self.cancel = None;
        self.state = State::Accepted;
    }

    pub(super) fn fail(&mut self, error: &'static str) {
        self.cancel = None;
        self.state = if self.state == State::Posting {
            State::Unconfirmed
        } else {
            State::Failed(error)
        };
    }

    // Matching content is never a receipt, even for text-only messages.
    pub(super) fn receipt(&mut self, id: &str, delivered: bool) -> bool {
        if self.state != State::Unconfirmed || self.saved.id.as_deref() != Some(id) {
            return false;
        }
        if !delivered {
            self.state = State::Failed("No delivery receipt found");
        }
        delivered
    }
}

impl Document {
    pub(super) fn begin_send(
        &mut self,
        raw: String,
        body: String,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if self.session.is_none() {
            return;
        }
        let next = self.outgoing.take().and_then(|o| o.saved.next);
        let body = composer::excerpts::quoted_body(body, &self.options.context_refs);
        self.dispatch_message(raw, body, self.options.clone());
        if let Some(next) = next {
            self.replace_draft(next, w, cx);
        } else {
            self.options.files.clear();
            self.options.context_refs.clear();
            self.options.research = false;
            self.editor.update(cx, |s, cx| {
                s.set_value("", w, cx);
                s.focus(w, cx)
            });
        }
    }

    // Continue is a new, explicit text turn. Keep the next draft, selection,
    // context and attachments in place, including on a failed delivery.
    pub(super) fn continue_reply(&mut self) {
        self.send_queued("Continue from where you stopped.".to_owned());
    }
    pub(super) fn can_dispatch_queued(&self) -> bool {
        !self.deleted
            && !self.archived
            && !self.editing
            && self.dock_send.is_none()
            && self.outgoing.as_ref().is_none_or(Outgoing::accepted)
            && self.session.as_ref().is_some_and(Session::can_send_now)
    }
    pub(super) fn send_queued(&mut self, prompt: String) {
        self.send_queued_with_plan(prompt, None);
    }

    /// Executes the plan the chat made in Plan mode: one message that turns
    /// Plan mode off as it's sent, so its turn may make the changes. The
    /// draft, its attachments and context stay for the person's next message.
    /// `revised`: follow-ups amended the plan, so the request covers them.
    pub(super) fn execute_plan(&mut self, revised: bool) {
        // Nothing sends without a session, so Plan mode stays on with it.
        if self.session.is_none() {
            return;
        }
        let prompt = if revised {
            EXECUTE_REVISED_PLAN_PROMPT
        } else {
            EXECUTE_PLAN_PROMPT
        };
        self.send_queued_with_plan(prompt.to_owned(), Some(false));
        self.execution["plan_mode"] = Value::Bool(false);
    }

    fn send_queued_with_plan(&mut self, prompt: String, plan: Option<bool>) {
        let mut choices = self.options.clone();
        choices.files.clear();
        choices.context_refs.clear();
        choices.research = false;
        choices.voice = false;
        choices.plan = plan;
        self.dispatch_message(prompt.clone(), prompt, choices);
    }

    fn dispatch_message(&mut self, raw: String, body: String, mut choices: Choices) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        choices.space = self.space_id.clone();
        let mut pending = Outgoing::restored(Saved {
            draft: Draft { text: raw, choices },
            body,
            check: false,
            next: None,
            id: Some(uuid::Uuid::new_v4().to_string()),
        });
        pending.dispatch(session);
        self.outgoing = Some(pending);
        self.dismissed = false;
        self.last_activity = Some(jiff::Timestamp::now());
        self.scroll.scroll_to_bottom();
    }

    fn replace_draft(&mut self, draft: Draft, w: &mut Window, cx: &mut Context<Workspace>) {
        self.options = draft.choices;
        self.editor.update(cx, |s, cx| {
            s.set_value(draft.text, w, cx);
            s.focus(w, cx)
        });
    }

    pub(super) fn editing_unsent(&self) -> bool {
        self.outgoing
            .as_ref()
            .is_some_and(|o| o.saved.next.is_some())
    }
    pub(super) fn pending_send(&self) -> bool {
        self.outgoing.as_ref().is_some_and(Outgoing::waiting)
    }

    pub(super) fn cancel_upload(&mut self) {
        if let Some(o) = self.outgoing.as_mut()
            && let Some(stop) = o.cancel.take()
        {
            let _ = stop.try_send(());
        }
    }

    pub(super) fn edit_unsent(&mut self, w: &mut Window, cx: &mut Context<Workspace>) {
        if self.pasting > 0 {
            return;
        }
        let Some(o) = self.outgoing.as_mut() else {
            return;
        };
        if !matches!(o.state, State::Failed(_)) {
            return;
        }
        let draft = if let Some(next) = o.saved.next.take() {
            next
        } else {
            o.saved.next = Some(Draft {
                text: self.editor.read(cx).value().to_string(),
                choices: self.options.clone(),
            });
            o.saved.draft.clone()
        };
        self.replace_draft(draft, w, cx);
        cx.notify();
    }

    pub(super) fn retry_unsent(&mut self, cx: &mut Context<Workspace>) {
        let (Some(o), Some(session)) = (&mut self.outgoing, &mut self.session) else {
            return;
        };
        if !session.ready()
            || session.proposal.is_some()
            || self.archived
            || self.deleted
            || self.mutating
            || o.saved.next.is_some()
        {
            return;
        }
        match o.state {
            State::Unconfirmed => {
                if let Some(key) = o.saved.id.clone() {
                    session.submit(Intent::Check(key))
                }
            }
            State::Failed(_) => o.dispatch(session),
            _ => return,
        }
        cx.notify();
    }
}
