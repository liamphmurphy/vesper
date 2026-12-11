//! Portable ChatEmbeds and Mermaid core: app sandbox documents, mockup cards,
//! SVG theming/stepping/sizing, block classification, cache eviction, and Mermaid parsers/renderers.

pub mod app;
pub mod cache;
pub use vesper_client_foundation::embedded_block;
pub mod mermaid;
pub mod mockup_card;
pub mod svg;

pub use app::*;
pub use cache::*;
pub use embedded_block::*;
pub use mermaid::*;
pub use mockup_card::*;
pub use svg::*;
