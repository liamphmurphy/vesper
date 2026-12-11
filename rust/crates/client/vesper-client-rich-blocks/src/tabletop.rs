//! Tabletop and story rich blocks: `statblock`, `initiative`, `handout` and `scene`, the specs
//! personas write for a D&D 2024 table or a story. Ported from
//! `macos/Sources/VesperCore/Native/Chat/RichBlocks/ChatRichBlocksTabletop.swift`; only the parsing
//! (and the rules arithmetic it needs) lives here. Derived numbers, dice rolling and the
//! initiative tracker stay in Swift with the cards.

mod handout;
mod initiative;
mod json;
mod rules;
mod scene;
mod statblock;

pub use handout::*;
pub use initiative::*;
pub use scene::*;
pub use statblock::*;
