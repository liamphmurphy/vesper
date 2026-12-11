//! Portable document parsing, validation, metadata and drawable-path extraction for
//! `MockupSVGDocument`.

use std::collections::HashSet;

use super::profile::{MsViolation, is_ignored_element, violations_source};
use super::tree::{MsTree, Tree, TreeNode};
use super::values::{
    MsAspectRatio, MsLength, MsRect, parse_aspect_ratio, parse_image_data, parse_length,
    parse_view_box,
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MsIdPath {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MsDocumentMeta {
    pub view_box: MsRect,
    pub intrinsic_width: f64,
    pub intrinsic_height: f64,
    pub aspect: MsAspectRatio,
    pub definition_paths: Vec<MsIdPath>,
    pub drawable_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MsDocument {
    pub tree: MsTree,
    pub meta: MsDocumentMeta,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum MsDocumentParseResult {
    Ok { document: MsDocument },
    NotConforming { violations: Vec<MsViolation> },
}

const DEFINITION_ELEMENTS: &[&str] = &[
    "defs",
    "symbol",
    "clipPath",
    "mask",
    "marker",
    "pattern",
    "linearGradient",
    "radialGradient",
];

fn positive_number(raw: Option<&str>) -> Option<f64> {
    match parse_length(raw?, false) {
        Some(MsLength::Number { value }) if value > 0.0 => Some(value),
        _ => None,
    }
}

pub(crate) fn inspect_tree(tree: &Tree) -> MsDocumentMeta {
    let r = &tree.root;
    let view_box = r
        .attribute("viewBox")
        .and_then(parse_view_box)
        .unwrap_or(MsRect {
            x: 0.0,
            y: 0.0,
            width: positive_number(r.attribute("width")).unwrap_or(300.0),
            height: positive_number(r.attribute("height")).unwrap_or(150.0),
        });
    let w = positive_number(r.attribute("width"));
    let h = positive_number(r.attribute("height"));
    let (intrinsic_width, intrinsic_height) = match (w, h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * view_box.height / view_box.width.max(1.0)),
        (None, Some(h)) => (h * view_box.width / view_box.height.max(1.0), h),
        (None, None) => (view_box.width, view_box.height),
    };
    let aspect = r
        .attribute("preserveAspectRatio")
        .and_then(parse_aspect_ratio)
        .unwrap_or_else(MsAspectRatio::default_ratio);

    let mut seen_ids = HashSet::new();
    let mut definition_paths = Vec::new();
    collect_defs(r, "", &mut seen_ids, &mut definition_paths);

    let mut drawable_paths = Vec::new();
    collect_drawable(r, "", false, &view_box, &mut drawable_paths);

    MsDocumentMeta {
        view_box,
        intrinsic_width,
        intrinsic_height,
        aspect,
        definition_paths,
        drawable_paths,
    }
}

fn collect_defs(n: &TreeNode, path: &str, seen: &mut HashSet<String>, out: &mut Vec<MsIdPath>) {
    if is_ignored_element(n.local_name()) {
        return;
    }
    if let Some(id) = n.attribute("id")
        && seen.insert(id.to_string())
    {
        out.push(MsIdPath {
            id: id.to_string(),
            path: path.to_string(),
        });
    }
    for (i, c) in n.children.iter().enumerate() {
        if c.is_element() {
            collect_defs(c, &Tree::child_path(path, i), seen, out);
        }
    }
}

fn collect_drawable(
    n: &TreeNode,
    path: &str,
    in_definition: bool,
    vb: &MsRect,
    out: &mut Vec<String>,
) {
    let name = n.local_name();
    let is_definition = in_definition || DEFINITION_ELEMENTS.contains(&name);
    if name == "use" {
        if !is_definition {
            out.push(path.to_string());
        }
        return;
    }
    let is_shape = match name {
        "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "path" | "text" => true,
        "image" => {
            let w = n
                .attribute("width")
                .and_then(|v| parse_length(v, true))
                .map(|l| l.resolve(vb.width))
                .unwrap_or(0.0);
            let h = n
                .attribute("height")
                .and_then(|v| parse_length(v, true))
                .map(|l| l.resolve(vb.height))
                .unwrap_or(0.0);
            let href = n.attribute("href").or_else(|| {
                n.attributes
                    .iter()
                    .find(|a| a.name.ends_with(":href"))
                    .map(|a| a.value.as_str())
            });
            w > 0.0 && h > 0.0 && href.and_then(parse_image_data).is_some()
        }
        _ => false,
    };
    if name != "text" && !is_ignored_element(name) {
        for (i, c) in n.children.iter().enumerate() {
            if c.is_element() && !is_ignored_element(c.local_name()) {
                collect_drawable(c, &Tree::child_path(path, i), is_definition, vb, out);
            }
        }
    }
    if is_shape && !is_definition {
        out.push(path.to_string());
    }
}

pub(crate) fn parse_document(source: &str) -> MsDocumentParseResult {
    let violations = violations_source(source);
    if !violations.is_empty() {
        return MsDocumentParseResult::NotConforming { violations };
    }
    match Tree::parse(source) {
        Ok(tree) => {
            let meta = inspect_tree(&tree);
            MsDocumentParseResult::Ok {
                document: MsDocument {
                    tree: tree.to_ms_tree(),
                    meta,
                },
            }
        }
        Err(_) => MsDocumentParseResult::NotConforming {
            violations: violations_source(source),
        },
    }
}

// MARK: UniFFI exports

#[uniffi::export]
pub fn ms_parse_document(source: String) -> MsDocumentParseResult {
    parse_document(&source)
}

#[uniffi::export]
pub fn ms_inspect_document_tree(tree: MsTree) -> Option<MsDocumentMeta> {
    let parsed = Tree::from_ms_tree(&tree)?;
    Some(inspect_tree(&parsed))
}
