//! The repository map a run's agents read. Stub until
//! `server/internal/runner/repomap.go` is ported in a later Phase 1c commit;
//! the runner core calls it through these methods (see `runner.rs`).

use vesper_core::error::AppError;

use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};

/// The lifecycle state recording a run's base commit.
pub const REPO_MAP_EVENT: &str = "repo_map";

impl Runner {
    /// Ported with repomap.go in a later Phase 1c commit.
    pub fn wants_repo_map(&self, _c: &RunCtx) -> bool {
        false
    }

    /// Ported with repomap.go in a later Phase 1c commit.
    pub fn base_commit_script(
        &self,
        _base_branch: &str,
        _epic_branch: &str,
    ) -> Result<String, AppError> {
        Err(not_ported("baseCommitScript"))
    }

    /// The log without the base-commit line, the commit and its ref; `None`
    /// keeps the log as it is.
    ///
    /// Ported with repomap.go in a later Phase 1c commit.
    pub fn take_base_commit(&self, _output: &str) -> Option<(String, String, String)> {
        None
    }
}
