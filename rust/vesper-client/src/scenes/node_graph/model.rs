//! Platform-neutral graph geometry, viewport pan/zoom/momentum/fit, hit-testing,
//! and cycle-safe document editing.

use std::collections::HashSet;

pub const NG_MIN_SCALE: f64 = 0.25;
pub const NG_MAX_SCALE: f64 = 2.5;

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct NgPoint {
    pub x: f64,
    pub y: f64,
}

impl NgPoint {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct NgSize {
    pub width: f64,
    pub height: f64,
}

impl NgSize {
    pub const ZERO: Self = Self {
        width: 0.0,
        height: 0.0,
    };

    pub fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct NgRect {
    pub origin: NgPoint,
    pub size: NgSize,
}

impl NgRect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            origin: NgPoint::new(x, y),
            size: NgSize::new(width, height),
        }
    }

    pub fn min_x(self) -> f64 {
        self.origin.x
    }
    pub fn min_y(self) -> f64 {
        self.origin.y
    }
    pub fn max_x(self) -> f64 {
        self.origin.x + self.size.width
    }
    pub fn max_y(self) -> f64 {
        self.origin.y + self.size.height
    }
    pub fn mid_x(self) -> f64 {
        self.origin.x + self.size.width * 0.5
    }
    pub fn mid_y(self) -> f64 {
        self.origin.y + self.size.height * 0.5
    }

    pub fn contains(self, point: NgPoint, inset: f64) -> bool {
        point.x >= self.min_x() + inset
            && point.x <= self.max_x() - inset
            && point.y >= self.min_y() + inset
            && point.y <= self.max_y() - inset
    }

    pub fn union(self, other: Self) -> Self {
        let x0 = self.min_x().min(other.min_x());
        let y0 = self.min_y().min(other.min_y());
        let x1 = self.max_x().max(other.max_x());
        let y1 = self.max_y().max(other.max_y());
        Self::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct NgViewport {
    pub offset: NgPoint,
    pub scale: f64,
    pub velocity: NgPoint,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct NgMomentumResult {
    pub viewport: NgViewport,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgPortKind {
    Input,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgShape {
    Card,
    Diamond,
    Pill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgTone {
    Neutral,
    Accent,
    Done,
    Human,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgDiffKind {
    Added,
    Changed,
    Removed,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgNode {
    pub id: String,
    pub eyebrow: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub frame: NgRect,
    pub shape: NgShape,
    pub tone: NgTone,
    pub is_live: bool,
    pub is_dashed: bool,
    pub diff: Option<NgDiffKind>,
    pub has_input_port: bool,
    pub has_output_port: bool,
    pub deletable: bool,
}

impl NgNode {
    pub fn input_port_position(&self) -> NgPoint {
        NgPoint::new(self.frame.min_x(), self.frame.mid_y())
    }

    pub fn output_port_position(&self) -> NgPoint {
        NgPoint::new(self.frame.max_x(), self.frame.mid_y())
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub tone: NgTone,
    pub is_dashed: bool,
    pub points: Vec<NgPoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum NgHitTarget {
    Port { node_id: String, kind: NgPortKind },
    Node { id: String },
    Edge { id: String },
    None,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgDocument {
    pub nodes: Vec<NgNode>,
    pub edges: Vec<NgEdge>,
    pub selected_node_id: Option<String>,
    pub selected_edge_id: Option<String>,
}

#[uniffi::export]
pub fn ng_viewport_clamp_scale(value: f64) -> f64 {
    value.clamp(NG_MIN_SCALE, NG_MAX_SCALE)
}

#[uniffi::export]
pub fn ng_viewport_graph_to_screen(vp: NgViewport, point: NgPoint) -> NgPoint {
    NgPoint::new(
        point.x * vp.scale + vp.offset.x,
        point.y * vp.scale + vp.offset.y,
    )
}

#[uniffi::export]
pub fn ng_viewport_screen_to_graph(vp: NgViewport, point: NgPoint) -> NgPoint {
    NgPoint::new(
        (point.x - vp.offset.x) / vp.scale,
        (point.y - vp.offset.y) / vp.scale,
    )
}

#[uniffi::export]
pub fn ng_viewport_zoom(mut vp: NgViewport, factor: f64, around: NgPoint) -> NgViewport {
    let target = ng_viewport_clamp_scale(vp.scale * factor);
    if (target - vp.scale).abs() <= 1e-6 {
        return vp;
    }
    let graph_anchor = ng_viewport_screen_to_graph(vp, around);
    vp.scale = target;
    vp.offset.x = around.x - graph_anchor.x * vp.scale;
    vp.offset.y = around.y - graph_anchor.y * vp.scale;
    vp
}

#[uniffi::export]
pub fn ng_viewport_step_momentum(mut vp: NgViewport, dt: f64, damping: f64) -> NgMomentumResult {
    if dt <= 0.0 {
        return NgMomentumResult {
            viewport: vp,
            active: false,
        };
    }
    let speed = vp.velocity.x.hypot(vp.velocity.y);
    if speed < 1.0 {
        vp.velocity = NgPoint::ZERO;
        return NgMomentumResult {
            viewport: vp,
            active: false,
        };
    }
    vp.offset.x += vp.velocity.x * dt;
    vp.offset.y += vp.velocity.y * dt;
    let decay = damping.powf(dt * 60.0);
    vp.velocity.x *= decay;
    vp.velocity.y *= decay;
    let active = vp.velocity.x.hypot(vp.velocity.y) >= 1.0;
    NgMomentumResult {
        viewport: vp,
        active,
    }
}

#[uniffi::export]
pub fn ng_viewport_fit_to_view(
    mut vp: NgViewport,
    content_bounds: NgRect,
    viewport_size: NgSize,
    padding: f64,
    max_fit_scale: f64,
) -> NgViewport {
    if content_bounds.size.width <= 0.0
        || content_bounds.size.height <= 0.0
        || viewport_size.width <= padding * 2.0
        || viewport_size.height <= padding * 2.0
    {
        return vp;
    }
    let avail_w = viewport_size.width - padding * 2.0;
    let avail_h = viewport_size.height - padding * 2.0;
    let fit = (avail_w / content_bounds.size.width)
        .min(avail_h / content_bounds.size.height)
        .min(max_fit_scale);
    vp.scale = ng_viewport_clamp_scale(fit);
    let scaled_w = content_bounds.size.width * vp.scale;
    let scaled_h = content_bounds.size.height * vp.scale;
    vp.offset = NgPoint::new(
        (viewport_size.width - scaled_w) * 0.5 - content_bounds.min_x() * vp.scale,
        (viewport_size.height - scaled_h) * 0.5 - content_bounds.min_y() * vp.scale,
    );
    vp.velocity = NgPoint::ZERO;
    vp
}

#[uniffi::export]
pub fn ng_distance_to_segment(point: NgPoint, a: NgPoint, b: NgPoint) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-9 {
        return point.distance(a);
    }
    let t = (((point.x - a.x) * dx + (point.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    let proj = NgPoint::new(a.x + t * dx, a.y + t * dy);
    point.distance(proj)
}

#[uniffi::export]
pub fn ng_distance_to_polyline(point: NgPoint, polyline: Vec<NgPoint>) -> f64 {
    if polyline.len() < 2 {
        return f64::INFINITY;
    }
    let mut best = f64::INFINITY;
    for pair in polyline.windows(2) {
        best = best.min(ng_distance_to_segment(point, pair[0], pair[1]));
    }
    best
}

fn edge_polyline(doc: &NgDocument, edge: &NgEdge) -> Vec<NgPoint> {
    if edge.points.len() >= 2 {
        return edge.points.clone();
    }
    let Some(source) = doc.nodes.iter().find(|n| n.id == edge.from) else {
        return Vec::new();
    };
    let Some(target) = doc.nodes.iter().find(|n| n.id == edge.to) else {
        return Vec::new();
    };
    vec![source.output_port_position(), target.input_port_position()]
}

#[uniffi::export]
pub fn ng_document_content_bounds(doc: NgDocument) -> Option<NgRect> {
    let mut iter = doc.nodes.iter();
    let first = iter.next()?.frame;
    Some(iter.fold(first, |acc, n| acc.union(n.frame)))
}

#[uniffi::export]
pub fn ng_document_hit_test(
    doc: NgDocument,
    graph_point: NgPoint,
    interactive: bool,
    port_radius: f64,
    edge_tolerance: f64,
) -> NgHitTarget {
    if interactive {
        for node in doc.nodes.iter().rev() {
            if node.has_output_port
                && graph_point.distance(node.output_port_position()) <= port_radius
            {
                return NgHitTarget::Port {
                    node_id: node.id.clone(),
                    kind: NgPortKind::Output,
                };
            }
            if node.has_input_port
                && graph_point.distance(node.input_port_position()) <= port_radius
            {
                return NgHitTarget::Port {
                    node_id: node.id.clone(),
                    kind: NgPortKind::Input,
                };
            }
        }
    }
    for node in doc.nodes.iter().rev() {
        if node.frame.contains(graph_point, 0.0) {
            return NgHitTarget::Node {
                id: node.id.clone(),
            };
        }
    }
    for edge in doc.edges.iter().rev() {
        let pts = edge_polyline(&doc, edge);
        if pts.len() >= 2 && ng_distance_to_polyline(graph_point, pts) <= edge_tolerance {
            return NgHitTarget::Edge {
                id: edge.id.clone(),
            };
        }
    }
    NgHitTarget::None
}

#[uniffi::export]
pub fn ng_document_has_path(doc: NgDocument, start: String, goal: String) -> bool {
    let mut visited: HashSet<&str> = HashSet::new();
    visited.insert(start.as_str());
    let mut stack: Vec<&str> = vec![start.as_str()];
    while let Some(current) = stack.pop() {
        if current == goal.as_str() {
            return true;
        }
        for edge in &doc.edges {
            if edge.from == current && !visited.contains(edge.to.as_str()) {
                visited.insert(edge.to.as_str());
                stack.push(edge.to.as_str());
            }
        }
    }
    false
}

#[uniffi::export]
pub fn ng_document_can_connect(doc: NgDocument, from: String, to: String) -> bool {
    if from == to {
        return false;
    }
    let Some(a) = doc.nodes.iter().find(|n| n.id == from) else {
        return false;
    };
    let Some(b) = doc.nodes.iter().find(|n| n.id == to) else {
        return false;
    };
    if !a.has_output_port || !b.has_input_port {
        return false;
    }
    if doc.edges.iter().any(|e| e.from == from && e.to == to) {
        return false;
    }
    !ng_document_has_path(doc, to, from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_zoom_momentum_and_fit() {
        let vp = NgViewport {
            offset: NgPoint::new(10.0, 20.0),
            scale: 1.0,
            velocity: NgPoint::ZERO,
        };
        let anchor = NgPoint::new(200.0, 150.0);
        let before = ng_viewport_screen_to_graph(vp, anchor);
        let zoomed = ng_viewport_zoom(vp, 2.0, anchor);
        assert!((zoomed.scale - 2.0).abs() < 1e-6);
        let after = ng_viewport_screen_to_graph(zoomed, anchor);
        assert!((before.x - after.x).abs() < 1e-6);
        assert!((before.y - after.y).abs() < 1e-6);

        let moving = NgViewport {
            velocity: NgPoint::new(120.0, 0.0),
            ..zoomed
        };
        let res = ng_viewport_step_momentum(moving, 1.0 / 60.0, 0.90);
        assert!(res.active);
        assert!(res.viewport.velocity.x < 120.0);

        let fitted = ng_viewport_fit_to_view(
            res.viewport,
            NgRect::new(0.0, 0.0, 800.0, 400.0),
            NgSize::new(472.0, 472.0),
            36.0,
            1.15,
        );
        assert!((fitted.scale - 0.5).abs() < 1e-6);
    }

    #[test]
    fn document_hit_test_and_cycle_prevention() {
        let doc = NgDocument {
            nodes: vec![
                NgNode {
                    id: "a".into(),
                    eyebrow: None,
                    title: "A".into(),
                    subtitle: String::new(),
                    frame: NgRect::new(0.0, 0.0, 100.0, 50.0),
                    shape: NgShape::Card,
                    tone: NgTone::Neutral,
                    is_live: false,
                    is_dashed: false,
                    diff: None,
                    has_input_port: false,
                    has_output_port: true,
                    deletable: false,
                },
                NgNode {
                    id: "b".into(),
                    eyebrow: None,
                    title: "B".into(),
                    subtitle: String::new(),
                    frame: NgRect::new(200.0, 0.0, 100.0, 50.0),
                    shape: NgShape::Card,
                    tone: NgTone::Neutral,
                    is_live: false,
                    is_dashed: false,
                    diff: None,
                    has_input_port: true,
                    has_output_port: true,
                    deletable: true,
                },
                NgNode {
                    id: "c".into(),
                    eyebrow: None,
                    title: "C".into(),
                    subtitle: String::new(),
                    frame: NgRect::new(400.0, 0.0, 100.0, 50.0),
                    shape: NgShape::Card,
                    tone: NgTone::Neutral,
                    is_live: false,
                    is_dashed: false,
                    diff: None,
                    has_input_port: true,
                    has_output_port: false,
                    deletable: true,
                },
            ],
            edges: vec![NgEdge {
                id: "a->b".into(),
                from: "a".into(),
                to: "b".into(),
                label: None,
                tone: NgTone::Neutral,
                is_dashed: false,
                points: vec![],
            }],
            selected_node_id: None,
            selected_edge_id: None,
        };

        assert_eq!(
            ng_document_hit_test(doc.clone(), NgPoint::new(100.0, 25.0), true, 10.0, 8.0),
            NgHitTarget::Port {
                node_id: "a".into(),
                kind: NgPortKind::Output
            }
        );
        assert_eq!(
            ng_document_hit_test(doc.clone(), NgPoint::new(50.0, 25.0), true, 10.0, 8.0),
            NgHitTarget::Node { id: "a".into() }
        );
        assert_eq!(
            ng_document_hit_test(doc.clone(), NgPoint::new(150.0, 25.0), false, 10.0, 8.0),
            NgHitTarget::Edge { id: "a->b".into() }
        );
        assert!(ng_document_can_connect(doc.clone(), "b".into(), "c".into()));
        assert!(!ng_document_can_connect(
            doc.clone(),
            "b".into(),
            "a".into()
        ));
        assert!(!ng_document_can_connect(doc, "c".into(), "b".into()));
    }
}
