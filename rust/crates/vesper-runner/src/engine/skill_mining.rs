//! Skill mining. Stub until `server/internal/runner/skill_mining.go` is ported
//! in a later Phase 1c commit; the runner core calls it through these methods
//! (see `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with skill_mining.go in a later Phase 1c commit.
    pub async fn process_skill_mining(&self, _ctx: &Ctx) {}

    /// Ported with skill_mining.go in a later Phase 1c commit.
    pub async fn recover_skill_mining_jobs(&self, _ctx: &Ctx) {}
}
