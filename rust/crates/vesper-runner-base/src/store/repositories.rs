//! Queries on the repositories tables, called by the runs and runner modules.

use super::models::ChatRepository;
use sqlx::PgExecutor;
use uuid::Uuid;

/// `ChatRepositories` (`repositories.sql`).
pub async fn chat_repositories<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ChatRepository>> {
    sqlx::query_as(
        r#"SELECT chat_id, repo_url, directory, work_branches, checkpoint_branch, fork_branch FROM chat_repositories WHERE chat_id = $1 ORDER BY directory"#,
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// `AttachChatRepository` (`repositories.sql`).
pub async fn attach_chat_repository<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    repo_url: &str,
    directory: &str,
) -> sqlx::Result<Option<super::models::ChatRepository>> {
    sqlx::query_as(
        r#"INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, $3)
ON CONFLICT (chat_id, repo_url) DO UPDATE SET repo_url = excluded.repo_url RETURNING chat_id, repo_url, directory, work_branches, checkpoint_branch, fork_branch"#,
    )
        .bind(chat_id)
        .bind(repo_url)
        .bind(directory)
        .fetch_optional(db)
        .await
}

/// `ClearPendingChatRepository` (`repositories.sql`).
pub async fn clear_pending_chat_repository<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_sessions SET pending_repo_url = NULL WHERE id = $1"#)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// `ActivateChatRepository` (`repositories.sql`).
pub async fn activate_chat_repository<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    repo_url: &str,
) -> sqlx::Result<Option<super::models::ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET repo_url = r.repo_url, work_branches = r.work_branches, revision = revision + 1, updated_at = now()
FROM chat_repositories r WHERE chat_sessions.id = $1 AND r.chat_id = chat_sessions.id AND r.repo_url = $2
RETURNING chat_sessions.id, chat_sessions.workspace_id, chat_sessions.title, chat_sessions.created_by, chat_sessions.agent_id, chat_sessions.harness, chat_sessions.model, chat_sessions.current_run_id, chat_sessions.state, chat_sessions.archived, chat_sessions.revision, chat_sessions.created_at, chat_sessions.updated_at, chat_sessions.last_message_at, chat_sessions.persona_id, chat_sessions.repo_url, chat_sessions.effort, chat_sessions.speaker_persona_id, chat_sessions.queued_persona_ids, chat_sessions.relay_turns, chat_sessions.relay_limit, chat_sessions.interrupt_message_id, chat_sessions.last_read_seq, chat_sessions.hidden, chat_sessions.connector_ids, chat_sessions.space_id, chat_sessions.work_branches, chat_sessions.commit_email, chat_sessions.secret_ids, chat_sessions.temporary, chat_sessions.pending_repo_url, chat_sessions.parent_chat_id, chat_sessions.auto_model, chat_sessions.anchor_message_id, chat_sessions.second_opinion, chat_sessions.last_assistant_seq, chat_sessions.compact_pending, chat_sessions.compact_focus, chat_sessions.auto_rollover_tokens, chat_sessions.forked_from_chat_id, chat_sessions.forked_from_message_id, chat_sessions.parent_coordinator_chat_id, chat_sessions.coordinator_state, chat_sessions.coordinator_brief, chat_sessions.coordinator_tier, chat_sessions.coordinator_resolution_note, chat_sessions.coordinator_digest, chat_sessions.token_budget_cap, chat_sessions.budget_paused_reason, chat_sessions.backend_override, chat_sessions.host_node_id, chat_sessions.host_approval_mode, chat_sessions.host_tool_allows, chat_sessions.preparation_expires_at, chat_sessions.plan_mode, chat_sessions.is_stream, chat_sessions.stream_session_rolled_at"#,
    )
        .bind(id)
        .bind(repo_url)
        .fetch_optional(db)
        .await
}

/// `SaveRepositoryBranches` (`repositories.sql`).
pub async fn save_repository_branches<'e>(
    db: impl PgExecutor<'e>,
    branches: &[String],
    chat_id: Uuid,
    repo_url: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_repositories SET work_branches = (
 SELECT coalesce(array_agg(b ORDER BY first), '{}') FROM (
  SELECT b, min(n) AS first FROM unnest(work_branches || $1::text[]) WITH ORDINALITY AS t(b,n)
  GROUP BY b ORDER BY first LIMIT 50
 ) kept
) WHERE chat_id = $2 AND repo_url = $3"#,
    )
    .bind(branches)
    .bind(chat_id)
    .bind(repo_url)
    .execute(db)
    .await
    .map(|_| ())
}

/// `RefreshChatRepositoryBranches` (`repositories.sql`).
pub async fn refresh_chat_repository_branches<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_sessions SET work_branches = r.work_branches FROM chat_repositories r
WHERE chat_sessions.id = $1 AND r.chat_id = chat_sessions.id AND r.repo_url = chat_sessions.repo_url"#,
    )
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

/// `SetRepositoryCheckpoint` (`repositories.sql`).
pub async fn set_repository_checkpoint<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    repo_url: &str,
    checkpoint_branch: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_repositories SET checkpoint_branch = $3 WHERE chat_id = $1 AND repo_url = $2"#,
    )
    .bind(chat_id)
    .bind(repo_url)
    .bind(checkpoint_branch)
    .execute(db)
    .await
    .map(|_| ())
}
