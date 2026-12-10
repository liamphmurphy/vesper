//! Orthogonal connector router (exact port of `web/lib/designs/route.ts` and
//! `DesignConnectorRouter` in `DesignLayoutAndRouter.swift`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

pub const STUB_LEN: f64 = 20.0;
pub const CLEARANCE: f64 = 14.0;
pub const BEND_PENALTY: f64 = 36.0;
const REACH_MARGIN: f64 = 240.0;
const MAX_OBSTACLES: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Box2D {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Box2D {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pt2D {
    pub x: f64,
    pub y: f64,
}

impl Pt2D {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

pub fn anchor_point(b: Box2D, anchor: &str) -> Pt2D {
    match anchor {
        "top" => Pt2D::new(b.x + b.w / 2.0, b.y),
        "bottom" => Pt2D::new(b.x + b.w / 2.0, b.y + b.h),
        "left" => Pt2D::new(b.x, b.y + b.h / 2.0),
        _ => Pt2D::new(b.x + b.w, b.y + b.h / 2.0),
    }
}

pub fn auto_anchor(from: Box2D, to: Box2D) -> &'static str {
    let dx = (to.x + to.w / 2.0) - (from.x + from.w / 2.0);
    let dy = (to.y + to.h / 2.0) - (from.y + from.h / 2.0);
    if dx.abs() > dy.abs() {
        if dx > 0.0 { "right" } else { "left" }
    } else if dy > 0.0 {
        "bottom"
    } else {
        "top"
    }
}

fn dir(anchor: &str) -> (f64, f64) {
    match anchor {
        "top" => (0.0, -1.0),
        "bottom" => (0.0, 1.0),
        "left" => (-1.0, 0.0),
        _ => (1.0, 0.0),
    }
}

fn inflate(b: Box2D, m: f64) -> Box2D {
    Box2D::new(b.x - m, b.y - m, b.w + 2.0 * m, b.h + 2.0 * m)
}

fn overlaps(a: Box2D, b: Box2D) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

pub fn simplify(pts: &[Pt2D]) -> Vec<Pt2D> {
    let mut out: Vec<Pt2D> = Vec::with_capacity(pts.len());
    for &p in pts {
        if out.last() == Some(&p) {
            continue;
        }
        if out.len() >= 2 {
            let a = out[out.len() - 2];
            let b = out[out.len() - 1];
            if (a.x == b.x && b.x == p.x) || (a.y == b.y && b.y == p.y) {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}

pub fn simple_route(fb: Box2D, fa: &str, tb: Box2D, ta: &str) -> Vec<Pt2D> {
    let p0 = anchor_point(fb, fa);
    let p3 = anchor_point(tb, ta);
    let (fdx, fdy) = dir(fa);
    let (tdx, tdy) = dir(ta);
    let p1 = Pt2D::new(p0.x + fdx * STUB_LEN, p0.y + fdy * STUB_LEN);
    let p2 = Pt2D::new(p3.x + tdx * STUB_LEN, p3.y + tdy * STUB_LEN);
    let mut pts = vec![p0, p1];
    let fh = fdx != 0.0;
    let th = tdx != 0.0;
    if fh && th {
        let xm = (p1.x + p2.x) / 2.0;
        pts.push(Pt2D::new(xm, p1.y));
        pts.push(Pt2D::new(xm, p2.y));
    } else if !fh && !th {
        let ym = if fdy == tdy {
            if fdy > 0.0 {
                p1.y.max(p2.y)
            } else {
                p1.y.min(p2.y)
            }
        } else {
            (p1.y + p2.y) / 2.0
        };
        pts.push(Pt2D::new(p1.x, ym));
        pts.push(Pt2D::new(p2.x, ym));
    } else if fh {
        pts.push(Pt2D::new(p2.x, p1.y));
    } else {
        pts.push(Pt2D::new(p1.x, p2.y));
    }
    pts.push(p2);
    pts.push(p3);
    simplify(&pts)
}

fn norm_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

fn sorted_unique(vals: Vec<f64>) -> Vec<f64> {
    let mut v: Vec<f64> = vals
        .into_iter()
        .filter(|x| x.is_finite())
        .map(|x| if x == 0.0 { 0.0 } else { x })
        .collect();
    v.sort_by(f64::total_cmp);
    v.dedup();
    v
}

fn with_mids(v: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(v.len() * 2);
    out.extend_from_slice(v);
    for i in 1..v.len() {
        out.push((v[i] + v[i - 1]) / 2.0);
    }
    sorted_unique(out)
}

fn lower_bound(arr: &[f64], target: f64) -> usize {
    let mut lo = 0;
    let mut hi = arr.len();
    while lo < hi {
        let mid = (lo + hi) >> 1;
        if arr[mid] < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

pub fn route_orthogonal(
    fb: Box2D,
    fa: &str,
    tb: Box2D,
    ta: &str,
    obstacles: &[Box2D],
) -> Vec<Pt2D> {
    let p0 = anchor_point(fb, fa);
    let p3 = anchor_point(tb, ta);
    let fd = dir(fa);
    let td = dir(ta);

    let dist = |p: Pt2D, b: Box2D| -> f64 {
        (b.x - p.x)
            .max(p.x - b.x - b.w)
            .max(b.y - p.y)
            .max(p.y - b.y - b.h)
            .max(0.0)
    };

    let other_blocks: Vec<Box2D> = obstacles
        .iter()
        .map(|&o| {
            let m = CLEARANCE.min(dist(p0, o) / 2.0).min(dist(p3, o) / 2.0);
            inflate(o, m)
        })
        .collect();

    let stub = |p: Pt2D, d: (f64, f64), extra: Box2D| -> Pt2D {
        let mut len = STUB_LEN;
        for b in std::iter::once(&extra).chain(other_blocks.iter()) {
            let horiz = d.0 != 0.0;
            let cross = if horiz { p.y } else { p.x };
            let low = if horiz { b.y } else { b.x };
            let sz = if horiz { b.h } else { b.w };
            if cross <= low || cross >= low + sz {
                continue;
            }
            let along = if horiz { p.x } else { p.y };
            let dv = if horiz { d.0 } else { d.1 };
            let near = if horiz { b.x } else { b.y };
            let ext = if horiz { b.w } else { b.h };
            let gap = if dv > 0.0 {
                near - along
            } else {
                along - near - ext
            };
            if gap >= 0.0 {
                len = len.min(gap / 2.0);
            }
        }
        Pt2D::new(p.x + d.0 * len, p.y + d.1 * len)
    };

    let p1 = stub(p0, fd, tb);
    let p2 = stub(p3, td, fb);
    let min_x = fb.x.min(tb.x);
    let min_y = fb.y.min(tb.y);
    let max_x = (fb.x + fb.w).max(tb.x + tb.w);
    let max_y = (fb.y + fb.h).max(tb.y + tb.h);
    let reach = inflate(
        Box2D::new(min_x, min_y, max_x - min_x, max_y - min_y),
        REACH_MARGIN,
    );

    let mut blocks = Vec::with_capacity(2 + other_blocks.len());
    blocks.push(inflate(
        fb,
        CLEARANCE.min((p1.x - p0.x).abs() + (p1.y - p0.y).abs()),
    ));
    blocks.push(inflate(
        tb,
        CLEARANCE.min((p2.x - p3.x).abs() + (p2.y - p3.y).abs()),
    ));
    for &b in &other_blocks {
        if overlaps(b, reach) {
            blocks.push(b);
        }
    }
    if blocks.len() > MAX_OBSTACLES {
        return simple_route(fb, fa, tb, ta);
    }

    let mut xs_raw = vec![p1.x, p2.x, (p1.x + p2.x) / 2.0, reach.x, reach.x + reach.w];
    let mut ys_raw = vec![p1.y, p2.y, (p1.y + p2.y) / 2.0, reach.y, reach.y + reach.h];
    for &b in &blocks {
        xs_raw.push(b.x);
        xs_raw.push(b.x + b.w);
        ys_raw.push(b.y);
        ys_raw.push(b.y + b.h);
    }
    let xs = sorted_unique(xs_raw);
    let ys = sorted_unique(ys_raw);
    let grid_x = with_mids(&xs);
    let grid_y = with_mids(&ys);
    let nx = grid_x.len();
    let ny = grid_y.len();
    if nx == 0 || ny == 0 {
        return simple_route(fb, fa, tb, ta);
    }

    let xi: HashMap<u64, usize> = grid_x
        .iter()
        .enumerate()
        .map(|(i, &v)| (norm_f64_bits(v), i))
        .collect();
    let yi: HashMap<u64, usize> = grid_y
        .iter()
        .enumerate()
        .map(|(i, &v)| (norm_f64_bits(v), i))
        .collect();

    let mut blocked_h = vec![0u8; nx * ny];
    let mut blocked_v = vec![0u8; nx * ny];
    for &b in &blocks {
        let bx0 = b.x.min(b.x + b.w);
        let bx1 = b.x.max(b.x + b.w);
        let by0 = b.y.min(b.y + b.h);
        let by1 = b.y.max(b.y + b.h);
        let i0 = lower_bound(&grid_x, bx0);
        let i1 = lower_bound(&grid_x, bx1);
        let j0 = lower_bound(&grid_y, by0);
        let j1 = lower_bound(&grid_y, by1);
        let j_end = j1.min(ny - 1);
        let i_end = i1.min(nx - 1);
        if j0 > j_end || i0 > i_end {
            continue;
        }
        for j in j0..=j_end {
            let in_y = grid_y[j] > by0 && grid_y[j] < by1;
            for i in i0..=i_end {
                let in_x = grid_x[i] > bx0 && grid_x[i] < bx1;
                if in_y && i < i1 {
                    blocked_h[j * nx + i] = 1;
                }
                if in_x && j < j1 {
                    blocked_v[j * nx + i] = 1;
                }
            }
        }
    }

    let (Some(&sxi), Some(&syi), Some(&gxi), Some(&gyi)) = (
        xi.get(&norm_f64_bits(p1.x)),
        yi.get(&norm_f64_bits(p1.y)),
        xi.get(&norm_f64_bits(p2.x)),
        yi.get(&norm_f64_bits(p2.y)),
    ) else {
        return simple_route(fb, fa, tb, ta);
    };

    let s = syi * nx + sxi;
    let g = gyi * nx + gxi;
    let steps: [(isize, isize); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let heading = |d: (f64, f64)| -> usize {
        steps
            .iter()
            .position(|&(sx, sy)| sx as f64 == d.0 && sy as f64 == d.1)
            .unwrap_or(0)
    };
    let start_h = heading(fd);
    let goal_h = heading((-td.0, -td.1));

    let mut cost = vec![f64::INFINITY; nx * ny * 4];
    let mut prev = vec![-1isize; nx * ny * 4];
    let heur = |n: usize| -> f64 { (grid_x[n % nx] - p2.x).abs() + (grid_y[n / nx] - p2.y).abs() };

    let mut heap: Vec<(f64, usize)> = Vec::new();
    let push = |heap: &mut Vec<(f64, usize)>, p: f64, v: usize| {
        heap.push((p, v));
        let mut i = heap.len() - 1;
        while i > 0 {
            let j = (i - 1) >> 1;
            if heap[j].0 <= heap[i].0 {
                break;
            }
            heap.swap(i, j);
            i = j;
        }
    };
    let pop = |heap: &mut Vec<(f64, usize)>| -> (f64, usize) {
        let Some(last) = heap.pop() else {
            return (0.0, 0);
        };
        if heap.is_empty() {
            return last;
        }
        let top = heap[0];
        heap[0] = last;
        {
            let mut i = 0;
            loop {
                let l = 2 * i + 1;
                let r = l + 1;
                let mut m = i;
                if l < heap.len() && heap[l].0 < heap[m].0 {
                    m = l;
                }
                if r < heap.len() && heap[r].0 < heap[m].0 {
                    m = r;
                }
                if m == i {
                    break;
                }
                heap.swap(i, m);
                i = m;
            }
        }
        top
    };

    cost[s * 4 + start_h] = 0.0;
    push(&mut heap, heur(s), s * 4 + start_h);
    let mut found: Option<usize> = None;

    while !heap.is_empty() {
        let (f, st) = pop(&mut heap);
        let n = st >> 2;
        let h = st & 3;
        if f - heur(n) > cost[st] + 1e-9 {
            continue;
        }
        if n == g {
            found = Some(st);
            break;
        }
        let i = n % nx;
        let j = n / nx;
        for (k, &(dx, dy)) in steps.iter().enumerate() {
            if k == ((h + 2) & 3) {
                continue;
            }
            let ni = i as isize + dx;
            let nj = j as isize + dy;
            if ni < 0 || nj < 0 || ni >= nx as isize || nj >= ny as isize {
                continue;
            }
            let ni = ni as usize;
            let nj = nj as usize;
            if dx != 0 && blocked_h[j * nx + i.min(ni)] != 0 {
                continue;
            }
            if dy != 0 && blocked_v[j.min(nj) * nx + i] != 0 {
                continue;
            }
            let m = nj * nx + ni;
            let mut c = cost[st]
                + (grid_x[ni] - grid_x[i]).abs()
                + (grid_y[nj] - grid_y[j]).abs()
                + if k != h { BEND_PENALTY } else { 0.0 };
            if m == g && k != goal_h {
                c += BEND_PENALTY;
            }
            let ns = m * 4 + k;
            if c < cost[ns] - 1e-9 {
                cost[ns] = c;
                prev[ns] = st as isize;
                push(&mut heap, c + heur(m), ns);
            }
        }
    }

    let Some(mut cur_st) = found else {
        return simple_route(fb, fa, tb, ta);
    };
    let mut path = Vec::new();
    loop {
        let n = cur_st >> 2;
        path.push(Pt2D::new(grid_x[n % nx], grid_y[n / nx]));
        let p = prev[cur_st];
        if p < 0 {
            break;
        }
        cur_st = p as usize;
    }
    path.reverse();
    let mut full = Vec::with_capacity(path.len() + 2);
    full.push(p0);
    full.extend(path);
    full.push(p3);
    simplify(&full)
}

pub fn clip_end(end: Pt2D, prev: Pt2D, b: Box2D, outline: &str) -> Pt2D {
    if outline == "box" || b.w <= 0.0 || b.h <= 0.0 {
        return end;
    }
    let cx = b.x + b.w / 2.0;
    let cy = b.y + b.h / 2.0;
    let rx = b.w / 2.0;
    let ry = b.h / 2.0;
    if end.x == prev.x {
        let u = ((end.x - cx).abs() / rx).min(1.0);
        let dy = if outline == "diamond" {
            ry * (1.0 - u)
        } else {
            ry * (1.0 - u * u).max(0.0).sqrt()
        };
        return Pt2D::new(end.x, if prev.y < cy { cy - dy } else { cy + dy });
    }
    if end.y == prev.y {
        let u = ((end.y - cy).abs() / ry).min(1.0);
        let dx = if outline == "diamond" {
            rx * (1.0 - u)
        } else {
            rx * (1.0 - u * u).max(0.0).sqrt()
        };
        return Pt2D::new(if prev.x < cx { cx - dx } else { cx + dx }, end.y);
    }
    end
}

fn on_edge(p: Pt2D, b: Box2D, tol: f64) -> bool {
    let in_x = p.x >= b.x - tol && p.x <= b.x + b.w + tol;
    let in_y = p.y >= b.y - tol && p.y <= b.y + b.h + tol;
    (in_x && ((p.y - b.y).abs() <= tol || (p.y - b.y - b.h).abs() <= tol))
        || (in_y && ((p.x - b.x).abs() <= tol || (p.x - b.x - b.w).abs() <= tol))
}

pub fn segment_hits(a: Pt2D, b: Pt2D, bx: Box2D) -> bool {
    let x0 = a.x.min(b.x);
    let x1 = a.x.max(b.x);
    let y0 = a.y.min(b.y);
    let y1 = a.y.max(b.y);
    let eps = 0.01;
    if x1 <= bx.x + eps || x0 >= bx.x + bx.w - eps || y1 <= bx.y + eps || y0 >= bx.y + bx.h - eps {
        return false;
    }
    if a.x == b.x || a.y == b.y {
        return true;
    }
    for i in 0..=32 {
        let t = i as f64 / 32.0;
        let px = a.x + (b.x - a.x) * t;
        let py = a.y + (b.y - a.y) * t;
        if px > bx.x && px < bx.x + bx.w && py > bx.y && py < bx.y + bx.h {
            return true;
        }
    }
    false
}

pub fn points_still_fit(
    pts: &[Pt2D],
    fb: Box2D,
    tb: Box2D,
    obstacles: &[Box2D],
    fa: Option<&str>,
    ta: Option<&str>,
) -> bool {
    if pts.len() < 2 || !on_edge(pts[0], fb, 1.0) || !on_edge(pts[pts.len() - 1], tb, 1.0) {
        return false;
    }
    if let Some(a) = fa
        && pts[0] != anchor_point(fb, a)
    {
        return false;
    }
    if let Some(a) = ta
        && pts[pts.len() - 1] != anchor_point(tb, a)
    {
        return false;
    }
    for i in 1..pts.len() {
        for o in [fb, tb].iter().chain(obstacles.iter()) {
            if segment_hits(pts[i - 1], pts[i], *o) {
                return false;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub fn connector_path(
    fb: Box2D,
    tb: Box2D,
    from_anchor: Option<&str>,
    to_anchor: Option<&str>,
    from_outline: &str,
    to_outline: &str,
    straight: bool,
    stored_points: Option<&[Pt2D]>,
    obstacles: &[Box2D],
) -> Vec<Pt2D> {
    let fa = match from_anchor {
        None | Some("auto") => auto_anchor(fb, tb),
        Some(a) => a,
    };
    let ta = match to_anchor {
        None | Some("auto") => auto_anchor(tb, fb),
        Some(a) => a,
    };
    let fa_explicit = from_anchor.filter(|&a| a != "auto");
    let ta_explicit = to_anchor.filter(|&a| a != "auto");

    let mut pts = if let Some(stored) = stored_points {
        if points_still_fit(stored, fb, tb, obstacles, fa_explicit, ta_explicit) {
            stored.to_vec()
        } else if straight {
            return vec![anchor_point(fb, fa), anchor_point(tb, ta)];
        } else {
            route_orthogonal(fb, fa, tb, ta, obstacles)
        }
    } else if straight {
        return vec![anchor_point(fb, fa), anchor_point(tb, ta)];
    } else {
        route_orthogonal(fb, fa, tb, ta, obstacles)
    };

    if pts.len() >= 2 {
        let len = pts.len();
        pts[0] = clip_end(pts[0], pts[1], fb, from_outline);
        pts[len - 1] = clip_end(pts[len - 1], pts[len - 2], tb, to_outline);
    }
    pts
}
