//! The Work pane's inspector: the step or subagents picked on a reply's rail,
//! with the whole request and output the rail has no room for.
use super::rows::{is_folded_bookkeeping, mono, sections, took};
use super::steps::Verb;
use super::*;
use gpui_component::Selectable;
use gpui_kit_assets::IconName as Glyph;
use std::ops::Range;
use style::{BLUE, GREEN, LINE, POSITIVE, RED, SOFT, SUNKEN, icon};

/// Taller than the rail's in-place detail: the pane is there to read it.
const OUTPUT_HEIGHT: f32 = 480.;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Selection {
    Step(log::Key, usize),
    /// The subagents that steps in the range started, or with `None` those
    /// whose starting step never arrived.
    Agents(log::Key, Option<Range<usize>>),
}

impl Selection {
    fn key(&self) -> &log::Key {
        match self {
            Self::Step(key, _) | Self::Agents(key, _) => key,
        }
    }
}

impl Activity {
    /// What the Work pane shows: the running step while following, else the pick.
    pub(super) fn inspected(&self) -> Option<Selection> {
        if self.follow
            && let Some((id, seq, run)) = self.active()
        {
            let calls = run.turns.get(&seq)?;
            let ix = calls
                .iter()
                .rposition(|s| s.done.is_none() && !is_folded_bookkeeping(s))
                .or_else(|| calls.iter().rposition(|s| !is_folded_bookkeeping(s)))?;
            return Some(Selection::Step((id.to_owned(), seq), ix));
        }
        self.selected.clone()
    }

    /// The Work pane shows the inspector instead of the turn's results.
    pub(in crate::shell) fn inspecting(&self) -> bool {
        self.selected.is_some() || self.follow
    }

    pub(in crate::shell) fn stop_inspecting(&mut self) {
        self.selected = None;
        self.follow = false;
    }

    fn steps_of(&self, key: &log::Key) -> &[Step] {
        self.runs
            .get(&key.0)
            .and_then(|r| r.turns.get(&key.1))
            .map_or(&[], Vec::as_slice)
    }
}

impl Workspace {
    /// A rail row was clicked. Beside a Work pane it opens there; a docked or
    /// background chat has no pane, so the row opens in place instead.
    pub(super) fn rail_click(
        &mut self,
        i: usize,
        selection: Selection,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pages[i].dock_only || self.nav.current() != i {
            let log = &mut self.pages[i].activity.log;
            let open = match selection {
                Selection::Step(key, ix) => log.steps.entry((key, ix)).or_default(),
                Selection::Agents(key, steps) => {
                    log.agents.entry((key, steps.map(|r| r.start))).or_default()
                }
            };
            *open = !*open;
            self.pages[i].scroll.invalidate();
            cx.notify();
            return;
        }
        let shown = self.work_visible(i);
        let a = &mut self.pages[i].activity;
        // Clicking what the pane already shows puts it back to the turn's results.
        let again = shown && a.inspected().as_ref() == Some(&selection);
        a.follow = false;
        a.selected = (!again).then_some(selection);
        self.show_work(i, w, cx);
        w.focus(&self.work_focus, cx);
        cx.notify();
    }

    /// Up and Down walk the turn's steps, Escape goes back to its results.
    fn work_key(&mut self, i: usize, key: &str, cx: &mut Context<Self>) -> bool {
        let a = &mut self.pages[i].activity;
        if key == "escape" {
            if !a.inspecting() {
                return false;
            }
            a.stop_inspecting();
            cx.notify();
            return true;
        }
        let step = match key {
            "up" => -1,
            "down" => 1,
            _ => return false,
        };
        let Some(Selection::Step(turn, at)) = a.inspected() else {
            return false;
        };
        let calls = a.steps_of(&turn);
        let walkable = |ix: &usize| !is_folded_bookkeeping(&calls[*ix]);
        let next = if step < 0 {
            (0..at).rev().find(walkable)
        } else {
            (at + 1..calls.len()).find(walkable)
        };
        if let Some(next) = next {
            a.follow = false;
            a.selected = Some(Selection::Step(turn, next));
            cx.notify();
        }
        true
    }

    /// The Work pane's view of the picked step or subagents, or `None` to
    /// show the turn's results.
    pub(in crate::shell) fn work_inspector(
        &self,
        i: usize,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let a = &self.pages[i].activity;
        if !a.inspecting() {
            return None;
        }
        let still = self.hub.appearance.still || cx.reduce_motion();
        let live_turn = a.active().map(|(id, seq, _)| (id.to_owned(), seq));
        let selection = a.inspected();
        let live = selection
            .as_ref()
            .is_some_and(|s| Some(s.key()) == live_turn.as_ref());
        let back = Button::new(("work-back", i))
            .debug_selector(|| "work-back".into())
            .small()
            .ghost()
            .icon(Glyph::ChevronLeft)
            .label("Turn results")
            .on_click(cx.listener(move |ws, _, _, cx| {
                ws.pages[i].activity.stop_inspecting();
                cx.notify();
            }));
        let following = a.follow;
        let follow = live_turn.is_some().then(|| {
            Button::new(("work-follow", i))
                .debug_selector(|| "work-follow".into())
                .small()
                .ghost()
                .selected(following)
                .icon(Glyph::LocateFixed)
                .label("Follow")
                .tooltip("Show each step as it runs")
                .on_click(cx.listener(move |ws, _, _, cx| {
                    let a = &mut ws.pages[i].activity;
                    a.follow = !a.follow;
                    if a.follow {
                        a.selected = None;
                    }
                    cx.notify();
                }))
        });
        let bar = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .pb(px(10.))
            .mb(px(12.))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(back)
            .child(div().flex_1())
            .children(follow);
        let body = match &selection {
            None => div()
                .text_color(rgb(MUTED))
                .child("Waiting for the first step…"),
            Some(Selection::Step(key, ix)) if *ix < a.steps_of(key).len() => {
                self.step_view(i, &key.0, (a.steps_of(key), *ix), (live, still), cx)
            }
            Some(Selection::Step(..)) => div()
                .text_color(rgb(MUTED))
                .child("This step is no longer available."),
            Some(Selection::Agents(key, steps)) => {
                let lanes = a
                    .runs
                    .get(&key.0)
                    .and_then(|r| r.lanes.get(&key.1))
                    .map_or(&[][..], Vec::as_slice);
                lanes::list(
                    i,
                    key,
                    lanes,
                    steps.clone(),
                    (live, still || live),
                    &a.log.lanes,
                    cx,
                )
                .unwrap_or_else(|| {
                    div()
                        .text_color(rgb(MUTED))
                        .child("These subagents are no longer available.")
                })
            }
        };
        Some(
            div()
                .id(("work-inspector", i))
                .debug_selector(|| "work-inspector".into())
                .track_focus(&self.work_focus)
                .on_key_down(cx.listener(move |ws, e: &KeyDownEvent, _, cx| {
                    let m = &e.keystroke.modifiers;
                    if !(m.platform || m.control || m.alt) && ws.work_key(i, &e.keystroke.key, cx) {
                        cx.stop_propagation();
                    }
                }))
                .flex()
                .flex_col()
                .child(bar)
                .child(body),
        )
    }

    fn step_view(
        &self,
        i: usize,
        run: &str,
        (calls, ix): (&[Step], usize),
        (live, still): (bool, bool),
        cx: &mut Context<Self>,
    ) -> Div {
        let a = &self.pages[i].activity;
        let (step, count) = (&calls[ix], calls.len());
        let failed = step.done == Some(false);
        let running = live && step.done.is_none();
        let ink = if failed {
            RED
        } else if running {
            BLUE
        } else {
            TEXT
        };
        let status = if failed {
            "Failed".to_owned()
        } else if running {
            // The head already says it's running; say for how long.
            step.started.map_or_else(String::new, |start| {
                took((jiff::Timestamp::now().as_second() - start).max(0) as u64)
            })
        } else if let Some((added, removed)) = step.changed {
            format!("+{added} −{removed}")
        } else {
            step.seconds().map_or_else(|| "Done".to_owned(), took)
        };
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon(step.verb.glyph(), ink, 15.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(ink))
                    .child(if running {
                        step.verb.doing()
                    } else {
                        step.verb.name()
                    }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .text_color(rgb(if failed { RED } else { SOFT }))
                    .child(status),
            );
        let subject_text = if step.verb == Verb::Run {
            rows::compact_command(&step.subject).to_owned()
        } else {
            step.subject.clone()
        };
        // A caption that only repeats the subject says nothing new.
        let heading = (!step
            .heading()
            .trim()
            .eq_ignore_ascii_case(subject_text.trim()))
        .then(|| {
            div()
                .mt(px(6.))
                .text_color(rgb(TEXT))
                .child(log::capitalized(step.heading()))
        });
        let subject = mono()
            .debug_selector(|| "work-step-subject".into())
            .mt(px(6.))
            .text_color(rgb(TEXT))
            .child(subject_text);
        let auto_badge = step.auto_approval.as_ref().map(|info| {
            let mut label = if info.reason.is_empty() {
                "Auto-approved".to_owned()
            } else {
                format!("Auto-approved · {}", info.reason)
            };
            if let Some(model) = info.model.as_deref().filter(|m| !m.is_empty()) {
                label.push_str(&format!(" · {model}"));
            }
            div()
                .debug_selector(|| "work-step-auto-approved".into())
                .mt(px(6.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .bg(rgb(POSITIVE))
                .text_size(px(12.))
                .text_color(rgb(GREEN))
                .child(label)
        });
        let scene = running
            .then(|| a.stage.view(i, &step.scene.kind, still))
            .flatten();
        let waiting = running && step.output.is_empty();
        let terminal = (step.verb == Verb::Run && valid(run)).then(|| {
            let filter = format!("run {run}");
            Button::new(("work-terminal", i))
                .small()
                .icon(Glyph::SquareTerminal)
                .label("Open in Terminal")
                .on_click(
                    cx.listener(move |ws, _, w, cx| ws.terminal_picker(filter.clone(), w, cx)),
                )
        });
        div()
            .debug_selector(move || format!("work-step-{ix}"))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .child(head)
                    .children(heading)
                    .child(subject)
                    .children(auto_badge),
            )
            .children(scene.map(|scene| div().flex().justify_center().child(scene)))
            .child(
                div()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(SUNKEN))
                    .overflow_hidden()
                    .child(sections(ix, step, OUTPUT_HEIGHT))
                    // A step's output only reaches Vesper with its result: say
                    // when it arrives rather than suggest it streams in.
                    .when(waiting, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "work-step-pending".into())
                                .px(px(12.))
                                .py(px(8.))
                                .text_color(rgb(SOFT))
                                .child("Output appears when this step finishes."),
                        )
                    }),
            )
            .children(terminal)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(SOFT))
                    .child(format!(
                        "Step {} of {count} · ↑ ↓ to walk · Esc for results",
                        ix + 1
                    )),
            )
    }
}
