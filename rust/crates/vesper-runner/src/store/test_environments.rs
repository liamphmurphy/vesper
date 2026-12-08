//! Port of the sqlc queries in `server/internal/store/queries/test_environments.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

/// `GetTestEnvironment` (`test_environments.sql`).
pub async fn get_test_environment<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    repo: &str,
) -> sqlx::Result<Option<super::models::TestEnvironment>> {
    sqlx::query_as(
        r#"SELECT workspace_id, repo, recipe, inferred_from, learned_from_run_id, edited_at, created_at, updated_at FROM test_environments WHERE workspace_id = $1 AND repo = $2"#,
    )
        .bind(workspace_id)
        .bind(repo)
        .fetch_optional(db)
        .await
}
