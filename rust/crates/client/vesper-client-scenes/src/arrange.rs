//! Frame arithmetic for the Designs editor: bounding boxes, align, distribute and
//! snap-to-guides. Plain geometry over `x, y, w, h` frames; the callers own the documents.

use std::collections::HashMap;

/// 2D rectangle frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArFrame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArBox {
    pub l: f64,
    pub t: f64,
    pub r: f64,
    pub b: f64,
}

impl ArBox {
    pub fn frame(self) -> ArFrame {
        ArFrame {
            x: self.l,
            y: self.t,
            w: self.r - self.l,
            h: self.b - self.t,
        }
    }
}

/// Z-order arrangement operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArZOrder {
    Forward,
    Backward,
    Front,
    Back,
}

/// Alignment operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArAlignOp {
    Left,
    Center,
    Right,
    Top,
    Middle,
    Bottom,
}

/// Snap-to-guides result for dragging a box.
#[derive(Debug, Clone, PartialEq)]
pub struct ArSnapResult {
    pub dx: f64,
    pub dy: f64,
    pub guides_x: Vec<f64>,
    pub guides_y: Vec<f64>,
}

// MARK: - Preset Shape Geometry

fn box_of(f: ArFrame) -> ArBox {
    ArBox {
        l: f.x.min(f.x + f.w),
        t: f.y.min(f.y + f.h),
        r: f.x.max(f.x + f.w),
        b: f.y.max(f.y + f.h),
    }
}

pub fn union_box(frames: &[ArFrame]) -> Option<ArBox> {
    let mut iter = frames.iter().copied().map(box_of);
    let first = iter.next()?;
    Some(iter.fold(first, |acc, b| ArBox {
        l: acc.l.min(b.l),
        t: acc.t.min(b.t),
        r: acc.r.max(b.r),
        b: acc.b.max(b.b),
    }))
}

pub fn align_frames(
    frames: &HashMap<String, ArFrame>,
    op: ArAlignOp,
    target: ArBox,
) -> HashMap<String, ArFrame> {
    let mut out = HashMap::with_capacity(frames.len());
    for (id, &f) in frames {
        let b = box_of(f);
        let mut dx = 0.0;
        let mut dy = 0.0;
        match op {
            ArAlignOp::Left => dx = target.l - b.l,
            ArAlignOp::Right => dx = target.r - b.r,
            ArAlignOp::Center => dx = (target.l + target.r) / 2.0 - (b.l + b.r) / 2.0,
            ArAlignOp::Top => dy = target.t - b.t,
            ArAlignOp::Bottom => dy = target.b - b.b,
            ArAlignOp::Middle => dy = (target.t + target.b) / 2.0 - (b.t + b.b) / 2.0,
        }
        out.insert(
            id.clone(),
            ArFrame {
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
    frames: &HashMap<String, ArFrame>,
    horizontal: bool,
) -> HashMap<String, ArFrame> {
    if frames.len() < 3 {
        return frames.clone();
    }
    let lo = |b: ArBox| if horizontal { b.l } else { b.t };
    let hi = |b: ArBox| if horizontal { b.r } else { b.b };
    let mid = |b: ArBox| (lo(b) + hi(b)) / 2.0;

    let mut items: Vec<(&String, ArFrame, ArBox)> =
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
                    ArFrame {
                        x: f.x + d,
                        y: f.y,
                        w: f.w,
                        h: f.h,
                    }
                } else {
                    ArFrame {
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
                        ArFrame {
                            x: f.x + d,
                            y: f.y,
                            w: f.w,
                            h: f.h,
                        }
                    } else {
                        ArFrame {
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
    b: ArBox,
    width: f64,
    height: f64,
    others: &[ArFrame],
    threshold: f64,
) -> ArSnapResult {
    let mut tx = vec![0.0, width / 2.0, width];
    let mut ty = vec![0.0, height / 2.0, height];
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
    let m = ArBox {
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
    ArSnapResult {
        dx,
        dy,
        guides_x,
        guides_y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(x: f64, y: f64) -> ArFrame {
        ArFrame {
            x,
            y,
            w: 100.0,
            h: 100.0,
        }
    }

    #[test]
    fn align_distribute_and_snap() {
        let mut frames = HashMap::new();
        frames.insert("a".to_string(), frame(0.0, 0.0));
        frames.insert("b".to_string(), frame(500.0, 200.0));
        frames.insert("c".to_string(), frame(100.0, 0.0));
        assert_eq!(distribute_frames(&frames, true)["c"].x, 250.0);

        let target = ArBox {
            l: 0.0,
            t: 0.0,
            r: 600.0,
            b: 300.0,
        };
        assert_eq!(
            align_frames(&frames, ArAlignOp::Right, target)["a"].x,
            500.0
        );

        let all: Vec<ArFrame> = frames.values().copied().collect();
        let union = union_box(&all).unwrap();
        assert_eq!(
            (union.l, union.t, union.r, union.b),
            (0.0, 0.0, 600.0, 300.0)
        );

        let snapped = snap_move(
            ArBox {
                l: 956.0,
                t: 0.0,
                r: 1056.0,
                b: 100.0,
            },
            1920.0,
            1080.0,
            &[],
            14.0,
        );
        assert_eq!(snapped.dx, 4.0);
        assert!(snapped.guides_x.contains(&960.0));
    }
}
