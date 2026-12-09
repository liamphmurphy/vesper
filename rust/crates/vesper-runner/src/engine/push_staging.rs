//! Push requests a coding chat stages. Stub until
//! `server/internal/runner/push_staging.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::PushRequest;

impl Runner {
    /// The push requests staged in this turn that remain pending. Ported
    /// with push_staging.go in a later Phase 1c commit; until then none are.
    pub async fn stage_push_requests(&self, _ctx: &Ctx, _c: &RunCtx) -> Vec<PushRequest> {
        Vec::new()
    }
}
