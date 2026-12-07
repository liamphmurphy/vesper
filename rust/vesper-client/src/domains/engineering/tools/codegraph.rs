//! CodeGraph API path helpers and Architecture Map layout/hit-test/analysis logic
//! (`CodeGraphAPI.swift`, `CodeGraphLogic.swift`).

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::util::percent_encode_segment;

const MIN_SCALE: f64 = 0.22;
const MAX_SCALE: f64 = 3.2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlCgPackageNode {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub file_count: i64,
    #[serde(default)]
    pub symbol_count: i64,
    #[serde(default)]
    pub exported_count: i64,
    #[serde(default)]
    pub in_degree: i64,
    #[serde(default)]
    pub out_degree: i64,
    #[serde(default)]
    pub in_cycle: bool,
    #[serde(default)]
    pub sample_files: Vec<String>,
}

pub type PackageNode = EnTlCgPackageNode;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlCgPackageEdge {
    pub from: String,
    pub to: String,
    #[serde(default = "default_weight")]
    pub weight: i64,
    #[serde(default = "default_edge_kind")]
    pub kind: String,
    #[serde(default)]
    pub in_cycle: bool,
}

pub type PackageEdge = EnTlCgPackageEdge;

fn default_weight() -> i64 {
    1
}

fn default_edge_kind() -> String {
    "import".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlCgPositionedNode {
    pub node: EnTlCgPackageNode,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub layer: i64,
    pub subsystem: String,
}

pub type PositionedNode = EnTlCgPositionedNode;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlCgGraphBounds {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}

pub type GraphBounds = EnTlCgGraphBounds;

impl Default for EnTlCgGraphBounds {
    fn default() -> Self {
        Self {
            min_x: -200.0,
            max_x: 200.0,
            min_y: -150.0,
            max_y: 150.0,
        }
    }
}

impl EnTlCgGraphBounds {
    fn width(self) -> f64 {
        (self.max_x - self.min_x).max(1.0)
    }

    fn height(self) -> f64 {
        (self.max_y - self.min_y).max(1.0)
    }

    fn center_x(self) -> f64 {
        (self.min_x + self.max_x) * 0.5
    }

    fn center_y(self) -> f64 {
        (self.min_y + self.max_y) * 0.5
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlCgGraphLayout {
    pub nodes: Vec<EnTlCgPositionedNode>,
    pub edges: Vec<EnTlCgPackageEdge>,
    pub bounds: EnTlCgGraphBounds,
}

pub type GraphLayout = EnTlCgGraphLayout;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlCgNeighborhoodResult {
    pub focus_id: String,
    pub incoming_node_ids: Vec<String>,
    pub outgoing_node_ids: Vec<String>,
    pub incoming_edges: Vec<EnTlCgPackageEdge>,
    pub outgoing_edges: Vec<EnTlCgPackageEdge>,
}

pub type NeighborhoodResult = EnTlCgNeighborhoodResult;

pub fn api_path(route: &str, id: Option<&str>) -> Result<String, String> {
    match route {
        "repos" => Ok("/codegraph/repos".to_string()),
        "delete_repo" => Ok(format!(
            "/codegraph/repos/{}",
            percent_encode_segment(id.unwrap_or_default())
        )),
        "packages" => Ok("/codegraph/packages".to_string()),
        "blast_radius" => Ok("/codegraph/blast-radius".to_string()),
        "dead_symbols" => Ok("/codegraph/dead-symbols".to_string()),
        "symbols" => Ok("/codegraph/symbols".to_string()),
        "definition" => Ok("/codegraph/definition".to_string()),
        other => Err(format!("unknown codegraph route: {other}")),
    }
}

pub fn clamp_scale(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    value.clamp(MIN_SCALE, MAX_SCALE)
}

pub fn base_pixels_per_unit(bounds: GraphBounds, canvas_width: f64, canvas_height: f64) -> f64 {
    let usable_w = (canvas_width - 88.0).max(120.0);
    let usable_h = (canvas_height - 104.0).max(120.0);
    let fit = (usable_w / bounds.width()).min(usable_h / bounds.height());
    fit.clamp(0.18, 1.35)
}

#[allow(clippy::too_many_arguments)]
pub fn world_to_screen(
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    x: f64,
    y: f64,
    bounds: GraphBounds,
    canvas_width: f64,
    canvas_height: f64,
) -> (f64, f64) {
    let s = base_pixels_per_unit(bounds, canvas_width, canvas_height) * clamp_scale(scale);
    let sx = canvas_width * 0.5 + (x - bounds.center_x()) * s + offset_x;
    let sy = canvas_height * 0.5 + (y - bounds.center_y()) * s + offset_y;
    (sx, sy)
}

#[allow(clippy::too_many_arguments)]
pub fn screen_to_world(
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    x: f64,
    y: f64,
    bounds: GraphBounds,
    canvas_width: f64,
    canvas_height: f64,
) -> (f64, f64) {
    let s =
        (base_pixels_per_unit(bounds, canvas_width, canvas_height) * clamp_scale(scale)).max(0.001);
    let wx = (x - canvas_width * 0.5 - offset_x) / s + bounds.center_x();
    let wy = (y - canvas_height * 0.5 - offset_y) / s + bounds.center_y();
    (wx, wy)
}

#[allow(clippy::too_many_arguments)]
pub fn viewport_zoomed(
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    factor: f64,
    anchor_x: f64,
    anchor_y: f64,
    bounds: GraphBounds,
    canvas_width: f64,
    canvas_height: f64,
) -> (f64, f64, f64) {
    let next_scale = clamp_scale(scale * factor);
    let (wx, wy) = screen_to_world(
        scale,
        offset_x,
        offset_y,
        anchor_x,
        anchor_y,
        bounds,
        canvas_width,
        canvas_height,
    );
    let (sx, sy) = world_to_screen(
        next_scale,
        offset_x,
        offset_y,
        wx,
        wy,
        bounds,
        canvas_width,
        canvas_height,
    );
    (
        next_scale,
        offset_x + (anchor_x - sx),
        offset_y + (anchor_y - sy),
    )
}

pub fn subsystem_key(dir: &str) -> String {
    let trimmed = dir.trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return "root".to_string();
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    match (parts.first(), parts.get(1)) {
        (Some(a), Some(b)) => format!("{a}/{b}"),
        (Some(a), None) => (*a).to_string(),
        _ => "root".to_string(),
    }
}

pub fn card_size(name: &str, symbol_count: i64) -> (f64, f64) {
    let name_len = name.chars().count() as i64;
    let name_bonus = ((name_len - 8).max(0) as f64 * 4.2).min(46.0);
    let sym_bonus = ((symbol_count.max(1) as f64).log10() * 8.0).min(22.0);
    let width = (168.0 + name_bonus + sym_bonus * 0.5).clamp(168.0, 236.0);
    let height = (58.0 + sym_bonus * 0.55).clamp(58.0, 72.0);
    (width, height)
}

fn barycenter(neighbors: &[String], order_index: &HashMap<String, f64>, fallback: f64) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for nb in neighbors {
        if let Some(&idx) = order_index.get(nb) {
            sum += idx;
            count += 1;
        }
    }
    if count == 0 {
        fallback
    } else {
        sum / count as f64
    }
}

pub fn layout(nodes: &[PackageNode], edges: &[PackageEdge]) -> GraphLayout {
    if nodes.is_empty() {
        return GraphLayout {
            nodes: Vec::new(),
            edges: edges.to_vec(),
            bounds: GraphBounds::default(),
        };
    }

    let mut sorted_nodes = nodes.to_vec();
    sorted_nodes.sort_by(|a, b| a.id.cmp(&b.id));

    let node_by_id: HashMap<String, PackageNode> = sorted_nodes
        .iter()
        .cloned()
        .map(|n| (n.id.clone(), n))
        .collect();

    let valid_edges: Vec<PackageEdge> = edges
        .iter()
        .filter(|e| {
            node_by_id.contains_key(&e.from) && node_by_id.contains_key(&e.to) && e.from != e.to
        })
        .cloned()
        .collect();

    let mut outgoing: HashMap<String, Vec<String>> = HashMap::new();
    let mut incoming: HashMap<String, Vec<String>> = HashMap::new();
    let mut in_deg_remaining: HashMap<String, i64> = HashMap::new();

    for n in &sorted_nodes {
        outgoing.insert(n.id.clone(), Vec::new());
        incoming.insert(n.id.clone(), Vec::new());
        in_deg_remaining.insert(n.id.clone(), 0);
    }
    for e in &valid_edges {
        outgoing
            .entry(e.from.clone())
            .or_default()
            .push(e.to.clone());
        incoming
            .entry(e.to.clone())
            .or_default()
            .push(e.from.clone());
        *in_deg_remaining.entry(e.to.clone()).or_insert(0) += 1;
    }
    for n in &sorted_nodes {
        if let Some(list) = outgoing.get_mut(&n.id) {
            list.sort();
        }
        if let Some(list) = incoming.get_mut(&n.id) {
            list.sort();
        }
    }

    // 1. Topological layers (cycle-safe Kahn pass + deterministic fallback for SCCs).
    let mut layer_by_id: HashMap<String, i64> = HashMap::new();
    let mut queue: VecDeque<String> = sorted_nodes
        .iter()
        .filter(|n| in_deg_remaining.get(&n.id).copied().unwrap_or(0) == 0)
        .map(|n| n.id.clone())
        .collect();
    let mut visited: HashSet<String> = HashSet::new();

    while let Some(u) = queue.pop_front() {
        if !visited.insert(u.clone()) {
            continue;
        }
        let current_layer = layer_by_id.get(&u).copied().unwrap_or(0);
        if let Some(outs) = outgoing.get(&u) {
            for v in outs {
                let next_l = layer_by_id
                    .get(v)
                    .copied()
                    .unwrap_or(0)
                    .max(current_layer + 1);
                layer_by_id.insert(v.clone(), next_l);
                let next_in = in_deg_remaining.get(v).copied().unwrap_or(1) - 1;
                in_deg_remaining.insert(v.clone(), next_in);
                if next_in <= 0 && !visited.contains(v) {
                    queue.push_back(v.clone());
                }
            }
        }
    }

    for n in &sorted_nodes {
        if visited.contains(&n.id) {
            continue;
        }
        let max_parent = incoming
            .get(&n.id)
            .into_iter()
            .flatten()
            .filter_map(|p| layer_by_id.get(p).copied())
            .max();
        let assigned = match max_parent {
            Some(mp) => mp + 1,
            None => {
                if n.in_degree == 0 {
                    0
                } else {
                    1
                }
            }
        };
        layer_by_id.insert(n.id.clone(), assigned);
    }

    let max_raw_layer = layer_by_id.values().copied().max().unwrap_or(0);
    let max_allowed_layers: i64 = 8;
    if max_raw_layer >= max_allowed_layers {
        for n in &sorted_nodes {
            let raw = layer_by_id.get(&n.id).copied().unwrap_or(0);
            let scaled = ((raw as f64) * ((max_allowed_layers - 1) as f64) / (max_raw_layer as f64))
                .round() as i64;
            layer_by_id.insert(n.id.clone(), scaled);
        }
    }

    let max_layer = layer_by_id.values().copied().max().unwrap_or(0).max(0) as usize;
    let mut layers: Vec<Vec<String>> = vec![Vec::new(); max_layer + 1];
    for n in &sorted_nodes {
        let l = layer_by_id
            .get(&n.id)
            .copied()
            .unwrap_or(0)
            .clamp(0, max_layer as i64) as usize;
        if let Some(bucket) = layers.get_mut(l) {
            bucket.push(n.id.clone());
        }
    }

    let subsystem_by_id: HashMap<String, String> = sorted_nodes
        .iter()
        .map(|n| (n.id.clone(), subsystem_key(&n.dir)))
        .collect();

    for layer in &mut layers {
        layer.sort_by(|lhs, rhs| {
            let sub_l = subsystem_by_id.get(lhs).map(String::as_str).unwrap_or("");
            let sub_r = subsystem_by_id.get(rhs).map(String::as_str).unwrap_or("");
            if sub_l != sub_r {
                return sub_l.cmp(sub_r);
            }
            let nl = node_by_id.get(lhs);
            let nr = node_by_id.get(rhs);
            let cyc_l = nl.map(|n| n.in_cycle).unwrap_or(false);
            let cyc_r = nr.map(|n| n.in_cycle).unwrap_or(false);
            if cyc_l != cyc_r {
                return cyc_r.cmp(&cyc_l);
            }
            let sym_l = nl.map(|n| n.symbol_count).unwrap_or(0);
            let sym_r = nr.map(|n| n.symbol_count).unwrap_or(0);
            if sym_l != sym_r {
                return sym_r.cmp(&sym_l);
            }
            lhs.cmp(rhs)
        });
    }

    // 2. Barycenter crossing minimization (3 sweeps top-down & bottom-up).
    let mut order_index: HashMap<String, f64> = HashMap::new();
    let refresh_order = |layers: &[Vec<String>], order_index: &mut HashMap<String, f64>| {
        for row in layers {
            for (idx, id) in row.iter().enumerate() {
                order_index.insert(id.clone(), idx as f64);
            }
        }
    };
    refresh_order(&layers, &mut order_index);

    if layers.len() > 1 {
        for _ in 0..3 {
            for l in 1..layers.len() {
                if let Some(row) = layers.get_mut(l) {
                    row.sort_by(|lhs, rhs| {
                        let fb_l = order_index.get(lhs).copied().unwrap_or(0.0);
                        let fb_r = order_index.get(rhs).copied().unwrap_or(0.0);
                        let bl = barycenter(
                            incoming.get(lhs).map(Vec::as_slice).unwrap_or(&[]),
                            &order_index,
                            fb_l,
                        );
                        let br = barycenter(
                            incoming.get(rhs).map(Vec::as_slice).unwrap_or(&[]),
                            &order_index,
                            fb_r,
                        );
                        if (bl - br).abs() > 0.001 {
                            return bl.total_cmp(&br);
                        }
                        lhs.cmp(rhs)
                    });
                }
                refresh_order(&layers, &mut order_index);
            }
            for l in (0..layers.len() - 1).rev() {
                if let Some(row) = layers.get_mut(l) {
                    row.sort_by(|lhs, rhs| {
                        let fb_l = order_index.get(lhs).copied().unwrap_or(0.0);
                        let fb_r = order_index.get(rhs).copied().unwrap_or(0.0);
                        let bl = barycenter(
                            outgoing.get(lhs).map(Vec::as_slice).unwrap_or(&[]),
                            &order_index,
                            fb_l,
                        );
                        let br = barycenter(
                            outgoing.get(rhs).map(Vec::as_slice).unwrap_or(&[]),
                            &order_index,
                            fb_r,
                        );
                        if (bl - br).abs() > 0.001 {
                            return bl.total_cmp(&br);
                        }
                        lhs.cmp(rhs)
                    });
                }
                refresh_order(&layers, &mut order_index);
            }
        }
    }

    // 3. Card sizing & initial centered row coordinates.
    let mut size_by_id: HashMap<String, (f64, f64)> = HashMap::new();
    for n in &sorted_nodes {
        size_by_id.insert(n.id.clone(), card_size(&n.name, n.symbol_count));
    }

    let horizontal_gap = 38.0;
    let vertical_pitch = 132.0;
    let mut pos_by_id: HashMap<String, (f64, f64)> = HashMap::new();

    for (l, row) in layers.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        let widths: Vec<f64> = row
            .iter()
            .map(|id| size_by_id.get(id).map(|s| s.0).unwrap_or(188.0))
            .collect();
        let total_w: f64 =
            widths.iter().sum::<f64>() + (row.len().saturating_sub(1) as f64) * horizontal_gap;
        let mut cursor_x = -total_w * 0.5;
        let y = (l as f64) * vertical_pitch;
        for (id, &w) in row.iter().zip(widths.iter()) {
            pos_by_id.insert(id.clone(), (cursor_x + w * 0.5, y));
            cursor_x += w + horizontal_gap;
        }
    }

    // 4. Deterministic horizontal spring relaxation with strict non-overlap enforcement.
    for _ in 0..4 {
        for row in &layers {
            if row.is_empty() {
                continue;
            }
            let mut target_x: Vec<f64> = Vec::with_capacity(row.len());
            for id in row {
                let current_x = pos_by_id.get(id).map(|p| p.0).unwrap_or(0.0);
                let inc = incoming.get(id).map(Vec::as_slice).unwrap_or(&[]);
                let out = outgoing.get(id).map(Vec::as_slice).unwrap_or(&[]);
                let total_nb = inc.len() + out.len();
                if total_nb == 0 {
                    target_x.push(current_x);
                } else {
                    let sum: f64 = inc
                        .iter()
                        .chain(out.iter())
                        .filter_map(|nb| pos_by_id.get(nb).map(|p| p.0))
                        .sum();
                    let avg = sum / total_nb as f64;
                    target_x.push(current_x * 0.55 + avg * 0.45);
                }
            }
            for i in 1..row.len() {
                let prev_w = row
                    .get(i - 1)
                    .and_then(|id| size_by_id.get(id))
                    .map(|s| s.0)
                    .unwrap_or(188.0);
                let cur_w = row
                    .get(i)
                    .and_then(|id| size_by_id.get(id))
                    .map(|s| s.0)
                    .unwrap_or(188.0);
                let prev_x = target_x.get(i - 1).copied().unwrap_or(0.0);
                let min_allowed = prev_x + (prev_w + cur_w) * 0.5 + horizontal_gap;
                if let Some(cur_x) = target_x.get_mut(i)
                    && *cur_x < min_allowed
                {
                    *cur_x = min_allowed;
                }
            }
            if let (Some(&first_x), Some(&last_x)) = (target_x.first(), target_x.last()) {
                let shift = (first_x + last_x) * 0.5;
                for (id, &tx) in row.iter().zip(target_x.iter()) {
                    if let Some(pos) = pos_by_id.get_mut(id) {
                        pos.0 = tx - shift;
                    }
                }
            }
        }
    }

    // 5. Build positioned nodes & bounds.
    let mut positioned: Vec<PositionedNode> = Vec::with_capacity(sorted_nodes.len());
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for n in sorted_nodes {
        let (x, y) = pos_by_id.get(&n.id).copied().unwrap_or((0.0, 0.0));
        let (w, h) = size_by_id.get(&n.id).copied().unwrap_or((188.0, 62.0));
        let layer = layer_by_id.get(&n.id).copied().unwrap_or(0);
        let subsystem = subsystem_by_id.get(&n.id).cloned().unwrap_or_default();
        min_x = min_x.min(x - w * 0.5);
        max_x = max_x.max(x + w * 0.5);
        min_y = min_y.min(y - h * 0.5);
        max_y = max_y.max(y + h * 0.5);
        positioned.push(PositionedNode {
            node: n,
            x,
            y,
            width: w,
            height: h,
            layer,
            subsystem,
        });
    }

    let padding = 64.0;
    let bounds = GraphBounds {
        min_x: if min_x.is_finite() {
            min_x - padding
        } else {
            -200.0
        },
        max_x: if max_x.is_finite() {
            max_x + padding
        } else {
            200.0
        },
        min_y: if min_y.is_finite() {
            min_y - padding
        } else {
            -150.0
        },
        max_y: if max_y.is_finite() {
            max_y + padding
        } else {
            150.0
        },
    };

    let mut sorted_edges = valid_edges;
    sorted_edges.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.kind.cmp(&b.kind))
    });

    GraphLayout {
        nodes: positioned,
        edges: sorted_edges,
        bounds,
    }
}

pub fn hit_test(
    world_x: f64,
    world_y: f64,
    nodes: &[PositionedNode],
    tolerance: f64,
) -> Option<&PositionedNode> {
    for item in nodes.iter().rev() {
        let min_x = item.x - item.width * 0.5;
        let max_x = item.x + item.width * 0.5;
        let min_y = item.y - item.height * 0.5;
        let max_y = item.y + item.height * 0.5;
        if world_x >= min_x - tolerance
            && world_x <= max_x + tolerance
            && world_y >= min_y - tolerance
            && world_y <= max_y + tolerance
        {
            return Some(item);
        }
    }
    None
}

pub fn neighborhood(node_id: &str, edges: &[PackageEdge]) -> NeighborhoodResult {
    let mut incoming_set = HashSet::new();
    let mut outgoing_set = HashSet::new();
    let mut incoming_ids = Vec::new();
    let mut outgoing_ids = Vec::new();
    let mut incoming_edges = Vec::new();
    let mut outgoing_edges = Vec::new();

    for edge in edges {
        if edge.to == node_id {
            if incoming_set.insert(edge.from.clone()) {
                incoming_ids.push(edge.from.clone());
            }
            incoming_edges.push(edge.clone());
        }
        if edge.from == node_id {
            if outgoing_set.insert(edge.to.clone()) {
                outgoing_ids.push(edge.to.clone());
            }
            outgoing_edges.push(edge.clone());
        }
    }

    NeighborhoodResult {
        focus_id: node_id.to_string(),
        incoming_node_ids: incoming_ids,
        outgoing_node_ids: outgoing_ids,
        incoming_edges,
        outgoing_edges,
    }
}

pub fn cycles_containing(node_id: &str, cycles: &[Vec<String>]) -> Vec<Vec<String>> {
    cycles
        .iter()
        .filter(|c| c.iter().any(|id| id == node_id))
        .cloned()
        .collect()
}

pub fn risk_info(risk_level: &str) -> (&'static str, &'static str, &'static str) {
    match risk_level.trim().to_ascii_lowercase().as_str() {
        "critical" => ("CRITICAL", "danger", "#DC2626"),
        "high" => ("HIGH", "blocked", "#EA580C"),
        "medium" => ("MEDIUM", "warning", "#D97706"),
        _ => ("LOW", "done", "#16A34A"),
    }
}

pub fn role_info(role: &str) -> (&'static str, &'static str) {
    match role.trim().to_ascii_lowercase().as_str() {
        "handler" => ("Handler", "danger"),
        "service" => ("Service", "warning"),
        "ui" => ("UI", "accent"),
        "test" => ("Test", "done"),
        _ => ("Other", "neutral"),
    }
}

fn capitalize_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start_of_word = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if start_of_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                start_of_word = false;
            } else {
                for low in ch.to_lowercase() {
                    out.push(low);
                }
            }
        } else {
            out.push(ch);
            start_of_word = true;
        }
    }
    out
}

pub fn language_info(language: &str) -> (String, &'static str) {
    let clean = language.trim();
    match clean.to_ascii_lowercase().as_str() {
        "go" => ("Go".to_string(), "#00ADD8"),
        "swift" => ("Swift".to_string(), "#F05138"),
        "ts" | "typescript" => ("TypeScript".to_string(), "#3178C6"),
        "js" | "javascript" => ("JavaScript".to_string(), "#EAB308"),
        _ => {
            let label = if clean.is_empty() {
                "Other".to_string()
            } else {
                capitalize_words(clean)
            };
            (label, "#64748B")
        }
    }
}

pub fn suggested_test_command(affected_tests: &[String]) -> Option<String> {
    if affected_tests.is_empty() {
        return None;
    }
    let mut go_dirs: Vec<String> = affected_tests
        .iter()
        .filter(|p| p.ends_with("_test.go"))
        .map(|path| {
            let trimmed = path.trim_end_matches('/');
            let dir = match trimmed.rfind('/') {
                Some(idx) => trimmed.get(..idx).unwrap_or(""),
                None => "",
            };
            if dir.is_empty() {
                ".".to_string()
            } else {
                format!("./{dir}")
            }
        })
        .collect();
    go_dirs.sort();
    go_dirs.dedup();
    if !go_dirs.is_empty() {
        let trimmed: Vec<String> = go_dirs
            .into_iter()
            .map(|d| match d.strip_prefix("./server/") {
                Some(rest) => format!("./{rest}"),
                None => d,
            })
            .collect();
        return Some(format!("cd server && go test {}", trimmed.join(" ")));
    }

    let mut swift_filters: Vec<String> = affected_tests
        .iter()
        .filter(|p| p.ends_with(".swift"))
        .map(|path| {
            let last = path.rsplit('/').next().unwrap_or(path.as_str());
            last.strip_suffix(".swift").unwrap_or(last).to_string()
        })
        .collect();
    swift_filters.sort();
    swift_filters.dedup();
    if !swift_filters.is_empty() {
        return Some(format!(
            "cd macos && swift test --filter '{}'",
            swift_filters.join("|")
        ));
    }
    None
}

pub fn dev_workspace_href(repo_path: Option<&str>) -> String {
    match repo_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("/dev?cwd={}", percent_encode_segment(p)),
        None => "/dev".to_string(),
    }
}

pub fn pr_workbench_href() -> &'static str {
    "/prs"
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EnTlCgPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EnTlCgViewport {
    pub scale: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EnTlCgSize {
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlCgRiskInfo {
    pub label: String,
    pub tone: String,
    pub hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlCgRoleInfo {
    pub label: String,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlCgLanguageInfo {
    pub label: String,
    pub accent_hex: String,
}

#[uniffi::export]
pub fn en_tl_cg_clamp_scale(value: f64) -> f64 {
    clamp_scale(value)
}

#[uniffi::export]
pub fn en_tl_cg_base_pixels_per_unit(
    bounds: EnTlCgGraphBounds,
    canvas_width: f64,
    canvas_height: f64,
) -> f64 {
    base_pixels_per_unit(bounds, canvas_width, canvas_height)
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn en_tl_cg_world_to_screen(
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    x: f64,
    y: f64,
    bounds: EnTlCgGraphBounds,
    canvas_width: f64,
    canvas_height: f64,
) -> EnTlCgPoint {
    let (sx, sy) = world_to_screen(
        scale,
        offset_x,
        offset_y,
        x,
        y,
        bounds,
        canvas_width,
        canvas_height,
    );
    EnTlCgPoint { x: sx, y: sy }
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn en_tl_cg_screen_to_world(
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    x: f64,
    y: f64,
    bounds: EnTlCgGraphBounds,
    canvas_width: f64,
    canvas_height: f64,
) -> EnTlCgPoint {
    let (wx, wy) = screen_to_world(
        scale,
        offset_x,
        offset_y,
        x,
        y,
        bounds,
        canvas_width,
        canvas_height,
    );
    EnTlCgPoint { x: wx, y: wy }
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn en_tl_cg_viewport_zoomed(
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    factor: f64,
    anchor_x: f64,
    anchor_y: f64,
    bounds: EnTlCgGraphBounds,
    canvas_width: f64,
    canvas_height: f64,
) -> EnTlCgViewport {
    let (next_scale, next_ox, next_oy) = viewport_zoomed(
        scale,
        offset_x,
        offset_y,
        factor,
        anchor_x,
        anchor_y,
        bounds,
        canvas_width,
        canvas_height,
    );
    EnTlCgViewport {
        scale: next_scale,
        offset_x: next_ox,
        offset_y: next_oy,
    }
}

#[uniffi::export]
pub fn en_tl_cg_layout(
    nodes: Vec<EnTlCgPackageNode>,
    edges: Vec<EnTlCgPackageEdge>,
) -> EnTlCgGraphLayout {
    layout(&nodes, &edges)
}

#[uniffi::export]
pub fn en_tl_cg_hit_test(
    world_x: f64,
    world_y: f64,
    nodes: Vec<EnTlCgPositionedNode>,
    tolerance: f64,
) -> Option<EnTlCgPositionedNode> {
    hit_test(world_x, world_y, &nodes, tolerance).cloned()
}

#[uniffi::export]
pub fn en_tl_cg_neighborhood(
    node_id: String,
    edges: Vec<EnTlCgPackageEdge>,
) -> EnTlCgNeighborhoodResult {
    neighborhood(&node_id, &edges)
}

#[uniffi::export]
pub fn en_tl_cg_cycles_containing(node_id: String, cycles: Vec<Vec<String>>) -> Vec<Vec<String>> {
    cycles_containing(&node_id, &cycles)
}

#[uniffi::export]
pub fn en_tl_cg_subsystem_key(dir: String) -> String {
    subsystem_key(&dir)
}

#[uniffi::export]
pub fn en_tl_cg_card_size(name: String, symbol_count: i64) -> EnTlCgSize {
    let (w, h) = card_size(&name, symbol_count);
    EnTlCgSize { w, h }
}

#[uniffi::export]
pub fn en_tl_cg_risk_info(risk_level: String) -> EnTlCgRiskInfo {
    let (label, tone, hex) = risk_info(&risk_level);
    EnTlCgRiskInfo {
        label: label.to_string(),
        tone: tone.to_string(),
        hex: hex.to_string(),
    }
}

#[uniffi::export]
pub fn en_tl_cg_role_info(role: String) -> EnTlCgRoleInfo {
    let (label, tone) = role_info(&role);
    EnTlCgRoleInfo {
        label: label.to_string(),
        tone: tone.to_string(),
    }
}

#[uniffi::export]
pub fn en_tl_cg_language_info(language: String) -> EnTlCgLanguageInfo {
    let (label, accent_hex) = language_info(&language);
    EnTlCgLanguageInfo {
        label,
        accent_hex: accent_hex.to_string(),
    }
}

#[uniffi::export]
pub fn en_tl_cg_suggested_test_command(affected_tests: Vec<String>) -> Option<String> {
    suggested_test_command(&affected_tests)
}

#[uniffi::export]
pub fn en_tl_cg_dev_workspace_href(repo_path: Option<String>) -> String {
    dev_workspace_href(repo_path.as_deref())
}

#[uniffi::export]
pub fn en_tl_cg_pr_workbench_href() -> String {
    pr_workbench_href().to_string()
}

#[uniffi::export]
pub fn en_api_codegraph_path(route: String, id: Option<String>) -> Option<String> {
    api_path(&route, id.as_deref()).ok()
}

// MARK: - Wire DTOs & Dispatch

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiPathReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Serialize)]
struct PathResp {
    path: String,
}

#[derive(Deserialize)]
struct ValueReq {
    value: f64,
}

#[derive(Serialize)]
struct ValueResp {
    value: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BasePpuReq {
    bounds: GraphBounds,
    canvas_width: f64,
    canvas_height: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TransformReq {
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    x: f64,
    y: f64,
    bounds: GraphBounds,
    canvas_width: f64,
    canvas_height: f64,
}

#[derive(Serialize)]
struct PointResp {
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ZoomReq {
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    factor: f64,
    anchor_x: f64,
    anchor_y: f64,
    bounds: GraphBounds,
    canvas_width: f64,
    canvas_height: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportResp {
    scale: f64,
    offset_x: f64,
    offset_y: f64,
}

#[derive(Deserialize)]
struct LayoutReq {
    nodes: Vec<PackageNode>,
    edges: Vec<PackageEdge>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HitTestReq {
    world_x: f64,
    world_y: f64,
    nodes: Vec<PositionedNode>,
    tolerance: f64,
}

#[derive(Serialize)]
struct HitTestResp {
    node: Option<PositionedNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NeighborhoodReq {
    node_id: String,
    edges: Vec<PackageEdge>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CyclesReq {
    node_id: String,
    cycles: Vec<Vec<String>>,
}

#[derive(Serialize)]
struct CyclesResp {
    cycles: Vec<Vec<String>>,
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CardSizeReq {
    name: String,
    symbol_count: i64,
}

#[derive(Serialize)]
struct SizeResp {
    w: f64,
    h: f64,
}

#[derive(Serialize)]
struct RiskInfoResp {
    label: String,
    tone: String,
    hex: String,
}

#[derive(Serialize)]
struct RoleInfoResp {
    label: String,
    tone: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanguageInfoResp {
    label: String,
    accent_hex: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuggestedTestReq {
    affected_tests: Vec<String>,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DevHrefReq {
    #[serde(default)]
    repo_path: Option<String>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "codegraph.api_path" => {
            let req: ApiPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&PathResp { path }).map_err(|e| e.to_string())
        }
        "codegraph.clamp_scale" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&ValueResp {
                value: clamp_scale(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.base_pixels_per_unit" => {
            let req: BasePpuReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&ValueResp {
                value: base_pixels_per_unit(req.bounds, req.canvas_width, req.canvas_height),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.world_to_screen" => {
            let req: TransformReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (x, y) = world_to_screen(
                req.scale,
                req.offset_x,
                req.offset_y,
                req.x,
                req.y,
                req.bounds,
                req.canvas_width,
                req.canvas_height,
            );
            serde_json::to_string(&PointResp { x, y }).map_err(|e| e.to_string())
        }
        "codegraph.screen_to_world" => {
            let req: TransformReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (x, y) = screen_to_world(
                req.scale,
                req.offset_x,
                req.offset_y,
                req.x,
                req.y,
                req.bounds,
                req.canvas_width,
                req.canvas_height,
            );
            serde_json::to_string(&PointResp { x, y }).map_err(|e| e.to_string())
        }
        "codegraph.viewport_zoomed" => {
            let req: ZoomReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (scale, offset_x, offset_y) = viewport_zoomed(
                req.scale,
                req.offset_x,
                req.offset_y,
                req.factor,
                req.anchor_x,
                req.anchor_y,
                req.bounds,
                req.canvas_width,
                req.canvas_height,
            );
            serde_json::to_string(&ViewportResp {
                scale,
                offset_x,
                offset_y,
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.layout" => {
            let req: LayoutReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let res = layout(&req.nodes, &req.edges);
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "codegraph.hit_test" => {
            let req: HitTestReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let node = hit_test(req.world_x, req.world_y, &req.nodes, req.tolerance).cloned();
            serde_json::to_string(&HitTestResp { node }).map_err(|e| e.to_string())
        }
        "codegraph.neighborhood" => {
            let req: NeighborhoodReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let res = neighborhood(&req.node_id, &req.edges);
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "codegraph.cycles_containing" => {
            let req: CyclesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let cycles = cycles_containing(&req.node_id, &req.cycles);
            serde_json::to_string(&CyclesResp { cycles }).map_err(|e| e.to_string())
        }
        "codegraph.subsystem_key" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: subsystem_key(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.card_size" => {
            let req: CardSizeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (w, h) = card_size(&req.name, req.symbol_count);
            serde_json::to_string(&SizeResp { w, h }).map_err(|e| e.to_string())
        }
        "codegraph.risk_info" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (label, tone, hex) = risk_info(&req.value);
            serde_json::to_string(&RiskInfoResp {
                label: label.to_string(),
                tone: tone.to_string(),
                hex: hex.to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.role_info" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (label, tone) = role_info(&req.value);
            serde_json::to_string(&RoleInfoResp {
                label: label.to_string(),
                tone: tone.to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.language_info" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (label, accent_hex) = language_info(&req.value);
            serde_json::to_string(&LanguageInfoResp {
                label,
                accent_hex: accent_hex.to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.suggested_test_command" => {
            let req: SuggestedTestReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: suggested_test_command(&req.affected_tests),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.dev_workspace_href" => {
            let req: DevHrefReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: dev_workspace_href(req.repo_path.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "codegraph.pr_workbench_href" => serde_json::to_string(&StringResp {
            value: pr_workbench_href().to_string(),
        })
        .map_err(|e| e.to_string()),
        _ => Err(format!("unknown codegraph op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, name: &str, sym: i64, in_deg: i64, out_deg: i64) -> PackageNode {
        PackageNode {
            id: id.to_string(),
            name: name.to_string(),
            dir: id.to_string(),
            language: "go".to_string(),
            file_count: 3,
            symbol_count: sym,
            exported_count: 5,
            in_degree: in_deg,
            out_degree: out_deg,
            in_cycle: false,
            sample_files: Vec::new(),
        }
    }

    fn edge(from: &str, to: &str) -> PackageEdge {
        PackageEdge {
            from: from.to_string(),
            to: to.to_string(),
            weight: 1,
            kind: "import".to_string(),
            in_cycle: false,
        }
    }

    #[test]
    fn deterministic_layout_hit_test_and_neighborhood() {
        let nodes = vec![
            node("server/cmd/vesper", "vesper", 25, 0, 2),
            node("server/internal/httpapi", "httpapi", 120, 1, 1),
            node("server/internal/codegraph", "codegraph", 88, 2, 0),
        ];
        let edges = vec![
            edge("server/cmd/vesper", "server/internal/httpapi"),
            edge("server/cmd/vesper", "server/internal/codegraph"),
            edge("server/internal/httpapi", "server/internal/codegraph"),
        ];

        let mut rev_nodes = nodes.clone();
        rev_nodes.reverse();
        let mut rev_edges = edges.clone();
        rev_edges.reverse();

        let a = layout(&nodes, &edges);
        let b = layout(&rev_nodes, &rev_edges);
        assert_eq!(a, b);
        assert_eq!(a.nodes.len(), 3);

        let cmd = a
            .nodes
            .iter()
            .find(|n| n.node.id == "server/cmd/vesper")
            .unwrap();
        let api = a
            .nodes
            .iter()
            .find(|n| n.node.id == "server/internal/httpapi")
            .unwrap();
        let cg = a
            .nodes
            .iter()
            .find(|n| n.node.id == "server/internal/codegraph")
            .unwrap();
        assert_eq!(cmd.layer, 0);
        assert_eq!(api.layer, 1);
        assert_eq!(cg.layer, 2);
        assert!(cmd.y < api.y && api.y < cg.y);

        let hit = hit_test(api.x, api.y, &a.nodes, 6.0).unwrap();
        assert_eq!(hit.node.id, "server/internal/httpapi");
        assert!(hit_test(api.x + 10_000.0, api.y + 10_000.0, &a.nodes, 6.0).is_none());

        let hood = neighborhood("server/internal/httpapi", &edges);
        assert_eq!(hood.incoming_node_ids, vec!["server/cmd/vesper"]);
        assert_eq!(hood.outgoing_node_ids, vec!["server/internal/codegraph"]);
    }

    #[test]
    fn risk_role_language_and_test_commands() {
        assert_eq!(risk_info("critical"), ("CRITICAL", "danger", "#DC2626"));
        assert_eq!(risk_info("low"), ("LOW", "done", "#16A34A"));
        assert_eq!(role_info("handler"), ("Handler", "danger"));
        assert_eq!(language_info("ts"), ("TypeScript".to_string(), "#3178C6"));
        assert_eq!(
            suggested_test_command(&["server/internal/codegraph/analysis_test.go".to_string()])
                .as_deref(),
            Some("cd server && go test ./internal/codegraph")
        );
        assert_eq!(
            suggested_test_command(&["macos/Tests/VesperCoreTests/FooTests.swift".to_string()])
                .as_deref(),
            Some("cd macos && swift test --filter 'FooTests'")
        );
        assert_eq!(dev_workspace_href(None), "/dev");
        assert!(dev_workspace_href(Some("/Users/dev/vesper")).starts_with("/dev?cwd="));
        assert_eq!(
            api_path("delete_repo", Some("a/b")).unwrap(),
            "/codegraph/repos/a%2Fb"
        );
    }
}
