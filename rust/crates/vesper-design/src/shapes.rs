//! Self-contained shape geometry generator for Designs `.shape` nodes
//! (parity with `SlideShapeGeometry` in `SlideSchemaAndGeometry.swift`).

use std::f64::consts::PI;

use super::router::Box2D;

const KAPPA: f64 = 0.552_284_749_8;
const DEG: f64 = PI / 180.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathSeg {
    Move(f64, f64),
    Line(f64, f64),
    Curve(f64, f64, f64, f64, f64, f64),
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShapeGeom {
    pub segs: Vec<PathSeg>,
    pub text: Box2D,
}

fn pos(v: f64, a: f64, b: f64) -> f64 {
    if v > 0.0 { a } else { b }
}

fn pin(lo: f64, v: f64, hi: f64) -> f64 {
    v.clamp(lo, hi)
}

fn poly(pts: &[(f64, f64)]) -> Vec<PathSeg> {
    let Some(&first) = pts.first() else {
        return Vec::new();
    };
    let mut segs = Vec::with_capacity(pts.len() + 1);
    segs.push(PathSeg::Move(first.0, first.1));
    for &(x, y) in &pts[1..] {
        segs.push(PathSeg::Line(x, y));
    }
    segs.push(PathSeg::Close);
    segs
}

fn corner(x0: f64, y0: f64, cx: f64, cy: f64, x1: f64, y1: f64) -> PathSeg {
    PathSeg::Curve(
        x0 + KAPPA * (cx - x0),
        y0 + KAPPA * (cy - y0),
        x1 + KAPPA * (cx - x1),
        y1 + KAPPA * (cy - y1),
        x1,
        y1,
    )
}

fn ellipse_segs(cx: f64, cy: f64, rx: f64, ry: f64, reverse: bool) -> Vec<PathSeg> {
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
    segs.push(PathSeg::Move(pts[0].0, pts[0].1));
    for i in 0..4 {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[i + 1];
        let c = if x0 == cx { (x1, y0) } else { (x0, y1) };
        segs.push(corner(x0, y0, c.0, c.1, x1, y1));
    }
    segs.push(PathSeg::Close);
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

/// Computes the SVG path segments and inscribed text box for a shape kind.
pub fn geometry(shape: &str, f: Box2D, radius: f64) -> ShapeGeom {
    let w = f.w.max(0.001);
    let h = f.h.max(0.001);
    let ss = w.min(h);
    let hc = w / 2.0;
    let vc = h / 2.0;

    let (local_segs, (l, t, r, b)) = match shape {
        "roundRect" => {
            let rad = radius.min(w / 2.0).min(h / 2.0);
            (
                vec![
                    PathSeg::Move(rad, 0.0),
                    PathSeg::Line(w - rad, 0.0),
                    corner(w - rad, 0.0, w, 0.0, w, rad),
                    PathSeg::Line(w, h - rad),
                    corner(w, h - rad, w, h, w - rad, h),
                    PathSeg::Line(rad, h),
                    corner(rad, h, 0.0, h, 0.0, h - rad),
                    PathSeg::Line(0.0, rad),
                    corner(0.0, rad, 0.0, 0.0, rad, 0.0),
                    PathSeg::Close,
                ],
                (0.0, 0.0, w, h),
            )
        }
        "ellipse" => (ellipse_segs(hc, vc, hc, vc, false), (0.0, 0.0, w, h)),
        "triangle" => (
            poly(&[(hc, 0.0), (w, h), (0.0, h)]),
            (w / 4.0, vc, 3.0 * w / 4.0, h),
        ),
        "rtTriangle" => (
            poly(&[(0.0, h), (0.0, 0.0), (w, h)]),
            (w / 12.0, 7.0 * h / 12.0, 7.0 * w / 12.0, 11.0 * h / 12.0),
        ),
        "diamond" => (
            poly(&[(0.0, vc), (hc, 0.0), (w, vc), (hc, h)]),
            (w / 4.0, h / 4.0, 3.0 * w / 4.0, 3.0 * h / 4.0),
        ),
        "pentagon" => {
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
        "hexagon" => {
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
        "octagon" => {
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
        "rightArrow" => {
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
        "leftArrow" => {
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
        "upArrow" => {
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
        "downArrow" => {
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
        "chevron" => {
            let a = pin(0.0, 50_000.0, 100_000.0 * w / ss);
            let x1 = ss * a / 100_000.0;
            let x2 = w - x1;
            let dx = x2 - x1;
            (
                poly(&[(0.0, 0.0), (x2, 0.0), (w, vc), (x2, h), (0.0, h), (x1, vc)]),
                (pos(dx, x1, 0.0), 0.0, pos(dx, x2, w), h),
            )
        }
        "homePlate" => {
            let a = pin(0.0, 50_000.0, 100_000.0 * w / ss);
            let x1 = w - ss * a / 100_000.0;
            (
                poly(&[(0.0, 0.0), (x1, 0.0), (w, vc), (x1, h), (0.0, h)]),
                (0.0, 0.0, (x1 + w) / 2.0, h),
            )
        }
        "wedgeRectCallout" => {
            let t = wedge(w, h);
            (
                poly(&[
                    (0.0, 0.0),
                    (t.x1, 0.0),
                    (t.xt, t.yt),
                    (t.x2, 0.0),
                    (w, 0.0),
                    (w, t.y1),
                    (t.xr, t.yr),
                    (w, t.y2),
                    (w, h),
                    (t.x2, h),
                    (t.xb, t.yb),
                    (t.x1, h),
                    (0.0, h),
                    (0.0, t.y2),
                    (t.xl, t.yl),
                    (0.0, t.y1),
                ]),
                (0.0, 0.0, w, h),
            )
        }
        "wedgeRoundRectCallout" => {
            let t = wedge(w, h);
            let u1 = ss * 16_667.0 / 100_000.0;
            let u2 = w - u1;
            let v2 = h - u1;
            let il = u1 * 29_289.0 / 100_000.0;
            (
                vec![
                    PathSeg::Move(0.0, u1),
                    corner(0.0, u1, 0.0, 0.0, u1, 0.0),
                    PathSeg::Line(t.x1, 0.0),
                    PathSeg::Line(t.xt, t.yt),
                    PathSeg::Line(t.x2, 0.0),
                    PathSeg::Line(u2, 0.0),
                    corner(u2, 0.0, w, 0.0, w, u1),
                    PathSeg::Line(w, t.y1),
                    PathSeg::Line(t.xr, t.yr),
                    PathSeg::Line(w, t.y2),
                    PathSeg::Line(w, v2),
                    corner(w, v2, w, h, u2, h),
                    PathSeg::Line(t.x2, h),
                    PathSeg::Line(t.xb, t.yb),
                    PathSeg::Line(t.x1, h),
                    PathSeg::Line(u1, h),
                    corner(u1, h, 0.0, h, 0.0, v2),
                    PathSeg::Line(0.0, t.y2),
                    PathSeg::Line(t.xl, t.yl),
                    PathSeg::Line(0.0, t.y1),
                    PathSeg::Close,
                ],
                (il, il, w - il, h - il),
            )
        }
        "star5" => {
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
        "plus" => {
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
        "donut" => {
            let dr = ss / 4.0;
            let idx = hc * (45.0 * DEG).cos();
            let idy = vc * (45.0 * DEG).sin();
            let mut segs = ellipse_segs(hc, vc, hc, vc, false);
            segs.extend(ellipse_segs(hc, vc, hc - dr, vc - dr, true));
            (segs, (hc - idx, vc - idy, hc + idx, vc + idy))
        }
        "heart" => {
            let dx1 = w * 49.0 / 48.0;
            let dx2 = w * 10.0 / 48.0;
            let y1 = -h / 3.0;
            let hd4 = h / 4.0;
            (
                vec![
                    PathSeg::Move(hc, hd4),
                    PathSeg::Curve(hc + dx2, y1, hc + dx1, hd4, hc, h),
                    PathSeg::Curve(hc - dx1, hd4, hc - dx2, y1, hc, hd4),
                    PathSeg::Close,
                ],
                (w / 6.0, hd4, 5.0 * w / 6.0, 2.0 * h / 3.0),
            )
        }
        _ => (
            poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]),
            (0.0, 0.0, w, h),
        ),
    };

    let segs = local_segs
        .into_iter()
        .map(|seg| match seg {
            PathSeg::Move(x, y) => PathSeg::Move(x + f.x, y + f.y),
            PathSeg::Line(x, y) => PathSeg::Line(x + f.x, y + f.y),
            PathSeg::Curve(x1, y1, x2, y2, x, y) => {
                PathSeg::Curve(x1 + f.x, y1 + f.y, x2 + f.x, y2 + f.y, x + f.x, y + f.y)
            }
            PathSeg::Close => PathSeg::Close,
        })
        .collect();

    ShapeGeom {
        segs,
        text: Box2D::new(f.x + l, f.y + t, r - l, b - t),
    }
}

pub fn svg_path(segs: &[PathSeg]) -> String {
    fn fmt_num(v: f64) -> String {
        let r = (v * 100.0).round() / 100.0;
        let r = if r == 0.0 { 0.0 } else { r };
        if r == r.round() && r.is_finite() {
            format!("{}", r as i64)
        } else {
            format!("{r}")
        }
    }
    let mut out = String::new();
    for seg in segs {
        match *seg {
            PathSeg::Move(x, y) => {
                out.push('M');
                out.push_str(&fmt_num(x));
                out.push(' ');
                out.push_str(&fmt_num(y));
            }
            PathSeg::Line(x, y) => {
                out.push('L');
                out.push_str(&fmt_num(x));
                out.push(' ');
                out.push_str(&fmt_num(y));
            }
            PathSeg::Curve(x1, y1, x2, y2, x, y) => {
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
            PathSeg::Close => out.push('Z'),
        }
    }
    out
}
