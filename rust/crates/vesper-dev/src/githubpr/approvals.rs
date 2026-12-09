//! Authored PR approval polling and sync, ported from
//! `server/internal/githubpr/approvals.go`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use super::review_requests::{GitHubPrError, Service};

pub(crate) const AUTHORED_SEARCH_QUERY: &str = "is:pr is:open author:@me sort:updated-desc";

/// An open pull request the token's user authored that a reviewer approved and
/// nobody has requested changes on since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approved {
    pub repository: String,
    pub number: i32,
    pub title: String,
    pub url: String,
    pub approver: String,
    pub approved_at: DateTime<Utc>,
}

const AUTHORED_GRAPHQL: &str = r#"query Authored($q: String!) {
  search(query: $q, type: ISSUE, first: 50) {
    nodes {
      ... on PullRequest {
        number
        title
        url
        isDraft
        repository { nameWithOwner }
        latestOpinionatedReviews(first: 20) {
          nodes {
            state
            submittedAt
            author { login }
          }
        }
      }
    }
  }
}"#;

#[derive(Deserialize, Default)]
struct AuthoredResp {
    #[serde(default)]
    data: AuthoredData,
    #[serde(default)]
    errors: Vec<AuthoredErr>,
}

#[derive(Deserialize, Default)]
struct AuthoredErr {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize, Default)]
struct AuthoredData {
    #[serde(default)]
    search: AuthoredSearch,
}

#[derive(Deserialize, Default)]
struct AuthoredSearch {
    #[serde(default)]
    nodes: Vec<AuthoredNode>,
}

#[derive(Deserialize, Default)]
struct AuthoredNode {
    #[serde(default)]
    number: i32,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default, rename = "isDraft")]
    is_draft: bool,
    #[serde(default)]
    repository: AuthoredRepo,
    #[serde(default, rename = "latestOpinionatedReviews")]
    reviews: AuthoredReviews,
}

#[derive(Deserialize, Default)]
struct AuthoredRepo {
    #[serde(default, rename = "nameWithOwner")]
    name_with_owner: String,
}

#[derive(Deserialize, Default)]
struct AuthoredReviews {
    #[serde(default)]
    nodes: Vec<AuthoredReview>,
}

#[derive(Deserialize)]
struct AuthoredReview {
    #[serde(default)]
    state: String,
    #[serde(default, rename = "submittedAt")]
    submitted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    author: Option<AuthoredReviewAuthor>,
}

#[derive(Deserialize, Default)]
struct AuthoredReviewAuthor {
    #[serde(default)]
    login: String,
}

impl Service {
    /// Returns the token user's open pull requests that are currently approved:
    /// at least one reviewer's latest opinion is `APPROVED` and no one's is
    /// `CHANGES_REQUESTED`.
    pub async fn list_approved(&self, token: &str) -> Result<Vec<Approved>, GitHubPrError> {
        let raw = self
            .graphql(
                token,
                AUTHORED_GRAPHQL,
                serde_json::json!({ "q": AUTHORED_SEARCH_QUERY }),
            )
            .await?;
        let resp: AuthoredResp = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode GitHub response: {e}")))?;
        if !resp.errors.is_empty() && resp.data.search.nodes.is_empty() {
            return Err(GitHubPrError::Message(format!(
                "GitHub GraphQL error: {}",
                resp.errors[0].message
            )));
        }

        let mut out = Vec::new();
        for n in resp.data.search.nodes {
            if n.number == 0 || n.url.is_empty() || n.is_draft {
                continue;
            }
            let mut latest_at: Option<DateTime<Utc>> = None;
            let mut approver = String::new();
            let mut changes = false;
            for r in n.reviews.nodes {
                match r.state.as_str() {
                    "CHANGES_REQUESTED" => changes = true,
                    "APPROVED" => {
                        if let Some(at) = r.submitted_at
                            && latest_at.is_none_or(|prev| at > prev)
                        {
                            latest_at = Some(at);
                            approver = r.author.map(|a| a.login).unwrap_or_default();
                        }
                    }
                    _ => {}
                }
            }
            if changes {
                continue;
            }
            let Some(approved_at) = latest_at else {
                continue;
            };
            out.push(Approved {
                repository: n.repository.name_with_owner,
                number: n.number,
                title: n.title,
                url: n.url,
                approver,
                approved_at,
            });
        }
        Ok(out)
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Reads a stored secret for a workspace (`secrets.Service` seam).
pub trait Revealer: Send + Sync {
    fn reveal(&self, ws: Uuid, name: &str) -> BoxFuture<'_, Result<String, GitHubPrError>>;
}

/// Polls each workspace's GitHub token for approved pull requests the user
/// authored and records them in `github_pr_approvals`.
pub struct ApprovalSyncer {
    pub pool: PgPool,
    pub secrets: Arc<dyn Revealer>,
    pub github: Arc<Service>,
}

impl ApprovalSyncer {
    /// Syncs every workspace that has a `git:pat` secret. Returns the first
    /// error encountered, if any, without stopping other workspaces.
    pub async fn once(&self) -> Result<(), GitHubPrError> {
        let workspaces: Vec<Uuid> =
            sqlx::query_scalar("SELECT DISTINCT workspace_id FROM secrets WHERE name = 'git:pat'")
                .fetch_all(&self.pool)
                .await?;

        let mut first_err: Option<GitHubPrError> = None;
        for ws in workspaces {
            if let Err(err) = self.sync_workspace(ws).await {
                tracing::warn!(workspace = %ws, error = %err, "github approvals");
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    pub async fn sync_workspace(&self, ws: Uuid) -> Result<(), GitHubPrError> {
        let token = self.secrets.reveal(ws, "git:pat").await?;
        if token.trim().is_empty() {
            return Ok(());
        }
        let approved = self.github.list_approved(&token).await?;
        for p in approved {
            sqlx::query(
                r#"
                INSERT INTO github_pr_approvals (
                    workspace_id, repository, number, title, url, approver, approved_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7)
                ON CONFLICT (workspace_id, repository, number) DO UPDATE
                SET title = EXCLUDED.title,
                    url = EXCLUDED.url,
                    approver = EXCLUDED.approver,
                    approved_at = EXCLUDED.approved_at
                WHERE EXCLUDED.approved_at > github_pr_approvals.approved_at
                "#,
            )
            .bind(ws)
            .bind(&p.repository)
            .bind(p.number)
            .bind(&p.title)
            .bind(&p.url)
            .bind(&p.approver)
            .bind(p.approved_at)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }
}
