//! Continuing a run in a fresh harness session (plan-step rollover).

use serde_json::json;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs::brief::run_brief;
use crate::store::models::Run;
use crate::store::runner as qr;

/// Opens the prompt of a turn that continues in a fresh session.
pub const ROLLOVER_INTRO: &str =
    "Your earlier session was closed to keep context small; this brief is your state.";

/// How a fresh session learns where its run stands: the intro and the run's
/// state (`runs::brief::run_brief`).
pub fn rollover_brief() -> String {
    format!("{ROLLOVER_INTRO}\n\n{}", run_brief())
}

/// Briefs a fresh session after a rollover, then gives it the turn's own
/// input (the continuation or a person's reply).
pub fn plan_step_prompt(input: &str) -> String {
    format!(
        "{}\n## Next\n\n{}",
        rollover_brief(),
        input.trim_start_matches('\n')
    )
}

/// Records a rollover once the turn has dropped the session: clears the flag,
/// the stored harness session and the recorded context size, and returns the
/// `session_rollover` lifecycle payload to log. Shared by the legacy runner
/// and Node Link's `TurnCompiler`.
pub async fn clear_plan_step_rollover(pool: &sqlx::PgPool, run: &Run) -> serde_json::Value {
    if let Err(err) = qr::set_run_rollover_requested(pool, run.id, false).await {
        tracing::warn!(run = %run.id, %err, "rollover: clear flag");
    }
    if let Err(err) = qr::set_run_session(pool, run.id, None).await {
        tracing::warn!(run = %run.id, %err, "rollover: clear session");
    }
    reset_context_tokens(pool, run.id).await;
    json!({"state": "session_rollover", "reason": "plan_step", "context_tokens": run.context_tokens})
}

/// Zeroes the recorded context size once a rollover drops the session.
async fn reset_context_tokens(pool: &sqlx::PgPool, run_id: uuid::Uuid) {
    if let Err(err) = qr::set_run_context_tokens(pool, run_id, 0).await {
        tracing::warn!(run = %run_id, %err, "rollover: reset context tokens");
    }
}

impl Runner {
    /// Records a rollover once the turn has dropped the session
    /// ([`clear_plan_step_rollover`]) and logs why.
    pub async fn take_plan_step_rollover(&self, ctx: &Ctx, c: &RunCtx) {
        let payload = clear_plan_step_rollover(&self.pool, &c.run).await;
        self.event(ctx, c.run.id, "lifecycle", payload).await;
    }

    /// Zeroes the recorded context size once a rollover drops the session.
    pub async fn reset_context_tokens(&self, c: &RunCtx) {
        reset_context_tokens(&self.pool, c.run.id).await;
    }
}
