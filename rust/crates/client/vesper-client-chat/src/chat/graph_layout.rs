//! Deterministic force-directed layout for the `graph` rich block (`ChatGraphAndPlotLogic.swift`).

use std::collections::HashMap;
use std::f64::consts::PI;

use vesper_client_rich_blocks::graphs::RbGraphSpec;

/// A node's centre in the graph's virtual canvas.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CcChatGraphPosition {
    pub x: f64,
    pub y: f64,
}

/// Minimum centre distance between two node labels before the collision pass pushes them apart.
const MIN_LABEL_SEP_X: f64 = 68.0;
const MIN_LABEL_SEP_Y: f64 = 30.0;

/// Force-directed layout with label-clearance collision resolution so a 40-node graph renders
/// cleanly without overlapping labels at default zoom. Positions are keyed by node id.
#[uniffi::export(default(width = 720.0, height = 460.0, iterations = 140))]
pub fn cc_chat_graph_layout(
    spec: RbGraphSpec,
    width: f64,
    height: f64,
    iterations: u32,
) -> HashMap<String, CcChatGraphPosition> {
    let n = spec.nodes.len();
    if n == 0 {
        return HashMap::new();
    }
    if n == 1 {
        let centre = CcChatGraphPosition {
            x: width / 2.0,
            y: height / 2.0,
        };
        return HashMap::from([(spec.nodes[0].id.clone(), centre)]);
    }

    // Golden-angle spiral initial placement (deterministic & well-spaced)
    let cx = width / 2.0;
    let cy = height / 2.0;
    let max_r = width.min(height) * 0.42;
    let golden_angle = PI * (3.0 - 5.0_f64.sqrt());
    let (mut xs, mut ys): (Vec<f64>, Vec<f64>) = (0..n)
        .map(|i| {
            let r = max_r * ((i + 1) as f64 / n as f64).sqrt();
            let theta = i as f64 * golden_angle;
            (cx + r * theta.cos(), cy + r * theta.sin())
        })
        .unzip();

    let index_by_id: HashMap<&str, usize> = spec
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id.as_str(), i))
        .collect();
    let edge_pairs: Vec<(usize, usize)> = spec
        .edges
        .iter()
        .filter_map(|e| {
            let u = *index_by_id.get(e.from.as_str())?;
            let v = *index_by_id.get(e.to.as_str())?;
            (u != v).then_some((u, v))
        })
        .collect();

    // Scale virtual canvas area gently with node count so dense graphs stay legible.
    let area = (width * height).max(n as f64 * 6_400.0);
    let k = (area / n as f64).sqrt();

    let mut disp_x = vec![0.0; n];
    let mut disp_y = vec![0.0; n];
    let mut temp = width.min(height) * 0.14;

    for _ in 0..iterations {
        disp_x.fill(0.0);
        disp_y.fill(0.0);

        // Pairwise repulsion
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = xs[i] - xs[j];
                let dy = ys[i] - ys[j];
                let dist = (dx * dx + dy * dy).sqrt().max(0.01);
                let force = (k * k) / dist;
                let fx = (dx / dist) * force;
                let fy = (dy / dist) * force;
                disp_x[i] += fx;
                disp_y[i] += fy;
                disp_x[j] -= fx;
                disp_y[j] -= fy;
            }
        }

        // Spring attraction along edges
        for &(u, v) in &edge_pairs {
            let dx = xs[u] - xs[v];
            let dy = ys[u] - ys[v];
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);
            let force = (dist * dist) / k;
            let fx = (dx / dist) * force * 0.7;
            let fy = (dy / dist) * force * 0.7;
            disp_x[u] -= fx;
            disp_y[u] -= fy;
            disp_x[v] += fx;
            disp_y[v] += fy;
        }

        // Gentle gravity toward center
        for i in 0..n {
            disp_x[i] += (cx - xs[i]) * 0.08;
            disp_y[i] += (cy - ys[i]) * 0.08;
        }

        for i in 0..n {
            let len = (disp_x[i] * disp_x[i] + disp_y[i] * disp_y[i])
                .sqrt()
                .max(0.01);
            let step = len.min(temp);
            xs[i] += (disp_x[i] / len) * step;
            ys[i] += (disp_y[i] / len) * step;
        }

        temp *= 0.965;
    }

    // Dedicated label-box collision resolution pass so node labels never overlap.
    for _ in 0..45 {
        let mut moved = false;
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = xs[j] - xs[i];
                let dy = ys[j] - ys[i];
                let overlap_x = MIN_LABEL_SEP_X - dx.abs();
                let overlap_y = MIN_LABEL_SEP_Y - dy.abs();
                if overlap_x > 0.0 && overlap_y > 0.0 {
                    moved = true;
                    if overlap_x < overlap_y {
                        let push = (overlap_x / 2.0) + 1.0;
                        let sign = if dx >= 0.0 { 1.0 } else { -1.0 };
                        xs[i] -= sign * push;
                        xs[j] += sign * push;
                    } else {
                        let push = (overlap_y / 2.0) + 1.0;
                        let sign = if dy >= 0.0 { 1.0 } else { -1.0 };
                        ys[i] -= sign * push;
                        ys[j] += sign * push;
                    }
                }
            }
        }
        if !moved {
            break;
        }
    }

    // Normalize into padded viewport preserving aspect ratio and label spacing.
    let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let pad_x = 56.0;
    let pad_y = 34.0;
    let target_w = (width - pad_x * 2.0).max(span_x);
    let target_h = (height - pad_y * 2.0).max(span_y);
    let scale = (target_w / span_x).min(target_h / span_y).min(1.0);
    let offset_x = (width - span_x * scale) / 2.0 - min_x * scale;
    let offset_y = (height - span_y * scale) / 2.0 - min_y * scale;

    spec.nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let pos = CcChatGraphPosition {
                x: xs[i] * scale + offset_x,
                y: ys[i] * scale + offset_y,
            };
            (node.id.clone(), pos)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_client_rich_blocks::graphs::{RbGraphEdge, RbGraphNode};

    fn spec(ids: &[&str], edges: &[(&str, &str)]) -> RbGraphSpec {
        RbGraphSpec {
            title: None,
            subtitle: None,
            nodes: ids
                .iter()
                .map(|id| RbGraphNode {
                    id: (*id).into(),
                    label: (*id).into(),
                    group: None,
                    size: 1.0,
                })
                .collect(),
            edges: edges
                .iter()
                .enumerate()
                .map(|(i, (from, to))| RbGraphEdge {
                    id: i as u32,
                    from: (*from).into(),
                    to: (*to).into(),
                    label: None,
                    directed: false,
                })
                .collect(),
            groups: vec![],
        }
    }

    #[test]
    fn empty_and_single_node_layouts() {
        assert!(cc_chat_graph_layout(spec(&[], &[]), 720.0, 460.0, 140).is_empty());
        let one = cc_chat_graph_layout(spec(&["a"], &[]), 720.0, 460.0, 140);
        assert_eq!(one["a"], CcChatGraphPosition { x: 360.0, y: 230.0 });
    }

    #[test]
    fn layout_is_deterministic_centred_and_labels_clear() {
        let ids = ["a", "b", "c", "d", "e", "f"];
        let edges = [
            ("a", "b"),
            ("b", "c"),
            ("c", "a"),
            ("d", "e"),
            ("x", "a"),
            ("f", "f"),
        ];
        let first = cc_chat_graph_layout(spec(&ids, &edges), 720.0, 460.0, 140);
        let again = cc_chat_graph_layout(spec(&ids, &edges), 720.0, 460.0, 140);
        assert_eq!(first, again);
        assert_eq!(first.len(), ids.len());
        let xs = first.values().map(|p| p.x);
        let ys = first.values().map(|p| p.y);
        let mid_x =
            (xs.clone().fold(f64::INFINITY, f64::min) + xs.fold(f64::NEG_INFINITY, f64::max)) / 2.0;
        let mid_y =
            (ys.clone().fold(f64::INFINITY, f64::min) + ys.fold(f64::NEG_INFINITY, f64::max)) / 2.0;
        assert!((mid_x - 360.0).abs() < 1e-6 && (mid_y - 230.0).abs() < 1e-6);
        for (i, a) in ids.iter().enumerate() {
            for b in &ids[i + 1..] {
                let (pa, pb) = (first[*a], first[*b]);
                let clear = (pa.x - pb.x).abs() >= MIN_LABEL_SEP_X - 1e-6
                    || (pa.y - pb.y).abs() >= MIN_LABEL_SEP_Y - 1e-6;
                assert!(clear, "{a} and {b} overlap");
            }
        }
    }
}
