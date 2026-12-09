//! Port of the sqlc queries in `server/internal/store/queries/chat_audio.sql` the
//! runs and runner packages call.

use super::models::ChatAudioJob;
use sqlx::PgExecutor;
use uuid::Uuid;

/// `CountChatAudioJobsForTurn` (`chat_audio.sql`).
pub async fn count_chat_audio_jobs_for_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
    turn_id: Option<Uuid>,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM chat_audio_jobs WHERE run_id = $1 AND turn_id = $2"#,
    )
    .bind(run_id)
    .bind(turn_id)
    .fetch_one(db)
    .await
}

/// `CreateChatAudioJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateChatAudioJobParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub title: String,
    pub duration_ms: i32,
    pub script_path: String,
    pub method: String,
}

/// `CreateChatAudioJob` (`chat_audio.sql`).
pub async fn create_chat_audio_job<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateChatAudioJobParams,
) -> sqlx::Result<Option<ChatAudioJob>> {
    sqlx::query_as(
        r#"INSERT INTO chat_audio_jobs (workspace_id, user_id, chat_id, run_id, turn_id, persona_id, title, duration_ms, script_path, method)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, duration_ms, script_path, method, stage, state, checks, percent, stage_note, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_duration_ms, library_item_id, created_at, updated_at, finished_at, source_kind, provider_id, prompt, lyrics, instrumental, error_kind"#,
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.chat_id)
    .bind(p.run_id)
    .bind(p.turn_id)
    .bind(p.persona_id)
    .bind(&p.title)
    .bind(p.duration_ms)
    .bind(&p.script_path)
    .bind(&p.method)
    .fetch_optional(db)
    .await
}

/// `SetChatAudioStage`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetChatAudioStageParams {
    pub stage: String,
    pub checks: Option<serde_json::Value>,
    pub script_path: Option<String>,
    pub method: Option<String>,
    pub id: Uuid,
}

/// `SetChatAudioStage` (`chat_audio.sql`).
pub async fn set_chat_audio_stage<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatAudioStageParams,
) -> sqlx::Result<Option<ChatAudioJob>> {
    sqlx::query_as(
        r#"UPDATE chat_audio_jobs SET stage = $1,
  checks = coalesce($2::jsonb, checks),
  script_path = coalesce($3::text, script_path),
  method = coalesce($4::text, method),
  updated_at = now()
WHERE id = $5 AND state = 'running'
RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, duration_ms, script_path, method, stage, state, checks, percent, stage_note, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_duration_ms, library_item_id, created_at, updated_at, finished_at, source_kind, provider_id, prompt, lyrics, instrumental, error_kind"#,
    )
    .bind(&p.stage)
    .bind(p.checks.as_ref())
    .bind(p.script_path.as_deref())
    .bind(p.method.as_deref())
    .bind(p.id)
    .fetch_optional(db)
    .await
}

/// `FailChatAudioJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FailChatAudioJobParams {
    pub error: Option<String>,
    pub failure_kind: Option<String>,
    pub error_log: String,
    pub id: Uuid,
}

/// `FailChatAudioJob` (`chat_audio.sql`).
pub async fn fail_chat_audio_job<'e>(
    db: impl PgExecutor<'e>,
    p: &FailChatAudioJobParams,
) -> sqlx::Result<Option<ChatAudioJob>> {
    sqlx::query_as(
        r#"UPDATE chat_audio_jobs SET state = 'failed', error = $1, failure_kind = $2, error_log = $3, updated_at = now(), finished_at = now()
WHERE id = $4 AND state = 'running'
RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, duration_ms, script_path, method, stage, state, checks, percent, stage_note, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_duration_ms, library_item_id, created_at, updated_at, finished_at, source_kind, provider_id, prompt, lyrics, instrumental, error_kind"#,
    )
    .bind(p.error.as_deref())
    .bind(p.failure_kind.as_deref())
    .bind(&p.error_log)
    .bind(p.id)
    .fetch_optional(db)
    .await
}

/// `LockChatAudioJob` (`chat_audio.sql`).
pub async fn lock_chat_audio_job<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    run_id: Option<Uuid>,
) -> sqlx::Result<Option<ChatAudioJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, duration_ms, script_path, method, stage, state, checks, percent, stage_note, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_duration_ms, library_item_id, created_at, updated_at, finished_at, source_kind, provider_id, prompt, lyrics, instrumental, error_kind FROM chat_audio_jobs WHERE id = $1 AND run_id = $2 FOR UPDATE"#,
    )
    .bind(id)
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `LinkChatAudioJobsToMessage` (`chat_audio.sql`): puts a turn's audio, and
/// the Library copies of the finished ones, on the reply that turn stored.
pub async fn link_chat_audio_jobs_to_message<'e>(
    db: impl PgExecutor<'e>,
    message_id: Option<Uuid>,
    run_id: Option<Uuid>,
    turn_id: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"WITH j AS (
  UPDATE chat_audio_jobs SET message_id = $1, updated_at = now()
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

/// `RunningChatAudioJobs` (`chat_audio.sql`): the code-rendered jobs a run is
/// working on, oldest first.
pub async fn running_chat_audio_jobs<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
) -> sqlx::Result<Vec<ChatAudioJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, duration_ms, script_path, method, stage, state, checks, percent, stage_note, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_duration_ms, library_item_id, created_at, updated_at, finished_at, source_kind, provider_id, prompt, lyrics, instrumental, error_kind FROM chat_audio_jobs WHERE run_id = $1 AND state = 'running' AND source_kind = 'code' ORDER BY created_at, id"#,
    )
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// `SetChatAudioProgress` (`chat_audio.sql`): what the runner read from the
/// job's progress.json (the caller skips it when nothing changed: every
/// statement notifies).
pub async fn set_chat_audio_progress<'e>(
    db: impl PgExecutor<'e>,
    percent: i32,
    stage_note: &str,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_audio_jobs SET percent = $1, stage_note = $2, updated_at = now()
WHERE id = $3 AND state = 'running'"#,
    )
    .bind(percent)
    .bind(stage_note)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

/// `FinishChatAudioJob`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FinishChatAudioJobParams {
    pub id: Uuid,
    pub output_blob_key: Option<String>,
    pub output_filename: Option<String>,
    pub output_content_type: Option<String>,
    pub output_size_bytes: Option<i64>,
    pub output_duration_ms: Option<i32>,
    pub library_item_id: Option<Uuid>,
}

/// `FinishChatAudioJob` (`chat_audio.sql`): the runner stored the finished
/// file. `None` (Go's `pgx.ErrNoRows`) when the job isn't running anymore.
pub async fn finish_chat_audio_job<'e>(
    db: impl PgExecutor<'e>,
    p: &FinishChatAudioJobParams,
) -> sqlx::Result<Option<ChatAudioJob>> {
    sqlx::query_as(
        r#"UPDATE chat_audio_jobs SET state = 'done', percent = 100, output_blob_key = $2, output_filename = $3, output_content_type = $4, output_size_bytes = $5,
  output_duration_ms = $6, library_item_id = $7, updated_at = now(), finished_at = now()
WHERE id = $1 AND state = 'running'
RETURNING id, workspace_id, user_id, chat_id, run_id, turn_id, message_id, persona_id, title, duration_ms, script_path, method, stage, state, checks, percent, stage_note, error, failure_kind, error_log, output_blob_key, output_filename, output_content_type, output_size_bytes, output_duration_ms, library_item_id, created_at, updated_at, finished_at, source_kind, provider_id, prompt, lyrics, instrumental, error_kind"#,
    )
    .bind(p.id)
    .bind(p.output_blob_key.as_deref())
    .bind(p.output_filename.as_deref())
    .bind(p.output_content_type.as_deref())
    .bind(p.output_size_bytes)
    .bind(p.output_duration_ms)
    .bind(p.library_item_id)
    .fetch_optional(db)
    .await
}
