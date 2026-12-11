//! Queries shared by several wiki files, copied from the sqlc-generated
//! `server/internal/store` (columns expanded). Each takes the viewer
//! explicitly; callers pass `pageview::from().user_id`, as Go does.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{Artifact, ArtifactVersion};

use crate::artifacts::properties::lock_note_paths;
use crate::links::resolve::ARTIFACT_COLUMNS;

pub(crate) use crate::artifacts::service::VERSION_COLUMNS;

pub(crate) fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// `GetArtifact`: `None` is Go's `pgx.ErrNoRows`.
pub(crate) async fn get_artifact(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    viewer: Option<Uuid>,
) -> Result<Option<Artifact>, AppError> {
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE artifact_visible(audience, owner_user_id, $3::uuid) AND id = $1 AND workspace_id = $2"
    )))
    .bind(id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// `LockArtifact`: `SELECT ... FOR UPDATE`.
pub(crate) async fn lock_artifact(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    viewer: Option<Uuid>,
) -> Result<Option<Artifact>, AppError> {
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE id = $1 AND workspace_id = $2 AND artifact_visible(audience, owner_user_id, $3::uuid) FOR UPDATE"
    )))
    .bind(id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// `GetArtifactVersion`.
pub(crate) async fn get_artifact_version(
    conn: &mut PgConnection,
    ws: Uuid,
    artifact_id: Uuid,
    id: Uuid,
    viewer: Option<Uuid>,
) -> Result<Option<ArtifactVersion>, AppError> {
    let cols = VERSION_COLUMNS
        .split(", ")
        .map(|c| format!("v.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(format!(
        "SELECT {cols} FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id \
WHERE artifact_visible(a.audience, a.owner_user_id, $4::uuid) AND v.id = $1 AND v.artifact_id = $2 AND a.workspace_id = $3"
    )))
    .bind(id)
    .bind(artifact_id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// `LockNotePaths` (re-exported so wiki code needn't reach into artifacts).
pub(crate) async fn lock_paths(conn: &mut PgConnection, ws: Uuid) -> Result<(), AppError> {
    lock_note_paths(conn, ws).await
}

/// Row of `ListSuggestions` (Go `store.ListSuggestionsRow`).
#[derive(Debug, Clone, sqlx::FromRow)]
#[allow(dead_code)]
pub struct SuggestionRow {
    pub id: Uuid,
    pub artifact_id: Uuid,
    pub label: String,
    pub note: String,
    pub body_md: Option<String>,
    pub created_by_type: String,
    pub created_by_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub based_on_version_id: Option<Uuid>,
    pub path: Option<String>,
    pub title: String,
    pub current_version_id: Option<Uuid>,
}

/// `ListSuggestions`: pending suggested versions, oldest first, optionally of
/// one artifact.
pub(crate) async fn list_suggestions(
    conn: &mut PgConnection,
    ws: Uuid,
    viewer: Option<Uuid>,
    artifact_id: Option<Uuid>,
) -> Result<Vec<SuggestionRow>, AppError> {
    sqlx::query_as::<_, SuggestionRow>(
        "SELECT v.id, v.artifact_id, v.label, v.note, v.body_md, v.created_by_type, v.created_by_id, v.created_at,
  v.based_on_version_id, ar.path, ar.title, ar.current_version_id
FROM artifact_versions v JOIN artifacts ar ON ar.id = v.artifact_id
WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id = $1 AND v.state = 'suggested'
  AND ($3::uuid IS NULL OR v.artifact_id = $3)
ORDER BY v.created_at",
    )
    .bind(ws)
    .bind(viewer)
    .bind(artifact_id)
    .fetch_all(conn)
    .await
    .map_err(db)
}

/// `DeleteArtifact`.
pub(crate) async fn delete_artifact(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
) -> Result<(), AppError> {
    sqlx::query("DELETE FROM artifacts WHERE id = $1 AND workspace_id = $2")
        .bind(id)
        .bind(ws)
        .execute(conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// `DecideVersion`.
pub(crate) async fn decide_version(
    conn: &mut PgConnection,
    id: Uuid,
    state: &str,
    decided_by: Option<Uuid>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE artifact_versions SET state = $2, decided_by_id = $3, decided_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(state)
    .bind(decided_by)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// `LockSuggestion`: a version of a page the viewer can see, locked.
pub(crate) async fn lock_suggestion(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    viewer: Option<Uuid>,
) -> Result<Option<ArtifactVersion>, AppError> {
    let cols = VERSION_COLUMNS
        .split(", ")
        .map(|c| format!("v.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(format!(
        "SELECT {cols} FROM artifact_versions v JOIN artifacts ar ON ar.id = v.artifact_id
WHERE artifact_visible(ar.audience, ar.owner_user_id, $3::uuid) AND v.id = $1 AND ar.workspace_id = $2 FOR UPDATE OF v"
    )))
    .bind(id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// `LockChatSession` for callers that only need the lock: `NotFound` when the
/// session doesn't exist.
pub(crate) async fn lock_chat_session(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
) -> Result<(), AppError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(ws)
    .fetch_optional(conn)
    .await
    .map_err(db)?
    .map(|_| ())
    .ok_or(AppError::NotFound)
}

/// `AppendChatMessage` for a plain message with no harness, run or usage.
pub(crate) async fn append_chat_message(
    conn: &mut PgConnection,
    session_id: Uuid,
    role: &str,
    body_md: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "WITH next AS (
  SELECT COALESCE(MAX(m.seq), 0) + 1 AS seq FROM chat_messages m WHERE m.session_id = $1
), ins AS (
  INSERT INTO chat_messages (session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, persona_id)
  SELECT $1, next.seq, $2, $3, NULL, NULL, NULL, NULL,
         '[]'::jsonb, '[]'::jsonb, NULL, NULL
  FROM next RETURNING id, created_at
), touch AS (
  UPDATE chat_sessions SET last_message_at = (SELECT created_at FROM ins), updated_at = now()
  WHERE id = $1
)
SELECT id FROM ins",
    )
    .bind(session_id)
    .bind(role)
    .bind(body_md)
    .fetch_one(conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// `FindNotesByTitle`: published notes titled `title` (case-insensitive),
/// private first, then the shortest path.
pub(crate) async fn find_notes_by_title(
    conn: &mut PgConnection,
    ws: Uuid,
    title: &str,
    viewer: Option<Uuid>,
) -> Result<Vec<Artifact>, AppError> {
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE artifact_visible(audience, owner_user_id, $2::uuid) AND workspace_id = $1 AND type = 'note' AND lower(title) = lower($3)
  AND current_version_id IS NOT NULL
ORDER BY (audience = 'private') DESC, length(path), path"
    )))
    .bind(ws)
    .bind(viewer)
    .bind(title)
    .fetch_all(conn)
    .await
    .map_err(db)
}

/// `AgentsByIDs`: `(id, handle)`.
pub(crate) async fn agent_handles_by_ids(
    conn: &mut PgConnection,
    ws: Uuid,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, String)>, AppError> {
    sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, handle FROM agents WHERE workspace_id = $1 AND id = ANY($2::uuid[])",
    )
    .bind(ws)
    .bind(ids)
    .fetch_all(conn)
    .await
    .map_err(db)
}

/// `DeleteLinksFromSource`.
pub(crate) async fn delete_links_from_source(
    conn: &mut PgConnection,
    source_kind: &str,
    source_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query("DELETE FROM knowledge_links WHERE source_kind = $1 AND source_id = $2")
        .bind(source_kind)
        .bind(source_id)
        .execute(conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// `ListNotesRow`.
#[derive(Debug, Clone, sqlx::FromRow)]
#[allow(dead_code)]
pub(crate) struct ListNotesRow {
    pub id: Uuid,
    pub path: Option<String>,
    pub title: String,
    pub audience: String,
    pub author_type: String,
    pub author_id: Uuid,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub published: bool,
    pub suggestions: i32,
    pub canvas_id: Option<Uuid>,
    pub canvas_kind: String,
    pub sheet_workbook_id: Option<Uuid>,
}

/// `ListNotes`: every note the viewer can see, by path.
pub(crate) async fn list_notes(
    conn: &mut PgConnection,
    ws: Uuid,
    viewer: Option<Uuid>,
    include_agent: bool,
    tag: Option<&str>,
) -> Result<Vec<ListNotesRow>, AppError> {
    sqlx::query_as::<_, ListNotesRow>(
        "SELECT ar.id, ar.path, ar.title, ar.audience, ar.author_type, ar.author_id, ar.updated_at,
  (ar.current_version_id IS NOT NULL)::bool AS published,
  (SELECT count(*) FROM artifact_versions v WHERE v.artifact_id = ar.id AND v.state = 'suggested')::int AS suggestions,
  ar.canvas_id, coalesce((SELECT cv.kind FROM chat_canvases cv WHERE cv.id = ar.canvas_id), '')::text AS canvas_kind,
  ar.sheet_workbook_id
FROM artifacts ar
WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ($3::boolean OR ar.audience <> 'agent') AND ar.workspace_id = $1 AND ar.type = 'note'
  AND ($4::text IS NULL OR EXISTS (SELECT 1 FROM page_tags pt WHERE pt.artifact_id = ar.id AND pt.tag = lower($4)))
ORDER BY lower(ar.path)",
    )
    .bind(ws)
    .bind(viewer)
    .bind(include_agent)
    .bind(tag)
    .fetch_all(conn)
    .await
    .map_err(db)
}

/// `ListPageReviews`: a page's pending changes (suggestions and unreviewed
/// agent versions), oldest first.
pub(crate) async fn list_page_reviews(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    viewer: Option<Uuid>,
) -> Result<Vec<ArtifactVersion>, AppError> {
    let cols = VERSION_COLUMNS
        .split(", ")
        .map(|c| format!("v.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(format!(
        "SELECT {cols} FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id
WHERE a.id = $1 AND a.workspace_id = $2
AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)
AND (v.state = 'suggested' OR (v.created_by_type = 'agent' AND v.review_state = 'pending'))
ORDER BY v.seq"
    )))
    .bind(id)
    .bind(ws)
    .bind(viewer)
    .fetch_all(conn)
    .await
    .map_err(db)
}
