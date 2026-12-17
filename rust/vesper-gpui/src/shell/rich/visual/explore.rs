use super::*;
use controls::{State, chip};
use gpui_component::slider::{Slider, SliderEvent, SliderState};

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
    pub(in crate::shell::rich) fn explore(
        &self,
        base: Div,
        state: &Entity<State>,
        s: &State,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        if let Some(graph) = &self.graph {
            return graph.render(
                base,
                self.title.as_deref(),
                self.subtitle.as_deref(),
                state,
                s,
            );
        }
        if let Some(map) = &self.map {
            return map.render(
                base,
                self.title.as_deref(),
                self.subtitle.as_deref(),
                state,
                s,
                window,
                cx,
            );
        }
        let mut base = title(base, &self.title).children(self.subtitle.clone().map(muted));
        if self.plot_spec.is_some() {
            let current = s.adjusted.as_deref().unwrap_or(self);
            let spec = current.plot_spec.as_ref().unwrap();
            base = current.legend(base);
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
                        .child(strong(format!("{} = {:.4}", p.name, p.value)))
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
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stepped_curve_resamples_without_changing_original() {
        let spec=parse_rb_plot(r#"{"functions":["a*x","noSuchFunction(x)"],"parameters":[{"name":"a","min":1,"max":3,"step":1,"value":2}]}"#.into()).unwrap();
        let mut s = State::default();
        adjust(&mut s, &spec, 0, 1.);
        let changed = s.adjusted.unwrap();
        assert_eq!(spec.parameters[0].value, 2.);
        assert_eq!(changed.plot_spec.as_ref().unwrap().parameters[0].value, 3.);
        assert!(!changed.marks.empty());
    }
}
