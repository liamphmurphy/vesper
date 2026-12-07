//! The activity scene catalog: the declarative definition of every native activity scene (the
//! web's `activity-scene.tsx` and `globals.css`, plus the scenes added since), handed to the shells
//! in one call. The Mac app maps the records onto `ActivitySceneDefinition` and `SceneNode`
//! (`ActivitySceneCatalog.swift`) and paints them with its own renderer.
//!
//! The records mirror the Swift model (`ActivitySceneModel.swift`, `MotionPrimitives.swift`);
//! the scenes are built with a small DSL below that reads like the Swift they were ported from.

mod core;
mod core_more;
mod creation;
mod creation_more;
mod features;
mod features_more;
mod tools;
mod tools_more;

#[cfg(test)]
mod tests;

/// A CSS token color a scene element references (`tokens.css`, `globals.css`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScColorToken {
    Accent,
    StateDone,
    StateProgress,
    Text,
    TextTertiary,
    Surface,
    SurfaceRaised,
    SurfaceSunken,
    BorderSubtle,
    BorderStrong,
}

/// The affine components of a CSS `transform` (`translate`, `rotate`, `scale`).
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScTransform {
    pub tx: f64,
    pub ty: f64,
    pub rot: f64,
    pub sx: f64,
    pub sy: f64,
}

impl ScTransform {
    pub const IDENTITY: ScTransform = ScTransform {
        tx: 0.0,
        ty: 0.0,
        rot: 0.0,
        sx: 1.0,
        sy: 1.0,
    };
}

/// A CSS animation timing function.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum ScEasing {
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier { x1: f64, y1: f64, x2: f64, y2: f64 },
    Steps { count: i64 },
}

/// `--motion-ease: cubic-bezier(0.16, 1, 0.3, 1)` in `globals.css`.
const MOTION_EASE: ScEasing = ScEasing::CubicBezier {
    x1: 0.16,
    y1: 1.0,
    x2: 0.3,
    y2: 1.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScDirection {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScFillMode {
    None,
    Forwards,
    Backwards,
    Both,
}

/// One CSS keyframe stop (`offset` in `0...1`) setting zero or more animated channels.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScKeyframe {
    pub offset: f64,
    pub transform: Option<ScTransform>,
    pub opacity: Option<f64>,
    pub dash_offset: Option<f64>,
    pub blur: Option<f64>,
    pub fill: Option<ScColorToken>,
}

/// A CSS `@keyframes` animation binding. `keyframes` are sorted by offset.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScAnimation {
    pub name: String,
    pub duration: f64,
    pub delay: f64,
    pub easing: ScEasing,
    pub direction: ScDirection,
    pub fill_mode: ScFillMode,
    pub keyframes: Vec<ScKeyframe>,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum ScTransformOrigin {
    Zero,
    Center,
    LeftCenter,
    CenterBottom,
    LeftBottom,
    Point { x: f64, y: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScLineCap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScLineJoin {
    Miter,
    Round,
    Bevel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScTextAnchor {
    Start,
    Middle,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScPoint {
    pub x: f64,
    pub y: f64,
}

/// Visual and motion styling for one scene node (`.scene-*` CSS classes and SVG attributes).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScStyle {
    pub fill: Option<ScColorToken>,
    pub fill_opacity: f64,
    pub stroke: Option<ScColorToken>,
    pub stroke_opacity: f64,
    pub stroke_width: f64,
    pub line_cap: ScLineCap,
    pub line_join: ScLineJoin,
    pub dash_array: Option<Vec<f64>>,
    pub path_length_one: bool,
    pub opacity: f64,
    pub base_dash_offset: f64,
    pub base_transform: ScTransform,
    pub transform_origin: ScTransformOrigin,
    pub animation: Option<ScAnimation>,
}

/// One SVG node of a scene.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ScNode {
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        rx: f64,
        ry: Option<f64>,
        style: ScStyle,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
        style: ScStyle,
    },
    Ellipse {
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
        style: ScStyle,
    },
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        style: ScStyle,
    },
    Polyline {
        points: Vec<ScPoint>,
        style: ScStyle,
    },
    Polygon {
        points: Vec<ScPoint>,
        style: ScStyle,
    },
    Path {
        d: String,
        style: ScStyle,
    },
    Text {
        x: f64,
        y: f64,
        string: String,
        font_size: f64,
        font_weight: i64,
        anchor: ScTextAnchor,
        fill: ScColorToken,
        style: ScStyle,
    },
    Group {
        style: ScStyle,
        children: Vec<ScNode>,
    },
    Viewport {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        children: Vec<ScNode>,
    },
}

/// One activity scene inside `viewBox 0 0 132 56`. `kind` is the `ActivitySceneKind` raw value
/// (`writing-code`); split aliases (`writing-reply`) have no definition of their own.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScSceneDefinition {
    pub kind: String,
    pub root_animation: Option<ScAnimation>,
    pub nodes: Vec<ScNode>,
}

/// Every activity scene definition, in a fixed order: the core, creation, tools and feature
/// scenes, each in the order the Swift catalog listed them.
#[uniffi::export]
pub fn activity_scene_definitions() -> Vec<ScSceneDefinition> {
    [
        core::definitions(),
        core_more::definitions(),
        creation::definitions(),
        creation_more::definitions(),
        tools::definitions(),
        tools_more::definitions(),
        features::definitions(),
        features_more::definitions(),
    ]
    .concat()
}

// MARK: - DSL: styles

use ScColorToken as C;

impl ScStyle {
    /// `SceneStyle()`: no fill, no stroke, every other attribute at its SVG default.
    fn none() -> Self {
        ScStyle {
            fill: None,
            fill_opacity: 1.0,
            stroke: None,
            stroke_opacity: 1.0,
            stroke_width: 1.0,
            line_cap: ScLineCap::Butt,
            line_join: ScLineJoin::Miter,
            dash_array: None,
            path_length_one: false,
            opacity: 1.0,
            base_dash_offset: 0.0,
            base_transform: ScTransform::IDENTITY,
            transform_origin: ScTransformOrigin::Zero,
            animation: None,
        }
    }

    /// `SceneStyle(fill: token)`.
    fn fill(token: ScColorToken) -> Self {
        Self::none().with_fill(Some(token))
    }

    /// `SceneStyle(stroke: token, strokeWidth: width)`.
    fn stroke(token: ScColorToken, width: f64) -> Self {
        Self::none().with_stroke(token, width)
    }

    fn accent() -> Self {
        Self::fill(C::Accent)
    }

    fn done() -> Self {
        Self::fill(C::StateDone)
    }

    fn warm() -> Self {
        Self::fill(C::StateProgress)
    }

    fn muted() -> Self {
        Self::fill(C::TextTertiary)
    }

    fn paper() -> Self {
        Self::fill(C::SurfaceRaised).with_stroke(C::BorderStrong, 1.0)
    }

    fn empty() -> Self {
        Self::stroke(C::BorderStrong, 1.5)
    }

    fn line() -> Self {
        Self::stroke(C::TextTertiary, 2.0).with_line_cap(ScLineCap::Round)
    }

    fn line_accent() -> Self {
        Self::stroke(C::Accent, 2.0).with_line_cap(ScLineCap::Round)
    }

    fn line_done() -> Self {
        Self::stroke(C::StateDone, 2.0).with_line_cap(ScLineCap::Round)
    }

    fn with_fill(mut self, fill: Option<ScColorToken>) -> Self {
        self.fill = fill;
        self
    }

    fn with_fill_opacity(mut self, alpha: f64) -> Self {
        self.fill_opacity = alpha;
        self
    }

    fn with_stroke(mut self, stroke: ScColorToken, width: f64) -> Self {
        self.stroke = Some(stroke);
        self.stroke_width = width;
        self
    }

    fn with_stroke_opacity(mut self, alpha: f64) -> Self {
        self.stroke_opacity = alpha;
        self
    }

    fn with_stroke_width(mut self, width: f64) -> Self {
        self.stroke_width = width;
        self
    }

    fn with_line_cap(mut self, cap: ScLineCap) -> Self {
        self.line_cap = cap;
        self
    }

    fn with_line_join(mut self, join: ScLineJoin) -> Self {
        self.line_join = join;
        self
    }

    fn round_join(self) -> Self {
        self.with_line_join(ScLineJoin::Round)
    }

    fn with_dash(mut self, dashes: &[f64]) -> Self {
        self.dash_array = Some(dashes.to_vec());
        self
    }

    fn with_path_length_one(mut self) -> Self {
        self.path_length_one = true;
        self
    }

    fn with_opacity(mut self, opacity: f64) -> Self {
        self.opacity = opacity;
        self
    }

    fn with_base_dash_offset(mut self, offset: f64) -> Self {
        self.base_dash_offset = offset;
        self
    }

    fn with_base_transform(mut self, transform: ScTransform) -> Self {
        self.base_transform = transform;
        self
    }

    fn with_origin(mut self, origin: ScTransformOrigin) -> Self {
        self.transform_origin = origin;
        self
    }

    fn center(self) -> Self {
        self.with_origin(ScTransformOrigin::Center)
    }

    fn left_center(self) -> Self {
        self.with_origin(ScTransformOrigin::LeftCenter)
    }

    fn with_animation(mut self, animation: ScAnimation) -> Self {
        self.animation = Some(animation);
        self
    }
}

/// `SceneStyle(fill: nil, stroke: .surface, strokeWidth: w, lineCap: .round, lineJoin: .round)`,
/// the check mark drawn over a done badge.
fn check_stroke(width: f64) -> ScStyle {
    ScStyle::stroke(C::Surface, width)
        .with_line_cap(ScLineCap::Round)
        .round_join()
}

// MARK: - DSL: animations

/// Builds an `ScKeyframe` the way Swift's `MotionKeyframe.at` does: naming any transform
/// component (or calling `id`) creates the transform, identity elsewhere.
#[derive(Clone)]
struct Kf(ScKeyframe);

fn kf(offset: f64) -> Kf {
    Kf(ScKeyframe {
        offset,
        transform: None,
        opacity: None,
        dash_offset: None,
        blur: None,
        fill: None,
    })
}

impl Kf {
    fn transform(&mut self) -> &mut ScTransform {
        self.0.transform.get_or_insert(ScTransform::IDENTITY)
    }

    /// `identityTransform: true`.
    fn id(mut self) -> Self {
        self.transform();
        self
    }

    fn tx(mut self, v: f64) -> Self {
        self.transform().tx = v;
        self
    }

    fn ty(mut self, v: f64) -> Self {
        self.transform().ty = v;
        self
    }

    fn rot(mut self, v: f64) -> Self {
        self.transform().rot = v;
        self
    }

    fn sx(mut self, v: f64) -> Self {
        self.transform().sx = v;
        self
    }

    fn sy(mut self, v: f64) -> Self {
        self.transform().sy = v;
        self
    }

    fn scale(mut self, v: f64) -> Self {
        let t = self.transform();
        t.sx = v;
        t.sy = v;
        self
    }

    fn opacity(mut self, v: f64) -> Self {
        self.0.opacity = Some(v);
        self
    }

    fn dash(mut self, v: f64) -> Self {
        self.0.dash_offset = Some(v);
        self
    }

    fn blur(mut self, v: f64) -> Self {
        self.0.blur = Some(v);
        self
    }

    fn fill(mut self, v: ScColorToken) -> Self {
        self.0.fill = Some(v);
        self
    }
}

/// `MotionAnimation(name:duration:easing:keyframes:)` with no delay, `normal` direction and no
/// fill mode; the modifiers below set the rest.
fn anim(name: &str, duration: f64, easing: ScEasing, keys: Vec<Kf>) -> ScAnimation {
    let mut keyframes: Vec<ScKeyframe> = keys.into_iter().map(|k| k.0).collect();
    // Stable, as Swift's `sorted(by:)`.
    keyframes.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    ScAnimation {
        name: name.to_string(),
        duration,
        delay: 0.0,
        easing,
        direction: ScDirection::Normal,
        fill_mode: ScFillMode::None,
        keyframes,
    }
}

impl ScAnimation {
    fn delayed(mut self, seconds: f64) -> Self {
        self.delay = seconds;
        self
    }

    fn with_duration(mut self, seconds: f64) -> Self {
        self.duration = seconds;
        self
    }

    fn alternate(self) -> Self {
        self.direction(ScDirection::Alternate)
    }

    fn direction(mut self, direction: ScDirection) -> Self {
        self.direction = direction;
        self
    }

    /// `fillMode: .both`.
    fn both(mut self) -> Self {
        self.fill_mode = ScFillMode::Both;
        self
    }
}

/// The 4.8s story every newer scene plays (`storyAnim`): ease-out unless given, filling both ways.
fn story(name: &str, keys: Vec<Kf>) -> ScAnimation {
    story_e(name, ScEasing::EaseOut, keys)
}

fn story_e(name: &str, easing: ScEasing, keys: Vec<Kf>) -> ScAnimation {
    anim(name, 4.8, easing, keys).both()
}

use ScEasing as E;

// MARK: - Shared animations (globals.css)

fn scene_link() -> ScAnimation {
    anim(
        "scene-link",
        4.0,
        E::EaseInOut,
        vec![
            kf(0.0).dash(1.0),
            kf(0.25).opacity(1.0).dash(0.0),
            kf(0.8).opacity(1.0).dash(0.0),
            kf(1.0).opacity(0.0).dash(0.0),
        ],
    )
    .both()
}

fn scene_node() -> ScAnimation {
    anim("scene-node", 2.4, E::EaseInOut, vec![kf(0.5).scale(1.25)])
}

fn scene_plug() -> ScAnimation {
    anim(
        "scene-plug",
        2.4,
        E::EaseInOut,
        vec![kf(0.0).tx(0.0), kf(0.5).tx(14.0), kf(1.0).tx(0.0)],
    )
}

fn scene_caret() -> ScAnimation {
    anim(
        "scene-caret",
        0.8,
        E::Steps { count: 1 },
        vec![kf(0.5).opacity(0.0)],
    )
}

fn scene_spin() -> ScAnimation {
    anim("scene-spin", 4.0, E::Linear, vec![kf(1.0).rot(360.0)])
}

// MARK: - DSL: nodes

fn rect(x: f64, y: f64, width: f64, height: f64, rx: f64, style: ScStyle) -> ScNode {
    ScNode::Rect {
        x,
        y,
        width,
        height,
        rx,
        ry: None,
        style,
    }
}

fn circle(cx: f64, cy: f64, r: f64, style: ScStyle) -> ScNode {
    ScNode::Circle { cx, cy, r, style }
}

fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64, style: ScStyle) -> ScNode {
    ScNode::Ellipse {
        cx,
        cy,
        rx,
        ry,
        style,
    }
}

fn path(d: impl Into<String>, style: ScStyle) -> ScNode {
    ScNode::Path { d: d.into(), style }
}

/// A bold, centered label (every scene label is `fontWeight: 700, anchor: .middle`).
fn text(x: f64, y: f64, string: &str, font_size: f64, fill: ScColorToken) -> ScNode {
    ScNode::Text {
        x,
        y,
        string: string.to_string(),
        font_size,
        font_weight: 700,
        anchor: ScTextAnchor::Middle,
        fill,
        style: ScStyle::none(),
    }
}

fn group(style: ScStyle, children: Vec<ScNode>) -> ScNode {
    ScNode::Group { style, children }
}

/// `.group(children:)`: a group with no style of its own.
fn plain_group(children: Vec<ScNode>) -> ScNode {
    group(ScStyle::none(), children)
}

/// A group that plays `animation` (`SceneStyle.none.withAnimation`).
fn anim_group(animation: ScAnimation, children: Vec<ScNode>) -> ScNode {
    group(ScStyle::none().with_animation(animation), children)
}

/// A center-origin group that plays `animation`.
fn center_group(animation: ScAnimation, children: Vec<ScNode>) -> ScNode {
    group(ScStyle::none().center().with_animation(animation), children)
}

fn viewport(x: f64, y: f64, width: f64, height: f64, children: Vec<ScNode>) -> ScNode {
    ScNode::Viewport {
        x,
        y,
        width,
        height,
        children,
    }
}

fn scene(kind: &str, nodes: Vec<ScNode>) -> ScSceneDefinition {
    ScSceneDefinition {
        kind: kind.to_string(),
        root_animation: None,
        nodes,
    }
}

// MARK: - Shared SVG geometry (activity-scene.tsx)

fn badge_check(x: f64, y: f64) -> ScNode {
    path(
        format!("M{} {}l1.7 1.7 3.2-3.4", fmt(x - 2.4), fmt(y)),
        check_stroke(1.6),
    )
}

fn done_badge(x: f64, y: f64) -> Vec<ScNode> {
    vec![circle(x, y, 5.5, ScStyle::done()), badge_check(x, y)]
}

fn sparkle_path(x: f64, y: f64, s: f64) -> String {
    let a = fmt(s * 0.25);
    let b = fmt(s * 0.75);
    let na = fmt(-s * 0.25);
    let nb = fmt(-s * 0.75);
    format!(
        "M{} {}l{a} {b}l{b} {a}l{nb} {a}l{na} {b}l{na} {nb}l{nb} {na}l{b} {na}z",
        fmt(x),
        fmt(y - s)
    )
}

fn folder_nodes(x: f64) -> Vec<ScNode> {
    vec![
        rect(x + 2.0, 15.0, 12.0, 7.0, 1.5, ScStyle::paper()),
        rect(x, 19.0, 30.0, 25.0, 2.5, ScStyle::paper()),
        path(
            format!(
                "M{} 28H{} M{} 35H{}",
                fmt(x + 6.0),
                fmt(x + 22.0),
                fmt(x + 6.0),
                fmt(x + 16.0)
            ),
            ScStyle::line().with_stroke_width(1.5),
        ),
    ]
}

fn shelf_tile(x: f64, y: f64, thumb: Vec<ScNode>) -> Vec<ScNode> {
    let mut out = vec![rect(x, y, 22.0, 19.0, 2.0, ScStyle::paper())];
    out.extend(thumb);
    out
}

/// A path coordinate as the scenes write it: whole numbers bare (`-0` as `0`), others in C's
/// `%.6g` with trailing zeros dropped, exactly as the Swift catalog's `fmt` printed them.
fn fmt(v: f64) -> String {
    if v == v.round() {
        format!("{}", v as i64)
    } else {
        format_g6(v)
    }
}

/// C's `printf("%.6g", v)` for a finite `v` (which already drops trailing fraction zeros).
fn format_g6(v: f64) -> String {
    const PRECISION: i32 = 6;
    let sci = format!("{:.*e}", (PRECISION - 1) as usize, v);
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..PRECISION).contains(&exp) {
        let mantissa = strip_fraction_zeros(mantissa.to_string());
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", exp.abs())
    } else {
        strip_fraction_zeros(format!("{:.*}", (PRECISION - 1 - exp) as usize, v))
    }
}

fn strip_fraction_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}
