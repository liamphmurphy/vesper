//! Automatic retrieval for chat turns. Stub until
//! `server/internal/runner/autorag.go` is ported in a later Phase 1c commit;
//! the runner core calls it through these methods (see `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

impl Runner {
    /// Ported with autorag.go in a later Phase 1c commit.
    pub async fn chat_auto_rag_prompt(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _turn: &RunTurn,
    ) -> Option<String> {
        None
    }
}
