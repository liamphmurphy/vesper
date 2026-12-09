//! Port of the sqlc queries in `server/internal/store/queries/chat_videos.sql` the
//! runs and runner packages call.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

use super::models::{ChatVideoJob, LibraryItem};

/// A `chat_video_frames` row (Go `store.ChatVideoFrame`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatVideoFrame {
    pub job_id: Uuid,
    pub kind: String,
    pub idx: i32,
    pub blob_key: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub source_stamp: String,
    pub updated_at: DateTime<Utc>,
}

/// `CountChatVideoJobsForTurn` (`chat_videos.sql`).
pub async fn count_chat_video_jobs_for_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
    turn_id: Option<Uuid>,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM chat_video_jobs WHERE run_id = $1 AND turn_id = $2"#,
    )
    .bind(run_id)
    .bind(turn_id)
    .fetch_one(db)
    .await
}

/// `CreateChatVideoJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateChatVideoJobParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub title: String,
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub duration_ms: i32,
    pub script_path: String,
}

/// `CreateChatVideoJob` (`chat_videos.sql`).
pub async fn create_chat_video_job<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateChatVideoJobParams,
) -> sqlx::Result<Option<ChatVideoJob>> {
    sqlx::query_as(
        r#"INSERT INTO chat_video_jobs (workspace_id, user_id, chat_id, run_id, turn_id, persona_id, title, width, height, fps, duration_ms, script_path)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at"#,
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.chat_id)
    .bind(p.run_id)
    .bind(p.turn_id)
    .bind(p.persona_id)
    .bind(&p.title)
    .bind(p.width)
    .bind(p.height)
    .bind(p.fps)
    .bind(p.duration_ms)
    .bind(&p.script_path)
    .fetch_optional(db)
    .await
}

/// `SetChatVideoStage`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetChatVideoStageParams {
    pub stage: String,
    pub checks: Option<serde_json::Value>,
    pub script_path: Option<String>,
    pub id: Uuid,
}

/// `SetChatVideoStage` (`chat_videos.sql`).
pub async fn set_chat_video_stage<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatVideoStageParams,
) -> sqlx::Result<Option<ChatVideoJob>> {
    sqlx::query_as(
        r#"UPDATE chat_video_jobs SET stage = $1,
  checks = coalesce($2::jsonb, checks),
  script_path = coalesce($3::text, script_path),
  render_started_at = CASE WHEN $1 IN ('render', 'encode', 'save') THEN coalesce(render_started_at, now()) ELSE render_started_at END,
  updated_at = now()
WHERE id = $4 AND state = 'running'
RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at"#,
    )
    .bind(&p.stage)
    .bind(p.checks.as_ref())
    .bind(p.script_path.as_deref())
    .bind(p.id)
    .fetch_optional(db)
    .await
}

/// `FailChatVideoJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FailChatVideoJobParams {
    pub error: Option<String>,
    pub failure_kind: Option<String>,
    pub error_log: String,
    pub id: Uuid,
}

/// `FailChatVideoJob` (`chat_videos.sql`).
pub async fn fail_chat_video_job<'e>(
    db: impl PgExecutor<'e>,
    p: &FailChatVideoJobParams,
) -> sqlx::Result<Option<ChatVideoJob>> {
    sqlx::query_as(
        r#"UPDATE chat_video_jobs SET state = 'failed', error = $1, failure_kind = $2, error_log = $3, updated_at = now(), finished_at = now()
WHERE id = $4 AND state = 'running'
RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at"#,
    )
    .bind(p.error.as_deref())
    .bind(p.failure_kind.as_deref())
    .bind(&p.error_log)
    .bind(p.id)
    .fetch_optional(db)
    .await
}

/// `LockChatVideoJob` (`chat_videos.sql`).
pub async fn lock_chat_video_job<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    run_id: Option<Uuid>,
) -> sqlx::Result<Option<ChatVideoJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at FROM chat_video_jobs WHERE id = $1 AND run_id = $2 FOR UPDATE"#,
    )
    .bind(id)
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `LinkChatVideoJobsToMessage` (`chat_videos.sql`): puts a turn's videos, and
/// the Library copies of the finished ones, on the reply that turn stored.
pub async fn link_chat_video_jobs_to_message<'e>(
    db: impl PgExecutor<'e>,
    message_id: Option<Uuid>,
    run_id: Option<Uuid>,
    turn_id: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"WITH j AS (
  UPDATE chat_video_jobs SET message_id = $1, updated_at = now()
  WHERE run_id = $2 AND turn_id = $3 AND message_id IS NULL
  RETURNING library_item_id
)
UPDATE library_items SET message_id = $1 WHERE id IN (SELECT library_item_id FROM j WHERE library_item_id IS NOT NULL)"#,
    )
    .bind(message_id)
    .bind(run_id)
    .bind(turn_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// `GetChatVideoJob` (`chat_videos.sql`).
pub async fn get_chat_video_job<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<ChatVideoJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at FROM chat_video_jobs WHERE id = $1 AND workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// `RunningChatVideoJobs` (`chat_videos.sql`): the jobs a run is working on, oldest first.
pub async fn running_chat_video_jobs<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
) -> sqlx::Result<Vec<ChatVideoJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at FROM chat_video_jobs WHERE run_id = $1 AND state = 'running' ORDER BY created_at, id"#,
    )
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// `SetChatVideoProgress`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetChatVideoProgressParams {
    pub frames_done: i32,
    pub frames_total: i32,
    pub stage_note: String,
    pub script_lines: i32,
    pub script_tail: String,
    pub encoding: bool,
    pub id: Uuid,
}

/// `SetChatVideoProgress` (`chat_videos.sql`).
pub async fn set_chat_video_progress<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatVideoProgressParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_video_jobs SET
  frames_done = $1, frames_total = $2, stage_note = $3,
  script_lines = $4, script_tail = $5,
  stage = CASE WHEN stage = 'render' AND $6::boolean THEN 'encode' ELSE stage END,
  updated_at = now()
WHERE id = $7 AND state = 'running'"#,
    )
    .bind(p.frames_done)
    .bind(p.frames_total)
    .bind(&p.stage_note)
    .bind(p.script_lines)
    .bind(&p.script_tail)
    .bind(p.encoding)
    .bind(p.id)
    .execute(db)
    .await?;
    Ok(())
}

/// `FinishChatVideoJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FinishChatVideoJobParams {
    pub id: Uuid,
    pub output_blob_key: Option<String>,
    pub output_filename: Option<String>,
    pub output_content_type: Option<String>,
    pub output_size_bytes: Option<i64>,
    pub output_codec: String,
    pub output_duration_ms: Option<i32>,
    pub library_item_id: Option<Uuid>,
}

/// `FinishChatVideoJob` (`chat_videos.sql`).
pub async fn finish_chat_video_job<'e>(
    db: impl PgExecutor<'e>,
    p: &FinishChatVideoJobParams,
) -> sqlx::Result<Option<ChatVideoJob>> {
    sqlx::query_as(
        r#"UPDATE chat_video_jobs SET state = 'done', output_blob_key = $2, output_filename = $3, output_content_type = $4, output_size_bytes = $5,
  output_codec = $6, output_duration_ms = $7, library_item_id = $8, updated_at = now(), finished_at = now()
WHERE id = $1 AND state = 'running'
RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at"#,
    )
    .bind(p.id)
    .bind(p.output_blob_key.as_deref())
    .bind(p.output_filename.as_deref())
    .bind(p.output_content_type.as_deref())
    .bind(p.output_size_bytes)
    .bind(&p.output_codec)
    .bind(p.output_duration_ms)
    .bind(p.library_item_id)
    .fetch_optional(db)
    .await
}

/// `ChatVideoFrames` (`chat_videos.sql`).
pub async fn chat_video_frames<'e>(
    db: impl PgExecutor<'e>,
    job_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatVideoFrame>> {
    sqlx::query_as(
        r#"SELECT job_id, kind, idx, blob_key, content_type, size_bytes, source_stamp, updated_at FROM chat_video_frames WHERE job_id = ANY($1::uuid[]) ORDER BY job_id, kind, idx"#,
    )
    .bind(job_ids)
    .fetch_all(db)
    .await
}

/// `UpsertChatVideoFrame`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpsertChatVideoFrameParams {
    pub job_id: Uuid,
    pub kind: String,
    pub idx: i32,
    pub blob_key: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub source_stamp: String,
}

/// `UpsertChatVideoFrame` (`chat_videos.sql`): stores a frame, returning the replaced object key or `""`.
pub async fn upsert_chat_video_frame<'e>(
    db: impl PgExecutor<'e>,
    p: &UpsertChatVideoFrameParams,
) -> sqlx::Result<String> {
    sqlx::query_scalar(
        r#"WITH old AS (SELECT blob_key FROM chat_video_frames WHERE job_id = $1 AND kind = $2 AND idx = $3)
INSERT INTO chat_video_frames (job_id, kind, idx, blob_key, content_type, size_bytes, source_stamp)
VALUES ($1, $2, $3, $4, $5, $6, $7)
ON CONFLICT (job_id, kind, idx) DO UPDATE SET blob_key = EXCLUDED.blob_key, content_type = EXCLUDED.content_type,
  size_bytes = EXCLUDED.size_bytes, source_stamp = EXCLUDED.source_stamp, updated_at = now()
RETURNING coalesce((SELECT blob_key FROM old), '')::text AS replaced"#,
    )
    .bind(p.job_id)
    .bind(&p.kind)
    .bind(p.idx)
    .bind(&p.blob_key)
    .bind(&p.content_type)
    .bind(p.size_bytes)
    .bind(&p.source_stamp)
    .fetch_one(db)
    .await
}

/// `GetChatVideoFrame` (`chat_videos.sql`).
pub async fn get_chat_video_frame<'e>(
    db: impl PgExecutor<'e>,
    job_id: Uuid,
    kind: &str,
    idx: i32,
    workspace_id: Uuid,
) -> sqlx::Result<Option<ChatVideoFrame>> {
    sqlx::query_as(
        r#"SELECT f.job_id, f.kind, f.idx, f.blob_key, f.content_type, f.size_bytes, f.source_stamp, f.updated_at FROM chat_video_frames f JOIN chat_video_jobs j ON j.id = f.job_id
WHERE f.job_id = $1 AND f.kind = $2 AND f.idx = $3 AND j.workspace_id = $4"#,
    )
    .bind(job_id)
    .bind(kind)
    .bind(idx)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// `ListChatVideoJobs` (`chat_videos.sql`): a chat's videos, oldest first.
pub async fn list_chat_video_jobs<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Option<Uuid>,
) -> sqlx::Result<Vec<ChatVideoJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, width, height, fps, duration_ms, script_path, script_lines, script_tail, stage, state, checks, frames_done, frames_total, stage_note, render_started_at, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_codec, output_duration_ms, library_item_id, created_at, updated_at, finished_at FROM chat_video_jobs WHERE chat_id = $1 ORDER BY created_at, id"#,
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// `CreateLibraryVideo`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateLibraryVideoParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub title: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
    pub chat_id: Option<Uuid>,
    pub message_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub duration_ms: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub poster_key: Option<String>,
}

/// `CreateLibraryVideo` (`chat_videos.sql`).
pub async fn create_library_video<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLibraryVideoParams,
) -> sqlx::Result<Option<LibraryItem>> {
    sqlx::query_as(
        r#"INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, duration_ms, width, height, poster_key)
VALUES ($1, $2, 'video', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) RETURNING id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp"#,
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(&p.title)
    .bind(&p.filename)
    .bind(&p.content_type)
    .bind(p.size_bytes)
    .bind(&p.blob_key)
    .bind(p.chat_id)
    .bind(p.message_id)
    .bind(p.persona_id)
    .bind(p.duration_ms)
    .bind(p.width)
    .bind(p.height)
    .bind(p.poster_key.as_deref())
    .fetch_optional(db)
    .await
}
