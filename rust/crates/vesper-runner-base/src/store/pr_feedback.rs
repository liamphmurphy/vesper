//! Queries on the pr feedback tables, called by the runs and runner modules.

use sqlx::PgExecutor;
use uuid::Uuid;

/// `GetPRFeedback` (`pr_feedback.sql`).
pub async fn get_pr_feedback<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    pr_url: &str,
) -> sqlx::Result<Option<super::models::PrFeedback>> {
    sqlx::query_as(
        r#"SELECT workspace_id, pr_url, head_sha, pr_etag, checks_etag, reviews_etag, ci_state, failed_checks_count, failed_checks, unresolved_threads, review_threads, ci_failed_at, review_updated_at, updated_at, id FROM pr_feedback WHERE workspace_id = $1 AND pr_url = $2"#,
    )
        .bind(workspace_id)
        .bind(pr_url)
        .fetch_optional(db)
        .await
}
