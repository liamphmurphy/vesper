//! Port of the sqlc queries in `server/internal/store/queries/test_environments.sql` the
//! runs and runner packages call.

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

/// `CreateInferredTestEnvironment` (`test_environments.sql`): the first
/// recipe for a repository. A recipe that's already there, learned or
/// edited, wins over a fresh inference.
pub async fn create_inferred_test_environment<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    repo: &str,
    recipe: &serde_json::Value,
    inferred_from: &[String],
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO test_environments (workspace_id, repo, recipe, inferred_from)
VALUES ($1, $2, $3, $4)
ON CONFLICT (workspace_id, repo) DO NOTHING"#,
    )
    .bind(workspace_id)
    .bind(repo)
    .bind(recipe)
    .bind(inferred_from)
    .execute(db)
    .await
    .map(|_| ())
}

/// `LockTestEnvironment` (`test_environments.sql`). Learning merges into
/// what's there; two runs on one repository finishing turns together must not
/// lose each other's packages.
pub async fn lock_test_environment<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    repo: &str,
) -> sqlx::Result<Option<super::models::TestEnvironment>> {
    sqlx::query_as(
        r#"SELECT workspace_id, repo, recipe, inferred_from, learned_from_run_id, edited_at, created_at, updated_at FROM test_environments WHERE workspace_id = $1 AND repo = $2 FOR UPDATE"#,
    )
    .bind(workspace_id)
    .bind(repo)
    .fetch_optional(db)
    .await
}

/// `SaveLearnedTestEnvironment` (`test_environments.sql`).
pub async fn save_learned_test_environment<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    repo: &str,
    recipe: &serde_json::Value,
    learned_from_run_id: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO test_environments (workspace_id, repo, recipe, learned_from_run_id)
VALUES ($1, $2, $3, $4)
ON CONFLICT (workspace_id, repo) DO UPDATE SET recipe = EXCLUDED.recipe,
  learned_from_run_id = EXCLUDED.learned_from_run_id, updated_at = now()"#,
    )
    .bind(workspace_id)
    .bind(repo)
    .bind(recipe)
    .bind(learned_from_run_id)
    .execute(db)
    .await
    .map(|_| ())
}
