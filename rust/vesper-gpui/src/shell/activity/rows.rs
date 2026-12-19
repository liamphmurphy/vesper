//! One line per step: what it did, what it touched and how long it took.
use super::steps::Verb;
use super::*;
use gpui_kit_assets::IconName as Glyph;
use std::ops::Range;
use style::{BLUE, CAUTION, HOVER, LINE, NEGATIVE, ORANGE, RED, SELECTED, SOFT, SUNKEN, icon};
use vesper_client_store::turn_activity::events;

/// Where expanded details indent under the step row above them.
const INDENT: f32 = 26.;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Step(usize),
    /// Back-to-back steps of one kind.
    Group(Range<usize>),
    /// Steps that started subagents, drawn as the list of them.
    Agents(Range<usize>),
}

/// Bookkeeping tools (such as `set_chat_title` or `set_plan`) fold into the
/// quiet footer unless they failed or spawned subagents.
pub(super) fn is_folded_bookkeeping(step: &Step) -> bool {
    events::is_bookkeeping(&step.tool) && step.done != Some(false) && !step.spawns()
}

pub(super) fn units(
    calls: &[Step],
    range: Range<usize>,
    lanes: &[lanes::Lane],
    include_bookkeeping: bool,
) -> Vec<Unit> {
    let mut units = Vec::new();
    let mut ix = range.start;
    while ix < range.end {
        let step = &calls[ix];
        if !include_bookkeeping && is_folded_bookkeeping(step) {
            ix += 1;
            continue;
        }
        let run = |same: &dyn Fn(usize) -> bool| {
            (ix..range.end)
                .find(|&next| !same(next))
                .unwrap_or(range.end)
        };
        if step.spawns() && lanes::started_by(lanes, ix) {
            let end = run(&|n| calls[n].spawns() && lanes::started_by(lanes, n));
            units.push(Unit::Agents(ix..end));
            ix = end;
            continue;
        }
        // A failure keeps its own row, so its message is never folded away.
        let end = run(&|n| {
            (include_bookkeeping || !is_folded_bookkeeping(&calls[n]))
                && calls[n].noun().is_some()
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
    div().font_family("Menlo").text_size(px(12.5))
}

pub(super) fn status_pill(text: impl Into<SharedString>, ink: u32, wash: u32) -> Div {
    div()
        .flex_none()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(rgb(wash))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(ink))
        .child(text.into())
}

pub(super) fn chevron(open: bool) -> Div {
    div().flex_none().child(icon(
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
        .size(px(14.))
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
        .items_center()
        .gap(px(6.))
        .text_size(px(12.))
        .text_color(rgb(SOFT));
    if steps.iter().any(|s| s.done.is_none()) {
        return end.when(live, |d| d.child(status_pill("● Running", BLUE, SELECTED)));
    }
    if steps.iter().any(|s| s.done == Some(false)) {
        return end
            .child(status_pill("✕ Failed", RED, NEGATIVE))
            .children(time.map(|t| div().font_family("Menlo").text_size(px(12.)).child(t)));
    }
    end.children(time.map(|t| div().font_family("Menlo").text_size(px(12.)).child(t)))
}

pub(super) fn pill_conflict(text: impl Into<SharedString>) -> Div {
    status_pill(text, ORANGE, CAUTION)
}

pub(super) struct Row<'a> {
    pub page: usize,
    pub key: &'a log::Key,
    pub live: bool,
    pub narrow: bool,
    pub toggles: &'a HashMap<(log::Key, usize), bool>,
}

impl Row<'_> {
    fn line(
        &self,
        ix: usize,
        steps: &[Step],
        what: String,
        is_group: bool,
        open: Option<bool>,
        cx: &Context<Workspace>,
    ) -> Stateful<Div> {
        let verb = steps[0].verb;
        let failed = steps.iter().any(|s| s.done == Some(false));
        let active = self.live && steps.iter().any(|s| s.done.is_none());
        let (glyph, color) = if failed {
            (Glyph::X, RED)
        } else if active {
            (verb.glyph(), BLUE)
        } else {
            (verb.glyph(), SOFT)
        };
        let label = format!(
            "{} {what}{}",
            verb.name(),
            if failed {
                ", failed"
            } else if active {
                ", running"
            } else {
                ""
            }
        );
        let verb_color = if failed {
            RED
        } else if active {
            BLUE
        } else {
            MUTED
        };
        let chevron_slot = match open {
            Some(is_open) => chevron(is_open),
            None => div().flex_none().size(px(12.)),
        };
        let base = div()
            .id(("step", ix))
            .debug_selector(move || format!("step-{ix}"))
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .when(active, |d| {
                d.bg(rgb(SELECTED).opacity(0.45))
                    .border_l_2()
                    .border_color(rgb(BLUE))
            })
            .hover(|v| v.bg(rgb(HOVER)));

        let line = if self.narrow {
            // Stack at narrow widths or high text scale so verbs never clip into targets.
            let target = if is_group {
                div().text_size(px(13.)).text_color(rgb(TEXT)).child(what)
            } else {
                mono().truncate().text_color(rgb(TEXT)).child(what)
            };
            base.flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(glyph, color, 14.))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.5))
                                .text_color(rgb(verb_color))
                                .child(verb.name()),
                        )
                        .child(div().flex_1())
                        .child(ending(steps, self.live))
                        .child(chevron_slot),
                )
                .child(div().pl(px(22.)).min_w_0().child(target))
        } else {
            let target = if is_group {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(rgb(TEXT))
                    .child(what)
            } else {
                mono()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(TEXT))
                    .child(what)
            };
            base.min_h(px(36.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(icon(glyph, color, 14.))
                .child(
                    div()
                        .flex_none()
                        .min_w(px(54.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.5))
                        .text_color(rgb(verb_color))
                        .child(verb.name()),
                )
                .child(target)
                .child(ending(steps, self.live))
                .child(chevron_slot)
        };

        let Some(open) = open else {
            return line;
        };
        let page = self.page;
        let toggle = (self.key.clone(), ix);
        line.role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .tab_index(0)
            .focus(|v| v.border_2().border_color(rgb(BLUE)))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                let d = &mut this.pages[page];
                d.activity.log.steps.insert(toggle.clone(), !open);
                d.scroll.invalidate();
                cx.notify();
            }))
    }

    fn open(&self, ix: usize, default: bool) -> bool {
        self.toggles
            .get(&(self.key.clone(), ix))
            .copied()
            .unwrap_or(default)
    }

    pub fn step(&self, ix: usize, step: &Step, divider: bool, cx: &Context<Workspace>) -> Div {
        let failed = step.done == Some(false);
        let subject = if step.verb == Verb::Run {
            compact_command(&step.subject).to_owned()
        } else {
            step.subject.clone()
        };
        let hidden = !step.request.is_empty()
            && (step.request != subject || self.narrow || step.verb == Verb::Run);
        let more = failed || hidden || !step.output.is_empty();
        let open = more.then(|| self.open(ix, failed));
        div()
            .when(divider, |d| d.border_t_1().border_color(rgb(LINE)))
            .child(self.line(ix, std::slice::from_ref(step), subject, false, open, cx))
            .when(open == Some(true), |d| d.child(detail(ix, step)))
    }

    pub fn group(
        &self,
        range: Range<usize>,
        calls: &[Step],
        divider: bool,
        cx: &Context<Workspace>,
    ) -> Div {
        let ix = range.start;
        let steps = &calls[range];
        let open = self.open(ix, false);
        let mut view = div()
            .when(divider, |d| d.border_t_1().border_color(rgb(LINE)))
            .child(self.line(ix, steps, group_text(steps), true, Some(open), cx));
        if open {
            view = view.child(
                div()
                    .ml(px(INDENT))
                    .mr(px(8.))
                    .mb(px(8.))
                    .pl(px(10.))
                    .border_l_2()
                    .border_color(rgb(BORDER))
                    .children(steps.iter().map(|step| {
                        let end = match step.changed {
                            Some((added, removed)) => format!("+{added} −{removed}"),
                            None => step.seconds().map(took).unwrap_or_default(),
                        };
                        div()
                            .min_h(px(28.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(6.))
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
                                    .font_family("Menlo")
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

fn compact_command(command: &str) -> &str {
    let mut words = command.splitn(3, ' ');
    let shell = words
        .next()
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let flags = words.next();
    if matches!(shell, "sh" | "bash" | "zsh" | "fish") && matches!(flags, Some("-lc" | "-c")) {
        let body = words.next().unwrap_or(command);
        for quote in ['\'', '"'] {
            if let Some(inner) = body.strip_prefix(quote).and_then(|s| s.strip_suffix(quote)) {
                return inner;
            }
        }
        return body.strip_prefix(['\'', '"']).unwrap_or(body);
    }
    command
}

#[derive(IntoElement)]
struct Highlighted {
    text: String,
    language: &'static str,
}

impl RenderOnce for Highlighted {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Self { text, language } = self;
        let mut hash = DefaultHasher::new();
        (language, &text).hash(&mut hash);
        let styled = window.use_keyed_state(("work-tokens", hash.finish() as usize), cx, |_, _| {
            vesper_client_markdown::highlight::hl_highlight_code(text.clone(), language.into())
        });
        let Some(lines) = styled.read(cx).as_ref() else {
            return div().child(text);
        };
        div().children(text.split('\n').enumerate().map(|(i, line)| {
            let spans = lines
                .get(i)
                .map(|tokens| rich::displays::code::token_styles(line, tokens))
                .unwrap_or_default();
            div().child(StyledText::new(line.to_owned()).with_highlights(spans))
        }))
    }
}

/// The whole command or path, then the whole answer — errors get the semantic negative wash.
fn detail(ix: usize, step: &Step) -> Div {
    let failed = step.done == Some(false);
    let output = if failed && step.output.is_empty() {
        "It failed without an error message.".to_owned()
    } else {
        step.output.clone()
    };
    let section = |name: &'static str, heading: &'static str, text: String, ink: u32, wash: u32| {
        div()
            .bg(rgb(wash))
            .px(px(12.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if failed && name == "output" {
                                RED
                            } else {
                                SOFT
                            }))
                            .child(heading),
                    )
                    .child(rich::copy(
                        SharedString::from(format!("copy-{name}-{ix}")),
                        "Copy",
                        text.clone(),
                    )),
            )
            .child(style::contain_scroll(
                SharedString::from(format!("scroll-{name}-{ix}")),
                mono()
                    .id((name, ix))
                    .w_full()
                    .min_w_0()
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .text_color(rgb(ink))
                    .child(if name == "request" && step.verb == Verb::Run {
                        div().child(Highlighted {
                            text: compact_command(&text).to_owned(),
                            language: "shellscript",
                        })
                    } else if text.trim_start().starts_with(['{', '['])
                        && serde_json::from_str::<Value>(&text).is_ok()
                    {
                        div().child(Highlighted {
                            text,
                            language: "json",
                        })
                    } else {
                        div().child(text)
                    }),
            ))
    };
    let request = Some(step.request.clone()).filter(|s| !s.is_empty());
    let divided = request.is_some();
    let body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .children(request.map(|text| section("request", "REQUEST", text, TEXT, SUNKEN)))
        .when(!output.is_empty(), |d| {
            let (heading, ink, wash) = if failed {
                ("ERROR", RED, NEGATIVE)
            } else {
                ("OUTPUT", MUTED, SUNKEN)
            };
            d.child(
                section("output", heading, output, ink, wash)
                    .when(divided, |d| d.border_t_1().border_color(rgb(LINE))),
            )
        });
    div()
        .ml(px(INDENT))
        .mr(px(8.))
        .mt(px(4.))
        .mb(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(SUNKEN))
        .overflow_hidden()
        .flex()
        .items_stretch()
        .child(
            div()
                .flex_none()
                .w(px(3.))
                .bg(rgb(if failed { RED } else { BORDER })),
        )
        .child(body)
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
    fn shell_summary_drops_only_a_known_launcher() {
        assert_eq!(
            compact_command("/bin/zsh -lc 'git status --short'"),
            "git status --short"
        );
        assert_eq!(
            compact_command("cargo test -p example"),
            "cargo test -p example"
        );
        assert_eq!(compact_command("bash script.sh"), "bash script.sh");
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
        let found = units(&calls, 0..calls.len(), &[], true);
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
        assert_eq!(units(&calls, 1..2, &[], true), [Unit::Step(1)]);
    }

    #[test]
    fn bookkeeping_steps_fold_unless_failed_or_explicitly_shown() {
        let calls = [
            step("set_chat_title", json!({"title":"Move turn details"}), true),
            step("Read", json!({"file_path":"src/row.rs"}), true),
            step("set_plan", json!({"steps":[]}), false),
        ];
        // Succeeded set_chat_title folds out, failed set_plan stays visible.
        assert_eq!(
            units(&calls, 0..calls.len(), &[], false),
            [Unit::Step(1), Unit::Step(2)]
        );
        // Showing housekeeping restores chronological order.
        assert_eq!(
            units(&calls, 0..calls.len(), &[], true),
            [Unit::Step(0), Unit::Step(1), Unit::Step(2)]
        );
    }

    #[test]
    fn repeated_work_on_one_file_is_not_counted_as_several_files() {
        let edit = || step("Edit", json!({"file_path":"src/log.rs"}), true);
        assert_eq!(group_text(&[edit(), edit()]), "log.rs · 2 edits");
    }
}
