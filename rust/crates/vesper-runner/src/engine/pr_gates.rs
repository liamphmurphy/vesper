//! PR quality gates. Stub until `server/internal/runner/pr_gates.go` is ported
//! in a later Phase 1c commit; the runner core calls it through these methods
//! (see `runner.rs`).

use uuid::Uuid;
use vesper_core::error::AppError;

use super::execution::Ctx;
use super::runner::{StopFn, not_ported};
use super::runner_lifecycle::{RunCtx, Runner};

impl Runner {
    /// Ported with pr_gates.go in a later Phase 1c commit.
    pub async fn start_pr_gates_worker(&self, _ctx: &Ctx, _c: &RunCtx, _dir: &str) -> StopFn {
        StopFn::noop()
    }

    /// Go's `consecutivePRGateRemediations`.
    ///
    /// Ported with pr_gates.go in a later Phase 1c commit.
    pub async fn consecutive_pr_gate_remediations(
        &self,
        _ctx: &Ctx,
        _run_id: Uuid,
        _seq: i32,
    ) -> Result<i32, AppError> {
        Err(not_ported("consecutivePRGateRemediations"))
    }
}
