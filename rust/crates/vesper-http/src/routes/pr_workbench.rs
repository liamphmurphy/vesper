//! PR Workbench routes, ported from `server/internal/httpapi/pr_workbench.go`.
//!
//! Mounts all 17 `/api/v1/github/prs*` endpoints:
//! - `GET    /api/v1/github/prs`
//! - `GET    /api/v1/github/prs/{owner}/{repo}/{number}`
//! - `PUT    /api/v1/github/prs/{owner}/{repo}/{number}/viewed`
//! - `GET    /api/v1/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log`
//! - `POST   /api/v1/github/prs/{owner}/{repo}/{number}/prereview`
//! - `PUT    /api/v1/github/prs/{owner}/{repo}/{number}/review`
//! - `POST   /api/v1/github/prs/{owner}/{repo}/{number}/comments`
//! - `PATCH  /api/v1/github/prs/comments/{id}`
//! - `DELETE /api/v1/github/prs/comments/{id}`
//! - `POST   /api/v1/github/prs/comments/{id}/promote`
//! - `POST   /api/v1/github/prs/comments/{id}/dismiss`
//! - `POST   /api/v1/github/prs/reviews/{id}/submit`
//! - `POST   /api/v1/github/prs/reviews/{id}/reject`
//! - `POST   /api/v1/github/prs/{owner}/{repo}/{number}/threads/reply`
//! - `POST   /api/v1/github/prs/{owner}/{repo}/{number}/threads/resolve`
//! - `POST   /api/v1/github/prs/{owner}/{repo}/{number}/merge`
//! - `POST   /api/v1/github/prs/{owner}/{repo}/{number}/fix-loop`

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::secrets::Service as SecretsService;
use vesper_dev::githubpr::{
    AddCommentInput, DraftReviewInput, GUIDE_VIEW_UNVIEWED, GUIDE_VIEW_VIEWED, GitHubPrError,
    MergeInput, PRCheckRun, PRDetail, PRReviewRecord, PRReviewThreadItem,
    Service as GitHubPrService, SubmitReviewComment, SubmitReviewInput, UpdateCommentInput,
    WorkbenchPRItem, WorkbenchStore, build_review_guide, run_parallel_pre_review,
};
use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const JSON_BODY_LIMIT: usize = 1 << 20;

type Handled = Result<Response, ApiError>;

/// Non-OpenAPI `(METHOD, path)` entries mounted by this module (relative to `/api/v1`).
pub const ROUTES: &[(&str, &str)] = &[
    ("GET", "/github/prs"),
    ("GET", "/github/prs/{owner}/{repo}/{number}"),
    ("PUT", "/github/prs/{owner}/{repo}/{number}/viewed"),
    (
        "GET",
        "/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log",
    ),
    ("POST", "/github/prs/{owner}/{repo}/{number}/prereview"),
    ("PUT", "/github/prs/{owner}/{repo}/{number}/review"),
    ("POST", "/github/prs/{owner}/{repo}/{number}/comments"),
    ("PATCH", "/github/prs/comments/{id}"),
    ("DELETE", "/github/prs/comments/{id}"),
    ("POST", "/github/prs/comments/{id}/promote"),
    ("POST", "/github/prs/comments/{id}/dismiss"),
    ("POST", "/github/prs/reviews/{id}/submit"),
    ("POST", "/github/prs/reviews/{id}/reject"),
    ("POST", "/github/prs/{owner}/{repo}/{number}/threads/reply"),
    (
        "POST",
        "/github/prs/{owner}/{repo}/{number}/threads/resolve",
    ),
    ("POST", "/github/prs/{owner}/{repo}/{number}/merge"),
    ("POST", "/github/prs/{owner}/{repo}/{number}/fix-loop"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/github/prs", get(list_prs))
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}",
            get(get_pr_detail),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/viewed",
            put(set_file_viewed),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log",
            get(get_check_run_log),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/prereview",
            post(run_prereview),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/review",
            put(upsert_draft_review),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/comments",
            post(add_comment),
        )
        .route(
            "/api/v1/github/prs/comments/{id}",
            patch(update_comment).delete(delete_comment),
        )
        .route(
            "/api/v1/github/prs/comments/{id}/promote",
            post(promote_suggestion),
        )
        .route(
            "/api/v1/github/prs/comments/{id}/dismiss",
            post(dismiss_suggestion),
        )
        .route(
            "/api/v1/github/prs/reviews/{id}/submit",
            post(submit_review),
        )
        .route(
            "/api/v1/github/prs/reviews/{id}/reject",
            post(reject_review),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/threads/reply",
            post(reply_to_thread),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/threads/resolve",
            post(resolve_thread),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/merge",
            post(merge_pr),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/fix-loop",
            post(run_fix_loop),
        )
}

// ---------------------------------------------------------------------------
// Service / response / request helpers
// ---------------------------------------------------------------------------

fn github_pr_service() -> GitHubPrService {
    let base_url = std::env::var("GITHUB_API_URL").unwrap_or_default();
    GitHubPrService::new(base_url)
}

fn secret_box_from_env() -> Result<Option<Arc<SecretBox>>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw)
        .map(|opt| opt.map(Arc::new))
        .map_err(|e| ApiError::internal("secrets key", e))
}

async fn reveal_github_token(pool: &PgPool, ws: Uuid) -> Result<String, ApiError> {
    let Some(sbox) = secret_box_from_env()? else {
        return Ok(String::new());
    };
    let svc = SecretsService::new(pool.clone(), Some(sbox));
    match svc.reveal(ws, "git:pat").await {
        Ok(tok) => Ok(tok.trim().to_owned()),
        Err(AppError::NotFound | AppError::NoSecretsKey(_)) => Ok(String::new()),
        Err(err) => Err(ApiError::from(err)),
    }
}

async fn require_github_token(pool: &PgPool, ws: Uuid) -> Result<String, ApiError> {
    let token = reveal_github_token(pool, ws).await?;
    if token.is_empty() {
        return Err(ApiError::from(AppError::conflict(
            "no GitHub token: add git:pat in Settings → Connections & secrets",
        )));
    }
    Ok(token)
}

fn no_store_json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn no_store_no_content() -> Response {
    (
        StatusCode::NO_CONTENT,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
    )
        .into_response()
}

fn map_gh_err(what: &str, err: GitHubPrError) -> ApiError {
    match err {
        GitHubPrError::App(app) => ApiError::from(app),
        GitHubPrError::Sqlx(sqlx::Error::RowNotFound) => ApiError::from(AppError::NotFound),
        other => ApiError::internal(what, other),
    }
}

fn parse_pr_coords(
    owner: &str,
    repo: &str,
    number: &str,
) -> Result<(String, String, i32), ApiError> {
    let owner = owner.trim();
    let repo = repo.trim();
    let num = number.trim().parse::<i32>().ok();
    match num {
        Some(n) if !owner.is_empty() && !repo.is_empty() && n > 0 => {
            Ok((owner.to_owned(), repo.to_owned(), n))
        }
        _ => Err(ApiError::from(AppError::invalid(
            "pull_request",
            "valid owner, repo, and positive PR number are required",
        ))),
    }
}

fn parse_uuid(raw: &str, field: &str, message: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| ApiError::from(AppError::invalid(field, message)))
}

async fn decode_workbench_json<T: DeserializeOwned + Default>(
    body: Body,
    optional: bool,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, JSON_BODY_LIMIT)
        .await
        .map_err(|_| ApiError::from(AppError::invalid("body", "request body too large")))?;
    let trimmed = std::str::from_utf8(&bytes)
        .map(str::trim)
        .unwrap_or_default();
    if trimmed.is_empty() {
        if optional {
            return Ok(T::default());
        }
        return Err(ApiError::from(AppError::invalid(
            "body",
            "JSON body is required",
        )));
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::from(AppError::invalid("body", format!("invalid JSON: {e}"))))
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
struct LinkedPushRequestSummary {
    id: Uuid,
    chat_id: Uuid,
    branch: String,
    repo_url: String,
    state: String,
    pr_url: String,
}

async fn linked_push_requests_by_pr_url(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
) -> HashMap<String, Uuid> {
    let mut out = HashMap::new();
    let rows: Result<Vec<(Uuid, String)>, _> = sqlx::query_as(
        "SELECT id, pr_url \
         FROM push_requests \
         WHERE workspace_id = $1 AND user_id = $2 AND pr_url IS NOT NULL AND pr_url <> '' \
         ORDER BY created_at DESC",
    )
    .bind(ws)
    .bind(user_id)
    .fetch_all(pool)
    .await;
    if let Ok(rows) = rows {
        for (id, pr_url) in rows {
            let key = pr_url.trim().to_ascii_lowercase();
            out.entry(key).or_insert(id);
        }
    }
    out
}

async fn find_linked_push_request(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    owner: &str,
    repo: &str,
    number: i32,
) -> Option<LinkedPushRequestSummary> {
    let pr_url = format!("https://github.com/{owner}/{repo}/pull/{number}");
    sqlx::query_as(
        "SELECT id, chat_id, branch, repo_url, state, COALESCE(pr_url, '') AS pr_url \
         FROM push_requests \
         WHERE workspace_id = $1 AND user_id = $2 AND lower(pr_url) = lower($3) \
         ORDER BY created_at DESC \
         LIMIT 1",
    )
    .bind(ws)
    .bind(user_id)
    .bind(&pr_url)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

fn is_pr_check_failure(conclusion: &str) -> bool {
    matches!(
        conclusion.trim().to_ascii_lowercase().as_str(),
        "failure" | "timed_out" | "action_required" | "startup_failure"
    )
}

fn tail_snippet(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

fn build_workbench_fix_loop_prompt(
    detail: &PRDetail,
    mode: &str,
    failing_checks: &[PRCheckRun],
    check_logs: &HashMap<i64, String>,
    unresolved_threads: &[PRReviewThreadItem],
    extra: &str,
) -> String {
    let mut b = String::new();
    let _ = writeln!(
        b,
        "Work on pull request {} (`{}#{}`: {}).",
        detail.url, detail.repository, detail.number, detail.title
    );
    if !detail.head_ref.is_empty() {
        let _ = write!(
            b,
            "Check out and commit onto existing branch `{}` (base `{}`; run `git fetch origin` first so you include the latest commits).\n\n",
            detail.head_ref, detail.base_ref
        );
    }

    if !failing_checks.is_empty() {
        let _ = write!(b, "## Failing CI Checks ({})\n\n", failing_checks.len());
        for (i, cr) in failing_checks.iter().enumerate() {
            let _ = write!(b, "{}. **{}** ({})", i + 1, cr.name, cr.conclusion);
            if !cr.title.is_empty() {
                b.push_str(" — ");
                b.push_str(&cr.title);
            }
            b.push('\n');
            if !cr.summary.is_empty() {
                b.push_str("   ");
                b.push_str(&cr.summary.replace('\n', "\n   "));
                b.push('\n');
            }
            if let Some(snippet) = check_logs.get(&cr.id) {
                b.push_str("```text\n");
                b.push_str(snippet);
                b.push_str("\n```\n");
            }
        }
        b.push('\n');
    }

    if !unresolved_threads.is_empty() {
        let _ = write!(
            b,
            "## Unresolved Review Threads ({})\n\n",
            unresolved_threads.len()
        );
        for (i, th) in unresolved_threads.iter().enumerate() {
            let loc = if th.line > 0 {
                format!("{}:{}", th.path, th.line)
            } else {
                th.path.clone()
            };
            let _ = writeln!(b, "### {}. `{loc}`", i + 1);
            for c in &th.comments {
                let _ = writeln!(b, "- **@{}**: {}", c.author_login, c.body.trim());
            }
            b.push('\n');
        }
    }

    if failing_checks.is_empty() && unresolved_threads.is_empty() {
        let _ = write!(
            b,
            "Requested fix mode: `{mode}`. Inspect the PR branch `{}`, verify tests and lint pass, and address any remaining issues.\n\n",
            detail.head_ref
        );
    }

    if !extra.trim().is_empty() {
        b.push_str("## Additional Instructions\n\n");
        b.push_str(extra.trim());
        b.push_str("\n\n");
    }

    b.push_str("After fixing the issues and running the relevant test suite:\n");
    if !detail.head_ref.is_empty() {
        let _ = writeln!(
            b,
            "1. Commit your changes on `{}` and call `request_push` targeting that branch so the PR updates.",
            detail.head_ref
        );
    } else {
        b.push_str(
            "1. Commit your changes on the PR branch and call `request_push` so the PR updates.\n",
        );
    }
    b.push_str("2. If you addressed review threads, stage draft replies with `draft_pr_thread_reply` so the person can review and send them.\n");
    b
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct ListPrsQuery {
    scope: Option<String>,
    refresh: Option<String>,
}

/// 1. `GET /api/v1/github/prs`
async fn list_prs(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListPrsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let scope = q
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all")
        .to_owned();
    let refresh = q
        .refresh
        .as_deref()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let token = reveal_github_token(&state.pool, ws).await?;
    let st = WorkbenchStore::new(state.pool.clone());
    let pending: Vec<PRReviewRecord> = st
        .list_pending_reviews(ws, user.id)
        .await
        .unwrap_or_default();

    if token.is_empty() {
        return Ok(no_store_json(
            StatusCode::OK,
            &json!({
                "configured": false,
                "scope": scope,
                "synced_at": Utc::now(),
                "items": Vec::<WorkbenchPRItem>::new(),
                "pending_reviews": pending,
            }),
        ));
    }

    let mut feed = github_pr_service()
        .list_workbench_prs(ws, &token, &scope, refresh)
        .await
        .map_err(|e| map_gh_err("list workbench prs", e))?;
    let local_statuses = st
        .local_review_statuses(ws, user.id)
        .await
        .unwrap_or_default();
    let linked_by_url = linked_push_requests_by_pr_url(&state.pool, ws, user.id).await;

    for item in &mut feed.items {
        let key = item.id.to_ascii_lowercase();
        if let Some(status) = local_statuses.get(&key) {
            item.local_review_status = status.clone();
        }
        if let Some(pr_id) = linked_by_url.get(&item.url.to_ascii_lowercase()) {
            item.linked_push_request_id = Some(*pr_id);
        }
    }

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "configured": true,
            "viewer_login": feed.viewer_login,
            "scope": feed.scope,
            "synced_at": feed.synced_at,
            "items": feed.items,
            "pending_reviews": pending,
        }),
    ))
}

/// 2. `GET /api/v1/github/prs/{owner}/{repo}/{number}`
async fn get_pr_detail(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let token = require_github_token(&state.pool, ws).await?;

    let detail = github_pr_service()
        .get_pr_detail(&token, &owner, &repo, number)
        .await
        .map_err(|e| map_gh_err("get pr detail", e))?;
    let st = WorkbenchStore::new(state.pool.clone());
    let active = st
        .get_active_review(ws, user.id, &owner, &repo, number)
        .await
        .map_err(|e| map_gh_err("get active review", e))?;
    let views = st
        .list_file_views(ws, user.id, &owner, &repo, number)
        .await
        .map_err(|e| map_gh_err("list file views", e))?;
    let linked = find_linked_push_request(&state.pool, ws, user.id, &owner, &repo, number).await;
    let guide = build_review_guide(&detail, &active.comments, &views);

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "pr": detail,
            "active_review": active,
            "linked_push_request": linked,
            "guide": guide,
        }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct SetFileViewedBody {
    #[serde(default)]
    path: String,
    #[serde(default)]
    patch_hash: String,
    #[serde(default)]
    viewed: bool,
}

/// 2b. `PUT /api/v1/github/prs/{owner}/{repo}/{number}/viewed`
async fn set_file_viewed(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let req: SetFileViewedBody = decode_workbench_json(body, false).await?;

    let st = WorkbenchStore::new(state.pool.clone());
    st.set_file_viewed(
        ws,
        user.id,
        &owner,
        &repo,
        number,
        &req.path,
        &req.patch_hash,
        req.viewed,
    )
    .await
    .map_err(|e| map_gh_err("set file viewed", e))?;

    let view = if req.viewed {
        GUIDE_VIEW_VIEWED
    } else {
        GUIDE_VIEW_UNVIEWED
    };
    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "path": req.path.trim(),
            "view": view,
        }),
    ))
}

/// 3. `GET /api/v1/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log`
async fn get_check_run_log(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number, check_id)): Path<(String, String, String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, _) = parse_pr_coords(&owner, &repo, &number)?;
    let check_id = check_id
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|&id| id > 0)
        .ok_or_else(|| {
            ApiError::from(AppError::invalid("check_id", "must be a positive integer"))
        })?;
    let token = require_github_token(&state.pool, ws).await?;

    let log = github_pr_service()
        .get_check_run_log(&token, &owner, &repo, check_id)
        .await
        .map_err(|e| map_gh_err("get check run log", e))?;
    Ok(no_store_json(StatusCode::OK, &log))
}

#[derive(Debug, Default, Deserialize)]
struct PreReviewBody {
    #[serde(default)]
    angles: Vec<String>,
}

/// 4. `POST /api/v1/github/prs/{owner}/{repo}/{number}/prereview`
async fn run_prereview(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let req: PreReviewBody = decode_workbench_json(body, true).await?;
    let token = require_github_token(&state.pool, ws).await?;

    let detail = github_pr_service()
        .get_pr_detail(&token, &owner, &repo, number)
        .await
        .map_err(|e| map_gh_err("get pr detail for prereview", e))?;
    let st = WorkbenchStore::new(state.pool.clone());
    let res = run_parallel_pre_review(&st, ws, user.id, &detail, &req.angles)
        .await
        .map_err(|e| map_gh_err("run parallel prereview", e))?;
    Ok(no_store_json(StatusCode::OK, &res))
}

#[derive(Debug, Default, Deserialize)]
struct UpsertDraftReviewBody {
    #[serde(default)]
    event: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    head_sha: String,
    #[serde(default)]
    base_sha: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pr_url: String,
}

/// 5. `PUT /api/v1/github/prs/{owner}/{repo}/{number}/review`
async fn upsert_draft_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let req: UpsertDraftReviewBody = decode_workbench_json(body, false).await?;

    let pr_url = if req.pr_url.trim().is_empty() {
        format!("https://github.com/{owner}/{repo}/pull/{number}")
    } else {
        req.pr_url.trim().to_owned()
    };

    let st = WorkbenchStore::new(state.pool.clone());
    let record = st
        .upsert_draft_review(
            ws,
            user.id,
            DraftReviewInput {
                repo_owner: owner,
                repo_name: repo,
                pr_number: number,
                pr_url,
                title: req.title,
                head_sha: req.head_sha,
                base_sha: req.base_sha,
                draft_event: req.event,
                draft_body: req.body,
            },
        )
        .await
        .map_err(|e| map_gh_err("upsert draft review", e))?;
    Ok(no_store_json(StatusCode::OK, &record))
}

#[derive(Debug, Default, Deserialize)]
struct AddCommentBody {
    #[serde(default)]
    review_id: Option<Uuid>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    line: i32,
    #[serde(default)]
    side: String,
    #[serde(default)]
    start_line: Option<i32>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    head_sha: String,
}

/// 6. `POST /api/v1/github/prs/{owner}/{repo}/{number}/comments`
async fn add_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let req: AddCommentBody = decode_workbench_json(body, false).await?;

    let st = WorkbenchStore::new(state.pool.clone());
    let review_id = match req.review_id.filter(|id| !id.is_nil()) {
        Some(id) => id,
        None => {
            let draft = st
                .upsert_draft_review(
                    ws,
                    user.id,
                    DraftReviewInput {
                        repo_owner: owner.clone(),
                        repo_name: repo.clone(),
                        pr_number: number,
                        pr_url: format!("https://github.com/{owner}/{repo}/pull/{number}"),
                        head_sha: req.head_sha,
                        draft_event: "COMMENT".to_owned(),
                        ..DraftReviewInput::default()
                    },
                )
                .await
                .map_err(|e| map_gh_err("upsert draft review for comment", e))?;
            draft.id
        }
    };

    let comment = st
        .add_comment(
            ws,
            user.id,
            review_id,
            AddCommentInput {
                path: req.path,
                line: req.line,
                side: req.side,
                start_line: req.start_line,
                body: req.body,
                source: "user".to_owned(),
                status: "draft".to_owned(),
                ..AddCommentInput::default()
            },
        )
        .await
        .map_err(|e| map_gh_err("add pr comment", e))?;
    Ok(no_store_json(StatusCode::CREATED, &comment))
}

#[derive(Debug, Default, Deserialize)]
struct UpdateCommentBody {
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    line: Option<i32>,
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    start_line: Option<i32>,
}

/// 7a. `PATCH /api/v1/github/prs/comments/{id}`
async fn update_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let comment_id = parse_uuid(&id, "id", "invalid comment UUID")?;
    let req: UpdateCommentBody = decode_workbench_json(body, false).await?;

    let st = WorkbenchStore::new(state.pool.clone());
    let updated = st
        .update_comment(
            ws,
            user.id,
            comment_id,
            UpdateCommentInput {
                body: req.body,
                line: req.line,
                side: req.side,
                start_line: req.start_line,
            },
        )
        .await
        .map_err(|e| map_gh_err("update pr comment", e))?;
    Ok(no_store_json(StatusCode::OK, &updated))
}

/// 7b. `DELETE /api/v1/github/prs/comments/{id}`
async fn delete_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let comment_id = parse_uuid(&id, "id", "invalid comment UUID")?;

    let st = WorkbenchStore::new(state.pool.clone());
    st.delete_comment(ws, user.id, comment_id)
        .await
        .map_err(|e| map_gh_err("delete pr comment", e))?;
    Ok(no_store_no_content())
}

#[derive(Debug, Default, Deserialize)]
struct PromoteSuggestionBody {
    #[serde(default)]
    body: String,
}

/// 8a. `POST /api/v1/github/prs/comments/{id}/promote`
async fn promote_suggestion(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let comment_id = parse_uuid(&id, "id", "invalid comment UUID")?;
    let req: PromoteSuggestionBody = decode_workbench_json(body, true).await?;

    let st = WorkbenchStore::new(state.pool.clone());
    let promoted = st
        .promote_suggestion(ws, user.id, comment_id, &req.body)
        .await
        .map_err(|e| map_gh_err("promote pr suggestion", e))?;
    Ok(no_store_json(StatusCode::OK, &promoted))
}

/// 8b. `POST /api/v1/github/prs/comments/{id}/dismiss`
async fn dismiss_suggestion(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let comment_id = parse_uuid(&id, "id", "invalid comment UUID")?;

    let st = WorkbenchStore::new(state.pool.clone());
    let dismissed = st
        .dismiss_suggestion(ws, user.id, comment_id)
        .await
        .map_err(|e| map_gh_err("dismiss pr suggestion", e))?;
    Ok(no_store_json(StatusCode::OK, &dismissed))
}

#[derive(Debug, Default, Deserialize)]
struct SubmitReviewBody {
    #[serde(default)]
    event: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    commit_id: String,
}

/// 9. `POST /api/v1/github/prs/reviews/{id}/submit`
async fn submit_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let review_id = parse_uuid(&id, "id", "invalid review UUID")?;
    let req: SubmitReviewBody = decode_workbench_json(body, true).await?;
    let token = require_github_token(&state.pool, ws).await?;

    let st = WorkbenchStore::new(state.pool.clone());
    let (rev, prior_status, comments) = st
        .claim_review_for_submit(ws, user.id, review_id)
        .await
        .map_err(|e| map_gh_err("claim review for submit", e))?;

    let event = if req.event.trim().is_empty() {
        rev.draft_event.clone()
    } else {
        req.event.trim().to_owned()
    };
    let review_body = if req.body.is_empty() {
        rev.draft_body.clone()
    } else {
        req.body
    };
    let commit_id = if req.commit_id.trim().is_empty() {
        rev.head_sha.clone()
    } else {
        req.commit_id.trim().to_owned()
    };

    let mut gh_comments = Vec::new();
    let mut submitted_ids = Vec::new();
    for c in &comments {
        if c.status != "draft" && c.status != "promoted" {
            continue;
        }
        gh_comments.push(SubmitReviewComment {
            path: c.path.clone(),
            line: c.line,
            side: c.side.clone(),
            start_line: c.start_line,
            start_side: String::new(),
            body: c.body.clone(),
        });
        submitted_ids.push(c.id);
    }

    let submitted = match github_pr_service()
        .submit_pr_review(
            &token,
            &rev.repo_owner,
            &rev.repo_name,
            rev.pr_number,
            SubmitReviewInput {
                event,
                body: review_body,
                commit_id,
                comments: gh_comments,
            },
        )
        .await
    {
        Ok(res) => res,
        Err(err) => {
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                st.revert_review_submit(rev.id, &prior_status),
            )
            .await;
            return Err(map_gh_err("submit pr review", err));
        }
    };

    let updated = tokio::time::timeout(
        Duration::from_secs(10),
        st.mark_review_submitted(rev.id, &submitted_ids),
    )
    .await
    .map_err(|_| ApiError::internal("mark review submitted", "timed out"))?
    .map_err(|e| map_gh_err("mark review submitted", e))?;

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "review": updated,
            "github_review": submitted,
            "submitted_comments": submitted_ids.len(),
        }),
    ))
}

/// 10. `POST /api/v1/github/prs/reviews/{id}/reject`
async fn reject_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let review_id = parse_uuid(&id, "id", "invalid review UUID")?;

    let st = WorkbenchStore::new(state.pool.clone());
    let rejected = st
        .reject_review(ws, user.id, review_id)
        .await
        .map_err(|e| map_gh_err("reject pr review", e))?;
    Ok(no_store_json(StatusCode::OK, &rejected))
}

#[derive(Debug, Default, Deserialize)]
struct ReplyToThreadBody {
    #[serde(default)]
    in_reply_to_id: i64,
    #[serde(default)]
    body: String,
}

/// 11a. `POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/reply`
async fn reply_to_thread(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let req: ReplyToThreadBody = decode_workbench_json(body, false).await?;
    if req.in_reply_to_id <= 0 || req.body.trim().is_empty() {
        return Err(ApiError::from(AppError::invalid(
            "body",
            "in_reply_to_id and body are required",
        )));
    }
    let token = require_github_token(&state.pool, ws).await?;

    let comment = github_pr_service()
        .reply_to_review_comment(&token, &owner, &repo, number, req.in_reply_to_id, &req.body)
        .await
        .map_err(|e| map_gh_err("reply to review thread", e))?;
    Ok(no_store_json(StatusCode::CREATED, &comment))
}

#[derive(Debug, Default, Deserialize)]
struct ResolveThreadBody {
    #[serde(default)]
    thread_node_id: String,
    #[serde(default)]
    resolved: bool,
}

/// 11b. `POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/resolve`
async fn resolve_thread(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let _ = parse_pr_coords(&owner, &repo, &number)?;
    let req: ResolveThreadBody = decode_workbench_json(body, false).await?;
    if req.thread_node_id.trim().is_empty() {
        return Err(ApiError::from(AppError::invalid(
            "thread_node_id",
            "required",
        )));
    }
    let token = require_github_token(&state.pool, ws).await?;

    github_pr_service()
        .resolve_review_thread(&token, &req.thread_node_id, req.resolved)
        .await
        .map_err(|e| map_gh_err("resolve review thread", e))?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "thread_node_id": req.thread_node_id,
            "resolved": req.resolved,
        }),
    ))
}

/// 11c. `POST /api/v1/github/prs/{owner}/{repo}/{number}/merge`
async fn merge_pr(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let req: MergeInput = decode_workbench_json(body, false).await?;
    let token = require_github_token(&state.pool, ws).await?;

    let merged = github_pr_service()
        .merge_pr(&token, &owner, &repo, number, req)
        .await
        .map_err(|e| map_gh_err("merge pr", e))?;
    Ok(no_store_json(StatusCode::OK, &merged))
}

#[derive(Debug, Default, Deserialize)]
struct FixLoopBody {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    extra_instructions: String,
}

/// 12. `POST /api/v1/github/prs/{owner}/{repo}/{number}/fix-loop`
async fn run_fix_loop(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_coords(&owner, &repo, &number)?;
    let req: FixLoopBody = decode_workbench_json(body, true).await?;

    let mode = {
        let m = req.mode.trim().to_ascii_lowercase();
        if m.is_empty() { "all".to_owned() } else { m }
    };
    if !matches!(mode.as_str(), "all" | "ci" | "review") {
        return Err(ApiError::from(AppError::invalid(
            "mode",
            "must be all, ci, or review",
        )));
    }

    let token = require_github_token(&state.pool, ws).await?;
    let gh = github_pr_service();
    let detail = gh
        .get_pr_detail(&token, &owner, &repo, number)
        .await
        .map_err(|e| map_gh_err("get pr detail for fix-loop", e))?;

    let mut failing_checks = Vec::new();
    let mut check_logs: HashMap<i64, String> = HashMap::new();
    if mode == "all" || mode == "ci" {
        for cr in &detail.check_runs {
            if cr.status == "completed" && is_pr_check_failure(&cr.conclusion) {
                failing_checks.push(cr.clone());
                if check_logs.len() < 3
                    && let Ok(log_res) = gh.get_check_run_log(&token, &owner, &repo, cr.id).await
                    && !log_res.log.trim().is_empty()
                {
                    let snippet = tail_snippet(&log_res.log, 4000).to_owned();
                    check_logs.insert(cr.id, snippet);
                }
            }
        }
    }

    let mut unresolved_threads = Vec::new();
    if mode == "all" || mode == "review" {
        for th in &detail.threads {
            if !th.resolved && !th.comments.is_empty() {
                unresolved_threads.push(th.clone());
            }
        }
    }

    let prompt = build_workbench_fix_loop_prompt(
        &detail,
        &mode,
        &failing_checks,
        &check_logs,
        &unresolved_threads,
        &req.extra_instructions,
    );
    let linked = find_linked_push_request(&state.pool, ws, user.id, &owner, &repo, number).await;

    let mut chat_id: Option<Uuid> = None;
    let mut message_id: Option<Uuid> = None;
    let mut linked_id: Option<Uuid> = None;

    if let Some(ref linked_pr) = linked {
        linked_id = Some(linked_pr.id);
        let mut msg_in = ChatMessageInput::default();
        msg_in.body = prompt.clone();
        if let Ok(msg) = state
            .runs
            .post_chat_message(ws, user.id, linked_pr.chat_id, msg_in)
            .await
        {
            chat_id = Some(linked_pr.chat_id);
            message_id = Some(msg.id);
        }
    }

    let final_chat_id = match chat_id {
        Some(id) => id,
        None => {
            let mut title = format!("Fix PR #{number}: {}", detail.title);
            if title.chars().count() > 180 {
                let truncated: String = title.chars().take(179).collect();
                title = format!("{truncated}…");
            }
            let mut first_msg = ChatMessageInput::default();
            first_msg.body = prompt;
            let chat = state
                .runs
                .start_chat(
                    ws,
                    user.id,
                    ChatInput {
                        title,
                        repo_url: format!("https://github.com/{owner}/{repo}.git"),
                        message: Some(first_msg),
                        ..ChatInput::default()
                    },
                )
                .await?;
            chat.id
        }
    };

    Ok(no_store_json(
        StatusCode::CREATED,
        &json!({
            "chat_id": final_chat_id,
            "message_id": message_id,
            "linked_push_request_id": linked_id,
            "repository": detail.repository,
            "pr_number": detail.number,
            "branch": detail.head_ref,
            "failing_checks": failing_checks.len(),
            "unresolved_threads": unresolved_threads.len(),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use vesper_dev::githubpr::PRReviewCommentItem;

    #[test]
    fn route_list_has_17_unique_entries() {
        assert_eq!(ROUTES.len(), 17);
        let set: HashSet<_> = ROUTES.iter().copied().collect();
        assert_eq!(set.len(), 17);
        // Ensure router builds without duplicate/conflicting path registrations.
        let _r = router();
    }

    #[test]
    fn parse_pr_coords_validates_inputs() {
        let (o, r, n) = parse_pr_coords(" acme ", " vesper ", "42").unwrap();
        assert_eq!((o.as_str(), r.as_str(), n), ("acme", "vesper", 42));
        assert!(parse_pr_coords("", "vesper", "42").is_err());
        assert!(parse_pr_coords("acme", "", "42").is_err());
        assert!(parse_pr_coords("acme", "vesper", "0").is_err());
        assert!(parse_pr_coords("acme", "vesper", "-1").is_err());
        assert!(parse_pr_coords("acme", "vesper", "abc").is_err());
    }

    #[test]
    fn check_failure_classifier_matches_go() {
        for c in [
            "failure",
            "FAILURE",
            "timed_out",
            "action_required",
            "startup_failure",
        ] {
            assert!(is_pr_check_failure(c));
        }
        for c in ["success", "neutral", "skipped", "cancelled", ""] {
            assert!(!is_pr_check_failure(c));
        }
    }

    #[test]
    fn tail_snippet_respects_utf8_boundaries() {
        let s = "hello — world";
        let tail = tail_snippet(s, 7);
        assert!(s.ends_with(tail));
        assert!(tail.len() <= 7);
    }

    #[test]
    fn build_fix_loop_prompt_includes_checks_threads_and_extra() {
        let detail = PRDetail {
            repository: "acme/vesper".into(),
            number: 99,
            title: "Fix thing".into(),
            url: "https://github.com/acme/vesper/pull/99".into(),
            head_ref: "fix/thing".into(),
            base_ref: "main".into(),
            ..Default::default()
        };
        let checks = vec![PRCheckRun {
            id: 7,
            name: "ci/test".into(),
            conclusion: "failure".into(),
            title: "unit failed".into(),
            summary: "line1\nline2".into(),
            ..Default::default()
        }];
        let mut logs = HashMap::new();
        logs.insert(7, "FAIL TestFoo".to_owned());
        let threads = vec![PRReviewThreadItem {
            path: "src/lib.rs".into(),
            line: 12,
            comments: vec![PRReviewCommentItem {
                author_login: "alice".into(),
                body: "Please handle nil".into(),
                ..Default::default()
            }],
            ..Default::default()
        }];

        let out = build_workbench_fix_loop_prompt(
            &detail,
            "all",
            &checks,
            &logs,
            &threads,
            "keep it tiny",
        );
        assert!(out.contains("acme/vesper#99"));
        assert!(out.contains("## Failing CI Checks (1)"));
        assert!(out.contains("FAIL TestFoo"));
        assert!(out.contains("## Unresolved Review Threads (1)"));
        assert!(out.contains("@alice"));
        assert!(out.contains("keep it tiny"));
        assert!(out.contains("`fix/thing`"));
    }
}
