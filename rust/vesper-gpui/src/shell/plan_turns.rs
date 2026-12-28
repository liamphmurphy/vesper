//! Plan mode in the transcript: which replies came from a Plan turn, and
//! Execute plan under the latest whole plan.
use super::outgoing::EXECUTE_PLAN_PROMPT;
use super::row::PlanMark;
use super::*;
use crate::shell::style as hig;
use gpui_component::Icon;

/// What follows a Plan reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlanCard {
    /// The latest plan, whole, with the chat idle: Execute plan carries it
    /// out. `updated`: follow-ups amended it.
    Ready { updated: bool },
    /// The person carried this plan out next.
    Executed,
}

impl Document {
    /// How reply `n`'s name line marks its Plan turn; `None` for any other
    /// message. The server records the mode each turn ran in, so this holds
    /// after the chat leaves Plan mode.
    /// A Plan reply that follows another Plan reply answered a follow-up on
    /// that plan (the server told its turn so); a run of them is one plan.
    pub(super) fn plan_mark(&self, n: usize) -> Option<PlanMark> {
        let meta = self.meta.get(n)?;
        (meta["role"] == "assistant" && meta["plan_mode"] == true)
            .then(|| Self::mark_after(&self.meta[..n]))
    }

    /// The mark on the reply being written: its turn runs in the chat's
    /// current mode.
    pub(super) fn live_plan_mark(&self) -> Option<PlanMark> {
        (self.execution["plan_mode"] == true).then(|| Self::mark_after(&self.meta))
    }

    /// A Plan turn's mark, given the messages before its reply.
    fn mark_after(before: &[Value]) -> PlanMark {
        let previous = before.iter().rev().find(|m| m["role"] == "assistant");
        if previous.is_some_and(|m| m["plan_mode"] == true) {
            PlanMark::FollowUp
        } else {
            PlanMark::Plan
        }
    }

    /// The card under reply `n`. Only a Plan turn that finished cleanly made
    /// a plan to execute (a stopped or failed one left part of it), and only
    /// the latest one can still be executed. Switching to Plan mode alone
    /// offers nothing: there's no plan yet.
    pub(super) fn plan_card(&self, n: usize) -> Option<PlanCard> {
        let mark = self.plan_mark(n)?;
        if self.meta[n]["plan_finished"] != true {
            return None;
        }
        // Notes Vesper adds between turns don't count as the next message.
        let next = self.meta[n + 1..].iter().find(|m| m["role"] != "system");
        match next {
            // An unconfirmed send (even a failed one, which retries from
            // its own bubble) already follows the plan.
            None => {
                let idle =
                    !self.session.as_ref().is_some_and(|s| s.busy) && self.outgoing.is_none();
                idle.then_some(PlanCard::Ready {
                    updated: mark == PlanMark::FollowUp,
                })
            }
            Some(m) => (m["role"] == "user"
                && m["body_md"]
                    .as_str()
                    .is_some_and(|b| b.starts_with(EXECUTE_PLAN_PROMPT.trim_end_matches('.'))))
            .then_some(PlanCard::Executed),
        }
    }
}

impl Workspace {
    /// Execute plan under the latest whole plan, or a note that the person
    /// executed this one.
    pub(super) fn plan_card(&self, i: usize, n: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let d = &self.pages[i];
        let card = d.plan_card(n)?;
        let PlanCard::Ready { updated } = card else {
            return Some(self.plan_executed(i));
        };
        let column = self.plan_column(i);
        let button = Button::new(("execute-plan", n))
            .small()
            .primary()
            .label("Execute plan")
            .debug_selector(|| "execute-plan".into())
            .accessibility_label("Execute plan: turn Plan mode off and carry it out")
            .disabled(d.mutating || d.archived || d.deleted)
            .on_click(cx.listener(move |ws, _, w, cx| {
                ws.pages[i].execute_plan(updated);
                ws.pages[i].editor.update(cx, |s, cx| s.focus(w, cx));
                cx.notify();
            }));
        Some(
            column
                .mb_2()
                .child(
                    div()
                        .debug_selector(|| "plan-ready".into())
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(hig::GREEN))
                        .bg(rgb(hig::POSITIVE))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(hig::GREEN))
                                        .child(if updated {
                                            "Plan ready · updated"
                                        } else {
                                            "Plan ready"
                                        }),
                                )
                                .child(
                                    div()
                                        .whitespace_normal()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(
                                            "Nothing has changed yet. Execute plan turns Plan mode off and carries it out.",
                                        ),
                                ),
                        )
                        .child(button),
                )
                .into_any_element(),
        )
    }

    /// Lines a card up with the reply text above it.
    fn plan_column(&self, i: usize) -> Div {
        div()
            .w_full()
            .max_w(px(self.hub.appearance.column()))
            .when(!self.personal_chat_view(i), |v| {
                v.pl(px(self.hub.appearance.diameter() + 10.))
            })
    }

    fn plan_executed(&self, i: usize) -> AnyElement {
        self.plan_column(i)
            .debug_selector(|| "plan-executed".into())
            .mb_1()
            .flex()
            .items_center()
            .gap_1()
            .text_xs()
            .text_color(rgb(hig::GREEN))
            .child(Icon::new(IconName::Check).size(px(12.)))
            .child("Plan executed")
            .into_any_element()
    }
}
