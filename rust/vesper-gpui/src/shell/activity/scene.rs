//! Compile the shared catalog once. Only animated SVG attributes change between frames.
use super::character::{escape, frame};
use crate::shell::style as hig;
use gpui::{Animation, AnimationExt, div, prelude::*, px};
use std::{
    cell::RefCell,
    fmt::Write as _,
    sync::Arc,
    time::{Duration, Instant},
};
use vesper_client_scenes::{
    catalog::*,
    motion::*,
    svg_path::{ScPathCommand::*, parse_svg_path},
};
use vesper_client_shell::nav::theme_tokens::{ShNavRgba, sh_nav_parse_hex_rgba};

use crate::shell::{BG, BORDER, MUTED, SURFACE, TEXT, palette};
fn scene_palette() -> ScScenePalette {
    let c = |key| sh_nav_parse_hex_rgba(format!("#{:06x}", palette::raw(key))).unwrap();
    ScScenePalette {
        accent: c(hig::BLUE),
        state_done: c(hig::GREEN),
        state_progress: c(hig::ORANGE),
        text: c(TEXT),
        text_tertiary: c(MUTED),
        surface: c(SURFACE),
        surface_raised: c(hig::RAISED),
        surface_sunken: c(BG),
        border_subtle: c(hig::LINE),
        border_strong: c(BORDER),
    }
}
fn hex(c: ShNavRgba) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (c.red * 255.).round() as u8,
        (c.green * 255.).round() as u8,
        (c.blue * 255.).round() as u8
    )
}

#[derive(Default)]
pub(super) struct Stage(RefCell<Option<(Instant, ScTransitionerState)>>);
impl Stage {
    pub(super) fn view(&self, i: usize, kind: &str, reduce: bool) -> impl IntoElement + use<> {
        let stage = div()
            .w(px(236.))
            .max_w_full()
            .h(px(100.))
            .flex_shrink_0()
            .rounded_md()
            .overflow_hidden()
            .bg(crate::shell::rgb(hig::SUNKEN));
        if reduce {
            let kind = kind.to_owned();
            return stage
                .child(frame(move |_| {
                    let mut out = STAGE.replace("#9b8cff", &hex(scene_palette().accent));
                    paint(&mut out, &kind, None, 1., 1.);
                    out.push_str("</svg>");
                    out
                }))
                .into_any_element();
        }
        let mut clock = self.0.borrow_mut();
        let (start, state) =
            clock.get_or_insert_with(|| (Instant::now(), sc_transitioner_init(kind.into(), 0.)));
        *state = sc_transitioner_request(state.clone(), kind.into(), start.elapsed().as_secs_f64());
        let start = *start;
        let state = state.clone();
        let kind = kind.to_owned();
        stage
            .with_animation(
                ("tool-scene", i),
                Animation::new(Duration::from_secs(60))
                    .repeat()
                    .with_max_fps(30.),
                move |v, _| {
                    let state = state.clone();
                    let kind = kind.clone();
                    v.child(frame(move |paused| {
                        let mut out = STAGE.replace("#9b8cff", &hex(scene_palette().accent));
                        if paused {
                            paint(&mut out, &kind, None, 1., 1.);
                        } else {
                            let f =
                                sc_transitioner_advance_frame(state, start.elapsed().as_secs_f64());
                            if let Some(old) = &f.state.previous {
                                paint(
                                    &mut out,
                                    old,
                                    Some(f.state.previous_clock),
                                    f.previous_opacity,
                                    f.previous_scale,
                                );
                            }
                            paint(
                                &mut out,
                                &f.state.current,
                                Some(f.state.current_clock),
                                f.current_opacity,
                                f.current_scale,
                            );
                        }
                        out.push_str("</svg>");
                        out
                    }))
                },
            )
            .into_any_element()
    }
}

const STAGE: &str = r#"<svg xmlns='http://www.w3.org/2000/svg' width='132' height='56' viewBox='0 0 132 56'>
<defs>
  <radialGradient id='halo'>
    <stop stop-color='#9b8cff' stop-opacity='.18'/>
    <stop offset='1' stop-color='#9b8cff' stop-opacity='0'/>
  </radialGradient>
  <pattern id='dots' width='7' height='7' patternUnits='userSpaceOnUse'>
    <circle cx='2' cy='2' r='.55' fill='#ffffff' opacity='.13'/>
  </pattern>
</defs>
<rect width='132' height='56' fill='url(#halo)'/>
<rect width='132' height='56' fill='url(#dots)'/>"#;

struct Plan {
    kind: String,
    evaluator: Arc<ScSceneMotionEvaluator>,
    template: Template,
}
#[derive(Default)]
struct Template {
    runs: Vec<(String, Attributes)>,
    tail: String,
}
struct Attributes {
    base: ScMotionPose,
    pivot: (f64, f64),
    fill: Option<ScColorToken>,
    length: f64,
}
impl Attributes {
    fn write(&self, out: &mut String, p: ScMotionPose, colors: ScScenePalette) {
        let (x, y) = self.pivot;
        let fill = p
            .fill_override
            .or_else(|| self.fill.map(|c| colors.resolve(c)))
            .map(hex)
            .unwrap_or_else(|| "none".into());
        let _ = write!(
            out,
            " fill='{fill}' opacity='{}' stroke-dashoffset='{}' transform='translate({} {}) rotate({}) scale({} {}) translate({} {})'",
            p.opacity,
            p.dash_offset * self.length,
            p.tx + x,
            p.ty + y,
            p.rot,
            p.sx,
            p.sy,
            -x,
            -y
        );
    }
}
thread_local! {static PLANS:RefCell<(u64,Arc<Vec<Plan>>)>=RefCell::new((palette::revision(),Arc::new(compile())));}
fn compile() -> Vec<Plan> {
    activity_scene_definitions()
        .into_iter()
        .map(|d| {
            let mut template = Template::default();
            let mut slots = vec![];
            for node in d.nodes {
                template.node(node, &mut slots);
            }
            Plan {
                kind: d.kind,
                evaluator: ScSceneMotionEvaluator::new(slots),
                template,
            }
        })
        .collect()
}

fn paint(out: &mut String, kind: &str, time: Option<f64>, alpha: f64, scale: f64) {
    let base = match kind {
        "writing-reply" => "writing-code",
        "image-view" => "image",
        "design-view" => "design",
        k => k,
    };
    let plans = PLANS.with_borrow_mut(|p| {
        if p.0 != palette::revision() {
            *p = (palette::revision(), Arc::new(compile()));
        }
        p.1.clone()
    });
    let colors = scene_palette();
    let Some(plan) = plans
        .iter()
        .find(|p| p.kind == base)
        .or_else(|| plans.iter().find(|p| p.kind == "thinking"))
    else {
        return;
    };
    let poses = time
        .map(|t| plan.evaluator.evaluate_frame(t, colors))
        .unwrap_or_default();
    let _ = write!(
        out,
        "<g opacity='{alpha}' transform='translate(66 28) scale({scale}) translate(-66 -28)'>"
    );
    for (i, (s, a)) in plan.template.runs.iter().enumerate() {
        out.push_str(s);
        a.write(out, poses.get(i).copied().unwrap_or(a.base), colors);
    }
    out.push_str(&plan.template.tail);
    out.push_str("</g>");
}

#[derive(Clone, Copy)]
struct Box2(f64, f64, f64, f64);
impl Box2 {
    fn span(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self(x, y, x + w, y + h)
    }
    fn union(self, b: Self) -> Self {
        Self(
            self.0.min(b.0),
            self.1.min(b.1),
            self.2.max(b.2),
            self.3.max(b.3),
        )
    }
    fn pivot(self, origin: ScTransformOrigin) -> (f64, f64) {
        use ScTransformOrigin::*;
        let mid = ((self.0 + self.2) / 2., (self.1 + self.3) / 2.);
        match origin {
            Zero => (0., 0.),
            Point { x, y } => (x, y),
            Center => mid,
            LeftCenter => (self.0, mid.1),
            CenterBottom => (mid.0, self.3),
            LeftBottom => (self.0, self.3),
        }
    }
}
fn bounds(n: &ScNode) -> Box2 {
    use ScNode::*;
    let dot = |x, y| Box2(x, y, x, y);
    let zero = dot(0., 0.);
    match *n {
        Rect {
            x,
            y,
            width,
            height,
            ..
        }
        | Viewport {
            x,
            y,
            width,
            height,
            ..
        } => Box2::span(x, y, width, height),
        Circle { cx, cy, r, .. } => Box2(cx - r, cy - r, cx + r, cy + r),
        Ellipse { cx, cy, rx, ry, .. } => Box2(cx - rx, cy - ry, cx + rx, cy + ry),
        Line { x1, y1, x2, y2, .. } => dot(x1, y1).union(dot(x2, y2)),
        Polyline { ref points, .. } | Polygon { ref points, .. } => points
            .iter()
            .map(|p| dot(p.x, p.y))
            .reduce(Box2::union)
            .unwrap_or(zero),
        Path { ref d, .. } => parse_svg_path(d.clone())
            .into_iter()
            .filter_map(|p| match p {
                MoveTo { x, y } | LineTo { x, y } | QuadTo { x, y, .. } | CubicTo { x, y, .. } => {
                    Some(dot(x, y))
                }
                Close => None,
            })
            .reduce(Box2::union)
            .unwrap_or(zero),
        Text {
            x, y, font_size, ..
        } => Box2::span(
            x - font_size * 0.5,
            y - font_size * 0.8,
            font_size,
            font_size,
        ),
        Group { ref children, .. } => children
            .iter()
            .map(bounds)
            .reduce(Box2::union)
            .unwrap_or(zero),
    }
}

// usvg uses absolute dash lengths. Estimate the arc length once for normalized paths.
fn path_length(d: &str) -> f64 {
    let mut last = (0., 0.);
    let mut len: f64 = 0.;
    for c in parse_svg_path(d.into()) {
        let (x, y) = match c {
            MoveTo { x, y } => {
                last = (x, y);
                continue;
            }
            LineTo { x, y } | QuadTo { x, y, .. } | CubicTo { x, y, .. } => (x, y),
            Close => continue,
        };
        let (a, b) = last;
        for k in 1..=12 {
            let t = k as f64 / 12.;
            let u = 1. - t;
            let next = match c {
                CubicTo {
                    c1x, c1y, c2x, c2y, ..
                } => {
                    let f = |a: f64, b: f64, c: f64, d: f64| {
                        u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
                    };
                    (f(a, c1x, c2x, x), f(b, c1y, c2y, y))
                }
                QuadTo { cx, cy, .. } => (
                    u * u * a + 2. * u * t * cx + t * t * x,
                    u * u * b + 2. * u * t * cy + t * t * y,
                ),
                _ => (x, y),
            };
            len += (next.0 - last.0).hypot(next.1 - last.1);
            last = next;
        }
    }
    len.max(1.)
}

impl Template {
    fn node(&mut self, n: ScNode, slots: &mut Vec<ScSceneAnimSlot>) {
        use ScNode::*;
        let bbox = bounds(&n);
        let mut len = 1.;
        let mut content = String::new();
        let mut nested = vec![];
        let polygon = matches!(n, Polygon { .. });
        let (open, style, end) = match n {
            Viewport {
                x,
                y,
                width,
                height,
                children,
            } => {
                let _ = write!(
                    self.tail,
                    "<svg x='{x}' y='{y}' width='{width}' height='{height}' overflow='hidden'>"
                );
                for c in children {
                    self.node(c, slots);
                }
                self.tail.push_str("</svg>");
                return;
            }
            Group { style, children } => {
                nested = children;
                ("<g".into(), style, "</g>")
            }
            Rect {
                x,
                y,
                width,
                height,
                rx,
                ry,
                style,
            } => (
                format!(
                    "<rect x='{x}' y='{y}' width='{width}' height='{height}' rx='{rx}' ry='{}'",
                    ry.unwrap_or(rx)
                ),
                style,
                "</rect>",
            ),
            Circle { cx, cy, r, style } => (
                format!("<circle cx='{cx}' cy='{cy}' r='{r}'"),
                style,
                "</circle>",
            ),
            Ellipse {
                cx,
                cy,
                rx,
                ry,
                style,
            } => (
                format!("<ellipse cx='{cx}' cy='{cy}' rx='{rx}' ry='{ry}'"),
                style,
                "</ellipse>",
            ),
            Line {
                x1,
                y1,
                x2,
                y2,
                style,
            } => {
                if style.path_length_one {
                    len = (x2 - x1).hypot(y2 - y1);
                }
                (
                    format!("<line x1='{x1}' y1='{y1}' x2='{x2}' y2='{y2}'"),
                    style,
                    "</line>",
                )
            }
            Polyline { points, style } | Polygon { points, style } => {
                let coords = points
                    .iter()
                    .map(|p| format!("{},{}", p.x, p.y))
                    .collect::<Vec<_>>()
                    .join(" ");
                if polygon {
                    (format!("<polygon points='{coords}'"), style, "</polygon>")
                } else {
                    (format!("<polyline points='{coords}'"), style, "</polyline>")
                }
            }
            Path { d, style } => {
                if style.path_length_one {
                    len = path_length(&d);
                }
                (format!("<path d='{}'", d), style, "</path>")
            }
            Text {
                x,
                y,
                string,
                font_size,
                font_weight,
                anchor,
                fill,
                mut style,
            } => {
                let anchor = match anchor {
                    ScTextAnchor::Start => "start",
                    ScTextAnchor::Middle => "middle",
                    ScTextAnchor::End => "end",
                };
                style.fill = Some(fill);
                content = escape(&string);
                (
                    format!(
                        "<text x='{x}' y='{y}' text-anchor='{anchor}' font-size='{font_size}' font-weight='{font_weight}'"
                    ),
                    style,
                    "</text>",
                )
            }
        };
        self.tail.push_str(&open);
        let _ = write!(self.tail, " fill-opacity='{}'", style.fill_opacity);
        if let Some(c) = style.stroke {
            let _ = write!(
                self.tail,
                " stroke='{}' stroke-opacity='{}' stroke-width='{}' stroke-linecap='{}' stroke-linejoin='{}'",
                hex(scene_palette().resolve(c)),
                style.stroke_opacity,
                style.stroke_width,
                format!("{:?}", style.line_cap).to_lowercase(),
                format!("{:?}", style.line_join).to_lowercase()
            );
            if let Some(ds) = style.dash_array {
                let _ = write!(
                    self.tail,
                    " stroke-dasharray='{}'",
                    ds.iter()
                        .map(|d| (d * len).to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
        }
        let t = style.base_transform;
        let base = ScMotionPose {
            tx: t.tx,
            ty: t.ty,
            rot: t.rot,
            sx: t.sx,
            sy: t.sy,
            opacity: style.opacity,
            dash_offset: style.base_dash_offset,
            blur: 0.,
            fill_override: None,
        };
        let a = Attributes {
            base,
            pivot: bbox.pivot(style.transform_origin),
            fill: style.fill,
            length: len,
        };
        if let Some(animation) = style.animation {
            slots.push(ScSceneAnimSlot {
                animation,
                base,
                base_fill_token: style.fill,
            });
            self.runs.push((std::mem::take(&mut self.tail), a));
        } else {
            a.write(&mut self.tail, base, scene_palette());
        }
        self.tail.push('>');
        self.tail.push_str(&content);
        for c in nested {
            self.node(c, slots);
        }
        self.tail.push_str(end);
    }
}

#[cfg(test)]
mod tests {
    use super::{STAGE, compile, paint};
    #[test]
    fn catalog_frames_parse_and_motion_changes_the_drawing() {
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
        let draw = |kind: &str, time: Option<f64>| {
            let mut out = String::from(STAGE);
            paint(&mut out, kind, time, 1., 1.);
            out.push_str("</svg>");
            renderer
                .parse_svg(out.as_bytes())
                .unwrap_or_else(|e| panic!("{kind} {e:?}"));
            out
        };
        let catalog: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../protocol/activity-scenes/fixtures.json"
        ))
        .unwrap();
        let plans = compile();
        let kinds = catalog["kinds"].as_array().unwrap();
        assert_eq!(kinds.len(), 71);
        for kind in kinds {
            let kind = kind.as_str().unwrap();
            let base = catalog["splitAliases"][kind].as_str().unwrap_or(kind);
            assert!(plans.iter().any(|p| p.kind == base), "{kind}");
            assert_eq!(draw(kind, None), draw(base, None), "{kind}");
        }
        for plan in plans {
            draw(&plan.kind, None);
            draw(&plan.kind, Some(0.5));
        }
        assert_eq!(draw("writing-reply", None), draw("writing-code", None));
        assert_ne!(draw("thinking", Some(0.)), draw("thinking", Some(0.37)));
    }
}
