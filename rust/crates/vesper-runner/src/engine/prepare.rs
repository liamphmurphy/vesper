//! A run's secrets, setup script and turn context. Partial port of
//! `server/internal/runner/prepare.go`.
//!
//! Only `CodexAuthScope`, `SSHKeyEnv` and the shapes the core passes around
//! (`SecretDecision`, `ContextFile`) are ported. The rest is ported with
//! prepare.go in a later Phase 1c commit; until then its functions here are
//! stubs that fail, so no run starts and no turn reaches its harness without
//! the secrets, scrubbing and wrapper that file decides.

use std::collections::HashMap;

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{Resolved, Skill};

use super::execution::Ctx;
use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::{Run, RunTurn};

/// Carries a git SSH private key into setup.
pub const SSH_KEY_ENV: &str = "VESPER_SSH_KEY";

/// Whether one secret reaches a run, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretDecision {
    pub name: String,
    /// The scope it grants; "" for harness keys.
    pub scope: String,
    pub injected: bool,
    pub env: Vec<String>,
    pub reason: String,
}

/// A file delivered with a turn and listed in its ## Context (Go's
/// `ContextFile`; `ArtifactID` and `VersionID` come with prepare.go).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextFile {
    pub path: String,
    pub body: Vec<u8>,
}

/// Where a refreshed Codex login is stored (Go `CodexAuthScope`).
pub fn codex_auth_scope(ws: Uuid, project: Option<Uuid>) -> String {
    match project {
        None => ws.to_string(),
        Some(p) => format!("{ws}/{p}"),
    }
}

impl Runner {
    /// Ported with prepare.go in a later Phase 1c commit.
    pub async fn plan_secrets(
        &self,
        _ctx: &Ctx,
        _ws: Uuid,
        _spec: &Resolved,
    ) -> Result<Vec<SecretDecision>, AppError> {
        Err(not_ported("PlanSecrets"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub fn chat_secret_plan(
        &self,
        _plan: Vec<SecretDecision>,
        _spec: &Resolved,
    ) -> Result<Vec<SecretDecision>, AppError> {
        Err(not_ported("ChatSecretPlan"))
    }

    /// The secret holding the spec's harness API key. Ported with
    /// prepare.go (Go `HarnessKey`) in a later Phase 1c commit.
    pub fn harness_key_secret(&self, _spec: &Resolved) -> Option<String> {
        None
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub async fn secret_env(
        &self,
        _ctx: &Ctx,
        _ws: Uuid,
        _plan: &[SecretDecision],
    ) -> Result<HashMap<String, String>, AppError> {
        Err(not_ported("SecretEnv"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub fn scrub_chat_git_env(
        &self,
        _env: &mut HashMap<String, String>,
        _repo_url: &str,
    ) -> Result<(), AppError> {
        Err(not_ported("ScrubChatGitEnv"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub fn branch_name(&self, _handle: &str, _key: &str, _title: &str) -> Result<String, AppError> {
        Err(not_ported("BranchName"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub async fn run_commit_env(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
    ) -> Result<HashMap<String, String>, AppError> {
        Err(not_ported("runCommitEnv"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    #[allow(clippy::too_many_arguments)]
    pub fn setup_script_with_checkpoint(
        &self,
        _repo_url: &str,
        _base_branch: &str,
        _epic_branch: &str,
        _checkpoint: &str,
        _branch: &str,
        _author_name: &str,
        _author_email: &str,
        _setup: &[String],
    ) -> Result<String, AppError> {
        Err(not_ported("SetupScriptWithCheckpoint"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub fn sensitive_env(
        &self,
        _env: &HashMap<String, String>,
    ) -> Result<HashMap<String, String>, AppError> {
        Err(not_ported("sensitiveEnv"))
    }

    /// Go's `TurnWrapper`. Ported with prepare.go in a later Phase 1c
    /// commit.
    pub fn turn_wrapper(&self) -> Result<Vec<String>, AppError> {
        Err(not_ported("TurnWrapper"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub async fn chat_turn_context(
        &self,
        _ctx: &Ctx,
        _run: &Run,
        _turn: &RunTurn,
    ) -> Result<(Vec<ContextFile>, String), AppError> {
        Err(not_ported("ChatTurnContext"))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub async fn chat_turn_attachments(
        &self,
        _ctx: &Ctx,
        _turn: &RunTurn,
    ) -> Result<(Vec<ContextFile>, HashMap<String, Vec<u8>>, String), AppError> {
        Err(not_ported("chatTurnAttachments"))
    }

    /// The turn's AGENTS.md section and extra skills, or the message to
    /// fail a chat with and why. Ported with prepare.go in a later Phase 1c
    /// commit.
    pub async fn agents_section_with_pool(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _paths: &[String],
    ) -> Result<(Vec<u8>, Vec<Skill>), (String, AppError)> {
        Err((
            "Could not prepare the turn's instructions.".into(),
            not_ported("agentsSectionWithPool"),
        ))
    }

    /// Ported with prepare.go in a later Phase 1c commit.
    pub async fn space_source_files(
        &self,
        _ctx: &Ctx,
        _run: &Run,
    ) -> Result<HashMap<String, Vec<u8>>, AppError> {
        Err(not_ported("spaceSourceFiles"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_auth_scope_names_the_project() {
        let ws = Uuid::nil();
        assert_eq!(codex_auth_scope(ws, None), ws.to_string());
        assert_eq!(codex_auth_scope(ws, Some(ws)), format!("{ws}/{ws}"));
    }
}
