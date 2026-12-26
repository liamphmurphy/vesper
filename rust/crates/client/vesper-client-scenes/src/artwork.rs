//! The activity artwork: one small vector scene per tool kind on a 144x72 stage, each with
//! looping tracks that move parts of the drawing. The desktop rasterizes [`artwork_svg`]; the
//! phone paints [`sc_artwork_frame`]'s draw commands natively. Both walk the same parsed tree and
//! the same track poses, so a scene can't look or move differently on one client.
//!
//! The catalog (`artwork.json`) maps a kind to `art`, an SVG fragment of `g`, `path`, `circle` and
//! `rect` elements colored with `var(--ink)` names, and `tracks`. Every `<g @>` is a slot driven
//! by the next track in document order; its pivot is local to that group, so the drawing stays
//! intact when still.
use crate::svg_path::{self, ScPathCommand};
use serde::Deserialize;
use std::{collections::HashMap, fmt::Write as _, sync::LazyLock};

pub const STAGE_WIDTH: f64 = 144.;
pub const STAGE_HEIGHT: f64 = 72.;

/// A palette role an artwork shape is filled or stroked with. Each names one shared palette
/// token ([`sc_artwork_ink_token`]), so the art follows the person's palette on every client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ScArtInk {
    Accent,
    Selected,
    Mint,
    Rose,
    Gold,
    Sky,
    Line,
    Well,
    Ink,
    Face,
    Faint,
}

impl ScArtInk {
    pub const ALL: [ScArtInk; 11] = [
        Self::Accent,
        Self::Selected,
        Self::Mint,
        Self::Rose,
        Self::Gold,
        Self::Sky,
        Self::Line,
        Self::Well,
        Self::Ink,
        Self::Face,
        Self::Faint,
    ];

    fn from_var(name: &str) -> Option<Self> {
        Some(match name {
            "a" => Self::Accent,
            "b" => Self::Selected,
            "mint" => Self::Mint,
            "rose" => Self::Rose,
            "gold" => Self::Gold,
            "sky" => Self::Sky,
            "line" => Self::Line,
            "well" => Self::Well,
            "ink" => Self::Ink,
            "face" => Self::Face,
            "faint" => Self::Faint,
            _ => return None,
        })
    }

    pub fn token(self) -> &'static str {
        match self {
            Self::Accent => "accent",
            Self::Selected => "selected",
            Self::Mint => "state-done",
            Self::Rose => "viz-7",
            Self::Gold => "state-human",
            Self::Sky => "brand-violet",
            Self::Line => "text-secondary",
            Self::Well => "bg",
            Self::Ink => "text",
            Self::Face => "surface-raised",
            Self::Faint => "border",
        }
    }
}

/// The shared palette token (`accent`, `state-done`, …) an ink paints with.
#[uniffi::export]
pub fn sc_artwork_ink_token(ink: ScArtInk) -> String {
    ink.token().into()
}

/// A 2D affine matrix in SVG/CoreGraphics order: `x' = a·x + c·y + tx`, `y' = b·x + d·y + ty`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScArtAffine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl ScArtAffine {
    const IDENTITY: Self = Self::translate(0., 0.);

    const fn translate(x: f64, y: f64) -> Self {
        Self {
            a: 1.,
            b: 0.,
            c: 0.,
            d: 1.,
            tx: x,
            ty: y,
        }
    }
    fn scale(sx: f64, sy: f64) -> Self {
        Self {
            a: sx,
            d: sy,
            ..Self::IDENTITY
        }
    }
    fn rotate(degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            tx: 0.,
            ty: 0.,
        }
    }
    /// `self` then `next`, as SVG reads `transform="self next"`.
    fn then(self, next: Self) -> Self {
        Self {
            a: self.a * next.a + self.c * next.b,
            b: self.b * next.a + self.d * next.b,
            c: self.a * next.c + self.c * next.d,
            d: self.b * next.c + self.d * next.d,
            tx: self.a * next.tx + self.c * next.ty + self.tx,
            ty: self.b * next.tx + self.d * next.ty + self.ty,
        }
    }
    fn about(center: [f64; 2], inner: Self) -> Self {
        Self::translate(center[0], center[1])
            .then(inner)
            .then(Self::translate(-center[0], -center[1]))
    }
}

/// One step of an artwork frame. Groups nest: a shell saves its state on `PushGroup`, concats
/// `transform`, multiplies group `opacity` (composited as a layer, not per shape) and restores on
/// `PopGroup`. Strokes use round caps and joins. `None` means no fill or no stroke.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ScArtDrawCmd {
    PushGroup {
        transform: ScArtAffine,
        opacity: f64,
    },
    PopGroup,
    Path {
        commands: Vec<ScPathCommand>,
        paint: ScArtPaint,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
        paint: ScArtPaint,
    },
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        radius: f64,
        paint: ScArtPaint,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScArtPaint {
    pub fill: Option<ScArtInk>,
    pub stroke: Option<ScArtInk>,
    pub stroke_width: f64,
}

/// A scene evaluated at one moment, in stage coordinates (`width` x `height`, Y down).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScArtFrame {
    pub width: f64,
    pub height: f64,
    pub commands: Vec<ScArtDrawCmd>,
}

/// One layer of a stage: a scene at its own clock, faded and scaled about the stage center
/// (the transitioner crossfades the outgoing scene under the incoming one).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScArtLayer {
    pub kind: String,
    /// Seconds into the scene's loop, or `None` for the still drawing (Reduce Motion, paused).
    pub clock: Option<f64>,
    pub opacity: f64,
    pub scale: f64,
}

/// Whether `kind` has an illustration. Generic work (`thinking`) and unknown tools have a text
/// status but no art, so callers leave the portrait slot empty.
#[uniffi::export]
pub fn sc_artwork_has_scene(kind: String) -> bool {
    SCENES.contains_key(kind.as_str())
}

/// Every layer of a stage frame as draw commands, bottom first; unknown kinds are skipped.
#[uniffi::export]
pub fn sc_artwork_frame(layers: Vec<ScArtLayer>) -> ScArtFrame {
    let mut commands = Vec::new();
    for layer in &layers {
        if let Some(scene) = SCENES.get(layer.kind.as_str()) {
            scene.draw(layer, &mut Commands(&mut commands));
        }
    }
    ScArtFrame {
        width: STAGE_WIDTH,
        height: STAGE_HEIGHT,
        commands,
    }
}

/// The same frame as a standalone SVG document, inks resolved by `color` to `0xRRGGBB`.
pub fn artwork_svg(layers: &[ScArtLayer], color: impl Fn(ScArtInk) -> u32) -> String {
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{STAGE_WIDTH}" height="{STAGE_HEIGHT}" viewBox="0 0 {STAGE_WIDTH} {STAGE_HEIGHT}" stroke-linecap="round" stroke-linejoin="round">"#
    );
    let mut sink = Svg {
        out: &mut out,
        color: &color,
    };
    for layer in layers {
        if let Some(scene) = SCENES.get(layer.kind.as_str()) {
            scene.draw(layer, &mut sink);
        }
    }
    out.push_str("</svg>");
    out
}

/// The kinds the catalog draws, for tests and previews.
pub fn artwork_kinds() -> impl Iterator<Item = &'static str> {
    SCENES.keys().map(String::as_str)
}

static SCENES: LazyLock<HashMap<String, Scene>> = LazyLock::new(|| {
    let raw: HashMap<String, RawScene> =
        serde_json::from_str(include_str!("artwork.json")).expect("bundled activity artwork");
    raw.into_iter()
        .map(|(kind, raw)| {
            let scene = Scene::parse(&raw).unwrap_or_else(|e| panic!("artwork {kind}: {e}"));
            (kind, scene)
        })
        .collect()
});

#[derive(Deserialize)]
struct RawScene {
    art: String,
    tracks: Vec<Track>,
}

#[derive(Deserialize)]
struct Track {
    kind: String,
    center: [f64; 2],
    #[serde(default)]
    delay: f64,
    #[serde(default)]
    dx: f64,
}

struct Scene {
    nodes: Vec<Node>,
    tracks: Vec<Track>,
}

enum Node {
    Group {
        transform: Option<ScArtAffine>,
        /// Index into the scene's tracks for a `<g @>` slot.
        track: Option<usize>,
        children: Vec<Node>,
    },
    Path {
        d: String,
        commands: Vec<ScPathCommand>,
        paint: ScArtPaint,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
        paint: ScArtPaint,
    },
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        radius: f64,
        paint: ScArtPaint,
    },
}

trait Sink {
    fn push(&mut self, transform: ScArtAffine, opacity: f64);
    fn pop(&mut self);
    fn shape(&mut self, node: &Node);
}

struct Commands<'a>(&'a mut Vec<ScArtDrawCmd>);
impl Sink for Commands<'_> {
    fn push(&mut self, transform: ScArtAffine, opacity: f64) {
        self.0.push(ScArtDrawCmd::PushGroup { transform, opacity });
    }
    fn pop(&mut self) {
        self.0.push(ScArtDrawCmd::PopGroup);
    }
    fn shape(&mut self, node: &Node) {
        self.0.push(match node {
            Node::Path {
                commands, paint, ..
            } => ScArtDrawCmd::Path {
                commands: commands.clone(),
                paint: *paint,
            },
            &Node::Circle { cx, cy, r, paint } => ScArtDrawCmd::Circle { cx, cy, r, paint },
            &Node::Rect {
                x,
                y,
                width,
                height,
                radius,
                paint,
            } => ScArtDrawCmd::Rect {
                x,
                y,
                width,
                height,
                radius,
                paint,
            },
            Node::Group { .. } => return,
        });
    }
}

struct Svg<'a, F> {
    out: &'a mut String,
    color: &'a F,
}
impl<F: Fn(ScArtInk) -> u32> Svg<'_, F> {
    fn paint(&mut self, paint: &ScArtPaint) {
        let ink = |ink: Option<ScArtInk>| match ink {
            Some(ink) => format!("#{:06x}", (self.color)(ink) & 0xff_ffff),
            None => "none".into(),
        };
        let (fill, stroke) = (ink(paint.fill), ink(paint.stroke));
        let _ = write!(
            self.out,
            r#" fill="{fill}" stroke="{stroke}" stroke-width="{}"/>"#,
            paint.stroke_width
        );
    }
}
impl<F: Fn(ScArtInk) -> u32> Sink for Svg<'_, F> {
    fn push(&mut self, m: ScArtAffine, opacity: f64) {
        let _ = write!(
            self.out,
            r#"<g opacity="{opacity:.3}" transform="matrix({:.4} {:.4} {:.4} {:.4} {:.3} {:.3})">"#,
            m.a, m.b, m.c, m.d, m.tx, m.ty
        );
    }
    fn pop(&mut self) {
        self.out.push_str("</g>");
    }
    fn shape(&mut self, node: &Node) {
        match node {
            Node::Path { d, paint, .. } => {
                let _ = write!(self.out, r#"<path d="{d}""#);
                self.paint(paint);
            }
            Node::Circle { cx, cy, r, paint } => {
                let _ = write!(self.out, r#"<circle cx="{cx}" cy="{cy}" r="{r}""#);
                self.paint(paint);
            }
            Node::Rect {
                x,
                y,
                width,
                height,
                radius,
                paint,
            } => {
                let _ = write!(
                    self.out,
                    r#"<rect x="{x}" y="{y}" width="{width}" height="{height}" rx="{radius}""#
                );
                self.paint(paint);
            }
            Node::Group { .. } => {}
        }
    }
}

impl Scene {
    fn draw(&self, layer: &ScArtLayer, sink: &mut impl Sink) {
        let center = [STAGE_WIDTH / 2., STAGE_HEIGHT / 2.];
        let scale = layer.scale;
        sink.push(
            ScArtAffine::about(center, ScArtAffine::scale(scale, scale)),
            layer.opacity,
        );
        self.walk(&self.nodes, layer.clock, sink);
        sink.pop();
    }

    fn walk(&self, nodes: &[Node], clock: Option<f64>, sink: &mut impl Sink) {
        for node in nodes {
            let Node::Group {
                transform,
                track,
                children,
            } = node
            else {
                sink.shape(node);
                continue;
            };
            let (transform, opacity) = match (track, clock) {
                (Some(i), Some(t)) => self.tracks[*i].pose(t),
                _ => (transform.unwrap_or(ScArtAffine::IDENTITY), 1.),
            };
            sink.push(transform, opacity);
            self.walk(children, clock, sink);
            sink.pop();
        }
    }

    fn parse(raw: &RawScene) -> Result<Self, String> {
        let mut parser = Parser {
            src: &raw.art,
            slots: 0,
        };
        let nodes = parser.nodes(false)?;
        if parser.slots != raw.tracks.len() {
            return Err(format!(
                "{} slots for {} tracks",
                parser.slots,
                raw.tracks.len()
            ));
        }
        for track in &raw.tracks {
            if track.duration().is_none() {
                return Err(format!("unknown track kind {}", track.kind));
            }
        }
        Ok(Self {
            nodes,
            tracks: raw
                .tracks
                .iter()
                .map(|t| Track {
                    kind: t.kind.clone(),
                    center: t.center,
                    delay: t.delay,
                    dx: t.dx,
                })
                .collect(),
        })
    }
}

/// A reader for the catalog's SVG subset: double-quoted attributes, self-closing shapes, nested
/// groups and the `@` slot. Anything else is an authoring error caught at load by the tests.
struct Parser<'a> {
    src: &'a str,
    slots: usize,
}

impl Parser<'_> {
    fn nodes(&mut self, in_group: bool) -> Result<Vec<Node>, String> {
        let mut nodes = Vec::new();
        loop {
            self.src = self.src.trim_start();
            if self.src.is_empty() {
                return if in_group {
                    Err("unclosed <g>".into())
                } else {
                    Ok(nodes)
                };
            }
            if let Some(rest) = self.src.strip_prefix("</g>") {
                self.src = rest;
                return if in_group {
                    Ok(nodes)
                } else {
                    Err("stray </g>".into())
                };
            }
            let open = self
                .src
                .strip_prefix('<')
                .ok_or_else(|| format!("expected a tag at {:.20}", self.src))?;
            let end = open.find('>').ok_or("unterminated tag")?;
            let (tag, rest) = (&open[..end], &open[end + 1..]);
            self.src = rest;
            let (name, body) = tag.split_once(' ').unwrap_or((tag, ""));
            let self_closing = body.trim_end().ends_with('/') || name.ends_with('/');
            let attrs = Attrs::parse(body.trim_end().trim_end_matches('/'))?;
            nodes.push(match name.trim_end_matches('/') {
                "g" => {
                    let track = attrs.slot.then(|| {
                        self.slots += 1;
                        self.slots - 1
                    });
                    let transform = attrs.get("transform").map(transform).transpose()?;
                    let children = if self_closing {
                        Vec::new()
                    } else {
                        self.nodes(true)?
                    };
                    Node::Group {
                        transform,
                        track,
                        children,
                    }
                }
                shape => {
                    if !self_closing {
                        return Err(format!("<{shape}> must be self-closing"));
                    }
                    let paint = attrs.paint()?;
                    match shape {
                        "path" => {
                            let d = attrs.get("d").ok_or("path without d")?.to_owned();
                            Node::Path {
                                commands: svg_path::parse(&d),
                                d,
                                paint,
                            }
                        }
                        "circle" => Node::Circle {
                            cx: attrs.num("cx")?,
                            cy: attrs.num("cy")?,
                            r: attrs.num("r")?,
                            paint,
                        },
                        "rect" => Node::Rect {
                            x: attrs.num("x")?,
                            y: attrs.num("y")?,
                            width: attrs.num("width")?,
                            height: attrs.num("height")?,
                            radius: attrs.num("rx").unwrap_or(0.),
                            paint,
                        },
                        other => return Err(format!("unsupported <{other}>")),
                    }
                }
            });
        }
    }
}

struct Attrs<'a> {
    pairs: Vec<(&'a str, &'a str)>,
    slot: bool,
}

impl<'a> Attrs<'a> {
    fn parse(mut body: &'a str) -> Result<Self, String> {
        let mut attrs = Attrs {
            pairs: Vec::new(),
            slot: false,
        };
        loop {
            body = body.trim_start();
            if body.is_empty() {
                return Ok(attrs);
            }
            if let Some(rest) = body.strip_prefix('@') {
                attrs.slot = true;
                body = rest;
                continue;
            }
            let (name, rest) = body.split_once("=\"").ok_or("malformed attribute")?;
            let (value, rest) = rest.split_once('"').ok_or("unterminated attribute")?;
            attrs.pairs.push((name.trim(), value));
            body = rest;
        }
    }
    fn get(&self, name: &str) -> Option<&'a str> {
        self.pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    }
    fn num(&self, name: &str) -> Result<f64, String> {
        let value = self.get(name).ok_or_else(|| format!("missing {name}"))?;
        value.parse().map_err(|_| format!("{name}={value}"))
    }
    fn ink(&self, name: &str) -> Result<Option<ScArtInk>, String> {
        match self.get(name) {
            None | Some("none") => Ok(None),
            Some(value) => value
                .strip_prefix("var(--")
                .and_then(|v| v.strip_suffix(')'))
                .and_then(ScArtInk::from_var)
                .map(Some)
                .ok_or_else(|| format!("{name}={value}")),
        }
    }
    fn paint(&self) -> Result<ScArtPaint, String> {
        Ok(ScArtPaint {
            fill: self.ink("fill")?,
            stroke: self.ink("stroke")?,
            stroke_width: self.num("stroke-width").unwrap_or(1.),
        })
    }
}

/// `translate(x y)`, `scale(s)` / `scale(sx sy)` and `rotate(deg)` in any order.
fn transform(src: &str) -> Result<ScArtAffine, String> {
    let mut m = ScArtAffine::IDENTITY;
    for part in src.split(')') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, args) = part.split_once('(').ok_or_else(|| src.to_string())?;
        let args: Vec<f64> = args
            .split([' ', ','])
            .filter(|a| !a.is_empty())
            .map(|a| a.parse().map_err(|_| src.to_string()))
            .collect::<Result<_, _>>()?;
        m = m.then(match (name.trim(), args.as_slice()) {
            ("translate", [x, y]) => ScArtAffine::translate(*x, *y),
            ("translate", [x]) => ScArtAffine::translate(*x, 0.),
            ("scale", [s]) => ScArtAffine::scale(*s, *s),
            ("scale", [sx, sy]) => ScArtAffine::scale(*sx, *sy),
            ("rotate", [deg]) => ScArtAffine::rotate(*deg),
            _ => return Err(format!("unsupported transform {src}")),
        });
    }
    Ok(m)
}

// Interpolate only the properties keyed by the artist. Consecutive equal values hold the pose
// without tying animation speed to the display rate.
fn sample(phase: f64, keys: &[(f64, f64)]) -> f64 {
    for pair in keys.windows(2) {
        let [(t0, v0), (t1, v1)] = [pair[0], pair[1]];
        if phase <= t1 {
            let x = ((phase - t0) / (t1 - t0)).clamp(0., 1.);
            return v0 + (v1 - v0) * x * x * (3. - 2. * x);
        }
    }
    keys.last().map_or(0., |k| k.1)
}

impl Track {
    fn duration(&self) -> Option<f64> {
        Some(match self.kind.as_str() {
            "orbit" => 9.,
            "slide" => 3.,
            "select" => 4.5,
            "search" | "float" => 4.,
            "level" => 2.1,
            "drop" => 3.1,
            "glow" => 2.6,
            "up" | "read" | "drift" | "write" | "tilt" | "bar" | "nudge" | "wide" | "cell"
            | "twinkle" | "ink" => 3.5,
            _ => return None,
        })
    }

    /// The group's transform about its center and its opacity, `seconds` into the loop.
    fn pose(&self, seconds: f64) -> (ScArtAffine, f64) {
        let duration = self.duration().unwrap_or(3.5);
        let seconds = if seconds.is_finite() { seconds } else { 0. };
        let t = ((seconds - self.delay) / duration).rem_euclid(1.) * 100.;
        let key = |keys: &[(f64, f64)]| sample(t, keys);
        let pulse = |start, end| key(&[(0., 0.), (start, 1.), (end, 1.), (100., 0.)]);
        let (mut x, mut y, mut angle, mut sx, mut sy, mut opacity) = (0., 0., 0., 1., 1., 1.);
        match self.kind.as_str() {
            "orbit" => angle = t * 3.6,
            "slide" => {
                x = self.dx * key(&[(13., 0.), (83., 1.)]);
                opacity = key(&[(13., 0.), (23., 1.), (69., 1.), (83., 0.)]);
            }
            "up" => y = key(&[(0., 0.), (42., -7.), (55., -7.), (78., 0.)]),
            "select" => {
                y = key(&[
                    (20., 0.),
                    (33., 16.),
                    (46., 16.),
                    (60., 32.),
                    (70., 32.),
                    (82., 16.),
                    (100., 0.),
                ])
            }
            "read" => {
                y = key(&[
                    (22., 0.),
                    (42., 6.),
                    (58., 6.),
                    (69., 12.),
                    (80., 12.),
                    (100., 0.),
                ])
            }
            "search" => {
                x = key(&[(12., -5.), (40., 5.), (70., 1.), (100., -5.)]);
                y = key(&[(12., -2.), (40., 0.), (70., 4.), (100., -2.)])
            }
            "float" => y = -3. * pulse(50., 50.),
            "drift" => {
                x = -7. * pulse(45., 68.);
                y = key(&[(0., 0.), (45., -4.), (68., -3.), (100., 0.)]);
                sx = key(&[(45., 1.), (68., 0.94), (100., 1.)]);
                sy = sx
            }
            "write" => {
                x = key(&[
                    (0., -4.),
                    (20., 0.),
                    (34., 2.),
                    (49., 5.),
                    (61., 9.),
                    (80., 2.),
                    (100., -4.),
                ]);
                y = key(&[
                    (0., 1.),
                    (20., -3.),
                    (34., 0.),
                    (49., -2.),
                    (61., 0.),
                    (80., -4.),
                    (100., 1.),
                ])
            }
            "level" => sy = key(&[(0., 0.5), (45., 1.), (90., 0.5)]),
            "drop" => y = -5. + 6. * pulse(45., 70.),
            "tilt" => angle = 9. * pulse(45., 60.),
            "bar" => sy = 1. - 0.35 * pulse(50., 50.),
            "nudge" => x = 4. * pulse(40., 62.),
            "glow" => opacity = 0.5 + 0.5 * pulse(42., 68.),
            "wide" => x = 42. * pulse(50., 65.),
            "cell" => {
                x = 18. * pulse(40., 65.);
                y = key(&[(40., 0.), (65., 11.), (100., 0.)])
            }
            "twinkle" => {
                let a = pulse(48., 48.);
                sx = 0.68 + 0.44 * a;
                sy = sx;
                angle = 15. * a;
                opacity = 0.58 + 0.42 * a;
            }
            "ink" => sx = 1. - 0.4 * pulse(50., 50.),
            _ => {}
        }
        let [cx, cy] = self.center;
        let m = ScArtAffine::translate(cx + x, cy + y)
            .then(ScArtAffine::rotate(angle))
            .then(ScArtAffine::scale(sx, sy))
            .then(ScArtAffine::translate(-cx, -cy));
        (m, opacity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn layer(kind: &str, clock: Option<f64>) -> Vec<ScArtLayer> {
        vec![ScArtLayer {
            kind: kind.into(),
            clock,
            opacity: 1.,
            scale: 1.,
        }]
    }

    fn fixture_kinds() -> Vec<String> {
        let catalog: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../protocol/activity-scenes/fixtures.json"
        ))
        .unwrap();
        catalog["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn every_shared_kind_but_generic_work_has_distinct_moving_art() {
        let kinds = fixture_kinds();
        assert_eq!(kinds.len(), 69);
        let mut seen = HashSet::new();
        for kind in &kinds {
            if kind == "thinking" {
                assert!(!sc_artwork_has_scene(kind.clone()));
                continue;
            }
            assert!(sc_artwork_has_scene(kind.clone()), "{kind}");
            let still = sc_artwork_frame(layer(kind, None));
            assert!(
                seen.insert(format!("{:?}", still.commands)),
                "duplicate {kind}"
            );
            assert_ne!(
                sc_artwork_frame(layer(kind, Some(0.))),
                sc_artwork_frame(layer(kind, Some(1.55))),
                "{kind} never moves"
            );
        }
        assert_eq!(seen.len(), SCENES.len());
        assert_eq!(artwork_kinds().count(), SCENES.len());
    }

    #[test]
    fn commands_balance_and_every_ink_names_a_palette_token() {
        let tokens: HashSet<_> = ScArtInk::ALL.iter().map(|i| i.token()).collect();
        assert_eq!(tokens.len(), ScArtInk::ALL.len());
        for kind in artwork_kinds() {
            let frame = sc_artwork_frame(layer(kind, Some(2.)));
            let mut depth = 0i32;
            for cmd in &frame.commands {
                match cmd {
                    ScArtDrawCmd::PushGroup { opacity, .. } => {
                        assert!((0. ..=1.).contains(opacity), "{kind}");
                        depth += 1
                    }
                    ScArtDrawCmd::PopGroup => depth -= 1,
                    ScArtDrawCmd::Path { commands, .. } => assert!(!commands.is_empty(), "{kind}"),
                    _ => {}
                }
                assert!(depth >= 0, "{kind}");
            }
            assert_eq!(depth, 0, "{kind}");
        }
    }

    #[test]
    fn svg_and_commands_describe_the_same_drawing() {
        for kind in artwork_kinds() {
            let layers = layer(kind, Some(0.8));
            let svg = artwork_svg(&layers, |_| 0x123456);
            let frame = sc_artwork_frame(layers);
            let count =
                |f: fn(&ScArtDrawCmd) -> bool| frame.commands.iter().filter(|c| f(c)).count();
            assert_eq!(
                svg.matches("<g ").count(),
                count(|c| matches!(c, ScArtDrawCmd::PushGroup { .. }))
            );
            assert_eq!(
                svg.matches("<path ").count(),
                count(|c| matches!(c, ScArtDrawCmd::Path { .. }))
            );
            assert_eq!(
                svg.matches("<circle ").count(),
                count(|c| matches!(c, ScArtDrawCmd::Circle { .. }))
            );
            assert_eq!(
                svg.matches("<rect ").count(),
                count(|c| matches!(c, ScArtDrawCmd::Rect { .. }))
            );
            assert!(!svg.contains("var(--"), "{kind}");
        }
    }

    #[test]
    fn still_art_leaves_slots_at_rest_and_unknown_kinds_draw_nothing() {
        // The still drawing puts every slot at identity; the outer group is the stage layer.
        let frame = sc_artwork_frame(layer("writing-reply", None));
        let identity = ScArtAffine::IDENTITY;
        assert!(matches!(
            frame.commands.first(),
            Some(ScArtDrawCmd::PushGroup { transform, opacity }) if *transform == identity && *opacity == 1.
        ));
        assert!(
            sc_artwork_frame(layer("unknown-tool", Some(1.)))
                .commands
                .is_empty()
        );
        assert!(
            sc_artwork_frame(layer("thinking", Some(1.)))
                .commands
                .is_empty()
        );
    }

    #[test]
    fn track_pose_matches_the_css_transform_order() {
        // translate(c + offset) rotate scale translate(-c): the pivot stays put under rotation.
        let track = Track {
            kind: "orbit".into(),
            center: [10., 20.],
            delay: 0.,
            dx: 0.,
        };
        let (m, opacity) = track.pose(2.25); // a quarter of the 9 s orbit
        assert_eq!(opacity, 1.);
        let pivot = (m.a * 10. + m.c * 20. + m.tx, m.b * 10. + m.d * 20. + m.ty);
        assert!((pivot.0 - 10.).abs() < 1e-9 && (pivot.1 - 20.).abs() < 1e-9);
        assert!((m.a).abs() < 1e-9 && (m.b - 1.).abs() < 1e-9, "{m:?}");
    }
}
