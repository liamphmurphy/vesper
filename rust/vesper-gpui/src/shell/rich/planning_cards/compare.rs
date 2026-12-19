use super::*;
use comparisons::{RbCompareCriterion, RbCompareMatrixOption, RbCompareSpec};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use std::collections::HashMap;

fn ranked(
    v: &RbCompareSpec,
    weights: HashMap<u32, f64>,
) -> Vec<(usize, &RbCompareMatrixOption, f64)> {
    let totals = v.weighted_totals(weights);
    let mut results: Vec<_> = v
        .options
        .iter()
        .enumerate()
        .filter(|(_, o)| v.criteria.iter().any(|c| c.scores.contains_key(&o.id)))
        .filter_map(|(i, o)| {
            let score = totals[&o.id];
            score.is_finite().then_some((i, o, score))
        })
        .collect();
    results.sort_by(|a, b| b.2.total_cmp(&a.2));
    results
}

fn winner(c: &RbCompareCriterion, id: &str, best: Option<f64>) -> bool {
    c.winner.as_deref().map_or_else(
        || best.is_some() && c.scores.get(id).copied() == best,
        |winner| winner == id,
    )
}

fn default_weight(c: &RbCompareCriterion) -> f64 {
    c.weight.unwrap_or(1.).max(0.)
}

pub(in crate::shell::rich) fn compare(
    base: Div,
    v: &RbCompareSpec,
    state: &Entity<controls::State>,
    s: &controls::State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let weighted = v.has_weights_and_scores();
    let weights =
        window.use_keyed_state("comparison-weights", cx, |_, _| HashMap::<u32, f64>::new());
    let current = weights.read(cx).clone();
    let subtitle = v
        .subtitle
        .clone()
        .or_else(|| weighted.then_some("Weighted scores".into()));
    let mut heading = header(
        v.title.clone().unwrap_or_else(|| "Compare".into()),
        subtitle,
    );
    if weighted {
        let state = state.clone();
        let weights = weights.clone();
        heading = heading.child(control("reset-weights", "Reset").on_click(move |_, w, cx| {
            cx.stop_propagation();
            weights.update(cx, |values, cx| {
                values.clear();
                cx.notify();
            });
            state.update(cx, |s, cx| {
                s.index = s.index.wrapping_add(1);
                cx.notify();
            });
            w.refresh();
        }));
    }
    let mut base = base.child(heading);
    if weighted {
        let ranking = ranked(v, current.clone());
        let scale = ranking.iter().map(|r| r.2).fold(10., f64::max);
        base = base.child(
            well().children(ranking.into_iter().map(|(i, option, score)| {
                row()
                    .child(strong(option.name.clone()).w(px(78.)).flex_none())
                    .child(div().flex_1().child(hig::meter(
                        (score / scale) as f32,
                        [hig::ORANGE, hig::BLUE, hig::GREEN][i % 3],
                    )))
                    .child(strong(format!("{score:.1}")).min_w(px(36.)).text_right())
            })),
        );
    }

    let mut options: Vec<_> = v.options.iter().enumerate().collect();
    options.sort_by_key(|(_, o)| !o.recommended);
    let min_width = 62. * options.len() as f32 / 0.57;
    let cell = |priority: bool| {
        div()
            .w(relative(if priority {
                0.43
            } else {
                0.57 / options.len() as f32
            }))
            .min_w_0()
            .px(px(if priority { 7. } else { 2. }))
            .py(px(10.))
            .when(!priority, |d| d.text_center())
    };
    let heading_cell = |index: usize, label: String| {
        let state = state.clone();
        let sort = s.sort.filter(|(c, _)| *c == index).map(|(_, d)| d);
        let indicator = sort.map_or("", |d| if d { " ↓" } else { " ↑" });
        control(("comparison-sort", index), format!("{label}{indicator}"))
            .ghost()
            .accessibility_label(format!("Sort criteria by {label}"))
            .h_auto()
            .px_0()
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                state.update(cx, |s, cx| {
                    s.sort = Some((index, sort == Some(false)));
                    cx.notify();
                });
                w.refresh();
            })
    };
    let table_row = || div().flex().items_center().w_full().text_size(px(13.));
    let mut table = stack().gap_0().w_full().min_w(px(min_width)).child(
        table_row()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(cell(true).child(heading_cell(0, "Priority".into())))
            .children(options.iter().map(|(i, o)| {
                let name = if o.recommended {
                    format!("★ {}", o.name)
                } else {
                    o.name.clone()
                };
                cell(false)
                    .child(heading_cell(i + 1, name))
                    .children(o.subtitle.clone().map(muted))
            })),
    );
    let mut criteria: Vec<_> = v.criteria.iter().collect();
    if let Some((column, desc)) = s.sort {
        criteria.sort_by(|a, b| {
            let order = if let Some(option) = column.checked_sub(1).and_then(|i| v.options.get(i)) {
                let value =
                    |c: &RbCompareCriterion| c.values.get(&option.id).cloned().unwrap_or_default();
                match (a.scores.get(&option.id), b.scores.get(&option.id)) {
                    (Some(a), Some(b)) => a.total_cmp(b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    _ => value(a).cmp(&value(b)),
                }
            } else {
                a.name.cmp(&b.name)
            };
            if desc { order.reverse() } else { order }
        });
    }
    for (i, c) in criteria.into_iter().enumerate() {
        let mut priority = row()
            .flex_wrap()
            .child(c.name.clone())
            .when(c.dealbreaker, |d| d.child(pill("Dealbreaker", hig::ORANGE)));
        let label = if c.scores.is_empty() {
            stack().gap(px(4.)).child(priority)
        } else {
            let default = default_weight(c);
            let shown = current.get(&c.id).copied().unwrap_or(default);
            let criterion_id = c.id;
            let slider = window.use_keyed_state(
                format!("comparison-weight-{}-{criterion_id}", s.index),
                cx,
                |_, cx| {
                    let slider = cx.entity();
                    weights.update(cx, |_, cx| {
                        cx.subscribe(&slider, move |weights, _, e: &SliderEvent, cx| {
                            if let SliderEvent::Change(value) = e {
                                weights.insert(criterion_id, f64::from(value.start()));
                                cx.notify();
                            }
                        })
                        .detach();
                    });
                    SliderState::new()
                        .min(default.min(1.) as f32)
                        .max(default.max(10.).min(f64::from(f32::MAX)) as f32)
                        .step(1.)
                        .default_value(shown.min(f64::from(f32::MAX)) as f32)
                },
            );
            priority = priority.child(
                strong(format!("{}×", charts::rb_compact_number(shown))).text_color(rgb(hig::BLUE)),
            );
            stack().gap(px(4.)).child(priority).child(
                Slider::new(&slider)
                    .bg(rgb(hig::BLUE))
                    .accessibility_label(c.name.clone()),
            )
        };
        let best = options
            .iter()
            .filter_map(|(_, o)| c.scores.get(&o.id).copied())
            .max_by(f64::total_cmp);
        table = table.child(
            table_row()
                .when(i + 1 < v.criteria.len(), |d| {
                    d.border_b_1().border_color(rgb(BORDER))
                })
                .child(cell(true).child(label))
                .children(options.iter().map(|(_, o)| {
                    let score = c.scores.get(&o.id).copied().map(charts::rb_compact_number);
                    let text = c
                        .values
                        .get(&o.id)
                        .cloned()
                        .or_else(|| score.clone())
                        .unwrap_or_else(|| "—".into());
                    let show_winner = winner(c, &o.id, best);
                    cell(false).child(
                        stack()
                            .items_center()
                            .gap(px(4.))
                            .when(show_winner, |d| {
                                d.child(pill(format!("✓ {text}"), hig::GREEN))
                            })
                            .when(!show_winner, |d| d.child(text.clone()))
                            .children(score.filter(|score| score != &text).map(muted)),
                    )
                })),
        );
    }
    base.child(style::contain_scroll(
        "scroll-compare-matrix",
        div()
            .id("compare-matrix")
            .w_full()
            .min_w_0()
            .overflow_x_scroll()
            .child(table),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_change_rank_and_explicit_winners_take_precedence() {
        let spec = comparisons::parse_rb_compare(
            r#"{"options":["A","B","C"],"criteria":[
                {"name":"Travel","weight":4,"scores":{"A":10,"B":7}},
                {"name":"Light","weight":2,"winner":"A","scores":{"A":4,"B":10}}
            ]}"#
            .into(),
        )
        .unwrap();
        assert_eq!(ranked(&spec, HashMap::new()).first().unwrap().1.name, "A");
        let changed = ranked(&spec, HashMap::from([(1, 10.)]));
        assert_eq!(
            changed
                .iter()
                .map(|r| r.1.name.as_str())
                .collect::<Vec<_>>(),
            ["B", "A"]
        );
        assert!(winner(&spec.criteria[1], "A", Some(10.)));
        assert!(!winner(&spec.criteria[1], "B", Some(10.)));
        assert!(!winner(&spec.criteria[0], "C", None));
    }
}
