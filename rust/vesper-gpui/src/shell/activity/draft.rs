//! Tool chips inside a live draft, so the reply keeps its place while tools run.
use super::log::quantity;
use super::rows::is_folded_bookkeeping;
use super::*;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, LINE, POSITIVE, SOFT, icon};

impl Activity {
    /// The active turn's visible steps: finished ones and the one running now.
    fn draft_steps(&self) -> (usize, Option<&Step>) {
        let Some((_, seq, run)) = self.active() else {
            return (0, None);
        };
        let steps = run.turns.get(&seq).map_or(&[][..], Vec::as_slice);
        let visible = steps.iter().filter(|s| !is_folded_bookkeeping(s));
        let done = visible.clone().filter(|s| s.done.is_some()).count();
        (done, visible.rev().find(|s| s.done.is_none()))
    }
}

fn chip(selector: &'static str) -> Div {
    div()
        .debug_selector(move || selector.into())
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(3.))
        .rounded_full()
        .text_size(px(12.))
}

impl Workspace {
    /// Chips under the live draft's text. Finished steps fold into one chip,
    /// matching the work log the settled reply shows in the same place.
    pub(in crate::shell) fn draft_chips(&self, i: usize) -> Div {
        let doc = &self.pages[i];
        if doc.session.as_ref().is_none_or(|s| s.partial.is_none()) {
            return div();
        }
        let (done, running) = doc.activity.draft_steps();
        if done == 0 && running.is_none() {
            return div();
        }
        div()
            .debug_selector(|| "draft-chips".into())
            .mt(px(8.))
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .when(done > 0, |v| {
                v.child(
                    chip("draft-chip-done")
                        .bg(rgb(POSITIVE))
                        .text_color(rgb(GREEN))
                        .child(icon(Glyph::Check, GREEN, 12.))
                        .child(quantity(done, "step")),
                )
            })
            .children(running.map(|step| {
                let subject = step.subject.trim();
                chip("draft-chip-running")
                    .border_1()
                    .border_color(rgb(LINE))
                    .text_color(rgb(SOFT))
                    .child(icon(step.verb.glyph(), BLUE, 12.))
                    .child(step.verb.doing())
                    .when(!subject.is_empty(), |v| {
                        v.child(
                            div()
                                .text_color(rgb(BLUE))
                                .max_w(px(260.))
                                .truncate()
                                .child(subject.to_owned()),
                        )
                    })
            }))
    }
}
