//! Stepping into a chat's workspace. Stub until
//! `server/internal/runner/step_into_run.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with step_into_run.go in a later Phase 1c commit.
    pub async fn init_chat_dev_sessions(&self, _ctx: &Ctx) {}

    /// Ported with step_into_run.go in a later Phase 1c commit.
    pub async fn tick_chat_dev_session(&self, _ctx: &Ctx) {}
}
