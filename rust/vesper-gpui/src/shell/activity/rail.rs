//! A reply's work rail: the persona's notes as prose, and its steps on a line
//! under the avatar between them. The same element while the turn runs and
//! after it settles, so nothing moves when the reply is saved.
use super::inspect::Selection;
use super::rows::{
    Unit, chevron, compact_command, detail, group_text, is_folded_bookkeeping, mono, took, units,
};
use super::steps::Verb;
use super::*;
use gpui_kit_assets::IconName as Glyph;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use style::{BLUE, HOVER, LINE, RED, SELECTED, SOFT, icon};

/// One rail row, and the dot it puts on the line.
const ROW: f32 = 24.;
const NODE: f32 = 8.;
/// A failure shows this much of its error under its row.
const ERROR_LINES: usize = 3;

/// Where the rail's line runs, measured from the left of the reply's text.
#[derive(Clone, Copy)]
pub(in crate::shell) struct Gutter {
    /// The line's centre: under the avatar, or just inside the text.
    pub center: f32,
    /// How far rows sit right of the text's left edge.
    pub inset: f32,
    /// Where the line starts, so it begins below the avatar.
    pub top: f32,
}

/// A note's text keeps its parsed state when the live note becomes the saved
/// one, so its body id depends only on the turn and the note's place in it.
pub(super) fn note_id(key: &log::Key, ordinal: usize) -> usize {
    let mut hash = DefaultHasher::new();
    (key, ordinal).hash(&mut hash);
    hash.finish() as usize | 1 << (usize::BITS - 1)
}

/// The persona's own words between steps, as prose like the answer.
pub(super) fn note(row: usize, ordinal: usize, id: usize, text: &str) -> Div {
    div()
        .debug_selector(move || format!("note-{row}-{ordinal}"))
        .mb(px(6.))
        .child(rich::body(id, text, false))
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Node {
    Done,
    Running,
    Failed,
    Folded,
}

/// "read log.rs, steps.rs · ran cargo test", for a folded burst of steps.
fn burst_text(calls: &[&Step]) -> String {
    let mut verbs = Vec::<(Verb, Vec<String>)>::new();
    for step in calls {
        let name = match step.verb {
            Verb::Run => compact_command(&step.subject)
                .split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" "),
            Verb::Search | Verb::Use | Verb::Ask => step.subject.clone(),
            _ => step
                .subject
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned(),
        };
        let names = match verbs.iter_mut().find(|(v, _)| *v == step.verb) {
            Some((_, names)) => names,
            None => {
                verbs.push((step.verb, Vec::new()));
                &mut verbs.last_mut().expect("just pushed").1
            }
        };
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    verbs
        .into_iter()
        .map(|(verb, names)| match &names[..] {
            [] => verb.past().to_owned(),
            [a] => format!("{} {a}", verb.past()),
            [a, b] => format!("{} {a}, {b}", verb.past()),
            [a, b, rest @ ..] => format!("{} {a}, {b} +{}", verb.past(), rest.len()),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn end_text(steps: &[Step]) -> Option<String> {
    if steps.iter().any(|s| s.done.is_none()) {
        return None;
    }
    if let [step] = steps
        && let Some((added, removed)) = step.changed
    {
        return Some(format!("+{added} −{removed}"));
    }
    let start = steps.first()?.started?;
    let end = steps.iter().filter_map(|s| s.ended).max()?;
    Some(took((end - start).max(0) as u64))
}

pub(super) struct Rail<'a> {
    pub page: usize,
    /// The reply's row, for its selectors.
    pub row: usize,
    pub key: &'a log::Key,
    pub calls: &'a [Step],
    pub lanes: &'a [lanes::Lane],
    pub live: bool,
    pub still: bool,
    /// Finished steps stay off the rail; only what needs the person shows.
    pub quiet: bool,
    pub gutter: Gutter,
    /// What the Work pane shows, so the line marks it.
    pub selected: Option<&'a Selection>,
    pub state: &'a log::State,
}

impl Rail<'_> {
    /// The line itself, behind the rows it joins.
    pub fn line(&self, top: f32, bottom: f32) -> Div {
        div()
            .absolute()
            .top(px(top))
            .bottom(px(bottom))
            .left(px(self.gutter.center - 1.))
            .w(px(2.))
            .rounded_full()
            .bg(rgb(LINE))
            .opacity(if self.live { 1. } else { 0.7 })
    }

    /// A row's dot on the line. `indent` is how far right of the rail's
    /// other rows this one sits.
    pub fn dot(&self, kind: Node, indent: f32, id: impl Into<ElementId>) -> AnyElement {
        let (size, fill, ring) = match kind {
            Node::Done => (NODE, MUTED, BG),
            Node::Running => (NODE, BLUE, BG),
            Node::Failed => (NODE, RED, BG),
            Node::Folded => (NODE - 2., BG, SOFT),
        };
        // Rows start 6px left of the text so their hover wash has room.
        let left = self.gutter.center - self.gutter.inset - indent - size / 2. - 2. + 6.;
        let dot = div()
            .absolute()
            .left(px(left))
            .top(px((ROW - size) / 2. - 2.))
            .size(px(size + 4.))
            .rounded_full()
            .border_2()
            .border_color(rgb(if kind == Node::Folded { ring } else { BG }))
            .bg(rgb(if kind == Node::Folded { BG } else { fill }));
        if kind != Node::Running || self.still {
            return dot.into_any_element();
        }
        dot.with_animation(
            id,
            Animation::new(Duration::from_millis(1500)).repeat(),
            |d, t| d.opacity(0.6 + 0.4 * (t * std::f32::consts::TAU).cos().abs()),
        )
        .into_any_element()
    }

    pub fn row(&self, id: ElementId, selected: bool) -> Stateful<Div> {
        div()
            .id(id)
            .relative()
            .min_h(px(ROW))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .ml(px(-6.))
            .rounded(px(6.))
            .text_size(px(12.5))
            .text_color(rgb(MUTED))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(SELECTED)).text_color(rgb(TEXT)))
            .hover(|d| d.bg(rgb(HOVER)))
            .role(Role::Button)
            .tab_index(0)
            .focus(|v| v.border_1().border_color(rgb(BLUE)))
    }

    fn is_selected(&self, ix: usize) -> bool {
        matches!(self.selected, Some(Selection::Step(key, at)) if key == self.key && *at == ix)
    }

    pub fn select(
        &self,
        selection: Selection,
        cx: &Context<Workspace>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let page = self.page;
        cx.listener(move |ws, _, w, cx| ws.rail_click(page, selection.clone(), w, cx))
    }

    /// One step: what it did and to what, how it ended. A failure keeps its
    /// error under it, and where no pane exists the row opens in place.
    pub fn step(&self, ix: usize, indent: f32, cx: &Context<Workspace>) -> Div {
        let step = &self.calls[ix];
        let failed = step.done == Some(false);
        let running = self.live && step.done.is_none();
        let kind = if failed {
            Node::Failed
        } else if running {
            Node::Running
        } else {
            Node::Done
        };
        let subject = if step.verb == Verb::Run {
            compact_command(&step.subject).to_owned()
        } else {
            step.subject.clone()
        };
        let ink = if failed {
            RED
        } else if running {
            BLUE
        } else {
            MUTED
        };
        let label = format!(
            "{} {subject}{}",
            step.verb.name(),
            if failed {
                ", failed"
            } else if running {
                ", running"
            } else {
                ""
            }
        );
        let selected = self.is_selected(ix);
        let line = self
            .row(("rail-step", ix).into(), selected)
            .debug_selector(move || format!("step-{ix}"))
            .aria_label(label)
            .child(self.dot(kind, indent, SharedString::from(format!("rail-pulse-{ix}"))))
            .child(icon(step.verb.glyph(), ink, 12.))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(ink))
                    .child(if running {
                        step.verb.doing()
                    } else {
                        step.verb.name()
                    }),
            )
            .child(
                mono()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(if selected { TEXT } else { SOFT }))
                    .child(subject),
            )
            .children(end_text(std::slice::from_ref(step)).map(|end| {
                div()
                    .flex_none()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .text_color(rgb(SOFT))
                    .child(end)
            }))
            .on_click(self.select(Selection::Step(self.key.clone(), ix), cx));
        let open = self
            .state
            .steps
            .get(&(self.key.clone(), ix))
            .copied()
            .unwrap_or(false);
        div()
            .child(line)
            .when(failed && !open, |d| {
                let error = if step.output.trim().is_empty() {
                    "It failed without an error message.".to_owned()
                } else {
                    step.output
                        .lines()
                        .take(ERROR_LINES)
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                d.child(
                    mono()
                        .debug_selector(move || format!("step-error-{ix}"))
                        .pl(px(20.))
                        .pb(px(4.))
                        .text_size(px(12.))
                        .text_color(rgb(RED))
                        .child(error),
                )
            })
            .when(open, |d| d.child(detail(ix, step)))
    }

    /// Back-to-back steps of one kind: one row that opens to its steps.
    pub fn group(&self, range: Range<usize>, cx: &Context<Workspace>) -> Div {
        let ix = range.start;
        let steps = &self.calls[range.clone()];
        let open = self
            .state
            .steps
            .get(&(self.key.clone(), ix))
            .copied()
            .unwrap_or_else(|| range.clone().any(|n| self.is_selected(n)));
        let running = self.live && steps.iter().any(|s| s.done.is_none());
        let verb = steps[0].verb;
        let page = self.page;
        let toggle = (self.key.clone(), ix);
        let head = self
            .row(("rail-group", ix).into(), false)
            .debug_selector(move || format!("group-{ix}"))
            .aria_label(format!("{} {}", verb.name(), group_text(steps)))
            .aria_expanded(open)
            .child(self.dot(
                if running { Node::Running } else { Node::Done },
                0.,
                SharedString::from(format!("rail-pulse-group-{ix}")),
            ))
            .child(icon(verb.glyph(), if running { BLUE } else { MUTED }, 12.))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if running { BLUE } else { MUTED }))
                    .child(verb.name()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(SOFT))
                    .child(group_text(steps)),
            )
            .children(end_text(steps).map(|end| {
                div()
                    .flex_none()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .text_color(rgb(SOFT))
                    .child(end)
            }))
            .child(chevron(open))
            .on_click(cx.listener(move |ws, _, _, cx| {
                let d = &mut ws.pages[page];
                d.activity.log.steps.insert(toggle.clone(), !open);
                d.scroll.invalidate();
                cx.notify();
            }));
        div().child(head).when(open, |d| {
            d.child(
                div()
                    .pl(px(18.))
                    .children(range.map(|n| self.step(n, 18., cx))),
            )
        })
    }

    /// A chapter's steps: one folded line, or a row each. Failures, running
    /// steps and subagents keep their own rows either way, so none of them hides.
    /// `strays` adds the subagents whose starting step never arrived.
    pub fn burst(
        &self,
        chapter: usize,
        range: Range<usize>,
        open: bool,
        strays: bool,
        cx: &Context<Workspace>,
    ) -> Option<Div> {
        let row = self.row;
        let open = open && !self.quiet;
        let stays = |ix: usize| {
            let step = &self.calls[ix];
            step.done == Some(false) || (self.live && step.done.is_none())
        };
        let mut rows = Vec::<AnyElement>::new();
        let folded = range
            .clone()
            .map(|ix| &self.calls[ix])
            .filter(|s| !is_folded_bookkeeping(s) && !s.spawns())
            .collect::<Vec<_>>();
        if !open && !self.quiet && !folded.is_empty() {
            let count = log::quantity(folded.len(), "step");
            let page = self.page;
            let toggle = (self.key.clone(), chapter);
            rows.push(
                self.row(("rail-burst", chapter).into(), false)
                    .debug_selector(move || format!("burst-{row}-{chapter}"))
                    .aria_label(format!("{count}, folded: {}", burst_text(&folded)))
                    .aria_expanded(false)
                    .child(self.dot(Node::Folded, 0., ("rail-folded", chapter)))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(count),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(SOFT))
                            .child(burst_text(&folded)),
                    )
                    .child(chevron(false))
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let d = &mut ws.pages[page];
                        d.activity.log.chapters.insert(toggle.clone(), true);
                        d.scroll.invalidate();
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        for unit in units(self.calls, range.clone(), self.lanes, false) {
            match unit {
                Unit::Agents(range) => {
                    rows.extend(
                        lanes::rail_block(self, Some(range.clone()), cx)
                            .map(IntoElement::into_any_element),
                    );
                    // The call itself can fail too, with its own reason.
                    rows.extend(
                        range
                            .filter(|&ix| self.calls[ix].done == Some(false))
                            .map(|ix| self.step(ix, 0., cx).into_any_element()),
                    );
                }
                Unit::Step(ix) if open || stays(ix) => {
                    rows.push(self.step(ix, 0., cx).into_any_element())
                }
                Unit::Group(range) if open => rows.push(self.group(range, cx).into_any_element()),
                Unit::Group(range) => rows.extend(
                    range
                        .filter(|&ix| stays(ix))
                        .map(|ix| self.step(ix, 0., cx).into_any_element()),
                ),
                Unit::Step(_) => {}
            }
        }
        if strays {
            rows.extend(lanes::rail_block(self, None, cx).map(IntoElement::into_any_element));
        }
        let toggle = (self.key.clone(), chapter);
        if open && !folded.is_empty() && self.state.chapters.get(&toggle) == Some(&true) {
            let page = self.page;
            rows.push(
                div()
                    .id(("rail-fold", chapter))
                    .debug_selector(move || format!("fold-{row}-{chapter}"))
                    .role(Role::Button)
                    .tab_index(0)
                    .cursor_pointer()
                    .pl(px(14.))
                    .text_size(px(12.))
                    .text_color(rgb(SOFT))
                    .hover(|d| d.text_color(rgb(TEXT)))
                    .child("Fold steps")
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let d = &mut ws.pages[page];
                        d.activity.log.chapters.insert(toggle.clone(), false);
                        d.scroll.invalidate();
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            return None;
        }
        // Without an avatar column the line joins only a burst's own rows, so
        // it never runs through the persona's notes.
        let segment = self.gutter.center >= 0. && rows.len() > 1;
        Some(
            div()
                .relative()
                .flex()
                .flex_col()
                .pl(px(self.gutter.inset))
                .mb(px(6.))
                .when(segment, |d| d.child(self.line(ROW / 2., ROW / 2.)))
                .children(rows),
        )
    }
}

/// A turn whose steps haven't been read yet offers to read them.
pub(super) fn loader(
    page: usize,
    row: usize,
    key: log::Key,
    state: Option<&Run>,
    cx: &Context<Workspace>,
) -> Div {
    let loading = state.is_some_and(|r| r.loading);
    let label = if loading {
        "Loading steps…"
    } else if state.is_some() {
        "Retry loading steps"
    } else {
        "Show steps"
    };
    div().child(
        Button::new(("load-steps", row))
            .debug_selector(move || format!("load-steps-{row}"))
            .small()
            .ghost()
            .text_color(rgb(SOFT))
            .icon(icon(Glyph::ListTree, SOFT, 12.))
            .label(label)
            .disabled(loading)
            .on_click(cx.listener(move |ws, _, w, cx| {
                ws.read_activity(page, key.0.clone(), w, cx);
                cx.notify();
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(tool: &str, input: Value) -> Step {
        let mut step = Step::new(&json!({"tool":tool,"input":input}));
        step.done = Some(true);
        step
    }

    #[test]
    fn a_folded_burst_names_what_it_touched_by_verb() {
        let calls = [
            step("Read", json!({"file_path":"src/activity/log.rs"})),
            step("Read", json!({"file_path":"src/activity/steps.rs"})),
            step("Read", json!({"file_path":"src/activity/rows.rs"})),
            step(
                "bash",
                json!({"command":"cargo test -p vesper-gpui streaming"}),
            ),
            step("Read", json!({"file_path":"src/activity/log.rs"})),
        ];
        let refs = calls.iter().collect::<Vec<_>>();
        assert_eq!(
            burst_text(&refs),
            "read log.rs, steps.rs +1 · ran cargo test -p"
        );
    }

    #[test]
    fn note_ids_survive_the_turn_settling_and_never_meet_message_rows() {
        let key = ("run".to_owned(), 3);
        assert_eq!(note_id(&key, 1), note_id(&key, 1));
        assert_ne!(note_id(&key, 0), note_id(&key, 1));
        assert!(note_id(&key, 0) > usize::MAX / 2);
    }
}
