//! The dev workspace. Stub until `server/internal/runner/dev_workspace.go` is
//! ported in a later Phase 1c commit; the runner core calls it through these
//! methods (see `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with dev_workspace.go in a later Phase 1c commit.
    pub async fn init_dev_workspaces(&self, _ctx: &Ctx) {}

    /// Ported with dev_workspace.go in a later Phase 1c commit.
    pub async fn tick_dev_workspace(&self, _ctx: &Ctx) {}
}
