//! Port of the sqlc queries in `server/internal/store/queries/library.sql` the
//! runs and runner packages call.

use super::models::LibraryItem;
use sqlx::PgExecutor;
use uuid::Uuid;

/// `CreateLibraryItem`'s parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateLibraryItemParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub title: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
    pub chat_id: Option<Uuid>,
    pub message_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
}

/// CreateLibraryItem.
pub async fn create_library_item<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLibraryItemParams,
) -> sqlx::Result<Option<LibraryItem>> {
    sqlx::query_as(r#"INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp"#)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(&p.kind)
        .bind(&p.title)
        .bind(&p.filename)
        .bind(&p.content_type)
        .bind(p.size_bytes)
        .bind(&p.blob_key)
        .bind(p.chat_id)
        .bind(p.message_id)
        .bind(p.persona_id)
        .fetch_optional(db)
        .await
}

/// `LibraryReferences` (`library.sql`).
pub async fn library_references<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    persona_id: Option<Uuid>,
) -> sqlx::Result<Vec<LibraryItem>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp FROM library_items
WHERE workspace_id = $1 AND user_id = $2
  AND (reference = 'self' OR (reference = 'persona' AND reference_persona_id = $3::uuid))
ORDER BY reference"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(persona_id)
    .fetch_all(db)
    .await
}

/// `CreateLibraryAudio`'s parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateLibraryAudioParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub title: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
    pub source: String,
    pub chat_id: Option<Uuid>,
    pub message_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub duration_ms: Option<i32>,
    pub peaks: Option<Vec<u8>>,
    pub method: String,
}

/// `CreateLibraryAudio` (`library.sql`): an audio file, uploaded by the
/// person or rendered by a persona in a chat. peaks and duration_ms are NULL
/// for a format the server can't decode.
pub async fn create_library_audio<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLibraryAudioParams,
) -> sqlx::Result<Option<LibraryItem>> {
    sqlx::query_as(r#"INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source, chat_id, message_id, persona_id, duration_ms, peaks, method)
VALUES ($1, $2, 'audio', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) RETURNING id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp"#)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(&p.title)
        .bind(&p.filename)
        .bind(&p.content_type)
        .bind(p.size_bytes)
        .bind(&p.blob_key)
        .bind(&p.source)
        .bind(p.chat_id)
        .bind(p.message_id)
        .bind(p.persona_id)
        .bind(p.duration_ms)
        .bind(p.peaks.as_deref())
        .bind(&p.method)
        .fetch_optional(db)
        .await
}
