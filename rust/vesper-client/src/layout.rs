//! Native Rust Sugiyama layered DAG layout engine, replacing the JavaScriptCore `elkjs` bundle
//! (`ELKLayoutEngine.swift` and `MermaidLayout.swift`).
//!
//! Exports `Elk*`-prefixed UniFFI records, `ElkError`, `elk_layout_graph`, and `elk_layout_json`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Error returned by `elk_layout_graph` / `elk_layout_json`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum ElkError {
    InvalidInput { message: String },
    LayoutFailed { message: String },
}

impl fmt::Display for ElkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElkError::InvalidInput { message } => write!(f, "invalid ELK input: {message}"),
            ElkError::LayoutFailed { message } => write!(f, "ELK layout failed: {message}"),
        }
    }
}

impl std::error::Error for ElkError {}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ElkPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ElkPort {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_options: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ElkEdgeSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub start_point: ElkPoint,
    pub end_point: ElkPoint,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bend_points: Option<Vec<ElkPoint>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ElkLabel {
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub height: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_options: Option<HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ElkNode {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ports: Option<Vec<ElkPort>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<ElkNode>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edges: Option<Vec<ElkEdge>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<ElkLabel>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_options: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ElkEdge {
    pub id: String,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<ElkLabel>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<ElkEdgeSection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_options: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ElkGraph {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_options: Option<HashMap<String, String>>,
    #[serde(default)]
    pub children: Vec<ElkNode>,
    #[serde(default)]
    pub edges: Vec<ElkEdge>,
}

/// Computes deterministic layered layout for a typed `ElkGraph`.
#[uniffi::export]
pub fn elk_layout_graph(graph: ElkGraph) -> Result<ElkGraph, ElkError> {
    crate::ffi_guard::catch_ffi_result(
        "elk_layout_graph",
        || layout_graph_impl(graph),
        |message| ElkError::LayoutFailed { message },
    )
}

/// Computes deterministic layered layout from an ELK JSON string, returning laid-out ELK JSON.
#[uniffi::export]
pub fn elk_layout_json(graph_json: String) -> Result<String, ElkError> {
    crate::ffi_guard::catch_ffi_result(
        "elk_layout_json",
        || {
            let graph: ElkGraph =
                serde_json::from_str(&graph_json).map_err(|e| ElkError::InvalidInput {
                    message: e.to_string(),
                })?;
            let laid = layout_graph_impl(graph)?;
            serde_json::to_string(&laid).map_err(|e| ElkError::LayoutFailed {
                message: e.to_string(),
            })
        },
        |message| ElkError::LayoutFailed { message },
    )
}

// MARK: - Options & Geometry

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Right,
    Left,
    Down,
    Up,
}

impl Direction {
    fn is_horizontal(self) -> bool {
        matches!(self, Direction::Right | Direction::Left)
    }

    fn is_reversed(self) -> bool {
        matches!(self, Direction::Left | Direction::Up)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortSide {
    West,
    East,
    North,
    South,
}

#[derive(Debug, Clone, Copy)]
struct Padding {
    top: f64,
    left: f64,
    bottom: f64,
    right: f64,
}

impl Padding {
    const ZERO: Self = Self {
        top: 0.0,
        left: 0.0,
        bottom: 0.0,
        right: 0.0,
    };

    const COMPOUND_DEFAULT: Self = Self {
        top: 12.0,
        left: 12.0,
        bottom: 12.0,
        right: 12.0,
    };
}

#[derive(Debug, Clone, Copy)]
struct LayoutConfig {
    direction: Direction,
    node_spacing: f64,
    layer_spacing: f64,
    edge_node_spacing: f64,
    edge_edge_spacing: f64,
    padding: Padding,
    min_size: Option<(f64, f64)>,
    root_shape_coords: bool,
    root_edge_coords: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            direction: Direction::Right,
            node_spacing: 28.0,
            layer_spacing: 48.0,
            edge_node_spacing: 16.0,
            edge_edge_spacing: 12.0,
            padding: Padding::ZERO,
            min_size: None,
            root_shape_coords: false,
            root_edge_coords: false,
        }
    }
}

impl LayoutConfig {
    fn from_options(
        opts: Option<&HashMap<String, String>>,
        parent: Option<&LayoutConfig>,
        is_compound: bool,
    ) -> Self {
        let mut cfg = parent.copied().unwrap_or_default();
        cfg.padding = if is_compound {
            Padding::COMPOUND_DEFAULT
        } else {
            Padding::ZERO
        };
        cfg.min_size = None;

        let Some(map) = opts else {
            return cfg;
        };

        if let Some(dir) = map.get("elk.direction").or_else(|| map.get("direction")) {
            cfg.direction = match dir.trim().to_ascii_uppercase().as_str() {
                "RIGHT" => Direction::Right,
                "LEFT" => Direction::Left,
                "DOWN" => Direction::Down,
                "UP" => Direction::Up,
                _ => cfg.direction,
            };
        }
        if let Some(v) = parse_f64(map, &["elk.spacing.nodeNode", "spacing.nodeNode"]) {
            cfg.node_spacing = v.max(0.0);
        }
        if let Some(v) = parse_f64(
            map,
            &[
                "elk.layered.spacing.nodeNodeBetweenLayers",
                "layered.spacing.nodeNodeBetweenLayers",
            ],
        ) {
            cfg.layer_spacing = v.max(0.0);
        }
        if let Some(v) = parse_f64(map, &["elk.spacing.edgeNode", "spacing.edgeNode"]) {
            cfg.edge_node_spacing = v.max(0.0);
        }
        if let Some(v) = parse_f64(map, &["elk.spacing.edgeEdge", "spacing.edgeEdge"]) {
            cfg.edge_edge_spacing = v.max(0.0);
        }
        if let Some(raw) = map.get("elk.padding").or_else(|| map.get("padding")) {
            cfg.padding = parse_padding(raw, cfg.padding);
        }
        if let Some(raw) = map
            .get("elk.nodeSize.minimum")
            .or_else(|| map.get("nodeSize.minimum"))
        {
            cfg.min_size = parse_pair(raw);
        }
        if let Some(v) = map.get("elk.json.shapeCoords") {
            cfg.root_shape_coords = v.trim().eq_ignore_ascii_case("ROOT");
        }
        if let Some(v) = map.get("elk.json.edgeCoords") {
            cfg.root_edge_coords = v.trim().eq_ignore_ascii_case("ROOT");
        }

        cfg
    }
}

fn parse_f64(map: &HashMap<String, String>, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        if let Some(s) = map.get(k)
            && let Ok(v) = s.trim().parse::<f64>()
            && v.is_finite()
        {
            return Some(v);
        }
    }
    None
}

fn parse_padding(raw: &str, mut base: Padding) -> Padding {
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    for part in trimmed.split(',') {
        let mut kv = part.splitn(2, '=');
        let Some(k) = kv.next() else { continue };
        let Some(v) = kv.next() else { continue };
        let Ok(num) = v.trim().parse::<f64>() else {
            continue;
        };
        if !num.is_finite() {
            continue;
        }
        match k.trim().to_ascii_lowercase().as_str() {
            "top" => base.top = num.max(0.0),
            "left" => base.left = num.max(0.0),
            "bottom" => base.bottom = num.max(0.0),
            "right" => base.right = num.max(0.0),
            _ => {}
        }
    }
    base
}

fn parse_pair(raw: &str) -> Option<(f64, f64)> {
    let trimmed = raw
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim_start_matches('[')
        .trim_end_matches(']');
    let mut parts = trimmed.split(',');
    let w = parts.next()?.trim().parse::<f64>().ok()?;
    let h = parts.next()?.trim().parse::<f64>().ok()?;
    if w.is_finite() && h.is_finite() {
        Some((w.max(0.0), h.max(0.0)))
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn intersects(&self, other: &Rect) -> bool {
        self.x < other.x + other.w
            && self.x + self.w > other.x
            && self.y < other.y + other.h
            && self.y + self.h > other.y
    }
}

#[derive(Debug, Clone)]
struct VirtualEdge {
    from_child: String,
    to_child: String,
    label_w: f64,
    label_h: f64,
}

// MARK: - Top-level Layout Orchestration

fn layout_graph_impl(mut graph: ElkGraph) -> Result<ElkGraph, ElkError> {
    let root_cfg = LayoutConfig::from_options(graph.layout_options.as_ref(), None, false);

    // 1. Index hierarchy (node -> parent, port -> owner node) across the entire tree.
    let mut parent_of: HashMap<String, String> = HashMap::new();
    let mut port_owner: HashMap<String, String> = HashMap::new();
    let mut all_nodes: HashSet<String> = HashSet::new();
    all_nodes.insert(graph.id.clone());
    index_nodes(
        &graph.id,
        &graph.children,
        &mut parent_of,
        &mut port_owner,
        &mut all_nodes,
    );

    // 2. Collect all edges from root and nested containers, projecting each onto its LCA container.
    let mut virtual_edges: HashMap<String, Vec<VirtualEdge>> = HashMap::new();
    collect_virtual_edges(
        &graph.edges,
        &graph.id,
        &parent_of,
        &port_owner,
        &all_nodes,
        &mut virtual_edges,
    );
    collect_nested_virtual_edges(
        &graph.children,
        &parent_of,
        &port_owner,
        &all_nodes,
        &mut virtual_edges,
    );

    // 3. Recursively lay out the tree bottom-up.
    let (w, h) = layout_container(&graph.id, &mut graph.children, &root_cfg, &virtual_edges);
    graph.x = Some(0.0);
    graph.y = Some(0.0);
    graph.width = Some(w);
    graph.height = Some(h);

    // 4. Compute absolute coordinates of every node and port in root space.
    let mut abs_rects: HashMap<String, Rect> = HashMap::new();
    let mut abs_ports: HashMap<String, (f64, f64, PortSide)> = HashMap::new();
    let mut node_dir: HashMap<String, Direction> = HashMap::new();
    abs_rects.insert(
        graph.id.clone(),
        Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        },
    );
    node_dir.insert(graph.id.clone(), root_cfg.direction);
    collect_abs_geometry(
        &graph.children,
        0.0,
        0.0,
        root_cfg.direction,
        &mut abs_rects,
        &mut abs_ports,
        &mut node_dir,
    );

    // 5. Route all edges (root and nested) and place edge labels.
    let mut placed_labels: Vec<Rect> = Vec::new();
    let mut extra_bounds = (w, h);
    route_container_edges(
        &mut graph.edges,
        (0.0, 0.0),
        &root_cfg,
        &abs_rects,
        &abs_ports,
        &port_owner,
        &mut placed_labels,
        &mut extra_bounds,
    );
    route_nested_edges(
        &mut graph.children,
        &root_cfg,
        &abs_rects,
        &abs_ports,
        &port_owner,
        &mut placed_labels,
        &mut extra_bounds,
    );
    graph.width = Some(extra_bounds.0);
    graph.height = Some(extra_bounds.1);

    // 6. If `elk.json.shapeCoords == "ROOT"`, rewrite nested node coordinates to root space.
    if root_cfg.root_shape_coords {
        apply_root_shape_coords(&mut graph.children, 0.0, 0.0);
    }

    Ok(graph)
}

fn index_nodes(
    parent_id: &str,
    children: &[ElkNode],
    parent_of: &mut HashMap<String, String>,
    port_owner: &mut HashMap<String, String>,
    all_nodes: &mut HashSet<String>,
) {
    for child in children {
        all_nodes.insert(child.id.clone());
        parent_of.insert(child.id.clone(), parent_id.to_string());
        if let Some(ports) = &child.ports {
            for p in ports {
                port_owner.insert(p.id.clone(), child.id.clone());
            }
        }
        if let Some(sub) = &child.children {
            index_nodes(&child.id, sub, parent_of, port_owner, all_nodes);
        }
    }
}

fn resolve_endpoint<'a>(
    id: &'a str,
    port_owner: &'a HashMap<String, String>,
    all_nodes: &'a HashSet<String>,
) -> Option<&'a str> {
    if let Some(owner) = port_owner.get(id) {
        Some(owner.as_str())
    } else if all_nodes.contains(id) {
        Some(id)
    } else {
        None
    }
}

fn ancestor_chain<'a>(id: &'a str, parent_of: &'a HashMap<String, String>) -> Vec<&'a str> {
    let mut chain = vec![id];
    let mut cur = id;
    let mut guard = 0;
    while let Some(p) = parent_of.get(cur) {
        chain.push(p.as_str());
        cur = p.as_str();
        guard += 1;
        if guard > 1024 {
            break;
        }
    }
    chain.reverse(); // [root, ..., id]
    chain
}

fn collect_virtual_edges(
    edges: &[ElkEdge],
    _container_id: &str,
    parent_of: &HashMap<String, String>,
    port_owner: &HashMap<String, String>,
    all_nodes: &HashSet<String>,
    virtual_edges: &mut HashMap<String, Vec<VirtualEdge>>,
) {
    for edge in edges {
        let Some(src_raw) = edge.sources.first() else {
            continue;
        };
        let Some(dst_raw) = edge.targets.first() else {
            continue;
        };
        let Some(src) = resolve_endpoint(src_raw, port_owner, all_nodes) else {
            continue;
        };
        let Some(dst) = resolve_endpoint(dst_raw, port_owner, all_nodes) else {
            continue;
        };
        if src == dst {
            continue;
        }

        let ca = ancestor_chain(src, parent_of);
        let cb = ancestor_chain(dst, parent_of);

        // Find deepest common ancestor where ca[k] == cb[k] and both have a child at k+1.
        let mut lca_idx = 0usize;
        while lca_idx + 1 < ca.len() && lca_idx + 1 < cb.len() && ca[lca_idx + 1] == cb[lca_idx + 1]
        {
            lca_idx += 1;
        }

        // If one node is an ancestor of the other, attach to the parent of the ancestor (if any).
        let (container, u, v) = if lca_idx + 1 < ca.len() && lca_idx + 1 < cb.len() {
            (ca[lca_idx], ca[lca_idx + 1], cb[lca_idx + 1])
        } else {
            continue;
        };

        let (label_w, label_h) = edge
            .labels
            .as_ref()
            .and_then(|ls| ls.first())
            .map_or((0.0, 0.0), |l| (l.width, l.height));

        virtual_edges
            .entry(container.to_string())
            .or_default()
            .push(VirtualEdge {
                from_child: u.to_string(),
                to_child: v.to_string(),
                label_w,
                label_h,
            });
    }
}

fn collect_nested_virtual_edges(
    children: &[ElkNode],
    parent_of: &HashMap<String, String>,
    port_owner: &HashMap<String, String>,
    all_nodes: &HashSet<String>,
    virtual_edges: &mut HashMap<String, Vec<VirtualEdge>>,
) {
    for child in children {
        if let Some(edges) = &child.edges {
            collect_virtual_edges(
                edges,
                &child.id,
                parent_of,
                port_owner,
                all_nodes,
                virtual_edges,
            );
        }
        if let Some(sub) = &child.children {
            collect_nested_virtual_edges(sub, parent_of, port_owner, all_nodes, virtual_edges);
        }
    }
}

// MARK: - Sugiyama Layered Layout for One Container

fn layout_container(
    container_id: &str,
    children: &mut [ElkNode],
    cfg: &LayoutConfig,
    virtual_edges: &HashMap<String, Vec<VirtualEdge>>,
) -> (f64, f64) {
    // Recursively lay out any compound children first so their sizes are finalized.
    for child in children.iter_mut() {
        let has_children = child.children.as_ref().is_some_and(|c| !c.is_empty());
        if has_children {
            let child_cfg =
                LayoutConfig::from_options(child.layout_options.as_ref(), Some(cfg), true);
            let sub = child.children.as_mut().unwrap();
            let (cw, ch) = layout_container(&child.id, sub, &child_cfg, virtual_edges);
            child.width = Some(cw);
            child.height = Some(ch);
        } else {
            // Ensure leaf nodes always have explicit numeric width & height.
            let w = child.width.unwrap_or(0.0).max(0.0);
            let h = child.height.unwrap_or(0.0).max(0.0);
            child.width = Some(w);
            child.height = Some(h);
        }
        place_ports(child, cfg.direction);
    }

    let n = children.len();
    if n == 0 {
        let (min_w, min_h) = cfg.min_size.unwrap_or((0.0, 0.0));
        return (
            (cfg.padding.left + cfg.padding.right).max(min_w),
            (cfg.padding.top + cfg.padding.bottom).max(min_h),
        );
    }

    let id_to_idx: HashMap<&str, usize> = children
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();

    let raw_edges: Vec<(usize, usize, f64, f64)> = virtual_edges
        .get(container_id)
        .map(|es| {
            es.iter()
                .filter_map(|e| {
                    let &u = id_to_idx.get(e.from_child.as_str())?;
                    let &v = id_to_idx.get(e.to_child.as_str())?;
                    if u == v {
                        return None;
                    }
                    Some((u, v, e.label_w, e.label_h))
                })
                .collect()
        })
        .unwrap_or_default();

    // Step 1: Cycle removal (DFS feedback-edge reversal, deterministic in declaration order).
    let dag_edges = break_cycles(n, &raw_edges);

    // Step 2: Longest-path topological layer assignment.
    let node_layer = assign_layers(n, &dag_edges);
    let num_layers = node_layer.iter().copied().max().map_or(1, |m| m + 1);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); num_layers];
    for (i, &l) in node_layer.iter().enumerate() {
        layers[l].push(i);
    }

    // Step 3: Barycenter crossing reduction (4 deterministic sweeps).
    reduce_crossings(&mut layers, &dag_edges, n);

    // Step 4: Compute per-layer sizes and inter-layer gaps (reserving space for edge labels).
    let horiz = cfg.direction.is_horizontal();
    let main_sizes: Vec<f64> = children
        .iter()
        .map(|c| {
            if horiz {
                c.width.unwrap_or(0.0)
            } else {
                c.height.unwrap_or(0.0)
            }
        })
        .collect();
    let cross_sizes: Vec<f64> = children
        .iter()
        .map(|c| {
            if horiz {
                c.height.unwrap_or(0.0)
            } else {
                c.width.unwrap_or(0.0)
            }
        })
        .collect();

    let mut layer_main_extent = vec![0.0f64; num_layers];
    let mut layer_cross_extent = vec![0.0f64; num_layers];
    for (l, nodes) in layers.iter().enumerate() {
        let mut max_m = 0.0f64;
        let mut sum_c = 0.0f64;
        for (pos, &idx) in nodes.iter().enumerate() {
            max_m = max_m.max(main_sizes[idx]);
            if pos > 0 {
                sum_c += cfg.node_spacing;
            }
            sum_c += cross_sizes[idx];
        }
        layer_main_extent[l] = max_m;
        layer_cross_extent[l] = sum_c;
    }

    // Reserve extra gap between layers for edge labels, and extra cross extent for parallel labeled edges.
    let mut layer_gap = vec![cfg.layer_spacing; num_layers.saturating_sub(1)];
    let mut pair_label_cross: HashMap<(usize, usize), (usize, f64)> = HashMap::new();
    for &(u, v, lw, lh) in &raw_edges {
        let lu = node_layer[u];
        let lv = node_layer[v];
        let lo = lu.min(lv);
        let hi = lu.max(lv);
        if hi == lo + 1 {
            let label_main = if horiz { lw } else { lh };
            if label_main > 0.0 {
                layer_gap[lo] = layer_gap[lo].max(label_main + 24.0);
            }
        }
        let pair = (u.min(v), u.max(v));
        let label_cross = if horiz { lh } else { lw };
        let entry = pair_label_cross.entry(pair).or_insert((0, 0.0));
        entry.0 += 1;
        entry.1 = entry.1.max(label_cross);
    }

    let mut min_parallel_cross = 0.0f64;
    for &(count, max_lc) in pair_label_cross.values() {
        if count > 1 && max_lc > 0.0 {
            let needed = (count as f64) * max_lc + ((count - 1) as f64) * 14.0 + 16.0;
            min_parallel_cross = min_parallel_cross.max(needed);
        }
    }

    let mut layer_main_pos = vec![0.0f64; num_layers];
    for l in 1..num_layers {
        layer_main_pos[l] = layer_main_pos[l - 1] + layer_main_extent[l - 1] + layer_gap[l - 1];
    }
    let total_main = layer_main_pos[num_layers - 1] + layer_main_extent[num_layers - 1];
    let total_cross = layer_cross_extent
        .iter()
        .copied()
        .fold(0.0f64, f64::max)
        .max(min_parallel_cross);

    // Step 5: Place nodes deterministically inside [0..total_main] x [0..total_cross],
    // then apply direction flip and container padding.
    let reversed = cfg.direction.is_reversed();
    for (l, nodes) in layers.iter().enumerate() {
        let mut cursor_c = (total_cross - layer_cross_extent[l]) / 2.0;
        for &idx in nodes {
            let ms = main_sizes[idx];
            let cs = cross_sizes[idx];
            let raw_m = layer_main_pos[l] + (layer_main_extent[l] - ms) / 2.0;
            let m = if reversed {
                total_main - raw_m - ms
            } else {
                raw_m
            };
            let c = cursor_c;
            cursor_c += cs + cfg.node_spacing;

            let (x, y) = if horiz { (m, c) } else { (c, m) };
            children[idx].x = Some(round2(cfg.padding.left + x));
            children[idx].y = Some(round2(cfg.padding.top + y));
        }
    }

    let (content_w, content_h) = if horiz {
        (total_main, total_cross)
    } else {
        (total_cross, total_main)
    };
    let (min_w, min_h) = cfg.min_size.unwrap_or((0.0, 0.0));
    let final_w = round2((cfg.padding.left + content_w + cfg.padding.right).max(min_w));
    let final_h = round2((cfg.padding.top + content_h + cfg.padding.bottom).max(min_h));
    (final_w, final_h)
}

fn break_cycles(n: usize, raw_edges: &[(usize, usize, f64, f64)]) -> Vec<(usize, usize)> {
    let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (ei, &(u, v, _, _)) in raw_edges.iter().enumerate() {
        adj[u].push((v, ei));
    }

    // 0 = unvisited, 1 = on recursion stack, 2 = done
    let mut state = vec![0u8; n];
    let mut reversed = vec![false; raw_edges.len()];

    fn dfs(u: usize, adj: &[Vec<(usize, usize)>], state: &mut [u8], reversed: &mut [bool]) {
        state[u] = 1;
        for &(v, ei) in &adj[u] {
            if state[v] == 1 {
                reversed[ei] = true;
            } else if state[v] == 0 {
                dfs(v, adj, state, reversed);
            }
        }
        state[u] = 2;
    }

    for i in 0..n {
        if state[i] == 0 {
            dfs(i, &adj, &mut state, &mut reversed);
        }
    }

    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    let mut out = Vec::new();
    for (ei, &(u, v, _, _)) in raw_edges.iter().enumerate() {
        let pair = if reversed[ei] { (v, u) } else { (u, v) };
        if pair.0 != pair.1 && seen.insert(pair) {
            out.push(pair);
        }
    }
    out
}

fn assign_layers(n: usize, dag_edges: &[(usize, usize)]) -> Vec<usize> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for &(u, v) in dag_edges {
        adj[u].push(v);
        indeg[v] += 1;
    }

    let mut layer = vec![0usize; n];
    let mut q: VecDeque<usize> = VecDeque::new();
    for (i, &deg) in indeg.iter().enumerate() {
        if deg == 0 {
            q.push_back(i);
        }
    }

    while let Some(u) = q.pop_front() {
        let next_layer = layer[u] + 1;
        for &v in &adj[u] {
            if next_layer > layer[v] {
                layer[v] = next_layer;
            }
            indeg[v] -= 1;
            if indeg[v] == 0 {
                q.push_back(v);
            }
        }
    }

    layer
}

fn reduce_crossings(layers: &mut [Vec<usize>], dag_edges: &[(usize, usize)], n: usize) {
    if layers.len() <= 1 {
        return;
    }
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(u, v) in dag_edges {
        succs[u].push(v);
        preds[v].push(u);
    }

    let mut pos_in_layer = vec![0usize; n];
    for layer in layers.iter() {
        for (p, &u) in layer.iter().enumerate() {
            pos_in_layer[u] = p;
        }
    }

    for sweep in 0..4 {
        if sweep % 2 == 0 {
            // Forward sweep: order layer `l` by barycenter of predecessors in `l - 1`.
            for layer in layers.iter_mut().skip(1) {
                sort_layer_by_barycenter(layer, &preds, &pos_in_layer);
                for (p, &u) in layer.iter().enumerate() {
                    pos_in_layer[u] = p;
                }
            }
        } else {
            // Backward sweep: order layer `l` by barycenter of successors in `l + 1`.
            for l in (0..layers.len() - 1).rev() {
                sort_layer_by_barycenter(&mut layers[l], &succs, &pos_in_layer);
                for (p, &u) in layers[l].iter().enumerate() {
                    pos_in_layer[u] = p;
                }
            }
        }
    }
}

fn sort_layer_by_barycenter(layer: &mut [usize], neighbors: &[Vec<usize>], pos: &[usize]) {
    let mut keys: Vec<(usize, f64, usize)> = layer
        .iter()
        .enumerate()
        .map(|(cur_idx, &u)| {
            let nbrs = &neighbors[u];
            let bary = if nbrs.is_empty() {
                cur_idx as f64
            } else {
                let sum: usize = nbrs.iter().map(|&v| pos[v]).sum();
                sum as f64 / nbrs.len() as f64
            };
            (u, bary, cur_idx)
        })
        .collect();

    keys.sort_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.0.cmp(&b.0))
    });

    for (dst, (u, _, _)) in layer.iter_mut().zip(keys) {
        *dst = u;
    }
}

// MARK: - Port Placement

fn port_side(port: &ElkPort, default_dir: Direction) -> PortSide {
    if let Some(opts) = &port.layout_options
        && let Some(side) = opts.get("elk.port.side").or_else(|| opts.get("port.side"))
    {
        match side.trim().to_ascii_uppercase().as_str() {
            "WEST" => return PortSide::West,
            "EAST" => return PortSide::East,
            "NORTH" => return PortSide::North,
            "SOUTH" => return PortSide::South,
            _ => {}
        }
    }
    match default_dir {
        Direction::Right => PortSide::East,
        Direction::Left => PortSide::West,
        Direction::Down => PortSide::South,
        Direction::Up => PortSide::North,
    }
}

fn place_ports(node: &mut ElkNode, default_dir: Direction) {
    let Some(ports) = node.ports.as_mut() else {
        return;
    };
    if ports.is_empty() {
        return;
    }
    let fixed_pos = node
        .layout_options
        .as_ref()
        .and_then(|m| m.get("elk.portConstraints"))
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("FIXED_POS"));
    if fixed_pos {
        return;
    }

    let w = node.width.unwrap_or(0.0);
    let h = node.height.unwrap_or(0.0);

    let mut west = Vec::new();
    let mut east = Vec::new();
    let mut north = Vec::new();
    let mut south = Vec::new();
    for (i, p) in ports.iter().enumerate() {
        match port_side(p, default_dir) {
            PortSide::West => west.push(i),
            PortSide::East => east.push(i),
            PortSide::North => north.push(i),
            PortSide::South => south.push(i),
        }
    }

    for (pos, &i) in west.iter().enumerate() {
        let frac = (pos as f64 + 1.0) / (west.len() as f64 + 1.0);
        ports[i].x = Some(0.0);
        ports[i].y = Some(round2(h * frac));
    }
    for (pos, &i) in east.iter().enumerate() {
        let frac = (pos as f64 + 1.0) / (east.len() as f64 + 1.0);
        ports[i].x = Some(round2(w));
        ports[i].y = Some(round2(h * frac));
    }
    for (pos, &i) in north.iter().enumerate() {
        let frac = (pos as f64 + 1.0) / (north.len() as f64 + 1.0);
        ports[i].x = Some(round2(w * frac));
        ports[i].y = Some(0.0);
    }
    for (pos, &i) in south.iter().enumerate() {
        let frac = (pos as f64 + 1.0) / (south.len() as f64 + 1.0);
        ports[i].x = Some(round2(w * frac));
        ports[i].y = Some(round2(h));
    }
}

// MARK: - Absolute Geometry Collection

fn collect_abs_geometry(
    children: &[ElkNode],
    parent_x: f64,
    parent_y: f64,
    parent_dir: Direction,
    abs_rects: &mut HashMap<String, Rect>,
    abs_ports: &mut HashMap<String, (f64, f64, PortSide)>,
    node_dir: &mut HashMap<String, Direction>,
) {
    for child in children {
        let ax = parent_x + child.x.unwrap_or(0.0);
        let ay = parent_y + child.y.unwrap_or(0.0);
        let w = child.width.unwrap_or(0.0);
        let h = child.height.unwrap_or(0.0);
        abs_rects.insert(child.id.clone(), Rect { x: ax, y: ay, w, h });

        let child_dir = LayoutConfig::from_options(
            child.layout_options.as_ref(),
            Some(&LayoutConfig {
                direction: parent_dir,
                ..LayoutConfig::default()
            }),
            true,
        )
        .direction;
        node_dir.insert(child.id.clone(), child_dir);

        if let Some(ports) = &child.ports {
            for p in ports {
                let px = ax + p.x.unwrap_or(0.0) + p.width.unwrap_or(0.0) / 2.0;
                let py = ay + p.y.unwrap_or(0.0) + p.height.unwrap_or(0.0) / 2.0;
                abs_ports.insert(p.id.clone(), (px, py, port_side(p, parent_dir)));
            }
        }
        if let Some(sub) = &child.children {
            collect_abs_geometry(sub, ax, ay, child_dir, abs_rects, abs_ports, node_dir);
        }
    }
}

fn apply_root_shape_coords(children: &mut [ElkNode], parent_x: f64, parent_y: f64) {
    for child in children.iter_mut() {
        let ax = round2(parent_x + child.x.unwrap_or(0.0));
        let ay = round2(parent_y + child.y.unwrap_or(0.0));
        child.x = Some(ax);
        child.y = Some(ay);
        if let Some(sub) = child.children.as_mut() {
            apply_root_shape_coords(sub, ax, ay);
        }
    }
}

// MARK: - Edge Routing & Label Placement

#[allow(clippy::too_many_arguments)]
fn route_nested_edges(
    children: &mut [ElkNode],
    parent_cfg: &LayoutConfig,
    abs_rects: &HashMap<String, Rect>,
    abs_ports: &HashMap<String, (f64, f64, PortSide)>,
    port_owner: &HashMap<String, String>,
    placed_labels: &mut Vec<Rect>,
    extra_bounds: &mut (f64, f64),
) {
    for child in children.iter_mut() {
        let child_cfg =
            LayoutConfig::from_options(child.layout_options.as_ref(), Some(parent_cfg), true);
        let origin = if parent_cfg.root_edge_coords {
            (0.0, 0.0)
        } else {
            abs_rects.get(&child.id).map_or((0.0, 0.0), |r| (r.x, r.y))
        };
        if let Some(edges) = child.edges.as_mut() {
            route_container_edges(
                edges,
                origin,
                &child_cfg,
                abs_rects,
                abs_ports,
                port_owner,
                placed_labels,
                extra_bounds,
            );
        }
        if let Some(sub) = child.children.as_mut() {
            route_nested_edges(
                sub,
                &child_cfg,
                abs_rects,
                abs_ports,
                port_owner,
                placed_labels,
                extra_bounds,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn route_container_edges(
    edges: &mut [ElkEdge],
    origin: (f64, f64),
    cfg: &LayoutConfig,
    abs_rects: &HashMap<String, Rect>,
    abs_ports: &HashMap<String, (f64, f64, PortSide)>,
    port_owner: &HashMap<String, String>,
    placed_labels: &mut Vec<Rect>,
    extra_bounds: &mut (f64, f64),
) {
    // Group edges by unordered (src_node, dst_node) to separate parallel / anti-parallel edges.
    let mut pair_groups: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (i, edge) in edges.iter().enumerate() {
        let (Some(s), Some(t)) = (edge.sources.first(), edge.targets.first()) else {
            continue;
        };
        let sn = port_owner.get(s).unwrap_or(s);
        let tn = port_owner.get(t).unwrap_or(t);
        let key = if sn <= tn {
            (sn.clone(), tn.clone())
        } else {
            (tn.clone(), sn.clone())
        };
        pair_groups.entry(key).or_default().push(i);
    }

    let horiz = cfg.direction.is_horizontal();
    let mut edge_slot: Vec<(usize, usize, f64)> = vec![(0, 1, 0.0); edges.len()];
    for indices in pair_groups.values() {
        let k = indices.len();
        let max_label_cross = indices
            .iter()
            .filter_map(|&idx| edges[idx].labels.as_ref()?.first())
            .map(|l| if horiz { l.height } else { l.width })
            .fold(0.0f64, f64::max);
        let spacing = if max_label_cross > 0.0 {
            cfg.edge_edge_spacing.max(max_label_cross + 14.0)
        } else {
            cfg.edge_edge_spacing.max(12.0)
        };
        for (slot, &idx) in indices.iter().enumerate() {
            edge_slot[idx] = (slot, k, spacing);
        }
    }

    for (idx, edge) in edges.iter_mut().enumerate() {
        let (Some(src_id), Some(dst_id)) = (edge.sources.first(), edge.targets.first()) else {
            continue;
        };
        let src_node_id = port_owner.get(src_id).unwrap_or(src_id);
        let dst_node_id = port_owner.get(dst_id).unwrap_or(dst_id);
        let (Some(&src_rect), Some(&dst_rect)) =
            (abs_rects.get(src_node_id), abs_rects.get(dst_node_id))
        else {
            continue;
        };

        let (slot, group_size, slot_spacing) = edge_slot[idx];
        let lateral_offset = if group_size > 1 {
            (slot as f64 - (group_size as f64 - 1.0) / 2.0) * slot_spacing
        } else {
            0.0
        };

        let src_port = abs_ports.get(src_id).copied();
        let dst_port = abs_ports.get(dst_id).copied();

        let (abs_pts, label_anchor) = route_single_edge(
            src_node_id == dst_node_id,
            src_rect,
            dst_rect,
            src_port,
            dst_port,
            cfg.direction,
            lateral_offset,
            group_size > 1,
            cfg.edge_node_spacing,
        );

        for p in &abs_pts {
            extra_bounds.0 = extra_bounds.0.max(round2(p.x + 8.0));
            extra_bounds.1 = extra_bounds.1.max(round2(p.y + 8.0));
        }

        // Convert to container-relative coordinates if needed.
        let pts: Vec<ElkPoint> = abs_pts
            .iter()
            .map(|p| ElkPoint {
                x: round2(p.x - origin.0),
                y: round2(p.y - origin.1),
            })
            .collect();

        if pts.len() >= 2 {
            let start_point = pts[0];
            let end_point = pts[pts.len() - 1];
            let bend_points = if pts.len() > 2 {
                Some(pts[1..pts.len() - 1].to_vec())
            } else {
                None
            };
            edge.sections = Some(vec![ElkEdgeSection {
                id: Some(format!("{}_s0", edge.id)),
                start_point,
                end_point,
                bend_points,
            }]);
        }

        // Place edge labels near `label_anchor` (which lies on the routed polyline) without
        // overlapping previously placed labels or source/target nodes.
        if let Some(labels) = edge.labels.as_mut() {
            for label in labels.iter_mut() {
                let mut cx = label_anchor.x;
                let mut cy = label_anchor.y;
                let mut candidate = Rect {
                    x: cx - label.width / 2.0,
                    y: cy - label.height / 2.0,
                    w: label.width,
                    h: label.height,
                };
                // If overlapping an existing label, nudge perpendicular to the main axis.
                let mut tries = 0;
                while tries < 8 && placed_labels.iter().any(|r| r.intersects(&candidate)) {
                    tries += 1;
                    let step = ((tries + 1) / 2) as f64
                        * (if horiz { label.height } else { label.width } + 6.0);
                    let sign = if tries % 2 == 1 { 1.0 } else { -1.0 };
                    if horiz {
                        cy = label_anchor.y + sign * step;
                    } else {
                        cx = label_anchor.x + sign * step;
                    }
                    candidate = Rect {
                        x: cx - label.width / 2.0,
                        y: cy - label.height / 2.0,
                        w: label.width,
                        h: label.height,
                    };
                }
                placed_labels.push(candidate);
                extra_bounds.0 = extra_bounds.0.max(round2(candidate.x + candidate.w + 4.0));
                extra_bounds.1 = extra_bounds.1.max(round2(candidate.y + candidate.h + 4.0));
                label.x = Some(round2(candidate.x - origin.0));
                label.y = Some(round2(candidate.y - origin.1));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn route_single_edge(
    is_self_loop: bool,
    src: Rect,
    dst: Rect,
    src_port: Option<(f64, f64, PortSide)>,
    dst_port: Option<(f64, f64, PortSide)>,
    dir: Direction,
    lateral_offset: f64,
    is_parallel: bool,
    edge_node_spacing: f64,
) -> (Vec<ElkPoint>, ElkPoint) {
    if is_self_loop {
        let pad = edge_node_spacing.max(16.0);
        let p0 = ElkPoint {
            x: src.x + src.w,
            y: src.y + src.h * 0.35,
        };
        let p1 = ElkPoint {
            x: src.x + src.w + pad,
            y: p0.y,
        };
        let p2 = ElkPoint {
            x: src.x + src.w + pad,
            y: src.y + src.h * 0.75,
        };
        let p3 = ElkPoint {
            x: src.x + src.w,
            y: p2.y,
        };
        let mid = ElkPoint {
            x: p1.x,
            y: (p1.y + p2.y) / 2.0,
        };
        return (vec![p0, p1, p2, p3], mid);
    }

    let horiz = dir.is_horizontal();
    let src_cx = src.x + src.w / 2.0;
    let src_cy = src.y + src.h / 2.0;
    let dst_cx = dst.x + dst.w / 2.0;
    let dst_cy = dst.y + dst.h / 2.0;

    if horiz {
        // Horizontal flow (RIGHT or LEFT).
        let go_right = if (dst_cx - src_cx).abs() > 1.0 {
            dst_cx >= src_cx
        } else {
            dir == Direction::Right
        };

        let clamp_src_y = |off: f64| -> f64 {
            let margin = (src.h * 0.15).min(8.0);
            (src_cy + off).clamp(src.y + margin, src.y + src.h - margin)
        };
        let clamp_dst_y = |off: f64| -> f64 {
            let margin = (dst.h * 0.15).min(8.0);
            (dst_cy + off).clamp(dst.y + margin, dst.y + dst.h - margin)
        };

        let start = if let Some((px, py, _)) = src_port {
            ElkPoint { x: px, y: py }
        } else {
            let x = if go_right { src.x + src.w } else { src.x };
            ElkPoint {
                x,
                y: clamp_src_y(lateral_offset * 0.25),
            }
        };

        let end = if let Some((px, py, _)) = dst_port {
            ElkPoint { x: px, y: py }
        } else {
            let x = if go_right { dst.x } else { dst.x + dst.w };
            ElkPoint {
                x,
                y: clamp_dst_y(lateral_offset * 0.25),
            }
        };

        if is_parallel && lateral_offset.abs() > 0.5 {
            let channel_y = ((src_cy + dst_cy) / 2.0 + lateral_offset).max(8.0);
            let step = ((end.x - start.x).abs() * 0.2).clamp(6.0, 14.0);
            let sgn = if end.x >= start.x { 1.0 } else { -1.0 };
            let x1 = start.x + sgn * step;
            let x2 = end.x - sgn * step;
            let pts = vec![
                start,
                ElkPoint { x: x1, y: start.y },
                ElkPoint {
                    x: x1,
                    y: channel_y,
                },
                ElkPoint {
                    x: x2,
                    y: channel_y,
                },
                ElkPoint { x: x2, y: end.y },
                end,
            ];
            let anchor = ElkPoint {
                x: (x1 + x2) / 2.0,
                y: channel_y,
            };
            return (dedup_points(pts), anchor);
        }

        if (start.y - end.y).abs() < 0.5 {
            let anchor = ElkPoint {
                x: (start.x + end.x) / 2.0,
                y: start.y,
            };
            return (vec![start, end], anchor);
        }

        let mid_x = (start.x + end.x) / 2.0;
        let pts = vec![
            start,
            ElkPoint {
                x: mid_x,
                y: start.y,
            },
            ElkPoint { x: mid_x, y: end.y },
            end,
        ];
        let anchor = ElkPoint {
            x: mid_x,
            y: (start.y + end.y) / 2.0,
        };
        (dedup_points(pts), anchor)
    } else {
        // Vertical flow (DOWN or UP).
        let go_down = if (dst_cy - src_cy).abs() > 1.0 {
            dst_cy >= src_cy
        } else {
            dir == Direction::Down
        };

        let clamp_src_x = |off: f64| -> f64 {
            let margin = (src.w * 0.15).min(8.0);
            (src_cx + off).clamp(src.x + margin, src.x + src.w - margin)
        };
        let clamp_dst_x = |off: f64| -> f64 {
            let margin = (dst.w * 0.15).min(8.0);
            (dst_cx + off).clamp(dst.x + margin, dst.x + dst.w - margin)
        };

        let start = if let Some((px, py, _)) = src_port {
            ElkPoint { x: px, y: py }
        } else {
            let y = if go_down { src.y + src.h } else { src.y };
            ElkPoint {
                x: clamp_src_x(lateral_offset * 0.25),
                y,
            }
        };

        let end = if let Some((px, py, _)) = dst_port {
            ElkPoint { x: px, y: py }
        } else {
            let y = if go_down { dst.y } else { dst.y + dst.h };
            ElkPoint {
                x: clamp_dst_x(lateral_offset * 0.25),
                y,
            }
        };

        if is_parallel && lateral_offset.abs() > 0.5 {
            let channel_x = ((src_cx + dst_cx) / 2.0 + lateral_offset).max(8.0);
            let step = ((end.y - start.y).abs() * 0.2).clamp(6.0, 14.0);
            let sgn = if end.y >= start.y { 1.0 } else { -1.0 };
            let y1 = start.y + sgn * step;
            let y2 = end.y - sgn * step;
            let pts = vec![
                start,
                ElkPoint { x: start.x, y: y1 },
                ElkPoint {
                    x: channel_x,
                    y: y1,
                },
                ElkPoint {
                    x: channel_x,
                    y: y2,
                },
                ElkPoint { x: end.x, y: y2 },
                end,
            ];
            let anchor = ElkPoint {
                x: channel_x,
                y: (y1 + y2) / 2.0,
            };
            return (dedup_points(pts), anchor);
        }

        if (start.x - end.x).abs() < 0.5 {
            let anchor = ElkPoint {
                x: start.x,
                y: (start.y + end.y) / 2.0,
            };
            return (vec![start, end], anchor);
        }

        let mid_y = (start.y + end.y) / 2.0;
        let pts = vec![
            start,
            ElkPoint {
                x: start.x,
                y: mid_y,
            },
            ElkPoint { x: end.x, y: mid_y },
            end,
        ];
        let anchor = ElkPoint {
            x: (start.x + end.x) / 2.0,
            y: mid_y,
        };
        (dedup_points(pts), anchor)
    }
}

fn dedup_points(pts: Vec<ElkPoint>) -> Vec<ElkPoint> {
    let mut out: Vec<ElkPoint> = Vec::with_capacity(pts.len());
    for p in pts {
        if let Some(last) = out.last()
            && (last.x - p.x).abs() < 1e-6
            && (last.y - p.y).abs() < 1e-6
        {
            continue;
        }
        out.push(p);
    }
    out
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, w: f64, h: f64) -> ElkNode {
        ElkNode {
            id: id.into(),
            x: None,
            y: None,
            width: Some(w),
            height: Some(h),
            ports: None,
            children: None,
            edges: None,
            labels: None,
            layout_options: None,
        }
    }

    fn edge(id: &str, src: &str, dst: &str) -> ElkEdge {
        ElkEdge {
            id: id.into(),
            sources: vec![src.into()],
            targets: vec![dst.into()],
            labels: None,
            sections: None,
            layout_options: None,
        }
    }

    fn opts(pairs: &[(&str, &str)]) -> Option<HashMap<String, String>> {
        Some(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        )
    }

    fn rect_of(n: &ElkNode) -> Rect {
        Rect {
            x: n.x.unwrap(),
            y: n.y.unwrap(),
            w: n.width.unwrap(),
            h: n.height.unwrap(),
        }
    }

    #[test]
    fn chain_is_deterministic_and_ordered_in_all_four_directions() {
        for dir in ["RIGHT", "LEFT", "DOWN", "UP"] {
            let graph = ElkGraph {
                id: "root".into(),
                x: None,
                y: None,
                width: None,
                height: None,
                layout_options: opts(&[
                    ("elk.algorithm", "layered"),
                    ("elk.direction", dir),
                    ("elk.spacing.nodeNode", "28"),
                    ("elk.layered.spacing.nodeNodeBetweenLayers", "48"),
                ]),
                children: vec![
                    node("a", 132.0, 52.0),
                    node("b", 132.0, 52.0),
                    node("c", 132.0, 52.0),
                ],
                edges: vec![edge("e1", "a", "b"), edge("e2", "b", "c")],
            };

            let g1 = elk_layout_graph(graph.clone()).unwrap();
            let g2 = elk_layout_graph(graph).unwrap();
            assert_eq!(g1, g2, "layout must be deterministic for {dir}");

            let by_id: HashMap<_, _> = g1.children.iter().map(|n| (n.id.as_str(), n)).collect();
            let a = by_id["a"];
            let b = by_id["b"];
            let c = by_id["c"];

            match dir {
                "RIGHT" => {
                    assert!(a.x.unwrap() + a.width.unwrap() < b.x.unwrap());
                    assert!(b.x.unwrap() + b.width.unwrap() < c.x.unwrap());
                    let s = &g1.edges[0].sections.as_ref().unwrap()[0];
                    assert!((s.start_point.x - (a.x.unwrap() + a.width.unwrap())).abs() <= 0.5);
                    assert!((s.end_point.x - b.x.unwrap()).abs() <= 0.5);
                }
                "LEFT" => {
                    assert!(b.x.unwrap() + b.width.unwrap() < a.x.unwrap());
                    assert!(c.x.unwrap() + c.width.unwrap() < b.x.unwrap());
                }
                "DOWN" => {
                    assert!(a.y.unwrap() + a.height.unwrap() < b.y.unwrap());
                    assert!(b.y.unwrap() + b.height.unwrap() < c.y.unwrap());
                }
                "UP" => {
                    assert!(b.y.unwrap() + b.height.unwrap() < a.y.unwrap());
                    assert!(c.y.unwrap() + c.height.unwrap() < b.y.unwrap());
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn branching_dag_has_non_overlapping_siblings() {
        let graph = ElkGraph {
            id: "dag".into(),
            x: None,
            y: None,
            width: None,
            height: None,
            layout_options: opts(&[("elk.direction", "RIGHT")]),
            children: vec![
                node("start", 160.0, 64.0),
                node("left", 160.0, 64.0),
                node("right", 160.0, 64.0),
                node("merge", 160.0, 64.0),
            ],
            edges: vec![
                edge("e1", "start", "left"),
                edge("e2", "start", "right"),
                edge("e3", "left", "merge"),
                edge("e4", "right", "merge"),
            ],
        };

        let laid = elk_layout_graph(graph).unwrap();
        let by_id: HashMap<_, _> = laid.children.iter().map(|n| (n.id.as_str(), n)).collect();
        let start = by_id["start"];
        let left = by_id["left"];
        let right = by_id["right"];
        let merge = by_id["merge"];

        assert!(start.x.unwrap() < left.x.unwrap());
        assert!(left.x.unwrap() < merge.x.unwrap());
        assert!(!rect_of(left).intersects(&rect_of(right)));
        assert_eq!(laid.edges.len(), 4);
        assert!(
            laid.edges
                .iter()
                .all(|e| e.sections.as_ref().is_some_and(|s| !s.is_empty()))
        );
    }

    #[test]
    fn cycles_and_parallel_labeled_edges_do_not_overlap() {
        let graph = ElkGraph {
            id: "root".into(),
            x: None,
            y: None,
            width: None,
            height: None,
            layout_options: opts(&[
                ("elk.direction", "DOWN"),
                ("elk.spacing.nodeNode", "32"),
                ("elk.layered.spacing.nodeNodeBetweenLayers", "44"),
            ]),
            children: vec![node("a", 56.0, 38.0), node("b", 208.0, 84.0)],
            edges: vec![
                ElkEdge {
                    id: "e0".into(),
                    sources: vec!["a".into()],
                    targets: vec!["b".into()],
                    labels: Some(vec![ElkLabel {
                        width: 90.0,
                        height: 22.0,
                        text: Some(" ".into()),
                        layout_options: None,
                        x: None,
                        y: None,
                    }]),
                    sections: None,
                    layout_options: None,
                },
                ElkEdge {
                    id: "e1".into(),
                    sources: vec!["b".into()],
                    targets: vec!["a".into()],
                    labels: Some(vec![ElkLabel {
                        width: 90.0,
                        height: 22.0,
                        text: Some(" ".into()),
                        layout_options: None,
                        x: None,
                        y: None,
                    }]),
                    sections: None,
                    layout_options: None,
                },
            ],
        };

        let laid = elk_layout_graph(graph).unwrap();
        let a = rect_of(&laid.children[0]);
        let b = rect_of(&laid.children[1]);
        assert!(!a.intersects(&b));

        let l0 = &laid.edges[0].labels.as_ref().unwrap()[0];
        let l1 = &laid.edges[1].labels.as_ref().unwrap()[0];
        let r0 = Rect {
            x: l0.x.unwrap(),
            y: l0.y.unwrap(),
            w: l0.width,
            h: l0.height,
        };
        let r1 = Rect {
            x: l1.x.unwrap(),
            y: l1.y.unwrap(),
            w: l1.width,
            h: l1.height,
        };
        assert!(!r0.intersects(&r1), "labels overlapped: {r0:?} vs {r1:?}");
        assert!(
            !r0.intersects(&a) && !r0.intersects(&b),
            "l0 overlaps node: {r0:?}"
        );
        assert!(
            !r1.intersects(&a) && !r1.intersects(&b),
            "l1 overlaps node: {r1:?}"
        );
    }

    #[test]
    fn ports_are_positioned_on_declared_sides_and_edges_anchor_to_ports() {
        let mut n1 = node("n1", 100.0, 60.0);
        n1.ports = Some(vec![ElkPort {
            id: "p_out".into(),
            x: None,
            y: None,
            width: Some(0.0),
            height: Some(0.0),
            layout_options: opts(&[("elk.port.side", "EAST")]),
        }]);
        let mut n2 = node("n2", 100.0, 60.0);
        n2.ports = Some(vec![ElkPort {
            id: "p_in".into(),
            x: None,
            y: None,
            width: Some(0.0),
            height: Some(0.0),
            layout_options: opts(&[("elk.port.side", "WEST")]),
        }]);

        let graph = ElkGraph {
            id: "root".into(),
            x: None,
            y: None,
            width: None,
            height: None,
            layout_options: opts(&[("elk.direction", "RIGHT")]),
            children: vec![n1, n2],
            edges: vec![edge("e1", "p_out", "p_in")],
        };

        let laid = elk_layout_graph(graph).unwrap();
        let a = &laid.children[0];
        let b = &laid.children[1];
        let p_out = &a.ports.as_ref().unwrap()[0];
        let p_in = &b.ports.as_ref().unwrap()[0];
        assert_eq!(p_out.x, Some(100.0));
        assert_eq!(p_out.y, Some(30.0));
        assert_eq!(p_in.x, Some(0.0));
        assert_eq!(p_in.y, Some(30.0));

        let sec = &laid.edges[0].sections.as_ref().unwrap()[0];
        assert_eq!(sec.start_point.x, a.x.unwrap() + 100.0);
        assert_eq!(sec.start_point.y, a.y.unwrap() + 30.0);
        assert_eq!(sec.end_point.x, b.x.unwrap());
        assert_eq!(sec.end_point.y, b.y.unwrap() + 30.0);
    }

    #[test]
    fn compound_cluster_lays_out_children_with_padding_and_root_coords() {
        let mut cluster = node("c1", 0.0, 0.0);
        cluster.width = None;
        cluster.height = None;
        cluster.layout_options = opts(&[
            ("elk.padding", "[top=28,left=14,bottom=14,right=14]"),
            ("elk.nodeSize.minimum", "(140,60)"),
        ]);
        cluster.children = Some(vec![node("k1", 80.0, 36.0), node("k2", 80.0, 36.0)]);

        let graph = ElkGraph {
            id: "root".into(),
            x: None,
            y: None,
            width: None,
            height: None,
            layout_options: opts(&[
                ("elk.direction", "DOWN"),
                ("elk.json.shapeCoords", "ROOT"),
                ("elk.json.edgeCoords", "ROOT"),
            ]),
            children: vec![node("top", 90.0, 36.0), cluster],
            edges: vec![edge("e1", "top", "k1"), edge("e2", "k1", "k2")],
        };

        let json = serde_json::to_string(&graph).unwrap();
        let out_json = elk_layout_json(json).unwrap();
        let laid: ElkGraph = serde_json::from_str(&out_json).unwrap();

        let top = rect_of(&laid.children[0]);
        let c1 = rect_of(&laid.children[1]);
        let kids = laid.children[1].children.as_ref().unwrap();
        let k1 = rect_of(&kids[0]);
        let k2 = rect_of(&kids[1]);

        assert!(c1.w >= 140.0);
        assert!(top.y + top.h < c1.y);
        assert!(k1.y >= c1.y + 28.0 - 0.01);
        assert!(k1.y + k1.h < k2.y);
        assert!(k2.y + k2.h <= c1.y + c1.h + 0.01);
        assert!(!top.intersects(&k1) && !top.intersects(&k2) && !k1.intersects(&k2));
    }

    #[test]
    fn invalid_json_returns_elk_error() {
        let err = elk_layout_json("{not valid json".into()).unwrap_err();
        assert!(matches!(err, ElkError::InvalidInput { .. }));
    }
}
