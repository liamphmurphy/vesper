//! A coding chat's repositories. Stub until
//! `server/internal/runner/chat_repositories.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use std::collections::HashMap;
use std::fmt::Write as _;

use serde_json::Value;
use sqlx::PgConnection;
use vesper_core::error::AppError;
use vesper_harness::core::TurnResult;

use super::execution::{Ctx, db};
use super::prepare::ChatContextSources;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::personas::store::get_persona;
use crate::repositories::store::list_repository_sources;
use crate::runs::chat_personas::chat_speaker_id;
use crate::store::models::{ChatSession, PushRequest};
use crate::store::{code_review as qcr, repositories as qrepo};

/// The chat's repositories for its turn's instructions, refreshed even when a
/// harness session is resumed (Go `chatRepositoryNote`). The PR gate prompt
/// of the speaking persona comes from `sources`; without them it's left out.
pub async fn chat_repository_note(
    conn: &mut PgConnection,
    sources: Option<&dyn ChatContextSources>,
    chat: &ChatSession,
) -> Result<String, AppError> {
    let repos = qrepo::chat_repositories(&mut *conn, chat.id)
        .await
        .map_err(db)?;
    let saved = list_repository_sources(&mut *conn, chat.workspace_id, chat.created_by)
        .await
        .map_err(db)?;
    let mut b = String::from(
        "\n## Repositories\nGitHub credential access determines which repositories you can work on. Saved sources are discovery shortcuts, never an allowlist. Use search_repositories to find names, and use_repository to attach or select another repository in this conversation. Run its setup_command before working there. Never guess when a short name is ambiguous.\nAll paths below are relative to the workspace root. Keep commands in the correct checkout; read its own AGENTS.md before changing it.\n",
    );
    for repo in &repos {
        let active = if chat.repo_url.as_deref() == Some(repo.repo_url.as_str()) {
            " (active for this turn)"
        } else {
            ""
        };
        let _ = writeln!(
            b,
            "- {} at {}{active}; this chat's branches: {}",
            repo.repo_url,
            repo.directory,
            repo.work_branches.join(", ")
        );
    }
    for (i, source) in saved.iter().enumerate() {
        if i >= 30 {
            b.push_str("More saved sources are available through search_repositories.\n");
            break;
        }
        let kind = if source.kind == "organization" {
            "GitHub owner"
        } else {
            source.kind.as_str()
        };
        let _ = writeln!(b, "- Saved {kind}: {}", source.name);
    }
    if repos.is_empty() {
        b.push_str("No repository selected yet. You can use_repository now.\n");
    }
    b.push_str("Pushing waits for the person: your turn has no credential that can push, so git push and gh writes fail. Commit on a work branch, then call request_push; the person approves the push and pull request on a card. A private repository attached during a turn is cloned for you when the next message starts.\n");
    if let (Some(speaker), Some(sources)) = (chat_speaker_id(chat), sources)
        && let Ok(Some(persona)) =
            get_persona(&mut *conn, speaker, chat.workspace_id, chat.created_by).await
    {
        let repo_url = chat.repo_url.as_deref().filter(|u| !u.is_empty());
        b.push_str(
            &sources
                .pr_gates_prompt(&persona.name, &persona.pr_gates, repo_url, chat.created_by)
                .await?,
        );
    }
    let pushes = qcr::chat_push_requests(&mut *conn, chat.id)
        .await
        .map_err(db)?;
    if !pushes.is_empty() {
        b.push_str("Push requests in this chat, oldest first:\n");
        for p in &pushes {
            let _ = writeln!(
                b,
                "- {} in {}: {}",
                p.branch,
                p.repo_url,
                push_state_note(p)
            );
        }
    }
    Ok(b)
}

/// Says how a push request went, for the persona's next turn.
pub fn push_state_note(p: &PushRequest) -> String {
    match p.state.as_str() {
        "staging" => "staged when this turn ends".into(),
        "pending" => {
            let failed = p
                .gate_report
                .as_ref()
                .filter(|r| r.get("status").and_then(Value::as_str) == Some("failed"))
                .map(|r| {
                    r.get("checks")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter(|c| c.get("status").and_then(Value::as_str) == Some("failed"))
                        .filter_map(|c| c.get("name").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                });
            match failed {
                Some(names) if !names.is_empty() => format!(
                    "waiting for the person to approve (PR quality gates failed: {})",
                    names.join(", ")
                ),
                Some(_) => "waiting for the person to approve (PR quality gates failed)".into(),
                None => "waiting for the person to approve".into(),
            }
        }
        "pushing" => "being pushed".into(),
        "pushed" => match &p.pr_url {
            Some(url) => format!("pushed; pull request {url}"),
            None => "pushed".into(),
        },
        "declined" => match &p.error {
            Some(e) => format!("declined ({e})"),
            None => "declined by the person".into(),
        },
        state => match &p.error {
            Some(e) => format!("failed: {e}"),
            None => state.to_string(),
        },
    }
}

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

    /// A coding chat's pushed branches by repository (Go
    /// `chatRepositoryBranches`). Ported with chat_repositories.go in a later
    /// Phase 1c commit (it needs `chatPushedBranches`); until then none are
    /// reported, so `finish_chat_turn` records no branches.
    pub async fn chat_repository_branches(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
    ) -> HashMap<String, Vec<String>> {
        HashMap::new()
    }

    /// The changes JSON for a coding chat's reply. Ported with
    /// chat_repositories.go in a later Phase 1c commit; until then it is
    /// empty, so no reply carries code changes.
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
    ) -> Vec<u8> {
        Vec::new()
    }
}
