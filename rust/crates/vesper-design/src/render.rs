//! In-process design PNG rasterizer (`resvg`) and worker operations.
//!
//! Exact Rust port of `design-worker/lib/designs/worker.ts` (render, layout
//! boxes, inspect, and Mermaid/SVG import).

use std::collections::HashMap;
use std::path::Path;

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, FontdbResolver, Options, Resolvers, ShapeRendering, TextRendering, Tree};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::layout::DesignLayoutEngine;
use crate::router::Box2D;
use crate::schema::{DesignNode, encode_canonical, new_id, parse_document, round2};
use crate::svg::{SvgOptions, to_svg};

pub const MAX_EDGE: u32 = 4096;
pub const IMPORT_GAP: f64 = 160.0;

#[derive(Debug, Clone, thiserror::Error)]
pub enum RenderError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    RenderFailed(String),
}

const EMBEDDED_FONTS: &[(&str, &[u8])] = &[
    (
        "Inter-Regular.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-Regular.ttf"),
    ),
    (
        "Inter-Italic.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-Italic.ttf"),
    ),
    (
        "Inter-Medium.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-Medium.ttf"),
    ),
    (
        "Inter-MediumItalic.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-MediumItalic.ttf"),
    ),
    (
        "Inter-SemiBold.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-SemiBold.ttf"),
    ),
    (
        "Inter-SemiBoldItalic.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-SemiBoldItalic.ttf"),
    ),
    (
        "Inter-Bold.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-Bold.ttf"),
    ),
    (
        "Inter-BoldItalic.ttf",
        include_bytes!("../../../../assets/fonts/designs/Inter-BoldItalic.ttf"),
    ),
];

fn build_embedded_fontdb() -> usvg::fontdb::Database {
    let mut db = usvg::fontdb::Database::new();
    for &(_name, bytes) in EMBEDDED_FONTS {
        db.load_font_data(bytes.to_vec());
    }
    db.set_sans_serif_family("Inter");
    db
}

fn build_dir_fontdb(dir: &Path) -> usvg::fontdb::Database {
    let mut db = usvg::fontdb::Database::new();
    for &(name, bytes) in EMBEDDED_FONTS {
        let path = dir.join(name);
        if let Ok(file_bytes) = std::fs::read(&path) {
            db.load_font_data(file_bytes);
        } else {
            db.load_font_data(bytes.to_vec());
        }
    }
    db.set_sans_serif_family("Inter");
    db
}

thread_local! {
    static DEFAULT_FONT_RESOLVER: FontdbResolver = FontdbResolver::new(build_embedded_fontdb);
}

fn parse_svg_tree(svg: &str, opts: &Options, font_dir: Option<&Path>) -> Result<Tree, RenderError> {
    if let Some(dir) = font_dir
        && dir.is_dir()
    {
        let dir_owned = dir.to_path_buf();
        let resolver = FontdbResolver::new(move || build_dir_fontdb(&dir_owned));
        let resolvers = Resolvers {
            font: &resolver,
            ..Resolvers::default()
        };
        return Tree::from_str(svg, opts, &resolvers)
            .map_err(|e| RenderError::RenderFailed(format!("parse svg: {e}")));
    }

    DEFAULT_FONT_RESOLVER.with(|resolver| {
        let resolvers = Resolvers {
            font: resolver,
            ..Resolvers::default()
        };
        Tree::from_str(svg, opts, &resolvers)
            .map_err(|e| RenderError::RenderFailed(format!("parse svg: {e}")))
    })
}

fn is_valid_asset_uri(s: &str) -> bool {
    let rest = s
        .strip_prefix("data:image/png;base64,")
        .or_else(|| s.strip_prefix("data:image/jpeg;base64,"));
    let Some(b64) = rest else {
        return false;
    };
    let trimmed = b64.trim_end_matches('=');
    !trimmed.is_empty()
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn validate_opt_id<'a>(
    v: Option<&'a str>,
    prefix: &str,
    name: &str,
) -> Result<Option<&'a str>, RenderError> {
    match v {
        None => Ok(None),
        Some(s) if s.starts_with(prefix) => Ok(Some(s)),
        Some(_) => Err(RenderError::BadRequest(format!(
            "{name}: must be an id starting with {prefix}"
        ))),
    }
}

fn contains_node(nodes: &[DesignNode], target_id: &str) -> bool {
    for n in nodes {
        if n.id == target_id {
            return true;
        }
        if let Some(ref kids) = n.children
            && contains_node(kids, target_id)
        {
            return true;
        }
    }
    false
}

fn walk_nodes(nodes: &[DesignNode], f: &mut impl FnMut(&DesignNode)) {
    for n in nodes {
        f(n);
        if let Some(ref kids) = n.children {
            walk_nodes(kids, f);
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenderInput {
    pub body: String,
    pub node: Option<String>,
    pub page: Option<String>,
    pub scale: f64,
    pub assets: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct RenderOutput {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Renders a design page or node to a PNG via `resvg`.
pub fn render_png(
    input: &RenderInput,
    font_dir: Option<&Path>,
) -> Result<RenderOutput, RenderError> {
    let node_id = validate_opt_id(input.node.as_deref(), "n_", "node")?;
    let page_id = validate_opt_id(input.page.as_deref(), "p_", "page")?;
    if node_id.is_some() && page_id.is_some() {
        return Err(RenderError::BadRequest(
            "give node or page, not both".to_string(),
        ));
    }

    let scale = if input.scale == 0.0 { 1.0 } else { input.scale };
    if !scale.is_finite() || !(1.0..=3.0).contains(&scale) {
        return Err(RenderError::BadRequest(
            "scale: must be a number from 1 to 3".to_string(),
        ));
    }

    for (k, v) in &input.assets {
        if !is_valid_asset_uri(v) {
            return Err(RenderError::BadRequest(format!(
                "assets.{k}: must be a base64 PNG or JPEG data URI"
            )));
        }
    }

    let design = parse_document(&input.body).map_err(RenderError::BadRequest)?;

    let page = if let Some(nid) = node_id {
        design
            .pages
            .iter()
            .find(|p| contains_node(&p.children, nid))
            .ok_or_else(|| RenderError::BadRequest(format!("node: {nid} isn't in the design")))?
    } else if let Some(pid) = page_id {
        design
            .pages
            .iter()
            .find(|p| p.id == pid)
            .ok_or_else(|| RenderError::BadRequest(format!("page: {pid} isn't in the design")))?
    } else {
        design
            .pages
            .first()
            .ok_or_else(|| RenderError::BadRequest("the design has no pages".to_string()))?
    };

    let mut engine = DesignLayoutEngine::new(&design);
    let laid = engine.layout_page(page);

    let (box_, ops) = if let Some(nid) = node_id {
        // A nested node is drawn as its region of the top-level node it sits in.
        let top = page
            .children
            .iter()
            .find(|t| t.id == nid || t.children.as_deref().is_some_and(|c| contains_node(c, nid)))
            .ok_or_else(|| RenderError::BadRequest(format!("node: {nid} isn't drawn")))?;
        let lt = laid
            .nodes
            .iter()
            .find(|n| n.id == top.id)
            .ok_or_else(|| RenderError::BadRequest(format!("node: {nid} isn't drawn")))?;
        let b = if top.id == nid {
            Some(lt.box_)
        } else {
            laid.boxes.get(nid).copied()
        };
        let b = b.ok_or_else(|| RenderError::BadRequest(format!("node: {nid} isn't drawn")))?;
        (b, lt.ops.clone())
    } else {
        (laid.box_, laid.all_ops())
    };

    if !(box_.w > 0.0 && box_.h > 0.0) {
        return Err(RenderError::BadRequest(match node_id {
            Some(nid) => format!("node: {nid} has no size"),
            None => "the page is empty".to_string(),
        }));
    }

    let width = (box_.w * scale).round().max(1.0) as u32;
    let height = (box_.h * scale).round().max(1.0) as u32;
    if width.max(height) > MAX_EDGE {
        return Err(RenderError::BadRequest(format!(
            "the image would be {width}×{height} px; the longest edge is at most {MAX_EDGE}"
        )));
    }

    let svg = to_svg(
        &ops,
        &SvgOptions {
            box_,
            background: laid.background.as_deref(),
            assets: &input.assets,
            scale: 1.0,
            css: None,
            uid: "",
        },
    );

    let usvg_opts = Options {
        font_family: "Inter".to_string(),
        shape_rendering: ShapeRendering::GeometricPrecision,
        text_rendering: TextRendering::GeometricPrecision,
        ..Options::default()
    };
    let tree = parse_svg_tree(&svg, &usvg_opts, font_dir)?;

    let mut pixmap = Pixmap::new(width, height).ok_or_else(|| {
        RenderError::RenderFailed(format!("failed to allocate pixmap {width}×{height}"))
    })?;
    let tree_size = tree.size();
    let sx = if tree_size.width() > 0.0 {
        width as f32 / tree_size.width()
    } else {
        1.0
    };
    let sy = if tree_size.height() > 0.0 {
        height as f32 / tree_size.height()
    } else {
        1.0
    };
    let transform = Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let png = pixmap
        .encode_png()
        .map_err(|e| RenderError::RenderFailed(format!("encode png: {e}")))?;
    Ok(RenderOutput { png, width, height })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaidPageBoxes {
    pub id: String,
    pub boxes: HashMap<String, Box2D>,
}

/// Computes settled absolute bounding boxes for every stored node on one or all pages.
pub fn layout_boxes(body: &str, page_id: Option<&str>) -> Result<Vec<LaidPageBoxes>, RenderError> {
    let page_id = validate_opt_id(page_id, "p_", "page")?;
    let design = parse_document(body).map_err(RenderError::BadRequest)?;
    let mut engine = DesignLayoutEngine::new(&design);

    let pages: Vec<_> = match page_id {
        Some(pid) => {
            let matched: Vec<_> = design.pages.iter().filter(|p| p.id == pid).collect();
            if matched.is_empty() {
                return Err(RenderError::BadRequest(format!(
                    "page: {pid} isn't in the design"
                )));
            }
            matched
        }
        None => design.pages.iter().collect(),
    };

    let mut out = Vec::with_capacity(pages.len());
    for p in pages {
        let laid = engine.layout_page(p);
        let mut boxes = HashMap::new();
        walk_nodes(&p.children, &mut |n| {
            if let Some(&b) = laid.boxes.get(&n.id) {
                boxes.insert(
                    n.id.clone(),
                    Box2D::new(round2(b.x), round2(b.y), round2(b.w), round2(b.h)),
                );
            }
        });
        out.push(LaidPageBoxes {
            id: p.id.clone(),
            boxes,
        });
    }
    Ok(out)
}

/// Returns inspect output (`css` | `tailwind` | `react`) for a single node.
pub fn inspect_node(
    body: &str,
    node_id: &str,
    target: &str,
) -> Result<Map<String, Value>, RenderError> {
    if node_id.is_empty() {
        return Err(RenderError::BadRequest("node: required".to_string()));
    }
    if !node_id.starts_with("n_") {
        return Err(RenderError::BadRequest(
            "node: must be an id starting with n_".to_string(),
        ));
    }
    let design = parse_document(body).map_err(RenderError::BadRequest)?;
    let target = crate::inspect::InspectTarget::parse(target)
        .map_err(|e| RenderError::BadRequest(e.to_string()))?;
    let inspected = crate::inspect::inspect(&design, node_id, target)
        .map_err(|e| RenderError::BadRequest(e.to_string()))?;
    let val = serde_json::to_value(inspected)
        .map_err(|e| RenderError::RenderFailed(format!("serialize inspect output: {e}")))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(RenderError::RenderFailed(
            "inspect output was not a JSON object".to_string(),
        )),
    }
}

#[derive(Debug, Clone)]
pub struct ImportInput {
    pub body: String,
    pub page: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub mermaid: Option<String>,
    pub svg: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportOutput {
    pub node: Map<String, Value>,
    pub warnings: Vec<String>,
}

/// Imports a Mermaid flowchart or SVG into a design node placed on `input.page`.
pub fn import_node(input: &ImportInput) -> Result<ImportOutput, RenderError> {
    if input.page.is_empty() {
        return Err(RenderError::BadRequest(
            "page: give the page to import into".to_string(),
        ));
    }
    if !input.page.starts_with("p_") {
        return Err(RenderError::BadRequest(
            "page: must be an id starting with p_".to_string(),
        ));
    }

    let has_m = input.mermaid.is_some();
    let has_s = input.svg.is_some();
    if has_m == has_s {
        return Err(RenderError::BadRequest(
            "give mermaid or svg text, not both or neither".to_string(),
        ));
    }

    if let Some(xv) = input.x
        && (!xv.is_finite() || xv.abs() > 1e6)
    {
        return Err(RenderError::BadRequest("x: must be a number".to_string()));
    }
    if let Some(yv) = input.y
        && (!yv.is_finite() || yv.abs() > 1e6)
    {
        return Err(RenderError::BadRequest("y: must be a number".to_string()));
    }

    let design = parse_document(&input.body).map_err(RenderError::BadRequest)?;
    let page = design
        .pages
        .iter()
        .find(|p| p.id == input.page)
        .ok_or_else(|| {
            RenderError::BadRequest(format!("page: {} isn't in the design", input.page))
        })?;

    let (x, y) = match (input.x, input.y) {
        (Some(x), Some(y)) => (x, y),
        (opt_x, opt_y) => {
            let mut engine = DesignLayoutEngine::new(&design);
            let b = engine.layout_page(page).box_;
            let non_empty = b.w != 0.0 || b.h != 0.0;
            let x = opt_x.unwrap_or_else(|| {
                if non_empty {
                    (b.x + b.w + IMPORT_GAP).round()
                } else {
                    0.0
                }
            });
            let y = opt_y.unwrap_or_else(|| if non_empty { b.y.round() } else { 0.0 });
            (x, y)
        }
    };

    let (node, warnings) = if let Some(ref mermaid_src) = input.mermaid {
        crate::mermaid::import_flowchart(mermaid_src, &design, || new_id("n"), x, y, None)
            .map_err(|e| RenderError::BadRequest(format!("mermaid: {e}")))?
    } else if let Some(ref svg_src) = input.svg {
        crate::svgimport::import_svg(svg_src, || new_id("n"), x, y, None)
            .map_err(|e| RenderError::BadRequest(format!("svg: {e}")))?
    } else {
        return Err(RenderError::BadRequest(
            "give mermaid or svg text, not both or neither".to_string(),
        ));
    };

    // Validate the resulting node in place against the design schema.
    let mut check_doc = design.clone();
    if let Some(p) = check_doc.pages.iter_mut().find(|p| p.id == input.page) {
        p.children.push(node.clone());
    }
    let encoded = encode_canonical(&check_doc)
        .map_err(|e| RenderError::BadRequest(format!("the import doesn't fit this design: {e}")))?;
    parse_document(&encoded)
        .map_err(|e| RenderError::BadRequest(format!("the import doesn't fit this design: {e}")))?;

    let val = serde_json::to_value(&node)
        .map_err(|e| RenderError::RenderFailed(format!("serialize imported node: {e}")))?;
    let node_map = match val {
        Value::Object(map) => map,
        _ => {
            return Err(RenderError::RenderFailed(
                "imported node was not a JSON object".to_string(),
            ));
        }
    };

    Ok(ImportOutput {
        node: node_map,
        warnings,
    })
}
