//! Port of the sqlc queries in `server/internal/store/queries/chat_canvases.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

use super::models::ChatCanvasVersion;
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `ListChatCanvases` row (Go `store.ListChatCanvasesRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListChatCanvasesRow {
    pub id: Uuid,
    pub session_id: Uuid,
    pub kind: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub promoted_artifact_id: Option<Uuid>,
    pub reviewed_seq: i32,
    pub seq: i32,
}

/// `ListChatCanvases` (`chat_canvases.sql`).
pub async fn list_chat_canvases<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<Vec<ListChatCanvasesRow>> {
    sqlx::query_as(
        r#"SELECT c.id, c.session_id, c.kind, c.title, c.created_at, c.updated_at, c.promoted_artifact_id, c.reviewed_seq, (SELECT max(v.seq) FROM chat_canvas_versions v WHERE v.canvas_id = c.id)::int AS seq
FROM chat_canvases c WHERE c.session_id = $1 ORDER BY c.created_at, c.id"#,
    )
    .bind(session_id)
    .fetch_all(db)
    .await
}

/// `LatestChatCanvasVersion` (`chat_canvases.sql`).
pub async fn latest_chat_canvas_version<'e>(
    db: impl PgExecutor<'e>,
    canvas_id: Uuid,
) -> sqlx::Result<Option<ChatCanvasVersion>> {
    sqlx::query_as(
        r#"SELECT id, canvas_id, seq, body, note, author_type, author_id, created_at FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1"#,
    )
    .bind(canvas_id)
    .fetch_optional(db)
    .await
}

// @port:chatmisc
