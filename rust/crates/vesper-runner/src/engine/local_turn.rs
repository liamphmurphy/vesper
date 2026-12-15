//! Helpers for local-model providers: context-window lookup and prompt clipping.

use crate::localmodel::{KIND_APPLE_FOUNDATION, Provider};

/// Context windows at or under this many tokens get compact prompts.
pub const LOCAL_COMPACT_CONTEXT_THRESHOLD: i64 = 8192;

/// The first `n` characters of `s`.
pub fn clip_runes(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// A provider model's context window: the discovered one, else 4096 for Apple Foundation Models,
/// else unknown (0).
pub fn local_model_context_window(p: &Provider, model_id: &str) -> i64 {
    if let Some(dm) = p
        .discovered_models
        .iter()
        .find(|dm| dm.id == model_id && dm.context_window > 0)
    {
        return dm.context_window;
    }
    if p.kind == KIND_APPLE_FOUNDATION {
        return 4096;
    }
    0
}

#[cfg(test)]
#[path = "local_turn_tests.rs"]
mod tests;
