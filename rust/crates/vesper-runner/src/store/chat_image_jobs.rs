//! Port of the sqlc queries in `server/internal/store/queries/chat_image_jobs.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

use super::models::{ChatImageJob, RunTurn};
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// `RunningChatTurn` (`chat_image_jobs.sql`).
pub async fn running_chat_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<RunTurn>> {
    sqlx::query_as(
        r#"SELECT id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken FROM run_turns WHERE run_id = $1 AND status = 'running' ORDER BY seq DESC LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `RunningChatImageJobs` (`chat_image_jobs.sql`).
pub async fn running_chat_image_jobs<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<ChatImageJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, run_id, turn_id, chat_id, prompt, model, state, codex_session_id, error, created_at, finished_at, failure_kind, outbox_files, attachment_id, followup_turn_id, reference_roles, harness FROM chat_image_jobs WHERE run_id = $1 AND state = 'running'"#,
    )
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// `CountChatImageJobsForTurn` (`chat_image_jobs.sql`).
pub async fn count_chat_image_jobs_for_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    turn_id: Uuid,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM chat_image_jobs WHERE run_id = $1 AND turn_id = $2"#,
    )
    .bind(run_id)
    .bind(turn_id)
    .fetch_one(db)
    .await
}

/// `CreateChatImageJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateChatImageJobParams {
    pub workspace_id: Uuid,
    pub run_id: Uuid,
    pub turn_id: Uuid,
    pub chat_id: Uuid,
    pub prompt: String,
    pub model: String,
    pub harness: String,
    pub reference_roles: Vec<String>,
}

/// `CreateChatImageJob` (`chat_image_jobs.sql`).
pub async fn create_chat_image_job<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateChatImageJobParams,
) -> sqlx::Result<Option<ChatImageJob>> {
    sqlx::query_as(
        r#"INSERT INTO chat_image_jobs (workspace_id, run_id, turn_id, chat_id, prompt, model, harness, reference_roles)
VALUES ($1, $2, $3, $4, $5, $6, $7, coalesce($8::text[], '{}')) RETURNING id, workspace_id, run_id, turn_id, chat_id, prompt, model, state, codex_session_id, error, created_at, finished_at, failure_kind, outbox_files, attachment_id, followup_turn_id, reference_roles, harness"#,
    )
    .bind(p.workspace_id)
    .bind(p.run_id)
    .bind(p.turn_id)
    .bind(p.chat_id)
    .bind(&p.prompt)
    .bind(&p.model)
    .bind(&p.harness)
    .bind(&p.reference_roles)
    .fetch_optional(db)
    .await
}

/// A `RecentChatImagePrompts` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RecentChatImagePromptsRow {
    pub prompt: String,
    pub created_at: DateTime<Utc>,
}

/// `RecentChatImagePrompts` (`chat_image_jobs.sql`).
pub async fn recent_chat_image_prompts<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    row_limit: i32,
) -> sqlx::Result<Vec<RecentChatImagePromptsRow>> {
    sqlx::query_as(
        r#"SELECT prompt, created_at FROM chat_image_jobs
WHERE chat_id = $1 AND state = 'done'
ORDER BY created_at DESC, id DESC LIMIT $2"#,
    )
    .bind(chat_id)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

// @port:chatmisc
