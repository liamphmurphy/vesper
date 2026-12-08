//! The sqlc queries `server/internal/repositories` calls, from
//! `server/internal/store/queries/repositories.sql`. `AddRepositorySource`
//! is already ported in [`crate::personas::store`].

use sqlx::PgExecutor;
use uuid::Uuid;

/// A `repository_sources` row (Go's `store.RepositorySource`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RepositorySource {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub name: String,
}

/// ListRepositorySources: a person's saved sources, ordered by kind and name.
pub async fn list_repository_sources<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<RepositorySource>> {
    sqlx::query_as(
        "SELECT workspace_id, user_id, kind, name FROM repository_sources WHERE workspace_id = $1 AND user_id = $2 ORDER BY kind, name",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// DeleteRepositorySource: forgets one saved source.
pub async fn delete_repository_source<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    kind: &str,
    name: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM repository_sources WHERE workspace_id = $1 AND user_id = $2 AND kind = $3 AND name = $4",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(kind)
    .bind(name)
    .execute(db)
    .await
    .map(|_| ())
}
