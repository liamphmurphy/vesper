//! Parsers for the chat's rich-block fences (`run`, `estimate`, `statblock`, …): each turns a
//! fence body into a typed record the shells draw as a native card. One module per group, like
//! the Swift files they replaced (`macos/Sources/VesperCore/Native/Chat/RichBlocks/`).
//!
//! Records and their nested types are prefixed `Rb` so the generated Swift names never collide
//! with VesperCore's own (`ChatRunSpec`, …), which keep their shape and map from these.

pub mod cards;
pub mod charts;
pub mod comparisons;
pub mod composed;
pub mod data;
pub mod engineering;
pub mod graphs;
pub mod interactive;
mod numbers;
pub mod planning;
pub mod streaming;
pub mod tabletop;

use std::fmt;

/// Why a fence body isn't a valid block; the card shows `message` in place of the block.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum RbError {
    Invalid { message: String },
}

impl RbError {
    pub fn invalid(message: impl Into<String>) -> Self {
        RbError::Invalid {
            message: message.into(),
        }
    }
}

impl fmt::Display for RbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RbError::Invalid { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for RbError {}

/// Returns `true` when the lowercased first word of a fenced code block info string names a
/// rich reply block supported inside Knowledge pages and Docs (every rich block except chat-only
/// `ask`). Kept here so `vesper-client-knowledge` has zero dependency on `vesper-client-chat`.
pub fn is_knowledge_rich_block_fence_word(word: &str) -> bool {
    matches!(
        word,
        "ui" | "run"
            | "stacktrace"
            | "changeset"
            | "flame"
            | "logs"
            | "cron"
            | "code-tour"
            | "estimate"
            | "decision"
            | "positions"
            | "palette"
            | "gauge"
            | "annotate"
            | "quiz"
            | "week"
            | "workout"
            | "recipe"
            | "itinerary"
            | "briefing"
            | "hero"
            | "statblock"
            | "initiative"
            | "handout"
            | "scene"
    )
}

uniffi::setup_scaffolding!();
