//! Port of `server/internal/runs/chat_fork.go`: branching a conversation at
//! a message into an independent chat.

use chrono::{DateTime, Utc};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{lock_chat, one};
use crate::personas::repos::valid_work_branch;
use crate::store::chat::{self as qc, CopyChatMessageForForkParams, CreateForkedChatSessionParams};
use crate::store::models::ChatSession;

const MAX_FORK_TITLE_RUNES: usize = 120;

/// Configures branching an existing conversation at a message.
#[derive(Clone, Debug, Default)]
pub struct ForkChatInput {
    pub message_id: Uuid,
    pub title: String,
    pub branch_repo: bool,
    pub branch_name: String,
}

/// A `chat_repositories` row (Go `store.ChatRepository`).
#[derive(sqlx::FromRow)]
struct ChatRepository {
    repo_url: String,
    directory: String,
    checkpoint_branch: Option<String>,
}

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

pub(super) fn default_fork_title(source: &str) -> String {
    let source = source.trim();
    if source.is_empty() {
        return "Forked chat".to_owned();
    }
    let title = format!("Fork of {source}");
    if title.chars().count() > MAX_FORK_TITLE_RUNES {
        return title
            .chars()
            .take(MAX_FORK_TITLE_RUNES)
            .collect::<String>()
            .trim()
            .to_owned();
    }
    title
}

fn non_empty(s: &Option<String>) -> Option<&String> {
    s.as_ref().filter(|s| !s.is_empty())
}

impl Service {
    /// Creates an independent conversation seeded with the transcript prefix
    /// through `input.message_id`. On coding chats with `branch_repo`,
    /// attached repositories start on a new fork branch seeded from the fork
    /// point's ref.
    pub async fn fork_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        source_chat_id: Uuid,
        mut input: ForkChatInput,
    ) -> Result<ChatSession, AppError> {
        input.title = input.title.trim().to_owned();
        if input.title.chars().count() > 200 {
            return Err(AppError::invalid("title", "must be at most 200 characters"));
        }
        input.branch_name = input.branch_name.trim().to_owned();
        if !input.branch_name.is_empty() {
            if !input.branch_repo {
                return Err(AppError::invalid(
                    "branch_name",
                    "branch_name requires branch_repo=true",
                ));
            }
            if !valid_work_branch(&input.branch_name) {
                return Err(AppError::invalid(
                    "branch_name",
                    "use TYPE/short-description (e.g. feat/my-fork)",
                ));
            }
        }

        let mut tx = self.pool.begin().await.map_err(db)?;
        let source = lock_chat(&mut tx, ws, user, source_chat_id).await?;
        let anchor = qc::get_chat_message_by_id(&mut *tx, input.message_id, source.id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let msgs = qc::list_chat_messages_up_to_seq(&mut *tx, source.id, anchor.seq)
            .await
            .map_err(db)?;
        let title = if input.title.is_empty() {
            default_fork_title(&source.title)
        } else {
            input.title.clone()
        };
        let last_message_at: Option<DateTime<Utc>> = msgs.last().map(|m| m.created_at);
        let mut forked = one(qc::create_forked_chat_session(
            &mut *tx,
            &CreateForkedChatSessionParams {
                workspace_id: source.workspace_id,
                title,
                created_by: user,
                agent_id: source.agent_id,
                harness: source.harness.clone(),
                model: source.model.clone(),
                effort: source.effort.clone(),
                auto_model: source.auto_model,
                persona_id: source.persona_id,
                speaker_persona_id: source.speaker_persona_id,
                repo_url: source.repo_url.clone(),
                commit_email: source.commit_email.clone(),
                space_id: source.space_id,
                connector_ids: source.connector_ids.clone(),
                secret_ids: source.secret_ids.clone(),
                auto_rollover_tokens: source.auto_rollover_tokens,
                forked_from_chat_id: Some(source.id),
                forked_from_message_id: Some(anchor.id),
                last_message_at,
            },
        )
        .await)?;
        let parts = qc::chat_participants(&mut *tx, &[source.id])
            .await
            .map_err(db)?;
        for p in parts {
            qc::add_chat_participant(&mut *tx, forked.id, p.persona_id)
                .await
                .map_err(db)?;
        }

        let mut latest_branch: Option<String> = None;
        let mut latest_sha: Option<String> = None;
        for (i, m) in msgs.iter().enumerate() {
            let or_empty = |v: &serde_json::Value| match v {
                serde_json::Value::Null => serde_json::json!([]),
                v => v.clone(),
            };
            one(qc::copy_chat_message_for_fork(
                &mut *tx,
                &CopyChatMessageForForkParams {
                    session_id: forked.id,
                    seq: i as i64 + 1,
                    role: m.role.clone(),
                    body_md: m.body_md.clone(),
                    harness: m.harness.clone(),
                    model: m.model.clone(),
                    context_refs: or_empty(&m.context_refs),
                    citations: or_empty(&m.citations),
                    code_changes: or_empty(&m.code_changes),
                    persona_id: m.persona_id,
                    git_branch: m.git_branch.clone(),
                    git_commit_sha: m.git_commit_sha.clone(),
                },
            )
            .await)?;
            if let Some(b) = non_empty(&m.git_branch) {
                latest_branch = Some(b.clone());
            }
            if let Some(s) = non_empty(&m.git_commit_sha) {
                latest_sha = Some(s.clone());
            }
        }
        if !msgs.is_empty() {
            let n = msgs.len() as i64;
            qc::mark_chat_read(&mut *tx, n, forked.id)
                .await
                .map_err(db)?;
            forked.last_read_seq = n;
        }

        // ChatRepositories (repositories.sql).
        let repos: Vec<ChatRepository> = sqlx::query_as(
            "SELECT repo_url, directory, checkpoint_branch FROM chat_repositories WHERE chat_id = $1 ORDER BY directory",
        )
        .bind(source.id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        let mut fork_branch = input.branch_name.clone();
        if input.branch_repo && fork_branch.is_empty() {
            fork_branch = format!("feat/fork-{}", &forked.id.to_string()[..8]);
        }
        for r in &repos {
            if input.branch_repo {
                let mut start_ref: Option<String> = None;
                let is_primary =
                    source.repo_url.as_deref() == Some(r.repo_url.as_str()) || repos.len() == 1;
                if is_primary {
                    start_ref = latest_sha.clone().or_else(|| latest_branch.clone());
                }
                if start_ref.is_none() {
                    start_ref = non_empty(&r.checkpoint_branch).cloned();
                }
                // AttachChatRepositoryWithFork.
                sqlx::query(
                    "INSERT INTO chat_repositories (chat_id, repo_url, directory, checkpoint_branch, fork_branch)
                     VALUES ($1, $2, $3, $4, $5)
                     ON CONFLICT (chat_id, repo_url) DO UPDATE
                     SET checkpoint_branch = excluded.checkpoint_branch, fork_branch = excluded.fork_branch",
                )
                .bind(forked.id)
                .bind(&r.repo_url)
                .bind(&r.directory)
                .bind(start_ref)
                .bind(&fork_branch)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            } else {
                // AttachChatRepository.
                sqlx::query(
                    "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, $3)
                     ON CONFLICT (chat_id, repo_url) DO UPDATE SET repo_url = excluded.repo_url",
                )
                .bind(forked.id)
                .bind(&r.repo_url)
                .bind(&r.directory)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(forked)
    }
}

#[cfg(test)]
#[path = "chat_fork_tests.rs"]
mod tests;
