//! Playgrounds. Stub until `server/internal/runner/playgrounds.go` is ported in
//! a later Phase 1c commit; the runner core calls it through these methods (see
//! `runner.rs`).

use std::collections::HashMap;

use uuid::Uuid;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};

impl Runner {
    /// The networks a turn's playground adds.
    ///
    /// Ported with playgrounds.go in a later Phase 1c commit.
    pub async fn turn_playground(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _env: &HashMap<String, String>,
        _sensitive: &HashMap<String, String>,
    ) -> Vec<String> {
        Vec::new()
    }

    /// Ported with playgrounds.go in a later Phase 1c commit.
    pub async fn serve_playgrounds(&self, _ctx: &Ctx) {}

    /// Ported with playgrounds.go in a later Phase 1c commit.
    pub async fn tick_playgrounds(&self, _ctx: &Ctx) {}

    /// Ported with playgrounds.go in a later Phase 1c commit.
    pub async fn sweep_playgrounds(&self, _ctx: &Ctx) {}

    /// Ported with playgrounds.go in a later Phase 1c commit.
    pub async fn stop_run_playgrounds(&self, _ctx: &Ctx, _run_id: Uuid) {}
}
