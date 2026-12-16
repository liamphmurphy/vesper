//! Native card primitives. Only explicit controls change state. Text supplied by
//! a message never executes a command or starts a network request.
use super::*;
use crate::shell::style as hig;
use controls::{State, chip};
use engineering as eng;
pub(super) const GREEN: u32 = hig::GREEN;
pub(super) const RED: u32 = hig::RED;
pub(super) const GOLD: u32 = hig::ORANGE;
pub(super) const BLUE: u32 = hig::BLUE;
pub(super) const VIOLET: u32 = hig::VIOLET;
pub(super) fn row() -> Div {
    div().flex().items_center().min_w_0().gap_2().flex_wrap()
}
pub(super) fn stack() -> Div {
    div().flex().flex_col().min_w_0().gap_2()
}
pub(super) fn section() -> Div {
    stack()
        .rounded_lg()
        .bg(rgb(crate::shell::SURFACE))
        .border_1()
        .border_color(rgb(crate::shell::BORDER))
        .p_3()
}
pub(super) fn strong(t: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(t.into())
}
pub(super) fn mono(t: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .font_family("Menlo")
        .text_size(px(12.))
        .child(t.into())
}
pub(super) fn pill(t: impl Into<SharedString>, color: u32) -> Div {
    strong(t)
        .text_size(px(12.))
        .text_color(rgb(color))
        .rounded_full()
        .px_2()
        .py(px(2.))
        .bg(rgb(color).opacity(0.14))
}
pub(super) fn title(base: Div, t: &Option<String>) -> Div {
    base.children(t.clone().map(|v| strong(v).text_size(px(16.))))
}
pub(super) fn toggle(id: usize, label: String, state: &Entity<State>, s: &State) -> Button {
    let checked = s.toggled.contains(&id);
    chip(("toggle", id), label, checked, state, move |s| {
        if !s.toggled.remove(&id) {
            s.toggled.insert(id);
        }
    })
}
pub(super) fn meter(parts: &[(f64, u32)]) -> Div {
    let total = parts.iter().map(|(v, _)| v.max(0.)).sum::<f64>();
    div()
        .flex()
        .w_full()
        .h(px(6.))
        .rounded_full()
        .overflow_hidden()
        .bg(rgb(BORDER))
        .children(
            parts
                .iter()
                .filter(|(v, _)| *v > 0.)
                .map(|(v, c)| div().h_full().w(relative((v / total) as f32)).bg(rgb(*c))),
        )
}
pub(super) fn run(base: Div, v: &eng::RbRun, state: &Entity<State>, s: &State) -> Div {
    title(base, &v.title).children(v.runs.iter().enumerate().map(|(i, r)| {
        let color = match r.outcome() {
            Some(eng::RbRunOutcome::Passed) => GREEN,
            Some(_) => RED,
            None => BLUE,
        };
        let mut item = section()
            .child(
                row()
                    .child(
                        strong(r.label.clone().unwrap_or_else(|| format!("Run {}", i + 1)))
                            .flex_1(),
                    )
                    .children(r.outcome_label().map(|label| pill(label, color)))
                    .children(r.duration_text().map(muted)),
            )
            .child(shell_command(("run-command", i), &r.command));
        if let Some(c) = r.summary {
            let parts = [
                (c.passed, "passed", GREEN),
                (c.failed, "failed", RED),
                (c.skipped, "skipped", GOLD),
            ];
            item = item
                .child(row().children(parts.iter().filter(|(n, _, _)| *n > 0).map(
                    |(n, label, color)| {
                        strong(format!("{n} {label}"))
                            .text_color(rgb(*color))
                            .text_size(px(12.))
                    },
                )))
                .child(meter(&parts.map(|(n, _, c)| (n as f64, c))));
        }
        item = item.children(r.failures.iter().enumerate().map(|(j, f)| {
            stack()
                .pl_2()
                .border_l_2()
                .border_color(rgb(RED))
                .gap_1()
                .child(strong(f.name.clone()).text_color(rgb(RED)))
                .children(f.message.clone())
                .children(f.location.clone().map(|loc| {
                    row()
                        .child(mono(loc.clone()).text_color(rgb(MUTED)))
                        .child(copy(("location", i * 10000 + j), "Copy location", loc))
                }))
        }));
        if let Some(output) = r.output.as_ref().filter(|t| !t.is_empty()) {
            let open = s.toggled.contains(&i);
            item = item.child(
                row()
                    .child(
                        toggle(
                            i,
                            format!(
                                "{} Output · {} lines",
                                if open { "▾" } else { "▸" },
                                r.output_line_count()
                            ),
                            state,
                            s,
                        )
                        .ghost(),
                    )
                    .child(copy(("output", i), "Copy output", output.clone())),
            );
            if open {
                item = item.child(
                    div()
                        .id(("output-text", i))
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .child(mono(output.clone())),
                );
            }
        }
        item
    }))
}
pub(super) fn changeset(base: Div, v: &eng::RbChangeset) -> Div {
    let mut base = title(base, &v.title).child(strong(v.summary_text()));
    if v.has_line_counts() {
        base = base.child(meter(&[
            (v.total_additions() as f64, GREEN),
            (v.total_deletions() as f64, RED),
        ]))
    }
    base.children(v.files.iter().enumerate().map(|(i, f)| {
        let (plus, minus) = (f.additions.unwrap_or(0), f.deletions.unwrap_or(0));
        let status = f.status.letter();
        let color = match status.as_str() {
            "A" => GREEN,
            "D" => RED,
            "M" => GOLD,
            _ => BLUE,
        };
        stack()
            .border_t_1()
            .border_color(rgb(BORDER))
            .pt_2()
            .gap_1()
            .child(
                row()
                    .child(pill(status, color))
                    .child(mono(f.path.clone()).flex_1())
                    .when(f.binary, |v| v.child(muted("Binary".into())))
                    .when(plus > 0, |v| {
                        v.child(mono(format!("+{plus}")).text_color(rgb(GREEN)))
                    })
                    .when(minus > 0, |v| {
                        v.child(mono(format!("−{minus}")).text_color(rgb(RED)))
                    })
                    .child(copy(("path", i), "Copy path", f.path.clone())),
            )
            .children(f.from.as_ref().map(|t| muted(format!("From {t}"))))
            .children(f.note.clone().map(muted))
    }))
}
pub(super) fn stacktrace(
    base: Div,
    v: &eng::RbStacktrace,
    state: &Entity<State>,
    s: &State,
) -> Div {
    let show = s.expanded.unwrap_or_default();
    let active = v.highlighted_frame_index();
    let mut base =
        title(base, &v.title).children(v.error.clone().map(|e| mono(e).text_color(rgb(RED))));
    if v.frames.iter().any(|f| !f.in_app) {
        base = base.child(
            row()
                .child(chip(
                    "frames",
                    if show {
                        "Fold library frames"
                    } else {
                        "Show all frames"
                    },
                    false,
                    state,
                    move |s| s.expanded = Some(!show),
                ))
                .child(copy("trace", "Copy trace", v.plain_text())),
        );
    }
    base.children(
        v.rows(show, s.toggled.iter().map(|i| *i as i64).collect())
            .into_iter()
            .map(|r| match r {
                eng::RbStackRow::Folded { start, count } => row().child(
                    toggle(
                        start as usize,
                        format!("▸ {count} library frames"),
                        state,
                        s,
                    )
                    .ghost(),
                ),
                eng::RbStackRow::Frame { index } => {
                    let f = &v.frames[index as usize];
                    let mut cell = stack()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .when(active == Some(index), |v| {
                            v.bg(rgb(hig::SELECTED)).rounded_md()
                        })
                        .children(f.cause.clone().map(|t| strong(t).text_color(rgb(RED))))
                        .child(
                            row()
                                .child(muted(format!("#{index}")))
                                .child(
                                    mono(f.display_name())
                                        .text_color(rgb(if f.in_app { TEXT } else { MUTED }))
                                        .flex_1(),
                                )
                                .children(f.location().map(|loc| mono(loc).text_color(rgb(BLUE)))),
                        );
                    if let Some(code) = &f.code {
                        cell = cell.child(mono(code.clone()).pl_4())
                    }
                    cell
                }
            }),
    )
}
pub(super) fn logs(base: Div, v: &eng::RbLogs, state: &Entity<State>, s: &State) -> Div {
    let counts = v.level_counts();
    let filter = s.index.checked_sub(1).and_then(|i| counts.get(i));
    let indices = v
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| filter.is_none_or(|f| f.key == l.filter_key()))
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let tags = row()
        .child(chip(
            "all-logs",
            format!("All {}", v.lines.len()),
            filter.is_none(),
            state,
            |s| s.index = 0,
        ))
        .children(counts.iter().enumerate().map(|(i, c)| {
            chip(
                ("severity", i),
                format!("{} {}", c.label, c.count),
                s.index == i + 1,
                state,
                move |s| s.index = i + 1,
            )
        }))
        .child(copy(
            "copy-logs",
            "Copy visible lines",
            v.plain_text(indices.iter().map(|i| *i as i64).collect()),
        ));
    title(base, &v.title).child(tags).child(
        stack()
            .gap_1()
            .id(("log-lines", s.index))
            .max_h(px(275.))
            .overflow_y_scroll()
            .children(indices.into_iter().map(|i| {
                use eng::RbLogLevel::*;
                let l = &v.lines[i];
                let color = match l.level {
                    Some(Error | Fatal) => RED,
                    Some(Warn) => GOLD,
                    Some(Info) => BLUE,
                    _ => MUTED,
                };
                row()
                    .items_start()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .children(l.time.clone().map(mono))
                    .children(l.level.map(|t| pill(t.label(), color)))
                    .children(l.source.clone().map(muted))
                    .child(mono(l.message.clone()).flex_1())
            })),
    )
}
pub(super) fn tour(base: Div, v: &eng::RbCodeTour, state: &Entity<State>, s: &State) -> Div {
    let mut base = title(base, &v.title).child(
        row()
            .children(v.file.clone().map(mono))
            .children(v.language.clone().map(muted))
            .child(copy("tour-copy", "Copy code", v.code.clone())),
    );
    let Some(step) = v.steps.get(s.index) else {
        return base.child(mono(v.code.clone()));
    };
    base = controls::tabs(
        base,
        v.steps
            .iter()
            .enumerate()
            .map(|(i, _)| format!("Step {}", i + 1)),
        state,
        s,
    )
    .child(
        row()
            .child(pill(step.range_text(), BLUE))
            .child(div().flex_1().child(step.note.clone())),
    );
    let start = (step.first_line - 3).max(v.start_line);
    let end = (step.last_line + 3).min(v.end_line());
    base.child(
        stack()
            .gap_0()
            .bg(rgb(hig::SUNKEN))
            .rounded_md()
            .py_1()
            .id(("snippet", s.index))
            .max_h(px(284.))
            .overflow_y_scroll()
            .children(
                v.code_lines()
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, line)| {
                        let n = v.start_line + i as i64;
                        (start..=end).contains(&n).then(|| {
                            row()
                                .px_2()
                                .py(px(2.))
                                .when((step.first_line..=step.last_line).contains(&n), |v| {
                                    v.bg(rgb(hig::SELECTED))
                                })
                                .child(mono(n.to_string()).text_color(rgb(MUTED)).w(px(40.)))
                                .child(mono(line).flex_1())
                        })
                    }),
            ),
    )
}
pub(super) fn cron(base: Div, v: &eng::RbCron) -> Div {
    title(base, &v.title)
        .children(v.timezone.clone().map(|t| pill(t, BLUE)))
        .children(v.entries.iter().enumerate().map(|(i, e)| {
            section()
                .child(
                    row()
                        .child(strong(e.heading()).flex_1())
                        .child(mono(e.schedule.clone()).text_color(rgb(VIOLET)))
                        .child(copy(("schedule", i), "Copy schedule", e.schedule.clone())),
                )
                .children(e.description())
                .children(e.error.clone().map(|t| muted(t).text_color(rgb(RED))))
                .children(
                    e.command
                        .as_deref()
                        .map(|command| shell_command(("cron-command", i), command)),
                )
        }))
}
pub(super) fn flame(base: Div, v: &eng::RbFlame, state: &Entity<State>, s: &State) -> Div {
    let id = s.index as i64;
    let target = v.zoom_target(id);
    let parts = v.placements(id, 0.012);
    let depth = parts.iter().map(|p| p.depth).max().unwrap_or(0);
    let mut layers = div().relative().h(px((depth + 1) as f32 * 25.)).w_full();
    let colors = [RED, GOLD, hig::PINK, VIOLET, BLUE].map(|role| {
        let bg = palette::raw(role);
        (gpui::rgb(bg), gpui::rgb(palette::foreground(bg)))
    });
    for p in parts {
        let node = &v.nodes[p.id as usize];
        let (bg, ink) =
            colors[eng::rb_flame_color_index(node.name.clone(), colors.len() as i64) as usize];
        let index = p.id as usize;
        let state = state.clone();
        layers = layers.child(
            div()
                .id(("frame", index))
                .absolute()
                .left(relative(p.x as f32))
                .w(relative(p.width as f32))
                .top(px((depth - p.depth) as f32 * 25.))
                .h(px(24.))
                .bg(bg)
                .text_color(ink)
                .border_r_1()
                .border_color(rgb(BG))
                .text_xs()
                .px_1()
                .truncate()
                .cursor_pointer()
                .hover(move |v| v.bg(ink).text_color(bg))
                .child(format!("{}  {}", node.name, v.percent_text(node.value)))
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| {
                        s.index = index;
                        cx.notify()
                    })
                }),
        );
    }
    title(base, &v.title)
        .child(
            row()
                .child(chip("reset-zoom", "Reset zoom", false, state, |s| {
                    s.index = 0
                }))
                .child(strong(target.name))
                .child(pill(v.format_value(target.value), GOLD)),
        )
        .child(
            div()
                .id("flame-chart")
                .max_h(px(260.))
                .overflow_y_scroll()
                .child(layers),
        )
        .child(muted("Self time".into()))
        .children(v.top_self_time(5).into_iter().map(|n| {
            row()
                .child(mono(n.name).flex_1())
                .child(v.format_value(n.value))
                .child(pill(v.percent_text(n.value), GOLD))
        }))
}
