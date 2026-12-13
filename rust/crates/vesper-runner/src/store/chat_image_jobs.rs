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
    pub attachment_id: Option<Uuid>,
    pub attachment_size_bytes: Option<i64>,
}

/// `ChatImageJobsForFollowup` (`chat_image_jobs.sql`): what an
/// image_followup turn reports: each job with its image, if it got one.
pub async fn chat_image_jobs_for_followup<'e>(
    db: impl PgExecutor<'e>,
    followup_turn_id: Option<Uuid>,
) -> sqlx::Result<Vec<ChatImageJobsForFollowupRow>> {
    sqlx::query_as(
        r#"SELECT j.id, j.prompt, j.state, j.failure_kind, j.error, t.seq AS turn_seq,
  a.filename AS attachment_filename, a.content_type AS attachment_content_type, a.blob_key AS attachment_blob_key,
  a.id AS attachment_id, a.size_bytes::bigint AS attachment_size_bytes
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

/// The `codex_session_id` the control plane's chat image worker
/// (`engine/chat_image_worker.rs`) marks the jobs it claims with: a Gemini or
/// refused job has no harness thread, and the mark tells the worker's jobs
/// apart from ones the legacy runner settled.
pub const CONTROL_PLANE_IMAGE_SESSION: &str = "vesper-control-plane";

/// Turns that settled on the Node Link path with image jobs still queued.
/// A turn qualifies once its settlement wrote a reply or notice (any non-user
/// message on the turn), or `grace_secs` after it ended when it wrote none,
/// so the worker never races `persist_turn_completion`. Runs on harnesses in
/// `skip_harnesses` (inline image generation) are never touched. The legacy
/// runner fails a turn's queued jobs in the same transaction that finishes
/// it, so its turns never match.
pub async fn settled_turns_with_queued_chat_image_jobs<'e>(
    db: impl PgExecutor<'e>,
    skip_harnesses: &[String],
    grace_secs: f64,
    row_limit: i64,
) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
    sqlx::query_as(
        r#"SELECT j.run_id, j.turn_id FROM chat_image_jobs j
JOIN run_turns t ON t.id = j.turn_id
JOIN runs r ON r.id = j.run_id
WHERE j.state = 'queued' AND t.status = 'done'
  AND NOT (r.harness = ANY($1::text[]))
  AND (EXISTS (SELECT 1 FROM chat_messages m WHERE m.run_turn_id = t.id AND m.role <> 'user')
       OR t.ended_at < now() - make_interval(secs => $2))
GROUP BY j.run_id, j.turn_id
ORDER BY min(t.ended_at)
LIMIT $3"#,
    )
    .bind(skip_harnesses)
    .bind(grace_secs)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

/// Turns whose control-plane image jobs all finished but that have no
/// image_followup turn yet: a worker that stopped between the last job and
/// the follow-up (or recovered an interrupted job) finishes them here.
/// Bounded to turns that ended within `max_age_secs`.
pub async fn settled_turns_awaiting_chat_image_followup<'e>(
    db: impl PgExecutor<'e>,
    skip_harnesses: &[String],
    max_age_secs: f64,
    row_limit: i64,
) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
    sqlx::query_as(
        r#"SELECT j.run_id, j.turn_id FROM chat_image_jobs j
JOIN run_turns t ON t.id = j.turn_id
JOIN runs r ON r.id = j.run_id
WHERE t.status = 'done' AND t.trigger <> 'image_followup'
  AND t.ended_at > now() - make_interval(secs => $2)
  AND NOT (r.harness = ANY($1::text[]))
GROUP BY j.run_id, j.turn_id
HAVING bool_and(j.state IN ('done', 'failed')) AND bool_and(j.followup_turn_id IS NULL)
  AND bool_or(j.codex_session_id = $4)
LIMIT $3"#,
    )
    .bind(skip_harnesses)
    .bind(max_age_secs)
    .bind(row_limit)
    .bind(CONTROL_PLANE_IMAGE_SESSION)
    .fetch_all(db)
    .await
}

/// Claims a queued job for the control plane's worker (`queued` →
/// `running`, marked [`CONTROL_PLANE_IMAGE_SESSION`]); `false` when another
/// claimed or settled it first.
pub async fn claim_chat_image_job<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query(
        r#"UPDATE chat_image_jobs SET state = 'running', codex_session_id = $2
WHERE id = $1 AND state = 'queued'"#,
    )
    .bind(id)
    .bind(CONTROL_PLANE_IMAGE_SESSION)
    .execute(db)
    .await
    .map(|r| r.rows_affected() == 1)
}

/// The advisory lock class the worker holds, per turn (`hashtext(turn_id)`),
/// for as long as it works on a turn's jobs. The lock lives on the worker's
/// own connection, so it ends with the worker's process: a `running` job
/// whose turn lock nobody holds was interrupted.
pub const CHAT_IMAGE_TURN_LOCK_CLASS: i32 = 0x5653_4349; // "VSCI"

/// Fails control-plane jobs left `running` by a worker that died mid-job
/// (`FailStaleChatImageJobs` for the control plane): only those whose turn's
/// advisory lock no live worker holds.
pub async fn fail_interrupted_control_plane_chat_image_jobs<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Vec<ChatImageJob>> {
    sqlx::query_as(
        r#"UPDATE chat_image_jobs j SET state = 'failed', error = 'interrupted', failure_kind = 'error', finished_at = now()
FROM run_turns t
WHERE t.id = j.turn_id AND t.status = 'done' AND j.state = 'running' AND j.codex_session_id = $1
  AND pg_try_advisory_xact_lock($2, hashtext(j.turn_id::text))
RETURNING j.id, j.workspace_id, j.run_id, j.turn_id, j.chat_id, j.prompt, j.model, j.state, j.codex_session_id, j.error, j.created_at, j.finished_at, j.failure_kind, j.outbox_files, j.attachment_id, j.followup_turn_id, j.reference_roles, j.harness"#,
    )
    .bind(CONTROL_PLANE_IMAGE_SESSION)
    .bind(CHAT_IMAGE_TURN_LOCK_CLASS)
    .fetch_all(db)
    .await
}

/// The newest assistant reply a turn stored, which its images attach to.
pub async fn turn_assistant_message_id<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    turn_id: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        r#"SELECT id FROM chat_messages WHERE session_id = $1 AND run_turn_id = $2 AND role = 'assistant'
ORDER BY seq DESC LIMIT 1"#,
    )
    .bind(session_id)
    .bind(turn_id)
    .fetch_optional(db)
    .await
}
