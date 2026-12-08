//! Port of the sqlc queries in `server/internal/store/queries/wiki.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

/// `GetNoteByPath` (`wiki.sql`).
pub async fn get_note_by_path<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    viewer: Option<Uuid>,
    path: &str,
) -> sqlx::Result<Option<super::models::Artifact>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, type, title, number, summary, author_type, author_id, current_version_id, search_text, search, created_at, updated_at, path, audience, owner_user_id, persona_direct, persona_paused, chat_session_id, canvas_id, sheet_workbook_id FROM artifacts WHERE artifact_visible(audience, owner_user_id, $2::uuid) AND workspace_id = $1 AND type = 'note' AND lower(path) = lower($3) ORDER BY (audience = 'private') DESC LIMIT 1"#,
    )
        .bind(workspace_id)
        .bind(viewer)
        .bind(path)
        .fetch_optional(db)
        .await
}
