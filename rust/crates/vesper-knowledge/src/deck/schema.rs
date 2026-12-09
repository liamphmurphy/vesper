//! Port of `server/internal/deck/deck.go`: the Slides deck schema (ADR:
//! Slides deck model and export): validation, normalisation and canonical
//! encoding. A deck is the JSON body of a canvas of kind "deck"; this module
//! knows nothing about storage.
//!
//! Differences from Go: Rust strings are always valid UTF-8, so the
//! `utf8.ValidString` checks have nothing to check; and a group's "has no
//! fields of its own" test compares against `Element::default()`, so an
//! explicit empty `paragraphs: []` on a group counts as absent.

use std::collections::{BTreeMap, HashSet};

use rand::Rng;
use serde::{Deserialize, Serialize, Serializer};
use vesper_core::error::AppError;

use super::paint::Paint;

/// The version this module reads and writes.
pub const SCHEMA: i64 = 1;
pub const WIDTH: i64 = 1920;
pub const HEIGHT: i64 = 1080;
pub const MAX_SLIDES: usize = 200;
pub const MAX_ELEMENTS: usize = 100;
pub const MAX_TEXT_RUNES: usize = 5000;
pub const MAX_PARAGRAPHS: usize = 200;
pub const MAX_NOTES_RUNES: usize = 10000;
/// Bounds a deck's canonical JSON, like every canvas version.
pub const MAX_BODY: usize = 512 * 1024;
const MAX_COORDINATE: f64 = 10000.0;
const MIN_FONT_SIZE: f64 = 8.0;
const MAX_FONT_SIZE: f64 = 400.0;
const MAX_STROKE_WIDTH: f64 = 100.0;
const MIN_LINE_SPACING: f64 = 0.8;
const MAX_LINE_SPACING: f64 = 3.0;

pub const THEME_COLORS: &[&str] = &[
    "background",
    "text",
    "heading",
    "accent",
    "accent2",
    "muted",
    "surface",
];
pub const SLOTS: &[&str] = &["sans", "serif", "mono"];
pub const LAYOUTS: &[&str] = &[
    "title",
    "title-body",
    "two-column",
    "image-right",
    "section",
    "blank",
    "quote",
    "big-number",
    "three-column",
    "comparison",
    "image-full",
    "image-left",
    "agenda",
    "closing",
];
/// PowerPoint `prstGeom` names, so PPTX export passes them through.
pub const SHAPES: &[&str] = &[
    "rect",
    "roundRect",
    "ellipse",
    "triangle",
    "rtTriangle",
    "diamond",
    "pentagon",
    "hexagon",
    "octagon",
    "rightArrow",
    "leftArrow",
    "upArrow",
    "downArrow",
    "chevron",
    "homePlate",
    "wedgeRectCallout",
    "wedgeRoundRectCallout",
    "star5",
    "plus",
    "donut",
    "heart",
];
pub const DASHES: &[&str] = &["solid", "dash", "dot", "dashDot", "longDash"];

/// Serialises a number the way Go's `encoding/json` does: whole numbers
/// without a fraction.
pub(crate) fn ser_f64<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        s.serialize_i64(v.trunc() as i64)
    } else {
        s.serialize_f64(*v)
    }
}

fn ser_opt_f64<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(v) => ser_f64(v, s),
        None => s.serialize_none(),
    }
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero_int(v: &i64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Frame {
    #[serde(serialize_with = "ser_f64")]
    pub x: f64,
    #[serde(serialize_with = "ser_f64")]
    pub y: f64,
    #[serde(serialize_with = "ser_f64")]
    pub w: f64,
    #[serde(serialize_with = "ser_f64")]
    pub h: f64,
}

impl Frame {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Run {
    pub text: String,
    #[serde(serialize_with = "ser_f64")]
    pub size: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub strike: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub highlight: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub font: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Paragraph {
    pub runs: Vec<Run>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub align: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub bullet: String,
    #[serde(skip_serializing_if = "is_zero_int")]
    pub level: i64,
    #[serde(
        rename = "spaceBefore",
        skip_serializing_if = "is_zero",
        serialize_with = "ser_f64"
    )]
    pub space_before: f64,
    /// Multiplies the default line height (1.2 × the largest run); 0 means 1.
    #[serde(
        rename = "lineSpacing",
        skip_serializing_if = "is_zero",
        serialize_with = "ser_f64"
    )]
    pub line_spacing: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TextBox {
    pub paragraphs: Vec<Paragraph>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub valign: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Crop {
    #[serde(serialize_with = "ser_f64")]
    pub l: f64,
    #[serde(serialize_with = "ser_f64")]
    pub t: f64,
    #[serde(serialize_with = "ser_f64")]
    pub r: f64,
    #[serde(serialize_with = "ser_f64")]
    pub b: f64,
}

/// Every element type in one struct; fields that don't apply to its type are
/// refused by validation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Element {
    pub id: String,
    /// `text`, `shape`, `line`, `image` or `group` (Go `Type`).
    #[serde(rename = "type")]
    pub kind: String,
    pub frame: Frame,
    #[serde(skip_serializing_if = "is_zero", serialize_with = "ser_f64")]
    pub rotation: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub placeholder: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paragraphs: Vec<Paragraph>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub valign: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shape: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<Paint>,
    #[serde(
        rename = "fillOpacity",
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_opt_f64"
    )]
    pub fill_opacity: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stroke: String,
    #[serde(
        rename = "strokeWidth",
        skip_serializing_if = "is_zero",
        serialize_with = "ser_f64"
    )]
    pub stroke_width: f64,
    /// Applies to a shape's outline and to a line.
    #[serde(
        rename = "strokeOpacity",
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_opt_f64"
    )]
    pub stroke_opacity: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dash: String,
    #[serde(skip_serializing_if = "is_zero", serialize_with = "ser_f64")]
    pub radius: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextBox>,
    #[serde(rename = "endArrow", skip_serializing_if = "std::ops::Not::not")]
    pub end_arrow: bool,
    #[serde(rename = "startArrow", skip_serializing_if = "std::ops::Not::not")]
    pub start_arrow: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub asset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub alt: String,
    /// An image's; shapes and lines use `fill_opacity` and `stroke_opacity`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_opt_f64"
    )]
    pub opacity: Option<f64>,
    /// A group's children, in stacking order, in slide coordinates; a group's
    /// frame is their bounding box.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub elements: Vec<Element>,
}

/// A slide's own fill: a colour or a gradient, under `color` for v1 decks'
/// sake.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Background {
    pub color: Paint,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Slide {
    pub id: String,
    pub layout: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    pub elements: Vec<Element>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub name: String,
    pub fonts: BTreeMap<String, String>,
    pub colors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Asset {
    pub mime: String,
    pub w: i64,
    pub h: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub alt: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Size {
    pub w: i64,
    pub h: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Deck {
    pub schema: i64,
    pub size: Size,
    pub theme: Theme,
    pub assets: BTreeMap<String, Asset>,
    pub slides: Vec<Slide>,
}

pub(crate) fn invalid(msg: impl Into<String>) -> AppError {
    AppError::invalid("body", msg)
}

pub(crate) fn is_in(v: &str, set: &[&str]) -> bool {
    set.contains(&v)
}

/// Mints an id with `prefix` (`s`, `e` or `a`) and 10 random base32 characters.
pub fn new_id(prefix: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut rng = rand::thread_rng();
    let mut out = String::with_capacity(prefix.len() + 11);
    out.push_str(prefix);
    out.push('_');
    for _ in 0..10 {
        out.push(char::from(ALPHABET[rng.gen_range(0..ALPHABET.len())]));
    }
    out
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Go's `%g` for the plain numbers used in messages.
fn fmt_g(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn is_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn prefixed_id(s: &str, prefix: &str) -> bool {
    let Some(rest) = s.strip_prefix(prefix) else {
        return false;
    };
    (1..=40).contains(&rest.len())
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn slide_id_ok(s: &str) -> bool {
    prefixed_id(s, "s_")
}

fn element_id_ok(s: &str) -> bool {
    prefixed_id(s, "e_")
}

/// Reports whether `s` looks like an asset id (`a_` + 1–40 of `[a-z0-9_]`).
pub fn asset_id_ok(s: &str) -> bool {
    prefixed_id(s, "a_")
}

fn check_color(theme: &Theme, c: &str, where_: &str, required: bool) -> Result<(), AppError> {
    if c.is_empty() {
        if required {
            return Err(invalid(format!("{where_}: a colour is required")));
        }
        return Ok(());
    }
    if is_hex_color(c) || theme.colors.contains_key(c) {
        return Ok(());
    }
    Err(invalid(format!(
        "{where_}: colour {c:?} is neither #RRGGBB nor a theme colour ({})",
        THEME_COLORS.join(", ")
    )))
}

/// Checks a fill: a colour, or a linear gradient whose two stops are colours.
fn check_paint(theme: &Theme, p: &mut Paint, where_: &str, required: bool) -> Result<(), AppError> {
    let Some(g) = p.gradient.as_mut() else {
        return check_color(theme, &p.color, where_, required);
    };
    if g.kind != "linear" {
        return Err(invalid(format!("{where_}: gradient type must be linear")));
    }
    check_number(
        &mut g.angle,
        0.0,
        360.0,
        &format!("{where_} gradient angle"),
    )?;
    if g.angle == 360.0 {
        g.angle = 0.0;
    }
    if g.stops.len() != 2 {
        return Err(invalid(format!(
            "{where_}: a gradient has exactly two stops"
        )));
    }
    for (i, c) in g.stops.iter().enumerate() {
        check_color(theme, c, &format!("{where_} gradient stop {}", i + 1), true)?;
    }
    Ok(())
}

/// Checks an opacity from 0 to 1; fully opaque is left out.
fn check_opacity(v: &mut Option<f64>, where_: &str) -> Result<(), AppError> {
    let Some(x) = v.as_mut() else {
        return Ok(());
    };
    check_number(x, 0.0, 1.0, where_)?;
    if *x == 1.0 {
        *v = None;
    }
    Ok(())
}

pub(crate) fn check_number(v: &mut f64, lo: f64, hi: f64, where_: &str) -> Result<(), AppError> {
    if !v.is_finite() || *v < lo || *v > hi {
        return Err(invalid(format!(
            "{where_} must be between {} and {}",
            fmt_g(lo),
            fmt_g(hi)
        )));
    }
    *v = round(*v);
    Ok(())
}

fn normalize_paragraphs(theme: &Theme, ps: &mut [Paragraph], where_: &str) -> Result<(), AppError> {
    if ps.is_empty() {
        return Err(invalid(format!("{where_}: give at least one paragraph")));
    }
    if ps.len() > MAX_PARAGRAPHS {
        return Err(invalid(format!(
            "{where_}: at most {MAX_PARAGRAPHS} paragraphs"
        )));
    }
    let mut runes = 0usize;
    for (i, p) in ps.iter_mut().enumerate() {
        let w = format!("{where_} paragraph {}", i + 1);
        if !is_in(&p.align, &["", "left", "center", "right", "justify"]) {
            return Err(invalid(format!(
                "{w}: align must be left, center, right or justify"
            )));
        }
        if p.align == "left" {
            p.align.clear();
        }
        if !is_in(&p.bullet, &["", "disc", "number"]) {
            return Err(invalid(format!("{w}: bullet must be disc or number")));
        }
        if !(0..=4).contains(&p.level) {
            return Err(invalid(format!("{w}: level must be 0 to 4")));
        }
        check_number(&mut p.space_before, 0.0, 400.0, &format!("{w} spaceBefore"))?;
        if p.line_spacing != 0.0 {
            check_number(
                &mut p.line_spacing,
                MIN_LINE_SPACING,
                MAX_LINE_SPACING,
                &format!("{w} lineSpacing"),
            )?;
            if p.line_spacing == 1.0 {
                p.line_spacing = 0.0;
            }
        }
        if p.runs.is_empty() {
            return Err(invalid(format!(
                "{w}: give at least one run (an empty paragraph is one run with empty text)"
            )));
        }
        for (j, r) in p.runs.iter_mut().enumerate() {
            let rw = format!("{w} run {}", j + 1);
            if r.text.contains(['\n', '\r']) {
                return Err(invalid(format!(
                    "{rw}: text must be valid UTF-8 without line breaks (start a new paragraph instead)"
                )));
            }
            runes += r.text.chars().count();
            check_number(
                &mut r.size,
                MIN_FONT_SIZE,
                MAX_FONT_SIZE,
                &format!("{rw} size"),
            )?;
            check_color(theme, &r.color, &rw, false)?;
            check_color(theme, &r.highlight, &format!("{rw} highlight"), false)?;
            if !is_in(&r.font, &["", "heading", "body", "sans", "serif", "mono"]) {
                return Err(invalid(format!(
                    "{rw}: font must be heading, body, sans, serif or mono"
                )));
            }
        }
    }
    if runes > MAX_TEXT_RUNES {
        return Err(invalid(format!(
            "{where_}: at most {MAX_TEXT_RUNES} characters of text"
        )));
    }
    Ok(())
}

/// The box around frames: lines with a negative width or height count from
/// both ends. Rotation is ignored, as in the editor.
pub fn bounds(es: &[Element]) -> Frame {
    if es.is_empty() {
        return Frame::default();
    }
    let (mut l, mut t, mut r, mut b) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for e in es {
        let f = e.frame;
        l = l.min(f.x).min(f.x + f.w);
        r = r.max(f.x).max(f.x + f.w);
        t = t.min(f.y).min(f.y + f.h);
        b = b.max(f.y).max(f.y + f.h);
    }
    Frame {
        x: round(l),
        y: round(t),
        w: round(r - l),
        h: round(b - t),
    }
}

impl Element {
    /// Reports whether this element is a group of elements.
    pub fn is_group(&self) -> bool {
        self.kind == "group"
    }

    /// Maps a group's children from its current frame onto `to`, scaling
    /// their positions and sizes, and sets the group's frame to the result.
    pub fn scale_children(&mut self, to: Frame) {
        let from = self.frame;
        let sx = if from.w > 0.0 { to.w / from.w } else { 1.0 };
        let sy = if from.h > 0.0 { to.h / from.h } else { 1.0 };
        for c in &mut self.elements {
            let f = c.frame;
            c.frame = Frame {
                x: (to.x + (f.x - from.x) * sx).round(),
                y: (to.y + (f.y - from.y) * sy).round(),
                w: (f.w * sx).round(),
                h: (f.h * sy).round(),
            };
        }
        self.frame = bounds(&self.elements);
    }
}

/// Checks a group: two or more children that aren't groups or placeholders,
/// no fields of its own beyond id and type (its frame is derived from the
/// children), and no rotation.
fn normalize_group(
    d: &Deck,
    e: &mut Element,
    where_: &str,
    seen: &mut HashSet<String>,
) -> Result<(), AppError> {
    let mut bare = e.clone();
    bare.id.clear();
    bare.kind.clear();
    bare.frame = Frame::default();
    bare.elements.clear();
    if bare != Element::default() {
        return Err(invalid(format!(
            "{where_}: a group has only id, type, frame and elements (rotate or style its elements instead)"
        )));
    }
    if e.elements.len() < 2 {
        return Err(invalid(format!(
            "{where_}: a group needs at least 2 elements"
        )));
    }
    for (k, c) in e.elements.iter_mut().enumerate() {
        let cw = format!("{where_} child {} ({})", k + 1, c.id);
        if c.is_group() {
            return Err(invalid(format!("{cw}: a group can't hold another group")));
        }
        if !c.placeholder.is_empty() {
            return Err(invalid(format!(
                "{cw}: a layout placeholder can't be in a group"
            )));
        }
        if !seen.insert(c.id.clone()) {
            return Err(invalid(format!("{cw}: id {} is used twice", c.id)));
        }
        normalize_element(d, c, &cw)?;
    }
    e.frame = bounds(&e.elements);
    Ok(())
}

fn not_for(cond: bool, kind: &str, where_: &str, field: &str) -> Result<(), AppError> {
    if cond {
        return Err(invalid(format!(
            "{where_}: a {kind} element has no {field}"
        )));
    }
    Ok(())
}

fn id_error(where_: &str, id: &str, prefix: &str) -> AppError {
    invalid(format!(
        "{where_}: id {id:?} must look like {prefix}_ followed by 1–40 lowercase letters, digits or underscores"
    ))
}

fn normalize_element(d: &Deck, e: &mut Element, where_: &str) -> Result<(), AppError> {
    if !element_id_ok(&e.id) {
        return Err(id_error(where_, &e.id, "e"));
    }
    check_number(
        &mut e.frame.x,
        -MAX_COORDINATE,
        MAX_COORDINATE,
        &format!("{where_} frame.x"),
    )?;
    check_number(
        &mut e.frame.y,
        -MAX_COORDINATE,
        MAX_COORDINATE,
        &format!("{where_} frame.y"),
    )?;
    check_number(
        &mut e.frame.w,
        0.0,
        MAX_COORDINATE,
        &format!("{where_} frame.w"),
    )?;
    check_number(
        &mut e.frame.h,
        0.0,
        MAX_COORDINATE,
        &format!("{where_} frame.h"),
    )?;
    let f = e.frame;
    check_number(
        &mut e.rotation,
        -360.0,
        360.0,
        &format!("{where_} rotation"),
    )?;
    if !is_in(
        &e.placeholder,
        &[
            "", "title", "subtitle", "body", "body2", "body3", "label", "label2", "image",
        ],
    ) {
        return Err(invalid(format!(
            "{where_}: unknown placeholder {:?}",
            e.placeholder
        )));
    }
    check_number(
        &mut e.stroke_width,
        0.0,
        MAX_STROKE_WIDTH,
        &format!("{where_} strokeWidth"),
    )?;
    check_number(&mut e.radius, 0.0, 1000.0, &format!("{where_} radius"))?;
    check_opacity(&mut e.fill_opacity, &format!("{where_} fillOpacity"))?;
    check_opacity(&mut e.stroke_opacity, &format!("{where_} strokeOpacity"))?;
    check_opacity(&mut e.opacity, &format!("{where_} opacity"))?;
    if !e.dash.is_empty() && !is_in(&e.dash, DASHES) {
        return Err(invalid(format!(
            "{where_}: dash must be one of {}",
            DASHES.join(", ")
        )));
    }
    if e.dash == "solid" {
        e.dash.clear();
    }
    if e.fill
        .as_ref()
        .is_some_and(|p| p.gradient.is_none() && p.color.is_empty())
    {
        e.fill = None;
    }
    let stroked = e.stroke_opacity.is_some() || !e.dash.is_empty();
    let kind = e.kind.clone();
    let nf = |cond: bool, field: &str| not_for(cond, &kind, where_, field);
    nf(!e.elements.is_empty(), "elements (only a group has)")?;
    match e.kind.as_str() {
        "text" => {
            nf(
                e.stroke_width != 0.0
                    || e.radius != 0.0
                    || e.end_arrow
                    || e.start_arrow
                    || !e.alt.is_empty(),
                "strokeWidth, radius, arrows or alt",
            )?;
            if f.w < 1.0 || f.h < 1.0 {
                return Err(invalid(format!(
                    "{where_}: a text box needs a width and height"
                )));
            }
            if !is_in(&e.valign, &["", "top", "middle", "bottom"]) {
                return Err(invalid(format!(
                    "{where_}: valign must be top, middle or bottom"
                )));
            }
            nf(
                !e.shape.is_empty()
                    || e.fill.is_some()
                    || !e.stroke.is_empty()
                    || e.fill_opacity.is_some()
                    || stroked
                    || e.opacity.is_some(),
                "shape, fill, stroke, opacity or dash",
            )?;
            nf(e.text.is_some(), "text (use paragraphs)")?;
            nf(!e.asset.is_empty() || e.crop.is_some(), "asset or crop")?;
            normalize_paragraphs(&d.theme, &mut e.paragraphs, where_)
        }
        "shape" => {
            if !is_in(&e.shape, SHAPES) {
                return Err(invalid(format!(
                    "{where_}: shape must be one of {}",
                    SHAPES.join(", ")
                )));
            }
            nf(!e.paragraphs.is_empty(), "paragraphs (put them in text)")?;
            nf(
                !e.asset.is_empty()
                    || e.crop.is_some()
                    || !e.valign.is_empty()
                    || e.end_arrow
                    || e.start_arrow
                    || !e.alt.is_empty()
                    || e.opacity.is_some(),
                "asset, crop, valign (put it in text), arrows, alt or opacity (use fillOpacity and strokeOpacity)",
            )?;
            if let Some(fill) = e.fill.as_mut() {
                check_paint(&d.theme, fill, &format!("{where_} fill"), false)?;
            }
            check_color(&d.theme, &e.stroke, &format!("{where_} stroke"), false)?;
            if let Some(t) = e.text.as_mut() {
                if !is_in(&t.valign, &["", "top", "middle", "bottom"]) {
                    return Err(invalid(format!(
                        "{where_}: valign must be top, middle or bottom"
                    )));
                }
                return normalize_paragraphs(
                    &d.theme,
                    &mut t.paragraphs,
                    &format!("{where_} text"),
                );
            }
            Ok(())
        }
        "line" => {
            check_color(&d.theme, &e.stroke, &format!("{where_} stroke"), true)?;
            if e.stroke_width <= 0.0 {
                return Err(invalid(format!("{where_}: a line needs a strokeWidth")));
            }
            nf(
                e.fill.is_some()
                    || e.fill_opacity.is_some()
                    || e.opacity.is_some()
                    || e.text.is_some()
                    || !e.paragraphs.is_empty()
                    || !e.asset.is_empty()
                    || e.crop.is_some()
                    || !e.shape.is_empty()
                    || e.radius != 0.0
                    || !e.valign.is_empty()
                    || !e.alt.is_empty(),
                "fill, fillOpacity, opacity, text, asset, crop, shape, radius, valign or alt",
            )
        }
        "image" => {
            if !d.assets.contains_key(&e.asset) {
                return Err(invalid(format!(
                    "{where_}: asset {:?} isn't in the deck's assets",
                    e.asset
                )));
            }
            if f.w < 1.0 || f.h < 1.0 {
                return Err(invalid(format!(
                    "{where_}: an image needs a width and height"
                )));
            }
            if let Some(c) = e.crop.as_mut() {
                let w = format!("{where_} crop");
                for v in [&mut c.l, &mut c.t, &mut c.r, &mut c.b] {
                    check_number(v, 0.0, 0.95, &w)?;
                }
                if c.l + c.r > 0.95 || c.t + c.b > 0.95 {
                    return Err(invalid(format!(
                        "{where_}: the crop leaves nothing to show"
                    )));
                }
                if *c == Crop::default() {
                    e.crop = None;
                }
            }
            if e.alt.chars().count() > 500 {
                return Err(invalid(format!(
                    "{where_}: alt text is at most 500 characters"
                )));
            }
            nf(
                e.fill.is_some()
                    || !e.stroke.is_empty()
                    || e.fill_opacity.is_some()
                    || stroked
                    || e.stroke_width != 0.0
                    || e.text.is_some()
                    || !e.paragraphs.is_empty()
                    || !e.shape.is_empty()
                    || e.radius != 0.0
                    || !e.valign.is_empty()
                    || e.end_arrow
                    || e.start_arrow,
                "fill, stroke, fillOpacity, strokeOpacity, dash, text, shape, radius, valign or arrows",
            )
        }
        _ => Err(invalid(format!(
            "{where_}: type must be text, shape, line, image or group"
        ))),
    }
}

/// Counts elements and the elements in their groups.
pub fn count_elements(es: &[Element]) -> usize {
    es.iter().map(|e| 1 + e.elements.len()).sum()
}

/// Decodes a deck strictly: unknown fields are refused, so a typo never
/// silently drops content.
pub fn parse(body: &str) -> Result<Deck, AppError> {
    serde_json::from_str::<Deck>(body).map_err(|e| invalid(format!("not a valid deck: {e}")))
}

/// Validates a deck body and returns it in canonical form.
pub fn normalize(body: &str) -> Result<String, AppError> {
    let mut d = parse(body)?;
    d.validate()?;
    d.encode()
}

impl Theme {
    /// Checks a theme's name, font slots and colours, upper-casing the colours.
    pub fn validate(&mut self) -> Result<(), AppError> {
        if self.name.chars().count() > 60 {
            return Err(invalid("theme name is at most 60 characters"));
        }
        for k in ["heading", "body"] {
            if !self.fonts.get(k).is_some_and(|v| is_in(v, SLOTS)) {
                return Err(invalid(format!(
                    "theme.fonts.{k} must be sans, serif or mono"
                )));
            }
        }
        if self.fonts.len() != 2 {
            return Err(invalid("theme.fonts has exactly heading and body"));
        }
        for k in THEME_COLORS {
            match self.colors.get_mut(*k) {
                Some(c) if is_hex_color(c) => *c = c.to_uppercase(),
                _ => return Err(invalid(format!("theme.colors.{k} must be #RRGGBB"))),
            }
        }
        if self.colors.len() != THEME_COLORS.len() {
            return Err(invalid(format!(
                "theme.colors has exactly {}",
                THEME_COLORS.join(", ")
            )));
        }
        Ok(())
    }
}

impl Deck {
    /// Checks the whole deck and normalises it in place.
    pub fn validate(&mut self) -> Result<(), AppError> {
        if self.schema != SCHEMA {
            return Err(invalid(format!(
                "schema must be {SCHEMA} (got {})",
                self.schema
            )));
        }
        if self.size
            != (Size {
                w: WIDTH,
                h: HEIGHT,
            })
        {
            return Err(invalid(format!("size must be {WIDTH}x{HEIGHT}")));
        }
        self.theme.validate()?;
        for (id, a) in &self.assets {
            if !asset_id_ok(id) {
                return Err(invalid(format!(
                    "asset id {id:?} must look like a_ followed by 1–40 lowercase letters, digits or underscores"
                )));
            }
            if !is_in(&a.mime, &["image/png", "image/jpeg"])
                || a.w < 1
                || a.h < 1
                || a.w > 20000
                || a.h > 20000
            {
                return Err(invalid(format!(
                    "asset {id}: needs mime image/png or image/jpeg and its pixel size"
                )));
            }
            if a.alt.chars().count() > 500 {
                return Err(invalid(format!(
                    "asset {id}: alt text is at most 500 characters"
                )));
            }
        }
        if self.slides.is_empty() {
            return Err(invalid("a deck needs at least one slide"));
        }
        if self.slides.len() > MAX_SLIDES {
            return Err(invalid(format!("a deck has at most {MAX_SLIDES} slides")));
        }
        let mut seen: HashSet<String> = HashSet::new();
        // Slides are validated against the rest of the deck (theme, assets),
        // so take them out while borrowing the deck immutably.
        let mut slides = std::mem::take(&mut self.slides);
        let res = self.validate_slides(&mut slides, &mut seen);
        self.slides = slides;
        res
    }

    fn validate_slides(
        &self,
        slides: &mut [Slide],
        seen: &mut HashSet<String>,
    ) -> Result<(), AppError> {
        for (i, s) in slides.iter_mut().enumerate() {
            let where_ = format!("slide {}", i + 1);
            if !slide_id_ok(&s.id) {
                return Err(id_error(&where_, &s.id, "s"));
            }
            if !seen.insert(s.id.clone()) {
                return Err(invalid(format!("{where_}: id {} is used twice", s.id)));
            }
            if !is_in(&s.layout, LAYOUTS) {
                return Err(invalid(format!(
                    "{where_}: layout must be one of {}",
                    LAYOUTS.join(", ")
                )));
            }
            if let Some(bg) = s.background.as_mut() {
                check_paint(
                    &self.theme,
                    &mut bg.color,
                    &format!("{where_} background"),
                    true,
                )?;
            }
            if s.notes.chars().count() > MAX_NOTES_RUNES {
                return Err(invalid(format!(
                    "{where_}: notes are at most {MAX_NOTES_RUNES} characters"
                )));
            }
            let n = count_elements(&s.elements);
            if n > MAX_ELEMENTS {
                return Err(invalid(format!(
                    "{where_}: at most {MAX_ELEMENTS} elements (counting those in groups), not {n}"
                )));
            }
            for (j, e) in s.elements.iter_mut().enumerate() {
                if !seen.insert(e.id.clone()) {
                    return Err(invalid(format!(
                        "{where_} element {}: id {} is used twice",
                        j + 1,
                        e.id
                    )));
                }
                let ew = format!("{where_} element {} ({})", j + 1, e.id);
                if e.is_group() {
                    if !element_id_ok(&e.id) {
                        return Err(id_error(&ew, &e.id, "e"));
                    }
                    normalize_group(self, e, &ew, seen)?;
                    continue;
                }
                normalize_element(self, e, &ew)?;
            }
        }
        Ok(())
    }

    /// The canonical JSON of a validated deck, refused over [`MAX_BODY`].
    /// Every path that writes a deck (`normalize`, `apply`, `new`) ends here,
    /// so the cap holds however the deck was built.
    pub fn encode(&self) -> Result<String, AppError> {
        let s = serde_json::to_string(self).map_err(AppError::internal)?;
        // Go's encoder always escapes U+2028 and U+2029.
        let s = s
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        // Go's encoder appends a newline before the cap check.
        if s.len() + 1 > MAX_BODY {
            return Err(invalid(format!(
                "the deck is {} KB; a deck is at most {} KB (images don't count: shorten text or notes, or split the deck)",
                (s.len() + 1) / 1024,
                MAX_BODY / 1024
            )));
        }
        Ok(s)
    }

    /// The index of the slide with `id`.
    pub fn slide_index(&self, id: &str) -> Option<usize> {
        self.slides.iter().position(|s| s.id == id)
    }
}
