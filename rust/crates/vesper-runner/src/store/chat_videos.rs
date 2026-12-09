//! Port of the sqlc queries in `server/internal/store/queries/chat_videos.sql` the
//! runs and runner packages call.

use super::models::ChatVideoJob;
use sqlx::PgExecutor;
use uuid::Uuid;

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
