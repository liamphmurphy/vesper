//! Starting a queued run: its workspace and setup.
//!
//! Setup builds on `prepare.rs`, `checkpoint.rs`, `repomap.rs`,
//! `testenv.rs` and `dependencies.rs`; the parts of those still stubbed are
//! listed in `runner.rs`.

use super::execution::{Ctx, db, one};
use super::prepare::SecretDecision;
use super::runner_lifecycle::Runner;
use crate::store::models::Run;
use crate::store::runner as qr;
use vesper_core::error::AppError;

/// Whether the spec grants `scope` outright.
pub use vesper_harness::core::scope_allowed as allowed_scope;

/// Names the workspace a run executes in.
pub fn ws_id(run: &Run) -> String {
    run.id.to_string()
}

/// Kept as a no-op after delegated worktrees were removed.
pub fn child_dir(_run: &Run) -> String {
    String::new()
}

/// Whether the plan injects the secret `name`.
pub fn has_secret(plan: &[SecretDecision], name: &str) -> bool {
    plan.iter().any(|d| d.name == name && d.injected)
}

impl Runner {
    /// Creates a run's workspace: in a folder on the person's machine when
    /// they turned host folders on and this runner has a folder configured,
    /// otherwise as the backend always has.
    pub async fn ensure_workspace(&self, ctx: &Ctx, run: &Run) -> Result<(), AppError> {
        let id = run.id.to_string();
        let hf = match &self.caps.host_folders {
            Some(hf) if !hf.host_workspaces_dir().is_empty() => hf,
            _ => {
                return self
                    .backend
                    .ensure_workspace(&ctx.cancel, &id)
                    .await
                    .map_err(AppError::internal);
            }
        };
        let on = one(qr::host_folder_workspaces(&self.pool, run.workspace_id).await)?;
        if !on {
            return self
                .backend
                .ensure_workspace(&ctx.cancel, &id)
                .await
                .map_err(AppError::internal);
        }
        let folder = hf
            .ensure_host_workspace(&ctx.cancel, &id)
            .await
            .map_err(AppError::internal)?;
        if folder.is_empty() {
            return Ok(());
        }
        qr::set_run_workspace_host_path(&self.pool, run.id, Some(&folder))
            .await
            .map_err(db)
    }
}
