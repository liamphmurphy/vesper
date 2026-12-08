//! Harness sign-ins. Stub until `server/internal/runner/signin.go` is ported in
//! a later Phase 1c commit; the runner core calls it through these methods (see
//! `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with signin.go in a later Phase 1c commit.
    pub async fn tick_sign_ins(&self, _ctx: &Ctx) {}
}
