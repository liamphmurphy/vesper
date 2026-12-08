//! The code graph worker beside a turn. Stub until
//! `server/internal/runner/codegraph_worker.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;

use super::execution::Ctx;
use super::runner::StopFn;
use super::runner_lifecycle::{RunCtx, Runner};

impl Runner {
    /// Ported with codegraph_worker.go in a later Phase 1c commit.
    pub async fn start_code_graph_worker(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _env: &HashMap<String, String>,
        _dir: &str,
    ) -> StopFn {
        StopFn::noop()
    }
}
