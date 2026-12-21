//! Chat persona artwork and the built-in Nova proposal character.
use crate::shell::{palette, style as hig};
use gpui::{prelude::*, *};
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};
use vesper_client_scenes::{
    character::ScCharacterState as State,
    character_animator::{ScCharPartSpec, ScCharRigEvaluator, sc_char_motion_spec},
};

static RIG: LazyLock<Arc<ScCharRigEvaluator>> = LazyLock::new(|| {
    let mut parts = Vec::new();
    for (state, motion) in [
        (State::Idle, "float"),
        (State::Creating, "bounce"),
        (State::NeedsYou, "pulse"),
    ] {
        for (path, animation) in [("body", motion), ("eyes", "blink")] {
            let spec = sc_char_motion_spec(animation.into()).unwrap();
            parts.push(ScCharPartSpec {
                state,
                path: path.into(),
                duration: spec.duration,
                spec,
                origin_x: 32.,
                origin_y: 32.,
                delay: 0.,
                underlying_opacity: 1.,
            });
        }
    }
    ScCharRigEvaluator::new(parts)
});

pub fn nova(id: usize, working: bool, proposal: bool) -> impl IntoElement {
    nova_tinted(
        id,
        working,
        proposal,
        if proposal { 0x86e0b9 } else { 0x7cc5ff },
        36.,
    )
}

fn nova_tinted(
    id: usize,
    working: bool,
    proposal: bool,
    tint: u32,
    diameter: f32,
) -> impl IntoElement {
    let state = if proposal {
        State::NeedsYou
    } else if working {
        State::Creating
    } else {
        State::Idle
    };
    div().size(px(diameter)).flex_shrink_0().with_animation(
        ("nova", id),
        Animation::new(Duration::from_secs(11))
            .repeat_synced()
            .with_max_fps(20.),
        move |v, phase| {
            v.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let clock = if cx.reduce_motion() || state == State::Idle {
                            0.
                        } else {
                            f64::from(phase) * 11.
                        };
                        let pose = RIG.evaluate_frame(state, clock);
                        let body = pose[0].affine;
                        let eyes = pose[1].affine.d as f32;
                        let unit = bounds.size.width / 64.;
                        let mut part = |x: f32, y: f32, w: f32, h: f32, r: f32, color| {
                            let point = point(
                                unit * (x * body.a as f32 + body.tx as f32),
                                unit * (y * body.d as f32 + body.ty as f32),
                            );
                            window.paint_quad(
                                fill(
                                    Bounds::new(bounds.origin + point, size(unit * w, unit * h)),
                                    rgb(color),
                                )
                                .corner_radii(unit * r),
                            );
                        };

                        part(30., 7., 4., 12., 2., tint);
                        part(27., 3., 10., 10., 5., 0xffcb78);
                        part(9., 16., 46., 37., 14., tint);
                        part(4., 28., 7., 15., 3., tint);
                        part(53., 28., 7., 15., 3., tint);
                        part(14., 22., 36., 23., 9., 0x102844);
                        for x in [21., 37.] {
                            part(x, 33. - 6. * eyes, 6., 12. * eyes, 3., 0xdef5ff);
                        }
                        if proposal {
                            part(39., 39., 23., 23., 12., 0x126dd9);
                            part(44., 49., 13., 3., 1., 0xffffff);
                            part(49., 44., 3., 13., 1., 0xffffff);
                        } else {
                            part(17., 51., 10., 6., 3., tint);
                            part(37., 51., 10., 6., 3., tint);
                        }
                    },
                )
                .size_full(),
            )
        },
    )
}

use serde_json::Value;
use std::{cell::RefCell, fmt::Write as _};
use vesper_client_scenes::character::{
    ScSvgNode, resolve_persona_character_node_style, sanitize_persona_character_svg,
};

pub(super) fn badge(author: &str, persona: &Value) -> AnyElement {
    let tint = persona["color"]
        .as_str()
        .and_then(|s| s.strip_prefix('#'))
        .filter(|s| s.len() == 6)
        .and_then(|s| u32::from_str_radix(s, 16).ok())
        .unwrap_or(0x426199);
    if let Some(svg) = persona["character_svg"]
        .as_str()
        .filter(|s| s.len() <= 32768)
        && let Some(rig) = Rig::cached(svg, State::Idle, tint)
    {
        return img(rig.still.clone()).size(px(19.)).into_any_element();
    }
    div()
        .size(px(17.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(rgb(tint))
        .text_color(rgb(palette::foreground(tint)))
        .text_size(px(10.))
        .child(author.chars().next().unwrap_or('?').to_string())
        .into_any_element()
}

/// Historical avatars are still. Only the active turn runs a frame clock.
pub(super) fn avatar(id: usize, author: &str, meta: &Value, diameter: f32) -> AnyElement {
    let persona = &meta["persona"];
    if author == "Vesper" && persona.is_null() {
        return div()
            .size(px(diameter))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(palette::rgb(hig::HOVER))
            .child(gpui_component::IconName::Info)
            .into_any_element();
    }
    sized_portrait(id, author, persona, State::Idle, diameter)
}

pub(super) fn orbit_color(persona: &Value, contrast: bool) -> u32 {
    if contrast {
        return hig::BLUE;
    }
    persona["color"]
        .as_str()
        .and_then(|s| s.strip_prefix('#'))
        .filter(|s| s.len() == 6)
        .and_then(|s| u32::from_str_radix(s, 16).ok())
        .unwrap_or(hig::BLUE)
}

pub(super) fn portrait(id: usize, author: &str, persona: &Value, state: State) -> AnyElement {
    sized_portrait(id, author, persona, state, 36.)
}

pub(super) fn sized_portrait(
    id: usize,
    author: &str,
    persona: &Value,
    state: State,
    diameter: f32,
) -> AnyElement {
    let name = persona["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(author);
    let color = persona["color"]
        .as_str()
        .and_then(|s| s.strip_prefix('#'))
        .filter(|s| s.len() == 6)
        .and_then(|s| u32::from_str_radix(s, 16).ok());
    let tint = color.unwrap_or_else(|| {
        let palette = [0x225d52, 0x425c98, 0x9b3b65, 0x8353a0, 0x996435, 0x217488];
        let key = persona["id"].as_str().unwrap_or(name);
        palette[key
            .bytes()
            .fold(0usize, |n, c| n.wrapping_mul(31).wrapping_add(c as usize))
            % palette.len()]
    });
    if let Some(source) = persona["character_svg"]
        .as_str()
        .filter(|s| s.len() <= 32768)
        && let Some(rig) = Rig::cached(source, state, tint)
    {
        if state == State::Idle || !rig.moving {
            return img(rig.still.clone())
                .size(px(diameter))
                .flex_shrink_0()
                .into_any_element();
        }
        return div()
            .size(px(diameter))
            .flex_shrink_0()
            .with_animation(
                ("persona", id),
                Animation::new(Duration::from_secs(120))
                    .repeat_synced()
                    .with_max_fps(24.),
                move |v, t| {
                    let rig = rig.clone();
                    v.child(frame(move |reduce| {
                        rig.render((!reduce).then_some(f64::from(t) * 120.))
                    }))
                },
            )
            .into_any_element();
    }
    if name == "Nova" {
        return nova_tinted(
            id,
            state != State::Idle,
            state == State::NeedsYou,
            color.unwrap_or(0x7cc5ff),
            diameter,
        )
        .into_any_element();
    }
    let initials: String = name
        .split_whitespace()
        .take(2)
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    div()
        .size(px(diameter))
        .flex_shrink_0()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(tint))
        .text_color(rgb(palette::foreground(tint)))
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials)
        .into_any_element()
}

/// Render transient frames directly so an endless animation doesn't accumulate image assets.
pub(super) fn frame(draw: impl FnOnce(bool) -> String + 'static) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            if !window.content_mask().bounds.intersects(&bounds) {
                return;
            }
            let svg = draw(cx.reduce_motion());
            if let Ok(image) = cx
                .svg_renderer()
                .render_single_frame(svg.as_bytes(), window.scale_factor())
            {
                let _ =
                    window.paint_image(bounds, bounds, Default::default(), image.clone(), 0, false);
                let _ = window.drop_image(image);
            }
        },
    )
    .size_full()
}

pub(super) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

struct Rig {
    state: State,
    moving: bool,
    evaluator: Arc<ScCharRigEvaluator>,
    // Static SVG runs separated at animated nodes, in depth-first order.
    runs: Vec<(String, String, f64)>,
    tail: String,
    still: Arc<Image>,
}

impl Rig {
    fn cached(source: &str, state: State, tint: u32) -> Option<Arc<Self>> {
        type Entry = (String, State, u32, Option<Arc<Rig>>);
        thread_local! {static CACHE: RefCell<Vec<Entry>>=const {RefCell::new(Vec::new())};}
        CACHE.with_borrow_mut(|cache| {
            if let Some(hit) = cache
                .iter()
                .find(|e| e.0 == source && e.1 == state && e.2 == tint)
            {
                return hit.3.clone();
            }
            let result = Self::compile(source, state, tint).map(Arc::new);
            if cache.len() >= 32 {
                cache.remove(0);
            }
            cache.push((source.into(), state, tint, result.clone()));
            result
        })
    }

    fn compile(source: &str, state: State, tint: u32) -> Option<Self> {
        let root = sanitize_persona_character_svg(source.into(), "pc-".into()).tree?;
        let mut parts = Vec::new();
        let mut rig = Self {
            state,
            moving: false,
            evaluator: ScCharRigEvaluator::new(vec![]),
            runs: vec![],
            tail: format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='72' height='72' viewBox='0 0 64 64' color='#{tint:06x}'>"
            ),
            still: Arc::new(Image::empty()),
        };
        rig.node(&root, &mut parts);
        rig.tail.push_str("</svg>");
        rig.moving = !parts.is_empty();
        rig.evaluator = ScCharRigEvaluator::new(parts);
        rig.still = Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            rig.render(None).into_bytes(),
        ));
        Some(rig)
    }

    fn node(&mut self, node: &ScSvgNode, parts: &mut Vec<ScCharPartSpec>) {
        if let Some(s) = &node.text {
            self.tail.push_str(&escape(s));
            return;
        }
        let style = resolve_persona_character_node_style(node.attrs.clone(), self.state);
        if style.hidden {
            return;
        }
        let tag = if node.tag == "svg" {
            "g"
        } else {
            node.tag.as_str()
        };
        // Keep authored transforms on the shape and animate its parent.
        let motion = style.motion.and_then(sc_char_motion_spec);
        let animated = motion.is_some();
        if animated {
            self.tail.push_str("<g");
        }
        let mut attrs = format!("<{tag}");
        let mut opacity = 1.;
        for a in &node.attrs {
            match a.name.as_str() {
                "opacity" => opacity = a.value.parse().unwrap_or(1.),
                "width" | "height" | "viewBox" if node.tag == "svg" => continue,
                key if key.starts_with("data-") => continue,
                key => {
                    let _ = write!(attrs, " {key}=\"{}\"", escape(&a.value));
                }
            }
        }
        if let Some(spec) = motion {
            let mut pivot = style
                .transform_origin
                .as_deref()
                .unwrap_or("")
                .split_whitespace()
                .filter_map(|n| n.trim_end_matches("px").parse::<f64>().ok());
            parts.push(ScCharPartSpec {
                state: self.state,
                path: node.path.clone(),
                origin_x: pivot.next().unwrap_or(32.),
                origin_y: pivot.next().unwrap_or(32.),
                delay: style
                    .animation_delay
                    .as_deref()
                    .and_then(|s| s.trim_end_matches('s').parse().ok())
                    .unwrap_or(0.),
                duration: spec.duration
                    * style
                        .speed_multiplier
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(1.),
                underlying_opacity: opacity,
                spec,
            });
            self.runs
                .push((std::mem::take(&mut self.tail), node.path.clone(), opacity));
        } else {
            let _ = write!(attrs, " opacity='{opacity}'");
        }
        if animated {
            self.tail.push('>');
        }
        self.tail.push_str(&attrs);
        self.tail.push('>');
        for child in &node.children {
            self.node(child, parts);
        }
        let _ = write!(self.tail, "</{tag}>");
        if animated {
            self.tail.push_str("</g>");
        }
    }

    fn render(&self, time: Option<f64>) -> String {
        let poses = time
            .map(|t| self.evaluator.evaluate_frame(self.state, t))
            .unwrap_or_default();
        let mut out = String::new();
        let mut poses = poses.iter().peekable();
        for (run, path, opacity) in &self.runs {
            out.push_str(run);
            let mut alpha = *opacity;
            if let Some(p) = poses.next_if(|p| p.path == *path) {
                let m = p.affine;
                let _ = write!(
                    out,
                    " transform='matrix({} {} {} {} {} {})'",
                    m.a, m.b, m.c, m.d, m.tx, m.ty
                );
                alpha = p.opacity.unwrap_or(alpha);
            }
            let _ = write!(out, " opacity='{alpha}'");
        }
        out.push_str(&self.tail);
        out
    }
}

const FLAME: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
<g data-motion-working="bounce" data-motion-needs-you="wave" data-motion-creating="bounce" data-motion-thinking="pulse">
 <path fill="#7c59da" d="M31 60C14 60 7 50 9 37C10 31 14 25 19 22C18 28 21 29 22 30C30 23 34 14 31 4C43 9 48 19 46 29C49 27 51 24 52 20C66 45 51 60 31 60Z"/>
 <path fill="#b399ff" d="M32 57C18 57 12 46 17 36Q20 40 23 40Q36 32 36 19Q43 25 41 38Q46 37 49 33C55 46 46 57 32 57Z"/>
 <g fill="#302254"><ellipse cx="25" cy="43" rx="2.5" ry="3.6"/><ellipse cx="40" cy="43" rx="2.5" ry="3.6"/></g>
 <path fill="none" stroke="#302254" stroke-width="2" stroke-linecap="round" d="M30 47Q32 50 35 47"/>
 <circle fill="#ffd39e" cx="18" cy="47" r="2"/><circle fill="#ffd39e" cx="47" cy="47" r="2"/>
</g></svg>"##;

fn wisp_pose(status: &str) -> State {
    match status {
        "paused_user" | "stopped" => State::StaticState,
        "done" => State::Creating,
        "blocked" | "standing_blocked" => State::Thinking,
        "running_worker" | "verifying" => State::Working,
        "paused_needs_you" | "awaiting_approval" => State::NeedsYou,
        _ => State::Idle,
    }
}

pub(super) fn wisp(id: usize, svg: Option<&str>, status: &str, size: f32) -> AnyElement {
    let state = wisp_pose(status);
    sized_portrait(
        id,
        "Wisp",
        &serde_json::json!({"character_svg":svg.unwrap_or(FLAME)}),
        state,
        size,
    )
}

#[cfg(test)]
mod tests {
    use super::{RIG, Rig, State};
    #[test]
    fn wisp_activity_has_six_distinct_poses() {
        let poses = [
            "waiting_wake",
            "running_worker",
            "paused_needs_you",
            "paused_user",
            "done",
            "blocked",
        ]
        .map(super::wisp_pose);
        for (index, state) in poses.iter().enumerate() {
            assert!(!poses[..index].contains(state));
        }
    }
    #[test]
    fn wisp_flame_animates_only_when_requested() {
        for state in [State::Working, State::NeedsYou] {
            let rig = Rig::compile(super::FLAME, state, 0).unwrap();
            assert_ne!(rig.render(Some(0.)), rig.render(Some(0.38)));
            assert!(!rig.render(None).contains("matrix("));
        }
    }

    #[test]
    fn animated_layers_preserve_authored_transforms_and_state_visibility() {
        let source = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g data-motion="float" transform="translate(1 1)"><circle cx="32" cy="32" r="16" fill="currentColor"/><path data-show="coding" d="M0 0L1 2"/></g></svg>"#;
        let rig = Rig::compile(source, State::Coding, 0x123456).unwrap();
        let still = rig.render(None);
        assert!(still.contains("#123456") && still.contains("<path"));
        assert!(!still.contains("matrix("));
        let frame = rig.render(Some(0.35));
        assert_ne!(frame, rig.render(Some(0.)));
        gpui::SvgRenderer::new(std::sync::Arc::new(()))
            .parse_svg(frame.as_bytes())
            .unwrap();
        assert!(
            !Rig::compile(source, State::Idle, 0)
                .unwrap()
                .render(None)
                .contains("<path")
        );
    }

    #[test]
    fn native_character_moves_and_changes_pose_for_approvals() {
        let sample = |state, t| RIG.evaluate_frame(state, t);
        assert_ne!(sample(State::Creating, 0.), sample(State::Creating, 0.4));
        assert_ne!(sample(State::NeedsYou, 0.9), sample(State::Idle, 0.9));
        assert!(sample(State::Idle, 2.53)[1].affine.d < 0.2);
    }
}
