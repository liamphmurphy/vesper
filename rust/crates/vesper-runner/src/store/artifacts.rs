//! Port of the sqlc queries in `server/internal/store/queries/artifacts.sql` the
//! runs and runner packages call.

use sqlx::PgExecutor;
use uuid::Uuid;

/// `LockArtifact` (`artifacts.sql`).
pub async fn lock_artifact<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    viewer: Option<Uuid>,
) -> sqlx::Result<Option<super::models::Artifact>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, type, title, number, summary, author_type, author_id, current_version_id, search_text, search, created_at, updated_at, path, audience, owner_user_id, persona_direct, persona_paused, chat_session_id, canvas_id, sheet_workbook_id FROM artifacts WHERE id = $1 AND workspace_id = $2 AND artifact_visible(audience, owner_user_id, $3::uuid) FOR UPDATE"#,
    )
    .bind(id)
    .bind(workspace_id)
    .bind(viewer)
    .fetch_optional(db)
    .await
}

/// `SetArtifactChat` (`artifacts.sql`).
pub async fn set_artifact_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Option<Uuid>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE artifacts SET chat_session_id = $1 WHERE id = $2 AND workspace_id = $3"#)
        .bind(chat_id)
        .bind(id)
        .bind(workspace_id)
        .execute(db)
        .await
        .map(|_| ())
}

/// `ReviewArtifactVersion`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReviewArtifactVersionParams {
    pub id: Uuid,
    pub review_state: Option<String>,
    pub reviewed_by_user_id: Option<Uuid>,
    pub review_note: String,
    pub review_pins: serde_json::Value,
    pub snapshot_key: Option<String>,
    pub snapshot_renderer: Option<String>,
    pub snapshot_sha256: Option<String>,
}

/// `ReviewArtifactVersion` (`artifacts.sql`).
pub async fn review_artifact_version<'e>(
    db: impl PgExecutor<'e>,
    p: &ReviewArtifactVersionParams,
) -> sqlx::Result<Option<super::models::ArtifactVersion>> {
    sqlx::query_as(
        r#"UPDATE artifact_versions SET review_state = $2, reviewed_by_user_id = $3, reviewed_at = now(), review_note = $4, review_pins = $5,
  review_snapshot_key = $6, review_snapshot_renderer = $7, review_snapshot_sha256 = $8
WHERE id = $1 RETURNING id, artifact_id, seq, label, body_md, blob_key, filename, content_type, size_bytes, note, created_by_type, created_by_id, created_at, state, based_on_version_id, decided_by_id, decided_at, review_state, reviewed_by_user_id, reviewed_at, review_note, review_pins, properties, changes, source_canvas_version_id, review_snapshot_key, review_snapshot_renderer, review_snapshot_sha256, word_count"#,
    )
    .bind(p.id)
    .bind(p.review_state.as_deref())
    .bind(p.reviewed_by_user_id)
    .bind(&p.review_note)
    .bind(&p.review_pins)
    .bind(p.snapshot_key.as_deref())
    .bind(p.snapshot_renderer.as_deref())
    .bind(p.snapshot_sha256.as_deref())
    .fetch_optional(db)
    .await
}

/// `GetArtifact` (`artifacts.sql`).
pub async fn get_artifact<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    viewer: Option<Uuid>,
) -> sqlx::Result<Option<super::models::Artifact>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, type, title, number, summary, author_type, author_id, current_version_id, search_text, search, created_at, updated_at, path, audience, owner_user_id, persona_direct, persona_paused, chat_session_id, canvas_id, sheet_workbook_id FROM artifacts WHERE artifact_visible(audience, owner_user_id, $3::uuid) AND id = $1 AND workspace_id = $2"#,
    )
        .bind(id)
        .bind(workspace_id)
        .bind(viewer)
        .fetch_optional(db)
        .await
}

/// `InsertArtifactRead` (`artifacts.sql`).
pub async fn insert_artifact_read<'e>(
    db: impl PgExecutor<'e>,
    version_id: Uuid,
    section_id: Option<Uuid>,
    agent_id: Uuid,
    run_id: Option<Uuid>,
    read_at: Option<chrono::DateTime<chrono::Utc>>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO artifact_reads (version_id, section_id, agent_id, run_id, read_at)
VALUES ($1, $2, $3, $4, coalesce($5::timestamptz, now()))"#,
    )
    .bind(version_id)
    .bind(section_id)
    .bind(agent_id)
    .bind(run_id)
    .bind(read_at)
    .execute(db)
    .await
    .map(|_| ())
}

/// `GetArtifactVersion` (`artifacts.sql`).
pub async fn get_artifact_version<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    artifact_id: Uuid,
    workspace_id: Uuid,
    viewer: Option<Uuid>,
) -> sqlx::Result<Option<super::models::ArtifactVersion>> {
    sqlx::query_as(
        r#"SELECT v.id, v.artifact_id, v.seq, v.label, v.body_md, v.blob_key, v.filename, v.content_type, v.size_bytes, v.note, v.created_by_type, v.created_by_id, v.created_at, v.state, v.based_on_version_id, v.decided_by_id, v.decided_at, v.review_state, v.reviewed_by_user_id, v.reviewed_at, v.review_note, v.review_pins, v.properties, v.changes, v.source_canvas_version_id, v.review_snapshot_key, v.review_snapshot_renderer, v.review_snapshot_sha256, v.word_count FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id
WHERE artifact_visible(a.audience, a.owner_user_id, $4::uuid) AND v.id = $1 AND v.artifact_id = $2 AND a.workspace_id = $3"#,
    )
        .bind(id)
        .bind(artifact_id)
        .bind(workspace_id)
        .bind(viewer)
        .fetch_optional(db)
        .await
}

/// `GetSectionByAnchor` (`artifacts.sql`).
pub async fn get_section_by_anchor<'e>(
    db: impl PgExecutor<'e>,
    version_id: Uuid,
    anchor: &str,
) -> sqlx::Result<Option<super::models::ArtifactSection>> {
    sqlx::query_as(
        r#"SELECT id, version_id, position, level, anchor, heading FROM artifact_sections WHERE version_id = $1 AND anchor = $2"#,
    )
        .bind(version_id)
        .bind(anchor)
        .fetch_optional(db)
        .await
}
