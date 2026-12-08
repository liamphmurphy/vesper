//! Image steps of workflows. Stub until
//! `server/internal/runner/workflow_images.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;

use vesper_core::error::AppError;
use vesper_harness::core::{InlineImage, TurnResult};

use super::execution::Ctx;
use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

impl Runner {
    /// Ported with workflow_images.go in a later Phase 1c commit.
    pub async fn run_workflow_gemini_image_step(&self, _ctx: &Ctx, _c: &RunCtx, _turn: &RunTurn) {}

    /// The step's input images: files, their paths and inline copies.
    ///
    /// Ported with workflow_images.go in a later Phase 1c commit.
    #[allow(clippy::type_complexity)]
    pub async fn workflow_turn_images(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
    ) -> Result<(HashMap<String, Vec<u8>>, Vec<String>, Vec<InlineImage>), AppError> {
        Err(not_ported("workflowTurnImages"))
    }

    /// Ported with workflow_images.go in a later Phase 1c commit.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_workflow_image_step(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _res: &TurnResult,
        _code: i32,
        _wait_err: Option<&str>,
        _sensitive: &HashMap<String, String>,
    ) -> Result<(), AppError> {
        Err(not_ported("finishWorkflowImageStep"))
    }
}
