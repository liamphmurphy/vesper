//! A coding chat's repositories. Stub until
//! `server/internal/runner/chat_repositories.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;

use vesper_harness::core::TurnResult;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};

impl Runner {
    /// Ported with chat_repositories.go in a later Phase 1c commit.
    pub async fn chat_repository_bases(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
    ) -> Option<HashMap<String, String>> {
        None
    }

    /// Ported with chat_repositories.go in a later Phase 1c commit.
    pub async fn chat_test_environment_script(&self, _ctx: &Ctx, _c: &RunCtx) -> Option<String> {
        None
    }

    /// Ported with chat_repositories.go in a later Phase 1c commit.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_repository_code_changes(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _bases: Option<&HashMap<String, String>>,
        _code_base: Option<&str>,
        _sensitive: &HashMap<String, String>,
        _res: &TurnResult,
        _code: i32,
        _wait_err: Option<&str>,
    ) {
    }
}
