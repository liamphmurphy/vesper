use super::*;
use controls::{State, chip};
use gpui_component::slider::{Slider, SliderEvent, SliderState};

// Cut the globe at the largest gap between longitudes. A walk from
// 179.9° E to 179.9° W should fill the same viewport as one across 0°.
pub(super) fn start_longitude(points: &[(f64, f64)]) -> f64 {
    let mut values: Vec<_> = points.iter().map(|p| p.0).collect();
    values.sort_by(f64::total_cmp);
    let Some(&start) = values.first() else {
        return 0.;
    };
    let mut largest = (start + 360. - values[values.len() - 1], start);
    for pair in values.windows(2) {
        if pair[1] - pair[0] > largest.0 {
            largest = (pair[1] - pair[0], pair[1]);
        }
    }
    largest.1
}

pub(super) fn kilometres(a: &charts::RbMapCoord, b: &charts::RbMapCoord) -> f64 {
    let lat = ((b.lat - a.lat).to_radians() / 2.).sin().powi(2);
    let lon = ((b.lon - a.lon).to_radians() / 2.).sin().powi(2);
    let hav = lat + lon * a.lat.to_radians().cos() * b.lat.to_radians().cos();
    2. * 6371.0088 * hav.clamp(0., 1.).sqrt().asin()
}

fn adjust(s: &mut State, spec: &RbPlotSpec, index: usize, delta: f64) {
    let mut next = spec.clone();
    let p = &mut next.parameters[index];
    p.value = (p.value + delta * p.step).clamp(p.min, p.max);
    s.adjusted = Some(Arc::new(plot(next)));
    s.cursor = None;
    s.pinned = false;
    s.export = None;
}

impl Diagram {
    // Use the exact samples drawn for this parameter setting. Keep gaps
    // explicit, including points outside the finite domain of a function.
    fn plot_table(&self, spec: &RbPlotSpec) -> displays::Table {
        let headers = std::iter::once("x".to_owned())
            .chain(spec.functions.iter().map(|f| f.label.clone()))
            .collect();
        let rows = (0..=PLOT_STEPS)
            .map(|k| {
                std::iter::once(Some(plot_x(spec, k)))
                    .chain(
                        self.curves
                            .iter()
                            .map(|curve| curve.get(k).copied().filter(|y| y.is_finite())),
                    )
                    .map(|n| (n.map_or_else(|| "—".into(), |v| v.to_string()), n))
                    .collect()
            })
            .collect();
        displays::Table::linked(headers, rows)
    }

    pub(in crate::shell::rich) fn explore(
        &self,
        base: Div,
        state: &Entity<State>,
        s: &State,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let mut base = if self.plot_spec.is_some() {
            base
        } else {
            title(base, &self.title)
        }
        .children(self.subtitle.clone().map(muted));
        if self.plot_spec.is_some() {
            let current = s.adjusted.as_deref().unwrap_or(self);
            let spec = current.plot_spec.as_ref().unwrap();
            if s.expanded == Some(true) {
                return displays::table(base, &current.plot_table(spec), state, s);
            }
            if !current.marks.empty() {
                base = marks::inspect(base, current, state, s);
            } else {
                base = base.child(muted("No finite values in the displayed range".into()));
            }
            for (i, p) in spec.parameters.iter().enumerate() {
                let down = spec.clone();
                let up = spec.clone();
                // A slider belongs to the card, not to the shared parsed Markdown.
                // Use unit coordinates so very large domains still fit GPUI's f32 controls.
                let scale = p.max - p.min;
                if !scale.is_finite() || !p.value.is_finite() {
                    base = base.child(muted(format!("{} · range too large", p.name)));
                    continue;
                }
                let value = ((p.value - p.min) / scale) as f32;
                let slider = window.use_keyed_state(("plot-slider", i), cx, |_, cx| {
                    let slider = cx.entity();
                    let spec = spec.clone();
                    state.update(cx, |_, cx| {
                        cx.subscribe(&slider, move |s, _, event: &SliderEvent, cx| {
                            let SliderEvent::Change(value) = event else {
                                return;
                            };
                            let current = s
                                .adjusted
                                .as_ref()
                                .and_then(|g| g.plot_spec.clone())
                                .unwrap_or_else(|| spec.clone());
                            let p = &current.parameters[i];
                            let desired = p.min + value.start() as f64 * (p.max - p.min);
                            let delta = ((desired - p.value) / p.step).round();
                            if delta.is_finite() && delta != 0. {
                                adjust(s, &current, i, delta);
                                cx.notify();
                            }
                        })
                        .detach();
                    });
                    SliderState::new()
                        .min(0.)
                        .max(1.)
                        .step(((p.step / scale) as f32).clamp(f32::EPSILON, 1.))
                        .default_value(value)
                });
                if slider.read(cx).value().start() != value {
                    slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
                }
                base = base.child(
                    row()
                        .child(
                            strong(format!("{} = {:.4}", p.name, p.value)).debug_selector({
                                let value = p.value;
                                move || format!("plot-parameter-{i}-{value}")
                            }),
                        )
                        .child(
                            chip(("decrease", i), "−", false, state, move |s| {
                                adjust(s, &down, i, -1.)
                            })
                            .disabled(p.value <= p.min),
                        )
                        .child(
                            div().min_w(px(72.)).flex_1().child(
                                Slider::new(&slider)
                                    .bg(rgb(BLUE))
                                    .text_color(rgb(SURFACE))
                                    .accessibility_label(p.name.clone()),
                            ),
                        )
                        .child(
                            chip(("increase", i), "+", false, state, move |s| {
                                adjust(s, &up, i, 1.)
                            })
                            .debug_selector(move || format!("plot-increase-{i}"))
                            .disabled(p.value >= p.max),
                        ),
                );
            }
            let source = current.labeled_svg(s.isolate);
            base = base.child(
                row()
                    .flex_wrap()
                    .child(
                        Button::new("labeled-svg")
                            .small()
                            .label("Copy labeled SVG")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(source.clone()))
                            }),
                    )
                    .child(inspection::copy_plot(current, state, s))
                    .when(s.adjusted.is_some(), |d| {
                        d.child(chip("reset-plot", "Reset parameters", false, state, |s| {
                            *s = State::default()
                        }))
                    }),
            );
            return current.legend(base);
        }
        let count = self.routes.unwrap_or(0);
        let items = count + self.labels.len();
        let focus = s.isolate.filter(|i| *i < items);
        let mut plot = surface(&self.image(focus.filter(|&i| i < count)));
        let active = |i| {
            focus.is_none_or(|id| {
                id == i
                    || self
                        .connections
                        .iter()
                        .any(|&(a, b)| (a == id && b == i) || (b == id && a == i))
            })
        };
        for (i, (x, y, label)) in self.labels.iter().enumerate() {
            let id = i + count;
            let selected = focus == Some(id);
            let role = self.legend[id].0;
            let fill = palette::raw(role);
            let toggle = state.clone();
            let marker = div()
                .id(("point", id))
                .absolute()
                .left(relative(*x as f32))
                .top(relative(*y as f32))
                .size(px(24.))
                .ml(px(-12.))
                .mt(px(-12.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .border_2()
                .border_color(rgb(if selected { TEXT } else { SURFACE }))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(gpui::rgb(fill))
                .text_color(gpui::rgb(palette::foreground(fill)))
                .when(!active(id), |v| v.opacity(0.42))
                .hover(|v| v.border_color(rgb(TEXT)))
                .child(label.clone())
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |s, cx| {
                        s.isolate = (!selected).then_some(id);
                        cx.notify()
                    })
                });
            plot = plot.child(marker);
        }
        let controls = row()
            .child(if self.routes.is_some() {
                muted("Offline map · north up · approximate distances".into())
            } else {
                muted("Select a node to see its connections".into())
            })
            .child(chip(
                "zoom",
                if s.large { "Fit" } else { "Enlarge" },
                false,
                state,
                |s| s.large = !s.large,
            ))
            .when(focus.is_some(), |v| {
                v.child(chip("reset", "Show all", false, state, |s| {
                    s.isolate = None
                }))
            });
        #[cfg(target_os = "macos")]
        let controls = controls.when_some(self.geography.clone(), |d, data| {
            let title = self.title.clone().unwrap_or_else(|| "Vesper map".into());
            d.child(chip(
                "geography",
                "Open online map",
                false,
                state,
                move |_| {
                    let (data, title) = (data.clone(), title.clone());
                    std::thread::spawn(move || {
                        let _ = crate::shell::hub::reader_mode(
                            (*data).clone(),
                            title,
                            Some("--map"),
                            0,
                        );
                    });
                },
            ))
        });
        base = base.child(controls).child(
            div()
                .id("diagram-viewport")
                .w_full()
                .overflow_x_scroll()
                .child(plot.when(s.large, |v| v.min_w(px(1040.)))),
        );
        let mut keys = row();
        for (i, (color, text)) in self.legend.iter().take(items).enumerate() {
            let selected = focus == Some(i);
            keys = keys.child(
                chip(("legend", i), text.clone(), selected, state, move |s| {
                    s.isolate = (!selected).then_some(i)
                })
                .max_w_full()
                .overflow_hidden()
                .when(!selected, |b| {
                    b.child(div().size(px(7.)).rounded_full().bg(rgb(*color)))
                }),
            );
        }
        base = base.child(keys);
        if let Some(i) = focus {
            base = base.child(strong(self.legend[i].1.clone()));
        }
        if !self.connections.is_empty() {
            base = base.child(
                row().children(
                    self.connections
                        .iter()
                        .enumerate()
                        .filter(|&(_, &(a, b))| focus.is_none_or(|j| a == j || b == j))
                        .map(|(i, _)| pill(self.legend[items + i].1.clone(), MUTED)),
                ),
            );
        }
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn date_line_uses_short_arc() {
        let points = [(179.9, 0.), (-179.9, 0.)];
        let cut = start_longitude(&points);
        assert_eq!(cut, 179.9);
        let km = kilometres(
            &charts::RbMapCoord {
                lat: 0.,
                lon: 179.9,
            },
            &charts::RbMapCoord {
                lat: 0.,
                lon: -179.9,
            },
        );
        assert!((km - 22.24).abs() < 0.01);
    }
    #[test]
    fn stepped_curve_resamples_without_changing_original() {
        let spec=parse_rb_plot(r#"{"functions":["a*x","noSuchFunction(x)"],"parameters":[{"name":"a","min":1,"max":3,"step":1,"value":2}]}"#.into()).unwrap();
        let mut s = State::default();
        adjust(&mut s, &spec, 0, 1.);
        let changed = s.adjusted.unwrap();
        assert_eq!(spec.parameters[0].value, 2.);
        assert_eq!(changed.plot_spec.as_ref().unwrap().parameters[0].value, 3.);
        assert!(!changed.marks.empty());
        let spec = changed.plot_spec.as_ref().unwrap();
        let data = changed.plot_table(spec);
        let csv = data.csv(&(0..=PLOT_STEPS).collect::<Vec<_>>());
        assert_eq!(csv.lines().count(), PLOT_STEPS + 2);
        assert!(
            csv.lines()
                .nth(1)
                .unwrap()
                .ends_with(&format!(r#""{}","—""#, spec.x_min * 3.))
        );
    }
}
