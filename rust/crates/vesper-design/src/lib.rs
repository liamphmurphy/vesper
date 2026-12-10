//! Portable Designs engine shared by `vesper-client` (macOS/iOS FFI) and
//! `vesper-knowledge` (in-process server rendering, layout, inspect, and import).

pub mod edit_export;
pub mod inspect;
pub mod layout;
pub mod mermaid;
pub mod metrics;
#[cfg(feature = "render")]
pub mod render;
pub mod router;
pub mod schema;
pub mod shapes;
pub mod svg;
pub mod svgimport;
pub mod tokens;

#[cfg(test)]
mod tests;
