//! Deterministic force-directed graph layout, filtering, viewport transforms,
//! incremental drag relaxation, and hit-testing for the Knowledge Graph.

use std::collections::{HashMap, HashSet};

use vesper_client_api::generated::domain_schemas::{
    DomainInt, KnowledgeAudience, KnowledgeNetwork,
};

use crate::core::shell_ffi::audience_wire;

pub const PALETTE_HEX: [&str; 8] = [
    "#9B8CFF", "#3FC1B0", "#F0BF4C", "#4EA7FC", "#F48A98", "#F59E5B", "#6FCF97", "#C89BFF",
];
pub const FALLBACK_COLOR_HEX: &str = "#5E5B6E";
pub const UNRESOLVED_NODE_PREFIX: &str = "unresolved:";
pub const MIN_SCALE: f64 = 0.3;
pub const MAX_SCALE: f64 = 6.0;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlGraphInputNode {
    pub id: String,
    pub group: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlGraphInputLink {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlGraphPlacedNode {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub degree: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KlGraphBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlGraphGroup {
    pub name: String,
    pub color_hex: String,
    pub count: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KlGraphScope {
    Global,
    Local,
}

#[uniffi::export]
impl KlGraphScope {
    /// The scope picker's label.
    pub fn label(&self) -> String {
        match self {
            Self::Global => "Global",
            Self::Local => "Local",
        }
        .to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KlGraphViewport {
    #[uniffi(default = 0.0)]
    pub pan_x: f64,
    #[uniffi(default = 0.0)]
    pub pan_y: f64,
    #[uniffi(default = 1.0)]
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KlGraphPoint2D {
    pub x: f64,
    pub y: f64,
}

impl Default for KlGraphViewport {
    fn default() -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            scale: 1.0,
        }
    }
}

impl KlGraphViewport {
    pub fn clamp_scale(value: f64) -> f64 {
        value.clamp(MIN_SCALE, MAX_SCALE)
    }

    pub fn pixels_per_world_unit(
        bounds: KlGraphBounds,
        canvas_width: f64,
        canvas_height: f64,
        scale: f64,
    ) -> f64 {
        if canvas_width <= 0.0
            || canvas_height <= 0.0
            || bounds.width <= 0.0
            || bounds.height <= 0.0
        {
            return 1.0;
        }
        let view_w = bounds.width / MIN_SCALE.max(scale);
        let view_h = bounds.height / MIN_SCALE.max(scale);
        (canvas_width / view_w).min(canvas_height / view_h)
    }
}

#[uniffi::export]
impl KlGraphViewport {
    /// The viewport the graph resets to: centred, unzoomed.
    pub fn reset(&self) -> Self {
        Self::default()
    }

    pub fn unit_size(&self, bounds: KlGraphBounds) -> f64 {
        let w = bounds.width / self.scale;
        let h = bounds.height / self.scale;
        w.max(h * 1.6) / 1200.0
    }

    pub fn world_to_screen(
        &self,
        x: f64,
        y: f64,
        bounds: KlGraphBounds,
        canvas_width: f64,
        canvas_height: f64,
    ) -> KlGraphPoint2D {
        let ppu = Self::pixels_per_world_unit(bounds, canvas_width, canvas_height, self.scale);
        let center_world_x = bounds.x + bounds.width * 0.5 + self.pan_x;
        let center_world_y = bounds.y + bounds.height * 0.5 + self.pan_y;
        KlGraphPoint2D {
            x: canvas_width * 0.5 + (x - center_world_x) * ppu,
            y: canvas_height * 0.5 + (y - center_world_y) * ppu,
        }
    }

    pub fn screen_to_world(
        &self,
        x: f64,
        y: f64,
        bounds: KlGraphBounds,
        canvas_width: f64,
        canvas_height: f64,
    ) -> KlGraphPoint2D {
        let ppu = Self::pixels_per_world_unit(bounds, canvas_width, canvas_height, self.scale);
        if ppu <= 0.0 {
            return KlGraphPoint2D {
                x: bounds.x,
                y: bounds.y,
            };
        }
        let center_world_x = bounds.x + bounds.width * 0.5 + self.pan_x;
        let center_world_y = bounds.y + bounds.height * 0.5 + self.pan_y;
        KlGraphPoint2D {
            x: center_world_x + (x - canvas_width * 0.5) / ppu,
            y: center_world_y + (y - canvas_height * 0.5) / ppu,
        }
    }

    pub fn zoomed(&self, factor: f64) -> Self {
        Self {
            pan_x: self.pan_x,
            pan_y: self.pan_y,
            scale: Self::clamp_scale(self.scale * factor),
        }
    }

    pub fn zoomed_around(
        &self,
        factor: f64,
        anchor_x: f64,
        anchor_y: f64,
        bounds: KlGraphBounds,
        canvas_width: f64,
        canvas_height: f64,
    ) -> Self {
        let next_scale = Self::clamp_scale(self.scale * factor);
        let world = self.screen_to_world(anchor_x, anchor_y, bounds, canvas_width, canvas_height);
        let next_ppu = Self::pixels_per_world_unit(bounds, canvas_width, canvas_height, next_scale);
        if next_ppu <= 0.0 {
            return Self {
                pan_x: self.pan_x,
                pan_y: self.pan_y,
                scale: next_scale,
            };
        }
        let next_center_world_x = world.x - (anchor_x - canvas_width * 0.5) / next_ppu;
        let next_center_world_y = world.y - (anchor_y - canvas_height * 0.5) / next_ppu;
        Self {
            pan_x: next_center_world_x - (bounds.x + bounds.width * 0.5),
            pan_y: next_center_world_y - (bounds.y + bounds.height * 0.5),
            scale: next_scale,
        }
    }

    pub fn panned(
        &self,
        delta_x: f64,
        delta_y: f64,
        canvas_width: f64,
        canvas_height: f64,
        bounds: KlGraphBounds,
    ) -> Self {
        let ppu = Self::pixels_per_world_unit(bounds, canvas_width, canvas_height, self.scale);
        if ppu <= 0.0 {
            return *self;
        }
        Self {
            pan_x: self.pan_x - delta_x / ppu,
            pan_y: self.pan_y - delta_y / ppu,
            scale: self.scale,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlGraphRenderNode {
    pub id: String,
    pub title: String,
    pub path: String,
    pub group: String,
    pub audience: String,
    pub is_unresolved: bool,
    pub x: f64,
    pub y: f64,
    pub degree: i64,
    pub radius: f64,
    pub color_hex: Option<String>,
    pub is_dimmed: bool,
    pub is_highlighted: bool,
    pub show_label: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlGraphRenderEdge {
    pub source: String,
    pub target: String,
    pub is_unresolved: bool,
    pub is_highlighted: bool,
    pub is_dimmed: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlGraphSnapshot {
    pub placed: Vec<KlGraphPlacedNode>,
    pub nodes: Vec<KlGraphRenderNode>,
    pub edges: Vec<KlGraphRenderEdge>,
    pub groups: Vec<KlGraphGroup>,
    pub bounds: KlGraphBounds,
    pub unresolved_count: i64,
    pub total_link_count: i64,
}

#[derive(Debug, Clone)]
pub struct KlGraphNetworkNode {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
}

#[derive(Debug, Clone)]
pub struct KlGraphNetworkLink {
    pub source: String,
    pub target: Option<String>,
    pub unresolved: Option<String>,
}

/// The graph screen's filter bar, edited in place by the view; `hops` is clamped to 1...3 here.
#[derive(Debug, Clone, uniffi::Record)]
pub struct KlGraphFilterInput {
    #[uniffi(default = "")]
    pub search: String,
    #[uniffi(default = true)]
    pub show_orphans: bool,
    #[uniffi(default = false)]
    pub show_unresolved: bool,
    #[uniffi(default = false)]
    pub include_agent: bool,
    #[uniffi(default = None)]
    pub audience: Option<KnowledgeAudience>,
    pub scope: KlGraphScope,
    #[uniffi(default = None)]
    pub focus_page_id: Option<String>,
    #[uniffi(default = 1)]
    pub hops: DomainInt,
}

/// Deterministic force layout.
pub fn layout_graph(
    nodes: &[KlGraphInputNode],
    links: &[KlGraphInputLink],
    iterations: usize,
) -> Vec<KlGraphPlacedNode> {
    let n = nodes.len();
    if n == 0 {
        return Vec::new();
    }

    let mut index_by_id: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, node) in nodes.iter().enumerate() {
        index_by_id.insert(node.id.as_str(), i);
    }

    let mut seed: u32 = (n.wrapping_mul(7919).wrapping_add(links.len())) as u32;
    if seed == 0 {
        seed = 1;
    }
    let mut next_rand = || -> f64 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % 10_000) as f64 / 10_000.0
    };

    let mut groups: Vec<&str> = Vec::new();
    let mut group_index: HashMap<&str, usize> = HashMap::new();
    for node in nodes {
        if !group_index.contains_key(node.group.as_str()) {
            group_index.insert(node.group.as_str(), groups.len());
            groups.push(node.group.as_str());
        }
    }

    let mut x = vec![0.0f64; n];
    let mut y = vec![0.0f64; n];
    let radius = (n as f64).sqrt() * 22.0;
    let group_denom = groups.len().max(1) as f64;

    #[allow(clippy::approx_constant)]
    for (i, node) in nodes.iter().enumerate() {
        let gidx = *group_index.get(node.group.as_str()).unwrap_or(&0) as f64;
        let angle = (gidx / group_denom) * std::f64::consts::PI * 2.0;
        let r = radius * (0.35 + next_rand() * 0.6);
        x[i] = angle.cos() * radius * 0.6 + (next_rand() * 6.283).cos() * r * 0.5;
        y[i] = angle.sin() * radius * 0.6 + (next_rand() * 6.283).sin() * r * 0.5;
    }

    let mut edges: Vec<(usize, usize)> = Vec::with_capacity(links.len());
    let mut degree = vec![0i64; n];
    for link in links {
        if let (Some(&a), Some(&b)) = (
            index_by_id.get(link.source.as_str()),
            index_by_id.get(link.target.as_str()),
        ) && a != b
        {
            edges.push((a, b));
            degree[a] += 1;
            degree[b] += 1;
        }
    }

    let ideal = 34.0_f64;
    let cell = ideal * 3.0;
    let cell_sq = cell * cell;
    let ideal_sq = ideal * ideal;
    let mut vx = vec![0.0f64; n];
    let mut vy = vec![0.0f64; n];

    for it in 0..iterations {
        let t = 1.0 - (it as f64) / (iterations as f64);
        vx.fill(0.0);
        vy.fill(0.0);

        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::with_capacity(n);
        for i in 0..n {
            let key = ((x[i] / cell).floor() as i64, (y[i] / cell).floor() as i64);
            grid.entry(key).or_default().push(i);
        }

        for i in 0..n {
            let cx = (x[i] / cell).floor() as i64;
            let cy = (y[i] / cell).floor() as i64;
            for gx in (cx - 1)..=(cx + 1) {
                for gy in (cy - 1)..=(cy + 1) {
                    if let Some(bucket) = grid.get(&(gx, gy)) {
                        for &j in bucket {
                            if j <= i {
                                continue;
                            }
                            let raw_dx = x[i] - x[j];
                            let raw_dy = y[i] - y[j];
                            let dx = if raw_dx == 0.0 { 0.01 } else { raw_dx };
                            let dy = if raw_dy == 0.0 { 0.01 } else { raw_dy };
                            let d2 = dx * dx + dy * dy;
                            if d2 > cell_sq {
                                continue;
                            }
                            let f = ideal_sq / d2;
                            vx[i] += dx * f * 0.05;
                            vy[i] += dy * f * 0.05;
                            vx[j] -= dx * f * 0.05;
                            vy[j] -= dy * f * 0.05;
                        }
                    }
                }
            }
        }

        for &(a, b) in &edges {
            let dx = x[b] - x[a];
            let dy = y[b] - y[a];
            let raw_d = (dx * dx + dy * dy).sqrt();
            let d = if raw_d == 0.0 { 0.01 } else { raw_d };
            let f = ((d - ideal) / d) * 0.06;
            vx[a] += dx * f;
            vy[a] += dy * f;
            vx[b] -= dx * f;
            vy[b] -= dy * f;
        }

        let step = 6.0 * t + 0.5;
        for i in 0..n {
            vx[i] -= x[i] * 0.004;
            vy[i] -= y[i] * 0.004;
            let m = (vx[i] * vx[i] + vy[i] * vy[i]).sqrt();
            let s = if m > step { step / m } else { 1.0 };
            x[i] += vx[i] * s;
            y[i] += vy[i] * s;
        }
    }

    nodes
        .iter()
        .enumerate()
        .map(|(i, node)| KlGraphPlacedNode {
            id: node.id.clone(),
            x: x[i],
            y: y[i],
            degree: degree[i],
        })
        .collect()
}

pub fn bounds_of(placed: &[KlGraphPlacedNode], margin: f64) -> KlGraphBounds {
    if placed.is_empty() {
        return KlGraphBounds {
            x: -100.0,
            y: -100.0,
            width: 200.0,
            height: 200.0,
        };
    }
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    for p in placed {
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    }
    KlGraphBounds {
        x: x0 - margin,
        y: y0 - margin,
        width: x1 - x0 + margin * 2.0,
        height: y1 - y0 + margin * 2.0,
    }
}

pub fn group_name(path: &str) -> String {
    if let Some(idx) = path.find('/') {
        let prefix = &path[..idx];
        if prefix.is_empty() {
            "Top level".to_string()
        } else {
            prefix.to_string()
        }
    } else {
        "Top level".to_string()
    }
}

pub fn neighborhood(node_id: &str, edges: &[KlGraphInputLink], hops: usize) -> HashSet<String> {
    let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in edges {
        adjacency
            .entry(e.source.as_str())
            .or_default()
            .push(e.target.as_str());
        adjacency
            .entry(e.target.as_str())
            .or_default()
            .push(e.source.as_str());
    }
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(node_id.to_string());
    let mut frontier: Vec<String> = vec![node_id.to_string()];
    for _ in 0..hops {
        let mut next: Vec<String> = Vec::new();
        for current in &frontier {
            if let Some(neighbors) = adjacency.get(current.as_str()) {
                for &neighbor in neighbors {
                    if visited.insert(neighbor.to_string()) {
                        next.push(neighbor.to_string());
                    }
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    visited
}

pub fn node_radius(degree: i64, unit: f64) -> f64 {
    let base = if degree == 0 {
        1.7
    } else {
        2.0 + ((degree as f64) + 1.0).log2() * 1.15
    };
    base.min(7.0) * unit
}

pub fn label_opacity(
    scale: f64,
    node_count: usize,
    degree: i64,
    is_focused: bool,
    matches_search: bool,
    has_search: bool,
) -> f64 {
    if is_focused || (has_search && matches_search) {
        return 1.0;
    }
    if node_count < 40 {
        return 1.0;
    }
    let (start, full) = if degree >= 8 {
        (1.15, 1.65)
    } else if degree > 0 {
        (1.6, 2.3)
    } else {
        (2.2, 3.0)
    };
    if scale <= start {
        return 0.0;
    }
    ((scale - start) / (full - start)).min(1.0)
}

pub fn build_snapshot(
    nodes: &[KlGraphNetworkNode],
    links: &[KlGraphNetworkLink],
    filter: &KlGraphFilterInput,
    hovered_node_id: Option<&str>,
    selected_node_id: Option<&str>,
    viewport: KlGraphViewport,
    iterations: usize,
) -> KlGraphSnapshot {
    let unresolved_count = links
        .iter()
        .filter(|l| l.unresolved.as_deref().is_some_and(|u| !u.is_empty()))
        .count() as i64;

    let mut base_nodes: Vec<KlGraphNetworkNode> = nodes
        .iter()
        .filter(|node| {
            if let Some(aud) = filter.audience.as_ref().map(audience_wire)
                && node.audience != aud
            {
                return false;
            }
            filter.include_agent || node.audience != "agent"
        })
        .cloned()
        .collect();
    let mut allowed_ids: HashSet<String> = base_nodes.iter().map(|n| n.id.clone()).collect();

    let mut raw_edges: Vec<(String, String, bool)> = Vec::new();
    let mut unresolved_node_map: HashMap<String, KlGraphNetworkNode> = HashMap::new();

    for link in links {
        if !allowed_ids.contains(&link.source) {
            continue;
        }
        if let Some(target) = link.target.as_deref().filter(|t| !t.is_empty()) {
            if allowed_ids.contains(target) {
                raw_edges.push((link.source.clone(), target.to_string(), false));
            }
        } else if filter.show_unresolved
            && let Some(missing) = link.unresolved.as_deref().filter(|m| !m.is_empty())
        {
            let ghost_id = format!("{UNRESOLVED_NODE_PREFIX}{}", missing.to_lowercase());
            unresolved_node_map
                .entry(ghost_id.clone())
                .or_insert_with(|| KlGraphNetworkNode {
                    id: ghost_id.clone(),
                    title: missing.to_string(),
                    path: format!("Unresolved/{missing}"),
                    audience: "private".to_string(),
                });
            raw_edges.push((link.source.clone(), ghost_id, true));
        }
    }

    if filter.show_unresolved && !unresolved_node_map.is_empty() {
        let mut ghosts: Vec<KlGraphNetworkNode> = unresolved_node_map.into_values().collect();
        ghosts.sort_by_key(|a| a.title.to_lowercase());
        for g in &ghosts {
            allowed_ids.insert(g.id.clone());
        }
        base_nodes.extend(ghosts);
    }

    let input_links_all: Vec<KlGraphInputLink> = raw_edges
        .iter()
        .map(|(s, t, _)| KlGraphInputLink {
            source: s.clone(),
            target: t.clone(),
        })
        .collect();
    if filter.scope == KlGraphScope::Local
        && let Some(focus_id) = filter.focus_page_id.as_deref()
        && allowed_ids.contains(focus_id)
    {
        let hops = filter.hops.0.clamp(1, 3) as usize;
        let keep = neighborhood(focus_id, &input_links_all, hops);
        base_nodes.retain(|n| keep.contains(&n.id));
        allowed_ids = base_nodes.iter().map(|n| n.id.clone()).collect();
        raw_edges.retain(|(s, t, _)| allowed_ids.contains(s) && allowed_ids.contains(t));
    }

    let mut linked_ids: HashSet<String> = HashSet::new();
    for (s, t, _) in &raw_edges {
        linked_ids.insert(s.clone());
        linked_ids.insert(t.clone());
    }
    let filtered_nodes: Vec<KlGraphNetworkNode> = base_nodes
        .into_iter()
        .filter(|n| filter.show_orphans || linked_ids.contains(&n.id))
        .collect();
    let final_ids: HashSet<String> = filtered_nodes.iter().map(|n| n.id.clone()).collect();
    let final_raw_edges: Vec<(String, String, bool)> = raw_edges
        .into_iter()
        .filter(|(s, t, _)| final_ids.contains(s) && final_ids.contains(t))
        .collect();

    let mut group_counts: HashMap<String, i64> = HashMap::new();
    let mut input_nodes: Vec<KlGraphInputNode> = Vec::with_capacity(filtered_nodes.len());
    for node in &filtered_nodes {
        let group = if node.id.starts_with(UNRESOLVED_NODE_PREFIX) {
            "Unresolved".to_string()
        } else {
            group_name(&node.path)
        };
        *group_counts.entry(group.clone()).or_insert(0) += 1;
        input_nodes.push(KlGraphInputNode {
            id: node.id.clone(),
            group,
        });
    }

    let mut group_vec: Vec<(String, i64)> = group_counts.into_iter().collect();
    group_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let sorted_groups: Vec<KlGraphGroup> = group_vec
        .into_iter()
        .take(PALETTE_HEX.len())
        .enumerate()
        .map(|(idx, (name, count))| KlGraphGroup {
            name,
            color_hex: PALETTE_HEX[idx].to_string(),
            count,
        })
        .collect();
    let color_by_group: HashMap<&str, &str> = sorted_groups
        .iter()
        .map(|g| (g.name.as_str(), g.color_hex.as_str()))
        .collect();

    let layout_links: Vec<KlGraphInputLink> = final_raw_edges
        .iter()
        .map(|(s, t, _)| KlGraphInputLink {
            source: s.clone(),
            target: t.clone(),
        })
        .collect();
    let placed = layout_graph(&input_nodes, &layout_links, iterations);
    let graph_bounds = bounds_of(&placed, 60.0);
    let unit = viewport.unit_size(graph_bounds);
    let active_focus = hovered_node_id.or(selected_node_id);
    let active_neighbors = active_focus.map(|f| neighborhood(f, &layout_links, 1));
    let query = filter.search.trim().to_lowercase();

    let node_meta_by_id: HashMap<&str, &KlGraphNetworkNode> =
        filtered_nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let render_nodes: Vec<KlGraphRenderNode> = placed
        .iter()
        .filter_map(|p| {
            let meta = node_meta_by_id.get(p.id.as_str())?;
            let is_unresolved = p.id.starts_with(UNRESOLVED_NODE_PREFIX);
            let group = if is_unresolved {
                "Unresolved".to_string()
            } else {
                group_name(&meta.path)
            };
            let radius = node_radius(p.degree, unit);
            let matches_search = query.is_empty()
                || meta.title.to_lowercase().contains(&query)
                || meta.path.to_lowercase().contains(&query);
            let in_neighborhood = active_neighbors
                .as_ref()
                .is_none_or(|nb| nb.contains(&p.id));
            let is_dimmed = !in_neighborhood || !matches_search;
            let is_highlighted =
                hovered_node_id == Some(p.id.as_str()) || selected_node_id == Some(p.id.as_str());
            let show_label = label_opacity(
                viewport.scale,
                placed.len(),
                p.degree,
                is_highlighted,
                matches_search,
                !query.is_empty(),
            ) > 0.04;
            let color_hex = if is_unresolved || p.degree <= 0 {
                None
            } else {
                Some(
                    color_by_group
                        .get(group.as_str())
                        .copied()
                        .unwrap_or(FALLBACK_COLOR_HEX)
                        .to_string(),
                )
            };
            Some(KlGraphRenderNode {
                id: p.id.clone(),
                title: meta.title.clone(),
                path: meta.path.clone(),
                group,
                audience: meta.audience.clone(),
                is_unresolved,
                x: p.x,
                y: p.y,
                degree: p.degree,
                radius,
                color_hex,
                is_dimmed,
                is_highlighted,
                show_label,
            })
        })
        .collect();

    let render_edges: Vec<KlGraphRenderEdge> = final_raw_edges
        .iter()
        .map(|(source, target, unresolved)| {
            let lit = active_focus.is_some_and(|f| source.as_str() == f || target.as_str() == f);
            let dimmed = active_neighbors.is_some() && !lit;
            KlGraphRenderEdge {
                source: source.clone(),
                target: target.clone(),
                is_unresolved: *unresolved,
                is_highlighted: lit,
                is_dimmed: dimmed,
            }
        })
        .collect();

    KlGraphSnapshot {
        placed,
        nodes: render_nodes,
        edges: render_edges,
        groups: sorted_groups,
        bounds: graph_bounds,
        unresolved_count,
        total_link_count: final_raw_edges.len() as i64,
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlGraphRelaxResult {
    pub nodes: Vec<KlGraphRenderNode>,
    pub max_displacement: f64,
}

pub fn relax_step(
    nodes: &mut [KlGraphRenderNode],
    edges: &[KlGraphRenderEdge],
    pinned_node_id: Option<&str>,
    alpha: f64,
) -> f64 {
    let n = nodes.len();
    if n <= 1 || alpha <= 0.0 {
        return 0.0;
    }

    let mut index_by_id: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, node) in nodes.iter().enumerate() {
        index_by_id.insert(node.id.as_str(), i);
    }
    let pinned_index = pinned_node_id.and_then(|id| index_by_id.get(id).copied());

    let ideal = 34.0_f64;
    let cell = ideal * 3.0;
    let cell_sq = cell * cell;
    let ideal_sq = ideal * ideal;

    let mut vx = vec![0.0f64; n];
    let mut vy = vec![0.0f64; n];

    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::with_capacity(n);
    for (i, node) in nodes.iter().enumerate() {
        let key = (
            (node.x / cell).floor() as i64,
            (node.y / cell).floor() as i64,
        );
        grid.entry(key).or_default().push(i);
    }

    for i in 0..n {
        let cx = (nodes[i].x / cell).floor() as i64;
        let cy = (nodes[i].y / cell).floor() as i64;
        for gx in (cx - 1)..=(cx + 1) {
            for gy in (cy - 1)..=(cy + 1) {
                if let Some(bucket) = grid.get(&(gx, gy)) {
                    for &j in bucket {
                        if j <= i {
                            continue;
                        }
                        let raw_dx = nodes[i].x - nodes[j].x;
                        let raw_dy = nodes[i].y - nodes[j].y;
                        let dx = if raw_dx == 0.0 { 0.01 } else { raw_dx };
                        let dy = if raw_dy == 0.0 { 0.01 } else { raw_dy };
                        let d2 = dx * dx + dy * dy;
                        if d2 > cell_sq {
                            continue;
                        }
                        let f = ideal_sq / d2;
                        vx[i] += dx * f * 0.05;
                        vy[i] += dy * f * 0.05;
                        vx[j] -= dx * f * 0.05;
                        vy[j] -= dy * f * 0.05;
                    }
                }
            }
        }
    }

    for edge in edges {
        if let (Some(&a), Some(&b)) = (
            index_by_id.get(edge.source.as_str()),
            index_by_id.get(edge.target.as_str()),
        ) && a != b
        {
            let dx = nodes[b].x - nodes[a].x;
            let dy = nodes[b].y - nodes[a].y;
            let raw_d = (dx * dx + dy * dy).sqrt();
            let d = if raw_d == 0.0 { 0.01 } else { raw_d };
            let f = ((d - ideal) / d) * 0.09;
            vx[a] += dx * f;
            vy[a] += dy * f;
            vx[b] -= dx * f;
            vy[b] -= dy * f;
        }
    }

    let max_step = 5.0 * alpha;
    let mut max_displacement = 0.0_f64;
    for i in 0..n {
        if Some(i) == pinned_index {
            continue;
        }
        vx[i] -= nodes[i].x * 0.002;
        vy[i] -= nodes[i].y * 0.002;
        let m = (vx[i] * vx[i] + vy[i] * vy[i]).sqrt();
        if m <= 0.0 {
            continue;
        }
        let step = m.min(max_step);
        nodes[i].x += (vx[i] / m) * step;
        nodes[i].y += (vy[i] / m) * step;
        max_displacement = max_displacement.max(step);
    }
    max_displacement
}

pub fn hit_test(
    world_x: f64,
    world_y: f64,
    nodes: &[KlGraphRenderNode],
    min_hit_radius: f64,
) -> Option<KlGraphRenderNode> {
    let mut best: Option<&KlGraphRenderNode> = None;
    let mut best_dist_sq = f64::INFINITY;
    for node in nodes {
        let hit_r = (node.radius * 1.4).max(min_hit_radius);
        let dx = world_x - node.x;
        let dy = world_y - node.y;
        let d2 = dx * dx + dy * dy;
        if d2 <= hit_r * hit_r
            && (d2 < best_dist_sq
                || (d2 == best_dist_sq && node.degree > best.map_or(-1, |b| b.degree)))
        {
            best = Some(node);
            best_dist_sq = d2;
        }
    }
    best.cloned()
}

// MARK: - UniFFI Exports

#[uniffi::export]
pub fn kl_graph_layout(
    nodes: Vec<KlGraphInputNode>,
    links: Vec<KlGraphInputLink>,
    iterations: u32,
) -> Vec<KlGraphPlacedNode> {
    layout_graph(&nodes, &links, iterations as usize)
}

#[uniffi::export(default(margin = 60.0))]
pub fn kl_graph_bounds(placed: Vec<KlGraphPlacedNode>, margin: f64) -> KlGraphBounds {
    bounds_of(&placed, margin)
}

#[uniffi::export]
pub fn kl_graph_group_name(path: String) -> String {
    group_name(&path)
}

#[uniffi::export]
pub fn kl_graph_neighborhood(
    node_id: String,
    edges: Vec<KlGraphInputLink>,
    hops: u32,
) -> Vec<String> {
    let mut ids: Vec<String> = neighborhood(&node_id, &edges, hops as usize)
        .into_iter()
        .collect();
    ids.sort();
    ids
}

#[uniffi::export]
pub fn kl_graph_build_snapshot(
    network: KnowledgeNetwork,
    filter: KlGraphFilterInput,
    hovered_node_id: Option<String>,
    selected_node_id: Option<String>,
    viewport: KlGraphViewport,
    iterations: u32,
) -> KlGraphSnapshot {
    let nodes: Vec<KlGraphNetworkNode> = network
        .nodes
        .into_iter()
        .map(|n| KlGraphNetworkNode {
            audience: audience_wire(&n.audience).to_string(),
            id: n.id,
            title: n.title,
            path: n.path,
        })
        .collect();
    let links: Vec<KlGraphNetworkLink> = network
        .links
        .into_iter()
        .map(|l| KlGraphNetworkLink {
            source: l.source,
            target: l.target,
            unresolved: l.unresolved,
        })
        .collect();
    build_snapshot(
        &nodes,
        &links,
        &filter,
        hovered_node_id.as_deref(),
        selected_node_id.as_deref(),
        viewport,
        iterations as usize,
    )
}

#[uniffi::export]
pub fn kl_graph_node_radius(degree: i64, unit: f64) -> f64 {
    node_radius(degree, unit)
}

#[uniffi::export]
pub fn kl_graph_label_opacity(
    scale: f64,
    node_count: u32,
    degree: i64,
    is_focused: bool,
    matches_search: bool,
    has_search: bool,
) -> f64 {
    label_opacity(
        scale,
        node_count as usize,
        degree,
        is_focused,
        matches_search,
        has_search,
    )
}

#[uniffi::export]
pub fn kl_graph_relax_step(
    mut nodes: Vec<KlGraphRenderNode>,
    edges: Vec<KlGraphRenderEdge>,
    pinned_node_id: Option<String>,
    alpha: f64,
) -> KlGraphRelaxResult {
    let max_displacement = relax_step(&mut nodes, &edges, pinned_node_id.as_deref(), alpha);
    KlGraphRelaxResult {
        nodes,
        max_displacement,
    }
}

#[uniffi::export]
pub fn kl_graph_hit_test(
    world_x: f64,
    world_y: f64,
    nodes: Vec<KlGraphRenderNode>,
    min_hit_radius: f64,
) -> Option<KlGraphRenderNode> {
    hit_test(world_x, world_y, &nodes, min_hit_radius)
}

#[uniffi::export]
pub fn kl_graph_clamp_scale(value: f64) -> f64 {
    KlGraphViewport::clamp_scale(value)
}

/// The empty graph shown before the network loads.
#[uniffi::export]
pub fn kl_graph_empty_snapshot() -> KlGraphSnapshot {
    KlGraphSnapshot {
        placed: Vec::new(),
        nodes: Vec::new(),
        edges: Vec::new(),
        groups: Vec::new(),
        bounds: KlGraphBounds {
            x: -100.0,
            y: -100.0,
            width: 200.0,
            height: 200.0,
        },
        unresolved_count: 0,
        total_link_count: 0,
    }
}

#[uniffi::export]
pub fn kl_graph_viewport_ppu(
    bounds: KlGraphBounds,
    canvas_width: f64,
    canvas_height: f64,
    scale: f64,
) -> f64 {
    KlGraphViewport::pixels_per_world_unit(bounds, canvas_width, canvas_height, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_labels_match_the_picker() {
        assert_eq!(KlGraphScope::Global.label(), "Global");
        assert_eq!(KlGraphScope::Local.label(), "Local");
    }

    #[test]
    fn layout_graph_matches_web_fixture_deterministically() {
        let nodes = vec![
            KlGraphInputNode {
                id: "a".into(),
                group: "Docs".into(),
            },
            KlGraphInputNode {
                id: "b".into(),
                group: "Docs".into(),
            },
            KlGraphInputNode {
                id: "c".into(),
                group: "Campaign".into(),
            },
            KlGraphInputNode {
                id: "d".into(),
                group: "Campaign".into(),
            },
            KlGraphInputNode {
                id: "e".into(),
                group: "Top level".into(),
            },
        ];
        let links = vec![
            KlGraphInputLink {
                source: "a".into(),
                target: "b".into(),
            },
            KlGraphInputLink {
                source: "b".into(),
                target: "c".into(),
            },
            KlGraphInputLink {
                source: "c".into(),
                target: "d".into(),
            },
            KlGraphInputLink {
                source: "a".into(),
                target: "a".into(),
            },
            KlGraphInputLink {
                source: "a".into(),
                target: "missing".into(),
            },
        ];
        let placed = layout_graph(&nodes, &links, 220);
        let expected = [
            ("a", 48.87741396562435, -53.19145649730443, 1),
            ("b", 33.54935828138234, -3.1158858813978982, 2),
            ("c", -5.307912915119552, 33.8619367171972, 2),
            ("d", -24.538417245239906, 80.69169390245473, 1),
            ("e", -53.326186127330644, -56.956657579949585, 0),
        ];
        assert_eq!(placed.len(), expected.len());
        for (p, (id, ex, ey, deg)) in placed.iter().zip(expected.iter()) {
            assert_eq!(p.id, *id);
            assert!(
                (p.x - *ex).abs() < 1e-9,
                "x mismatch for {id}: {} vs {ex}",
                p.x
            );
            assert!(
                (p.y - *ey).abs() < 1e-9,
                "y mismatch for {id}: {} vs {ey}",
                p.y
            );
            assert_eq!(p.degree, *deg);
        }
        let b = bounds_of(&placed, 60.0);
        assert!((b.x - (-113.32618612733064)).abs() < 1e-9);
        assert!((b.y - (-116.95665757994959)).abs() < 1e-9);
        assert!((b.width - 222.20360009295499).abs() < 1e-9);
        assert!((b.height - 257.64835148240434).abs() < 1e-9);
    }

    fn render_node(id: &str, x: f64, y: f64) -> KlGraphRenderNode {
        KlGraphRenderNode {
            id: id.into(),
            title: id.into(),
            path: String::new(),
            group: String::new(),
            audience: String::new(),
            is_unresolved: false,
            x,
            y,
            degree: 1,
            radius: 4.0,
            color_hex: None,
            is_dimmed: false,
            is_highlighted: false,
            show_label: true,
        }
    }

    #[test]
    fn hit_test_returns_the_node_under_the_point_and_none_elsewhere() {
        let nodes = vec![render_node("a", 0.0, 0.0), render_node("b", 100.0, 0.0)];
        assert_eq!(
            hit_test(1.0, 1.0, &nodes, 8.0).map(|n| n.id),
            Some("a".into())
        );
        assert!(hit_test(50.0, 50.0, &nodes, 8.0).is_none());
    }

    #[test]
    fn viewport_reset_and_empty_snapshot_are_the_defaults() {
        let vp = KlGraphViewport {
            pan_x: 3.0,
            pan_y: 4.0,
            scale: 2.0,
        }
        .reset();
        assert_eq!((vp.pan_x, vp.pan_y, vp.scale), (0.0, 0.0, 1.0));
        assert_eq!(kl_graph_clamp_scale(100.0), MAX_SCALE);
        assert_eq!(kl_graph_clamp_scale(0.0), MIN_SCALE);
        let empty = kl_graph_empty_snapshot();
        assert!(empty.nodes.is_empty() && empty.bounds.width == 200.0);
    }

    #[test]
    fn relax_step_keeps_pinned_node_fixed_and_pulls_neighbor() {
        let mut nodes = vec![render_node("a", 200.0, 0.0), render_node("b", 0.0, 0.0)];
        let edges = vec![KlGraphRenderEdge {
            source: "a".into(),
            target: "b".into(),
            is_unresolved: false,
            is_highlighted: false,
            is_dimmed: false,
        }];
        let disp = relax_step(&mut nodes, &edges, Some("a"), 0.45);
        assert!(disp > 0.0);
        assert!((nodes[0].x - 200.0).abs() < 1e-9);
        assert!(nodes[1].x > 0.0);
    }

    #[test]
    fn viewport_zoom_around_keeps_world_point_fixed() {
        let bounds = KlGraphBounds {
            x: -200.0,
            y: -100.0,
            width: 400.0,
            height: 200.0,
        };
        let vp = KlGraphViewport {
            pan_x: 15.0,
            pan_y: -10.0,
            scale: 1.2,
        };
        let world = vp.screen_to_world(640.0, 180.0, bounds, 900.0, 600.0);
        let zoomed = vp.zoomed_around(1.5, 640.0, 180.0, bounds, 900.0, 600.0);
        let screen = zoomed.world_to_screen(world.x, world.y, bounds, 900.0, 600.0);
        assert!((screen.x - 640.0).abs() < 1e-6);
        assert!((screen.y - 180.0).abs() < 1e-6);
        assert!((zoomed.scale - 1.8).abs() < 1e-9);
    }
}
