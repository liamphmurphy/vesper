//! Port of the sqlc queries in `server/internal/store/queries/custom_apps.sql` the
//! runs and runner packages call.

// @port:workflows
use sqlx::PgExecutor;
use uuid::Uuid;

/// Go's `store.ListCustomAppsWithMCPRow`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListCustomAppsWithMcpRow {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub manifest: serde_json::Value,
    pub capabilities: serde_json::Value,
    pub mounts: serde_json::Value,
    pub current_seq: i32,
    pub files: serde_json::Value,
    pub bundle_mcp_js: String,
    pub mcp_tools: serde_json::Value,
}

/// ListCustomAppsWithMCP.
pub async fn list_custom_apps_with_mcp<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ListCustomAppsWithMcpRow>> {
    sqlx::query_as(r#"SELECT a.id, a.slug, a.name, a.description, a.manifest, a.capabilities, a.mounts, a.current_seq, v.files, v.bundle_mcp_js, v.mcp_tools
FROM custom_apps a
JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq
WHERE a.workspace_id = $1 AND a.user_id = $2 AND v.bundle_mcp_js <> ''
ORDER BY lower(a.name), a.id"#)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_all(db)
        .await
}

// @port:automations

/// A row of [`get_custom_app_with_mcp_by_slug`] (sqlc's
/// `GetCustomAppWithMCPBySlugRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetCustomAppWithMcpBySlugRow {
    pub id: uuid::Uuid,
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub manifest: serde_json::Value,
    pub capabilities: serde_json::Value,
    pub mounts: serde_json::Value,
    pub current_seq: i32,
    pub files: serde_json::Value,
    pub bundle_mcp_js: String,
    pub mcp_tools: serde_json::Value,
}

/// GetCustomAppWithMCPBySlug.
pub async fn get_custom_app_with_mcp_by_slug<'e>(
    db: impl sqlx::PgExecutor<'e>,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
    slug: &str,
) -> sqlx::Result<Option<GetCustomAppWithMcpBySlugRow>> {
    sqlx::query_as(
        "SELECT a.id, a.workspace_id, a.user_id, a.slug, a.name, a.description, a.manifest, a.capabilities, a.mounts, a.current_seq, v.files, v.bundle_mcp_js, v.mcp_tools
FROM custom_apps a
JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq
WHERE a.workspace_id = $1 AND a.user_id = $2 AND a.slug = $3",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(slug)
    .fetch_optional(db)
    .await
}

// @port:learning

// @port:media

// @port:chatmisc
