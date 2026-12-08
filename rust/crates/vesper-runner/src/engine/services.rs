//! A turn's service containers and network gate. Stub until
//! `server/internal/runner/services.go` is ported in a later Phase 1c commit;
//! the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;

use super::execution::Ctx;
use super::runner::StopFn;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

impl Runner {
    /// Ported with services.go in a later Phase 1c commit.
    pub async fn start_turn_environment(&self, _ctx: &Ctx, _c: &RunCtx, _turn: &RunTurn) -> StopFn {
        StopFn::noop()
    }

    /// Ported with services.go in a later Phase 1c commit.
    pub async fn gate_turn(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _turn: &RunTurn,
    ) -> Option<(HashMap<String, String>, StopFn)> {
        None
    }

    /// The networks the turn joins, and why its services failed ("" when
    /// they didn't).
    ///
    /// Ported with services.go in a later Phase 1c commit.
    pub async fn wait_turn_environment(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _env: &mut HashMap<String, String>,
    ) -> (Vec<String>, String) {
        (Vec::new(), String::new())
    }
}
