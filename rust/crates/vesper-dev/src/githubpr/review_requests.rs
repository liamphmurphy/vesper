//! GitHub PR service core, GraphQL/REST client, and review-requests feed,
//! ported from `server/internal/githubpr/review_requests.go`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::null_default;

pub const DEFAULT_BASE_URL: &str = "https://api.github.com";
pub const DEFAULT_TTL: Duration = Duration::from_secs(60);
pub(crate) const SEARCH_QUERY: &str = "is:pr is:open review-requested:@me sort:updated-desc";

/// Matches Go's `url.PathEscape` (leaves `-`, `_`, `.`, `~` unescaped).
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub(crate) fn path_escape(s: &str) -> String {
    utf8_percent_encode(s, PATH_SEGMENT).to_string()
}

/// Errors returned by [`Service`] and [`WorkbenchStore`].
#[derive(Debug, thiserror::Error)]
pub enum GitHubPrError {
    #[error(transparent)]
    App(#[from] AppError),
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// One open pull request awaiting the user's review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub id: String,
    pub number: i32,
    pub title: String,
    pub url: String,
    pub repository: String,
    pub author_login: String,
    pub author_avatar_url: String,
    pub draft: bool,
    pub direct: bool,
    pub team: bool,
    pub teams: Vec<String>,
    pub additions: i32,
    pub deletions: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Response returned for a workspace's review requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feed {
    pub viewer_login: String,
    pub synced_at: DateTime<Utc>,
    pub items: Vec<ReviewRequest>,
}

struct CachedFeed {
    feed: Feed,
    expires: Instant,
}

/// Fetches and caches GitHub PR review requests, workbench feeds, and PR details.
pub struct Service {
    pub base_url: String,
    pub client: reqwest::Client,
    pub ttl: Duration,
    cache: Mutex<HashMap<String, CachedFeed>>,
    pub(crate) workbench_cache: Mutex<HashMap<String, super::workbench::CachedWorkbenchFeed>>,
}

impl Default for Service {
    fn default() -> Self {
        Self::new(DEFAULT_BASE_URL)
    }
}

impl Service {
    pub fn new(base_url: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base_url: base_url.into(),
            client,
            ttl: DEFAULT_TTL,
            cache: Mutex::new(HashMap::new()),
            workbench_cache: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn effective_base_url(&self) -> &str {
        if self.base_url.is_empty() {
            DEFAULT_BASE_URL
        } else {
            self.base_url.trim_end_matches('/')
        }
    }

    pub(crate) fn effective_ttl(&self) -> Duration {
        if self.ttl.is_zero() {
            DEFAULT_TTL
        } else {
            self.ttl
        }
    }

    /// Posts one GraphQL query and returns the raw 200 response bytes.
    pub(crate) async fn graphql(
        &self,
        token: &str,
        query: &str,
        vars: serde_json::Value,
    ) -> Result<Vec<u8>, GitHubPrError> {
        let url = format!("{}/graphql", self.effective_base_url());
        let res = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "vesper")
            .json(&serde_json::json!({ "query": query, "variables": vars }))
            .send()
            .await
            .map_err(|e| GitHubPrError::Message(format!("GitHub lookup failed: {e}")))?;

        let status = res.status().as_u16();
        let raw = res.bytes().await?.to_vec();
        if status != 200 {
            #[derive(Deserialize)]
            struct ApiErr {
                #[serde(default)]
                message: String,
            }
            if let Ok(e) = serde_json::from_slice::<ApiErr>(&raw)
                && !e.message.is_empty()
            {
                return Err(GitHubPrError::Message(format!(
                    "GitHub answered {status}: {}",
                    e.message
                )));
            }
            return Err(GitHubPrError::Message(format!("GitHub answered {status}")));
        }
        Ok(raw)
    }

    /// Performs a GitHub REST API request and returns `(status, body_bytes)`.
    pub(crate) async fn rest_request(
        &self,
        method: reqwest::Method,
        path: &str,
        token: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, Vec<u8>), (u16, GitHubPrError)> {
        let url = format!("{}{path}", self.effective_base_url());
        let mut req = self
            .client
            .request(method, &url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "vesper");
        if !token.is_empty() {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let res = req.send().await.map_err(|e| {
            (
                0,
                GitHubPrError::Message(format!("GitHub request failed: {e}")),
            )
        })?;
        let status = res.status().as_u16();
        let raw = res
            .bytes()
            .await
            .map_err(|e| (status, GitHubPrError::Http(e)))?
            .to_vec();
        if !(200..300).contains(&status) {
            #[derive(Deserialize)]
            struct ApiErr {
                #[serde(default)]
                message: String,
            }
            let msg = serde_json::from_slice::<ApiErr>(&raw)
                .ok()
                .filter(|e| !e.message.is_empty())
                .map(|e| format!("GitHub answered {status}: {}", e.message))
                .unwrap_or_else(|| format!("GitHub answered {status}"));
            return Err((status, GitHubPrError::Message(msg)));
        }
        Ok((status, raw))
    }

    /// Returns open PRs requesting review from the token's user, serving a
    /// short-lived cache unless `refresh` is true.
    pub async fn list_review_requests(
        &self,
        workspace_id: Uuid,
        token: &str,
        refresh: bool,
    ) -> Result<Feed, GitHubPrError> {
        let hash = hex::encode(Sha256::digest(token.as_bytes()));
        let key = format!("{workspace_id}/{hash}");
        if !refresh
            && let Ok(guard) = self.cache.lock()
            && let Some(cached) = guard.get(&key)
            && Instant::now() < cached.expires
        {
            return Ok(cached.feed.clone());
        }

        let feed = self.fetch_review_requests(token).await?;
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(
                key,
                CachedFeed {
                    feed: feed.clone(),
                    expires: Instant::now() + self.effective_ttl(),
                },
            );
        }
        Ok(feed)
    }

    async fn fetch_review_requests(&self, token: &str) -> Result<Feed, GitHubPrError> {
        let raw = self
            .graphql(
                token,
                REVIEW_REQUESTS_GRAPHQL,
                serde_json::json!({ "q": SEARCH_QUERY }),
            )
            .await?;

        let resp: GraphQlResponse = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode GitHub response: {e}")))?;
        if !resp.errors.is_empty() && resp.data.search.nodes.is_empty() {
            return Err(GitHubPrError::Message(format!(
                "GitHub GraphQL error: {}",
                resp.errors[0].message
            )));
        }

        let viewer = resp.data.viewer.login;
        let mut items = Vec::with_capacity(resp.data.search.nodes.len());
        for n in resp.data.search.nodes.into_iter().flatten() {
            if n.number == 0 || n.url.is_empty() {
                continue;
            }
            let mut direct = false;
            let mut team = false;
            let mut teams = Vec::new();
            let mut seen_team = HashSet::new();
            for rr in n.review_requests.nodes.into_iter().flatten() {
                let Some(rev) = rr.requested_reviewer else {
                    continue;
                };
                match rev.type_name.as_str() {
                    "User" => {
                        if !viewer.is_empty() && rev.login.eq_ignore_ascii_case(&viewer) {
                            direct = true;
                        }
                    }
                    "Team" if !rev.slug.is_empty() => {
                        team = true;
                        let tag = format!("@{}", rev.slug);
                        if seen_team.insert(tag.clone()) {
                            teams.push(tag);
                        }
                    }
                    _ => {}
                }
            }
            if !direct && !team {
                direct = true;
            }
            let (author_login, author_avatar_url) = match n.author {
                Some(a) if !a.login.is_empty() => (a.login, a.avatar_url),
                _ => ("ghost".to_owned(), String::new()),
            };
            items.push(ReviewRequest {
                id: format!("{}#{}", n.repository.name_with_owner, n.number),
                number: n.number,
                title: n.title,
                url: n.url,
                repository: n.repository.name_with_owner,
                author_login,
                author_avatar_url,
                draft: n.is_draft,
                direct,
                team,
                teams,
                additions: n.additions,
                deletions: n.deletions,
                created_at: n.created_at,
                updated_at: n.updated_at,
            });
        }

        Ok(Feed {
            viewer_login: viewer,
            synced_at: Utc::now(),
            items,
        })
    }
}

const REVIEW_REQUESTS_GRAPHQL: &str = r#"query ReviewRequests($q: String!) {
  viewer { login }
  search(query: $q, type: ISSUE, first: 30) {
    nodes {
      ... on PullRequest {
        number
        title
        url
        isDraft
        additions
        deletions
        createdAt
        updatedAt
        repository { nameWithOwner }
        author { login avatarUrl }
        reviewRequests(first: 20) {
          nodes {
            requestedReviewer {
              __typename
              ... on User { login }
              ... on Team { slug }
            }
          }
        }
      }
    }
  }
}"#;

#[derive(Deserialize, Default)]
struct GraphQlResponse {
    #[serde(default, deserialize_with = "null_default")]
    data: GqlData,
    #[serde(default, deserialize_with = "null_default")]
    errors: Vec<GqlError>,
}

#[derive(Deserialize, Default)]
struct GqlError {
    #[serde(default, deserialize_with = "null_default")]
    message: String,
}

#[derive(Deserialize, Default)]
struct GqlData {
    #[serde(default, deserialize_with = "null_default")]
    viewer: GqlViewer,
    #[serde(default, deserialize_with = "null_default")]
    search: GqlSearch,
}

#[derive(Deserialize, Default)]
struct GqlViewer {
    #[serde(default, deserialize_with = "null_default")]
    login: String,
}

#[derive(Deserialize, Default)]
struct GqlSearch {
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlPrNode>>,
}

#[derive(Deserialize)]
struct GqlPrNode {
    #[serde(default, deserialize_with = "null_default")]
    number: i32,
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(default, deserialize_with = "null_default")]
    url: String,
    #[serde(default, deserialize_with = "null_default", rename = "isDraft")]
    is_draft: bool,
    #[serde(default, deserialize_with = "null_default")]
    additions: i32,
    #[serde(default, deserialize_with = "null_default")]
    deletions: i32,
    #[serde(default, deserialize_with = "null_default", rename = "createdAt")]
    created_at: DateTime<Utc>,
    #[serde(default, deserialize_with = "null_default", rename = "updatedAt")]
    updated_at: DateTime<Utc>,
    #[serde(default, deserialize_with = "null_default")]
    repository: GqlRepo,
    #[serde(default, deserialize_with = "null_default")]
    author: Option<GqlAuthor>,
    #[serde(default, deserialize_with = "null_default", rename = "reviewRequests")]
    review_requests: GqlReviewRequests,
}

#[derive(Deserialize, Default)]
struct GqlRepo {
    #[serde(default, deserialize_with = "null_default", rename = "nameWithOwner")]
    name_with_owner: String,
}

#[derive(Deserialize, Default)]
struct GqlAuthor {
    #[serde(default, deserialize_with = "null_default")]
    login: String,
    #[serde(default, deserialize_with = "null_default", rename = "avatarUrl")]
    avatar_url: String,
}

#[derive(Deserialize, Default)]
struct GqlReviewRequests {
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlReviewRequestNode>>,
}

#[derive(Deserialize, Default)]
struct GqlReviewRequestNode {
    #[serde(
        default,
        deserialize_with = "null_default",
        rename = "requestedReviewer"
    )]
    requested_reviewer: Option<GqlRequestedReviewer>,
}

#[derive(Deserialize, Default)]
struct GqlRequestedReviewer {
    #[serde(default, deserialize_with = "null_default", rename = "__typename")]
    type_name: String,
    #[serde(default, deserialize_with = "null_default")]
    login: String,
    #[serde(default, deserialize_with = "null_default")]
    slug: String,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    // GitHub returns `null` for search nodes the token can't see and for
    // nullable objects; Go's decoder treats them as zero values.
    #[test]
    fn review_requests_response_tolerates_null_nodes_and_objects() {
        let raw = r#"{"data":{"viewer":null,"search":{"nodes":[
            null,
            {"number":3,"title":null,"url":"https://github.com/o/r/pull/3","isDraft":null,
             "additions":null,"createdAt":null,"repository":null,"author":null,
             "reviewRequests":{"nodes":[null,{"requestedReviewer":null},
               {"requestedReviewer":{"__typename":"Team","login":null,"slug":"core"}}]}},
            {"number":4,"url":"u","reviewRequests":null}
        ]}},"errors":null}"#;
        let resp: GraphQlResponse = serde_json::from_str(raw).unwrap();
        assert_eq!(resp.data.viewer.login, "");
        assert!(resp.errors.is_empty());
        let nodes: Vec<GqlPrNode> = resp.data.search.nodes.into_iter().flatten().collect();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].title, "");
        assert_eq!(nodes[0].repository.name_with_owner, "");
        assert!(nodes[0].author.is_none());
        let rr: Vec<&GqlReviewRequestNode> =
            nodes[0].review_requests.nodes.iter().flatten().collect();
        assert_eq!(rr.len(), 2);
        assert!(rr[0].requested_reviewer.is_none());
        assert_eq!(rr[1].requested_reviewer.as_ref().unwrap().slug, "core");
        assert!(nodes[1].review_requests.nodes.is_empty());
    }
}
