//! War rooms. Stub until `server/internal/runner/war_room.go` is ported in a
//! later Phase 1c commit; the runner core calls it through these methods (see
//! `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with war_room.go in a later Phase 1c commit.
    pub async fn tick_war_rooms(&self, _ctx: &Ctx) {}

    /// Ported with war_room.go in a later Phase 1c commit.
    pub fn war_rooms_in_flight(&self) -> bool {
        false
    }

    /// Ported with war_room.go in a later Phase 1c commit.
    pub async fn recover_war_room_sessions(&self, _ctx: &Ctx) {}
}
