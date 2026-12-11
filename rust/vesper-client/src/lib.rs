//! Vesper's portable client core Megazord umbrella facade: re-exports all 10 layered client
//! subcrates at their canonical Rust module paths and bundles their UniFFI scaffolding into the
//! single `libvesper_client.a` static library consumed by `VesperClientFFI.xcframework`.
//!
//! Keep the FFI surface coarse: one call in, one typed value out. Exports are synchronous pure
//! transforms or one-way async calls the shell awaits; never call back into the shell while
//! holding a lock (AGENTS.md, "Rust client core").

pub use vesper_client_api as api;
pub use vesper_client_foundation::{ffi_guard, layout};
pub use vesper_client_markdown as markdown;
pub use vesper_client_rich_blocks as rich_blocks;
pub use vesper_client_scenes as scenes;
pub use vesper_client_shell as shell;
pub use vesper_client_store as store;

pub mod domains {
    pub use vesper_client_chat as chat_companion;
    pub use vesper_client_knowledge as knowledge;
    pub use vesper_client_workbenches::{engineering, personal};
}

vesper_client_foundation::uniffi_reexport_scaffolding!();
vesper_client_api::uniffi_reexport_scaffolding!();
vesper_client_markdown::uniffi_reexport_scaffolding!();
vesper_client_rich_blocks::uniffi_reexport_scaffolding!();
vesper_client_scenes::uniffi_reexport_scaffolding!();
vesper_client_shell::uniffi_reexport_scaffolding!();
vesper_client_workbenches::uniffi_reexport_scaffolding!();
vesper_client_store::uniffi_reexport_scaffolding!();
vesper_client_knowledge::uniffi_reexport_scaffolding!();
vesper_client_chat::uniffi_reexport_scaffolding!();

#[cfg(test)]
mod tests {
    use vesper_client_chat::chat::rich_block::{CcChatRichBlockKind, cc_chat_rich_block_classify};
    use vesper_client_rich_blocks::is_knowledge_rich_block_fence_word;

    #[test]
    fn knowledge_rich_block_fence_words_match_chat_classifier() {
        let all_tags = [
            "run",
            "stacktrace",
            "changeset",
            "flame",
            "logs",
            "cron",
            "code-tour",
            "estimate",
            "decision",
            "positions",
            "palette",
            "gauge",
            "annotate",
            "ask",
            "quiz",
            "week",
            "workout",
            "recipe",
            "itinerary",
            "briefing",
            "hero",
            "statblock",
            "initiative",
            "handout",
            "scene",
        ];
        for tag in all_tags {
            let chat_kind = cc_chat_rich_block_classify(Some(tag.to_string()));
            let expected_in_knowledge = chat_kind.is_some_and(|k| k != CcChatRichBlockKind::Ask);
            assert_eq!(
                is_knowledge_rich_block_fence_word(tag),
                expected_in_knowledge,
                "parity mismatch for fence tag {tag:?}"
            );
        }
    }
}
