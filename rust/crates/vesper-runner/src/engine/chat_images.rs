//! Images a chat turn generates. Stub until
//! `server/internal/runner/chat_images.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use vesper_core::error::AppError;

use super::execution::Ctx;
use super::prepare::ContextFile;
use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

impl Runner {
    /// Ported with chat_images.go in a later Phase 1c commit.
    pub async fn image_followup(
        &self,
        _ctx: &Ctx,
        _turn: &RunTurn,
    ) -> Result<(Vec<ContextFile>, String), AppError> {
        Err(not_ported("imageFollowup"))
    }

    /// Ported with chat_images.go in a later Phase 1c commit.
    pub async fn run_chat_image_jobs(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _turn: &RunTurn,
        _token: &str,
    ) {
    }
}
