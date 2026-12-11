//! Query port for the semantic package: the sqlc-generated Go in
//! `server/internal/store/semantic.sql.go` and `memory_insights.sql.go`,
//! copied as runtime sqlx queries with columns expanded. Rows that are not a
//! whole table (sqlc's per-query `...Row` types) are declared here.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{
    ChatContextPreference, MemoryInsight, SemanticEmbedding, SemanticSourceSetting,
};

pub(crate) fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

const EMBEDDING_COLUMNS: &str = "workspace_id, source_kind, source_id, chunk_index, owner_user_id, audience, persona_id, space_id, memory_type, title, path, snippet, content_hash, model, dim, vector_f16, source_updated, updated_at";

const INSIGHT_COLUMNS: &str = "id, workspace_id, user_id, persona_id, kind, status, fingerprint, title, summary, detail, source_refs, confidence, created_at, updated_at, resolved_at";

/// Go `store.UpsertSemanticEmbeddingParams`.
#[derive(Debug, Clone)]
pub(crate) struct UpsertEmbedding {
    pub workspace_id: Uuid,
    pub source_kind: String,
    pub source_id: Uuid,
    pub chunk_index: i32,
    pub owner_user_id: Option<Uuid>,
    pub audience: String,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub memory_type: String,
    pub title: String,
    pub path: String,
    pub snippet: String,
    pub content_hash: String,
    pub model: String,
    pub dim: i32,
    pub vector_f16: Vec<u8>,
    pub source_updated: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct CountRow {
    pub source_kind: String,
    pub docs: i32,
    pub chunks: i32,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourcePage {
    pub id: Uuid,
    pub title: String,
    pub path: String,
    pub audience: String,
    pub owner_user_id: Option<Uuid>,
    pub body_md: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceMemory {
    pub id: Uuid,
    pub user_id: Uuid,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub title: String,
    pub summary: String,
    pub body: String,
    pub tags: Vec<String>,
    pub r#type: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceChat {
    pub id: Uuid,
    pub created_by: Uuid,
    pub space_id: Option<Uuid>,
    pub title: String,
    pub source_updated: DateTime<Utc>,
    pub recent_text: String,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceChatMessage {
    pub session_id: Uuid,
    pub seq: i64,
    pub role: String,
    pub body_md: String,
    #[allow(dead_code)] // selected for parity with the Go row; ordering is by seq
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceLibraryItem {
    pub id: Uuid,
    pub user_id: Uuid,
    #[allow(dead_code)] // part of the Go row; the SQL filters on it
    pub kind: String,
    pub title: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceRecording {
    pub id: Uuid,
    pub user_id: Uuid,
    pub space_id: Option<Uuid>,
    pub title: String,
    pub duration_ms: i64,
    pub transcript_text: String,
    pub segments_json: serde_json::Value,
    pub summary_md: String,
    pub action_items_json: serde_json::Value,
    pub knowledge_page_path: String,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceMail {
    pub id: Uuid,
    pub user_id: Uuid,
    pub from_email: String,
    pub from_name: String,
    pub subject: String,
    pub source_folder: String,
    pub target_folder: String,
    pub reason: String,
    pub snippet: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceCalendarEvent {
    pub id: Uuid,
    pub user_id: Uuid,
    pub calendar_name: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub all_day: bool,
    pub attendees_json: serde_json::Value,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceAnnotation {
    pub id: Uuid,
    pub user_id: Uuid,
    pub source_kind: String,
    pub source_title: String,
    pub quote: String,
    pub note: String,
    pub locator: serde_json::Value,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SourceSheet {
    pub id: Uuid,
    pub user_id: Uuid,
    pub space_id: Option<Uuid>,
    pub title: String,
    pub description: String,
    pub sheets_json: serde_json::Value,
    pub updated_at: DateTime<Utc>,
}

/// Go `ListWorkspaceLiveMemoriesForLivingRow`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct LiveMemory {
    pub id: Uuid,
    pub user_id: Uuid,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub title: String,
    pub summary: String,
    pub body: String,
    pub r#type: String,
    pub updated_at: DateTime<Utc>,
    pub last_recalled_at: Option<DateTime<Utc>>,
    pub recall_count: i32,
}

/// Go `ListUserLiveMemoriesForFreshnessRow`.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct FreshnessMemory {
    pub id: Uuid,
    pub r#type: String,
    pub updated_at: DateTime<Utc>,
    pub last_recalled_at: Option<DateTime<Utc>>,
    pub recall_count: i32,
}

/// Go `UpsertMemoryInsightParams`.
#[derive(Debug, Clone)]
pub(crate) struct UpsertInsight {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub persona_id: Option<Uuid>,
    pub kind: String,
    pub fingerprint: String,
    pub title: String,
    pub summary: String,
    pub detail: String,
    pub source_refs: serde_json::Value,
    pub confidence: f64,
}

pub(crate) async fn list_workspace_ids_for_semantic(pool: &PgPool) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar("SELECT id FROM workspaces ORDER BY created_at, id")
        .fetch_all(pool)
        .await
        .map_err(db)
}

pub(crate) async fn list_semantic_embeddings(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SemanticEmbedding>, AppError> {
    sqlx::query_as::<_, SemanticEmbedding>(sqlx::AssertSqlSafe(format!(
        "SELECT {EMBEDDING_COLUMNS} FROM semantic_embeddings
         WHERE workspace_id = $1
         ORDER BY source_kind, source_id, chunk_index"
    )))
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn upsert_semantic_embedding(
    pool: &PgPool,
    p: &UpsertEmbedding,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO semantic_embeddings (
           workspace_id, source_kind, source_id, chunk_index,
           owner_user_id, audience, persona_id, space_id, memory_type,
           title, path, snippet, content_hash, model, dim, vector_f16, source_updated, updated_at
         ) VALUES (
           $1, $2, $3, $4,
           $5, $6, $7, $8, $9,
           $10, $11, $12, $13, $14, $15, $16, $17, now()
         )
         ON CONFLICT (workspace_id, source_kind, source_id, chunk_index) DO UPDATE SET
           owner_user_id  = EXCLUDED.owner_user_id,
           audience       = EXCLUDED.audience,
           persona_id     = EXCLUDED.persona_id,
           space_id       = EXCLUDED.space_id,
           memory_type    = EXCLUDED.memory_type,
           title          = EXCLUDED.title,
           path           = EXCLUDED.path,
           snippet        = EXCLUDED.snippet,
           content_hash   = EXCLUDED.content_hash,
           model          = EXCLUDED.model,
           dim            = EXCLUDED.dim,
           vector_f16     = EXCLUDED.vector_f16,
           source_updated = EXCLUDED.source_updated,
           updated_at     = now()",
    )
    .bind(p.workspace_id)
    .bind(&p.source_kind)
    .bind(p.source_id)
    .bind(p.chunk_index)
    .bind(p.owner_user_id)
    .bind(&p.audience)
    .bind(p.persona_id)
    .bind(p.space_id)
    .bind(&p.memory_type)
    .bind(&p.title)
    .bind(&p.path)
    .bind(&p.snippet)
    .bind(&p.content_hash)
    .bind(&p.model)
    .bind(p.dim)
    .bind(&p.vector_f16)
    .bind(p.source_updated)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(db)
}

pub(crate) async fn delete_semantic_embeddings_from_chunk(
    pool: &PgPool,
    ws: Uuid,
    kind: &str,
    id: Uuid,
    from_chunk: i32,
) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM semantic_embeddings
         WHERE workspace_id = $1 AND source_kind = $2 AND source_id = $3 AND chunk_index >= $4",
    )
    .bind(ws)
    .bind(kind)
    .bind(id)
    .bind(from_chunk)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(db)
}

pub(crate) async fn delete_orphan_semantic_embeddings(
    pool: &PgPool,
    ws: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM semantic_embeddings e
         WHERE e.workspace_id = $1 AND (
           (e.source_kind = 'page' AND NOT EXISTS (
             SELECT 1 FROM artifacts a
             WHERE a.id = e.source_id AND a.workspace_id = e.workspace_id AND a.type = 'note' AND a.current_version_id IS NOT NULL
           ))
           OR (e.source_kind = 'memory' AND NOT EXISTS (
             SELECT 1 FROM memories m
             WHERE m.id = e.source_id AND m.workspace_id = e.workspace_id AND m.superseded_by IS NULL
           ))
           OR (e.source_kind = 'chat' AND NOT EXISTS (
             SELECT 1 FROM chat_sessions c
             WHERE c.id = e.source_id AND c.workspace_id = e.workspace_id AND NOT c.archived AND NOT c.hidden AND NOT c.temporary
           ))
           OR (e.source_kind = 'library' AND NOT EXISTS (
             SELECT 1 FROM library_items l
             WHERE l.id = e.source_id AND l.workspace_id = e.workspace_id
           ))
           OR (e.source_kind = 'recording' AND NOT EXISTS (
             SELECT 1 FROM meeting_recordings r
             WHERE r.id = e.source_id AND r.workspace_id = e.workspace_id
           ))
           OR (e.source_kind = 'mail' AND NOT EXISTS (
             SELECT 1 FROM mail_triage_log l
             JOIN mail_accounts a ON a.id = l.account_id
             WHERE l.id = e.source_id AND a.workspace_id = e.workspace_id
           ))
           OR (e.source_kind = 'calendar' AND NOT EXISTS (
             SELECT 1 FROM calendar_events ce
             WHERE ce.id = e.source_id AND ce.workspace_id = e.workspace_id AND ce.status <> 'cancelled'
           ))
           OR (e.source_kind = 'annotation' AND NOT EXISTS (
             SELECT 1 FROM reader_annotations ra
             WHERE ra.id = e.source_id AND ra.workspace_id = e.workspace_id
           ))
           OR (e.source_kind = 'sheet' AND NOT EXISTS (
             SELECT 1 FROM sheet_workbooks sw
             WHERE sw.id = e.source_id AND sw.workspace_id = e.workspace_id
           ))
         )",
    )
    .bind(ws)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(db)
}

pub(crate) async fn count_semantic_embeddings(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<CountRow>, AppError> {
    sqlx::query_as::<_, CountRow>(
        "SELECT source_kind, count(DISTINCT source_id)::int AS docs, count(*)::int AS chunks
         FROM semantic_embeddings
         WHERE workspace_id = $1
         GROUP BY source_kind
         ORDER BY source_kind",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_pages(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourcePage>, AppError> {
    sqlx::query_as::<_, SourcePage>(
        "SELECT a.id, a.title, coalesce(a.path, '')::text AS path, a.audience, a.owner_user_id,
                coalesce(v.body_md, '')::text AS body_md, a.updated_at
         FROM artifacts a
         JOIN artifact_versions v ON v.id = a.current_version_id
         WHERE a.workspace_id = $1 AND a.type = 'note' AND v.body_md IS NOT NULL
         ORDER BY a.updated_at DESC, a.id DESC",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_memories(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceMemory>, AppError> {
    sqlx::query_as::<_, SourceMemory>(
        "SELECT id, user_id, persona_id, space_id, title, summary, body, tags, type, updated_at
         FROM memories
         WHERE workspace_id = $1 AND superseded_by IS NULL
         ORDER BY updated_at DESC, id DESC",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_chats(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceChat>, AppError> {
    sqlx::query_as::<_, SourceChat>(
        "SELECT c.id, c.created_by, c.space_id, c.title,
                coalesce(c.last_message_at, c.updated_at) AS source_updated,
                coalesce((
                  SELECT string_agg(left(m.body_md, 600), E'\\n' ORDER BY m.created_at DESC)
                  FROM (
                    SELECT body_md, created_at FROM chat_messages
                    WHERE session_id = c.id AND role IN ('user', 'assistant')
                    ORDER BY created_at DESC LIMIT 6
                  ) m
                ), '')::text AS recent_text
         FROM chat_sessions c
         WHERE c.workspace_id = $1 AND NOT c.archived AND NOT c.hidden AND NOT c.temporary AND c.parent_chat_id IS NULL
         ORDER BY coalesce(c.last_message_at, c.updated_at) DESC, c.id DESC",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

/// Full multi-turn transcript slices (capped to the recent 240 messages per
/// chat) for chunked semantic indexing of active non-temporary chats.
pub(crate) async fn list_semantic_source_chat_messages(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceChatMessage>, AppError> {
    sqlx::query_as::<_, SourceChatMessage>(
        "SELECT m.session_id, m.seq, m.role, left(m.body_md, 4000)::text AS body_md, m.created_at
         FROM (
           SELECT cm.session_id, cm.seq, cm.role, cm.body_md, cm.created_at,
                  row_number() OVER (PARTITION BY cm.session_id ORDER BY cm.seq DESC) AS rn
           FROM chat_messages cm
           JOIN chat_sessions c ON c.id = cm.session_id
           WHERE c.workspace_id = $1
             AND NOT c.archived AND NOT c.hidden AND NOT c.temporary
             AND c.parent_chat_id IS NULL
             AND cm.role IN ('user', 'assistant')
             AND cm.body_md <> ''
         ) m
         WHERE m.rn <= 240
         ORDER BY m.session_id, m.seq ASC",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

/// Text-bearing Library items (PDFs, documents, files, exports, links,
/// diagrams) eligible for local private semantic indexing.
pub(crate) async fn list_semantic_source_library_items(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceLibraryItem>, AppError> {
    sqlx::query_as::<_, SourceLibraryItem>(
        "SELECT id, user_id, kind, title, filename, content_type, size_bytes, blob_key, created_at
         FROM library_items
         WHERE workspace_id = $1
           AND kind IN ('file', 'document', 'export', 'link', 'diagram')
           AND size_bytes <= 10485760
         ORDER BY created_at DESC, id DESC",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_recordings(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceRecording>, AppError> {
    sqlx::query_as::<_, SourceRecording>(
        "SELECT id, user_id, space_id, title, source_kind, status, duration_ms,
                transcript_text, segments_json, summary_md, action_items_json,
                knowledge_page_path, started_at, updated_at
         FROM meeting_recordings
         WHERE workspace_id = $1
           AND status IN ('ready', 'transcribing', 'recording')
           AND (transcript_text <> '' OR summary_md <> '' OR title <> '')
         ORDER BY updated_at DESC, id DESC
         LIMIT 500",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_mail(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceMail>, AppError> {
    sqlx::query_as::<_, SourceMail>(
        "SELECT l.id, a.user_id, l.account_id, l.imap_uid, l.from_email, l.from_name,
                l.subject, l.source_folder, l.action, l.target_folder, l.reason,
                coalesce(q.snippet, '')::text AS snippet,
                l.created_at
         FROM mail_triage_log l
         JOIN mail_accounts a ON a.id = l.account_id
         LEFT JOIN mail_triage_queue q
           ON q.account_id = l.account_id
          AND q.uid_validity = l.uid_validity
          AND q.imap_uid = l.imap_uid
         WHERE a.workspace_id = $1
         ORDER BY l.created_at DESC, l.id DESC
         LIMIT 600",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_calendar_events(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceCalendarEvent>, AppError> {
    sqlx::query_as::<_, SourceCalendarEvent>(
        "SELECT id, user_id, calendar_name, title, notes, location, url,
                start_at, end_at, all_day, status, attendees_json, updated_at
         FROM calendar_events
         WHERE workspace_id = $1
           AND status <> 'cancelled'
         ORDER BY start_at DESC, id DESC
         LIMIT 600",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_annotations(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceAnnotation>, AppError> {
    sqlx::query_as::<_, SourceAnnotation>(
        "SELECT id, user_id, source_kind, source_id, source_title, source_url,
                quote, note, color, locator, updated_at
         FROM reader_annotations
         WHERE workspace_id = $1
         ORDER BY updated_at DESC, id DESC
         LIMIT 600",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_sheets(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<SourceSheet>, AppError> {
    sqlx::query_as::<_, SourceSheet>(
        "SELECT id, user_id, space_id, title, description, sheets_json, version, updated_at
         FROM sheet_workbooks
         WHERE workspace_id = $1
         ORDER BY updated_at DESC, id DESC
         LIMIT 300",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn bump_memory_recalled(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    ids: &[Uuid],
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE memories
         SET last_recalled_at = now(),
             recall_count = recall_count + 1
         WHERE workspace_id = $1
           AND user_id = $2
           AND superseded_by IS NULL
           AND id = ANY($3::uuid[])",
    )
    .bind(ws)
    .bind(user)
    .bind(ids)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(db)
}

/// Global (`chat_id IS NULL`) and optional chat-scoped pin/mute rules for one
/// user, global first.
pub(crate) async fn list_chat_context_preferences(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    chat: Option<Uuid>,
) -> Result<Vec<ChatContextPreference>, AppError> {
    sqlx::query_as::<_, ChatContextPreference>(
        "SELECT id, workspace_id, user_id, chat_id, source_kind, source_id, mode, created_at, updated_at
         FROM chat_context_preferences
         WHERE workspace_id = $1
           AND user_id = $2
           AND (chat_id IS NULL OR ($3::uuid IS NOT NULL AND chat_id = $3::uuid))
         ORDER BY CASE WHEN chat_id IS NULL THEN 0 ELSE 1 END, updated_at DESC, id DESC",
    )
    .bind(ws)
    .bind(user)
    .bind(chat)
    .fetch_all(pool)
    .await
    .map_err(db)
}

#[cfg(test)]
pub(crate) async fn upsert_chat_context_preference(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    chat: Option<Uuid>,
    source_kind: &str,
    source_id: Uuid,
    mode: &str,
) -> Result<ChatContextPreference, AppError> {
    sqlx::query_as::<_, ChatContextPreference>(
        "INSERT INTO chat_context_preferences (workspace_id, user_id, chat_id, source_kind, source_id, mode)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (workspace_id, user_id, coalesce(chat_id, '00000000-0000-0000-0000-000000000000'::uuid), source_kind, source_id)
         DO UPDATE SET mode = EXCLUDED.mode, updated_at = now()
         RETURNING id, workspace_id, user_id, chat_id, source_kind, source_id, mode, created_at, updated_at",
    )
    .bind(ws)
    .bind(user)
    .bind(chat)
    .bind(source_kind)
    .bind(source_id)
    .bind(mode)
    .fetch_one(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_semantic_source_settings(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
) -> Result<Vec<SemanticSourceSetting>, AppError> {
    sqlx::query_as::<_, SemanticSourceSetting>(
        "SELECT workspace_id, user_id, source_kind, enabled, local_only, excluded_folders, updated_at
         FROM semantic_source_settings
         WHERE workspace_id = $1
           AND user_id = $2
         ORDER BY source_kind",
    )
    .bind(ws)
    .bind(user)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn upsert_semantic_source_setting(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    source_kind: &str,
    enabled: bool,
    local_only: bool,
    excluded_folders: &[String],
) -> Result<SemanticSourceSetting, AppError> {
    sqlx::query_as::<_, SemanticSourceSetting>(
        "INSERT INTO semantic_source_settings (workspace_id, user_id, source_kind, enabled, local_only, excluded_folders, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, now())
         ON CONFLICT (workspace_id, user_id, source_kind)
         DO UPDATE SET
           enabled = EXCLUDED.enabled,
           local_only = EXCLUDED.local_only,
           excluded_folders = EXCLUDED.excluded_folders,
           updated_at = now()
         RETURNING workspace_id, user_id, source_kind, enabled, local_only, excluded_folders, updated_at",
    )
    .bind(ws)
    .bind(user)
    .bind(source_kind)
    .bind(enabled)
    .bind(local_only)
    .bind(excluded_folders)
    .fetch_one(pool)
    .await
    .map_err(db)
}

/// `name` and `instructions` of one chat space (Go `GetChatSpace`, narrowed to
/// the columns the semantic package reads).
pub(crate) async fn get_chat_space_seed(
    pool: &PgPool,
    id: Uuid,
    ws: Uuid,
    user: Uuid,
) -> Result<Option<(String, String)>, AppError> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT name, instructions FROM chat_spaces WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(db)
}

/// Inserts a detected insight or refreshes an existing open one. Already
/// accepted or dismissed fingerprints are never resurrected.
pub(crate) async fn upsert_memory_insight(
    pool: &PgPool,
    p: &UpsertInsight,
) -> Result<MemoryInsight, AppError> {
    sqlx::query_as::<_, MemoryInsight>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO memory_insights (
           workspace_id, user_id, persona_id, kind, fingerprint,
           title, summary, detail, source_refs, confidence
         ) VALUES (
           $1, $2, $3, $4, $5,
           $6, $7, $8, $9::jsonb, $10
         )
         ON CONFLICT (workspace_id, user_id, fingerprint) DO UPDATE SET
           title       = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.title ELSE memory_insights.title END,
           summary     = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.summary ELSE memory_insights.summary END,
           detail      = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.detail ELSE memory_insights.detail END,
           source_refs = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.source_refs ELSE memory_insights.source_refs END,
           confidence  = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.confidence ELSE memory_insights.confidence END,
           updated_at  = CASE WHEN memory_insights.status = 'open' THEN now() ELSE memory_insights.updated_at END
         RETURNING {INSIGHT_COLUMNS}"
    )))
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.persona_id)
    .bind(&p.kind)
    .bind(&p.fingerprint)
    .bind(&p.title)
    .bind(&p.summary)
    .bind(&p.detail)
    .bind(&p.source_refs)
    .bind(p.confidence)
    .fetch_one(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_memory_insights(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    status: Option<&str>,
    kind: Option<&str>,
    limit: i32,
) -> Result<Vec<MemoryInsight>, AppError> {
    sqlx::query_as::<_, MemoryInsight>(sqlx::AssertSqlSafe(format!(
        "SELECT {INSIGHT_COLUMNS} FROM memory_insights
         WHERE workspace_id = $1
           AND user_id = $2
           AND ($3::text IS NULL OR status = $3::text)
           AND ($4::text IS NULL OR kind = $4::text)
         ORDER BY confidence DESC, updated_at DESC, id DESC
         LIMIT $5"
    )))
    .bind(ws)
    .bind(user)
    .bind(status)
    .bind(kind)
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn get_memory_insight(
    pool: &PgPool,
    id: Uuid,
    ws: Uuid,
    user: Uuid,
) -> Result<Option<MemoryInsight>, AppError> {
    sqlx::query_as::<_, MemoryInsight>(sqlx::AssertSqlSafe(format!(
        "SELECT {INSIGHT_COLUMNS} FROM memory_insights
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(db)
}

pub(crate) async fn resolve_memory_insight(
    pool: &PgPool,
    id: Uuid,
    ws: Uuid,
    user: Uuid,
    status: &str,
) -> Result<MemoryInsight, AppError> {
    sqlx::query_as::<_, MemoryInsight>(sqlx::AssertSqlSafe(format!(
        "UPDATE memory_insights
         SET status = $4,
             resolved_at = now(),
             updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3
         RETURNING {INSIGHT_COLUMNS}"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .bind(status)
    .fetch_one(pool)
    .await
    .map_err(db)
}

pub(crate) async fn touch_memory_freshness(
    pool: &PgPool,
    id: Uuid,
    ws: Uuid,
    user: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE memories
         SET updated_at = now(),
             last_recalled_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND superseded_by IS NULL",
    )
    .bind(id)
    .bind(ws)
    .bind(user)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(db)
}

pub(crate) async fn list_workspace_live_memories_for_living(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<LiveMemory>, AppError> {
    sqlx::query_as::<_, LiveMemory>(
        "SELECT id, workspace_id, user_id, persona_id, space_id, title, summary, body, tags, type,
                created_at, updated_at, last_recalled_at, recall_count
         FROM memories
         WHERE workspace_id = $1 AND superseded_by IS NULL
         ORDER BY user_id, updated_at DESC, id DESC",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_user_live_memories_for_freshness(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
) -> Result<Vec<FreshnessMemory>, AppError> {
    sqlx::query_as::<_, FreshnessMemory>(
        "SELECT id, type, created_at, updated_at, last_recalled_at, recall_count
         FROM memories
         WHERE workspace_id = $1 AND user_id = $2 AND superseded_by IS NULL
         ORDER BY updated_at DESC, id DESC",
    )
    .bind(ws)
    .bind(user)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(crate) async fn list_workspace_knowledge_link_pairs(
    pool: &PgPool,
    ws: Uuid,
) -> Result<Vec<(Uuid, Uuid)>, AppError> {
    sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT DISTINCT source_id, target_id
         FROM knowledge_links
         WHERE workspace_id = $1
           AND source_kind = 'artifact'
           AND target_kind = 'artifact'
           AND target_id IS NOT NULL",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)
}
