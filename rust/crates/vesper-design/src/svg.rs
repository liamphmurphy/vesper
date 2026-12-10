//! Display list -> standalone SVG string (exact port of `design-worker/lib/designs/svg.ts`).
//!
//! Kerning is disabled so every `<text>` element matches the Inter advance metrics
//! used by the layout engine; images are embedded as data URIs; 8-digit hex colors
//! split out `fill-opacity` / `stroke-opacity` for broad SVG/resvg compatibility.

use std::collections::HashMap;
use std::f64::consts::PI;

use crate::layout::DrawOp;
use crate::router::Box2D;
use crate::schema::DesignResolvedPaint;

pub const FAMILY: &str = "Inter";

const TEXT_CSS: &str =
    r#"text{font-kerning:none;font-feature-settings:"kern" 0;text-rendering:geometricPrecision}"#;

#[derive(Debug, Clone)]
pub struct SvgOptions<'a> {
    /// The region drawn; becomes the SVG `viewBox`.
    pub box_: Box2D,
    /// Optional page background color drawn over the whole box first.
    pub background: Option<&'a str>,
    /// Asset id -> data URI; an image whose asset is missing draws empty.
    pub assets: &'a HashMap<String, String>,
    /// Output pixels per design px (`width`/`height` attributes); `<= 0` means `1.0`.
    pub scale: f64,
    /// Optional extra CSS (e.g. `@font-face` rules for browsers).
    pub css: Option<&'a str>,
    /// Optional prefix for `<defs>` ids so several SVGs can share one document.
    pub uid: &'a str,
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn num(n: f64) -> String {
    let r = (n * 1000.0).round() / 1000.0;
    let r = if r == 0.0 { 0.0 } else { r };
    if (r - r.trunc()).abs() < 1e-12 {
        format!("{}", r as i64)
    } else {
        let s = format!("{r:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn alpha(hex: &str) -> String {
    let a = u8::from_str_radix(hex.get(7..9).unwrap_or("FF"), 16).unwrap_or(255);
    num(f64::from(a) / 255.0)
}

fn format_dash(dash: &[f64]) -> Option<String> {
    if dash.is_empty() {
        return None;
    }
    Some(dash.iter().map(|&v| num(v)).collect::<Vec<_>>().join(" "))
}

fn fill_attr(p: Option<&DesignResolvedPaint>, id: &str, defs: &mut Vec<String>) -> String {
    let Some(p) = p else {
        return r#"fill="none""#.to_string();
    };
    match p {
        DesignResolvedPaint::Color(c) => {
            if c.len() == 9 && c.starts_with('#') {
                format!(r#"fill="{}" fill-opacity="{}""#, esc(&c[..7]), alpha(c))
            } else {
                format!(r#"fill="{}""#, esc(c))
            }
        }
        DesignResolvedPaint::Gradient { angle, start, end } => {
            let a = angle * PI / 180.0;
            let x1 = 0.5 - a.cos() / 2.0;
            let y1 = 0.5 - a.sin() / 2.0;
            let x2 = 0.5 + a.cos() / 2.0;
            let y2 = 0.5 + a.sin() / 2.0;
            defs.push(format!(
                r#"<linearGradient id="{id}" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}"><stop offset="0" stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient>"#,
                esc(start),
                esc(end)
            ));
            format!(r#"fill="url(#{id})""#)
        }
    }
}

fn stroke_attr(
    stroke: Option<&str>,
    sw: f64,
    dash: &[f64],
    cap: Option<&str>,
    join: Option<&str>,
) -> String {
    let Some(stroke) = stroke.filter(|s| !s.is_empty()) else {
        return String::new();
    };
    if sw == 0.0 {
        return String::new();
    }
    let s = if stroke.len() == 9 && stroke.starts_with('#') {
        format!(
            r#"stroke="{}" stroke-opacity="{}""#,
            esc(&stroke[..7]),
            alpha(stroke)
        )
    } else {
        format!(r#"stroke="{}""#, esc(stroke))
    };
    let mut out = format!(r#" {s} stroke-width="{}""#, num(sw));
    if let Some(d) = format_dash(dash) {
        out.push_str(&format!(r#" stroke-dasharray="{}""#, esc(&d)));
    }
    if let Some(c) = cap.filter(|c| !c.is_empty()) {
        out.push_str(&format!(r#" stroke-linecap="{}""#, esc(c)));
    }
    if let Some(j) = join.filter(|j| !j.is_empty()) {
        out.push_str(&format!(r#" stroke-linejoin="{}""#, esc(j)));
    }
    out
}

fn opacity_attr(opacity: f64) -> String {
    if opacity < 1.0 {
        format!(r#" opacity="{}""#, num(opacity))
    } else {
        String::new()
    }
}

/// Converts display-list ops to SVG `<defs>` and inner markup (no `<svg>` wrapper).
pub fn ops_to_svg(ops: &[DrawOp], assets: &HashMap<String, String>, uid: &str) -> (String, String) {
    let mut defs: Vec<String> = Vec::new();
    let mut body: Vec<String> = Vec::new();
    let mut open_groups = 0usize;

    for (i, op) in ops.iter().enumerate() {
        let gid = format!("{uid}g{i}");
        let cid = format!("{uid}c{i}");
        match op {
            DrawOp::Rect {
                x,
                y,
                w,
                h,
                r,
                fill,
                stroke,
                sw,
                dash,
                opacity,
                ..
            } => {
                let rx = if *r != 0.0 {
                    format!(r#" rx="{}""#, num(*r))
                } else {
                    String::new()
                };
                body.push(format!(
                    r#"<rect x="{}" y="{}" width="{}" height="{}"{rx} {}{}{}/>"#,
                    num(*x),
                    num(*y),
                    num(w.max(0.0)),
                    num(h.max(0.0)),
                    fill_attr(fill.as_ref(), &gid, &mut defs),
                    stroke_attr(stroke.as_deref(), *sw, dash, None, None),
                    opacity_attr(*opacity),
                ));
            }
            DrawOp::Ellipse {
                x,
                y,
                w,
                h,
                fill,
                stroke,
                sw,
                dash,
                opacity,
                ..
            } => {
                body.push(format!(
                    r#"<ellipse cx="{}" cy="{}" rx="{}" ry="{}" {}{}{}/>"#,
                    num(*x + *w / 2.0),
                    num(*y + *h / 2.0),
                    num((w / 2.0).max(0.0)),
                    num((h / 2.0).max(0.0)),
                    fill_attr(fill.as_ref(), &gid, &mut defs),
                    stroke_attr(stroke.as_deref(), *sw, dash, None, None),
                    opacity_attr(*opacity),
                ));
            }
            DrawOp::Path {
                d,
                fill,
                stroke,
                sw,
                dash,
                cap,
                join,
                opacity,
                ..
            } => {
                body.push(format!(
                    r#"<path d="{}" {}{}{}/>"#,
                    esc(d),
                    fill_attr(fill.as_ref(), &gid, &mut defs),
                    stroke_attr(
                        stroke.as_deref(),
                        *sw,
                        dash,
                        cap.as_deref(),
                        join.as_deref()
                    ),
                    opacity_attr(*opacity),
                ));
            }
            DrawOp::Polyline {
                points,
                stroke,
                sw,
                dash,
                join,
                opacity,
                ..
            } => {
                let pts = points
                    .iter()
                    .map(|p| format!("{},{}", num(p.x), num(p.y)))
                    .collect::<Vec<_>>()
                    .join(" ");
                body.push(format!(
                    r#"<polyline points="{pts}" fill="none"{}{}/>"#,
                    stroke_attr(Some(stroke.as_str()), *sw, dash, None, join.as_deref()),
                    opacity_attr(*opacity),
                ));
            }
            DrawOp::Image {
                asset,
                x,
                y,
                w,
                h,
                r,
                src,
                iw,
                ih,
                alt,
                opacity,
                ..
            } => {
                let sx = if src.w > 0.0 { *w / src.w } else { 1.0 };
                let sy = if src.h > 0.0 { *h / src.h } else { 1.0 };
                let rx = if *r != 0.0 {
                    format!(r#" rx="{}""#, num(*r))
                } else {
                    String::new()
                };
                defs.push(format!(
                    r#"<clipPath id="{cid}"><rect x="{}" y="{}" width="{}" height="{}"{rx}/></clipPath>"#,
                    num(*x),
                    num(*y),
                    num(*w),
                    num(*h),
                ));
                let href = assets.get(asset).map(String::as_str).unwrap_or("");
                body.push(format!(
                    r#"<g{}><g clip-path="url(#{cid})"><image href="{}" x="{}" y="{}" width="{}" height="{}" preserveAspectRatio="none"><title>{}</title></image></g></g>"#,
                    opacity_attr(*opacity),
                    esc(href),
                    num(*x - src.x * sx),
                    num(*y - src.y * sy),
                    num(f64::from(*iw) * sx),
                    num(f64::from(*ih) * sy),
                    esc(alt),
                ));
            }
            DrawOp::Text {
                x,
                y,
                text,
                weight,
                italic,
                size,
                fill,
                opacity,
                ..
            } => {
                let fill_paint = DesignResolvedPaint::Color(fill.clone());
                let style = if *italic {
                    r#" font-style="italic""#
                } else {
                    ""
                };
                let family = format!(r#""{FAMILY}", Inter, sans-serif"#);
                body.push(format!(
                    r#"<text x="{}" y="{}" font-family="{}" font-size="{}" font-weight="{weight}"{style} {}{} xml:space="preserve">{}</text>"#,
                    num(*x),
                    num(*y),
                    esc(&family),
                    num(*size),
                    fill_attr(Some(&fill_paint), &gid, &mut defs),
                    opacity_attr(*opacity),
                    esc(text),
                ));
            }
            DrawOp::Clip { x, y, w, h, r } => {
                let rx = if *r != 0.0 {
                    format!(r#" rx="{}""#, num(*r))
                } else {
                    String::new()
                };
                defs.push(format!(
                    r#"<clipPath id="{cid}"><rect x="{}" y="{}" width="{}" height="{}"{rx}/></clipPath>"#,
                    num(*x),
                    num(*y),
                    num(*w),
                    num(*h),
                ));
                body.push(format!(r#"<g clip-path="url(#{cid})">"#));
                open_groups += 1;
            }
            DrawOp::Rotate { deg, cx, cy } => {
                body.push(format!(
                    r#"<g transform="rotate({} {} {})">"#,
                    num(*deg),
                    num(*cx),
                    num(*cy)
                ));
                open_groups += 1;
            }
            DrawOp::Unclip | DrawOp::Unrotate => {
                if open_groups > 0 {
                    open_groups -= 1;
                    body.push("</g>".to_string());
                }
            }
        }
    }
    while open_groups > 0 {
        open_groups -= 1;
        body.push("</g>".to_string());
    }
    (defs.join(""), body.join(""))
}

/// Converts display-list ops into a complete `<svg>` document framed on `opts.box_`.
pub fn to_svg(ops: &[DrawOp], opts: &SvgOptions<'_>) -> String {
    let b = opts.box_;
    let w = b.w.max(1.0);
    let h = b.h.max(1.0);
    let s = if opts.scale > 0.0 { opts.scale } else { 1.0 };
    let (defs, body) = ops_to_svg(ops, opts.assets, opts.uid);
    let bg = opts
        .background
        .filter(|c| !c.is_empty())
        .map(|c| {
            format!(
                r#"<rect x="{}" y="{}" width="{}" height="{}" fill="{}"/>"#,
                num(b.x),
                num(b.y),
                num(w),
                num(h),
                esc(c)
            )
        })
        .unwrap_or_default();
    let extra_css = opts.css.unwrap_or("");
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{} {} {} {}" width="{}" height="{}"><style>{TEXT_CSS}{extra_css}</style><defs>{defs}</defs>{bg}{body}</svg>"#,
        num(b.x),
        num(b.y),
        num(w),
        num(h),
        num(w * s),
        num(h * s),
    )
}
