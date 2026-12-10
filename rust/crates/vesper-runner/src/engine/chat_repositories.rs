//! A coding chat's repositories. Port of
//! `server/internal/runner/chat_repositories.go`.
//!
//! Go reads a checkout's directory from the context (`inRepository`); here
//! it is a `git_dir` argument. `chat_test_environment_script` reads the
//! persona's and space's Nix settings itself (the part of Go's
//! `resolveChatVMDeps` it needs): `vm_deps.go` isn't ported, so it doesn't
//! set the backend's nixpkgs pin as a side effect as Go's does.

use std::collections::HashMap;
use std::fmt::Write as _;

use serde_json::Value;
use sqlx::PgConnection;
use vesper_core::error::AppError;
use vesper_harness::core::TurnResult;

use super::backend::shell_quote;
use super::code_review::is_commit;
use super::codechanges::{CodeChange, apply_code_change_budget};
use super::dependencies::chat_dependency_setup_script;
use super::execution::{Ctx, cancellable, db};
use super::prepare::ChatContextSources;
use super::runner_lifecycle::{RunCtx, Runner};
use super::testenv::test_files_script;
use crate::personas::prgates_policy::{PRESET_OFF, Policy, parse_policy, preset_policy};
use crate::personas::store::get_persona;
use crate::repositories::store::list_repository_sources;
use crate::runs::PURPOSE_CHAT;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::spaces::chat_space_of;
use crate::store::chat as qc;
use crate::store::chat_spaces::get_chat_space_by_id;
use crate::store::models::{ChatRepository, ChatSession, PushRequest};
use crate::store::{code_review as qcr, repositories as qrepo};
use crate::testenv::Recipe;
use crate::vmdeps;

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
    if let Some(sources) = sources {
        let persona = match chat_speaker_id(chat) {
            Some(speaker) => get_persona(&mut *conn, speaker, chat.workspace_id, chat.created_by)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let space = chat_space_of(conn, chat).await?;
        let persona_policy = persona
            .as_ref()
            .map(|p| parse_policy(&p.pr_gates))
            .unwrap_or_else(|| preset_policy(PRESET_OFF));
        let space_policy = space
            .as_ref()
            .map(|sp| parse_policy(&sp.pr_gates))
            .unwrap_or_else(|| preset_policy(PRESET_OFF));
        let effective = Policy::merge_floor(&space_policy, &persona_policy);
        if effective.any_enabled() || persona.is_some() {
            let label = match (&persona, &space) {
                (Some(p), Some(sp)) if space_policy.any_enabled() => {
                    format!("{} + Space {}", p.name, sp.name)
                }
                (Some(p), _) => p.name.clone(),
                (None, Some(sp)) => format!("Space {}", sp.name),
                (None, None) => String::new(),
            };
            let effective_val = effective
                .marshal_json_value()
                .unwrap_or_else(|_| Value::Object(Default::default()));
            let repo_url = chat.repo_url.as_deref().filter(|u| !u.is_empty());
            b.push_str(
                &sources
                    .pr_gates_prompt(&label, &effective_val, repo_url, chat.created_by)
                    .await?,
            );
        }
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
    /// The commit each of the chat's checkouts starts this turn from, by
    /// repository ("" when it has none yet). `None` when they can't be read.
    pub async fn chat_repository_bases(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
    ) -> Option<HashMap<String, String>> {
        let repos = self.chat_repositories_of(ctx, c).await?;
        let mut out = HashMap::new();
        let run_id = c.run.id.to_string();
        for repo in repos {
            out.insert(
                repo.repo_url.clone(),
                self.repository_base(ctx, &run_id, &repo.directory).await,
            );
        }
        Some(out)
    }

    /// `workspaceBase` in a checkout: its HEAD commit, "" when it has none.
    async fn repository_base(&self, ctx: &Ctx, run_id: &str, git_dir: &str) -> String {
        match self
            .git_cmd(
                ctx,
                run_id,
                git_dir,
                None,
                1 << 10,
                &["rev-parse", "--verify", "-q", "HEAD"],
            )
            .await
        {
            Ok((out, _, 0)) => {
                let base = String::from_utf8_lossy(&out).trim().to_string();
                if is_commit(&base) {
                    base
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        }
    }

    /// The chat's repositories, `None` when the chat or they can't be read.
    async fn chat_repositories_of(&self, ctx: &Ctx, c: &RunCtx) -> Option<Vec<ChatRepository>> {
        let chat = cancellable(ctx, async {
            qc::chat_session_for_run(&self.pool, Some(c.run.id))
                .await
                .map_err(db)
        })
        .await
        .ok()??;
        cancellable(ctx, async {
            qrepo::chat_repositories(&self.pool, chat.id)
                .await
                .map_err(db)
        })
        .await
        .ok()
    }

    /// What a coding chat's setup runs after its checkouts: the active
    /// repository's dependency installs, test environment packages and
    /// (with no recipe yet) the files inference reads, or only the
    /// persona's and space's packages. `None` when the chat can't be read.
    pub async fn chat_test_environment_script(&self, ctx: &Ctx, c: &RunCtx) -> Option<String> {
        let chat = cancellable(ctx, async {
            qc::chat_session_for_run(&self.pool, Some(c.run.id))
                .await
                .map_err(db)
        })
        .await
        .ok()??;
        let (nix_on, preinstall) = self.chat_nix_preinstall(ctx, c, &chat).await;
        if let Some(active) = &chat.repo_url {
            let repos = cancellable(ctx, async {
                qrepo::chat_repositories(&self.pool, chat.id)
                    .await
                    .map_err(db)
            })
            .await
            .ok()?;
            if let Some(repo) = repos.iter().find(|r| &r.repo_url == active) {
                let key = self.test_env_repo(ctx, c).await;
                let (mut recipe, found) = self.load_test_env(ctx, c, &key).await;
                let mut nix_script = String::new();
                if nix_on {
                    if !preinstall.is_empty() {
                        recipe = recipe.add_nix_packages(&preinstall).0;
                    }
                    nix_script = recipe.nix_install_script_ordered(&preinstall);
                }
                let infer = if found {
                    String::new()
                } else {
                    test_files_script()
                };
                return Some(format!(
                    "(cd {}\n{}\n{nix_script}{infer})\n",
                    shell_quote(&repo.directory),
                    chat_dependency_setup_script()
                ));
            }
        }
        if !preinstall.is_empty() {
            return Some(
                Recipe::default()
                    .add_nix_packages(&preinstall)
                    .0
                    .nix_install_script(),
            );
        }
        Some(String::new())
    }

    /// Whether the speaking persona may install Nix packages, and the
    /// `nixpkgs#` packages its and the chat's space's settings preinstall
    /// (none when it may not). The part of Go's `resolveChatVMDeps` the test
    /// environment script reads.
    async fn chat_nix_preinstall(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        chat: &ChatSession,
    ) -> (bool, Vec<String>) {
        let mut persona = vmdeps::default_persona_config(true);
        let mut space = vmdeps::default_space_config();
        if c.run.purpose == PURPOSE_CHAT {
            if let Some(speaker) = chat_speaker_id(chat)
                && let Ok(Some(p)) = cancellable(ctx, async {
                    get_persona(&self.pool, speaker, chat.workspace_id, chat.created_by)
                        .await
                        .map_err(db)
                })
                .await
            {
                persona = vmdeps::parse_persona_config(
                    &serde_json::to_vec(&p.vm_deps).unwrap_or_default(),
                    p.can_code,
                );
            }
            if let Some(space_id) = chat.space_id
                && let Ok(Some(sp)) = cancellable(ctx, async {
                    get_chat_space_by_id(&self.pool, space_id).await.map_err(db)
                })
                .await
            {
                space = vmdeps::parse_space_config(
                    &serde_json::to_vec(&sp.vm_deps).unwrap_or_default(),
                );
            }
        }
        if persona.nix_policy == vmdeps::NIX_POLICY_DISABLED {
            return (false, Vec::new());
        }
        let preinstall = space
            .nix_packages
            .iter()
            .chain(&persona.preinstalled_packages)
            .map(|p| format!("nixpkgs#{p}"))
            .collect();
        (true, preinstall)
    }

    /// A coding chat's pushed branches by repository; empty when they can't
    /// be read.
    pub async fn chat_repository_branches(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
    ) -> HashMap<String, Vec<String>> {
        let mut out = HashMap::new();
        let Some(repos) = self.chat_repositories_of(ctx, c).await else {
            return out;
        };
        for repo in repos {
            let branches = self.chat_pushed_branches(ctx, c, &repo.directory).await;
            out.insert(repo.repo_url, branches);
        }
        out
    }

    /// The changes JSON for a coding chat's reply: each checkout's changes
    /// since its base (from `bases`, else its `vesper.base` config), naming
    /// its repository, within one budget. Without repository bases, the
    /// workspace's changes since `code_base`.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_repository_code_changes(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        bases: Option<&HashMap<String, String>>,
        code_base: Option<&str>,
        sensitive: &HashMap<String, String>,
        res: &TurnResult,
        code: i32,
        wait_err: Option<&str>,
    ) -> Vec<u8> {
        let Some(bases) = bases.filter(|b| !b.is_empty()) else {
            return self
                .chat_code_changes(
                    ctx,
                    c,
                    "",
                    code_base.unwrap_or_default(),
                    sensitive,
                    res,
                    code,
                    wait_err,
                )
                .await;
        };
        let Some(repos) = self.chat_repositories_of(ctx, c).await else {
            return b"[]".to_vec();
        };
        let run_id = c.run.id.to_string();
        let mut all: Vec<CodeChange> = Vec::new();
        for repo in &repos {
            let mut base = bases.get(&repo.repo_url).cloned().unwrap_or_default();
            if base.is_empty()
                && let Ok((out, _, 0)) = self
                    .git_cmd(
                        ctx,
                        &run_id,
                        &repo.directory,
                        None,
                        1024,
                        &["config", "--get", "vesper.base"],
                    )
                    .await
            {
                base = String::from_utf8_lossy(&out).trim().to_string();
            }
            if !is_commit(&base) {
                continue;
            }
            let raw = self
                .chat_code_changes(
                    ctx,
                    c,
                    &repo.directory,
                    &base,
                    sensitive,
                    res,
                    code,
                    wait_err,
                )
                .await;
            let mut changes: Vec<CodeChange> = serde_json::from_slice(&raw).unwrap_or_default();
            for ch in &mut changes {
                ch.repository = repo.repo_url.clone();
            }
            all.extend(changes);
        }
        serde_json::to_vec(&apply_code_change_budget(all)).unwrap_or_else(|_| b"[]".to_vec())
    }
}

#[cfg(test)]
#[path = "chat_repositories_tests.rs"]
mod tests;
