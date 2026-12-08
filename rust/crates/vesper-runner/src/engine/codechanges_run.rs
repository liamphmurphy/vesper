//! A run's code changes. Stub until `server/internal/runner/codechanges_run.go`
//! is ported in a later Phase 1c commit; the runner core calls it through these
//! methods (see `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with codechanges_run.go in a later Phase 1c commit.
    pub async fn workspace_base(&self, _ctx: &Ctx, _ws: &str) -> Option<String> {
        None
    }
}
