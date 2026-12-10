//! Design display list & layout engine (exact port of `web/lib/designs/layout.ts` and
//! `DesignLayoutEngine` in `DesignLayoutAndRouter.swift`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;
use std::sync::OnceLock;

use regex::Regex;

use super::metrics;
use super::router::{Box2D, Pt2D, connector_path};
use super::schema::{
    DesignAutoLayout, DesignDocument, DesignMode, DesignNode, DesignNodeType, DesignPage,
    DesignPaint, DesignParagraph, DesignResolvedPaint, DesignRun, DesignTokenSet, round2,
};
use super::shapes;

pub const SHAPE_INSET: f64 = 8.0;
pub const STICKY_INSET: f64 = 12.0;
pub const LINE_HEIGHT_FACTOR: f64 = 1.2;
pub const BULLET_INDENT: f64 = 20.0;
pub const STICKY_TEXT: &str = "#1A1206";

pub fn sticky_color_hex(name: &str) -> &'static str {
    match name {
        "yellow" => "#FDE68A",
        "pink" => "#FBCFE8",
        "green" => "#BBF7D0",
        "blue" => "#BFDBFE",
        "violet" => "#DDD6FE",
        "grey" => "#E5E7EB",
        _ => "#FDE68A",
    }
}

pub fn fallback_color(mode: DesignMode, name: &str) -> &'static str {
    match mode {
        DesignMode::Light => match name {
            "text" => "#16161D",
            "text-secondary" => "#5E5E6E",
            "bg" => "#FFFFFF",
            "surface" => "#FFFFFF",
            "border" => "#D9D9E3",
            _ => "#16161D",
        },
        DesignMode::Dark => match name {
            "text" => "#ECECF1",
            "text-secondary" => "#9A9AAE",
            "bg" => "#0C0C10",
            "surface" => "#16161D",
            "border" => "#2A2A36",
            _ => "#ECECF1",
        },
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrawOp {
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        fill: Option<DesignResolvedPaint>,
        stroke: Option<String>,
        sw: f64,
        dash: Vec<f64>,
        opacity: f64,
        el: String,
    },
    Ellipse {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        fill: Option<DesignResolvedPaint>,
        stroke: Option<String>,
        sw: f64,
        dash: Vec<f64>,
        opacity: f64,
        el: String,
    },
    Path {
        d: String,
        box_: Box2D,
        fill: Option<DesignResolvedPaint>,
        stroke: Option<String>,
        sw: f64,
        dash: Vec<f64>,
        cap: Option<String>,
        join: Option<String>,
        opacity: f64,
        el: String,
    },
    Polyline {
        points: Vec<Pt2D>,
        stroke: String,
        sw: f64,
        dash: Vec<f64>,
        join: Option<String>,
        opacity: f64,
        el: String,
    },
    Image {
        asset: String,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        src: Box2D,
        iw: i32,
        ih: i32,
        alt: String,
        opacity: f64,
        el: String,
    },
    Text {
        x: f64,
        y: f64,
        text: String,
        weight: i32,
        italic: bool,
        size: f64,
        fill: String,
        opacity: f64,
        el: String,
    },
    Clip {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
    },
    Unclip,
    Rotate {
        deg: f64,
        cx: f64,
        cy: f64,
    },
    Unrotate,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaidNode {
    pub id: String,
    pub box_: Box2D,
    pub render_bounds: Box2D,
    pub ops: Vec<DrawOp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaidPage {
    pub nodes: Vec<LaidNode>,
    pub connectors: Vec<DrawOp>,
    pub box_: Box2D,
    pub background: Option<String>,
    pub boxes: BTreeMap<String, Box2D>,
    pub rotations: BTreeMap<String, f64>,
    pub local: BTreeMap<String, Box2D>,
    pub overflow: BTreeSet<String>,
}

impl LaidPage {
    pub fn all_ops(&self) -> Vec<DrawOp> {
        let mut out = Vec::new();
        for n in &self.nodes {
            out.extend(n.ops.iter().cloned());
        }
        out.extend(self.connectors.iter().cloned());
        out
    }
}

pub fn dash_lengths(dash: Option<&str>, sw: f64) -> Vec<f64> {
    let base: &[f64] = match dash {
        Some("dash") => &[4.0, 3.0],
        Some("dot") => &[1.0, 1.0],
        Some("dashDot") => &[4.0, 3.0, 1.0, 3.0],
        Some("longDash") => &[8.0, 3.0],
        _ => &[],
    };
    base.iter().map(|&v| round2(v * sw)).collect()
}

pub fn line_height(p: &DesignParagraph) -> f64 {
    let max_size = p
        .runs
        .iter()
        .map(|r| r.size)
        .fold(None, |acc: Option<f64>, s| {
            Some(acc.map_or(s, |a| a.max(s)))
        })
        .unwrap_or(16.0);
    max_size * LINE_HEIGHT_FACTOR * p.line_spacing.unwrap_or(1.0)
}

pub fn constrain(c: &DesignNode, ow: f64, oh: f64, nw: f64, nh: f64) -> DesignNode {
    if c.node_type == DesignNodeType::Connector || (ow == nw && oh == nh) {
        return c.clone();
    }
    let axis = |mode: Option<&str>, pos: f64, size: f64, o: f64, n: f64| -> (f64, f64) {
        match mode {
            Some("right" | "bottom") => (pos + (n - o), size),
            Some("left-right" | "top-bottom") => (pos, (size + (n - o)).max(0.0)),
            Some("center") => (pos + (n - o) / 2.0, size),
            Some("scale") => {
                if o != 0.0 {
                    ((pos * n) / o, (size * n) / o)
                } else {
                    (pos, size)
                }
            }
            _ => (pos, size),
        }
    };
    let (nx, nw2) = axis(
        c.constraints.as_ref().and_then(|k| k.h.as_deref()),
        c.x,
        c.w,
        ow,
        nw,
    );
    let (ny, nh2) = axis(
        c.constraints.as_ref().and_then(|k| k.v.as_deref()),
        c.y,
        c.h,
        oh,
        nh,
    );
    let mut out = c.clone();
    out.x = round2(nx);
    out.y = round2(ny);
    out.w = round2(nw2);
    out.h = round2(nh2);
    out
}

/// 2D affine transform matching `CGAffineTransform` (`x' = a*x + c*y + tx`, `y' = b*x + d*y + ty`).
#[derive(Debug, Clone, Copy)]
struct Affine2D {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl Affine2D {
    const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    fn is_identity(self) -> bool {
        self.a == 1.0
            && self.b == 0.0
            && self.c == 0.0
            && self.d == 1.0
            && self.tx == 0.0
            && self.ty == 0.0
    }

    fn translated(self, x: f64, y: f64) -> Self {
        Self {
            a: self.a,
            b: self.b,
            c: self.c,
            d: self.d,
            tx: self.a * x + self.c * y + self.tx,
            ty: self.b * x + self.d * y + self.ty,
        }
    }

    fn rotated(self, rad: f64) -> Self {
        let cos = rad.cos();
        let sin = rad.sin();
        Self {
            a: self.a * cos + self.c * sin,
            b: self.b * cos + self.d * sin,
            c: -self.a * sin + self.c * cos,
            d: -self.b * sin + self.d * cos,
            tx: self.tx,
            ty: self.ty,
        }
    }

    fn apply_pt(self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.tx,
            self.b * x + self.d * y + self.ty,
        )
    }

    fn apply_box(self, b: Box2D) -> Box2D {
        if self.is_identity() {
            return b;
        }
        let corners = [
            self.apply_pt(b.x, b.y),
            self.apply_pt(b.x + b.w, b.y),
            self.apply_pt(b.x, b.y + b.h),
            self.apply_pt(b.x + b.w, b.y + b.h),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for (px, py) in corners {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        Box2D::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

fn standardize_box(b: Box2D) -> Box2D {
    let x = if b.w < 0.0 { b.x + b.w } else { b.x };
    let y = if b.h < 0.0 { b.y + b.h } else { b.y };
    Box2D::new(x, y, b.w.abs(), b.h.abs())
}

fn union_box(a: Box2D, b: Box2D) -> Box2D {
    let min_x = a.x.min(b.x);
    let min_y = a.y.min(b.y);
    let max_x = (a.x + a.w).max(b.x + b.w);
    let max_y = (a.y + a.h).max(b.y + b.h);
    Box2D::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

/// Conservative world-space bounding rect for a single leaf draw operation.
pub fn op_bounds(op: &DrawOp) -> Option<Box2D> {
    match op {
        DrawOp::Rect {
            x,
            y,
            w,
            h,
            stroke,
            sw,
            ..
        }
        | DrawOp::Ellipse {
            x,
            y,
            w,
            h,
            stroke,
            sw,
            ..
        } => {
            if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
                return None;
            }
            let pad = if stroke.is_some() && sw.is_finite() && *sw > 0.0 {
                sw / 2.0
            } else {
                0.0
            };
            Some(Box2D::new(
                x - pad,
                y - pad,
                w.max(0.0) + pad * 2.0,
                h.max(0.0) + pad * 2.0,
            ))
        }
        DrawOp::Path {
            box_, stroke, sw, ..
        } => {
            if !box_.x.is_finite()
                || !box_.y.is_finite()
                || !box_.w.is_finite()
                || !box_.h.is_finite()
            {
                return None;
            }
            let pad = if stroke.is_some() && sw.is_finite() && *sw > 0.0 {
                sw / 2.0
            } else {
                0.0
            };
            let s = standardize_box(*box_);
            Some(Box2D::new(
                s.x - pad,
                s.y - pad,
                s.w + pad * 2.0,
                s.h + pad * 2.0,
            ))
        }
        DrawOp::Polyline { points, sw, .. } => {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for p in points {
                if p.x.is_finite() && p.y.is_finite() {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
            }
            if !min_x.is_finite() {
                return None;
            }
            let pad = if sw.is_finite() && *sw > 0.0 {
                sw / 2.0
            } else {
                0.0
            };
            Some(Box2D::new(
                min_x - pad,
                min_y - pad,
                (max_x - min_x) + pad * 2.0,
                (max_y - min_y) + pad * 2.0,
            ))
        }
        DrawOp::Image { x, y, w, h, .. } => {
            if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
                return None;
            }
            Some(Box2D::new(*x, *y, w.max(0.0), h.max(0.0)))
        }
        DrawOp::Text {
            x, y, text, size, ..
        } => {
            if !x.is_finite() || !y.is_finite() || !size.is_finite() || *size <= 0.0 {
                return None;
            }
            let asc = size * 1.15;
            let desc = size * 0.45;
            let width = size.max(text.chars().count() as f64 * size * 0.85);
            Some(Box2D::new(*x, y - asc, width, asc + desc))
        }
        DrawOp::Clip { .. } | DrawOp::Unclip | DrawOp::Rotate { .. } | DrawOp::Unrotate => None,
    }
}

/// World-space bounding box covering all ops (including rotated subtrees and overflowing children).
pub fn render_bounds(ops: &[DrawOp], fallback: Box2D) -> Box2D {
    let mut transforms = vec![Affine2D::IDENTITY];
    let mut acc = if fallback.x.is_finite()
        && fallback.y.is_finite()
        && fallback.w.is_finite()
        && fallback.h.is_finite()
    {
        Some(standardize_box(fallback))
    } else {
        None
    };

    for op in ops {
        match *op {
            DrawOp::Rotate { deg, cx, cy } => {
                let cur = *transforms.last().unwrap_or(&Affine2D::IDENTITY);
                if deg.is_finite() && cx.is_finite() && cy.is_finite() {
                    let next = cur
                        .translated(cx, cy)
                        .rotated(deg * PI / 180.0)
                        .translated(-cx, -cy);
                    transforms.push(next);
                } else {
                    transforms.push(cur);
                }
            }
            DrawOp::Unrotate => {
                if transforms.len() > 1 {
                    transforms.pop();
                }
            }
            DrawOp::Clip { .. } | DrawOp::Unclip => {}
            _ => {
                if let Some(r) = op_bounds(op) {
                    let cur = *transforms.last().unwrap_or(&Affine2D::IDENTITY);
                    let tr = cur.apply_box(r);
                    acc = Some(match acc {
                        Some(a) => union_box(a, tr),
                        None => tr,
                    });
                }
            }
        }
    }

    match acc {
        Some(f) if f.x.is_finite() && f.y.is_finite() && f.w.is_finite() && f.h.is_finite() => f,
        _ => fallback,
    }
}

struct WrappedPiece {
    run: DesignRun,
    text: String,
    x: f64,
}

struct WrappedLine {
    y: f64,
    lh: f64,
    max_size: f64,
    left: f64,
    pieces: Vec<WrappedPiece>,
    align: String,
    last: bool,
    bullet: Option<(String, f64, DesignRun)>,
}

struct WrappedText {
    lines: Vec<WrappedLine>,
    height: f64,
    width: f64,
}

fn wrap_text(paragraphs: &[DesignParagraph], inner_w: f64) -> WrappedText {
    let mut lines: Vec<WrappedLine> = Vec::new();
    let mut y = 0.0;
    let mut number = 0i32;

    for p in paragraphs {
        y += p.space_before.unwrap_or(0.0);
        let lh = line_height(p);
        let max_size = p
            .runs
            .iter()
            .map(|r| r.size)
            .fold(None, |acc: Option<f64>, s| {
                Some(acc.map_or(s, |a| a.max(s)))
            })
            .unwrap_or(16.0);
        let level = p.level.unwrap_or(0);
        let left = if p.bullet.is_some() {
            BULLET_INDENT * (level + 1) as f64
        } else {
            0.0
        };
        if p.bullet.as_deref() == Some("number") {
            number += 1;
        } else {
            number = 0;
        }
        let first_idx = lines.len();
        let mut cur: Vec<WrappedPiece> = Vec::new();
        let mut w = 0.0;
        let align = p.align.clone().unwrap_or_else(|| "left".to_string());

        let flush = |lines: &mut Vec<WrappedLine>,
                     cur: &mut Vec<WrappedPiece>,
                     w: &mut f64,
                     y: &mut f64| {
            lines.push(WrappedLine {
                y: *y,
                lh,
                max_size,
                left,
                pieces: std::mem::take(cur),
                align: align.clone(),
                last: false,
                bullet: None,
            });
            *w = 0.0;
            *y += lh;
        };

        for r in &p.runs {
            let wt = r.effective_weight();
            let it = r.italic.unwrap_or(false);
            let mut tokens: Vec<String> = Vec::new();
            let mut buf = String::new();
            for ch in r.text.chars() {
                buf.push(ch);
                if ch == ' ' {
                    tokens.push(std::mem::take(&mut buf));
                }
            }
            if !buf.is_empty() {
                tokens.push(buf);
            }
            for t in tokens {
                let tw = metrics::measure(&t, wt, it, r.size);
                let trimmed_str = t.trim_end();
                let trimmed = if trimmed_str.len() == t.len() {
                    tw
                } else {
                    metrics::measure(trimmed_str, wt, it, r.size)
                };
                if !cur.is_empty() && w + trimmed > inner_w - left + 0.001 {
                    flush(&mut lines, &mut cur, &mut w, &mut y);
                }
                if cur.is_empty() && trimmed > inner_w - left + 0.001 && inner_w.is_finite() {
                    let mut chunk = String::new();
                    for ch in t.chars() {
                        let mut cand = chunk.clone();
                        cand.push(ch);
                        if !chunk.is_empty()
                            && metrics::measure(&cand, wt, it, r.size) > inner_w - left + 0.001
                        {
                            cur.push(WrappedPiece {
                                run: r.clone(),
                                text: std::mem::take(&mut chunk),
                                x: 0.0,
                            });
                            flush(&mut lines, &mut cur, &mut w, &mut y);
                        }
                        chunk.push(ch);
                    }
                    let cw = metrics::measure(&chunk, wt, it, r.size);
                    cur.push(WrappedPiece {
                        run: r.clone(),
                        text: chunk,
                        x: 0.0,
                    });
                    w = cw;
                    continue;
                }
                cur.push(WrappedPiece {
                    run: r.clone(),
                    text: t,
                    x: w,
                });
                w += tw;
            }
        }
        flush(&mut lines, &mut cur, &mut w, &mut y);
        if let Some(last_line) = lines.last_mut() {
            last_line.last = true;
        }
        if let (Some(b), Some(r0)) = (p.bullet.as_deref(), p.runs.first()) {
            let glyph = if b == "number" {
                format!("{number}.")
            } else {
                "•".to_string()
            };
            lines[first_idx].bullet = Some((glyph, BULLET_INDENT * level as f64, r0.clone()));
        }
    }

    let mut max_w: f64 = 0.0;
    for l in &lines {
        if let Some(last) = l.pieces.last() {
            let trimmed = last.text.trim_end();
            let lw = l.left
                + last.x
                + metrics::measure(
                    trimmed,
                    last.run.effective_weight(),
                    last.run.italic.unwrap_or(false),
                    last.run.size,
                );
            max_w = max_w.max(lw);
        }
    }

    WrappedText {
        lines,
        height: y,
        width: max_w,
    }
}

fn path_coord_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(-?[\d.]+(?:[eE]-?\d+)?)[ ,]+(-?[\d.]+(?:[eE]-?\d+)?)").ok())
        .as_ref()
}

fn offset_path_d(d: &str, dx: f64, dy: f64) -> String {
    let Some(re) = path_coord_regex() else {
        return d.to_string();
    };
    let mut out = String::with_capacity(d.len());
    let mut last_end = 0;
    for cap in re.captures_iter(d) {
        let Some(m) = cap.get(0) else { continue };
        out.push_str(&d[last_end..m.start()]);
        if let (Ok(xv), Ok(yv)) = (cap[1].parse::<f64>(), cap[2].parse::<f64>()) {
            out.push_str(&format!("{} {}", round2(dx + xv), round2(dy + yv)));
        } else {
            out.push_str(m.as_str());
        }
        last_end = m.end();
    }
    out.push_str(&d[last_end..]);
    out
}

fn multiply_opacity(op: DrawOp, factor: f64) -> DrawOp {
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
            el,
        } => DrawOp::Rect {
            x,
            y,
            w,
            h,
            r,
            fill,
            stroke,
            sw,
            dash,
            opacity: opacity * factor,
            el,
        },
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
            el,
        } => DrawOp::Ellipse {
            x,
            y,
            w,
            h,
            fill,
            stroke,
            sw,
            dash,
            opacity: opacity * factor,
            el,
        },
        DrawOp::Path {
            d,
            box_,
            fill,
            stroke,
            sw,
            dash,
            cap,
            join,
            opacity,
            el,
        } => DrawOp::Path {
            d,
            box_,
            fill,
            stroke,
            sw,
            dash,
            cap,
            join,
            opacity: opacity * factor,
            el,
        },
        DrawOp::Polyline {
            points,
            stroke,
            sw,
            dash,
            join,
            opacity,
            el,
        } => DrawOp::Polyline {
            points,
            stroke,
            sw,
            dash,
            join,
            opacity: opacity * factor,
            el,
        },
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
            el,
        } => DrawOp::Image {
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
            opacity: opacity * factor,
            el,
        },
        DrawOp::Text {
            x,
            y,
            text,
            weight,
            italic,
            size,
            fill,
            opacity,
            el,
        } => DrawOp::Text {
            x,
            y,
            text,
            weight,
            italic,
            size,
            fill,
            opacity: opacity * factor,
            el,
        },
        other => other,
    }
}

pub struct DesignLayoutEngine<'a> {
    design: &'a DesignDocument,
    node_index: HashMap<String, &'a DesignNode>,
    active_token_set: Option<&'a DesignTokenSet>,
    boxes: BTreeMap<String, Box2D>,
    rotations: BTreeMap<String, f64>,
    local: BTreeMap<String, Box2D>,
    overflow: BTreeSet<String>,
}

impl<'a> DesignLayoutEngine<'a> {
    pub fn new(design: &'a DesignDocument) -> Self {
        let active_token_set = design
            .tokens_ref
            .as_ref()
            .and_then(|r| design.token_sets.get(&r.set));
        let mut node_index = HashMap::new();
        fn visit<'a>(n: &'a DesignNode, idx: &mut HashMap<String, &'a DesignNode>) {
            idx.insert(n.id.clone(), n);
            if let Some(ref kids) = n.children {
                for c in kids {
                    visit(c, idx);
                }
            }
        }
        for p in &design.pages {
            for n in &p.children {
                visit(n, &mut node_index);
            }
        }
        Self {
            design,
            node_index,
            active_token_set,
            boxes: BTreeMap::new(),
            rotations: BTreeMap::new(),
            local: BTreeMap::new(),
            overflow: BTreeSet::new(),
        }
    }

    pub fn resolve_color(&self, c: Option<&str>, mode: DesignMode) -> Option<String> {
        let c = c?;
        if !c.starts_with('$') {
            return Some(c.to_string());
        }
        let name = &c[1..];
        if mode == DesignMode::Light
            && let Some(tok) = self
                .active_token_set
                .and_then(|s| s.modes.light.as_ref())
                .and_then(|m| m.get(name))
            && tok.kind == "color"
        {
            return Some(tok.value.clone());
        }
        if let Some(tok) = self.active_token_set.and_then(|s| s.modes.dark.get(name))
            && tok.kind == "color"
        {
            return Some(tok.value.clone());
        }
        Some(fallback_color(mode, name).to_string())
    }

    pub fn resolve_paint(
        &self,
        p: Option<&DesignPaint>,
        mode: DesignMode,
    ) -> Option<DesignResolvedPaint> {
        let p = p?;
        match p {
            DesignPaint::Color(c) => self
                .resolve_color(Some(c), mode)
                .map(DesignResolvedPaint::Color),
            DesignPaint::Gradient(g) => {
                let s0 = self
                    .resolve_color(g.stops.first().map(String::as_str), mode)
                    .unwrap_or_else(|| "#FFFFFF".to_string());
                let s1 = self
                    .resolve_color(g.stops.get(1).or(g.stops.first()).map(String::as_str), mode)
                    .unwrap_or_else(|| s0.clone());
                Some(DesignResolvedPaint::Gradient {
                    angle: g.angle,
                    start: s0,
                    end: s1,
                })
            }
        }
    }

    pub fn expand(&self, n: &DesignNode) -> DesignNode {
        if n.node_type != DesignNodeType::Instance {
            return n.clone();
        }
        let Some(ref comp_id) = n.component else {
            return n.clone();
        };
        let Some(&main) = self.node_index.get(comp_id) else {
            return n.clone();
        };
        if main.node_type != DesignNodeType::Component && main.node_type != DesignNodeType::Frame {
            return n.clone();
        }
        fn clone_node(inst: &DesignNode, m: &DesignNode) -> DesignNode {
            let ov = inst.overrides.as_ref().and_then(|o| o.get(&m.id));
            let mut c = m.clone();
            c.id = format!("{}/{}", inst.id, m.id);
            if let Some(ref kids) = m.children {
                c.children = Some(kids.iter().map(|k| clone_node(inst, k)).collect());
            }
            if let Some(ov) = ov {
                if let Some(ref fill) = ov.fill {
                    c.fill = Some(fill.clone());
                }
                if let Some(vis) = ov.visible {
                    c.visible = Some(vis);
                }
                if let Some(ref txt) = ov.text
                    && c.node_type == DesignNodeType::Text
                    && let Some(first_p) = c.paragraphs.as_ref().and_then(|ps| ps.first())
                    && let Some(first_r) = first_p.runs.first()
                {
                    let mut r = first_r.clone();
                    r.text = txt.clone();
                    let mut p = first_p.clone();
                    p.runs = vec![r];
                    c.paragraphs = Some(vec![p]);
                }
            }
            c
        }
        let mut root = clone_node(n, main);
        if main.auto_layout.is_none()
            && (n.w != main.w || n.h != main.h)
            && let Some(kids) = root.children
        {
            root.children = Some(
                kids.iter()
                    .map(|c| constrain(c, main.w, main.h, n.w, n.h))
                    .collect(),
            );
        }
        root.id = n.id.clone();
        root.node_type = DesignNodeType::Frame;
        root.x = n.x;
        root.y = n.y;
        root.w = n.w;
        root.h = n.h;
        root.sizing = n.sizing.clone().or_else(|| main.sizing.clone());
        root.name = n.name.clone().or_else(|| main.name.clone());
        root.rotation = n.rotation;
        root.opacity = n.opacity;
        root
    }

    fn flow_kids(n: &DesignNode) -> Vec<DesignNode> {
        n.children
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|c| {
                c.node_type != DesignNodeType::Connector
                    && !c.absolute.unwrap_or(false)
                    && c.visible != Some(false)
            })
            .cloned()
            .collect()
    }

    fn sizing_w(n: &DesignNode) -> &str {
        n.sizing
            .as_ref()
            .and_then(|s| s.w.as_deref())
            .unwrap_or("fixed")
    }

    fn sizing_h(n: &DesignNode) -> &str {
        n.sizing
            .as_ref()
            .and_then(|s| s.h.as_deref())
            .unwrap_or("fixed")
    }

    pub fn hug_w(&self, node: &DesignNode) -> f64 {
        let n = self.expand(node);
        if n.node_type == DesignNodeType::Text {
            return wrap_text(n.paragraphs.as_deref().unwrap_or(&[]), f64::INFINITY).width;
        }
        if n.node_type == DesignNodeType::Connector {
            return 0.0;
        }
        let Some(ref al) = n.auto_layout else {
            return n.w;
        };
        let pad = al.padding.as_deref().unwrap_or(&[]);
        let pr = pad.get(1).copied().unwrap_or(0.0);
        let pl = pad.get(3).copied().unwrap_or(0.0);
        let gap = al.gap.unwrap_or(0.0);
        let kids = Self::flow_kids(&n);
        let ws: Vec<f64> = kids
            .iter()
            .map(|c| {
                if Self::sizing_w(c) == "fill" {
                    if al.direction == "horizontal" {
                        self.hug_w(c)
                    } else {
                        0.0
                    }
                } else {
                    self.width_of(c)
                }
            })
            .collect();
        let body = if al.direction == "horizontal" {
            ws.iter().sum::<f64>() + gap * (ws.len().saturating_sub(1) as f64)
        } else {
            ws.into_iter().fold(0.0_f64, f64::max)
        };
        pl + pr + body
    }

    pub fn width_of(&self, n: &DesignNode) -> f64 {
        if n.node_type == DesignNodeType::Connector {
            return 0.0;
        }
        if Self::sizing_w(n) == "hug" {
            self.hug_w(n)
        } else {
            n.w
        }
    }

    pub fn hug_h(&self, node: &DesignNode, w: f64) -> f64 {
        let n = self.expand(node);
        if n.node_type == DesignNodeType::Text {
            return wrap_text(n.paragraphs.as_deref().unwrap_or(&[]), w).height;
        }
        if n.node_type == DesignNodeType::Connector {
            return 0.0;
        }
        let Some(ref al) = n.auto_layout else {
            return n.h;
        };
        let placed = self.child_boxes(&n, al, w, None);
        let pad = al.padding.as_deref().unwrap_or(&[]);
        let pt = pad.first().copied().unwrap_or(0.0);
        let pb = pad.get(2).copied().unwrap_or(0.0);
        let gap = al.gap.unwrap_or(0.0);
        let hs: Vec<f64> = placed.iter().map(|(_, b)| b.h).collect();
        let body = if al.direction == "vertical" {
            hs.iter().sum::<f64>() + gap * (hs.len().saturating_sub(1) as f64)
        } else {
            hs.into_iter().fold(0.0_f64, f64::max)
        };
        pt + pb + body
    }

    pub fn height_of(&self, n: &DesignNode, w: f64) -> f64 {
        if n.node_type == DesignNodeType::Connector {
            return 0.0;
        }
        if Self::sizing_h(n) == "hug" {
            self.hug_h(n, w)
        } else {
            n.h
        }
    }

    fn child_boxes(
        &self,
        n: &DesignNode,
        al: &DesignAutoLayout,
        w: f64,
        h: Option<f64>,
    ) -> Vec<(DesignNode, Box2D)> {
        let kids = Self::flow_kids(n);
        let pad = al.padding.as_deref().unwrap_or(&[]);
        let pt = pad.first().copied().unwrap_or(0.0);
        let pr = pad.get(1).copied().unwrap_or(0.0);
        let pb = pad.get(2).copied().unwrap_or(0.0);
        let pl = pad.get(3).copied().unwrap_or(0.0);
        let base_gap = al.gap.unwrap_or(0.0);
        let inner_w = w - pl - pr;
        let horiz = al.direction == "horizontal";

        let widths: Vec<f64> = if horiz {
            let fixed: Vec<Option<f64>> = kids
                .iter()
                .map(|c| {
                    if Self::sizing_w(c) == "fill" {
                        None
                    } else {
                        Some(self.width_of(c))
                    }
                })
                .collect();
            let fills = fixed.iter().filter(|x| x.is_none()).count();
            let used: f64 = fixed.iter().flatten().sum::<f64>()
                + base_gap * (kids.len().saturating_sub(1) as f64);
            let share = if fills > 0 {
                (inner_w - used).max(0.0) / fills as f64
            } else {
                0.0
            };
            fixed.into_iter().map(|x| x.unwrap_or(share)).collect()
        } else {
            kids.iter()
                .map(|c| {
                    if Self::sizing_w(c) == "fill" {
                        inner_w.max(0.0)
                    } else {
                        self.width_of(c)
                    }
                })
                .collect()
        };

        let inner_h = h.map(|hv| hv - pt - pb);
        let mut opt_h: Vec<Option<f64>> = kids
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let s = Self::sizing_h(c);
                if s == "hug" {
                    Some(self.hug_h(c, widths[idx]))
                } else if s == "fill" {
                    if horiz {
                        Some(inner_h.unwrap_or(c.h))
                    } else {
                        None
                    }
                } else {
                    Some(c.h)
                }
            })
            .collect();
        if !horiz {
            let fills = opt_h.iter().filter(|x| x.is_none()).count();
            let used: f64 = opt_h.iter().flatten().sum::<f64>()
                + base_gap * (kids.len().saturating_sub(1) as f64);
            let share = match inner_h {
                Some(ih) if fills > 0 => (ih - used).max(0.0) / fills as f64,
                _ => 0.0,
            };
            opt_h = opt_h
                .into_iter()
                .map(|x| Some(x.unwrap_or(share)))
                .collect();
        }
        let hs: Vec<f64> = opt_h.into_iter().map(|x| x.unwrap_or(0.0)).collect();
        let main_sizes = if horiz { &widths } else { &hs };
        let total: f64 =
            main_sizes.iter().sum::<f64>() + base_gap * (kids.len().saturating_sub(1) as f64);
        let main_inner = if horiz {
            inner_w
        } else {
            inner_h.unwrap_or(total)
        };
        let mut gap = base_gap;
        let mut start = 0.0;
        match al.justify.as_deref() {
            Some("center") => start = (main_inner - total) / 2.0,
            Some("end") => start = main_inner - total,
            Some("space-between") if kids.len() > 1 => {
                gap = (main_inner - (total - base_gap * (kids.len() - 1) as f64))
                    / (kids.len() - 1) as f64;
            }
            _ => {}
        }
        let cross_inner = if horiz {
            inner_h.unwrap_or_else(|| hs.iter().copied().fold(0.0_f64, f64::max))
        } else {
            inner_w
        };
        let mut pos = start;
        kids.into_iter()
            .enumerate()
            .map(|(idx, c)| {
                let cw = widths[idx];
                let ch = hs[idx];
                let cross = if horiz { ch } else { cw };
                let off = match al.align.as_deref() {
                    Some("center") => (cross_inner - cross) / 2.0,
                    Some("end") => cross_inner - cross,
                    _ => 0.0,
                };
                let b = if horiz {
                    Box2D::new(pl + pos, pt + off, cw, ch)
                } else {
                    Box2D::new(pl + off, pt + pos, cw, ch)
                };
                pos += (if horiz { cw } else { ch }) + gap;
                (c, b)
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_text_ops(
        &self,
        paragraphs: &[DesignParagraph],
        b: Box2D,
        inset: f64,
        valign: &str,
        mode: DesignMode,
        ops: &mut Vec<DrawOp>,
        el: &str,
        default_color: &str,
    ) -> f64 {
        let inner_w = b.w - 2.0 * inset;
        let wrapped = wrap_text(paragraphs, inner_w);
        let avail = b.h - 2.0 * inset;
        let shift = match valign {
            "middle" => (avail - wrapped.height) / 2.0,
            "bottom" => avail - wrapped.height,
            _ => 0.0,
        };
        let mut highlights: Vec<DrawOp> = Vec::new();
        let mut text_out: Vec<DrawOp> = Vec::new();
        let f400 = metrics::face(400, false);

        for l in &wrapped.lines {
            let baseline = b.y
                + inset
                + shift
                + l.y
                + (l.lh - (f400.asc + f400.desc) * l.max_size) / 2.0
                + f400.asc * l.max_size;
            let used_w = if let Some(last) = l.pieces.last() {
                let trimmed = last.text.trim_end();
                last.x
                    + metrics::measure(
                        trimmed,
                        last.run.effective_weight(),
                        last.run.italic.unwrap_or(false),
                        last.run.size,
                    )
            } else {
                0.0
            };
            let room = inner_w - l.left - used_w;
            let dx = match l.align.as_str() {
                "center" => room / 2.0,
                "right" => room,
                _ => 0.0,
            };
            let gaps = if l.align == "justify" && !l.last && room > 0.0 && l.pieces.len() > 1 {
                l.pieces[..l.pieces.len() - 1]
                    .iter()
                    .filter(|pc| pc.text.ends_with(' '))
                    .count()
            } else {
                0
            };
            let per = if gaps > 0 { room / gaps as f64 } else { 0.0 };
            let mut spread = 0.0;

            if let Some((ref glyph, bx, ref brun)) = l.bullet
                && l.pieces.iter().any(|pc| !pc.text.trim().is_empty())
            {
                let fill = self
                    .resolve_color(brun.color.as_deref(), mode)
                    .unwrap_or_else(|| default_color.to_string());
                text_out.push(DrawOp::Text {
                    x: round2(b.x + inset + bx),
                    y: round2(baseline),
                    text: glyph.clone(),
                    weight: 400,
                    italic: false,
                    size: brun.size,
                    fill,
                    opacity: 1.0,
                    el: el.to_string(),
                });
            }

            for pc in &l.pieces {
                let px = b.x + inset + l.left + dx + pc.x + spread;
                if per > 0.0 && pc.text.ends_with(' ') {
                    spread += per;
                }
                let text = pc.text.trim_end();
                if text.trim().is_empty() {
                    continue;
                }
                let r = &pc.run;
                let wt = r.effective_weight();
                let it = r.italic.unwrap_or(false);
                let tw = metrics::measure(text, wt, it, r.size);
                let fill = self
                    .resolve_color(r.color.as_deref(), mode)
                    .unwrap_or_else(|| default_color.to_string());
                let fm = metrics::face(wt, it);
                if let Some(ref hl) = r.highlight
                    && let Some(hl_color) = self.resolve_color(Some(hl), mode)
                {
                    highlights.push(DrawOp::Rect {
                        x: round2(px),
                        y: round2(baseline - fm.asc * r.size),
                        w: round2(tw),
                        h: round2((fm.asc + fm.desc) * r.size),
                        r: 0.0,
                        fill: Some(DesignResolvedPaint::Color(hl_color)),
                        stroke: None,
                        sw: 0.0,
                        dash: Vec::new(),
                        opacity: 1.0,
                        el: el.to_string(),
                    });
                }
                text_out.push(DrawOp::Text {
                    x: round2(px),
                    y: round2(baseline),
                    text: text.to_string(),
                    weight: wt,
                    italic: it,
                    size: r.size,
                    fill: fill.clone(),
                    opacity: 1.0,
                    el: el.to_string(),
                });
                if r.underline == Some(true) {
                    text_out.push(DrawOp::Rect {
                        x: round2(px),
                        y: round2(baseline + fm.underline.pos * r.size),
                        w: round2(tw),
                        h: round2(fm.underline.thick * r.size),
                        r: 0.0,
                        fill: Some(DesignResolvedPaint::Color(fill.clone())),
                        stroke: None,
                        sw: 0.0,
                        dash: Vec::new(),
                        opacity: 1.0,
                        el: el.to_string(),
                    });
                }
                if r.strike == Some(true) {
                    text_out.push(DrawOp::Rect {
                        x: round2(px),
                        y: round2(baseline - fm.strike.pos * r.size),
                        w: round2(tw),
                        h: round2(fm.strike.thick * r.size),
                        r: 0.0,
                        fill: Some(DesignResolvedPaint::Color(fill)),
                        stroke: None,
                        sw: 0.0,
                        dash: Vec::new(),
                        opacity: 1.0,
                        el: el.to_string(),
                    });
                }
            }
        }
        ops.extend(highlights);
        ops.extend(text_out);
        wrapped.height
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_node(
        &mut self,
        node: &DesignNode,
        ax: f64,
        ay: f64,
        w: f64,
        h: f64,
        in_mode: DesignMode,
        ops: &mut Vec<DrawOp>,
    ) {
        if node.visible == Some(false) || node.node_type == DesignNodeType::Connector {
            return;
        }
        let id = node.id.clone();
        let n = self.expand(node);
        let mode = n.mode.unwrap_or(in_mode);
        let b = Box2D::new(ax, ay, w, h);
        self.boxes.insert(id.clone(), b);
        if let Some(rot) = n.rotation
            && rot != 0.0
        {
            self.rotations.insert(id.clone(), rot);
        }

        let op0 = ops.len();
        let has_rot = n.rotation.unwrap_or(0.0) != 0.0;
        if has_rot {
            ops.push(DrawOp::Rotate {
                deg: n.rotation.unwrap_or(0.0),
                cx: ax + w / 2.0,
                cy: ay + h / 2.0,
            });
        }

        let st_color = self.resolve_color(n.stroke.as_deref(), mode);
        let st_width = if st_color.is_some() {
            n.stroke_width.unwrap_or(1.0)
        } else {
            0.0
        };
        let st_dash = if st_color.is_some() {
            dash_lengths(n.dash.as_deref(), st_width)
        } else {
            Vec::new()
        };

        match n.node_type {
            DesignNodeType::Frame | DesignNodeType::Component | DesignNodeType::Section => {
                let fill = self.resolve_paint(n.fill.as_ref(), mode);
                let is_section = n.node_type == DesignNodeType::Section;
                let r = if is_section {
                    8.0
                } else {
                    n.radius.unwrap_or(0.0)
                };
                if fill.is_some() || (!is_section && st_color.is_some()) {
                    ops.push(DrawOp::Rect {
                        x: ax,
                        y: ay,
                        w,
                        h,
                        r,
                        fill,
                        stroke: if is_section { None } else { st_color },
                        sw: if is_section { 0.0 } else { st_width },
                        dash: if is_section { Vec::new() } else { st_dash },
                        opacity: 1.0,
                        el: id.clone(),
                    });
                }
                if is_section {
                    let sec_color = self
                        .resolve_color(Some("$text-secondary"), mode)
                        .unwrap_or_else(|| "#9A9AAE".to_string());
                    ops.push(DrawOp::Text {
                        x: ax + 16.0,
                        y: ay + 28.0,
                        text: n.name.clone().unwrap_or_else(|| "Section".to_string()),
                        weight: 600,
                        italic: false,
                        size: 14.0,
                        fill: sec_color,
                        opacity: 1.0,
                        el: id.clone(),
                    });
                }
                let should_clip = !is_section && n.clip.unwrap_or(false);
                if should_clip {
                    ops.push(DrawOp::Clip {
                        x: ax,
                        y: ay,
                        w,
                        h,
                        r,
                    });
                }
                self.draw_children(&n, b, mode, ops);
                if should_clip {
                    ops.push(DrawOp::Unclip);
                }
            }
            DesignNodeType::Group => {
                self.draw_children(&n, b, mode, ops);
            }
            DesignNodeType::Shape => {
                let fill = self.resolve_paint(n.fill.as_ref(), mode);
                let shape_str = n.shape.as_deref().unwrap_or("rect");
                let mut text_box = b;
                if shape_str == "ellipse" {
                    ops.push(DrawOp::Ellipse {
                        x: ax,
                        y: ay,
                        w,
                        h,
                        fill,
                        stroke: st_color,
                        sw: st_width,
                        dash: st_dash,
                        opacity: 1.0,
                        el: id.clone(),
                    });
                } else if shape_str == "rect" || shape_str == "roundRect" {
                    let r = if shape_str == "roundRect" {
                        n.radius.unwrap_or(8.0).min(w / 2.0).min(h / 2.0)
                    } else {
                        0.0
                    };
                    ops.push(DrawOp::Rect {
                        x: ax,
                        y: ay,
                        w,
                        h,
                        r,
                        fill,
                        stroke: st_color,
                        sw: st_width,
                        dash: st_dash,
                        opacity: 1.0,
                        el: id.clone(),
                    });
                } else {
                    let g = shapes::geometry(shape_str, b, n.radius.unwrap_or(8.0));
                    ops.push(DrawOp::Path {
                        d: shapes::svg_path(&g.segs),
                        box_: b,
                        fill,
                        stroke: st_color,
                        sw: st_width,
                        dash: st_dash,
                        cap: None,
                        join: None,
                        opacity: 1.0,
                        el: id.clone(),
                    });
                    text_box = g.text;
                }
                if let Some(ref st) = n.shape_text {
                    let def = self
                        .resolve_color(Some("$text"), mode)
                        .unwrap_or_else(|| "#ECECF1".to_string());
                    self.emit_text_ops(
                        &st.paragraphs,
                        text_box,
                        SHAPE_INSET,
                        st.valign.as_deref().unwrap_or("middle"),
                        mode,
                        ops,
                        &id,
                        &def,
                    );
                }
            }
            DesignNodeType::Path => {
                let offset_d = offset_path_d(n.d.as_deref().unwrap_or(""), ax, ay);
                let fill = self.resolve_paint(n.fill.as_ref(), mode);
                ops.push(DrawOp::Path {
                    d: offset_d,
                    box_: b,
                    fill,
                    stroke: st_color,
                    sw: st_width,
                    dash: st_dash,
                    cap: n.cap.clone(),
                    join: n.join.clone(),
                    opacity: 1.0,
                    el: id.clone(),
                });
            }
            DesignNodeType::Text => {
                let def = self
                    .resolve_color(Some("$text"), mode)
                    .unwrap_or_else(|| "#ECECF1".to_string());
                let height = self.emit_text_ops(
                    n.paragraphs.as_deref().unwrap_or(&[]),
                    b,
                    0.0,
                    n.valign.as_deref().unwrap_or("top"),
                    mode,
                    ops,
                    &id,
                    &def,
                );
                if height > h + 0.5 {
                    self.overflow.insert(id.clone());
                }
            }
            DesignNodeType::Image => {
                if let Some(aid) = n.asset.as_deref() {
                    if let Some(a) = self.design.assets.get(aid) {
                        let c = n.crop.unwrap_or_default();
                        let mut sx = c.l * a.w as f64;
                        let mut sy = c.t * a.h as f64;
                        let mut sw = (1.0 - c.l - c.r) * a.w as f64;
                        let mut sh = (1.0 - c.t - c.b) * a.h as f64;
                        let mut dest = b;
                        let fit = n.fit.as_deref().unwrap_or("cover");
                        if fit == "cover" {
                            let k = (w / sw.max(1.0)).max(h / sh.max(1.0));
                            let vw = w / k;
                            let vh = h / k;
                            sx += (sw - vw) / 2.0;
                            sy += (sh - vh) / 2.0;
                            sw = vw;
                            sh = vh;
                        } else if fit == "contain" {
                            let k = (w / sw.max(1.0)).min(h / sh.max(1.0));
                            dest = Box2D::new(
                                ax + (w - sw * k) / 2.0,
                                ay + (h - sh * k) / 2.0,
                                sw * k,
                                sh * k,
                            );
                        }
                        let alt = n.alt.clone().or_else(|| a.alt.clone()).unwrap_or_default();
                        ops.push(DrawOp::Image {
                            asset: aid.to_string(),
                            x: dest.x,
                            y: dest.y,
                            w: dest.w,
                            h: dest.h,
                            r: n.radius.unwrap_or(0.0),
                            src: Box2D::new(round2(sx), round2(sy), round2(sw), round2(sh)),
                            iw: a.w,
                            ih: a.h,
                            alt,
                            opacity: 1.0,
                            el: id.clone(),
                        });
                    } else {
                        ops.push(DrawOp::Rect {
                            x: ax,
                            y: ay,
                            w,
                            h,
                            r: n.radius.unwrap_or(0.0),
                            fill: Some(DesignResolvedPaint::Color("#E5E7EB".to_string())),
                            stroke: None,
                            sw: 0.0,
                            dash: Vec::new(),
                            opacity: 1.0,
                            el: id.clone(),
                        });
                    }
                } else {
                    ops.push(DrawOp::Rect {
                        x: ax,
                        y: ay,
                        w,
                        h,
                        r: n.radius.unwrap_or(0.0),
                        fill: Some(DesignResolvedPaint::Color("#E5E7EB".to_string())),
                        stroke: None,
                        sw: 0.0,
                        dash: Vec::new(),
                        opacity: 1.0,
                        el: id.clone(),
                    });
                }
            }
            DesignNodeType::Sticky => {
                let bg_hex = sticky_color_hex(n.sticky_color.as_deref().unwrap_or("yellow"));
                ops.push(DrawOp::Rect {
                    x: ax,
                    y: ay,
                    w,
                    h,
                    r: 4.0,
                    fill: Some(DesignResolvedPaint::Color(bg_hex.to_string())),
                    stroke: None,
                    sw: 0.0,
                    dash: Vec::new(),
                    opacity: 1.0,
                    el: id.clone(),
                });
                let mut paras = vec![DesignParagraph {
                    runs: vec![DesignRun {
                        text: n.sticky_text.clone().unwrap_or_default(),
                        size: 14.0,
                        weight: Some(500),
                        bold: None,
                        italic: None,
                        underline: None,
                        strike: None,
                        color: Some(STICKY_TEXT.to_string()),
                        highlight: None,
                    }],
                    align: None,
                    bullet: None,
                    level: None,
                    space_before: None,
                    line_spacing: None,
                }];
                if let Some(ref author) = n.author
                    && !author.is_empty()
                {
                    paras.push(DesignParagraph {
                        runs: vec![DesignRun {
                            text: author.clone(),
                            size: 11.0,
                            weight: None,
                            bold: None,
                            italic: None,
                            underline: None,
                            strike: None,
                            color: Some(STICKY_TEXT.to_string()),
                            highlight: None,
                        }],
                        align: None,
                        bullet: None,
                        level: None,
                        space_before: Some(6.0),
                        line_spacing: None,
                    });
                }
                self.emit_text_ops(&paras, b, STICKY_INSET, "top", mode, ops, &id, STICKY_TEXT);
            }
            DesignNodeType::Instance | DesignNodeType::Connector => {}
        }

        if has_rot {
            ops.push(DrawOp::Unrotate);
        }
        if let Some(op_alpha) = n.opacity
            && op_alpha < 1.0
        {
            for op in &mut ops[op0..] {
                let cur = std::mem::replace(op, DrawOp::Unclip);
                *op = multiply_opacity(cur, op_alpha);
            }
        }
    }

    fn draw_children(&mut self, n: &DesignNode, b: Box2D, mode: DesignMode, ops: &mut Vec<DrawOp>) {
        let placed = n
            .auto_layout
            .as_ref()
            .map(|al| self.child_boxes(n, al, b.w, Some(b.h)))
            .unwrap_or_default();
        let by_id: HashMap<String, Box2D> = placed
            .into_iter()
            .map(|(child, cb)| (child.id, cb))
            .collect();
        let children = n.children.as_deref().unwrap_or(&[]);
        let mut conns: Vec<&DesignNode> = Vec::new();
        for c in children {
            if c.node_type == DesignNodeType::Connector {
                conns.push(c);
                continue;
            }
            if let Some(&cb) = by_id.get(&c.id) {
                self.local.insert(c.id.clone(), cb);
                self.draw_node(c, b.x + cb.x, b.y + cb.y, cb.w, cb.h, mode, ops);
            } else {
                let cw = self.width_of(c);
                let ch = self.height_of(c, cw);
                self.local
                    .insert(c.id.clone(), Box2D::new(c.x, c.y, cw, ch));
                self.draw_node(c, b.x + c.x, b.y + c.y, cw, ch, mode, ops);
            }
        }
        let parent_bg = match n.fill.as_ref() {
            Some(DesignPaint::Color(c)) => self.resolve_color(Some(c), mode),
            _ => None,
        };
        for c in conns {
            self.draw_connector(c, mode, ops, parent_bg.as_deref(), children, b.x, b.y);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_connector(
        &self,
        c: &DesignNode,
        mode: DesignMode,
        ops: &mut Vec<DrawOp>,
        bg: Option<&str>,
        siblings: &[DesignNode],
        origin_x: f64,
        origin_y: f64,
    ) {
        if c.visible == Some(false) {
            return;
        }
        let (Some(from_end), Some(to_end)) = (&c.from, &c.to) else {
            return;
        };
        let (Some(&fb), Some(&tb)) = (self.boxes.get(&from_end.node), self.boxes.get(&to_end.node))
        else {
            return;
        };

        let ends: HashSet<&str> = [from_end.node.as_str(), to_end.node.as_str()]
            .into_iter()
            .collect();
        let mut obstacles: Vec<Box2D> = Vec::new();

        fn contains_any(item: &DesignNode, ids: &HashSet<&str>) -> bool {
            item.children
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|ch| ids.contains(ch.id.as_str()) || contains_any(ch, ids))
        }
        fn collect_obstacles(
            list: &[DesignNode],
            ends: &HashSet<&str>,
            boxes: &BTreeMap<String, Box2D>,
            out: &mut Vec<Box2D>,
        ) {
            for item in list {
                if item.node_type == DesignNodeType::Connector
                    || item.visible == Some(false)
                    || ends.contains(item.id.as_str())
                {
                    continue;
                }
                if contains_any(item, ends) {
                    collect_obstacles(item.children.as_deref().unwrap_or(&[]), ends, boxes, out);
                } else if let Some(&bx) = boxes.get(&item.id) {
                    out.push(bx);
                }
            }
        }
        collect_obstacles(siblings, &ends, &self.boxes, &mut obstacles);

        let outline_of = |id: &str| -> &'static str {
            let Some(&n) = self.node_index.get(id) else {
                return "box";
            };
            if n.node_type != DesignNodeType::Shape {
                return "box";
            }
            match n.shape.as_deref() {
                Some("diamond") => "diamond",
                Some("ellipse") => "ellipse",
                _ => "box",
            }
        };

        let stored: Option<Vec<Pt2D>> = c.points.as_ref().map(|pairs| {
            pairs
                .iter()
                .filter_map(|pair| {
                    if pair.len() >= 2 {
                        Some(Pt2D::new(origin_x + pair[0], origin_y + pair[1]))
                    } else {
                        None
                    }
                })
                .collect()
        });

        let pts = connector_path(
            fb,
            tb,
            from_end.anchor.as_deref(),
            to_end.anchor.as_deref(),
            outline_of(&from_end.node),
            outline_of(&to_end.node),
            c.route.as_deref() == Some("straight"),
            stored.as_deref(),
            &obstacles,
        );
        if pts.len() < 2 {
            return;
        }

        let stroke = self
            .resolve_color(Some(c.stroke.as_deref().unwrap_or("$text-secondary")), mode)
            .unwrap_or_else(|| "#9A9AAE".to_string());
        let sw = c.stroke_width.unwrap_or(1.5);
        let arrow_len = 10.0;
        let mut line = pts.clone();
        let mut heads: Vec<DrawOp> = Vec::new();

        let mut make_head = |tip: Pt2D, from: Pt2D, kind: &str| -> Option<Pt2D> {
            if kind == "none" {
                return None;
            }
            let len = (tip.x - from.x).hypot(tip.y - from.y).max(1.0);
            let ux = (tip.x - from.x) / len;
            let uy = (tip.y - from.y) / len;
            if kind == "dot" {
                heads.push(DrawOp::Ellipse {
                    x: tip.x - 3.5,
                    y: tip.y - 3.5,
                    w: 7.0,
                    h: 7.0,
                    fill: Some(DesignResolvedPaint::Color(stroke.clone())),
                    stroke: None,
                    sw: 0.0,
                    dash: Vec::new(),
                    opacity: 1.0,
                    el: c.id.clone(),
                });
                return None;
            }
            let adjusted = Pt2D::new(tip.x - ux * arrow_len * 0.8, tip.y - uy * arrow_len * 0.8);
            let bx = tip.x - ux * arrow_len;
            let by = tip.y - uy * arrow_len;
            let half = arrow_len * 0.45;
            let d = format!(
                "M{} {} L{} {} L{} {} Z",
                round2(tip.x),
                round2(tip.y),
                round2(bx - uy * half),
                round2(by + ux * half),
                round2(bx + uy * half),
                round2(by - ux * half)
            );
            heads.push(DrawOp::Path {
                d,
                box_: Box2D::new(
                    tip.x - arrow_len,
                    tip.y - arrow_len,
                    2.0 * arrow_len,
                    2.0 * arrow_len,
                ),
                fill: Some(DesignResolvedPaint::Color(stroke.clone())),
                stroke: None,
                sw: 0.0,
                dash: Vec::new(),
                cap: None,
                join: None,
                opacity: 1.0,
                el: c.id.clone(),
            });
            Some(adjusted)
        };

        let last = pts.len() - 1;
        if let Some(adj) = make_head(
            pts[last],
            pts[last - 1],
            c.end_arrow.as_deref().unwrap_or("arrow"),
        ) {
            line[last] = adj;
        }
        if let Some(adj) = make_head(pts[0], pts[1], c.start_arrow.as_deref().unwrap_or("none")) {
            line[0] = adj;
        }
        ops.push(DrawOp::Polyline {
            points: line,
            stroke: stroke.clone(),
            sw,
            dash: dash_lengths(c.dash.as_deref(), sw),
            join: Some("round".to_string()),
            opacity: 1.0,
            el: c.id.clone(),
        });
        ops.extend(heads);

        if let Some(ref label) = c.label
            && !label.is_empty()
        {
            let mut best_len = 0.0;
            let mut best_idx = 1;
            for i in 1..pts.len() {
                let l = (pts[i].x - pts[i - 1].x).hypot(pts[i].y - pts[i - 1].y);
                if l > best_len {
                    best_len = l;
                    best_idx = i;
                }
            }
            let mx = (pts[best_idx].x + pts[best_idx - 1].x) / 2.0;
            let my = (pts[best_idx].y + pts[best_idx - 1].y) / 2.0;
            let size = 12.0;
            let tw = metrics::measure(label, 400, false, size);
            let pill_fill = bg
                .map(ToOwned::to_owned)
                .or_else(|| self.resolve_color(Some("$bg"), mode))
                .unwrap_or_else(|| "#0C0C10".to_string());
            ops.push(DrawOp::Rect {
                x: round2(mx - tw / 2.0 - 6.0),
                y: round2(my - 10.0),
                w: round2(tw + 12.0),
                h: 20.0,
                r: 4.0,
                fill: Some(DesignResolvedPaint::Color(pill_fill)),
                stroke: None,
                sw: 0.0,
                dash: Vec::new(),
                opacity: 1.0,
                el: c.id.clone(),
            });
            let f = metrics::face(400, false);
            let text_fill = self
                .resolve_color(Some("$text-secondary"), mode)
                .unwrap_or_else(|| "#9A9AAE".to_string());
            ops.push(DrawOp::Text {
                x: round2(mx - tw / 2.0),
                y: round2(my - 10.0 + (20.0 - (f.asc + f.desc) * size) / 2.0 + f.asc * size),
                text: label.clone(),
                weight: 400,
                italic: false,
                size,
                fill: text_fill,
                opacity: 1.0,
                el: c.id.clone(),
            });
        }
    }

    pub fn layout_page(&mut self, page: &DesignPage) -> LaidPage {
        self.boxes.clear();
        self.rotations.clear();
        self.local.clear();
        self.overflow.clear();
        let mut laid_nodes: Vec<LaidNode> = Vec::new();
        let mut conns: Vec<&DesignNode> = Vec::new();
        let mut x0 = f64::INFINITY;
        let mut y0 = f64::INFINITY;
        let mut x1 = f64::NEG_INFINITY;
        let mut y1 = f64::NEG_INFINITY;

        for n in &page.children {
            if n.node_type == DesignNodeType::Connector {
                conns.push(n);
                continue;
            }
            if n.visible == Some(false) {
                continue;
            }
            let w = self.width_of(n);
            let h = self.height_of(n, w);
            let mut ops = Vec::new();
            let b = Box2D::new(n.x, n.y, w, h);
            self.local.insert(n.id.clone(), b);
            self.draw_node(n, n.x, n.y, w, h, self.design.mode, &mut ops);
            let rb = render_bounds(&ops, b);
            laid_nodes.push(LaidNode {
                id: n.id.clone(),
                box_: b,
                render_bounds: rb,
                ops,
            });
            x0 = x0.min(b.x);
            y0 = y0.min(b.y);
            x1 = x1.max(b.x + b.w);
            y1 = y1.max(b.y + b.h);
        }

        let mut conn_ops = Vec::new();
        let page_bg = self.resolve_color(page.background.as_deref(), self.design.mode);
        for c in conns {
            self.draw_connector(
                c,
                self.design.mode,
                &mut conn_ops,
                page_bg.as_deref(),
                &page.children,
                0.0,
                0.0,
            );
        }

        let bounds = if x0.is_finite() {
            Box2D::new(x0, y0, x1 - x0, y1 - y0)
        } else {
            Box2D::new(0.0, 0.0, 0.0, 0.0)
        };

        LaidPage {
            nodes: laid_nodes,
            connectors: conn_ops,
            box_: bounds,
            background: page_bg,
            boxes: self.boxes.clone(),
            rotations: self.rotations.clone(),
            local: self.local.clone(),
            overflow: self.overflow.clone(),
        }
    }

    pub fn settle(design: &DesignDocument) -> DesignDocument {
        let mut engine = DesignLayoutEngine::new(design);
        let mut out = design.clone();
        for pi in 0..out.pages.len() {
            let laid = engine.layout_page(&design.pages[pi]);
            fn fix(n: &DesignNode, local: &BTreeMap<String, Box2D>) -> DesignNode {
                let mut m = n.clone();
                if let Some(ref kids) = m.children {
                    m.children = Some(kids.iter().map(|k| fix(k, local)).collect());
                }
                if m.node_type != DesignNodeType::Connector
                    && let Some(&b) = local.get(&m.id)
                {
                    m.x = round2(b.x);
                    m.y = round2(b.y);
                    m.w = round2(b.w);
                    m.h = round2(b.h);
                }
                m
            }
            out.pages[pi].children = out.pages[pi]
                .children
                .iter()
                .map(|n| fix(n, &laid.local))
                .collect();
        }
        out
    }
}
