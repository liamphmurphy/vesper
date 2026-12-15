//! Tabletop and story rich blocks: `statblock`, `initiative`, `handout` and `scene`, the specs
//! personas write for a D&D 2024 table or a story. Ported from
//! `macos/Sources/VesperCore/Native/Chat/RichBlocks/ChatRichBlocksTabletop.swift`: the parsing, the
//! rules arithmetic, and what the cards derive and print (`cards`). Dice rolling and the initiative
//! tracker stay in Swift with the cards.

mod cards;
mod handout;
mod initiative;
mod json;
mod rules;
mod scene;
mod statblock;

pub use cards::*;
pub use handout::*;
pub use initiative::*;
pub use rules::{ability_modifier, cr_experience, cr_proficiency_bonus, cr_value};
pub use scene::*;
pub use statblock::*;
