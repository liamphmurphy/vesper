//! Continuing a run in a fresh harness session (plan-step rollover). Port of
//! `server/internal/runner/rollover.go`.

use serde_json::json;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs::brief::run_brief;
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

impl Runner {
    /// Records a rollover once the turn has dropped the session: clears the
    /// flag and the stored harness session, and logs why.
    pub async fn take_plan_step_rollover(&self, ctx: &Ctx, c: &RunCtx) {
        if let Err(err) = qr::set_run_rollover_requested(&self.pool, c.run.id, false).await {
            tracing::warn!(run = %c.run.id, %err, "rollover: clear flag");
        }
        if let Err(err) = qr::set_run_session(&self.pool, c.run.id, None).await {
            tracing::warn!(run = %c.run.id, %err, "rollover: clear session");
        }
        self.reset_context_tokens(c).await;
        self.event(
            ctx,
            c.run.id,
            "lifecycle",
            json!({"state": "session_rollover", "reason": "plan_step", "context_tokens": c.run.context_tokens}),
        )
        .await;
    }

    /// Zeroes the recorded context size once a rollover drops the session.
    pub async fn reset_context_tokens(&self, c: &RunCtx) {
        if let Err(err) = qr::set_run_context_tokens(&self.pool, c.run.id, 0).await {
            tracing::warn!(run = %c.run.id, %err, "rollover: reset context tokens");
        }
    }
}
