//! Skill mining. Stub until `server/internal/runner/skill_mining.go` is ported
//! in a later Phase 1c commit; the runner core calls it through these methods
//! (see `runner.rs`).

use super::chat::ChatTurnCode;
use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

impl Runner {
    /// Ported with skill_mining.go in a later Phase 1c commit.
    pub async fn process_skill_mining(&self, _ctx: &Ctx) {}

    /// Ported with skill_mining.go in a later Phase 1c commit.
    pub async fn recover_skill_mining_jobs(&self, _ctx: &Ctx) {}

    /// Go's `enqueueFrictionSkillMining`: after a chat turn finished
    /// cleanly, attaches its fix to a queued rollback job or enqueues a
    /// remediation or course-correction job. Ported with skill_mining.go in a
    /// later Phase 1c commit; until then nothing is mined from a turn.
    pub async fn enqueue_friction_skill_mining(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _turn: &RunTurn,
        _reply: &str,
        _work: &ChatTurnCode,
        _next_remediation_attempt: i32,
    ) {
    }
}
