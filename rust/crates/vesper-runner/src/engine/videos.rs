//! Videos a chat renders. Stub until `server/internal/runner/videos.go` is
//! ported in a later Phase 1c commit; the runner core calls it through these
//! methods (see `runner.rs`).

use std::collections::HashMap;

use super::execution::Ctx;
use super::runner::StopFn;
use super::runner_lifecycle::{RunCtx, Runner};

impl Runner {
    /// Ported with videos.go in a later Phase 1c commit.
    pub async fn start_video_sync(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _sensitive: &HashMap<String, String>,
    ) -> StopFn {
        StopFn::noop()
    }
}
