//! Port of the sqlc queries in `server/internal/store/queries/code_review.sql` the
//! runs and runner packages call.

use sqlx::PgExecutor;
use uuid::Uuid;

use super::models::ChatCodeReview;

/// `ChatCodeReviews` (`code_review.sql`).
pub async fn chat_code_reviews<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ChatCodeReview>> {
    sqlx::query_as(
        "SELECT chat_id, repo_url, branch, base_sha, head_sha, commits, files, dirty, live, updated_at, tree, tree_truncated FROM chat_code_reviews WHERE chat_id = $1 ORDER BY repo_url",
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// Parameters of [`upsert_chat_code_review`].
#[derive(Debug, Clone, Default)]
pub struct UpsertChatCodeReviewParams {
    pub chat_id: Uuid,
    pub repo_url: String,
    pub branch: Option<String>,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub commits: serde_json::Value,
    pub files: serde_json::Value,
    pub dirty: bool,
    pub live: bool,
    pub tree_truncated: bool,
    /// `None` keeps the stored tree (a new row gets `[]`).
    pub tree: Option<serde_json::Value>,
}

/// `UpsertChatCodeReview` (`code_review.sql`).
pub async fn upsert_chat_code_review<'e>(
    db: impl PgExecutor<'e>,
    p: &UpsertChatCodeReviewParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO chat_code_reviews (chat_id, repo_url, branch, base_sha, head_sha, commits, files, dirty, live, tree, tree_truncated, updated_at)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, coalesce($11::jsonb, '[]'::jsonb), $10, now())
ON CONFLICT (chat_id, repo_url) DO UPDATE SET
  branch = EXCLUDED.branch, base_sha = EXCLUDED.base_sha, head_sha = EXCLUDED.head_sha,
  commits = EXCLUDED.commits, files = EXCLUDED.files, dirty = EXCLUDED.dirty,
  live = EXCLUDED.live, tree = coalesce($11::jsonb, chat_code_reviews.tree),
  tree_truncated = EXCLUDED.tree_truncated, updated_at = now()"#,
    )
    .bind(p.chat_id)
    .bind(&p.repo_url)
    .bind(&p.branch)
    .bind(&p.base_sha)
    .bind(&p.head_sha)
    .bind(&p.commits)
    .bind(&p.files)
    .bind(p.dirty)
    .bind(p.live)
    .bind(p.tree_truncated)
    .bind(&p.tree)
    .execute(db)
    .await
    .map(|_| ())
}

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc
