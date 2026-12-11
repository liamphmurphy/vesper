//! Portable Mermaid diagram parsers, layout-input builders, and profile-v1 SVG renderers.

pub mod class_diagram;
pub mod er;
pub mod flowchart;
pub mod gantt;
pub mod pie;
pub mod scan;
pub mod sequence;
pub mod shapes;
pub mod state;
pub mod svg;

use std::collections::{HashMap, HashSet};
use std::fmt;

use vesper_client_foundation::layout::{ElkEdge, ElkGraph, ElkLabel, ElkNode, elk_layout_graph};

use super::svg::{EmVizPalette, em_viz_palette_dark, em_viz_palette_is_dark, em_viz_palette_light};

pub use class_diagram::{
    EmClassCardinalityCandidates, EmClassEnd, EmClassMember, EmClassRelation, MermaidClass,
};
pub use er::{
    EmErAttribute, EmErCardinality, EmErColumn, EmErEntitySummary, EmErParsed, EmErRelationship,
    MermaidER,
};
pub use gantt::{EmGanttChart, EmGanttStep, EmGanttTask, EmGanttTicks};
pub use scan::{EmMermaidLine, EmMermaidSource};

pub const MAX_NODES: usize = 400;
pub const MAX_EDGES: usize = 800;
pub const MAX_ROWS: usize = 600;
pub const MAX_SOURCE: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum EmMermaidError {
    UnsupportedDiagram { keyword: String },
    Syntax { line: i64, message: String },
    TooLarge,
}

impl fmt::Display for EmMermaidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedDiagram { keyword } => write!(f, "unsupported diagram: {keyword}"),
            Self::Syntax { line, message } => write!(f, "syntax error on line {line}: {message}"),
            Self::TooLarge => write!(f, "diagram is too large"),
        }
    }
}

impl std::error::Error for EmMermaidError {}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EmMermaidPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EmMermaidSize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EmMermaidRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl EmMermaidRect {
    pub fn max_x(self) -> f64 {
        self.x + self.width
    }
    pub fn max_y(self) -> f64 {
        self.y + self.height
    }
    pub fn mid_x(self) -> f64 {
        self.x + self.width * 0.5
    }
    pub fn mid_y(self) -> f64 {
        self.y + self.height * 0.5
    }
    pub fn intersects(self, other: Self) -> bool {
        self.x < other.max_x()
            && self.max_x() > other.x
            && self.y < other.max_y()
            && self.max_y() > other.y
    }
    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.max_x().max(other.max_x());
        let y1 = self.max_y().max(other.max_y());
        Self {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0.0),
            height: (y1 - y0).max(0.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmMermaidDrawing {
    pub svg: String,
    pub node_frames: Vec<EmMermaidRect>,
    pub texts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMermaidTheme {
    pub background: String,
    pub node_fill: String,
    pub node_stroke: String,
    pub text: String,
    pub muted: String,
    pub line: String,
    pub grid: String,
    pub cluster_fill: String,
    pub cluster_stroke: String,
    pub edge_label_background: String,
    pub note_fill: String,
    pub note_stroke: String,
    pub series: Vec<String>,
    pub is_dark: bool,
}

impl EmMermaidTheme {
    pub fn from_palette(p: &EmVizPalette) -> Self {
        let is_dark = em_viz_palette_is_dark(p.clone());
        let fallback = if is_dark {
            em_viz_palette_dark().series
        } else {
            em_viz_palette_light().series
        };
        let series = if p.series.len() >= 8 {
            p.series.clone()
        } else {
            let mut s = p.series.clone();
            s.extend(fallback.into_iter().skip(p.series.len()));
            s
        };
        let node_stroke = series[0].clone();
        Self {
            background: p.surface.clone(),
            node_fill: p.panel.clone(),
            node_stroke,
            text: p.ink.clone(),
            muted: p.muted.clone(),
            line: p.line.clone(),
            grid: p.grid.clone(),
            cluster_fill: p.surface.clone(),
            cluster_stroke: p.line.clone(),
            edge_label_background: p.surface.clone(),
            note_fill: p.panel.clone(),
            note_stroke: p.line.clone(),
            series,
            is_dark,
        }
    }

    pub fn series_color(&self, i: isize) -> &str {
        let len = self.series.len() as isize;
        let idx = ((i % len) + len) % len;
        &self.series[idx as usize]
    }

    pub fn ink_on(&self, fill: &str) -> String {
        let (Some(f), Some(t), Some(b)) = (
            Self::luminance(fill),
            Self::luminance(&self.text),
            Self::luminance(&self.background),
        ) else {
            return self.text.clone();
        };
        let contrast = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
        if contrast(f, t) >= contrast(f, b) {
            self.text.clone()
        } else {
            self.background.clone()
        }
    }

    fn luminance(hex: &str) -> Option<f64> {
        let h = hex.trim().strip_prefix('#')?;
        let full = if h.len() == 3 {
            let mut out = String::with_capacity(6);
            for ch in h.chars() {
                out.push(ch);
                out.push(ch);
            }
            out
        } else if h.len() == 6 {
            h.to_string()
        } else {
            return None;
        };
        let v = u32::from_str_radix(&full, 16).ok()?;
        let chan = |c: u32| {
            let s = c as f64 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        Some(
            0.2126 * chan((v >> 16) & 0xFF)
                + 0.7152 * chan((v >> 8) & 0xFF)
                + 0.0722 * chan(v & 0xFF),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EmGraphDirection {
    Down,
    Up,
    Right,
    Left,
}

impl EmGraphDirection {
    pub fn from_mermaid(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "TD" | "TB" | "V" => Some(Self::Down),
            "BT" | "^" => Some(Self::Up),
            "LR" | ">" => Some(Self::Right),
            "RL" | "<" => Some(Self::Left),
            _ => None,
        }
    }

    pub fn elk_name(self) -> &'static str {
        match self {
            Self::Down => "DOWN",
            Self::Up => "UP",
            Self::Right => "RIGHT",
            Self::Left => "LEFT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmGraphNode {
    pub id: String,
    pub size: EmMermaidSize,
    pub parent: Option<String>,
    pub seq: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmGraphCluster {
    pub id: String,
    pub parent: Option<String>,
    pub header: f64,
    pub min_width: f64,
    pub seq: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmGraphEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub label: Option<EmMermaidSize>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmGraphInput {
    pub direction: EmGraphDirection,
    pub nodes: Vec<EmGraphNode>,
    pub clusters: Vec<EmGraphCluster>,
    pub edges: Vec<EmGraphEdge>,
    pub node_spacing: f64,
    pub layer_spacing: f64,
}

impl EmGraphInput {
    pub fn new(direction: EmGraphDirection) -> Self {
        Self {
            direction,
            nodes: Vec::new(),
            clusters: Vec::new(),
            edges: Vec::new(),
            node_spacing: 32.0,
            layer_spacing: 44.0,
        }
    }

    pub fn add_node(&mut self, mut n: EmGraphNode) {
        n.seq = (self.nodes.len() + self.clusters.len()) as i64;
        self.nodes.push(n);
    }

    pub fn add_cluster(&mut self, mut c: EmGraphCluster) {
        c.seq = (self.nodes.len() + self.clusters.len()) as i64;
        self.clusters.push(c);
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmLayoutRectEntry {
    pub id: String,
    pub rect: EmMermaidRect,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmLayoutEdgeEntry {
    pub id: String,
    pub points: Vec<EmMermaidPoint>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmGraphLayout {
    pub nodes: Vec<EmLayoutRectEntry>,
    pub clusters: Vec<EmLayoutRectEntry>,
    pub edges: Vec<EmLayoutEdgeEntry>,
    pub labels: Vec<EmLayoutRectEntry>,
    pub size: EmMermaidSize,
}

impl EmGraphLayout {
    pub fn node_map(&self) -> HashMap<&str, EmMermaidRect> {
        self.nodes.iter().map(|e| (e.id.as_str(), e.rect)).collect()
    }
    pub fn cluster_map(&self) -> HashMap<&str, EmMermaidRect> {
        self.clusters
            .iter()
            .map(|e| (e.id.as_str(), e.rect))
            .collect()
    }
    pub fn edge_map(&self) -> HashMap<&str, &[EmMermaidPoint]> {
        self.edges
            .iter()
            .map(|e| (e.id.as_str(), e.points.as_slice()))
            .collect()
    }
    pub fn label_map(&self) -> HashMap<&str, EmMermaidRect> {
        self.labels
            .iter()
            .map(|e| (e.id.as_str(), e.rect))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum EmMermaidPlan {
    Direct {
        drawing: EmMermaidDrawing,
    },
    Layered {
        diagram: String,
        input: EmGraphInput,
    },
}

// MARK: - UniFFI Exports

#[uniffi::export]
pub fn em_mermaid_theme(palette: EmVizPalette) -> EmMermaidTheme {
    EmMermaidTheme::from_palette(&palette)
}

#[uniffi::export]
pub fn em_mermaid_svg_num(v: f64) -> String {
    svg::svg_num(v)
}

#[uniffi::export]
pub fn em_mermaid_parse_source(source: String) -> Result<EmMermaidSource, EmMermaidError> {
    EmMermaidSource::parse(&source)
}

/// Parses a Mermaid fence and either renders it directly (`pie`, `gantt`, `sequenceDiagram`)
/// or returns the sized `EmGraphInput` for layered layout (`flowchart`, `stateDiagram`,
/// `classDiagram`, `erDiagram`).
#[uniffi::export]
pub fn em_mermaid_plan(
    source: String,
    palette: EmVizPalette,
) -> Result<EmMermaidPlan, EmMermaidError> {
    if source.chars().count() > MAX_SOURCE {
        return Err(EmMermaidError::TooLarge);
    }
    let doc = EmMermaidSource::parse(&source)?;
    let theme = EmMermaidTheme::from_palette(&palette);
    match doc.keyword.as_str() {
        "pie" => {
            let parsed = pie::MermaidPie::parse(&doc)?;
            Ok(EmMermaidPlan::Direct {
                drawing: parsed.draw(&theme),
            })
        }
        "gantt" => {
            let parsed = EmGanttChart::parse(&doc)?;
            Ok(EmMermaidPlan::Direct {
                drawing: parsed.draw(&theme),
            })
        }
        "sequenceDiagram" => {
            let parsed = sequence::MermaidSequence::parse(&doc)?;
            Ok(EmMermaidPlan::Direct {
                drawing: parsed.draw(&theme),
            })
        }
        "flowchart" | "graph" | "flowchart-elk" => {
            let parsed = flowchart::MermaidFlowchart::parse(&doc)?;
            Ok(EmMermaidPlan::Layered {
                diagram: "flowchart".into(),
                input: parsed.graph_input(),
            })
        }
        "stateDiagram" | "stateDiagram-v2" => {
            let parsed = state::MermaidState::parse(&doc)?;
            Ok(EmMermaidPlan::Layered {
                diagram: "stateDiagram".into(),
                input: parsed.graph_input(),
            })
        }
        "classDiagram" | "classDiagram-v2" => {
            let parsed = MermaidClass::parse(&doc)?;
            Ok(EmMermaidPlan::Layered {
                diagram: "classDiagram".into(),
                input: parsed.graph_input(),
            })
        }
        "erDiagram" => {
            let parsed = MermaidER::parse(&doc)?;
            Ok(EmMermaidPlan::Layered {
                diagram: "erDiagram".into(),
                input: parsed.graph_input(),
            })
        }
        other => Err(EmMermaidError::UnsupportedDiagram {
            keyword: other.to_string(),
        }),
    }
}

/// Runs layered ELK layout on a Mermaid `EmGraphInput` and returns positioned nodes, clusters,
/// orthogonal edges, and edge labels.
#[uniffi::export]
pub fn em_mermaid_layout_graph(
    input: EmGraphInput,
    diagram: String,
) -> Result<EmGraphLayout, EmMermaidError> {
    if input.nodes.len() + input.clusters.len() > MAX_NODES {
        return Err(EmMermaidError::TooLarge);
    }
    if input.edges.len() > MAX_EDGES {
        return Err(EmMermaidError::TooLarge);
    }

    // ELK ids are namespaced so a node and a cluster can't collide, and edges are numbered.
    let nid = |id: &str| format!("n\u{1F}{id}");
    let cid = |id: &str| format!("c\u{1F}{id}");
    let cluster_ids: HashSet<&str> = input.clusters.iter().map(|c| c.id.as_str()).collect();
    let ref_id = |id: &str| {
        if cluster_ids.contains(id) {
            cid(id)
        } else {
            nid(id)
        }
    };

    // Children keep their declaration order (nodes and clusters interleaved), which ELK's
    // model-order strategy then respects.
    type ChildEntry = (i64, Option<usize>, Option<usize>);
    type ChildMap<'a> = HashMap<&'a str, Vec<ChildEntry>>;
    let mut kids: ChildMap<'_> = HashMap::new();
    for (i, n) in input.nodes.iter().enumerate() {
        kids.entry(n.parent.as_deref().unwrap_or(""))
            .or_default()
            .push((n.seq, Some(i), None));
    }
    for (i, c) in input.clusters.iter().enumerate() {
        kids.entry(c.parent.as_deref().unwrap_or(""))
            .or_default()
            .push((c.seq, None, Some(i)));
    }

    fn build_children<'a>(
        parent: &'a str,
        input: &'a EmGraphInput,
        kids: &ChildMap<'a>,
        visiting: &mut HashSet<&'a str>,
    ) -> Vec<ElkNode> {
        if !visiting.insert(parent) {
            return Vec::new();
        }
        let mut items = kids.get(parent).cloned().unwrap_or_default();
        items.sort_by_key(|item| item.0);
        let result = items
            .into_iter()
            .map(|(_, node_idx, cluster_idx)| {
                if let Some(i) = node_idx {
                    let n = &input.nodes[i];
                    return ElkNode {
                        id: format!("n\u{1F}{}", n.id),
                        x: None,
                        y: None,
                        width: Some(n.size.width.ceil()),
                        height: Some(n.size.height.ceil()),
                        ports: None,
                        children: None,
                        edges: None,
                        labels: None,
                        layout_options: None,
                    };
                }
                let c = &input.clusters[cluster_idx.unwrap_or(0)];
                let inner = build_children(&c.id, input, kids, visiting);
                let is_empty = inner.is_empty();
                let mut layout_options = HashMap::with_capacity(3);
                layout_options.insert(
                    "elk.padding".into(),
                    format!(
                        "[top={},left=14,bottom=14,right=14]",
                        svg::svg_num(c.header)
                    ),
                );
                layout_options.insert("elk.nodeSize.constraints".into(), "[MINIMUM_SIZE]".into());
                layout_options.insert(
                    "elk.nodeSize.minimum".into(),
                    format!(
                        "({},{})",
                        svg::svg_num(c.min_width),
                        svg::svg_num(c.header + 20.0)
                    ),
                );
                ElkNode {
                    id: format!("c\u{1F}{}", c.id),
                    x: None,
                    y: None,
                    width: is_empty.then_some(c.min_width),
                    height: is_empty.then_some(c.header + 20.0),
                    ports: None,
                    children: (!is_empty).then_some(inner),
                    edges: None,
                    labels: None,
                    layout_options: Some(layout_options),
                }
            })
            .collect();
        visiting.remove(parent);
        result
    }

    let mut visiting = HashSet::new();
    let children = build_children("", &input, &kids, &mut visiting);

    let edges: Vec<ElkEdge> = input
        .edges
        .iter()
        .map(|e| ElkEdge {
            id: e.id.clone(),
            sources: vec![ref_id(&e.source)],
            targets: vec![ref_id(&e.target)],
            labels: e.label.map(|sz| {
                // elkjs only reserves room for a label that has text, and only centres
                // it on the edge when `inline` is set on the label itself.
                let mut opts = HashMap::with_capacity(1);
                opts.insert("elk.edgeLabels.inline".into(), "true".into());
                vec![ElkLabel {
                    width: sz.width.ceil(),
                    height: sz.height.ceil(),
                    text: Some(" ".into()),
                    layout_options: Some(opts),
                    x: None,
                    y: None,
                }]
            }),
            sections: None,
            layout_options: None,
        })
        .collect();

    let mut root_opts = HashMap::with_capacity(20);
    root_opts.insert("elk.algorithm".into(), "layered".into());
    root_opts.insert("elk.direction".into(), input.direction.elk_name().into());
    root_opts.insert("elk.hierarchyHandling".into(), "INCLUDE_CHILDREN".into());
    root_opts.insert("elk.edgeRouting".into(), "ORTHOGONAL".into());
    root_opts.insert("elk.json.shapeCoords".into(), "ROOT".into());
    root_opts.insert("elk.json.edgeCoords".into(), "ROOT".into());
    root_opts.insert(
        "elk.padding".into(),
        "[top=0,left=0,bottom=0,right=0]".into(),
    );
    root_opts.insert(
        "elk.layered.considerModelOrder.strategy".into(),
        "NODES_AND_EDGES".into(),
    );
    root_opts.insert(
        "elk.layered.nodePlacement.bk.fixedAlignment".into(),
        "BALANCED".into(),
    );
    root_opts.insert("elk.edgeLabels.placement".into(), "CENTER".into());
    root_opts.insert("elk.edgeLabels.inline".into(), "true".into());
    root_opts.insert(
        "elk.spacing.nodeNode".into(),
        svg::svg_num(input.node_spacing),
    );
    root_opts.insert(
        "elk.layered.spacing.nodeNodeBetweenLayers".into(),
        svg::svg_num(input.layer_spacing),
    );
    root_opts.insert("elk.spacing.edgeNode".into(), "16".into());
    root_opts.insert("elk.spacing.edgeEdge".into(), "12".into());
    root_opts.insert(
        "elk.layered.spacing.edgeNodeBetweenLayers".into(),
        "18".into(),
    );
    root_opts.insert(
        "elk.layered.spacing.edgeEdgeBetweenLayers".into(),
        "12".into(),
    );
    root_opts.insert("elk.spacing.edgeLabel".into(), "4".into());
    root_opts.insert("elk.spacing.labelNode".into(), "6".into());
    root_opts.insert("elk.randomSeed".into(), "1".into());

    let root = ElkGraph {
        id: "root".into(),
        x: None,
        y: None,
        width: None,
        height: None,
        layout_options: Some(root_opts),
        children,
        edges,
    };

    let laid = elk_layout_graph(root)
        .map_err(|_| EmMermaidError::UnsupportedDiagram { keyword: diagram })?;

    let mut nodes: Vec<EmLayoutRectEntry> = Vec::new();
    let mut clusters: Vec<EmLayoutRectEntry> = Vec::new();
    fn visit(
        n: &ElkNode,
        nodes: &mut Vec<EmLayoutRectEntry>,
        clusters: &mut Vec<EmLayoutRectEntry>,
    ) {
        let r = EmMermaidRect {
            x: n.x.unwrap_or(0.0),
            y: n.y.unwrap_or(0.0),
            width: n.width.unwrap_or(0.0),
            height: n.height.unwrap_or(0.0),
        };
        if let Some(id) = n.id.strip_prefix("n\u{1F}") {
            nodes.push(EmLayoutRectEntry {
                id: id.to_string(),
                rect: r,
            });
        }
        if let Some(id) = n.id.strip_prefix("c\u{1F}") {
            clusters.push(EmLayoutRectEntry {
                id: id.to_string(),
                rect: r,
            });
        }
        if let Some(children) = &n.children {
            for c in children {
                visit(c, nodes, clusters);
            }
        }
    }
    for c in &laid.children {
        visit(c, &mut nodes, &mut clusters);
    }

    let mut out_edges: Vec<EmLayoutEdgeEntry> = Vec::new();
    let mut out_labels: Vec<EmLayoutRectEntry> = Vec::new();
    for e in &laid.edges {
        let mut pts: Vec<EmMermaidPoint> = Vec::new();
        if let Some(sections) = &e.sections {
            for s in sections {
                let mut push_pt = |p: EmMermaidPoint| {
                    if pts.last() != Some(&p) {
                        pts.push(p);
                    }
                };
                push_pt(EmMermaidPoint {
                    x: s.start_point.x,
                    y: s.start_point.y,
                });
                if let Some(bends) = &s.bend_points {
                    for b in bends {
                        push_pt(EmMermaidPoint { x: b.x, y: b.y });
                    }
                }
                push_pt(EmMermaidPoint {
                    x: s.end_point.x,
                    y: s.end_point.y,
                });
            }
        }
        // ELK places each label in the room it reserved on the edge. A position that isn't on
        // the routed edge (a label at its container's origin) falls back to halfway along it,
        // as mermaid places labels.
        if let Some(l) = e.labels.as_ref().and_then(|ls| ls.first()) {
            let center_on_edge = match (l.x, l.y) {
                (Some(x), Some(y)) => {
                    let center = EmMermaidPoint {
                        x: x + l.width / 2.0,
                        y: y + l.height / 2.0,
                    };
                    polyline_distance(center, &pts) <= l.width.max(l.height) / 2.0 + 2.0
                }
                _ => false,
            };
            if center_on_edge {
                out_labels.push(EmLayoutRectEntry {
                    id: e.id.clone(),
                    rect: EmMermaidRect {
                        x: l.x.unwrap_or(0.0),
                        y: l.y.unwrap_or(0.0),
                        width: l.width,
                        height: l.height,
                    },
                });
            } else if let Some(mid) = polyline_midpoint(&pts) {
                out_labels.push(EmLayoutRectEntry {
                    id: e.id.clone(),
                    rect: EmMermaidRect {
                        x: mid.x - l.width / 2.0,
                        y: mid.y - l.height / 2.0,
                        width: l.width,
                        height: l.height,
                    },
                });
            }
        }
        out_edges.push(EmLayoutEdgeEntry {
            id: e.id.clone(),
            points: pts,
        });
    }

    Ok(EmGraphLayout {
        nodes,
        clusters,
        edges: out_edges,
        labels: out_labels,
        size: EmMermaidSize {
            width: laid.width.unwrap_or(0.0),
            height: laid.height.unwrap_or(0.0),
        },
    })
}

/// The point halfway along a polyline by length; `None` for one with no points.
fn polyline_midpoint(pts: &[EmMermaidPoint]) -> Option<EmMermaidPoint> {
    let first = *pts.first()?;
    let lengths: Vec<f64> = pts
        .windows(2)
        .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
        .collect();
    let mut remaining: f64 = lengths.iter().sum::<f64>() / 2.0;
    for (i, &len) in lengths.iter().enumerate() {
        if remaining <= len && len > 0.0 {
            let t = remaining / len;
            let a = pts[i];
            let b = pts[i + 1];
            return Some(EmMermaidPoint {
                x: a.x + (b.x - a.x) * t,
                y: a.y + (b.y - a.y) * t,
            });
        }
        remaining -= len;
    }
    Some(pts.last().copied().unwrap_or(first))
}

/// The shortest distance from `p` to a polyline; infinite for one with no points.
fn polyline_distance(p: EmMermaidPoint, pts: &[EmMermaidPoint]) -> f64 {
    let Some(&first) = pts.first() else {
        return f64::INFINITY;
    };
    let mut best = (p.x - first.x).hypot(p.y - first.y);
    for w in pts.windows(2) {
        let a = w[0];
        let b = w[1];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        best = best.min((p.x - (a.x + dx * t)).hypot(p.y - (a.y + dy * t)));
    }
    best
}

/// Parses, lays out (if layered), and renders any supported Mermaid diagram in a single FFI call.
#[uniffi::export]
pub fn em_mermaid_render(
    source: String,
    palette: EmVizPalette,
) -> Result<EmMermaidDrawing, EmMermaidError> {
    vesper_client_foundation::ffi_guard::catch_ffi_result(
        "em_mermaid_render",
        || match em_mermaid_plan(source.clone(), palette.clone())? {
            EmMermaidPlan::Direct { drawing } => Ok(drawing),
            EmMermaidPlan::Layered { diagram, input } => {
                let laid = em_mermaid_layout_graph(input, diagram)?;
                em_mermaid_render_layered(source, palette, laid)
            }
        },
        |message| EmMermaidError::Syntax { line: 0, message },
    )
}

/// Finishes rendering a layered Mermaid diagram once `MermaidLayered.layout` has produced
/// coordinates for every node, cluster, edge, and label.
#[uniffi::export]
pub fn em_mermaid_render_layered(
    source: String,
    palette: EmVizPalette,
    layout: EmGraphLayout,
) -> Result<EmMermaidDrawing, EmMermaidError> {
    vesper_client_foundation::ffi_guard::catch_ffi_result(
        "em_mermaid_render_layered",
        || {
            let doc = EmMermaidSource::parse(&source)?;
            let theme = EmMermaidTheme::from_palette(&palette);
            match doc.keyword.as_str() {
                "flowchart" | "graph" | "flowchart-elk" => {
                    let parsed = flowchart::MermaidFlowchart::parse(&doc)?;
                    Ok(parsed.draw_with_layout(&layout, &theme, doc.title.as_deref()))
                }
                "stateDiagram" | "stateDiagram-v2" => {
                    let parsed = state::MermaidState::parse(&doc)?;
                    Ok(parsed.draw_with_layout(&layout, &theme, doc.title.as_deref()))
                }
                "classDiagram" | "classDiagram-v2" => {
                    let parsed = MermaidClass::parse(&doc)?;
                    Ok(parsed.draw_with_layout(&layout, &theme, doc.title.as_deref()))
                }
                "erDiagram" => {
                    let parsed = MermaidER::parse(&doc)?;
                    Ok(parsed.draw_with_layout(&layout, &theme, doc.title.as_deref()))
                }
                other => Err(EmMermaidError::UnsupportedDiagram {
                    keyword: other.to_string(),
                }),
            }
        },
        |message| EmMermaidError::Syntax { line: 0, message },
    )
}

// MARK: - Fine-grained exports for Swift adapter parity & unit tests

#[uniffi::export]
pub fn em_mermaid_parse_gantt(doc: EmMermaidSource) -> Result<EmGanttChart, EmMermaidError> {
    EmGanttChart::parse(&doc)
}

#[uniffi::export]
pub fn em_gantt_parse_date(pattern: String, input: String) -> Option<i64> {
    gantt::GanttDateFormat::new(&pattern).parse(&input)
}

#[uniffi::export]
pub fn em_gantt_format_time(ms: i64, format: String) -> String {
    gantt::format_time(ms, &format)
}

#[uniffi::export]
pub fn em_gantt_ticks(
    lo: i64,
    hi: i64,
    width: f64,
    fixed: Option<EmGanttStep>,
    format: Option<String>,
) -> EmGanttTicks {
    gantt::compute_ticks(lo, hi, width, fixed.as_ref(), format.as_deref())
}

#[uniffi::export]
pub fn em_gantt_day_number(ms: i64) -> i64 {
    gantt::day_number(ms)
}

#[uniffi::export]
pub fn em_gantt_weekday(day_number: i64) -> i64 {
    gantt::weekday(day_number) as i64
}

#[uniffi::export]
pub fn em_mermaid_parse_class(
    doc: EmMermaidSource,
) -> Result<class_diagram::EmClassParsed, EmMermaidError> {
    let parsed = MermaidClass::parse(&doc)?;
    let boxes = parsed
        .order
        .iter()
        .filter_map(|id| parsed.boxes.get(id))
        .map(|b| class_diagram::EmClassBox {
            id: b.id.clone(),
            label: b.label.clone(),
            generic: b.generic.clone(),
            annotations: b.annotations.clone(),
            attributes: b.attributes.clone(),
            methods: b.methods.clone(),
            namespace: b.namespace.clone(),
        })
        .collect();
    Ok(class_diagram::EmClassParsed {
        boxes,
        relations: parsed.relations,
    })
}

#[uniffi::export]
pub fn em_mermaid_class_member(raw: String) -> EmClassMember {
    MermaidClass::parse_member(&raw)
}

#[uniffi::export]
pub fn em_mermaid_class_cardinality_candidates(
    text: String,
    pts: Vec<EmMermaidPoint>,
    at_end: bool,
) -> EmClassCardinalityCandidates {
    MermaidClass::cardinality_candidates(&text, &pts, at_end)
}

#[uniffi::export]
pub fn em_mermaid_parse_er(doc: EmMermaidSource) -> Result<EmErParsed, EmMermaidError> {
    Ok(MermaidER::parse(&doc)?.parsed_summary())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_layout(input: &EmGraphInput) -> EmGraphLayout {
        let mut nodes = Vec::new();
        let mut x = 20.0;
        let mut max_h = 0.0f64;
        for n in &input.nodes {
            nodes.push(EmLayoutRectEntry {
                id: n.id.clone(),
                rect: EmMermaidRect {
                    x,
                    y: 40.0,
                    width: n.size.width,
                    height: n.size.height,
                },
            });
            x += n.size.width + 40.0;
            max_h = max_h.max(n.size.height);
        }
        let clusters: Vec<EmLayoutRectEntry> = input
            .clusters
            .iter()
            .map(|c| EmLayoutRectEntry {
                id: c.id.clone(),
                rect: EmMermaidRect {
                    x: 10.0,
                    y: 10.0,
                    width: x.max(c.min_width),
                    height: max_h + c.header + 40.0,
                },
            })
            .collect();
        let node_by_id: HashMap<&str, EmMermaidRect> =
            nodes.iter().map(|e| (e.id.as_str(), e.rect)).collect();
        let mut edges = Vec::new();
        let mut labels = Vec::new();
        for e in &input.edges {
            if let (Some(&a), Some(&b)) = (
                node_by_id.get(e.source.as_str()),
                node_by_id.get(e.target.as_str()),
            ) {
                let p0 = EmMermaidPoint {
                    x: a.max_x(),
                    y: a.mid_y(),
                };
                let p1 = EmMermaidPoint {
                    x: b.x,
                    y: b.mid_y(),
                };
                edges.push(EmLayoutEdgeEntry {
                    id: e.id.clone(),
                    points: vec![p0, p1],
                });
                if let Some(sz) = e.label {
                    labels.push(EmLayoutRectEntry {
                        id: e.id.clone(),
                        rect: EmMermaidRect {
                            x: (p0.x + p1.x) / 2.0 - sz.width / 2.0,
                            y: (p0.y + p1.y) / 2.0 - sz.height / 2.0,
                            width: sz.width,
                            height: sz.height,
                        },
                    });
                }
            }
        }
        EmGraphLayout {
            nodes,
            clusters,
            edges,
            labels,
            size: EmMermaidSize {
                width: x + 20.0,
                height: max_h + 100.0,
            },
        }
    }

    #[test]
    fn pie_renders_slices_and_rejects_negative() {
        let src = r#"pie showData title Pets adopted
  "Dogs" : 386
  "Cats" : 85.5
  "Fish" : 0"#;
        let EmMermaidPlan::Direct { drawing } =
            em_mermaid_plan(src.into(), em_viz_palette_light()).unwrap()
        else {
            panic!("expected direct plan");
        };
        assert!(drawing.texts.contains(&"Dogs [386]".to_string()));
        assert!(drawing.texts.contains(&"Cats [85.5]".to_string()));
        assert!(!drawing.texts.iter().any(|t| t.starts_with("Fish")));
        assert!(
            drawing
                .svg
                .contains("<svg xmlns=\"http://www.w3.org/2000/svg\"")
        );

        let err = em_mermaid_plan("pie\n\"A\" : -1".into(), em_viz_palette_light()).unwrap_err();
        assert!(matches!(err, EmMermaidError::Syntax { line: 2, .. }));
    }

    #[test]
    fn gantt_renders_tasks_and_exclusions() {
        let src = r#"gantt
  title Launch
  dateFormat YYYY-MM-DD
  axisFormat %b %e
  excludes weekends
  section Build
  API :api, 2024-01-15, 2w
  Ship :milestone, after api, 0d"#;
        let EmMermaidPlan::Direct { drawing } =
            em_mermaid_plan(src.into(), em_viz_palette_dark()).unwrap()
        else {
            panic!("expected direct plan");
        };
        assert_eq!(drawing.node_frames.len(), 2);
        assert!(drawing.texts.contains(&"Launch".to_string()));
        assert!(drawing.texts.contains(&"API".to_string()));
        assert!(drawing.svg.contains("<polygon"));
    }

    #[test]
    fn sequence_renders_blocks_notes_and_autonumber() {
        let src = r#"sequenceDiagram
  autonumber
  actor U as User
  participant S as Server
  U->>+S: Request
  loop retry
    S-->>-U: Response
  end
  note over U,S: Done"#;
        let EmMermaidPlan::Direct { drawing } =
            em_mermaid_plan(src.into(), em_viz_palette_light()).unwrap()
        else {
            panic!("expected direct plan");
        };
        assert_eq!(drawing.node_frames.len(), 2);
        assert!(drawing.texts.contains(&"User".to_string()));
        assert!(drawing.texts.contains(&"Request".to_string()));
        assert!(drawing.texts.contains(&"loop".to_string()));
        assert!(drawing.texts.contains(&"Done".to_string()));
    }

    #[test]
    fn flowchart_prepares_and_renders_with_layout() {
        let src = r#"---
title: Pipeline
---
flowchart LR
  subgraph CI
    A[Build] -->|ok| B{Tests?}
  end
  B -. fail .-> C((Alert))
  classDef bad fill:#fde2e2,stroke:#c0392b
  class C bad"#;
        let EmMermaidPlan::Layered { diagram, input } =
            em_mermaid_plan(src.into(), em_viz_palette_light()).unwrap()
        else {
            panic!("expected layered plan");
        };
        assert_eq!(diagram, "flowchart");
        assert_eq!(input.nodes.len(), 3);
        assert_eq!(input.clusters.len(), 1);
        let drawing =
            em_mermaid_render_layered(src.into(), em_viz_palette_light(), fake_layout(&input))
                .unwrap();
        assert!(drawing.texts.contains(&"Pipeline".to_string()));
        assert!(drawing.texts.contains(&"Build".to_string()));
        assert!(drawing.svg.contains("#fde2e2"));
        assert!(drawing.svg.contains("stroke-dasharray"));
    }

    #[test]
    fn state_diagram_prepares_and_renders() {
        let src = r#"stateDiagram-v2
  [*] --> Idle
  Idle --> Working : start
  Working --> [*]
  note right of Idle : ready"#;
        let EmMermaidPlan::Layered { diagram, input } =
            em_mermaid_plan(src.into(), em_viz_palette_light()).unwrap()
        else {
            panic!("expected layered plan");
        };
        assert_eq!(diagram, "stateDiagram");
        let drawing =
            em_mermaid_render_layered(src.into(), em_viz_palette_light(), fake_layout(&input))
                .unwrap();
        assert!(drawing.texts.contains(&"Idle".to_string()));
        assert!(drawing.texts.contains(&"start".to_string()));
        assert!(drawing.texts.contains(&"ready".to_string()));
    }

    #[test]
    fn class_diagram_parses_members_relations_and_renders() {
        let m = em_mermaid_class_member("+getItems() List~Item~".into());
        assert_eq!(m.text, "+getItems() : List<Item>");
        let abs = em_mermaid_class_member("#draw(Canvas c) void*".into());
        assert!(abs.is_abstract);
        let st = em_mermaid_class_member("+create()$ Foo".into());
        assert!(st.is_static);

        let src = r#"classDiagram
  Animal <|-- Duck
  class Duck {
    +String beakColor
    +quack()
  }"#;
        let EmMermaidPlan::Layered { diagram, input } =
            em_mermaid_plan(src.into(), em_viz_palette_light()).unwrap()
        else {
            panic!("expected layered plan");
        };
        assert_eq!(diagram, "classDiagram");
        let drawing =
            em_mermaid_render_layered(src.into(), em_viz_palette_light(), fake_layout(&input))
                .unwrap();
        assert!(drawing.texts.contains(&"Duck".to_string()));
        assert!(drawing.texts.contains(&"+quack()".to_string()));
    }

    #[test]
    fn er_diagram_parses_entities_cardinalities_and_renders() {
        let src = r#"erDiagram
  CUSTOMER ||--o{ ORDER : places
  CUSTOMER {
    uuid id PK
    string email UK "login"
  }"#;
        let EmMermaidPlan::Layered { diagram, input } =
            em_mermaid_plan(src.into(), em_viz_palette_light()).unwrap()
        else {
            panic!("expected layered plan");
        };
        assert_eq!(diagram, "erDiagram");
        let doc = em_mermaid_parse_source(src.into()).unwrap();
        let parsed = em_mermaid_parse_er(doc).unwrap();
        assert_eq!(parsed.relationships.len(), 1);
        assert_eq!(
            parsed.relationships[0].from_cardinality,
            EmErCardinality::ExactlyOne
        );
        assert_eq!(
            parsed.relationships[0].to_cardinality,
            EmErCardinality::ZeroOrMore
        );
        let drawing =
            em_mermaid_render_layered(src.into(), em_viz_palette_light(), fake_layout(&input))
                .unwrap();
        assert!(drawing.texts.contains(&"CUSTOMER".to_string()));
        assert!(drawing.texts.contains(&"places".to_string()));
    }

    #[test]
    fn unsupported_and_oversized_errors() {
        assert_eq!(
            em_mermaid_plan("journey\n  title Day".into(), em_viz_palette_light()).unwrap_err(),
            EmMermaidError::UnsupportedDiagram {
                keyword: "journey".into()
            }
        );
        let huge = format!("flowchart TD\n{}", "A --> B\n".repeat(MAX_SOURCE / 8 + 1));
        assert_eq!(
            em_mermaid_plan(huge, em_viz_palette_light()).unwrap_err(),
            EmMermaidError::TooLarge
        );
    }

    #[test]
    fn render_end_to_end_layered_diagrams_and_errors() {
        let flow = r#"---
title: Pipeline
---
flowchart LR
  subgraph CI
    A[Build] -->|ok| B{Tests?}
  end
  B -. fail .-> C((Alert))
  classDef bad fill:#fde2e2,stroke:#c0392b
  class C bad"#;
        let flow_drawing = em_mermaid_render(flow.into(), em_viz_palette_light()).unwrap();
        assert!(
            flow_drawing
                .svg
                .contains("<svg xmlns=\"http://www.w3.org/2000/svg\"")
        );
        assert!(flow_drawing.texts.contains(&"Pipeline".to_string()));
        assert!(flow_drawing.texts.contains(&"Build".to_string()));
        assert!(flow_drawing.texts.contains(&"ok".to_string()));
        assert!(flow_drawing.texts.contains(&"fail".to_string()));
        assert_eq!(flow_drawing.node_frames.len(), 3);

        let state = r#"stateDiagram-v2
  [*] --> Idle
  Idle --> Working : start
  Working --> [*]
  note right of Idle : ready"#;
        let state_drawing = em_mermaid_render(state.into(), em_viz_palette_dark()).unwrap();
        assert!(state_drawing.texts.contains(&"Idle".to_string()));
        assert!(state_drawing.texts.contains(&"Working".to_string()));
        assert!(state_drawing.texts.contains(&"start".to_string()));
        assert!(state_drawing.texts.contains(&"ready".to_string()));

        let class_src = r#"classDiagram
  Animal <|-- Duck
  class Duck {
    +String beakColor
    +quack()
  }"#;
        let class_drawing = em_mermaid_render(class_src.into(), em_viz_palette_light()).unwrap();
        assert!(class_drawing.texts.contains(&"Animal".to_string()));
        assert!(class_drawing.texts.contains(&"Duck".to_string()));
        assert!(class_drawing.texts.contains(&"+quack()".to_string()));

        let er_src = r#"erDiagram
  CUSTOMER ||--o{ ORDER : places
  CUSTOMER {
    uuid id PK
    string email UK "login"
  }"#;
        let er_drawing = em_mermaid_render(er_src.into(), em_viz_palette_light()).unwrap();
        assert!(er_drawing.texts.contains(&"CUSTOMER".to_string()));
        assert!(er_drawing.texts.contains(&"ORDER".to_string()));
        assert!(er_drawing.texts.contains(&"places".to_string()));

        // Direct diagram still works through em_mermaid_render.
        let pie = "pie\n  \"A\" : 10\n  \"B\" : 20";
        let pie_drawing = em_mermaid_render(pie.into(), em_viz_palette_light()).unwrap();
        assert!(pie_drawing.svg.contains("<svg "));

        // Unsupported diagram error.
        assert_eq!(
            em_mermaid_render("journey\n  title Day".into(), em_viz_palette_light()).unwrap_err(),
            EmMermaidError::UnsupportedDiagram {
                keyword: "journey".into()
            }
        );

        // Layout size limits.
        let mut too_many_nodes = EmGraphInput::new(EmGraphDirection::Down);
        for i in 0..=MAX_NODES {
            too_many_nodes.add_node(EmGraphNode {
                id: format!("n{i}"),
                size: EmMermaidSize {
                    width: 40.0,
                    height: 20.0,
                },
                parent: None,
                seq: 0,
            });
        }
        assert_eq!(
            em_mermaid_layout_graph(too_many_nodes, "flowchart".into()).unwrap_err(),
            EmMermaidError::TooLarge
        );
    }
}
