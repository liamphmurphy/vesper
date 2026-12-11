//! Portable MockupSVG core: XML tree parsing/serialization, CSS/value grammars, CSS-to-attribute
//! normalizer, Mockup SVG profile v1 validator, best-effort simplifier, document metadata/drawable
//! extraction, and pure source-to-source editing operations.
//!
//! All UniFFI-exported types and functions are prefixed with `Ms` / `ms_` to avoid collisions with
//! other modules.

pub mod document;
pub mod editing;
pub mod normalizer;
pub mod profile;
pub mod simplifier;
#[cfg(test)]
mod tests;
pub mod tree;
pub mod values;

use std::fmt;

pub use document::{
    MsDocument, MsDocumentMeta, MsDocumentParseResult, MsIdPath, ms_inspect_document_tree,
    ms_parse_document,
};
pub use editing::{MsEditOp, MsEditResult, MsShapeKind, ms_apply_edit, ms_format_number};
pub use normalizer::{ms_normalize_svg, ms_validate_css_selector_list, ms_validate_css_stylesheet};
pub use profile::{
    MsViolation, MsViolationKind, ms_profile_conforms, ms_profile_violations,
    ms_profile_violations_tree,
};
pub use simplifier::{MsSimplified, ms_simplify_svg};
pub use tree::{MsAttribute, MsNode, MsNodeKind, MsTree, ms_parse_tree, ms_serialize_tree};
pub use values::{
    MsAffineTransform, MsAspectRatio, MsColor, MsLength, MsPaint, MsPaintFallback, MsPoint, MsRect,
    MsRgba, ms_is_valid_path_data, ms_parse_aspect_ratio, ms_parse_color, ms_parse_dash_array,
    ms_parse_font_weight, ms_parse_fragment, ms_parse_image_data, ms_parse_length, ms_parse_number,
    ms_parse_number_list, ms_parse_paint, ms_parse_points, ms_parse_reference, ms_parse_transform,
    ms_parse_view_box,
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum MsError {
    Parse { message: String, line: u32 },
    Normalize { message: String },
}

impl fmt::Display for MsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MsError::Parse { message, line } => write!(f, "line {line}: {message}"),
            MsError::Normalize { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for MsError {}
