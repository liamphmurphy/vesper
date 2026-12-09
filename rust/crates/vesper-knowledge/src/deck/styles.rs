//! Port of `server/internal/deck/styles.go`.
//!
//! A [`Style`] is a named bundle of theme colour tokens applied to a shape or
//! a line. Styles are applied, not referenced: the element keeps the
//! resulting fill, stroke, strokeWidth, dash and run colours (and loses any
//! opacity), so it recolours with the theme because the values are theme
//! names. `web/lib/slides/styles.ts` has the same table; keep the two in step.

use super::paint::Paint;
use super::schema::Element;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub label: &'static str,
    /// Shapes; empty is no fill.
    pub fill: &'static str,
    /// Empty is no outline.
    pub stroke: &'static str,
    /// Shapes with a stroke.
    pub stroke_width: f64,
    /// Shapes: every run's colour.
    pub text: &'static str,
    /// Lines: stroke width.
    pub line_width: f64,
    /// Lines: stroke colour.
    pub line_stroke: &'static str,
    /// The outline's or line's dash; empty is solid.
    pub dash: &'static str,
}

/// The gallery order.
pub const STYLE_IDS: &[&str] = &[
    "filled-accent",
    "filled-accent2",
    "outline-accent",
    "subtle",
    "emphasis",
    "ghost",
];

const BASE: Style = Style {
    label: "",
    fill: "",
    stroke: "",
    stroke_width: 0.0,
    text: "",
    line_width: 0.0,
    line_stroke: "",
    dash: "",
};

/// The shape style presets, keyed by id.
pub const STYLES: &[(&str, Style)] = &[
    (
        "filled-accent",
        Style {
            label: "Filled accent",
            fill: "accent",
            text: "background",
            line_stroke: "accent",
            line_width: 10.0,
            ..BASE
        },
    ),
    (
        "filled-accent2",
        Style {
            label: "Filled accent 2",
            fill: "accent2",
            text: "background",
            line_stroke: "accent2",
            line_width: 10.0,
            ..BASE
        },
    ),
    (
        "outline-accent",
        Style {
            label: "Outline accent",
            stroke: "accent",
            stroke_width: 6.0,
            text: "accent",
            line_stroke: "accent",
            line_width: 5.0,
            ..BASE
        },
    ),
    (
        "subtle",
        Style {
            label: "Subtle",
            fill: "surface",
            stroke: "muted",
            stroke_width: 3.0,
            text: "text",
            line_stroke: "muted",
            line_width: 4.0,
            ..BASE
        },
    ),
    (
        "emphasis",
        Style {
            label: "Emphasis",
            fill: "heading",
            text: "background",
            line_stroke: "heading",
            line_width: 10.0,
            ..BASE
        },
    ),
    (
        "ghost",
        Style {
            label: "Ghost",
            stroke: "muted",
            stroke_width: 3.0,
            text: "muted",
            line_stroke: "muted",
            line_width: 3.0,
            dash: "dash",
            ..BASE
        },
    ),
];

/// A preset by id.
pub fn style_named(id: &str) -> Option<&'static Style> {
    STYLES.iter().find(|(k, _)| *k == id).map(|(_, s)| s)
}

/// Sets a preset's properties on a shape or line.
pub fn apply_style(e: &mut Element, id: &str) -> Result<(), String> {
    let Some(s) = style_named(id) else {
        return Err(format!(
            "unknown style {id:?}; use {}",
            STYLE_IDS.join(", ")
        ));
    };
    match e.kind.as_str() {
        "shape" => {
            e.fill = None;
            e.stroke = s.stroke.to_owned();
            e.stroke_width = 0.0;
            e.dash = s.dash.to_owned();
            if !s.fill.is_empty() {
                e.fill = Some(Paint::color(s.fill));
            }
            e.fill_opacity = None;
            e.stroke_opacity = None;
            if !s.stroke.is_empty() {
                e.stroke_width = s.stroke_width;
            }
            if let Some(t) = e.text.as_mut() {
                for p in &mut t.paragraphs {
                    for r in &mut p.runs {
                        r.color = s.text.to_owned();
                    }
                }
            }
        }
        "line" => {
            e.stroke = s.line_stroke.to_owned();
            e.stroke_width = s.line_width;
            e.dash = s.dash.to_owned();
            e.stroke_opacity = None;
        }
        "group" => {
            // A group's shapes and lines take the style; its text and images stay as they are.
            let mut styled = false;
            for c in &mut e.elements {
                if c.kind == "shape" || c.kind == "line" {
                    let _ = apply_style(c, id);
                    styled = true;
                }
            }
            if !styled {
                return Err("this group has no shapes or lines to style".into());
            }
        }
        other => {
            return Err(format!(
                "styles apply to shapes and lines, not {other} elements"
            ));
        }
    }
    Ok(())
}
