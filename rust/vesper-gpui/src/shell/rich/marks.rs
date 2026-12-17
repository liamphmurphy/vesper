//! Hit targets generated alongside the paint geometry, in the same 640 × 240
//! coordinate system. Keep strings out of the SVG, including on imported notes.
use super::*;
use controls::{State, chip};
use special::{row, strong};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(super) struct Marks {
    points: Vec<(f32, f32, String)>,
    pub x: Vec<(f64, String)>,
    pub y: Vec<(f64, String)>,
    pub stride: usize,
}
impl Marks {
    pub fn add(&mut self, x: f64, y: f64, label: String) {
        self.points.push((x as f32 / 640., y as f32 / 240., label));
    }
    fn nearest(&self, x: f32, y: f32, width: f32, height: f32) -> usize {
        let distance =
            |(a, b, _): &(f32, f32, String)| ((a - x) * width).powi(2) + ((b - y) * height).powi(2);
        self.points
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
            .map_or(0, |(i, _)| i)
    }
    pub fn empty(&self) -> bool {
        self.points.is_empty()
    }
}

fn axis(labels: &[(f64, String)], vertical: bool) -> Div {
    let mut base = div()
        .relative()
        .text_xs()
        .text_color(rgb(MUTED))
        .flex_none()
        .when(vertical, |v| v.h_full().w(px(62.)))
        .when(!vertical, |v| v.w_full().h(px(21.)));
    let limit = if vertical { 7 } else { 6 };
    let n = labels.len().min(limit);
    for j in 0..n {
        let (location, text) = &labels[j * (labels.len() - 1) / (n - 1).max(1)];
        let width = 1. / n as f32;
        let label = div().absolute().truncate().child(text.clone());
        base = base.child(if vertical {
            label
                .w_full()
                .text_right()
                .top(relative((*location as f32 / 240.).clamp(0., 1.)))
                .mt(px(-8.))
        } else {
            label.w(relative(width)).text_center().left(relative(
                (*location as f32 / 640. - width / 2.).clamp(0., 1. - width),
            ))
        });
    }
    base
}

pub(super) fn inspect(base: Div, graph: &visual::Diagram, state: &Entity<State>, s: &State) -> Div {
    let data = graph.marks.clone();
    let n = data.points.len();
    let index = s.cursor.unwrap_or(0).min(n - 1);
    let (x, y, text) = &data.points[index];
    let x = *x;
    let y = *y;
    let text = text.clone();
    let stride = data.stride.max(1);
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let area = bounds.clone();
    let targets = data.clone();
    let nearest = move |p: Point<Pixels>| {
        let b = bounds.get();
        let width = f32::from(b.size.width).max(1.);
        let height = f32::from(b.size.height).max(1.);
        targets.nearest(
            f32::from(p.x - b.origin.x) / width,
            f32::from(p.y - b.origin.y) / height,
            width,
            height,
        )
    };
    let follow = state.clone();
    let pin = state.clone();
    let keys = state.clone();
    let move_hit = nearest.clone();
    let plot = visual::surface(&graph.image(None))
        .when(s.large, |v| v.aspect_ratio(1.55))
        .child(
            canvas(move |b, _, _| area.set(b), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .child(
            div()
                .absolute()
                .top(relative(y))
                .left(relative(x))
                .size(px(14.))
                .mt(px(-7.))
                .ml(px(-7.))
                .rounded_full()
                .border_2()
                .border_color(rgb(TEXT))
                .bg(rgb(BG).opacity(0.75))
                .when(s.pinned, |v| {
                    v.bg(rgb(hig::BLUE)).debug_selector(|| "pinned-mark".into())
                }),
        )
        .id("inspect-mark")
        .debug_selector(|| "inspect-mark".into())
        .tab_index(0)
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(format!(
            "{text}. Use arrow keys to inspect values. Enter pins the selection."
        ))
        .focus(|v| v.border_1().border_color(rgb(hig::BLUE)))
        .on_mouse_move(move |e, _, cx| {
            let next = move_hit(e.position);
            if !follow.read(cx).pinned && follow.read(cx).cursor != Some(next) {
                follow.update(cx, |s, cx| {
                    s.cursor = Some(next);
                    cx.notify()
                });
            }
        })
        .on_click(move |e, _, cx| {
            cx.stop_propagation();
            let next = nearest(e.position());
            pin.update(cx, |s, cx| {
                s.pinned = !(s.pinned && s.cursor == Some(next));
                s.cursor = Some(next);
                cx.notify()
            });
        })
        .on_key_down(move |e, _, cx| {
            let key = e.keystroke.key.as_str();
            if !matches!(key, "left" | "right" | "up" | "down" | "enter" | "escape") {
                return;
            }
            cx.stop_propagation();
            keys.update(cx, |s, cx| {
                let current = s.cursor.unwrap_or(0).min(n - 1);
                match key {
                    "left" => s.cursor = Some(current.saturating_sub(1)),
                    "right" => s.cursor = Some((current + 1).min(n - 1)),
                    "up" => s.cursor = Some(current.saturating_sub(stride)),
                    "down" => s.cursor = Some((current + stride).min(n - 1)),
                    "enter" => s.pinned = !s.pinned,
                    _ => {
                        s.pinned = false;
                        s.cursor = None;
                    }
                }
                cx.notify();
            });
        });
    let mut block = div().w_full().flex().flex_col().gap_1().child(plot);
    if !data.x.is_empty() {
        block = block.child(axis(&data.x, false))
    }
    let mut content = div().w_full().flex().gap_2();
    if !data.y.is_empty() {
        content = content.child(
            div().w(px(62.)).flex_none().relative().child(
                div()
                    .absolute()
                    .inset_0()
                    .when(!data.x.is_empty(), |v| v.bottom(px(25.)))
                    .child(axis(&data.y, true)),
            ),
        );
    }
    base.child(content.child(div().min_w_0().flex_1().child(block)))
        .child(
            row()
                .child(strong(text).text_size(px(13.)).flex_1().min_w_0())
                .child(chip(
                    "pin-value",
                    if s.pinned { "Unpin" } else { "Pin" },
                    s.pinned,
                    state,
                    |s| s.pinned = !s.pinned,
                )),
        )
}

#[cfg(test)]
#[test]
fn nearest_uses_projected_distance() {
    let mut m = Marks::default();
    m.add(320., 60., "high".into());
    m.add(320., 180., "low".into());
    m.add(600., 60., "right".into());
    assert_eq!(m.nearest(0.5, 0.7, 640., 240.), 1);
    assert_eq!(m.nearest(0.93, 0.3, 640., 240.), 2);
}
