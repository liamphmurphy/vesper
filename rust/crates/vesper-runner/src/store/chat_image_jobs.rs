//! Port of the sqlc queries in `server/internal/store/queries/chat_image_jobs.sql` the
//! runs and runner packages call.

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

/// `ChatImageJobsForTurn` (`chat_image_jobs.sql`).
pub async fn chat_image_jobs_for_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    turn_id: Uuid,
) -> sqlx::Result<Vec<ChatImageJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, run_id, turn_id, chat_id, prompt, model, state, codex_session_id, error, created_at, finished_at, failure_kind, outbox_files, attachment_id, followup_turn_id, reference_roles, harness FROM chat_image_jobs WHERE run_id = $1 AND turn_id = $2 ORDER BY id"#,
    )
    .bind(run_id)
    .bind(turn_id)
    .fetch_all(db)
    .await
}

/// `FailQueuedChatImageJobs` (`chat_image_jobs.sql`): a turn that ends
/// without running its image jobs (its reply failed, or the run was stopped)
/// fails them, so no request is left queued with no result.
pub async fn fail_queued_chat_image_jobs<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    run_id: Uuid,
    turn_id: Uuid,
) -> sqlx::Result<Vec<ChatImageJob>> {
    sqlx::query_as(
        r#"UPDATE chat_image_jobs SET state = 'failed', error = $1::text, failure_kind = 'error', finished_at = now()
WHERE run_id = $2 AND turn_id = $3 AND state = 'queued'
RETURNING id, workspace_id, run_id, turn_id, chat_id, prompt, model, state, codex_session_id, error, created_at, finished_at, failure_kind, outbox_files, attachment_id, followup_turn_id, reference_roles, harness"#,
    )
    .bind(error)
    .bind(run_id)
    .bind(turn_id)
    .fetch_all(db)
    .await
}

/// `LinkChatImageJobAttachment` (`chat_image_jobs.sql`): the chat attachment
/// a job's image became when its turn's reply was stored.
pub async fn link_chat_image_job_attachment<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    attachment_id: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_image_jobs SET attachment_id = $2 WHERE id = $1"#)
        .bind(id)
        .bind(attachment_id)
        .execute(db)
        .await
        .map(|_| ())
}

/// `SetChatImageJobsFollowup` (`chat_image_jobs.sql`): the finished jobs of
/// a turn, reported to the assistant by its image_followup turn.
pub async fn set_chat_image_jobs_followup<'e>(
    db: impl PgExecutor<'e>,
    followup_turn_id: Option<Uuid>,
    run_id: Uuid,
    turn_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_image_jobs SET followup_turn_id = $1
WHERE run_id = $2 AND turn_id = $3 AND state IN ('done', 'failed')"#,
    )
    .bind(followup_turn_id)
    .bind(run_id)
    .bind(turn_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// `StartChatImageJob` (`chat_image_jobs.sql`).
pub async fn start_chat_image_job<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_image_jobs SET state = 'running' WHERE id = $1"#)
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

/// `FinishChatImageJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FinishChatImageJobParams {
    pub state: String,
    pub error: Option<String>,
    pub failure_kind: Option<String>,
    pub outbox_files: Vec<String>,
    pub id: Uuid,
}

/// `FinishChatImageJob` (`chat_image_jobs.sql`): failure_kind is set exactly
/// when the job failed ('moderation' or 'error').
pub async fn finish_chat_image_job<'e>(
    db: impl PgExecutor<'e>,
    p: &FinishChatImageJobParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_image_jobs SET state = $1, error = $2, failure_kind = $3,
  outbox_files = coalesce($4::text[], '{}'), finished_at = now()
WHERE id = $5"#,
    )
    .bind(&p.state)
    .bind(p.error.as_deref())
    .bind(p.failure_kind.as_deref())
    .bind(&p.outbox_files)
    .bind(p.id)
    .execute(db)
    .await
    .map(|_| ())
}

/// `SetChatImageJobSession` (`chat_image_jobs.sql`).
pub async fn set_chat_image_job_session<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    codex_session_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_image_jobs SET codex_session_id = $2 WHERE id = $1"#)
        .bind(id)
        .bind(codex_session_id)
        .execute(db)
        .await
        .map(|_| ())
}

/// Go's `store.ChatImageJobsForFollowupRow`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatImageJobsForFollowupRow {
    pub id: Uuid,
    pub prompt: String,
    pub state: String,
    pub failure_kind: Option<String>,
    pub error: Option<String>,
    pub turn_seq: i32,
    pub attachment_filename: Option<String>,
    pub attachment_content_type: Option<String>,
    pub attachment_blob_key: Option<String>,
}

/// `ChatImageJobsForFollowup` (`chat_image_jobs.sql`): what an
/// image_followup turn reports: each job with its image, if it got one.
pub async fn chat_image_jobs_for_followup<'e>(
    db: impl PgExecutor<'e>,
    followup_turn_id: Option<Uuid>,
) -> sqlx::Result<Vec<ChatImageJobsForFollowupRow>> {
    sqlx::query_as(
        r#"SELECT j.id, j.prompt, j.state, j.failure_kind, j.error, t.seq AS turn_seq,
  a.filename AS attachment_filename, a.content_type AS attachment_content_type, a.blob_key AS attachment_blob_key
FROM chat_image_jobs j
JOIN run_turns t ON t.id = j.turn_id
LEFT JOIN chat_attachments a ON a.id = j.attachment_id
WHERE j.followup_turn_id = $1
ORDER BY j.id"#,
    )
    .bind(followup_turn_id)
    .fetch_all(db)
    .await
}
