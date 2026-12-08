//! Reference images attached to a chat. Stub until
//! `server/internal/runner/chat_references.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};

impl Runner {
    /// Ported with chat_references.go in a later Phase 1c commit.
    pub async fn chat_turn_references(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
    ) -> Option<(HashMap<String, Vec<u8>>, String)> {
        None
    }
}
