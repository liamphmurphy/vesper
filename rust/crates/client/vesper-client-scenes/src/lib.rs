//! Activity scenes and persona characters: the SVG path grammar, the persona character
//! sanitizer and the activity scene catalog the shells paint natively.

pub mod arrange;
pub mod artwork;
pub mod catalog;
pub mod character;
pub mod character_animator;
pub mod designs;
pub mod embeds;
pub mod harness_character;
pub mod mockup_svg;
pub mod motion;
pub mod node_graph;
pub mod sky;
pub mod svg_path;

uniffi::setup_scaffolding!();
