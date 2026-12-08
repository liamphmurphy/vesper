//! Turns of the in-process local-model harness. Stub until
//! `server/internal/runner/local_turn.go` is ported in a later Phase 1c commit;
//! the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;
use std::time::Duration;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

impl Runner {
    /// Ported with local_turn.go in a later Phase 1c commit.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_local_turn(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _turn: &RunTurn,
        _section: &[u8],
        _prompt: &str,
        _token: &str,
        _env: &HashMap<String, String>,
        _remaining: Duration,
    ) {
    }
}
