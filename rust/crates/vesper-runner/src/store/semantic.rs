//! Port of the sqlc queries in `server/internal/store/queries/semantic.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

/// A `GetRecordingForContext` row (Go `store.GetRecordingForContextRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetRecordingForContextRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub title: String,
    pub source_kind: String,
    pub status: String,
    pub duration_ms: i64,
    pub transcript_text: String,
    pub summary_md: String,
    pub action_items_json: serde_json::Value,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// `GetRecordingForContext` (`semantic.sql`).
pub async fn get_recording_for_context<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<GetRecordingForContextRow>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, title, source_kind, status, duration_ms,
       transcript_text, summary_md, action_items_json, started_at, updated_at
FROM meeting_recordings
WHERE id = $1 AND workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// A `GetMailLogForContext` row (Go `store.GetMailLogForContextRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetMailLogForContextRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub from_email: String,
    pub from_name: String,
    pub subject: String,
    pub source_folder: String,
    pub target_folder: String,
    pub action: String,
    pub reason: String,
    pub snippet: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// `GetMailLogForContext` (`semantic.sql`).
pub async fn get_mail_log_for_context<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<GetMailLogForContextRow>> {
    sqlx::query_as(
        r#"SELECT l.id, a.workspace_id, a.user_id, l.from_email, l.from_name, l.subject,
       l.source_folder, l.target_folder, l.action, l.reason,
       coalesce(q.snippet, '')::text AS snippet,
       l.created_at
FROM mail_triage_log l
JOIN mail_accounts a ON a.id = l.account_id
LEFT JOIN mail_triage_queue q
  ON q.account_id = l.account_id
 AND q.uid_validity = l.uid_validity
 AND q.imap_uid = l.imap_uid
WHERE l.id = $1 AND a.workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// A `GetCalendarEventForContext` row (Go `store.GetCalendarEventForContextRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetCalendarEventForContextRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub calendar_name: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    pub url: String,
    pub start_at: chrono::DateTime<chrono::Utc>,
    pub end_at: chrono::DateTime<chrono::Utc>,
    pub all_day: bool,
    pub status: String,
    pub attendees_json: serde_json::Value,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// `GetCalendarEventForContext` (`semantic.sql`).
pub async fn get_calendar_event_for_context<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<GetCalendarEventForContextRow>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, calendar_name, title, notes, location, url,
       start_at, end_at, all_day, status, attendees_json, updated_at
FROM calendar_events
WHERE id = $1 AND workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// A `GetReaderAnnotationForContext` row (Go `store.GetReaderAnnotationForContextRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetReaderAnnotationForContextRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub source_kind: String,
    pub source_id: String,
    pub source_title: String,
    pub source_url: String,
    pub quote: String,
    pub note: String,
    pub color: String,
    pub locator: serde_json::Value,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// `GetReaderAnnotationForContext` (`semantic.sql`).
pub async fn get_reader_annotation_for_context<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<GetReaderAnnotationForContextRow>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, source_kind, source_id, source_title, source_url,
       quote, note, color, locator, updated_at
FROM reader_annotations
WHERE id = $1 AND workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// A `GetSheetWorkbookForContext` row (Go `store.GetSheetWorkbookForContextRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetSheetWorkbookForContextRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub title: String,
    pub description: String,
    pub sheets_json: serde_json::Value,
    pub version: i32,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// `GetSheetWorkbookForContext` (`semantic.sql`).
pub async fn get_sheet_workbook_for_context<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<GetSheetWorkbookForContextRow>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, title, description, sheets_json, version, updated_at
FROM sheet_workbooks
WHERE id = $1 AND workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}
