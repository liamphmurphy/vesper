//! Moving a usage-limited run to another harness. Stub until
//! `server/internal/runner/fallback.go` is ported in a later Phase 1c commit;
//! the runner core calls it through these methods (see `runner.rs`).

use serde_json::Value;
use vesper_core::error::AppError;
use vesper_harness::core::TurnResult;

use super::execution::Ctx;
use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

impl Runner {
    /// A run that hits a usage limit holds (`Ok(false)`) until this is
    /// ported.
    ///
    /// Ported with fallback.go in a later Phase 1c commit.
    pub async fn fallback(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _res: &TurnResult,
    ) -> Result<bool, AppError> {
        Ok(false)
    }

    /// Ported with fallback.go in a later Phase 1c commit.
    pub async fn select_harness(
        &self,
        _ctx: &Ctx,
        _c: &mut RunCtx,
        _turn: &RunTurn,
    ) -> Result<String, AppError> {
        Err(not_ported("selectHarness"))
    }

    /// Ported with fallback.go in a later Phase 1c commit.
    pub async fn mark_provider_limited(&self, _ctx: &Ctx, _c: &RunCtx, _msg: &str) {}

    /// Ported with fallback.go in a later Phase 1c commit.
    pub async fn record_usage(&self, _ctx: &Ctx, _c: &RunCtx, _rate_limits: &[Value]) {}
}
