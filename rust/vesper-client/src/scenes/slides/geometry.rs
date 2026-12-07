//! Preset shape geometry (all 21 shapes), SVG path serialization, image crop/cover math,
//! and arrange/align/distribute/snap/group/editing transforms.
//!
//! Parity with `web/lib/slides/geometry.ts`, `arrange.ts`, `group.ts`, and
//! `macos/Sources/VesperCore/Native/Slides/`.

use std::collections::{HashMap, HashSet};

use super::schema::{
    LINE_HEIGHT_MULTIPLIER, SlCrop, SlFrame, SlShapeKind, SlideElement, SlideGroupElement,
    SlideParagraph, SlideRun, SlideTextBox, new_id,
};

const KAPPA: f64 = 0.552_284_749_8;
const DEG: f64 = std::f64::consts::PI / 180.0;

/// Single path segment in absolute slide coordinates.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum SlPathSeg {
    Move {
        x: f64,
        y: f64,
    },
    Line {
        x: f64,
        y: f64,
    },
    Curve {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x: f64,
        y: f64,
    },
    Close,
}

/// Geometry of a preset shape: outline path segments and inscribed text frame.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlShapeGeom {
    pub segs: Vec<SlPathSeg>,
    pub text: SlFrame,
}

/// Axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SlBox {
    pub l: f64,
    pub t: f64,
    pub r: f64,
    pub b: f64,
}

impl SlBox {
    pub fn frame(self) -> SlFrame {
        SlFrame {
            x: self.l,
            y: self.t,
            w: self.r - self.l,
            h: self.b - self.t,
        }
    }
}

/// Z-order arrangement operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SlZOrder {
    Forward,
    Backward,
    Front,
    Back,
}

/// Alignment operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SlAlignOp {
    Left,
    Center,
    Right,
    Top,
    Middle,
    Bottom,
}

/// Snap-to-guides result for dragging a box.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlSnapResult {
    pub dx: f64,
    pub dy: f64,
    pub guides_x: Vec<f64>,
    pub guides_y: Vec<f64>,
}

// MARK: - Preset Shape Geometry

fn pos(v: f64, a: f64, b: f64) -> f64 {
    if v > 0.0 { a } else { b }
}

fn pin(lo: f64, v: f64, hi: f64) -> f64 {
    v.clamp(lo, hi)
}

fn poly(pts: &[(f64, f64)]) -> Vec<SlPathSeg> {
    let Some(&(fx, fy)) = pts.first() else {
        return Vec::new();
    };
    let mut segs = Vec::with_capacity(pts.len() + 1);
    segs.push(SlPathSeg::Move { x: fx, y: fy });
    for &(x, y) in &pts[1..] {
        segs.push(SlPathSeg::Line { x, y });
    }
    segs.push(SlPathSeg::Close);
    segs
}

fn corner(x0: f64, y0: f64, cx: f64, cy: f64, x1: f64, y1: f64) -> SlPathSeg {
    SlPathSeg::Curve {
        x1: x0 + KAPPA * (cx - x0),
        y1: y0 + KAPPA * (cy - y0),
        x2: x1 + KAPPA * (cx - x1),
        y2: y1 + KAPPA * (cy - y1),
        x: x1,
        y: y1,
    }
}

fn ellipse_segs(cx: f64, cy: f64, rx: f64, ry: f64, reverse: bool) -> Vec<SlPathSeg> {
    let pts = if reverse {
        [
            (cx + rx, cy),
            (cx, cy - ry),
            (cx - rx, cy),
            (cx, cy + ry),
            (cx + rx, cy),
        ]
    } else {
        [
            (cx + rx, cy),
            (cx, cy + ry),
            (cx - rx, cy),
            (cx, cy - ry),
            (cx + rx, cy),
        ]
    };
    let mut segs = Vec::with_capacity(6);
    segs.push(SlPathSeg::Move {
        x: pts[0].0,
        y: pts[0].1,
    });
    for i in 0..4 {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[i + 1];
        let (c_x, c_y) = if x0 == cx { (x1, y0) } else { (x0, y1) };
        segs.push(corner(x0, y0, c_x, c_y, x1, y1));
    }
    segs.push(SlPathSeg::Close);
    segs
}

struct WedgePts {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
    xl: f64,
    yl: f64,
    xt: f64,
    yt: f64,
    xr: f64,
    yr: f64,
    xb: f64,
    yb: f64,
}

fn wedge(w: f64, h: f64) -> WedgePts {
    let adj1 = -20833.0;
    let adj2 = 62500.0;
    let dx_pos = (w * adj1) / 100_000.0;
    let dy_pos = (h * adj2) / 100_000.0;
    let x_pos = w / 2.0 + dx_pos;
    let y_pos = h / 2.0 + dy_pos;
    let dq = if w == 0.0 { 0.0 } else { (dx_pos * h) / w };
    let dz = dy_pos.abs() - dq.abs();
    let x1 = (w * pos(dx_pos, 7.0, 2.0)) / 12.0;
    let x2 = (w * pos(dx_pos, 10.0, 5.0)) / 12.0;
    let y1 = (h * pos(dy_pos, 7.0, 2.0)) / 12.0;
    let y2 = (h * pos(dy_pos, 10.0, 5.0)) / 12.0;
    WedgePts {
        x1,
        x2,
        y1,
        y2,
        xl: pos(dz, 0.0, pos(dx_pos, 0.0, x_pos)),
        yl: pos(dz, y1, pos(dx_pos, y1, y_pos)),
        xt: pos(dz, pos(dy_pos, x1, x_pos), x1),
        yt: pos(dz, pos(dy_pos, 0.0, y_pos), 0.0),
        xr: pos(dz, w, pos(dx_pos, x_pos, w)),
        yr: pos(dz, y1, pos(dx_pos, y_pos, y1)),
        xb: pos(dz, pos(dy_pos, x_pos, x1), x1),
        yb: pos(dz, pos(dy_pos, y_pos, h), h),
    }
}

pub fn shape_geometry(shape: SlShapeKind, f: SlFrame, radius: f64) -> SlShapeGeom {
    let w = f.w.max(0.001);
    let h = f.h.max(0.001);
    let ss = w.min(h);
    let hc = w / 2.0;
    let vc = h / 2.0;

    let (local_segs, (l, t, r, b)): (Vec<SlPathSeg>, (f64, f64, f64, f64)) = match shape {
        SlShapeKind::Rect => (
            poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]),
            (0.0, 0.0, w, h),
        ),
        SlShapeKind::RoundRect => {
            let rad = radius.min(w / 2.0).min(h / 2.0);
            (
                vec![
                    SlPathSeg::Move { x: rad, y: 0.0 },
                    SlPathSeg::Line { x: w - rad, y: 0.0 },
                    corner(w - rad, 0.0, w, 0.0, w, rad),
                    SlPathSeg::Line { x: w, y: h - rad },
                    corner(w, h - rad, w, h, w - rad, h),
                    SlPathSeg::Line { x: rad, y: h },
                    corner(rad, h, 0.0, h, 0.0, h - rad),
                    SlPathSeg::Line { x: 0.0, y: rad },
                    corner(0.0, rad, 0.0, 0.0, rad, 0.0),
                    SlPathSeg::Close,
                ],
                (0.0, 0.0, w, h),
            )
        }
        SlShapeKind::Ellipse => (ellipse_segs(hc, vc, hc, vc, false), (0.0, 0.0, w, h)),
        SlShapeKind::Triangle => (
            poly(&[(hc, 0.0), (w, h), (0.0, h)]),
            (w / 4.0, vc, 3.0 * w / 4.0, h),
        ),
        SlShapeKind::RtTriangle => (
            poly(&[(0.0, h), (0.0, 0.0), (w, h)]),
            (w / 12.0, 7.0 * h / 12.0, 7.0 * w / 12.0, 11.0 * h / 12.0),
        ),
        SlShapeKind::Diamond => (
            poly(&[(0.0, vc), (hc, 0.0), (w, vc), (hc, h)]),
            (w / 4.0, h / 4.0, 3.0 * w / 4.0, 3.0 * h / 4.0),
        ),
        SlShapeKind::Pentagon => {
            let swd2 = hc * 105_146.0 / 100_000.0;
            let shd2 = vc * 110_557.0 / 100_000.0;
            let svc = vc * 110_557.0 / 100_000.0;
            let dx1 = swd2 * (18.0 * DEG).cos();
            let dx2 = swd2 * (54.0 * DEG).cos();
            let y1 = svc - shd2 * (18.0 * DEG).sin();
            let y2 = svc + shd2 * (54.0 * DEG).sin();
            let it = (y1 * dx2) / dx1;
            (
                poly(&[
                    (hc - dx1, y1),
                    (hc, 0.0),
                    (hc + dx1, y1),
                    (hc + dx2, y2),
                    (hc - dx2, y2),
                ]),
                (hc - dx2, it, hc + dx2, y2),
            )
        }
        SlShapeKind::Hexagon => {
            let max_adj = 50_000.0 * w / ss;
            let a = pin(0.0, 25_000.0, max_adj);
            let shd2 = vc * 115_470.0 / 100_000.0;
            let x1 = ss * a / 100_000.0;
            let dy1 = shd2 * (60.0 * DEG).sin();
            let q1 = -max_adj / 2.0;
            let q2 = a + q1;
            let q3 = pos(q2, 4.0, 2.0);
            let q4 = pos(q2, 3.0, 2.0);
            let q5 = pos(q2, q1, 0.0);
            let q8 = q3 - ((a + q5) / q1) * q4;
            let il = w * q8 / 24.0;
            let it = h * q8 / 24.0;
            (
                poly(&[
                    (0.0, vc),
                    (x1, vc - dy1),
                    (w - x1, vc - dy1),
                    (w, vc),
                    (w - x1, vc + dy1),
                    (x1, vc + dy1),
                ]),
                (il, it, w - il, h - it),
            )
        }
        SlShapeKind::Octagon => {
            let x1 = ss * 29_289.0 / 100_000.0;
            let il = x1 / 2.0;
            (
                poly(&[
                    (0.0, x1),
                    (x1, 0.0),
                    (w - x1, 0.0),
                    (w, x1),
                    (w, h - x1),
                    (w - x1, h),
                    (x1, h),
                    (0.0, h - x1),
                ]),
                (il, il, w - il, h - il),
            )
        }
        SlShapeKind::RightArrow => {
            let a2 = pin(0.0, 50_000.0, 100_000.0 * w / ss);
            let dx1 = ss * a2 / 100_000.0;
            let x1 = w - dx1;
            let dy1 = h / 4.0;
            let y1 = vc - dy1;
            let y2 = vc + dy1;
            let x2 = x1 + (y1 * dx1) / vc;
            (
                poly(&[
                    (0.0, y1),
                    (x1, y1),
                    (x1, 0.0),
                    (w, vc),
                    (x1, h),
                    (x1, y2),
                    (0.0, y2),
                ]),
                (0.0, y1, x2, y2),
            )
        }
        SlShapeKind::LeftArrow => {
            let a2 = pin(0.0, 50_000.0, 100_000.0 * w / ss);
            let dx2 = ss * a2 / 100_000.0;
            let x2 = dx2;
            let dy1 = h / 4.0;
            let y1 = vc - dy1;
            let y2 = vc + dy1;
            let x1 = x2 - (y1 * dx2) / vc;
            (
                poly(&[
                    (0.0, vc),
                    (x2, 0.0),
                    (x2, y1),
                    (w, y1),
                    (w, y2),
                    (x2, y2),
                    (x2, h),
                ]),
                (x1, y1, w, y2),
            )
        }
        SlShapeKind::UpArrow => {
            let a2 = pin(0.0, 50_000.0, 100_000.0 * h / ss);
            let dy2 = ss * a2 / 100_000.0;
            let y2 = dy2;
            let dx1 = w / 4.0;
            let x1 = hc - dx1;
            let x2 = hc + dx1;
            let y1 = y2 - (x1 * dy2) / hc;
            (
                poly(&[
                    (0.0, y2),
                    (hc, 0.0),
                    (w, y2),
                    (x2, y2),
                    (x2, h),
                    (x1, h),
                    (x1, y2),
                ]),
                (x1, y1, x2, h),
            )
        }
        SlShapeKind::DownArrow => {
            let a2 = pin(0.0, 50_000.0, 100_000.0 * h / ss);
            let dy1 = ss * a2 / 100_000.0;
            let y1 = h - dy1;
            let dx1 = w / 4.0;
            let x1 = hc - dx1;
            let x2 = hc + dx1;
            let y2 = y1 + (x1 * dy1) / hc;
            (
                poly(&[
                    (0.0, y1),
                    (x1, y1),
                    (x1, 0.0),
                    (x2, 0.0),
                    (x2, y1),
                    (w, y1),
                    (hc, h),
                ]),
                (x1, 0.0, x2, y2),
            )
        }
        SlShapeKind::Chevron => {
            let a = pin(0.0, 50_000.0, 100_000.0 * w / ss);
            let x1 = ss * a / 100_000.0;
            let x2 = w - x1;
            let dx = x2 - x1;
            (
                poly(&[(0.0, 0.0), (x2, 0.0), (w, vc), (x2, h), (0.0, h), (x1, vc)]),
                (pos(dx, x1, 0.0), 0.0, pos(dx, x2, w), h),
            )
        }
        SlShapeKind::HomePlate => {
            let a = pin(0.0, 50_000.0, 100_000.0 * w / ss);
            let x1 = w - ss * a / 100_000.0;
            (
                poly(&[(0.0, 0.0), (x1, 0.0), (w, vc), (x1, h), (0.0, h)]),
                (0.0, 0.0, (x1 + w) / 2.0, h),
            )
        }
        SlShapeKind::WedgeRectCallout => {
            let wt = wedge(w, h);
            (
                poly(&[
                    (0.0, 0.0),
                    (wt.x1, 0.0),
                    (wt.xt, wt.yt),
                    (wt.x2, 0.0),
                    (w, 0.0),
                    (w, wt.y1),
                    (wt.xr, wt.yr),
                    (w, wt.y2),
                    (w, h),
                    (wt.x2, h),
                    (wt.xb, wt.yb),
                    (wt.x1, h),
                    (0.0, h),
                    (0.0, wt.y2),
                    (wt.xl, wt.yl),
                    (0.0, wt.y1),
                ]),
                (0.0, 0.0, w, h),
            )
        }
        SlShapeKind::WedgeRoundRectCallout => {
            let wt = wedge(w, h);
            let u1 = ss * 16_667.0 / 100_000.0;
            let u2 = w - u1;
            let v2 = h - u1;
            let il = u1 * 29_289.0 / 100_000.0;
            (
                vec![
                    SlPathSeg::Move { x: 0.0, y: u1 },
                    corner(0.0, u1, 0.0, 0.0, u1, 0.0),
                    SlPathSeg::Line { x: wt.x1, y: 0.0 },
                    SlPathSeg::Line { x: wt.xt, y: wt.yt },
                    SlPathSeg::Line { x: wt.x2, y: 0.0 },
                    SlPathSeg::Line { x: u2, y: 0.0 },
                    corner(u2, 0.0, w, 0.0, w, u1),
                    SlPathSeg::Line { x: w, y: wt.y1 },
                    SlPathSeg::Line { x: wt.xr, y: wt.yr },
                    SlPathSeg::Line { x: w, y: wt.y2 },
                    SlPathSeg::Line { x: w, y: v2 },
                    corner(w, v2, w, h, u2, h),
                    SlPathSeg::Line { x: wt.x2, y: h },
                    SlPathSeg::Line { x: wt.xb, y: wt.yb },
                    SlPathSeg::Line { x: wt.x1, y: h },
                    SlPathSeg::Line { x: u1, y: h },
                    corner(u1, h, 0.0, h, 0.0, v2),
                    SlPathSeg::Line { x: 0.0, y: wt.y2 },
                    SlPathSeg::Line { x: wt.xl, y: wt.yl },
                    SlPathSeg::Line { x: 0.0, y: wt.y1 },
                    SlPathSeg::Close,
                ],
                (il, il, w - il, h - il),
            )
        }
        SlShapeKind::Star5 => {
            let a = 19_098.0;
            let swd2 = hc * 105_146.0 / 100_000.0;
            let shd2 = vc * 110_557.0 / 100_000.0;
            let svc = vc * 110_557.0 / 100_000.0;
            let dx1 = swd2 * (18.0 * DEG).cos();
            let dx2 = swd2 * (54.0 * DEG).cos();
            let y1 = svc - shd2 * (18.0 * DEG).sin();
            let y2 = svc + shd2 * (54.0 * DEG).sin();
            let iwd2 = swd2 * a / 50_000.0;
            let ihd2 = shd2 * a / 50_000.0;
            let sdx1 = iwd2 * (18.0 * DEG).cos();
            let sdx2 = iwd2 * (54.0 * DEG).cos();
            let sy1 = svc - ihd2 * (54.0 * DEG).sin();
            let sy2 = svc + ihd2 * (18.0 * DEG).sin();
            let sy3 = svc + ihd2;
            (
                poly(&[
                    (hc - dx1, y1),
                    (hc - sdx2, sy1),
                    (hc, 0.0),
                    (hc + sdx2, sy1),
                    (hc + dx1, y1),
                    (hc + sdx1, sy2),
                    (hc + dx2, y2),
                    (hc, sy3),
                    (hc - dx2, y2),
                    (hc - sdx1, sy2),
                ]),
                (hc - sdx1, sy1, hc + sdx1, sy3),
            )
        }
        SlShapeKind::Plus => {
            let x1 = ss / 4.0;
            let x2 = w - x1;
            let y2 = h - x1;
            let d = w - h;
            (
                poly(&[
                    (0.0, x1),
                    (x1, x1),
                    (x1, 0.0),
                    (x2, 0.0),
                    (x2, x1),
                    (w, x1),
                    (w, y2),
                    (x2, y2),
                    (x2, h),
                    (x1, h),
                    (x1, y2),
                    (0.0, y2),
                ]),
                (
                    pos(d, 0.0, x1),
                    pos(d, x1, 0.0),
                    pos(d, w, x2),
                    pos(d, y2, h),
                ),
            )
        }
        SlShapeKind::Donut => {
            let dr = ss / 4.0;
            let idx = hc * (45.0 * DEG).cos();
            let idy = vc * (45.0 * DEG).sin();
            let mut segs = ellipse_segs(hc, vc, hc, vc, false);
            segs.extend(ellipse_segs(hc, vc, hc - dr, vc - dr, true));
            (segs, (hc - idx, vc - idy, hc + idx, vc + idy))
        }
        SlShapeKind::Heart => {
            let dx1 = w * 49.0 / 48.0;
            let dx2 = w * 10.0 / 48.0;
            let y1 = -h / 3.0;
            let hd4 = h / 4.0;
            (
                vec![
                    SlPathSeg::Move { x: hc, y: hd4 },
                    SlPathSeg::Curve {
                        x1: hc + dx2,
                        y1,
                        x2: hc + dx1,
                        y2: hd4,
                        x: hc,
                        y: h,
                    },
                    SlPathSeg::Curve {
                        x1: hc - dx1,
                        y1: hd4,
                        x2: hc - dx2,
                        y2: y1,
                        x: hc,
                        y: hd4,
                    },
                    SlPathSeg::Close,
                ],
                (w / 6.0, hd4, 5.0 * w / 6.0, 2.0 * h / 3.0),
            )
        }
    };

    let translated = local_segs
        .into_iter()
        .map(|seg| match seg {
            SlPathSeg::Move { x, y } => SlPathSeg::Move {
                x: x + f.x,
                y: y + f.y,
            },
            SlPathSeg::Line { x, y } => SlPathSeg::Line {
                x: x + f.x,
                y: y + f.y,
            },
            SlPathSeg::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => SlPathSeg::Curve {
                x1: x1 + f.x,
                y1: y1 + f.y,
                x2: x2 + f.x,
                y2: y2 + f.y,
                x: x + f.x,
                y: y + f.y,
            },
            SlPathSeg::Close => SlPathSeg::Close,
        })
        .collect();

    SlShapeGeom {
        segs: translated,
        text: SlFrame {
            x: f.x + l,
            y: f.y + t,
            w: r - l,
            h: b - t,
        },
    }
}

pub fn svg_path(segs: &[SlPathSeg]) -> String {
    fn fmt_num(v: f64) -> String {
        if !v.is_finite() {
            return "0".into();
        }
        let r = (v * 100.0).round() / 100.0;
        let r = if r == 0.0 { 0.0 } else { r };
        if r == r.round() && r.abs() < (i64::MAX as f64) {
            (r as i64).to_string()
        } else {
            r.to_string()
        }
    }

    let mut out = String::new();
    for seg in segs {
        match *seg {
            SlPathSeg::Move { x, y } => {
                out.push('M');
                out.push_str(&fmt_num(x));
                out.push(' ');
                out.push_str(&fmt_num(y));
            }
            SlPathSeg::Line { x, y } => {
                out.push('L');
                out.push_str(&fmt_num(x));
                out.push(' ');
                out.push_str(&fmt_num(y));
            }
            SlPathSeg::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                out.push('C');
                out.push_str(&fmt_num(x1));
                out.push(' ');
                out.push_str(&fmt_num(y1));
                out.push(' ');
                out.push_str(&fmt_num(x2));
                out.push(' ');
                out.push_str(&fmt_num(y2));
                out.push(' ');
                out.push_str(&fmt_num(x));
                out.push(' ');
                out.push_str(&fmt_num(y));
            }
            SlPathSeg::Close => out.push('Z'),
        }
    }
    out
}

// MARK: - Layout Geometry Helpers

pub fn line_height(p: &SlideParagraph) -> f64 {
    let max_run = p
        .runs
        .iter()
        .map(|r| r.size)
        .fold(f64::NEG_INFINITY, f64::max);
    let max_run = if max_run.is_finite() { max_run } else { 44.0 };
    max_run * LINE_HEIGHT_MULTIPLIER * p.line_spacing.unwrap_or(1.0)
}

pub fn text_frame(element: &SlideElement) -> SlFrame {
    if let SlideElement::Shape(s) = element
        && s.shape.is_preset()
    {
        return shape_geometry(s.shape, s.frame, 24.0).text;
    }
    element.frame()
}

pub fn image_source(frame: SlFrame, crop: Option<SlCrop>, asset_w: i64, asset_h: i64) -> SlFrame {
    let aw = asset_w.max(0) as f64;
    let ah = asset_h.max(0) as f64;
    if aw <= 0.0 || ah <= 0.0 {
        return SlFrame {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
    }
    let c = crop.unwrap_or_default();
    let cl = if c.l.is_finite() { c.l } else { 0.0 };
    let ct = if c.t.is_finite() { c.t } else { 0.0 };
    let cr = if c.r.is_finite() { c.r } else { 0.0 };
    let cb = if c.b.is_finite() { c.b } else { 0.0 };
    let mut x = cl.max(0.0) * aw;
    let mut y = ct.max(0.0) * ah;
    let mut w = (1.0 - cl - cr).max(0.0) * aw;
    let mut h = (1.0 - ct - cb).max(0.0) * ah;
    if w <= 0.0 || h <= 0.0 {
        return SlFrame { x, y, w, h };
    }
    let fw = frame.w.abs();
    let fh = frame.h.abs();
    if !fw.is_finite() || !fh.is_finite() || fw <= 0.0 || fh <= 0.0 {
        return SlFrame { x, y, w, h };
    }
    let fa = fw / fh.max(1.0);
    if w / h.max(1.0) > fa {
        let nw = h * fa;
        x += (w - nw) / 2.0;
        w = nw;
    } else {
        let nh = w / fa;
        y += (h - nh) / 2.0;
        h = nh;
    }
    SlFrame { x, y, w, h }
}

// MARK: - Arrange, Snap & Group Logic

pub fn box_of(f: SlFrame) -> SlBox {
    SlBox {
        l: f.x.min(f.x + f.w),
        t: f.y.min(f.y + f.h),
        r: f.x.max(f.x + f.w),
        b: f.y.max(f.y + f.h),
    }
}

pub fn union_box(frames: &[SlFrame]) -> Option<SlBox> {
    let mut iter = frames.iter().copied().map(box_of);
    let first = iter.next()?;
    Some(iter.fold(first, |acc, b| SlBox {
        l: acc.l.min(b.l),
        t: acc.t.min(b.t),
        r: acc.r.max(b.r),
        b: acc.b.max(b.b),
    }))
}

pub fn reorder(
    elements: &[SlideElement],
    ids: &HashSet<String>,
    op: SlZOrder,
) -> Vec<SlideElement> {
    let mut out = elements.to_vec();
    match op {
        SlZOrder::Front => {
            let mut back: Vec<SlideElement> = elements
                .iter()
                .filter(|e| !ids.contains(e.id()))
                .cloned()
                .collect();
            back.extend(elements.iter().filter(|e| ids.contains(e.id())).cloned());
            out = back;
        }
        SlZOrder::Back => {
            let mut front: Vec<SlideElement> = elements
                .iter()
                .filter(|e| ids.contains(e.id()))
                .cloned()
                .collect();
            front.extend(elements.iter().filter(|e| !ids.contains(e.id())).cloned());
            out = front;
        }
        SlZOrder::Forward => {
            if out.len() >= 2 {
                for i in (0..=(out.len() - 2)).rev() {
                    if ids.contains(out[i].id()) && !ids.contains(out[i + 1].id()) {
                        out.swap(i, i + 1);
                    }
                }
            }
        }
        SlZOrder::Backward => {
            if out.len() >= 2 {
                for i in 1..out.len() {
                    if ids.contains(out[i].id()) && !ids.contains(out[i - 1].id()) {
                        out.swap(i, i - 1);
                    }
                }
            }
        }
    }
    out
}

pub fn duplicate(
    elements: &[SlideElement],
    ids: &HashSet<String>,
    offset: f64,
) -> (Vec<SlideElement>, Vec<String>) {
    let src: Vec<&SlideElement> = elements.iter().filter(|e| ids.contains(e.id())).collect();
    if src.is_empty() {
        return (elements.to_vec(), Vec::new());
    }

    fn clone_el(el: &SlideElement, offset: f64) -> SlideElement {
        let mut copy = el.clone();
        let mut f = copy.frame();
        f.x += offset;
        f.y += offset;
        copy.set_frame(f);
        copy.set_placeholder(None);
        match copy {
            SlideElement::Group(mut g) => {
                g.id = new_id("e");
                g.elements = g.elements.iter().map(|c| clone_el(c, offset)).collect();
                SlideElement::Group(fit_group(&g))
            }
            mut other => {
                other.set_id(new_id("e"));
                other
            }
        }
    }

    let copies: Vec<SlideElement> = src.into_iter().map(|e| clone_el(e, offset)).collect();
    let new_ids: Vec<String> = copies.iter().map(|e| e.id().to_string()).collect();
    let top: isize = elements.iter().enumerate().fold(-1isize, |acc, (i, e)| {
        if ids.contains(e.id()) {
            i as isize
        } else {
            acc
        }
    });
    let mut out = elements.to_vec();
    let insert_at = (top + 1) as usize;
    out.splice(insert_at..insert_at, copies);
    (out, new_ids)
}

pub fn align_frames(
    frames: &HashMap<String, SlFrame>,
    op: SlAlignOp,
    target: SlBox,
) -> HashMap<String, SlFrame> {
    let mut out = HashMap::with_capacity(frames.len());
    for (id, &f) in frames {
        let b = box_of(f);
        let mut dx = 0.0;
        let mut dy = 0.0;
        match op {
            SlAlignOp::Left => dx = target.l - b.l,
            SlAlignOp::Right => dx = target.r - b.r,
            SlAlignOp::Center => dx = (target.l + target.r) / 2.0 - (b.l + b.r) / 2.0,
            SlAlignOp::Top => dy = target.t - b.t,
            SlAlignOp::Bottom => dy = target.b - b.b,
            SlAlignOp::Middle => dy = (target.t + target.b) / 2.0 - (b.t + b.b) / 2.0,
        }
        out.insert(
            id.clone(),
            SlFrame {
                x: (f.x + dx).round(),
                y: (f.y + dy).round(),
                w: f.w,
                h: f.h,
            },
        );
    }
    out
}

pub fn distribute_frames(
    frames: &HashMap<String, SlFrame>,
    horizontal: bool,
) -> HashMap<String, SlFrame> {
    if frames.len() < 3 {
        return frames.clone();
    }
    let lo = |b: SlBox| if horizontal { b.l } else { b.t };
    let hi = |b: SlBox| if horizontal { b.r } else { b.b };
    let mid = |b: SlBox| (lo(b) + hi(b)) / 2.0;

    let mut items: Vec<(&String, SlFrame, SlBox)> =
        frames.iter().map(|(id, &f)| (id, f, box_of(f))).collect();
    items.sort_by(|a, b| mid(a.2).total_cmp(&mid(b.2)).then_with(|| a.0.cmp(b.0)));

    let first = items[0];
    let last = items[items.len() - 1];
    let total_span = hi(last.2) - lo(first.2);
    let sum_size: f64 = items.iter().map(|it| hi(it.2) - lo(it.2)).sum();
    let gap = (total_span - sum_size) / (items.len() - 1) as f64;

    let mut out = frames.clone();
    if gap >= 0.0 {
        let mut cursor = hi(first.2) + gap;
        for &(id, f, b) in &items[1..items.len() - 1] {
            let d = (cursor - lo(b)).round();
            out.insert(
                id.clone(),
                if horizontal {
                    SlFrame {
                        x: f.x + d,
                        y: f.y,
                        w: f.w,
                        h: f.h,
                    }
                } else {
                    SlFrame {
                        x: f.x,
                        y: f.y + d,
                        w: f.w,
                        h: f.h,
                    }
                },
            );
            cursor += (hi(b) - lo(b)) + gap;
        }
    } else {
        let c0 = mid(first.2);
        let step = (mid(last.2) - c0) / (items.len() - 1) as f64;
        for (idx, &(id, f, b)) in items.iter().enumerate() {
            if idx > 0 && idx < items.len() - 1 {
                let d = (c0 + idx as f64 * step - mid(b)).round();
                out.insert(
                    id.clone(),
                    if horizontal {
                        SlFrame {
                            x: f.x + d,
                            y: f.y,
                            w: f.w,
                            h: f.h,
                        }
                    } else {
                        SlFrame {
                            x: f.x,
                            y: f.y + d,
                            w: f.w,
                            h: f.h,
                        }
                    },
                );
            }
        }
    }
    out
}

pub fn snap_move(
    b: SlBox,
    slide_width: f64,
    slide_height: f64,
    others: &[SlFrame],
    threshold: f64,
) -> SlSnapResult {
    let mut tx = vec![0.0, slide_width / 2.0, slide_width];
    let mut ty = vec![0.0, slide_height / 2.0, slide_height];
    for &f in others {
        let ob = box_of(f);
        tx.extend_from_slice(&[ob.l, (ob.l + ob.r) / 2.0, ob.r]);
        ty.extend_from_slice(&[ob.t, (ob.t + ob.b) / 2.0, ob.b]);
    }

    let best_delta = |vals: [f64; 3], targets: &[f64]| -> f64 {
        let mut best: Option<f64> = None;
        for v in vals {
            for &t in targets {
                let d = t - v;
                if d.abs() <= threshold && best.map(|cur| d.abs() < cur.abs()).unwrap_or(true) {
                    best = Some(d);
                }
            }
        }
        best.unwrap_or(0.0)
    };

    let dx = best_delta([b.l, (b.l + b.r) / 2.0, b.r], &tx);
    let dy = best_delta([b.t, (b.t + b.b) / 2.0, b.b], &ty);
    let m = SlBox {
        l: b.l + dx,
        t: b.t + dy,
        r: b.r + dx,
        b: b.b + dy,
    };

    let collect_guides = |targets: &[f64], vals: [f64; 3]| -> Vec<f64> {
        let mut matched: Vec<f64> = targets
            .iter()
            .copied()
            .filter(|&t| vals.iter().any(|&v| (v - t).abs() < 0.5))
            .map(|t| if t == 0.0 { 0.0 } else { t })
            .collect();
        matched.sort_by(f64::total_cmp);
        matched.dedup_by(|a, b| a.to_bits() == b.to_bits());
        matched
    };

    let guides_x = collect_guides(&tx, [m.l, (m.l + m.r) / 2.0, m.r]);
    let guides_y = collect_guides(&ty, [m.t, (m.t + m.b) / 2.0, m.b]);
    SlSnapResult {
        dx,
        dy,
        guides_x,
        guides_y,
    }
}

pub fn fit_group(g: &SlideGroupElement) -> SlideGroupElement {
    let mut out = g.clone();
    let frames: Vec<SlFrame> = g.elements.iter().map(SlideElement::frame).collect();
    if let Some(u) = union_box(&frames) {
        out.frame = SlFrame {
            x: (u.l * 100.0).round() / 100.0,
            y: (u.t * 100.0).round() / 100.0,
            w: ((u.r - u.l) * 100.0).round() / 100.0,
            h: ((u.b - u.t) * 100.0).round() / 100.0,
        };
    }
    out
}

pub fn with_frame(element: &SlideElement, frame: SlFrame) -> SlideElement {
    let SlideElement::Group(mut g) = element.clone() else {
        let mut copy = element.clone();
        copy.set_frame(frame);
        return copy;
    };
    let from = box_of(g.frame);
    let dest = box_of(frame);
    let sx = if from.r > from.l {
        (dest.r - dest.l) / (from.r - from.l)
    } else {
        1.0
    };
    let sy = if from.b > from.t {
        (dest.b - dest.t) / (from.b - from.t)
    } else {
        1.0
    };
    g.elements = g
        .elements
        .into_iter()
        .map(|mut c| {
            let cf = c.frame();
            c.set_frame(SlFrame {
                x: (dest.l + (cf.x - from.l) * sx).round(),
                y: (dest.t + (cf.y - from.t) * sy).round(),
                w: (cf.w * sx).round(),
                h: (cf.h * sy).round(),
            });
            c
        })
        .collect();
    SlideElement::Group(fit_group(&g))
}

pub fn group_elements(
    elements: &[SlideElement],
    ids: &HashSet<String>,
) -> Option<(Vec<SlideElement>, String)> {
    let mut kids: Vec<SlideElement> = elements
        .iter()
        .filter(|e| ids.contains(e.id()))
        .flat_map(|el| match el {
            SlideElement::Group(g) => g.elements.clone(),
            other => vec![other.clone()],
        })
        .map(|mut c| {
            c.set_placeholder(None);
            c
        })
        .collect();
    if kids.len() < 2 {
        return None;
    }
    let gid = new_id("e");
    let group = SlideElement::Group(fit_group(&SlideGroupElement {
        id: gid.clone(),
        frame: SlFrame {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        },
        rotation: None,
        placeholder: None,
        elements: std::mem::take(&mut kids),
    }));
    let top: isize = elements.iter().enumerate().fold(-1isize, |acc, (i, e)| {
        if ids.contains(e.id()) {
            i as isize
        } else {
            acc
        }
    });
    let mut out = Vec::with_capacity(elements.len());
    for (i, el) in elements.iter().enumerate() {
        if i as isize == top {
            out.push(group.clone());
        } else if !ids.contains(el.id()) {
            out.push(el.clone());
        }
    }
    Some((out, gid))
}

pub fn ungroup_elements(
    elements: &[SlideElement],
    ids: &HashSet<String>,
) -> (Vec<SlideElement>, Vec<String>) {
    let mut freed = Vec::new();
    let mut out = Vec::new();
    for el in elements {
        if ids.contains(el.id())
            && let SlideElement::Group(g) = el
        {
            for child in &g.elements {
                freed.push(child.id().to_string());
            }
            out.extend(g.elements.clone());
            continue;
        }
        out.push(el.clone());
    }
    (out, freed)
}

pub fn remove_deep(elements: &[SlideElement], ids: &HashSet<String>) -> Vec<SlideElement> {
    let mut out = Vec::new();
    for el in elements {
        if ids.contains(el.id()) {
            continue;
        }
        if let SlideElement::Group(g) = el
            && g.elements.iter().any(|c| ids.contains(c.id()))
        {
            let kept: Vec<SlideElement> = g
                .elements
                .iter()
                .filter(|c| !ids.contains(c.id()))
                .cloned()
                .collect();
            if kept.len() >= 2 {
                let mut ng = g.clone();
                ng.elements = kept;
                out.push(SlideElement::Group(fit_group(&ng)));
            } else {
                out.extend(kept);
            }
            continue;
        }
        out.push(el.clone());
    }
    out
}

pub fn flatten(elements: &[SlideElement]) -> Vec<SlideElement> {
    let mut out = Vec::new();
    for el in elements {
        if let SlideElement::Group(g) = el {
            out.push(el.clone());
            out.extend(g.elements.clone());
        } else {
            out.push(el.clone());
        }
    }
    out
}

pub fn applying_plain_text(text: &str, box_data: &SlideTextBox) -> Vec<SlideParagraph> {
    let fallback = SlideParagraph {
        runs: vec![SlideRun::plain("", 44.0)],
        align: None,
        bullet: None,
        level: None,
        space_before: None,
        line_spacing: None,
    };
    text.split('\n')
        .enumerate()
        .map(|(idx, line)| {
            let template = if box_data.paragraphs.is_empty() {
                &fallback
            } else {
                &box_data.paragraphs[idx.min(box_data.paragraphs.len() - 1)]
            };
            let mut new_run = template
                .runs
                .first()
                .cloned()
                .unwrap_or_else(|| SlideRun::plain("", 44.0));
            new_run.text = line.to_string();
            let mut p = template.clone();
            p.runs = vec![new_run];
            p
        })
        .collect()
}
