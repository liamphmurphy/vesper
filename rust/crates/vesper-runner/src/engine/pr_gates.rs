//! PR quality gates. Stub until `server/internal/runner/pr_gates.go` is ported
//! in a later Phase 1c commit; the runner core calls it through these methods
//! (see `runner.rs`).

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::execution::Ctx;
use super::runner::{StopFn, not_ported};
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::{ChatSession, PushRequest, Run, RunTurn};

/// An automatic pr_gate_remediation turn to start: its input message, the
/// attempt it is and the persona's cap on attempts.
#[derive(Debug, Clone, PartialEq)]
pub struct PrGateRemediation {
    pub prompt: String,
    pub attempt: i32,
    pub max_attempts: i32,
}

/// Go's `planPRGateRemediation`: whether a pending push request staged this
/// turn should start a bounded remediation turn. Ported with pr_gates.go in a
/// later Phase 1c commit; until then no remediation is planned (the feature
/// is off). `stage_push_requests` stages nothing yet either, so no turn
/// reaches this with pushes.
pub async fn plan_pr_gate_remediation(
    _conn: &mut PgConnection,
    _chat: &ChatSession,
    _run: &Run,
    _turn: &RunTurn,
    _staged_pushes: &[PushRequest],
) -> Result<Option<PrGateRemediation>, AppError> {
    Ok(None)
}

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
