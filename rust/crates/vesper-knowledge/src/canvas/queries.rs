//! The sqlc queries `server/internal/canvas` uses (`store/chat_canvases.sql.go`),
//! copied verbatim with their columns expanded. Each takes a connection so
//! callers can run them inside a transaction.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_db::models::{ChatCanvasComment, ChatCanvasVersion, ChatCanvase};

const CANVAS_COLUMNS: &str =
    "id, session_id, kind, title, created_at, updated_at, promoted_artifact_id, reviewed_seq";
const VERSION_COLUMNS: &str = "id, canvas_id, seq, body, note, author_type, author_id, created_at";
const COMMENT_COLUMNS: &str = "id, canvas_id, parent_id, seq, author_type, author_id, body, anchor, target_lost, status, suggestion, sent_in_message_id, created_at, updated_at";

pub(crate) async fn create_chat_canvas(
    c: &mut PgConnection,
    session_id: Uuid,
    kind: &str,
    title: &str,
) -> sqlx::Result<ChatCanvase> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO chat_canvases (session_id, kind, title) VALUES ($1, $2, $3) RETURNING {CANVAS_COLUMNS}"
    )))
    .bind(session_id)
    .bind(kind)
    .bind(title)
    .fetch_one(c)
    .await
}

pub(crate) async fn create_chat_canvas_version(
    c: &mut PgConnection,
    canvas_id: Uuid,
    seq: i32,
    body: &str,
    note: &str,
    author_type: &str,
    author_id: Uuid,
) -> sqlx::Result<ChatCanvasVersion> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO chat_canvas_versions (canvas_id, seq, body, note, author_type, author_id)
VALUES ($1, $2, $3, $4, $5, $6) RETURNING {VERSION_COLUMNS}"
    )))
    .bind(canvas_id)
    .bind(seq)
    .bind(body)
    .bind(note)
    .bind(author_type)
    .bind(author_id)
    .fetch_one(c)
    .await
}

pub(crate) async fn get_chat_canvas(
    c: &mut PgConnection,
    id: Uuid,
    session_id: Uuid,
) -> sqlx::Result<Option<ChatCanvase>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CANVAS_COLUMNS} FROM chat_canvases WHERE id = $1 AND session_id = $2"
    )))
    .bind(id)
    .bind(session_id)
    .fetch_optional(c)
    .await
}

pub(crate) async fn lock_chat_canvas(
    c: &mut PgConnection,
    id: Uuid,
    session_id: Uuid,
) -> sqlx::Result<Option<ChatCanvase>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CANVAS_COLUMNS} FROM chat_canvases WHERE id = $1 AND session_id = $2 FOR UPDATE"
    )))
    .bind(id)
    .bind(session_id)
    .fetch_optional(c)
    .await
}

pub(crate) async fn latest_chat_canvas_version(
    c: &mut PgConnection,
    canvas_id: Uuid,
) -> sqlx::Result<ChatCanvasVersion> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VERSION_COLUMNS} FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1"
    )))
    .bind(canvas_id)
    .fetch_one(c)
    .await
}

pub(crate) async fn get_chat_canvas_version(
    c: &mut PgConnection,
    canvas_id: Uuid,
    seq: i32,
) -> sqlx::Result<Option<ChatCanvasVersion>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VERSION_COLUMNS} FROM chat_canvas_versions WHERE canvas_id = $1 AND seq = $2"
    )))
    .bind(canvas_id)
    .bind(seq)
    .fetch_optional(c)
    .await
}

pub(crate) async fn touch_chat_canvas(c: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE chat_canvases SET updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

pub(crate) async fn list_chat_canvas_comments(
    c: &mut PgConnection,
    canvas_id: Uuid,
) -> sqlx::Result<Vec<ChatCanvasComment>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COMMENT_COLUMNS} FROM chat_canvas_comments WHERE canvas_id = $1 ORDER BY created_at, id"
    )))
    .bind(canvas_id)
    .fetch_all(c)
    .await
}

pub(crate) async fn get_chat_canvas_comment(
    c: &mut PgConnection,
    id: Uuid,
    canvas_id: Uuid,
) -> sqlx::Result<Option<ChatCanvasComment>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COMMENT_COLUMNS} FROM chat_canvas_comments WHERE id = $1 AND canvas_id = $2"
    )))
    .bind(id)
    .bind(canvas_id)
    .fetch_optional(c)
    .await
}

pub(crate) struct NewCommentRow<'a> {
    pub canvas_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub seq: i32,
    pub author_type: &'a str,
    pub author_id: Uuid,
    pub body: &'a str,
    pub anchor: &'a serde_json::Value,
    pub status: &'a str,
    pub suggestion: Option<&'a str>,
}

pub(crate) async fn create_chat_canvas_comment(
    c: &mut PgConnection,
    r: NewCommentRow<'_>,
) -> sqlx::Result<ChatCanvasComment> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO chat_canvas_comments (canvas_id, parent_id, seq, author_type, author_id, body, anchor, status, suggestion)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {COMMENT_COLUMNS}"
    )))
    .bind(r.canvas_id)
    .bind(r.parent_id)
    .bind(r.seq)
    .bind(r.author_type)
    .bind(r.author_id)
    .bind(r.body)
    .bind(r.anchor)
    .bind(r.status)
    .bind(r.suggestion)
    .fetch_one(c)
    .await
}

pub(crate) async fn reanchor_chat_canvas_comment(
    c: &mut PgConnection,
    id: Uuid,
    anchor: &serde_json::Value,
    seq: i32,
    target_lost: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE chat_canvas_comments SET anchor = $2, seq = $3, target_lost = $4, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(anchor)
    .bind(seq)
    .bind(target_lost)
    .execute(c)
    .await?;
    Ok(())
}

pub(crate) async fn set_chat_canvas_comment_status(
    c: &mut PgConnection,
    id: Uuid,
    status: &str,
) -> sqlx::Result<ChatCanvasComment> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE chat_canvas_comments SET status = $2, updated_at = now() WHERE id = $1 RETURNING {COMMENT_COLUMNS}"
    )))
    .bind(id)
    .bind(status)
    .fetch_one(c)
    .await
}

pub(crate) async fn clear_chat_canvas_comment_suggestion(
    c: &mut PgConnection,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE chat_canvas_comments SET suggestion = NULL, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(c)
    .await?;
    Ok(())
}

pub(crate) async fn delete_chat_canvas_draft_comment(
    c: &mut PgConnection,
    id: Uuid,
    canvas_id: Uuid,
) -> sqlx::Result<u64> {
    let r = sqlx::query(
        "DELETE FROM chat_canvas_comments WHERE id = $1 AND canvas_id = $2 AND status = 'draft'",
    )
    .bind(id)
    .bind(canvas_id)
    .execute(c)
    .await?;
    Ok(r.rows_affected())
}

pub(crate) async fn open_chat_canvas_draft_comments(
    c: &mut PgConnection,
    canvas_id: Uuid,
    ids: &[Uuid],
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "UPDATE chat_canvas_comments SET status = 'open', updated_at = now()
WHERE canvas_id = $1 AND id = ANY($2::uuid[]) AND status = 'draft' RETURNING id",
    )
    .bind(canvas_id)
    .bind(ids)
    .fetch_all(c)
    .await
}
