use super::*;
use crate::shell::rich::frame::ink as rgb;
use controls::{State, chip};
use gpui_component::Selectable;
use interactive::{
    cards::{rb_format_countdown, rb_format_number, rb_recipe_format_quantity},
    recipe::{RbRecipe, RbRecipeIngredient},
    workout::RbWorkout,
};
use special::{BLUE, GREEN, row, stack, strong};
use std::{
    collections::HashSet,
    f32::consts::TAU,
    time::{Duration, Instant},
};
use story::{card_footer, card_heading, svg_art};

static BOWL: LazyLock<Arc<Image>> =
    LazyLock::new(|| svg_art(include_str!("story/recipe-bowl.svg")));

#[derive(Default)]
struct Activity {
    methods_done: HashSet<usize>,
    timer: Option<Countdown>,
    redraw: Option<Task<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimerKind {
    Step(usize),
    Rest(usize),
}

struct Countdown {
    kind: TimerKind,
    until: Instant,
}

impl Countdown {
    fn new(kind: TimerKind, seconds: f64, now: Instant) -> Option<Self> {
        let duration = Duration::try_from_secs_f64(seconds).ok()?;
        let until = now.checked_add(duration)?;
        (!duration.is_zero()).then_some(Self { kind, until })
    }

    fn label(&self, now: Instant) -> String {
        let left = self.until.saturating_duration_since(now);
        if left.is_zero() {
            "Done".into()
        } else {
            rb_format_countdown(left.as_secs_f64())
        }
    }
}

impl Activity {
    fn clear_timer(&mut self) {
        self.redraw = None;
        self.timer = None;
    }

    fn start(&mut self, kind: TimerKind, seconds: f64, w: &Window, cx: &App) {
        self.clear_timer();
        let Some(timer) = Countdown::new(kind, seconds, Instant::now()) else {
            return;
        };
        let until = timer.until;
        self.redraw = Some(w.spawn(cx, async move |cx| {
            loop {
                let wait = until.saturating_duration_since(Instant::now());
                if cx.update(|w, _| w.refresh()).is_err() || wait.is_zero() {
                    break;
                }
                // Align refresh to the next visible decrement, including the final zero.
                let fraction = Duration::from_nanos(u64::from(wait.subsec_nanos()));
                let next = if fraction.is_zero() {
                    Duration::from_secs(1)
                } else {
                    fraction
                };
                cx.background_executor().timer(next).await;
            }
        }));
        self.timer = Some(timer);
    }
}

pub(super) fn recipe(
    base: Div,
    v: &RbRecipe,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let activity = window.use_keyed_state("recipe-activity", cx, |_, _| Activity::default());
    let model = activity.read(cx);
    let servings = v
        .servings
        .map(|n| if s.index == 0 { n } else { s.index as i64 });
    let subtitle = v
        .prep_minutes
        .map(|n| format!("{n} min prep"))
        .into_iter()
        .chain(v.cook_minutes.map(|n| format!("{n} min cooking")))
        .chain(v.tags.iter().cloned())
        .collect::<Vec<_>>()
        .join(" · ");

    let mut ingredients = row()
        .justify_between()
        .child(strong("Ingredients").text_size(px(16.)).flex_1())
        .child(copy(
            "shopping-list",
            "Copy shopping list",
            v.shopping_list(servings),
        ));
    if let Some(n) = servings {
        let minus = chip("less", "−", false, state, move |s| {
            s.index = (n - 1).max(1).try_into().unwrap_or(usize::MAX);
        })
        .disabled(n <= 1)
        .accessibility_label("Fewer servings");
        let plus = chip("more", "+", false, state, move |s| {
            s.index = (n + 1) as usize;
        })
        .disabled(n >= 999)
        .accessibility_label("More servings");
        ingredients = ingredients.child(
            row()
                .child(minus)
                .child(strong(format!(
                    "{n} {}",
                    if n == 1 { "serving" } else { "servings" }
                )))
                .child(plus),
        );
    }

    base.child(
        row()
            .child(card_heading(
                v.title.as_deref().unwrap_or("Recipe"),
                Some(subtitle),
            ))
            .child(img(BOWL.clone()).size(px(80.)).flex_none()),
    )
    .child(
        stack()
            .gap(px(4.))
            .child(ingredients)
            .children(v.ingredients.iter().enumerate().map(|(i, ingredient)| {
                let done = s.toggled.contains(&i);
                let state = state.clone();
                task_button(
                    ("ingredient", i),
                    &ingredient.item,
                    ingredient_amount(v, ingredient, servings),
                    done,
                )
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    state.update(cx, |s, cx| {
                        toggle(&mut s.toggled, i);
                        cx.notify();
                    });
                    w.refresh();
                })
            }))
            .child(
                row()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .pt(px(11.))
                    .mt(px(6.))
                    .child(strong("Method").text_size(px(16.)).flex_1())
                    .child(muted(format!(
                        "{} / {} complete",
                        model.methods_done.len(),
                        v.steps.len()
                    ))),
            )
            .children(v.steps.iter().enumerate().map(|(i, step)| {
                let done = model.methods_done.contains(&i);
                let progress = activity.clone();
                let check = task_button(("method", i), &step.text, None, done)
                    .flex_1()
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        progress.update(cx, |activity, cx| {
                            toggle(&mut activity.methods_done, i);
                            cx.notify();
                        });
                        w.refresh();
                    });
                let timer = step
                    .timer_seconds()
                    .filter(|value| value.is_finite())
                    .zip(step.minutes)
                    .map(|(duration, minutes)| {
                        let activity = activity.clone();
                        Button::new(("step-timer", i))
                            .small()
                            .ghost()
                            .flex_none()
                            .child(
                                row()
                                    .gap(px(4.))
                                    .flex_nowrap()
                                    .child(style::icon(gpui_kit_assets::IconName::Clock, BLUE, 14.))
                                    .child(format!("{} min", rb_format_number(minutes, 2))),
                            )
                            .text_color(rgb(BLUE))
                            .accessibility_label(format!("Start timer for step {}", i + 1))
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                activity.update(cx, |activity, cx| {
                                    activity.start(TimerKind::Step(i), duration, w, cx);
                                    cx.notify();
                                });
                                w.refresh();
                            })
                    });
                row().flex_nowrap().gap(px(4.)).child(check).children(timer)
            })),
    )
    .children(timer_view(&activity, cx))
    .when(!v.nutrition.is_empty(), |body| {
        body.child(muted(v.nutrition_line()))
    })
}

pub(super) fn workout(
    base: Div,
    v: &RbWorkout,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let activity = window.use_keyed_state("workout-activity", cx, |_, _| Activity::default());
    let count = s.toggled.len();
    let total = v.total_sets() as usize;
    let rest = v.rest_seconds.unwrap_or_else(|| v.rest_for_exercise(-1));
    let mut id = 0;
    let mut body = base
        .child(
            row()
                .child(card_heading(
                    v.title.as_deref().unwrap_or("Workout"),
                    Some(format!("{count} of {total} sets · {rest} seconds rest")),
                ))
                .child(progress_ring(count, total)),
        )
        .children(timer_view(&activity, cx));

    for (i, exercise) in v.exercises.iter().enumerate() {
        let rest_seconds = v.rest_for_exercise(i as i64);
        let uniform = exercise.is_uniform();
        let sets = stack()
            .gap(px(8.))
            .children((0..exercise.sets.len()).step_by(3).map(|start| {
                let end = (start + 3).min(exercise.sets.len());
                row().gap(px(10.)).children((start..end).map(|j| {
                    let set = id;
                    id += 1;
                    let active = s.toggled.contains(&set);
                    let label = if uniform {
                        format!("Set {}", j + 1)
                    } else {
                        format!("Set {} · {}", j + 1, exercise.chip_label(j as i64))
                    };
                    let readable = format!("{} {label}", exercise.name);
                    let state = state.clone();
                    let activity = activity.clone();
                    Button::new(("set", set))
                        .small()
                        .flex_1()
                        .min_w(px(if uniform { 64. } else { 135. }))
                        .h_auto()
                        .py(px(7.))
                        .rounded(px(8.))
                        .accessibility_label(readable)
                        .toggled(active)
                        .selected(active)
                        .when(active, |b| {
                            b.success()
                                .bg(rgb(GREEN).opacity(0.18))
                                .text_color(rgb(GREEN))
                                .border_color(rgb(GREEN).opacity(0.51))
                        })
                        .child(
                            row()
                                .justify_center()
                                .gap(px(4.))
                                .when(active, |r| {
                                    r.child(style::icon(
                                        gpui_kit_assets::IconName::Check,
                                        GREEN,
                                        13.,
                                    ))
                                })
                                .child(div().text_center().whitespace_normal().child(label)),
                        )
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            let complete = state.update(cx, |s, cx| {
                                let complete = toggle(&mut s.toggled, set);
                                cx.notify();
                                complete
                            });
                            activity.update(cx, |a, cx| {
                                if complete {
                                    a.start(TimerKind::Rest(set), rest_seconds as f64, w, cx);
                                } else if a
                                    .timer
                                    .as_ref()
                                    .is_some_and(|t| t.kind == TimerKind::Rest(set))
                                {
                                    a.clear_timer();
                                }
                                cx.notify();
                            });
                            w.refresh();
                        })
                }))
            }));
        body = body.child(
            stack()
                .gap(px(9.))
                .when(i != 0, |e| {
                    e.border_t_1().border_color(rgb(BORDER)).pt(px(11.))
                })
                .child(
                    row()
                        .child(strong(exercise.name.clone()).flex_1().min_w(px(102.)))
                        .child(muted(exercise.summary())),
                )
                .child(sets)
                .children(exercise.note.clone().map(muted))
                .children(
                    (rest_seconds != rest).then(|| muted(format!("Rest · {rest_seconds} s"))),
                ),
        );
    }

    let state = state.clone();
    body.child(
        card_footer()
            .child(
                div().flex_1().child(if total > 0 && count == total {
                    special::pill("Finished", GREEN)
                } else if v
                    .exercises
                    .iter()
                    .enumerate()
                    .any(|(i, _)| v.rest_for_exercise(i as i64) > 0)
                {
                    muted("Tick a set to start resting".into())
                } else {
                    muted("Tick completed sets".into())
                }),
            )
            .child(
                Button::new("reset-workout")
                    .small()
                    .label("Reset")
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        state.update(cx, |s, cx| {
                            s.toggled.clear();
                            cx.notify();
                        });
                        activity.update(cx, |a, cx| {
                            a.clear_timer();
                            cx.notify();
                        });
                        w.refresh();
                    }),
            ),
    )
}

fn ingredient_amount(
    spec: &RbRecipe,
    i: &RbRecipeIngredient,
    servings: Option<i64>,
) -> Option<String> {
    let amount = i.quantity.map(|n| {
        rb_recipe_format_quantity(n * spec.scale(servings.or(spec.servings).unwrap_or(1)))
    });
    match (amount, &i.unit) {
        (Some(amount), Some(unit)) => Some(format!("{amount} {unit}")),
        (Some(amount), None) => Some(amount),
        (None, unit) => unit.clone(),
    }
}

fn toggle(set: &mut HashSet<usize>, i: usize) -> bool {
    if set.remove(&i) { false } else { set.insert(i) }
}

fn task_button(
    id: impl Into<ElementId>,
    text: &str,
    trailing: Option<String>,
    done: bool,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .h_auto()
        .min_w_0()
        .w_full()
        .px(px(6.))
        .py(px(9.))
        .toggled(done)
        .accessibility_label(format!("{} {text}", if done { "Uncheck" } else { "Check" }))
        .child(
            row()
                .w_full()
                .flex_nowrap()
                .child(
                    div()
                        .flex_none()
                        .size(px(19.))
                        .rounded(px(6.))
                        .flex()
                        .justify_center()
                        .items_center()
                        .border_1()
                        .border_color(rgb(MUTED).opacity(0.55))
                        .when(done, |tick| {
                            tick.bg(rgb(GREEN))
                                .border_color(rgb(GREEN))
                                .child(style::icon(gpui_kit_assets::IconName::Check, SURFACE, 13.))
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_left()
                        .text_size(px(13.))
                        .whitespace_normal()
                        .when(done, |text| text.line_through().text_color(rgb(MUTED)))
                        .child(text.to_owned()),
                )
                .children(trailing.map(|s| {
                    muted(s)
                        .max_w(relative(0.46))
                        .whitespace_normal()
                        .text_right()
                })),
        )
}

fn timer_view(activity: &Entity<Activity>, cx: &App) -> Option<Div> {
    let timer = activity.read(cx).timer.as_ref()?;
    let name = match timer.kind {
        TimerKind::Step(index) => format!("Step {}", index + 1),
        TimerKind::Rest(_) => "Rest".into(),
    };
    let activity = activity.clone();
    Some(
        row()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(GREEN).opacity(0.28))
            .bg(rgb(GREEN).opacity(0.12))
            .child(
                row()
                    .flex_1()
                    .child(style::icon(gpui_kit_assets::IconName::Clock, GREEN, 16.))
                    .child(name),
            )
            .child(
                strong(timer.label(Instant::now()))
                    .text_size(px(21.))
                    .text_color(rgb(GREEN)),
            )
            .child(
                Button::new("dismiss-timer")
                    .small()
                    .label("Dismiss")
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        activity.update(cx, |a, cx| {
                            a.clear_timer();
                            cx.notify();
                        });
                        w.refresh();
                    }),
            ),
    )
}

fn progress_ring(count: usize, total: usize) -> Div {
    let ratio = if total == 0 {
        0.
    } else {
        (count as f32 / total as f32).clamp(0., 1.)
    };
    div()
        .relative()
        .size(px(74.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let center = bounds.center();
                    let color = rgb(GREEN);
                    for (fraction, stroke) in [(1., rgb(BORDER)), (ratio, color)] {
                        if fraction <= 0. {
                            continue;
                        }
                        let steps = (fraction * 80.).ceil() as u32;
                        let mut path = PathBuilder::stroke(px(6.));
                        for i in 0..=steps {
                            let angle = TAU * fraction * i as f32 / steps as f32;
                            let p = point(
                                center.x + px(34. * angle.sin()),
                                center.y - px(34. * angle.cos()),
                            );
                            if i == 0 {
                                path.move_to(p);
                            } else {
                                path.line_to(p);
                            }
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, stroke);
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            strong(format!("{count}/{total}"))
                .text_size(px(15.))
                .text_color(rgb(GREEN)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use interactive::recipe::parse_rb_recipe;

    #[test]
    fn recipe_columns_scale_and_keep_unmeasured_ingredients() {
        let recipe = parse_rb_recipe(r#"{"servings":2,"ingredients":[{"item":"rice","quantity":1.5,"unit":"cups"},{"item":"salt","unit":"to taste"}],"steps":["Cook"]}"#.into()).unwrap();
        assert_eq!(
            ingredient_amount(&recipe, &recipe.ingredients[0], Some(4)),
            Some("3 cups".into())
        );
        assert_eq!(
            ingredient_amount(&recipe, &recipe.ingredients[1], Some(4)),
            Some("to taste".into())
        );
    }

    #[test]
    fn countdown_rounds_up_then_stays_done() {
        let now = Instant::now();
        let timer = Countdown::new(TimerKind::Step(0), 65., now).unwrap();
        assert_eq!(timer.label(now), "1:05");
        assert_eq!(timer.label(now + Duration::from_millis(64_001)), "0:01");
        assert_eq!(timer.label(now + Duration::from_secs(65)), "Done");
        assert_eq!(timer.label(now + Duration::from_secs(66)), "Done");
        assert!(Countdown::new(TimerKind::Rest(0), 0., now).is_none());
        assert!(Countdown::new(TimerKind::Step(0), f64::INFINITY, now).is_none());
    }
}

pub(super) struct Forecast {
    pub data: charts::everyday::Forecast,
    pub graphs: [Option<visual::Diagram>; 2],
}
impl Forecast {
    pub fn new(data: charts::everyday::Forecast) -> Self {
        let graphs = [
            visual::chart(&data.temperature),
            visual::chart(&data.precipitation),
        ];
        Self { data, graphs }
    }
    pub fn render(
        &self,
        base: Div,
        state: &Entity<State>,
        s: &State,
        reply: Option<&Reply>,
    ) -> Div {
        let metric = s.index.min(1);
        let chart = if metric == 0 {
            &self.data.temperature
        } else {
            &self.data.precipitation
        };
        let last = chart.categories.len().saturating_sub(1);
        let idx = s.cursor.unwrap_or(last).min(last);
        let detail = chart.categories.get(idx).map(|time| {
            let condition = self.data.conditions.get(idx).and_then(Option::as_deref);
            muted(match condition {
                Some(label) => format!("{time} · {label}"),
                None => time.clone(),
            })
        });
        let tabs = row()
            .child(chip("degrees", "Temperature", metric == 0, state, |s| {
                s.index = 0
            }))
            .child(
                chip("precip", "Precipitation", metric == 1, state, |s| {
                    s.index = 1
                })
                .debug_selector(|| "precipitation".into()),
            )
            .child(
                chip(
                    "hourly-data",
                    if s.expanded == Some(true) {
                        "Chart"
                    } else {
                        "Data"
                    },
                    false,
                    state,
                    |s| s.expanded = Some(s.expanded != Some(true)),
                )
                .ghost(),
            );
        let header = card_heading(&self.data.title, Some(self.data.date.clone()));
        let base = base
            .debug_selector(move || format!("forecast-{metric}"))
            .child(header)
            .child(tabs)
            .children(detail);
        let view = displays::chart(base, chart, self.graphs[metric].as_ref(), state, s);
        let title = format!("{} · {}", self.data.title, self.data.date);
        inspection::reference(view, chart, &title, s, reply)
    }
}
pub(super) fn scoreboard(base: Div, board: &charts::everyday::Scoreboard) -> Div {
    base.child(card_heading(&board.title, Some(board.date.clone())))
        .children(board.games.iter().enumerate().map(|(n, game)| {
            let scores = game.scores;
            let mut teams = stack().gap_1().flex_1().min_w(px(140.));
            for (i, name) in game.teams.iter().enumerate() {
                teams = teams.child(
                    row()
                        .child(div().flex_1().min_w_0().child(name.clone()))
                        .children(
                            scores.map(|pair| strong(pair[i].to_string()).text_size(rems(1.125))),
                        ),
                );
            }
            row()
                .py_2()
                .when(n > 0, |v| v.border_t_1().border_color(rgb(style::LINE)))
                .child(teams)
                .child(
                    div()
                        .min_w(rems(4.))
                        .text_right()
                        .child(muted(game.status.clone())),
                )
                .debug_selector(move || format!("game-{n}"))
        }))
}
