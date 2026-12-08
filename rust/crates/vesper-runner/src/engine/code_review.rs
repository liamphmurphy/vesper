//! Code reviews and push credentials of coding chats. Stub until
//! `server/internal/runner/code_review.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;

use vesper_core::error::AppError;

use super::execution::Ctx;
use super::runner::{StopFn, not_ported};
use super::runner_lifecycle::{RunCtx, Runner};

impl Runner {
    /// Ported with code_review.go in a later Phase 1c commit.
    pub async fn watch_code_review(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _sensitive: &HashMap<String, String>,
    ) -> StopFn {
        StopFn::noop()
    }

    /// Ported with code_review.go in a later Phase 1c commit.
    pub async fn save_code_reviews(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _sensitive: &HashMap<String, String>,
        _final_review: bool,
    ) {
    }

    /// Go's `withoutPushCredentials`.
    ///
    /// Ported with code_review.go in a later Phase 1c commit.
    pub fn without_push_credentials(
        &self,
        _env: &HashMap<String, String>,
    ) -> Result<HashMap<String, String>, AppError> {
        Err(not_ported("withoutPushCredentials"))
    }

    /// Go's `chatSetupCredentialsDone`.
    ///
    /// Ported with code_review.go in a later Phase 1c commit.
    pub fn chat_setup_credentials_done(&self, _c: &RunCtx) -> Result<String, AppError> {
        Err(not_ported("chatSetupCredentialsDone"))
    }
}
