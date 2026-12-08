//! Port of the sqlc queries in `server/internal/store/queries/library.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

use super::models::LibraryItem;
use sqlx::PgExecutor;
use uuid::Uuid;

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

// @port:chatmisc
