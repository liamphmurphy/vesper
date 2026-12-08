//! Port of the sqlc queries in `server/internal/store/queries/artifacts.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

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
