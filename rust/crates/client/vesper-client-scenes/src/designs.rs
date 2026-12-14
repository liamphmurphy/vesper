//! Portable Designs engine: schema canonicalization, embedded Inter font metrics,
//! orthogonal connector routing, auto-layout & display-list generation, tree editing,
//! hit testing, 3-way merge, proposal review, prototype navigation, inspect codegen,
//! and standalone SVG export.
//!
//! All UniFFI exports use the `Ds*` / `ds_*` prefix to avoid symbol collisions.

pub use vesper_design::{edit_export, layout, metrics, router, schema, shapes};

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde_json::{Map, Value};

use edit_export::{OpDecision, ReviewChangeKind};
use layout::{DesignLayoutEngine, DrawOp};
use router::{Box2D, Pt2D};
use schema::{
    DesignDocument, DesignMode, DesignNode, DesignPage, DesignPaint, DesignParagraph,
    DesignResolvedPaint, encode_canonical, parse_document,
};

// MARK: - UniFFI Error & Core Geometry Types

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum DsError {
    Invalid { message: String },
}

impl DsError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }
}

impl fmt::Display for DsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for DsError {}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct DsBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl From<Box2D> for DsBox {
    fn from(b: Box2D) -> Self {
        Self {
            x: b.x,
            y: b.y,
            w: b.w,
            h: b.h,
        }
    }
}

impl From<DsBox> for Box2D {
    fn from(b: DsBox) -> Self {
        Self::new(b.x, b.y, b.w, b.h)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct DsPt {
    pub x: f64,
    pub y: f64,
}

impl From<Pt2D> for DsPt {
    fn from(p: Pt2D) -> Self {
        Self { x: p.x, y: p.y }
    }
}

impl From<DsPt> for Pt2D {
    fn from(p: DsPt) -> Self {
        Self::new(p.x, p.y)
    }
}

// MARK: - Metrics Types & Exports

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct DsLineDecoMetrics {
    pub pos: f64,
    pub thick: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsFaceMetrics {
    pub advances: HashMap<u32, f64>,
    pub missing: f64,
    pub asc: f64,
    pub desc: f64,
    pub underline: DsLineDecoMetrics,
    pub strike: DsLineDecoMetrics,
}

#[uniffi::export]
pub fn ds_face_metrics(weight: i32, italic: bool) -> DsFaceMetrics {
    let f = metrics::face(weight, italic);
    DsFaceMetrics {
        advances: f.advances.clone(),
        missing: f.missing,
        asc: f.asc,
        desc: f.desc,
        underline: DsLineDecoMetrics {
            pos: f.underline.pos,
            thick: f.underline.thick,
        },
        strike: DsLineDecoMetrics {
            pos: f.strike.pos,
            thick: f.strike.thick,
        },
    }
}

#[uniffi::export]
pub fn ds_measure_text(text: String, weight: i32, italic: bool, size: f64) -> f64 {
    metrics::measure(&text, weight, italic, size)
}

// MARK: - Schema Exports

#[uniffi::export]
pub fn ds_round2(v: f64) -> f64 {
    schema::round2(v)
}

#[uniffi::export]
pub fn ds_upper_hex(s: String) -> String {
    schema::upper_hex(&s)
}

#[uniffi::export]
pub fn ds_new_id(prefix: String) -> String {
    schema::new_id(&prefix)
}

#[uniffi::export]
pub fn ds_canonicalize_document(json: String) -> Result<String, DsError> {
    let doc = parse_document(&json).map_err(DsError::invalid)?;
    encode_canonical(&doc).map_err(DsError::invalid)
}

// MARK: - Connector Router Exports

#[uniffi::export]
pub fn ds_anchor_point(b: DsBox, anchor: String) -> DsPt {
    router::anchor_point(b.into(), &anchor).into()
}

#[uniffi::export]
pub fn ds_auto_anchor(from: DsBox, to: DsBox) -> String {
    router::auto_anchor(from.into(), to.into()).to_string()
}

#[uniffi::export]
pub fn ds_simplify_points(pts: Vec<DsPt>) -> Vec<DsPt> {
    let raw: Vec<Pt2D> = pts.into_iter().map(Into::into).collect();
    router::simplify(&raw).into_iter().map(Into::into).collect()
}

#[uniffi::export]
pub fn ds_simple_route(fb: DsBox, fa: String, tb: DsBox, ta: String) -> Vec<DsPt> {
    router::simple_route(fb.into(), &fa, tb.into(), &ta)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export(default(obstacles = []))]
pub fn ds_route_orthogonal(
    fb: DsBox,
    fa: String,
    tb: DsBox,
    ta: String,
    obstacles: Vec<DsBox>,
) -> Vec<DsPt> {
    let obs: Vec<Box2D> = obstacles.into_iter().map(Into::into).collect();
    router::route_orthogonal(fb.into(), &fa, tb.into(), &ta, &obs)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn ds_clip_end(end: DsPt, prev: DsPt, b: DsBox, outline: String) -> DsPt {
    router::clip_end(end.into(), prev.into(), b.into(), &outline).into()
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export(default(from_outline = "box", to_outline = "box", straight = false, stored_points = None, obstacles = []))]
pub fn ds_connector_path(
    fb: DsBox,
    tb: DsBox,
    from_anchor: Option<String>,
    to_anchor: Option<String>,
    from_outline: String,
    to_outline: String,
    straight: bool,
    stored_points: Option<Vec<DsPt>>,
    obstacles: Vec<DsBox>,
) -> Vec<DsPt> {
    let stored: Option<Vec<Pt2D>> = stored_points.map(|v| v.into_iter().map(Into::into).collect());
    let obs: Vec<Box2D> = obstacles.into_iter().map(Into::into).collect();
    router::connector_path(
        fb.into(),
        tb.into(),
        from_anchor.as_deref(),
        to_anchor.as_deref(),
        &from_outline,
        &to_outline,
        straight,
        stored.as_deref(),
        &obs,
    )
    .into_iter()
    .map(Into::into)
    .collect()
}

// MARK: - Display List & Layout Types & Exports

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum DsResolvedPaint {
    Color {
        hex: String,
    },
    Gradient {
        angle: f64,
        start: String,
        end: String,
    },
}

impl From<DesignResolvedPaint> for DsResolvedPaint {
    fn from(p: DesignResolvedPaint) -> Self {
        match p {
            DesignResolvedPaint::Color(hex) => Self::Color { hex },
            DesignResolvedPaint::Gradient { angle, start, end } => {
                Self::Gradient { angle, start, end }
            }
        }
    }
}

impl From<DsResolvedPaint> for DesignResolvedPaint {
    fn from(p: DsResolvedPaint) -> Self {
        match p {
            DsResolvedPaint::Color { hex } => Self::Color(hex),
            DsResolvedPaint::Gradient { angle, start, end } => Self::Gradient { angle, start, end },
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum DsDrawOp {
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        fill: Option<DsResolvedPaint>,
        stroke: Option<String>,
        sw: f64,
        dash: Vec<f64>,
        opacity: f64,
        el: String,
    },
    Ellipse {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        fill: Option<DsResolvedPaint>,
        stroke: Option<String>,
        sw: f64,
        dash: Vec<f64>,
        opacity: f64,
        el: String,
    },
    Path {
        d: String,
        box_rect: DsBox,
        fill: Option<DsResolvedPaint>,
        stroke: Option<String>,
        sw: f64,
        dash: Vec<f64>,
        cap: Option<String>,
        join: Option<String>,
        opacity: f64,
        el: String,
    },
    Polyline {
        points: Vec<DsPt>,
        stroke: String,
        sw: f64,
        dash: Vec<f64>,
        join: Option<String>,
        opacity: f64,
        el: String,
    },
    Image {
        asset: String,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        src: DsBox,
        iw: i32,
        ih: i32,
        alt: String,
        opacity: f64,
        el: String,
    },
    Text {
        x: f64,
        y: f64,
        text: String,
        weight: i32,
        italic: bool,
        size: f64,
        fill: String,
        opacity: f64,
        el: String,
    },
    Clip {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
    },
    Unclip,
    Rotate {
        deg: f64,
        cx: f64,
        cy: f64,
    },
    Unrotate,
}

impl From<DrawOp> for DsDrawOp {
    fn from(op: DrawOp) -> Self {
        match op {
            DrawOp::Rect {
                x,
                y,
                w,
                h,
                r,
                fill,
                stroke,
                sw,
                dash,
                opacity,
                el,
            } => Self::Rect {
                x,
                y,
                w,
                h,
                r,
                fill: fill.map(Into::into),
                stroke,
                sw,
                dash,
                opacity,
                el,
            },
            DrawOp::Ellipse {
                x,
                y,
                w,
                h,
                fill,
                stroke,
                sw,
                dash,
                opacity,
                el,
            } => Self::Ellipse {
                x,
                y,
                w,
                h,
                fill: fill.map(Into::into),
                stroke,
                sw,
                dash,
                opacity,
                el,
            },
            DrawOp::Path {
                d,
                box_,
                fill,
                stroke,
                sw,
                dash,
                cap,
                join,
                opacity,
                el,
            } => Self::Path {
                d,
                box_rect: box_.into(),
                fill: fill.map(Into::into),
                stroke,
                sw,
                dash,
                cap,
                join,
                opacity,
                el,
            },
            DrawOp::Polyline {
                points,
                stroke,
                sw,
                dash,
                join,
                opacity,
                el,
            } => Self::Polyline {
                points: points.into_iter().map(Into::into).collect(),
                stroke,
                sw,
                dash,
                join,
                opacity,
                el,
            },
            DrawOp::Image {
                asset,
                x,
                y,
                w,
                h,
                r,
                src,
                iw,
                ih,
                alt,
                opacity,
                el,
            } => Self::Image {
                asset,
                x,
                y,
                w,
                h,
                r,
                src: src.into(),
                iw,
                ih,
                alt,
                opacity,
                el,
            },
            DrawOp::Text {
                x,
                y,
                text,
                weight,
                italic,
                size,
                fill,
                opacity,
                el,
            } => Self::Text {
                x,
                y,
                text,
                weight,
                italic,
                size,
                fill,
                opacity,
                el,
            },
            DrawOp::Clip { x, y, w, h, r } => Self::Clip { x, y, w, h, r },
            DrawOp::Unclip => Self::Unclip,
            DrawOp::Rotate { deg, cx, cy } => Self::Rotate { deg, cx, cy },
            DrawOp::Unrotate => Self::Unrotate,
        }
    }
}

impl From<DsDrawOp> for DrawOp {
    fn from(op: DsDrawOp) -> Self {
        match op {
            DsDrawOp::Rect {
                x,
                y,
                w,
                h,
                r,
                fill,
                stroke,
                sw,
                dash,
                opacity,
                el,
            } => Self::Rect {
                x,
                y,
                w,
                h,
                r,
                fill: fill.map(Into::into),
                stroke,
                sw,
                dash,
                opacity,
                el,
            },
            DsDrawOp::Ellipse {
                x,
                y,
                w,
                h,
                fill,
                stroke,
                sw,
                dash,
                opacity,
                el,
            } => Self::Ellipse {
                x,
                y,
                w,
                h,
                fill: fill.map(Into::into),
                stroke,
                sw,
                dash,
                opacity,
                el,
            },
            DsDrawOp::Path {
                d,
                box_rect,
                fill,
                stroke,
                sw,
                dash,
                cap,
                join,
                opacity,
                el,
            } => Self::Path {
                d,
                box_: box_rect.into(),
                fill: fill.map(Into::into),
                stroke,
                sw,
                dash,
                cap,
                join,
                opacity,
                el,
            },
            DsDrawOp::Polyline {
                points,
                stroke,
                sw,
                dash,
                join,
                opacity,
                el,
            } => Self::Polyline {
                points: points.into_iter().map(Into::into).collect(),
                stroke,
                sw,
                dash,
                join,
                opacity,
                el,
            },
            DsDrawOp::Image {
                asset,
                x,
                y,
                w,
                h,
                r,
                src,
                iw,
                ih,
                alt,
                opacity,
                el,
            } => Self::Image {
                asset,
                x,
                y,
                w,
                h,
                r,
                src: src.into(),
                iw,
                ih,
                alt,
                opacity,
                el,
            },
            DsDrawOp::Text {
                x,
                y,
                text,
                weight,
                italic,
                size,
                fill,
                opacity,
                el,
            } => Self::Text {
                x,
                y,
                text,
                weight,
                italic,
                size,
                fill,
                opacity,
                el,
            },
            DsDrawOp::Clip { x, y, w, h, r } => Self::Clip { x, y, w, h, r },
            DsDrawOp::Unclip => Self::Unclip,
            DsDrawOp::Rotate { deg, cx, cy } => Self::Rotate { deg, cx, cy },
            DsDrawOp::Unrotate => Self::Unrotate,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsLaidNode {
    pub id: String,
    pub box_rect: DsBox,
    pub render_bounds: DsBox,
    pub ops: Vec<DsDrawOp>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsLaidPage {
    pub nodes: Vec<DsLaidNode>,
    pub connectors: Vec<DsDrawOp>,
    pub box_rect: DsBox,
    pub background: Option<String>,
    pub boxes: HashMap<String, DsBox>,
    pub rotations: HashMap<String, f64>,
    pub local: HashMap<String, DsBox>,
    pub overflow: Vec<String>,
}

fn parse_mode(mode: &str) -> DesignMode {
    if mode == "light" {
        DesignMode::Light
    } else {
        DesignMode::Dark
    }
}

#[uniffi::export]
pub fn ds_layout_page(design_json: String, page_json: String) -> Result<DsLaidPage, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let page: DesignPage =
        serde_json::from_str(&page_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let mut engine = DesignLayoutEngine::new(&doc);
    let laid = engine.layout_page(&page);
    Ok(DsLaidPage {
        nodes: laid
            .nodes
            .into_iter()
            .map(|n| DsLaidNode {
                id: n.id,
                box_rect: n.box_.into(),
                render_bounds: n.render_bounds.into(),
                ops: n.ops.into_iter().map(Into::into).collect(),
            })
            .collect(),
        connectors: laid.connectors.into_iter().map(Into::into).collect(),
        box_rect: laid.box_.into(),
        background: laid.background,
        boxes: laid.boxes.into_iter().map(|(k, v)| (k, v.into())).collect(),
        rotations: laid.rotations.into_iter().collect(),
        local: laid.local.into_iter().map(|(k, v)| (k, v.into())).collect(),
        overflow: laid.overflow.into_iter().collect(),
    })
}

#[uniffi::export]
pub fn ds_settle_document(design_json: String) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let settled = DesignLayoutEngine::settle(&doc);
    encode_canonical(&settled).map_err(DsError::invalid)
}

#[uniffi::export]
pub fn ds_constrain_node(
    node_json: String,
    ow: f64,
    oh: f64,
    nw: f64,
    nh: f64,
) -> Result<String, DsError> {
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let out = layout::constrain(&node, ow, oh, nw, nh);
    serde_json::to_string(&out).map_err(|e| DsError::invalid(e.to_string()))
}

#[uniffi::export]
pub fn ds_dash_lengths(dash: Option<String>, sw: f64) -> Vec<f64> {
    layout::dash_lengths(dash.as_deref(), sw)
}

#[uniffi::export]
pub fn ds_resolve_color(
    design_json: String,
    color: Option<String>,
    mode: String,
) -> Option<String> {
    let doc = parse_document(&design_json).ok()?;
    let engine = DesignLayoutEngine::new(&doc);
    engine.resolve_color(color.as_deref(), parse_mode(&mode))
}

#[uniffi::export]
pub fn ds_resolve_paint(
    design_json: String,
    paint_json: Option<String>,
    mode: String,
) -> Option<DsResolvedPaint> {
    let doc = parse_document(&design_json).ok()?;
    let paint: DesignPaint = serde_json::from_str(&paint_json?).ok()?;
    let engine = DesignLayoutEngine::new(&doc);
    engine
        .resolve_paint(Some(&paint), parse_mode(&mode))
        .map(Into::into)
}

#[uniffi::export]
pub fn ds_expand_node(design_json: String, node_json: String) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let engine = DesignLayoutEngine::new(&doc);
    let expanded = engine.expand(&node);
    serde_json::to_string(&expanded).map_err(|e| DsError::invalid(e.to_string()))
}

#[uniffi::export]
pub fn ds_hug_w(design_json: String, node_json: String) -> Result<f64, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let engine = DesignLayoutEngine::new(&doc);
    Ok(engine.hug_w(&node))
}

#[uniffi::export]
pub fn ds_width_of(design_json: String, node_json: String) -> Result<f64, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let engine = DesignLayoutEngine::new(&doc);
    Ok(engine.width_of(&node))
}

#[uniffi::export]
pub fn ds_hug_h(design_json: String, node_json: String, w: f64) -> Result<f64, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let engine = DesignLayoutEngine::new(&doc);
    Ok(engine.hug_h(&node, w))
}

#[uniffi::export]
pub fn ds_height_of(design_json: String, node_json: String, w: f64) -> Result<f64, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let engine = DesignLayoutEngine::new(&doc);
    Ok(engine.height_of(&node, w))
}

#[uniffi::export]
pub fn ds_op_bounds(op: DsDrawOp) -> Option<DsBox> {
    let raw: DrawOp = op.into();
    layout::op_bounds(&raw).map(Into::into)
}

#[uniffi::export]
pub fn ds_render_bounds(ops: Vec<DsDrawOp>, fallback: DsBox) -> DsBox {
    let raw: Vec<DrawOp> = ops.into_iter().map(Into::into).collect();
    layout::render_bounds(&raw, fallback.into()).into()
}

// MARK: - Edit, Hit-Test, Merge, Review, Prototype, Inspect & Export Types & Exports

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsDevicePreset {
    pub id: String,
    pub label: String,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsFoundNode {
    pub node_json: String,
    pub parent_id: Option<String>,
    pub page_id: String,
    pub index: i32,
    pub depth: i32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsMutatedIds {
    pub design_json: String,
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsMutatedId {
    pub design_json: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DsReviewChange {
    pub id: i32,
    pub kind: String,
    pub title: String,
    pub why: String,
    pub target: Option<String>,
    pub page: Option<String>,
    pub box_rect: Option<DsBox>,
    pub needs: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DsOpDecision {
    pub state: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DsPrototypeScreen {
    pub id: String,
    pub name: String,
    pub page_id: String,
    pub page_name: String,
}

#[uniffi::export]
pub fn ds_device_presets() -> Vec<DsDevicePreset> {
    edit_export::device_presets()
        .into_iter()
        .map(|p| DsDevicePreset {
            id: p.id,
            label: p.label,
            w: p.w,
            h: p.h,
        })
        .collect()
}

#[uniffi::export]
pub fn ds_find_node(design_json: String, id: String) -> Option<DsFoundNode> {
    let doc = parse_document(&design_json).ok()?;
    let found = edit_export::find_node(&doc, &id)?;
    let node_json = serde_json::to_string(&found.node).ok()?;
    Some(DsFoundNode {
        node_json,
        parent_id: found.parent_id,
        page_id: found.page_id,
        index: found.index as i32,
        depth: found.depth as i32,
    })
}

#[uniffi::export]
pub fn ds_ancestors(design_json: String, id: String) -> Vec<String> {
    let Ok(doc) = parse_document(&design_json) else {
        return Vec::new();
    };
    edit_export::ancestors(&doc, &id)
        .into_iter()
        .filter_map(|n| serde_json::to_string(&n).ok())
        .collect()
}

#[uniffi::export]
pub fn ds_remove_nodes(design_json: String, ids: Vec<String>) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let id_set: HashSet<String> = ids.into_iter().collect();
    let out = edit_export::remove_nodes(&doc, &id_set);
    encode_canonical(&out).map_err(DsError::invalid)
}

#[uniffi::export]
pub fn ds_insert_nodes(
    design_json: String,
    parent: String,
    nodes_json: String,
    index: Option<i32>,
) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let nodes: Vec<DesignNode> =
        serde_json::from_str(&nodes_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let idx = index.map(|i| i.max(0) as usize);
    let out = edit_export::insert_nodes(&doc, &parent, &nodes, idx);
    encode_canonical(&out).map_err(DsError::invalid)
}

#[uniffi::export]
pub fn ds_clone_fresh(node_json: String) -> Result<String, DsError> {
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let cloned = edit_export::clone_fresh(&node);
    serde_json::to_string(&cloned).map_err(|e| DsError::invalid(e.to_string()))
}

#[uniffi::export]
pub fn ds_duplicate_nodes(
    design_json: String,
    ids: Vec<String>,
    offset: f64,
) -> Result<DsMutatedIds, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let (out, made) = edit_export::duplicate_nodes(&doc, &ids, offset);
    Ok(DsMutatedIds {
        design_json: encode_canonical(&out).map_err(DsError::invalid)?,
        ids: made,
    })
}

#[uniffi::export]
pub fn ds_reorder_nodes(
    design_json: String,
    ids: Vec<String>,
    op: String,
) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let id_set: HashSet<String> = ids.into_iter().collect();
    let out = edit_export::reorder_nodes(&doc, &id_set, &op);
    encode_canonical(&out).map_err(DsError::invalid)
}

#[uniffi::export]
pub fn ds_resize_node(node_json: String, to: DsBox) -> Result<String, DsError> {
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let out = edit_export::resize_node(&node, to.into());
    serde_json::to_string(&out).map_err(|e| DsError::invalid(e.to_string()))
}

#[uniffi::export]
pub fn ds_group_nodes(design_json: String, ids: Vec<String>) -> Option<DsMutatedId> {
    let doc = parse_document(&design_json).ok()?;
    let (out, gid) = edit_export::group_nodes(&doc, &ids)?;
    Some(DsMutatedId {
        design_json: encode_canonical(&out).ok()?,
        id: gid,
    })
}

#[uniffi::export]
pub fn ds_ungroup_nodes(design_json: String, ids: Vec<String>) -> Result<DsMutatedIds, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let (out, freed) = edit_export::ungroup_nodes(&doc, &ids);
    Ok(DsMutatedIds {
        design_json: encode_canonical(&out).map_err(DsError::invalid)?,
        ids: freed,
    })
}

#[uniffi::export]
pub fn ds_connect_nodes(design_json: String, from: String, to: String) -> Option<DsMutatedId> {
    let doc = parse_document(&design_json).ok()?;
    let (out, cid) = edit_export::connect_nodes(&doc, &from, &to)?;
    Some(DsMutatedId {
        design_json: encode_canonical(&out).ok()?,
        id: cid,
    })
}

#[uniffi::export]
pub fn ds_path_from_points(points: Vec<DsPt>, closed: bool, name: String) -> Option<String> {
    let raw: Vec<Pt2D> = points.into_iter().map(Into::into).collect();
    let node = edit_export::path_from_points(&raw, closed, &name)?;
    serde_json::to_string(&node).ok()
}

#[uniffi::export]
pub fn ds_plain_text(paragraphs_json: String) -> String {
    let Ok(ps) = serde_json::from_str::<Vec<DesignParagraph>>(&paragraphs_json) else {
        return String::new();
    };
    edit_export::plain_text(&ps)
}

#[uniffi::export]
pub fn ds_with_plain_text(paragraphs_json: String, text: String) -> Result<String, DsError> {
    let ps: Vec<DesignParagraph> =
        serde_json::from_str(&paragraphs_json).map_err(|e| DsError::invalid(e.to_string()))?;
    let out = edit_export::with_plain_text(&ps, &text);
    serde_json::to_string(&out).map_err(|e| DsError::invalid(e.to_string()))
}

#[uniffi::export]
pub fn ds_label_of(node_json: String) -> String {
    let Ok(node) = serde_json::from_str::<DesignNode>(&node_json) else {
        return String::new();
    };
    edit_export::label_of(&node)
}

#[uniffi::export]
pub fn ds_hit_path(
    page_json: String,
    boxes: HashMap<String, DsBox>,
    x: f64,
    y: f64,
    slop: f64,
) -> Vec<String> {
    let Ok(page) = serde_json::from_str::<DesignPage>(&page_json) else {
        return Vec::new();
    };
    let raw_boxes: HashMap<String, Box2D> = boxes.into_iter().map(|(k, v)| (k, v.into())).collect();
    edit_export::hit_path(&page, &raw_boxes, x, y, slop)
        .into_iter()
        .filter_map(|n| serde_json::to_string(&n).ok())
        .collect()
}

#[uniffi::export]
pub fn ds_merge_designs(
    base_json: String,
    mine_json: String,
    theirs_json: String,
) -> Option<String> {
    let base: DesignDocument = parse_document(&base_json).ok()?;
    let mine: DesignDocument = parse_document(&mine_json).ok()?;
    let theirs: DesignDocument = parse_document(&theirs_json).ok()?;
    let merged = edit_export::merge_designs(&base, &mine, &theirs)?;
    encode_canonical(&merged).ok()
}

fn parse_ops_json(ops_json: &str) -> Result<Vec<Map<String, Value>>, DsError> {
    serde_json::from_str(ops_json).map_err(|e| DsError::invalid(e.to_string()))
}

#[uniffi::export]
pub fn ds_review_creates(op_json: String) -> Vec<String> {
    let Ok(op) = serde_json::from_str::<Map<String, Value>>(&op_json) else {
        return Vec::new();
    };
    edit_export::review_creates(&op)
}

#[uniffi::export]
pub fn ds_review_dependencies(ops_json: String) -> Vec<Vec<i32>> {
    let Ok(ops) = parse_ops_json(&ops_json) else {
        return Vec::new();
    };
    edit_export::review_dependencies(&ops)
        .into_iter()
        .map(|row| row.into_iter().map(|i| i as i32).collect())
        .collect()
}

#[uniffi::export]
pub fn ds_review_decide(
    deps: Vec<Vec<i32>>,
    decisions: HashMap<i32, DsOpDecision>,
    index: i32,
    state: String,
    reason: Option<String>,
) -> HashMap<i32, DsOpDecision> {
    let raw_deps: Vec<Vec<usize>> = deps
        .into_iter()
        .map(|row| {
            row.into_iter()
                .filter_map(|i| usize::try_from(i).ok())
                .collect()
        })
        .collect();
    let raw_dec: BTreeMap<usize, OpDecision> = decisions
        .into_iter()
        .filter_map(|(k, v)| {
            usize::try_from(k).ok().map(|uk| {
                (
                    uk,
                    OpDecision {
                        state: v.state,
                        reason: v.reason,
                    },
                )
            })
        })
        .collect();
    let idx = index.max(0) as usize;
    edit_export::review_decide(&raw_deps, &raw_dec, idx, &state, reason.as_deref())
        .into_iter()
        .map(|(k, v)| {
            (
                k as i32,
                DsOpDecision {
                    state: v.state,
                    reason: v.reason,
                },
            )
        })
        .collect()
}

#[uniffi::export]
pub fn ds_review_apply_ops(
    design_json: String,
    ops_json: String,
    keep_indices: Option<Vec<i32>>,
) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let ops = parse_ops_json(&ops_json)?;
    let keep: Option<HashSet<usize>> = keep_indices.map(|v| {
        v.into_iter()
            .filter_map(|i| usize::try_from(i).ok())
            .collect()
    });
    let out = edit_export::review_apply_ops(&doc, &ops, keep.as_ref());
    encode_canonical(&out).map_err(DsError::invalid)
}

#[uniffi::export]
pub fn ds_review_classify(
    before_json: String,
    ops_json: String,
    deps: Option<Vec<Vec<i32>>>,
) -> Result<Vec<DsReviewChange>, DsError> {
    let before = parse_document(&before_json).map_err(DsError::invalid)?;
    let ops = parse_ops_json(&ops_json)?;
    let raw_deps: Option<Vec<Vec<usize>>> = deps.map(|d| {
        d.into_iter()
            .map(|row| {
                row.into_iter()
                    .filter_map(|i| usize::try_from(i).ok())
                    .collect()
            })
            .collect()
    });
    let changes = edit_export::review_classify(&before, &ops, raw_deps.as_deref());
    Ok(changes
        .into_iter()
        .map(|c| DsReviewChange {
            id: c.id as i32,
            kind: match c.kind {
                ReviewChangeKind::Added => "added".to_string(),
                ReviewChangeKind::Changed => "changed".to_string(),
                ReviewChangeKind::Removed => "removed".to_string(),
            },
            title: c.title,
            why: c.why,
            target: c.target,
            page: c.page,
            box_rect: c.box_.map(Into::into),
            needs: c.needs.into_iter().map(|i| i as i32).collect(),
        })
        .collect())
}

#[uniffi::export]
pub fn ds_prototype_screens(design_json: String) -> Vec<DsPrototypeScreen> {
    let Ok(doc) = parse_document(&design_json) else {
        return Vec::new();
    };
    edit_export::prototype_screens(&doc)
        .into_iter()
        .map(|s| DsPrototypeScreen {
            id: s.id,
            name: s.name,
            page_id: s.page_id,
            page_name: s.page_name,
        })
        .collect()
}

#[uniffi::export]
pub fn ds_prototype_screen_of(design_json: String, node_id: String) -> Option<String> {
    let doc = parse_document(&design_json).ok()?;
    let n = edit_export::prototype_screen_of(&doc, &node_id)?;
    serde_json::to_string(&n).ok()
}

#[uniffi::export]
pub fn ds_prototype_start_screen(
    design_json: String,
    wanted: Option<String>,
    page_id: Option<String>,
) -> Option<DsPrototypeScreen> {
    let doc = parse_document(&design_json).ok()?;
    let s = edit_export::prototype_start_screen(&doc, wanted.as_deref(), page_id.as_deref())?;
    Some(DsPrototypeScreen {
        id: s.id,
        name: s.name,
        page_id: s.page_id,
        page_name: s.page_name,
    })
}

#[uniffi::export]
pub fn ds_prototype_hotspots_of(design_json: String, frame_id: String) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let links = edit_export::prototype_hotspots_of(&doc, &frame_id);
    serde_json::to_string(&links).map_err(|e| DsError::invalid(e.to_string()))
}

#[uniffi::export]
pub fn ds_prototype_add_link(design_json: String, from: String) -> Option<DsMutatedId> {
    let doc = parse_document(&design_json).ok()?;
    let (out, id) = edit_export::prototype_add_link(&doc, &from)?;
    Some(DsMutatedId {
        design_json: encode_canonical(&out).ok()?,
        id,
    })
}

#[uniffi::export]
pub fn ds_inspect_generate_code(
    design_json: String,
    node_json: String,
    b: DsBox,
    target: String,
) -> Result<String, DsError> {
    let doc = parse_document(&design_json).map_err(DsError::invalid)?;
    let node: DesignNode =
        serde_json::from_str(&node_json).map_err(|e| DsError::invalid(e.to_string()))?;
    Ok(edit_export::generate_inspect_code(
        &doc,
        &node,
        b.into(),
        &target,
    ))
}

#[uniffi::export]
pub fn ds_export_svg(b: DsBox, ops: Vec<DsDrawOp>, background: Option<String>) -> String {
    let raw: Vec<DrawOp> = ops.into_iter().map(Into::into).collect();
    edit_export::export_svg(b.into(), &raw, background.as_deref())
}
