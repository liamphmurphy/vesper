//! Pull request sync for pushed branches (Go's `prsync`, push-request half).
//!
//! No webhooks reach a laptop, so this polls GitHub for every pull request
//! Vesper pushed that is still open or a draft: its state (moving
//! `push_requests.pr_state` to merged or closed), the head commit's check
//! runs and the unresolved review threads (kept in `pr_feedback`). Requests
//! are conditional on stored ETags, so an unchanged PR costs a 304.
//!
//! The rows it writes are what the inbox's CI-failed and review-comment items,
//! the fix-CI follow-up prompt and the `pr_event` automations read; the
//! automation outbox's triggers (migration 00280) turn its transitions into
//! events, so nothing here calls into automations.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::approvals::Revealer;
use super::null_default;
use super::review_requests::{GitHubPrError, Service};

const MAX_FAILED_CHECKS: usize = 20;
const MAX_REVIEW_THREADS: usize = 25;
const MAX_THREAD_COMMENTS: usize = 10;
const MAX_FEEDBACK_TEXT: usize = 1500;
const MAX_DIFF_HUNK: usize = 800;
/// Open PRs one pass checks; the stalest are first.
const SYNC_BATCH: i64 = 50;
/// Response bodies past this are cut off before decoding.
const MAX_BODY: usize = 4 << 20;

/// One failing check run on a PR's head commit (stored in
/// `pr_feedback.failed_checks`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FailedCheck {
    pub name: String,
    pub conclusion: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

/// One comment in a review thread.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub author: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    pub created_at: DateTime<Utc>,
}

/// One unresolved inline review conversation (stored in
/// `pr_feedback.review_threads`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub line: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub diff_hunk: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outdated: bool,
    pub updated_at: DateTime<Utc>,
    pub comments: Vec<ReviewComment>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Polls the pull requests of push requests and records what it finds.
pub struct PrSyncer {
    pub pool: PgPool,
    pub secrets: Arc<dyn Revealer>,
    pub github: Arc<Service>,
    /// A PR isn't checked again until this many seconds after its last sync.
    pub min_age_secs: i32,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct OpenPr {
    id: Uuid,
    workspace_id: Uuid,
    pr_url: String,
    pr_state: Option<String>,
}

#[derive(Debug, Clone, Default, sqlx::FromRow)]
struct PrevFeedback {
    head_sha: String,
    pr_etag: String,
    checks_etag: String,
    reviews_etag: String,
    ci_state: String,
    failed_checks_count: i32,
    failed_checks: serde_json::Value,
    unresolved_threads: i32,
    review_threads: serde_json::Value,
    ci_failed_at: Option<DateTime<Utc>>,
    review_updated_at: Option<DateTime<Utc>>,
}

/// `owner/repo#number` parsed from a `https://github.com/...` PR URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrRef {
    pub owner: String,
    pub repo: String,
    pub number: i64,
}

pub(crate) fn parse_pr_url(url: &str) -> Option<PrRef> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    if parts.next()? != "pull" {
        return None;
    }
    let digits: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let number = digits.parse().ok().filter(|n| *n > 0)?;
    Some(PrRef {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        number,
    })
}

/// A conditional GET's outcome.
enum Fetched {
    NotModified,
    Ok { etag: String, body: Vec<u8> },
}

#[derive(Deserialize, Default)]
struct GhPr {
    #[serde(default, deserialize_with = "null_default")]
    state: String,
    #[serde(default, deserialize_with = "null_default")]
    merged: bool,
    #[serde(default, deserialize_with = "null_default")]
    draft: bool,
    #[serde(default, deserialize_with = "null_default")]
    head: GhHead,
}

#[derive(Deserialize, Default)]
struct GhHead {
    #[serde(default, deserialize_with = "null_default")]
    sha: String,
}

fn pr_state_of(pr: &GhPr) -> &'static str {
    if pr.merged {
        "merged"
    } else if pr.state == "closed" {
        "closed"
    } else if pr.draft {
        "draft"
    } else {
        "open"
    }
}

impl PrSyncer {
    /// Checks every open PR not synced within `min_age_secs`; returns how
    /// many it checked. One PR's failure is logged and backed off, not fatal.
    pub async fn once(&self) -> Result<usize, GitHubPrError> {
        let rows: Vec<OpenPr> = sqlx::query_as(
            "SELECT p.id, p.workspace_id, p.pr_url, p.pr_state
FROM push_requests p
WHERE p.pr_url IS NOT NULL AND coalesce(p.pr_state, 'open') IN ('draft', 'open')
  AND (p.pr_synced_at IS NULL OR p.pr_synced_at < now() - make_interval(secs => $1::int))
ORDER BY p.pr_synced_at NULLS FIRST
LIMIT $2",
        )
        .bind(self.min_age_secs)
        .bind(SYNC_BATCH)
        .fetch_all(&self.pool)
        .await?;
        self.sync_rows(&rows).await;
        Ok(rows.len())
    }

    /// Refreshes the open PRs of one person's Space now, ignoring
    /// `min_age_secs` (the Space's "sync branches" button).
    pub async fn sync_space(
        &self,
        ws: Uuid,
        user: Uuid,
        space: Uuid,
    ) -> Result<usize, GitHubPrError> {
        let rows: Vec<OpenPr> = sqlx::query_as(
            "SELECT p.id, p.workspace_id, p.pr_url, p.pr_state
FROM push_requests p
JOIN chat_sessions cs ON cs.id = p.chat_id
WHERE cs.space_id = $1 AND cs.workspace_id = $2 AND cs.created_by = $3
  AND NOT cs.hidden AND NOT cs.archived
  AND p.pr_url IS NOT NULL AND coalesce(p.pr_state, 'open') IN ('draft', 'open')
ORDER BY p.pr_synced_at NULLS FIRST
LIMIT $4",
        )
        .bind(space)
        .bind(ws)
        .bind(user)
        .bind(SYNC_BATCH)
        .fetch_all(&self.pool)
        .await?;
        self.sync_rows(&rows).await;
        Ok(rows.len())
    }

    async fn sync_rows(&self, rows: &[OpenPr]) {
        for p in rows {
            if let Err(err) = self.sync_push_request(p).await {
                tracing::warn!(push_request = %p.id, error = %err, "pr sync");
                // Back off until min_age passes rather than hammering GitHub.
                if let Err(e) = touch(&self.pool, p.id).await {
                    tracing::warn!(push_request = %p.id, error = %e, "pr sync touch");
                }
            }
        }
    }

    async fn sync_push_request(&self, p: &OpenPr) -> Result<(), GitHubPrError> {
        let Some(pr_ref) = parse_pr_url(&p.pr_url) else {
            // Not a GitHub PR URL: nothing to poll.
            return touch(&self.pool, p.id).await;
        };
        let prev: Option<PrevFeedback> = sqlx::query_as(
            "SELECT head_sha, pr_etag, checks_etag, reviews_etag, ci_state, failed_checks_count,
                    failed_checks, unresolved_threads, review_threads, ci_failed_at, review_updated_at
             FROM pr_feedback WHERE workspace_id = $1 AND pr_url = $2",
        )
        .bind(p.workspace_id)
        .bind(&p.pr_url)
        .fetch_optional(&self.pool)
        .await?;
        // Public repositories work without a token.
        let token = self
            .secrets
            .reveal(p.workspace_id, "git:pat")
            .await
            .unwrap_or_default();
        let prev_etag = prev.as_ref().map(|f| f.pr_etag.as_str()).unwrap_or("");
        let path = format!(
            "/repos/{}/{}/pulls/{}",
            pr_ref.owner, pr_ref.repo, pr_ref.number
        );
        let fetched = self.conditional_get(&path, &token, prev_etag).await?;

        let (state, head_sha, pr_etag, pr_not_modified) = match fetched {
            Fetched::NotModified => {
                touch(&self.pool, p.id).await?;
                let state = p.pr_state.clone().unwrap_or_else(|| "open".to_owned());
                let head = prev
                    .as_ref()
                    .map(|f| f.head_sha.clone())
                    .unwrap_or_default();
                (state, head, prev_etag.to_owned(), true)
            }
            Fetched::Ok { etag, body } => {
                let pr: GhPr = serde_json::from_slice(&body)?;
                let state = pr_state_of(&pr).to_owned();
                // The outbox triggers fire pr_event 'merged'/'closed' on this.
                sqlx::query(
                    "UPDATE push_requests SET pr_state = $2, pr_synced_at = now() WHERE id = $1",
                )
                .bind(p.id)
                .bind(&state)
                .execute(&self.pool)
                .await?;
                let etag = if etag.is_empty() {
                    prev_etag.to_owned()
                } else {
                    etag
                };
                (state, pr.head.sha, etag, false)
            }
        };

        if state == "open" || state == "draft" {
            self.sync_feedback(
                p,
                &pr_ref,
                prev.unwrap_or_default(),
                &token,
                &head_sha,
                &pr_etag,
                pr_not_modified,
            )
            .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn sync_feedback(
        &self,
        p: &OpenPr,
        pr_ref: &PrRef,
        prev: PrevFeedback,
        token: &str,
        head_sha: &str,
        pr_etag: &str,
        pr_not_modified: bool,
    ) -> Result<(), GitHubPrError> {
        let head_sha = if head_sha.is_empty() {
            prev.head_sha.clone()
        } else {
            head_sha.to_owned()
        };
        let same_head = !prev.head_sha.is_empty() && head_sha == prev.head_sha;

        // CI: carried over only for the same head commit.
        let mut ci_state = "unknown".to_owned();
        let mut failed_count = 0;
        let mut failed_json = serde_json::json!([]);
        let mut ci_failed_at = None;
        let mut checks_etag = String::new();
        if same_head {
            ci_state = prev.ci_state.clone();
            failed_count = prev.failed_checks_count;
            failed_json = prev.failed_checks.clone();
            ci_failed_at = prev.ci_failed_at;
            checks_etag = prev.checks_etag.clone();
        }
        if !head_sha.is_empty() {
            let path = format!(
                "/repos/{}/{}/commits/{}/check-runs?per_page=100",
                pr_ref.owner, pr_ref.repo, head_sha
            );
            match self.conditional_get(&path, token, &checks_etag).await {
                Err(err) => tracing::warn!(pr = %p.pr_url, error = %err, "pr sync check-runs"),
                Ok(Fetched::NotModified) => {}
                Ok(Fetched::Ok { etag, body }) => {
                    let runs = summarize_check_runs(&body)?;
                    checks_etag = etag;
                    ci_state = runs.ci_state.to_owned();
                    failed_count = i32::try_from(runs.failed.len()).unwrap_or(i32::MAX);
                    let same_failure = same_head
                        && prev.ci_state == "failing"
                        && same_failed_check_names(&prev.failed_checks, &runs.failed);
                    failed_json = serde_json::to_value(&runs.failed)?;
                    ci_failed_at = if ci_state != "failing" {
                        None
                    } else if same_failure && prev.ci_failed_at.is_some() {
                        // Unchanged failure: keep the time so nothing re-fires.
                        prev.ci_failed_at
                    } else {
                        Some(runs.failed_at.unwrap_or_else(Utc::now))
                    };
                }
            }
        }

        // Review threads.
        let mut reviews_etag = prev.reviews_etag.clone();
        let mut unresolved = prev.unresolved_threads;
        let mut threads_json = if prev.review_threads.is_null() {
            serde_json::json!([])
        } else {
            prev.review_threads.clone()
        };
        let mut review_updated_at = prev.review_updated_at;
        match self
            .fetch_review_threads(pr_ref, token, &prev.reviews_etag, pr_not_modified)
            .await
        {
            Err(err) => tracing::warn!(pr = %p.pr_url, error = %err, "pr sync review threads"),
            Ok(None) => {}
            Ok(Some((etag, threads))) => {
                reviews_etag = etag;
                unresolved = i32::try_from(threads.len()).unwrap_or(i32::MAX);
                review_updated_at = threads.iter().map(|t| t.updated_at).max();
                threads_json = serde_json::to_value(&threads)?;
            }
        }

        sqlx::query(
            "INSERT INTO pr_feedback (workspace_id, pr_url, head_sha, pr_etag, checks_etag, reviews_etag,
                ci_state, failed_checks_count, failed_checks, unresolved_threads, review_threads,
                ci_failed_at, review_updated_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, now())
             ON CONFLICT (workspace_id, pr_url) DO UPDATE SET
                head_sha = EXCLUDED.head_sha, pr_etag = EXCLUDED.pr_etag,
                checks_etag = EXCLUDED.checks_etag, reviews_etag = EXCLUDED.reviews_etag,
                ci_state = EXCLUDED.ci_state, failed_checks_count = EXCLUDED.failed_checks_count,
                failed_checks = EXCLUDED.failed_checks, unresolved_threads = EXCLUDED.unresolved_threads,
                review_threads = EXCLUDED.review_threads, ci_failed_at = EXCLUDED.ci_failed_at,
                review_updated_at = EXCLUDED.review_updated_at, updated_at = now()",
        )
        .bind(p.workspace_id)
        .bind(&p.pr_url)
        .bind(&head_sha)
        .bind(pr_etag)
        .bind(&checks_etag)
        .bind(&reviews_etag)
        .bind(&ci_state)
        .bind(failed_count)
        .bind(&failed_json)
        .bind(unresolved)
        .bind(&threads_json)
        .bind(ci_failed_at)
        .bind(review_updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns `None` when neither the PR nor its comments changed, else the
    /// new comments ETag and the unresolved threads. GraphQL knows which
    /// threads are resolved; the REST comments list is the fallback.
    async fn fetch_review_threads(
        &self,
        pr_ref: &PrRef,
        token: &str,
        prev_etag: &str,
        pr_not_modified: bool,
    ) -> Result<Option<(String, Vec<ReviewThread>)>, GitHubPrError> {
        let path = format!(
            "/repos/{}/{}/pulls/{}/comments?per_page=100",
            pr_ref.owner, pr_ref.repo, pr_ref.number
        );
        let rest = self.conditional_get(&path, token, prev_etag).await?;
        let (etag, rest_body) = match rest {
            Fetched::NotModified if pr_not_modified => return Ok(None),
            Fetched::NotModified => (prev_etag.to_owned(), None),
            Fetched::Ok { etag, body } => (etag, Some(body)),
        };
        let gql_err = if token.is_empty() {
            GitHubPrError::Message("no token for GraphQL".to_owned())
        } else {
            match self.review_threads_graphql(pr_ref, token).await {
                Ok(Some(threads)) => return Ok(Some((etag, threads))),
                Ok(None) => GitHubPrError::Message("pull request not found".to_owned()),
                Err(e) => e,
            }
        };
        match rest_body {
            Some(body) => {
                let comments: Vec<RestComment> = serde_json::from_slice(&body)?;
                Ok(Some((etag, group_rest_threads(comments))))
            }
            None => Err(gql_err),
        }
    }

    async fn review_threads_graphql(
        &self,
        pr_ref: &PrRef,
        token: &str,
    ) -> Result<Option<Vec<ReviewThread>>, GitHubPrError> {
        let raw = self
            .github
            .graphql(
                token,
                REVIEW_THREADS_GRAPHQL,
                serde_json::json!({
                    "owner": pr_ref.owner,
                    "repo": pr_ref.repo,
                    "number": pr_ref.number,
                }),
            )
            .await?;
        let resp: GqlResp = serde_json::from_slice(&raw)?;
        let Some(pr) = resp.data.repository.and_then(|r| r.pull_request) else {
            if let Some(e) = resp.errors.first() {
                return Err(GitHubPrError::Message(format!(
                    "GitHub GraphQL error: {}",
                    e.message
                )));
            }
            return Ok(None);
        };
        Ok(Some(graphql_threads(pr.review_threads.nodes)))
    }

    async fn conditional_get(
        &self,
        path: &str,
        token: &str,
        etag: &str,
    ) -> Result<Fetched, GitHubPrError> {
        let url = format!("{}{path}", self.github.effective_base_url());
        let mut req = self
            .github
            .client
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "vesper");
        if !token.is_empty() {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        if !etag.is_empty() {
            req = req.header("If-None-Match", etag);
        }
        let res = req.send().await?;
        let status = res.status().as_u16();
        if status == 304 {
            return Ok(Fetched::NotModified);
        }
        let new_etag = res
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let mut body = res.bytes().await?.to_vec();
        body.truncate(MAX_BODY);
        if status != 200 {
            return Err(GitHubPrError::Message(format!(
                "GitHub answered {status} for {path}"
            )));
        }
        Ok(Fetched::Ok {
            etag: new_etag,
            body,
        })
    }
}

async fn touch(pool: &PgPool, id: Uuid) -> Result<(), GitHubPrError> {
    sqlx::query("UPDATE push_requests SET pr_synced_at = now() WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[derive(Deserialize, Default)]
struct CheckRunsResp {
    #[serde(default, deserialize_with = "null_default")]
    check_runs: Vec<CheckRun>,
}

#[derive(Deserialize, Default, Clone)]
struct CheckRun {
    #[serde(default, deserialize_with = "null_default")]
    id: i64,
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    status: String,
    #[serde(default, deserialize_with = "null_default")]
    conclusion: String,
    #[serde(default, deserialize_with = "null_default")]
    details_url: String,
    #[serde(default, deserialize_with = "null_default")]
    html_url: String,
    #[serde(default, deserialize_with = "null_default")]
    completed_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "null_default")]
    output: CheckOutput,
}

#[derive(Deserialize, Default, Clone)]
struct CheckOutput {
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(default, deserialize_with = "null_default")]
    summary: String,
}

pub(crate) struct CheckRunsSummary {
    pub ci_state: &'static str,
    pub failed: Vec<FailedCheck>,
    pub failed_at: Option<DateTime<Utc>>,
}

fn is_failing(conclusion: &str) -> bool {
    matches!(
        conclusion.trim().to_ascii_lowercase().as_str(),
        "failure" | "timed_out" | "action_required" | "startup_failure"
    )
}

/// Whether check run `a` supersedes `b` (a re-run of the same check).
fn newer_run(a: &CheckRun, b: &CheckRun) -> bool {
    match (a.completed_at, b.completed_at) {
        (Some(x), Some(y)) if x != y => x > y,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        _ => a.id > b.id,
    }
}

/// Reduces a check-runs response to the latest run per check name.
pub(crate) fn summarize_check_runs(body: &[u8]) -> Result<CheckRunsSummary, GitHubPrError> {
    let parsed: CheckRunsResp = serde_json::from_slice(body)?;
    let mut order: Vec<String> = Vec::new();
    let mut latest: std::collections::HashMap<String, CheckRun> = Default::default();
    for cr in parsed.check_runs {
        let name = cr.name.trim().to_owned();
        if name.is_empty() {
            continue;
        }
        match latest.get(&name) {
            None => {
                order.push(name.clone());
                latest.insert(name, cr);
            }
            Some(prev) if newer_run(&cr, prev) => {
                latest.insert(name, cr);
            }
            Some(_) => {}
        }
    }
    let mut failed = Vec::new();
    let mut any_pending = false;
    let mut failed_at: Option<DateTime<Utc>> = None;
    for name in &order {
        let Some(cr) = latest.get(name) else { continue };
        if cr.status != "completed" {
            any_pending = true;
            continue;
        }
        if is_failing(&cr.conclusion) {
            if failed.len() < MAX_FAILED_CHECKS {
                failed.push(FailedCheck {
                    name: name.clone(),
                    conclusion: cr.conclusion.clone(),
                    details_url: if cr.details_url.is_empty() {
                        cr.html_url.clone()
                    } else {
                        cr.details_url.clone()
                    },
                    title: clip(cr.output.title.trim(), 200),
                    summary: clip(cr.output.summary.trim(), MAX_FEEDBACK_TEXT),
                });
            }
            if let Some(at) = cr.completed_at
                && failed_at.is_none_or(|f| at > f)
            {
                failed_at = Some(at);
            }
        }
    }
    let ci_state = if !failed.is_empty() {
        "failing"
    } else if any_pending {
        "pending"
    } else if !latest.is_empty() {
        "passing"
    } else {
        "unknown"
    };
    if failed.is_empty() {
        failed_at = None;
    }
    Ok(CheckRunsSummary {
        ci_state,
        failed,
        failed_at,
    })
}

fn same_failed_check_names(prev: &serde_json::Value, next: &[FailedCheck]) -> bool {
    let Ok(prev) = serde_json::from_value::<Vec<FailedCheck>>(prev.clone()) else {
        return false;
    };
    if prev.len() != next.len() {
        return false;
    }
    let mut a: Vec<&str> = prev.iter().map(|c| c.name.as_str()).collect();
    let mut b: Vec<&str> = next.iter().map(|c| c.name.as_str()).collect();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

const REVIEW_THREADS_GRAPHQL: &str = r#"query PRReviewThreads($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 50) {
        nodes {
          id
          isResolved
          isOutdated
          path
          line
          originalLine
          comments(first: 20) {
            nodes { author { login } body url createdAt diffHunk }
          }
        }
      }
    }
  }
}"#;

#[derive(Deserialize, Default)]
struct GqlResp {
    #[serde(default, deserialize_with = "null_default")]
    data: GqlData,
    #[serde(default, deserialize_with = "null_default")]
    errors: Vec<GqlErr>,
}

#[derive(Deserialize, Default)]
struct GqlErr {
    #[serde(default, deserialize_with = "null_default")]
    message: String,
}

#[derive(Deserialize, Default)]
struct GqlData {
    #[serde(default)]
    repository: Option<GqlRepo>,
}

#[derive(Deserialize, Default)]
struct GqlRepo {
    #[serde(default, rename = "pullRequest")]
    pull_request: Option<GqlPr>,
}

#[derive(Deserialize, Default)]
struct GqlPr {
    #[serde(default, deserialize_with = "null_default", rename = "reviewThreads")]
    review_threads: GqlThreads,
}

#[derive(Deserialize, Default)]
struct GqlThreads {
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlThread>>,
}

#[derive(Deserialize, Default)]
struct GqlComments {
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlComment>>,
}

#[derive(Deserialize, Default)]
struct GqlThread {
    #[serde(default, deserialize_with = "null_default")]
    id: String,
    #[serde(default, deserialize_with = "null_default", rename = "isResolved")]
    is_resolved: bool,
    #[serde(default, deserialize_with = "null_default", rename = "isOutdated")]
    is_outdated: bool,
    #[serde(default, deserialize_with = "null_default")]
    path: String,
    #[serde(default, deserialize_with = "null_default")]
    line: Option<i64>,
    #[serde(default, deserialize_with = "null_default", rename = "originalLine")]
    original_line: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    comments: GqlComments,
}

#[derive(Deserialize, Default)]
struct GqlComment {
    #[serde(default, deserialize_with = "null_default")]
    author: Option<GqlAuthor>,
    #[serde(default, deserialize_with = "null_default")]
    body: String,
    #[serde(default, deserialize_with = "null_default")]
    url: String,
    #[serde(default, deserialize_with = "null_default", rename = "createdAt")]
    created_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "null_default", rename = "diffHunk")]
    diff_hunk: String,
}

#[derive(Deserialize, Default)]
struct GqlAuthor {
    #[serde(default, deserialize_with = "null_default")]
    login: String,
}

fn line_of(line: Option<i64>, original: Option<i64>) -> i64 {
    line.filter(|l| *l > 0)
        .or(original.filter(|l| *l > 0))
        .unwrap_or(0)
}

fn author_or_reviewer(login: Option<&str>) -> String {
    match login {
        Some(l) if !l.is_empty() => l.to_owned(),
        _ => "reviewer".to_owned(),
    }
}

fn graphql_threads(nodes: Vec<Option<GqlThread>>) -> Vec<ReviewThread> {
    let mut out = Vec::new();
    for n in nodes.into_iter().flatten() {
        if n.is_resolved {
            continue;
        }
        let mut th = ReviewThread {
            id: n.id,
            path: n.path,
            line: line_of(n.line, n.original_line),
            outdated: n.is_outdated,
            ..ReviewThread::default()
        };
        for c in n.comments.nodes.into_iter().flatten() {
            if th.url.is_empty() {
                th.url = c.url.clone();
            }
            if th.diff_hunk.is_empty() && !c.diff_hunk.is_empty() {
                th.diff_hunk = clip(&c.diff_hunk, MAX_DIFF_HUNK);
            }
            let at = c.created_at.unwrap_or_default();
            if at > th.updated_at {
                th.updated_at = at;
            }
            if th.comments.len() < MAX_THREAD_COMMENTS {
                th.comments.push(ReviewComment {
                    author: author_or_reviewer(c.author.as_ref().map(|a| a.login.as_str())),
                    body: clip(c.body.trim(), MAX_FEEDBACK_TEXT),
                    url: c.url,
                    created_at: at,
                });
            }
        }
        if th.comments.is_empty() {
            continue;
        }
        out.push(th);
        if out.len() >= MAX_REVIEW_THREADS {
            break;
        }
    }
    out
}

#[derive(Deserialize, Default)]
struct RestComment {
    #[serde(default, deserialize_with = "null_default")]
    id: i64,
    #[serde(default, deserialize_with = "null_default")]
    in_reply_to_id: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    path: String,
    #[serde(default, deserialize_with = "null_default")]
    line: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    original_line: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    body: String,
    #[serde(default, deserialize_with = "null_default")]
    diff_hunk: String,
    #[serde(default, deserialize_with = "null_default")]
    html_url: String,
    #[serde(default, deserialize_with = "null_default")]
    created_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "null_default")]
    user: Option<GqlAuthor>,
}

/// Groups REST review comments into threads by their root comment. REST
/// can't tell resolved threads apart, so every thread counts.
fn group_rest_threads(comments: Vec<RestComment>) -> Vec<ReviewThread> {
    let mut order: Vec<i64> = Vec::new();
    let mut by_root: std::collections::HashMap<i64, ReviewThread> = Default::default();
    for c in comments {
        let root = c.in_reply_to_id.filter(|r| *r > 0).unwrap_or(c.id);
        let th = match by_root.entry(root) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                if order.len() >= MAX_REVIEW_THREADS {
                    continue;
                }
                order.push(root);
                e.insert(ReviewThread {
                    id: format!("rest-{root}"),
                    path: c.path.clone(),
                    line: line_of(c.line, c.original_line),
                    url: c.html_url.clone(),
                    diff_hunk: clip(&c.diff_hunk, MAX_DIFF_HUNK),
                    ..ReviewThread::default()
                })
            }
        };
        let at = c.created_at.unwrap_or_default();
        if at > th.updated_at {
            th.updated_at = at;
        }
        if th.comments.len() < MAX_THREAD_COMMENTS {
            th.comments.push(ReviewComment {
                author: author_or_reviewer(c.user.as_ref().map(|u| u.login.as_str())),
                body: clip(c.body.trim(), MAX_FEEDBACK_TEXT),
                url: c.html_url,
                created_at: at,
            });
        }
    }
    order
        .into_iter()
        .filter_map(|id| by_root.remove(&id))
        .filter(|t| !t.comments.is_empty())
        .collect()
}

#[cfg(test)]
#[path = "prsync_tests.rs"]
mod tests;
