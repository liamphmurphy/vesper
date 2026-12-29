//! Paint the same vector commands and poses as the Swift harness view.
use super::*;
use crate::shell::character::frame;
use std::fmt::Write;
use vesper_client_scenes::harness_character::{
    ScHarnessDrawCmd as Cmd, ScHarnessKind, ScHarnessPathOp as Op, sc_harness_character_frame,
    sc_harness_kind_for_id,
};

#[derive(IntoElement)]
pub(super) struct Character {
    pub(super) slot: &'static str,
    pub(super) harness: String,
    pub(super) size: f32,
    pub(super) working: bool,
    pub(super) still: bool,
}

impl RenderOnce for Character {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            slot,
            harness,
            size,
            working,
            still,
        } = self;
        // Runners with no illustrated mascot use the shared terminal artwork.
        let Some(kind) = sc_harness_kind_for_id(harness.clone()) else {
            let terminal = div()
                .size(px(size))
                .flex_none()
                .debug_selector(move || format!("{slot}-character-{harness}"));
            if still || !working || cx.reduce_motion() || !w.is_visible() || !w.is_window_active() {
                return terminal
                    .child(frame(|_| fallback_frame(0.)))
                    .into_any_element();
            }
            return terminal
                .with_animation(
                    (slot, 4usize),
                    Animation::new(std::time::Duration::from_millis(2400))
                        .repeat_synced()
                        .with_max_fps(20.),
                    |v, t| {
                        v.child(frame(move |reduce| {
                            fallback_frame(if reduce { 0. } else { t })
                        }))
                    },
                )
                .into_any_element();
        };
        let view = div()
            .size(px(size))
            .flex_none()
            .debug_selector(move || format!("{slot}-character-{harness}"));
        let draw = move |view: Div, phase: f32| {
            view.child(frame(move |_| svg(kind, working, f64::from(phase) * 120.)))
        };
        if still || cx.reduce_motion() || !w.is_visible() || !w.is_window_active() {
            return draw(view, 0.).into_any_element();
        }
        view.with_animation(
            (slot, kind as usize),
            Animation::new(std::time::Duration::from_secs(120))
                .repeat_synced()
                .with_max_fps(if working { 30. } else { 20. }),
            draw,
        )
        .into_any_element()
    }
}

fn fallback_frame(phase: f32) -> String {
    let ink = palette::raw(style::GREEN);
    let face = palette::raw(style::RAISED);
    let opacity = 0.7 + 0.3 * (phase * std::f32::consts::TAU).cos();
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64' viewBox='0 0 64 64'><rect x='7' y='13' width='50' height='39' rx='10' fill='#{face:06x}' stroke='#{ink:06x}' stroke-width='2.5'/><g stroke='#{ink:06x}' stroke-width='3' fill='none' stroke-linecap='round'><path d='M18 25L26 32L18 39'/><path opacity='{opacity}' d='M32 40H43'/></g></svg>"
    )
}

fn path(ops: Vec<Op>) -> String {
    let mut d = String::new();
    for op in ops {
        let _ = match op {
            Op::MoveTo { x, y } => write!(d, "M{x} {y}"),
            Op::LineTo { x, y } => write!(d, "L{x} {y}"),
            Op::QuadTo { cx, cy, x, y } => write!(d, "Q{cx} {cy} {x} {y}"),
            Op::Close => write!(d, "Z"),
        };
    }
    d
}

fn svg(kind: ScHarnessKind, working: bool, time: f64) -> String {
    let frame = sc_harness_character_frame(kind, working, time);
    let (x, y, side) = (frame.pivot_x, frame.pivot_y, frame.viewbox_size);
    let mut svg =
        format!("<svg xmlns='http://www.w3.org/2000/svg' width='{side}' height='{side}'>");
    for cmd in frame.commands {
        let _ = match cmd {
            Cmd::PushGroup { pose: p } => write!(
                svg,
                "<g opacity='{}' transform='translate({} {}) rotate({}) scale({} {}) translate(-{x} -{y})'>",
                p.opacity,
                x + p.tx,
                y + p.ty,
                p.rot_deg,
                p.sx,
                p.sy
            ),
            Cmd::PopGroup => write!(svg, "</g>"),
            Cmd::FillRoundedRect {
                x,
                y,
                w,
                h,
                r,
                color_rgb,
            } => write!(
                svg,
                "<rect x='{x}' y='{y}' width='{w}' height='{h}' rx='{r}' fill='#{color_rgb:06x}'/>"
            ),
            Cmd::FillEllipse {
                cx,
                cy,
                rx,
                ry,
                color_rgb,
            } => write!(
                svg,
                "<ellipse cx='{cx}' cy='{cy}' rx='{rx}' ry='{ry}' fill='#{color_rgb:06x}'/>"
            ),
            Cmd::FillPath { ops, color_rgb } => {
                write!(svg, "<path d='{}' fill='#{color_rgb:06x}'/>", path(ops))
            }
            Cmd::StrokePath {
                ops,
                color_rgb,
                width,
                round_cap,
            } => write!(
                svg,
                "<path d='{}' fill='none' stroke='#{color_rgb:06x}' stroke-width='{width}' stroke-linecap='{}'/>",
                path(ops),
                if round_cap { "round" } else { "butt" }
            ),
        };
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_art_renders_distinct_idle_and_working_frames() {
        let renderer = SvgRenderer::new(std::sync::Arc::new(()));
        let still = fallback_frame(0.);
        renderer.parse_svg(still.as_bytes()).unwrap();
        assert_ne!(still, fallback_frame(0.5));
        for kind in [
            ScHarnessKind::Robot,
            ScHarnessKind::Comet,
            ScHarnessKind::Jet,
        ] {
            let render = |working, t| {
                let source = svg(kind, working, t);
                let image = renderer.render_single_frame(source.as_bytes(), 1.).unwrap();
                let bytes = image.as_bytes(0).unwrap();
                assert!(bytes.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 255));
                bytes.to_vec()
            };
            assert_ne!(render(false, 0.), render(false, 0.5));
            assert_ne!(render(false, 0.5), render(true, 0.5));
            assert_ne!(render(true, 0.), render(true, 0.5));
        }
    }
}
