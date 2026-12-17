//! One line per step: what it did, what it touched and how long it took.
use super::steps::Verb;
use super::*;
use gpui_kit_assets::IconName as Glyph;
use std::ops::Range;
use style::{BLUE, LINE, RED, SOFT, SUNKEN, icon};

/// Where a step's text starts, under the words of the note above it.
const INDENT: f32 = 39.;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Step(usize),
    /// Back-to-back steps of one kind.
    Group(Range<usize>),
    /// Steps that started subagents, drawn as the list of them.
    Agents(Range<usize>),
}

pub(super) fn units(calls: &[Step], range: Range<usize>, lanes: &[lanes::Lane]) -> Vec<Unit> {
    let mut units = Vec::new();
    let mut ix = range.start;
    while ix < range.end {
        let run = |same: &dyn Fn(usize) -> bool| {
            (ix..range.end)
                .find(|&next| !same(next))
                .unwrap_or(range.end)
        };
        let step = &calls[ix];
        if step.spawns() && lanes::started_by(lanes, ix) {
            let end = run(&|n| calls[n].spawns() && lanes::started_by(lanes, n));
            units.push(Unit::Agents(ix..end));
            ix = end;
            continue;
        }
        // A failure keeps its own row, so its message is never folded away.
        let end = run(&|n| {
            calls[n].noun().is_some()
                && calls[n].noun() == step.noun()
                && calls[n].verb == step.verb
                && calls[n].done != Some(false)
        });
        if end > ix + 1 {
            units.push(Unit::Group(ix..end));
            ix = end;
        } else {
            units.push(Unit::Step(ix));
            ix += 1;
        }
    }
    units
}

/// "3 files · log.rs, steps.rs, rows.rs", or "log.rs · 3 edits" for one file.
fn group_text(steps: &[Step]) -> String {
    let Some(first) = steps.first() else {
        return String::new();
    };
    let mut names = Vec::<&str>::new();
    for step in steps {
        let name = if first.verb == Verb::Search {
            step.subject.as_str()
        } else {
            step.subject.rsplit('/').next().unwrap_or_default()
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if let [name] = names[..] {
        let times = match first.verb {
            Verb::Edit => "edits",
            Verb::Search => "searches",
            Verb::View => "views",
            _ => "reads",
        };
        return format!("{name} · {} {times}", steps.len());
    }
    let noun = first.noun().unwrap_or("steps");
    let shown = names.iter().take(8).copied().collect::<Vec<_>>();
    format!("{} {noun} · {}", names.len(), shown.join(", "))
}

pub(super) fn mono() -> Div {
    div().font_family("Menlo").text_size(px(12.))
}

pub(super) fn chevron(open: bool) -> Div {
    div().flex_none().mt(px(3.)).child(icon(
        if open {
            Glyph::ChevronDown
        } else {
            Glyph::ChevronRight
        },
        SOFT,
        12.,
    ))
}

pub(super) fn live_dot(id: impl Into<ElementId>, still: bool) -> AnyElement {
    let dot = div()
        .flex_none()
        .size(px(15.))
        .rounded_full()
        .flex()
        .justify_center()
        .items_center()
        .bg(rgb(BLUE).opacity(0.21))
        .child(div().size(px(7.)).rounded_full().bg(rgb(BLUE)));
    if still {
        return dot.into_any_element();
    }
    dot.with_animation(
        id,
        Animation::new(Duration::from_millis(1500)).repeat(),
        |d, t| d.opacity(0.72 + 0.28 * (t * std::f32::consts::TAU).cos()),
    )
    .into_any_element()
}

fn took(seconds: u64) -> String {
    if seconds == 0 {
        "<1s".into()
    } else {
        log::duration(seconds)
    }
}

/// How a step or a group of them ended, for the right-hand column.
fn ending(steps: &[Step], live: bool) -> Div {
    let time = match (
        steps.first().and_then(|s| s.started),
        steps.iter().filter_map(|s| s.ended).max(),
    ) {
        (Some(start), Some(end)) => Some(took((end - start).max(0) as u64)),
        _ => None,
    };
    let end = div()
        .flex_none()
        .flex()
        .gap(px(4.))
        .text_size(px(12.))
        .text_color(rgb(SOFT));
    if steps.iter().any(|s| s.done.is_none()) {
        return end.when(live, |d| {
            d.child(div().text_color(rgb(BLUE)).child("Running"))
        });
    }
    if steps.iter().any(|s| s.done == Some(false)) {
        return end
            .child(div().text_color(rgb(RED)).child("Failed"))
            .children(time.map(|t| format!("· {t}")));
    }
    end.children(time)
}

pub(super) struct Row<'a> {
    pub page: usize,
    pub key: &'a log::Key,
    pub live: bool,
    pub toggles: &'a HashMap<(log::Key, usize), bool>,
}

impl Row<'_> {
    fn line(
        &self,
        ix: usize,
        steps: &[Step],
        what: String,
        open: Option<bool>,
        cx: &Context<Workspace>,
    ) -> Stateful<Div> {
        let verb = steps[0].verb;
        let failed = steps.iter().any(|s| s.done == Some(false));
        let (glyph, color) = if failed {
            (Glyph::X, RED)
        } else {
            (verb.glyph(), SOFT)
        };
        let label = format!(
            "{} {what}{}",
            verb.name(),
            if failed { ", failed" } else { "" }
        );
        let line = div()
            .id(("step", ix))
            .debug_selector(move || format!("step-{ix}"))
            .w_full()
            .min_h(px(30.))
            .flex()
            .items_center()
            .gap(px(12.))
            .pl(px(12.))
            .pr(px(8.))
            .py(px(3.))
            .rounded(px(8.))
            .hover(|v| v.bg(rgb(TEXT).opacity(0.05)))
            .child(icon(glyph, color, 15.))
            .child(
                div()
                    .flex_none()
                    .w(px(50.))
                    .text_color(rgb(if failed { RED } else { MUTED }))
                    .child(verb.name()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(TEXT))
                    .child(what),
            )
            .child(ending(steps, self.live));
        let Some(open) = open else {
            // Keeps the times in one column.
            return line.child(div().flex_none().size(px(12.)));
        };
        let page = self.page;
        let toggle = (self.key.clone(), ix);
        line.role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .tab_index(0)
            .focus(|v| v.bg(rgb(style::SELECTED)))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                let d = &mut this.pages[page];
                d.activity.log.steps.insert(toggle.clone(), !open);
                d.scroll.invalidate();
                cx.notify();
            }))
            .child(chevron(open).mt(px(0.)))
    }

    fn open(&self, ix: usize, default: bool) -> bool {
        self.toggles
            .get(&(self.key.clone(), ix))
            .copied()
            .unwrap_or(default)
    }

    pub fn step(&self, ix: usize, step: &Step, cx: &Context<Workspace>) -> Div {
        let failed = step.done == Some(false);
        let hidden = !step.request.is_empty() && step.request != step.subject;
        let more = failed || hidden || !step.output.is_empty();
        let open = more.then(|| self.open(ix, failed));
        div()
            .child(self.line(
                ix,
                std::slice::from_ref(step),
                step.subject.clone(),
                open,
                cx,
            ))
            .when(open == Some(true), |d| d.child(detail(ix, step)))
    }

    pub fn group(&self, range: Range<usize>, calls: &[Step], cx: &Context<Workspace>) -> Div {
        let ix = range.start;
        let steps = &calls[range];
        let open = self.open(ix, false);
        let mut view = div().child(self.line(ix, steps, group_text(steps), Some(open), cx));
        if open {
            view = view.child(
                div()
                    .ml(px(INDENT))
                    .mr(px(8.))
                    .mb(px(6.))
                    .pl(px(8.))
                    .border_l_1()
                    .border_color(rgb(BORDER))
                    .children(steps.iter().map(|step| {
                        let end = match step.changed {
                            Some((added, removed)) => format!("+{added} −{removed}"),
                            None => step.seconds().map(took).unwrap_or_default(),
                        };
                        div()
                            .min_h(px(26.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(8.))
                            .child(
                                mono()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(TEXT))
                                    .child(step.subject.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.))
                                    .text_color(rgb(SOFT))
                                    .child(end),
                            )
                    })),
            );
        }
        view
    }
}

/// The whole command or path, then the whole answer.
fn detail(ix: usize, step: &Step) -> Div {
    let failed = step.done == Some(false);
    let output = if failed && step.output.is_empty() {
        "It failed without an error message.".to_owned()
    } else {
        step.output.clone()
    };
    let part = |name: &'static str, text: String, color: u32| {
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(6.))
            .py(px(6.))
            .child(
                mono()
                    .id((name, ix))
                    .flex_1()
                    .min_w_0()
                    .py(px(3.))
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .text_color(rgb(color))
                    .child(text.clone()),
            )
            .child(rich::copy(
                SharedString::from(format!("copy-{name}-{ix}")),
                "Copy",
                text,
            ))
    };
    let request = Some(step.request.clone()).filter(|s| !s.is_empty());
    let divided = request.is_some();
    div()
        .ml(px(INDENT))
        .mr(px(8.))
        .mt(px(2.))
        .mb(px(8.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(SUNKEN))
        .overflow_hidden()
        .children(request.map(|text| part("request", text, TEXT)))
        .when(!output.is_empty(), |d| {
            d.child(
                part("output", output, if failed { RED } else { MUTED })
                    .when(divided, |d| d.border_t_1().border_color(rgb(LINE))),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(tool: &str, input: Value, ok: bool) -> Step {
        let mut step = Step::new(&json!({"tool":tool,"input":input}));
        step.done = Some(ok);
        step
    }

    #[test]
    fn steps_of_one_kind_fold_and_failures_and_commands_stay_apart() {
        let read = |path: &str, ok| step("Read", json!({"file_path":path}), ok);
        let calls = [
            read("app/AGENTS.md", true),
            read("macos/Makefile", true),
            read("gone.rs", false),
            read("src/log.rs", true),
            step("Bash", json!({"command":"ls"}), true),
            step("Bash", json!({"command":"pwd"}), true),
            step("run_subagents", json!({}), true),
        ];
        let found = units(&calls, 0..calls.len(), &[]);
        assert_eq!(
            found,
            [
                Unit::Group(0..2),
                Unit::Step(2),
                Unit::Step(3),
                Unit::Step(4),
                Unit::Step(5),
                Unit::Step(6),
            ]
        );
        assert_eq!(group_text(&calls[..2]), "2 files · AGENTS.md, Makefile");
        // A chapter boundary ends a group.
        assert_eq!(units(&calls, 1..2, &[]), [Unit::Step(1)]);
    }

    #[test]
    fn repeated_work_on_one_file_is_not_counted_as_several_files() {
        let edit = || step("Edit", json!({"file_path":"src/log.rs"}), true);
        assert_eq!(group_text(&[edit(), edit()]), "log.rs · 2 edits");
    }
}
