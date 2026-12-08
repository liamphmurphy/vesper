//! Saving a run's work before its workspace goes. Stub until
//! `server/internal/runner/checkpoint.go` is ported in a later Phase 1c commit;
//! the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;
use std::time::Duration;

use uuid::Uuid;
use vesper_core::error::AppError;

use super::execution::Ctx;
use super::runner::not_ported;
use super::runner_lifecycle::Runner;

/// How long a workspace script may run (Go's `ScriptTimeout`).
pub const SCRIPT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

impl Runner {
    /// Fails, so a workspace is never discarded before its work is saved.
    ///
    /// Ported with checkpoint.go in a later Phase 1c commit.
    pub async fn checkpoint(&self, _ctx: &Ctx, _run_id: Uuid) -> Result<(), AppError> {
        Err(not_ported("checkpoint"))
    }

    /// Ported with checkpoint.go in a later Phase 1c commit.
    pub async fn run_script(
        &self,
        _ctx: &Ctx,
        _run_id: Uuid,
        _name: &str,
        _script: &str,
        _env: &HashMap<String, String>,
    ) -> Result<String, AppError> {
        Err(not_ported("runScript"))
    }

    /// Ported with checkpoint.go in a later Phase 1c commit.
    pub async fn record_recovered_chat_checkpoints(
        &self,
        _ctx: &Ctx,
        _run_id: Uuid,
        _output: &str,
    ) {
    }
}
