//! Port of the sqlc queries in `server/internal/store/queries/codegraph_queries.sql`
//! (sqlc's `server/internal/store/codegraph_queries.sql.go`): the ephemeral in-turn
//! codegraph query queue claimed by the runner.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `codegraph_queries` row (Go `store.CodegraphQuery`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CodegraphQuery {
    pub id: Uuid,
    pub run_id: Uuid,
    pub op: String,
    pub params: serde_json::Value,
    pub status: String,
    pub result: serde_json::Value,
    pub error: String,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// `CreateCodeGraphQuery` (`codegraph_queries.sql`): inserts a queued query.
pub async fn create_code_graph_query<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    op: &str,
    params: &serde_json::Value,
) -> sqlx::Result<CodegraphQuery> {
    sqlx::query_as(
        r#"INSERT INTO codegraph_queries (run_id, op, params)
VALUES ($1, $2, $3)
RETURNING id, run_id, op, params, status, result, error, created_at, completed_at"#,
    )
    .bind(run_id)
    .bind(op)
    .bind(params)
    .fetch_one(db)
    .await
}

/// `GetCodeGraphQuery` (`codegraph_queries.sql`).
pub async fn get_code_graph_query<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<CodegraphQuery>> {
    sqlx::query_as(
        r#"SELECT id, run_id, op, params, status, result, error, created_at, completed_at
FROM codegraph_queries
WHERE id = $1"#,
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `ClaimNextCodeGraphQuery` (`codegraph_queries.sql`): claims the run's oldest
/// queued query and marks it running; `None` when none is queued.
pub async fn claim_next_code_graph_query<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<CodegraphQuery>> {
    sqlx::query_as(
        r#"WITH next_q AS (
  SELECT cq.id FROM codegraph_queries cq
  WHERE cq.run_id = $1 AND cq.status = 'queued'
  ORDER BY cq.created_at, cq.id
  FOR UPDATE OF cq SKIP LOCKED
  LIMIT 1
)
UPDATE codegraph_queries q
SET status = 'running'
FROM next_q
WHERE q.id = next_q.id
RETURNING q.id, q.run_id, q.op, q.params, q.status, q.result, q.error, q.created_at, q.completed_at"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `CompleteCodeGraphQuery` (`codegraph_queries.sql`).
pub async fn complete_code_graph_query<'e>(
    db: impl PgExecutor<'e>,
    result: &serde_json::Value,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE codegraph_queries
SET status = 'completed',
    result = $1,
    completed_at = now()
WHERE id = $2"#,
    )
    .bind(result)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// `FailCodeGraphQuery` (`codegraph_queries.sql`).
pub async fn fail_code_graph_query<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE codegraph_queries
SET status = 'failed',
    error = $1,
    completed_at = now()
WHERE id = $2"#,
    )
    .bind(error)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// `CancelPendingCodeGraphQueriesForRun` (`codegraph_queries.sql`).
pub async fn cancel_pending_code_graph_queries_for_run<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    run_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE codegraph_queries
SET status = 'canceled',
    error = $1,
    completed_at = now()
WHERE run_id = $2 AND status IN ('queued', 'running')"#,
    )
    .bind(error)
    .bind(run_id)
    .execute(db)
    .await?;
    Ok(())
}
