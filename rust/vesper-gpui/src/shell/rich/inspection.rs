//! Native hit testing and labels stay separate from dense, cached chart geometry.
use super::*;
use controls::{State, chip};
use special::{row, strong};
use std::{cell::Cell, rc::Rc};

// Paint against the plot bounds. An Img's intrinsic aspect ratio can push
// its bottom edge through the axis when a pane is resized.
enum Plot {}
impl Asset for Plot {
    type Source = Arc<Image>;
    type Output = Option<Arc<RenderImage>>;
    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { source.to_image_data(renderer).ok() }
    }
}

#[derive(IntoElement)]
pub(super) struct Artwork(pub Arc<Image>);
impl RenderOnce for Artwork {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let frame = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center();
        match window.use_asset::<Plot>(&self.0, cx) {
            Some(Some(image)) => frame.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        let _ = w.paint_image(bounds, bounds, Default::default(), image, 0, false);
                    },
                )
                .size_full(),
            ),
            Some(None) => frame.child(muted(
                "Couldn’t draw this graphic. Open Source for the original.".into(),
            )),
            None => frame.child(muted("Drawing…".into())),
        }
    }
}

fn sample(x: f32, n: usize) -> usize {
    (((x * 640. - 10.) / 620. * n as f32).floor() as usize).min(n.saturating_sub(1))
}

pub(super) fn copy_plot(graph: &visual::Diagram, state: &Entity<State>, s: &State) -> Button {
    let image = graph.image(s.isolate);
    let state = state.clone();
    Button::new("copy-plot")
        .small()
        .ghost()
        .label(match s.export {
            Some(true) => "Copied",
            Some(false) => "Retry copy",
            None => "Copy PNG",
        })
        .tooltip(
            "Copy plot geometry as a 1280 × 480 PNG. Use Data for the complete labeled values.",
        )
        .on_click(move |_, _, cx| {
            let png = || {
                let tree = usvg::Tree::from_data(&image.bytes, &usvg::Options::default()).ok()?;
                let mut bitmap = resvg::tiny_skia::Pixmap::new(1280, 480)?;
                resvg::render(&tree, usvg::Transform::identity(), &mut bitmap.as_mut());
                bitmap.encode_png().ok()
            };
            let bytes = png();
            state.update(cx, |s, cx| {
                s.export = Some(bytes.is_some());
                cx.notify()
            });
            if let Some(bytes) = bytes {
                cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
                    ImageFormat::Png,
                    bytes,
                )));
            }
        })
}

pub(super) fn reference(
    view: Div,
    v: &charts::RbChartSpec,
    title: &str,
    s: &State,
    reply: Option<&Reply>,
) -> Div {
    let Some(r) = reply.filter(|_| s.pinned && s.expanded != Some(true)) else {
        return view;
    };
    // The initial keyboard selection is the last category, even before a mouse move.
    let index = s.cursor.unwrap_or(v.categories.len().saturating_sub(1));
    let Some(name) = v.categories.get(index) else {
        return view;
    };
    let mut point = vec![title.to_owned(), name.clone()];
    for series in &v.series {
        if let Some(Some(value)) = series.values.get(index) {
            point.push(format!("{} {}", series.name, v.formatted_value(*value)));
        }
    }
    view.child(
        r.reference(
            Button::new("reference-point")
                .small()
                .ghost()
                .debug_selector(|| "reference-point".into())
                .label("Ask about this point"),
            name.clone(),
            point.join(" · "),
        ),
    )
}

pub(super) fn render(
    base: Div,
    v: &charts::RbChartSpec,
    graph: &visual::Diagram,
    domain: &[f64],
    state: &Entity<State>,
    s: &State,
) -> Div {
    let n = v.categories.len();
    if n == 0 {
        return graph.render(base);
    }
    let index = s.cursor.unwrap_or(n - 1).min(n - 1);
    let location = |i: usize| ((10. + 620. * (i as f32 + 0.5) / n as f32) / 640.).clamp(0., 1.);
    let h = if s.large {
        (s.fullscreen_height - 215.).max(260.)
    } else {
        168.
    };
    let mut ticks = div()
        .flex()
        .flex_col()
        .justify_between()
        .flex_none()
        .h(px(h * 208. / 240. + 16.))
        .text_xs()
        .text_color(rgb(MUTED));
    for &tick in domain.iter().rev() {
        ticks = ticks.child(
            div()
                .text_right()
                .max_w(px(98.))
                .truncate()
                .child(v.formatted_value(tick)),
        );
    }
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let area = bounds.clone();
    let hit = move |x: Pixels| {
        let b = bounds.get();
        sample(
            f32::from(x - b.origin.x) / f32::from(b.size.width).max(1.),
            n,
        )
    };
    let follow = state.clone();
    let pin = state.clone();
    let keys = state.clone();
    let inspect = hit.clone();
    let image = graph.image(s.isolate);
    let plot = div()
        .id("chart-inspector")
        .debug_selector(|| "chart-inspector".into())
        .relative()
        .w_full()
        .h(px(h))
        .cursor_pointer()
        .rounded(px(5.))
        .tab_index(0)
        .role(Role::Button)
        .aria_label(format!(
            "Inspect {}. Left and right arrows change category. Enter pins a value.",
            v.title.as_deref().unwrap_or("chart")
        ))
        .focus(|v| v.border_1().border_color(rgb(style::BLUE)))
        .child(Artwork(image))
        .children(s.highlight.map(|(from, to)| {
            div()
                .absolute()
                .top(px(10.))
                .bottom(px(10.))
                .left(relative(location(from)))
                .w(relative(location(to) - location(from)))
                .rounded_md()
                .bg(rgb(style::GREEN).opacity(0.16))
        }))
        .child(
            canvas(move |b, _, _| area.set(b), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .child(
            div()
                .absolute()
                .left(relative(location(index)))
                .top(px(6.))
                .bottom(px(6.))
                .w(px(1.))
                .bg(rgb(if s.pinned { style::BLUE } else { MUTED }).opacity(0.7)),
        )
        .on_mouse_move(move |e, _, cx| {
            let next = inspect(e.position.x);
            if !follow.read(cx).pinned && follow.read(cx).cursor != Some(next) {
                follow.update(cx, |s, cx| {
                    s.cursor = Some(next);
                    cx.notify()
                });
            }
        })
        .on_click(move |e, _, cx| {
            cx.stop_propagation();
            let next = hit(e.position().x);
            pin.update(cx, |s, cx| {
                s.pinned = !(s.pinned && s.cursor == Some(next));
                s.cursor = Some(next);
                cx.notify()
            });
        })
        .on_key_down(move |e, _, cx| {
            if !matches!(
                e.keystroke.key.as_str(),
                "left" | "right" | "enter" | "escape"
            ) {
                return;
            }
            cx.stop_propagation();
            keys.update(cx, |s, cx| {
                let current = s.cursor.unwrap_or(n - 1);
                match e.keystroke.key.as_str() {
                    "left" => s.cursor = Some(current.saturating_sub(1)),
                    "right" => s.cursor = Some((current + 1).min(n - 1)),
                    "enter" => s.pinned = !s.pinned,
                    _ => {
                        s.pinned = false;
                        s.large = false;
                        s.isolate = None;
                    }
                }
                cx.notify()
            })
        });
    let mut axis = div()
        .relative()
        .h(px(19.))
        .w_full()
        .text_xs()
        .text_color(rgb(MUTED));
    let count = n.min(7);
    for j in 0..count {
        let i = j * (n - 1) / (count - 1).max(1);
        let label_width = 1. / count as f32;
        let left = (location(i) - label_width / 2.).clamp(0., 1. - label_width);
        axis = axis.child(
            div()
                .absolute()
                .left(relative(left))
                .w(relative(label_width))
                .text_center()
                .truncate()
                .child(v.categories[i].clone()),
        );
    }
    let mut legend = row().gap_1().child(
        strong(v.categories[index].clone())
            .text_xs()
            .max_w(px(160.))
            .truncate(),
    );
    for (i, series) in v.series.iter().enumerate() {
        let value = series
            .values
            .get(index)
            .copied()
            .flatten()
            .map(|n| v.formatted_value(n))
            .unwrap_or_else(|| "—".to_owned());
        let key = if i % 2 == 0 { "●" } else { "▪▪" };
        legend = legend.child(
            chip(
                ("inspect-series", i),
                format!("{key} {}  {value}", series.name),
                false,
                state,
                move |s| {
                    s.isolate = (s.isolate != Some(i)).then_some(i);
                    s.export = None
                },
            )
            .ghost()
            .text_color(rgb(visual::color(i)))
            .when(s.isolate == Some(i), |b| b.bg(rgb(style::SELECTED)))
            .tooltip(
                "Emphasize this series. Choose again to reset. Data always includes all series.",
            ),
        );
    }
    if matches!(
        v.chart_type,
        charts::RbChartType::StackedArea | charts::RbChartType::StackedBar
    ) {
        let total: Option<f64> = v
            .series
            .iter()
            .map(|series| series.values.get(index).copied().flatten())
            .sum();
        let value = total
            .filter(|v| v.is_finite())
            .map(|n| v.formatted_value(n))
            .unwrap_or_else(|| "—".to_owned());
        legend = legend.child(strong(format!("Total  {value}")).text_xs());
    }
    if s.pinned {
        legend = legend.child(chip("unpin", "Unpin", false, state, |s| s.pinned = false));
    }
    base.child(
        div()
            .flex()
            .gap_2()
            .child(ticks.mt(px(h * 16. / 240. - 8.)))
            .child(div().flex_1().min_w_0().child(plot).child(axis)),
    )
    .child(legend)
}

#[cfg(test)]
#[test]
fn snaps_to_the_drawn_categories_and_clamps_edges() {
    for n in [1, 2, 7, 101] {
        assert_eq!(sample(-1., n), 0);
        assert_eq!(sample(2., n), n - 1);
        for i in 0..n {
            assert_eq!(
                sample((10. + 620. * (i as f32 + 0.5) / n as f32) / 640., n),
                i
            );
        }
    }
}
