//! GitHub PR workbench routes Go registers on the mux, outside OpenAPI
//! (`server/internal/httpapi/pr_workbench.go`).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::secrets::Service as SecretsService;
use vesper_dev::githubpr::{
    AddCommentInput, DraftReviewInput, GUIDE_VIEW_UNVIEWED, GUIDE_VIEW_VIEWED, GitHubPrError,
    MergeInput, PRCheckRun, PRDetail, PRReviewThreadItem, Service as GitHubPrService,
    SubmitReviewComment, SubmitReviewInput, UpdateCommentInput, WorkbenchStore, build_review_guide,
    run_parallel_pre_review, validate_git_ref, validate_repo_file_path,
};
use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

type Handled = Result<Response, ApiError>;

/// Go's `decodeWorkbenchJSON` reads at most 1 MiB.
const MAX_JSON_BODY: usize = 1 << 20;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/github/prs", get(list_prs))
        .route("/api/v1/github/prs/{owner}/{repo}/{number}", get(get_pr))
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/viewed",
            put(set_viewed),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/file",
            get(file_content),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log",
            get(check_log),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/prereview",
            post(prereview),
        )
        .route(
            "/api/v1/github/prs/{owner}/{repo}/{number}/review",
            put(upsert_review),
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
            post(promote_comment),
        )
        .route(
            "/api/v1/github/prs/comments/{id}/dismiss",
            post(dismiss_comment),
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
            post(reply_thread),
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
            post(fix_loop),
        )
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Go's `writeJSONStatus`: JSON with `Cache-Control: no-store`.
fn respond<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn no_content() -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// Go's handler wrapper maps `pgx.ErrNoRows` to not found and `responseError`
/// hides every other non-validation failure behind a 500.
pub(crate) fn gh_err(err: GitHubPrError) -> ApiError {
    match err {
        GitHubPrError::App(app) => ApiError::from(app),
        GitHubPrError::Sqlx(sqlx::Error::RowNotFound) => ApiError::from(AppError::not_found()),
        other => ApiError::internal("github pr workbench", other),
    }
}

fn app_err(err: AppError) -> ApiError {
    ApiError::from(err)
}

fn invalid(field: &str, message: &str) -> ApiError {
    ApiError::from(AppError::invalid(field, message))
}

fn parse_pr_params(
    owner: &str,
    repo: &str,
    number: &str,
) -> Result<(String, String, i32), ApiError> {
    let owner = owner.trim();
    let repo = repo.trim();
    match number.trim().parse::<i32>() {
        Ok(n) if github_name_ok(owner) && github_name_ok(repo) && n > 0 => {
            Ok((owner.to_owned(), repo.to_owned(), n))
        }
        _ => Err(invalid(
            "pull_request",
            "valid owner, repo, and positive PR number are required",
        )),
    }
}

/// A GitHub owner or repository name: they're interpolated into api.github.com
/// paths sent with the person's token, so `.`/`..` (path traversal after URL
/// normalisation) and anything outside GitHub's name alphabet is refused.
fn github_name_ok(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn parse_id(raw: &str, what: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| invalid("id", &format!("invalid {what} UUID")))
}

/// Go's `decodeWorkbenchJSON`: an empty body is an error unless `optional`.
async fn decode_body<T: serde::de::DeserializeOwned + Default>(
    body: Body,
    optional: bool,
) -> Result<T, ApiError> {
    // Go truncates at the limit instead of refusing; an oversized body then
    // fails to parse the same way.
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| invalid("body", "invalid JSON: request body too large"))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        if optional {
            return Ok(T::default());
        }
        return Err(invalid("body", "JSON body is required"));
    }
    serde_json::from_slice(&bytes).map_err(|e| invalid("body", &format!("invalid JSON: {e}")))
}

/// Go decodes `null` as the zero value.
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn secrets_service(state: &AppState) -> Result<Option<SecretsService>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    let sbox = SecretBox::new(&raw).map_err(|e| ApiError::internal("secrets key", e))?;
    Ok(sbox.map(|b| SecretsService::new(state.pool.clone(), Some(Arc::new(b)))))
}

/// Go's `revealGitHubToken`: a missing secret or key is "no token".
pub(crate) async fn reveal_github_token(state: &AppState, ws: Uuid) -> Result<String, ApiError> {
    let Some(svc) = secrets_service(state)? else {
        return Ok(String::new());
    };
    match svc.reveal(ws, "git:pat").await {
        Ok(token) => Ok(token.trim().to_owned()),
        Err(AppError::NotFound | AppError::NoSecretsKey(_)) => Ok(String::new()),
        Err(e) => Err(app_err(e)),
    }
}

/// Go's `requireGitHubToken`.
async fn require_github_token(state: &AppState, ws: Uuid) -> Result<String, ApiError> {
    let token = reveal_github_token(state, ws).await?;
    if token.is_empty() {
        return Err(ApiError::from(AppError::conflict(
            "no GitHub token: add git:pat in Settings → Connections & secrets",
        )));
    }
    Ok(token)
}

/// Go's `githubPRService()`: one shared service (its feed caches live on it)
/// per API base URL.
pub(crate) fn github_service() -> Arc<GitHubPrService> {
    static SERVICES: LazyLock<Mutex<HashMap<String, Arc<GitHubPrService>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let base_url = std::env::var("GITHUB_API_URL").unwrap_or_default();
    let mut guard = SERVICES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
        guard
            .entry(base_url.clone())
            .or_insert_with(|| Arc::new(GitHubPrService::new(base_url))),
    )
}

fn pr_url(owner: &str, repo: &str, number: i32) -> String {
    format!("https://github.com/{owner}/{repo}/pull/{number}")
}

#[derive(Serialize)]
struct LinkedPushRequest {
    id: Uuid,
    chat_id: Uuid,
    branch: String,
    repo_url: String,
    state: String,
    pr_url: String,
}

/// Go's `linkedPushRequestsByPRURL`: the newest push request per PR URL.
async fn linked_push_requests_by_pr_url(
    state: &AppState,
    ws: Uuid,
    user: Uuid,
) -> HashMap<String, Uuid> {
    let mut out = HashMap::new();
    let rows = sqlx::query(
        "SELECT id, pr_url
         FROM push_requests
         WHERE workspace_id = $1 AND user_id = $2 AND pr_url IS NOT NULL AND pr_url <> ''
         ORDER BY created_at DESC",
    )
    .bind(ws)
    .bind(user)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    for row in rows {
        let (Ok(id), Ok(url)) = (
            row.try_get::<Uuid, _>("id"),
            row.try_get::<String, _>("pr_url"),
        ) else {
            continue;
        };
        out.entry(url.trim().to_lowercase()).or_insert(id);
    }
    out
}

/// Go's `findLinkedPushRequest`.
async fn find_linked_push_request(
    state: &AppState,
    ws: Uuid,
    user: Uuid,
    owner: &str,
    repo: &str,
    number: i32,
) -> Option<LinkedPushRequest> {
    let row = sqlx::query(
        "SELECT id, chat_id, branch, repo_url, state, COALESCE(pr_url, '') AS pr_url
         FROM push_requests
         WHERE workspace_id = $1 AND user_id = $2 AND lower(pr_url) = lower($3)
         ORDER BY created_at DESC
         LIMIT 1",
    )
    .bind(ws)
    .bind(user)
    .bind(pr_url(owner, repo, number))
    .fetch_optional(&state.pool)
    .await
    .ok()??;
    Some(LinkedPushRequest {
        id: row.try_get("id").ok()?,
        chat_id: row.try_get("chat_id").ok()?,
        branch: row.try_get("branch").ok()?,
        repo_url: row.try_get("repo_url").ok()?,
        state: row.try_get("state").ok()?,
        pr_url: row.try_get("pr_url").ok()?,
    })
}

fn store(state: &AppState) -> WorkbenchStore {
    WorkbenchStore::new(state.pool.clone())
}

// ---------------------------------------------------------------------------
// GET /api/v1/github/prs
// ---------------------------------------------------------------------------

async fn list_prs(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let scope = q.get("scope").map_or("", |s| s.trim());
    let scope = if scope.is_empty() { "all" } else { scope };
    let refresh = q
        .get("refresh")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let token = reveal_github_token(&state, ws).await?;
    let st = store(&state);
    let pending = st.list_pending_reviews(ws, uid).await.unwrap_or_default();
    if token.is_empty() {
        return Ok(respond(
            StatusCode::OK,
            &json!({
                "configured": false,
                "scope": scope,
                "synced_at": Utc::now(),
                "items": [],
                "pending_reviews": pending,
            }),
        ));
    }

    let mut feed = github_service()
        .list_workbench_prs(ws, &token, scope, refresh)
        .await
        .map_err(gh_err)?;
    let local_statuses = st.local_review_statuses(ws, uid).await.unwrap_or_default();
    let linked = linked_push_requests_by_pr_url(&state, ws, uid).await;
    for item in &mut feed.items {
        if let Some(status) = local_statuses.get(&item.id.to_lowercase()) {
            item.local_review_status = status.clone();
        }
        if let Some(id) = linked.get(&item.url.to_lowercase()) {
            item.linked_push_request_id = Some(*id);
        }
    }

    let mut out = json!({
        "configured": true,
        "scope": feed.scope,
        "synced_at": feed.synced_at,
        "items": feed.items,
        "pending_reviews": pending,
    });
    // Go's `viewer_login` is always present (empty when unknown).
    out["viewer_login"] = json!(feed.viewer_login);
    Ok(respond(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// GET /api/v1/github/prs/{owner}/{repo}/{number}
// ---------------------------------------------------------------------------

async fn get_pr(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let token = require_github_token(&state, ws).await?;
    let detail = github_service()
        .get_pr_detail(&token, &owner, &repo, number)
        .await
        .map_err(gh_err)?;
    let st = store(&state);
    let active = st
        .get_active_review(ws, uid, &owner, &repo, number)
        .await
        .map_err(gh_err)?;
    let views = st
        .list_file_views(ws, uid, &owner, &repo, number)
        .await
        .map_err(gh_err)?;
    let linked = find_linked_push_request(&state, ws, uid, &owner, &repo, number).await;
    let guide = build_review_guide(&detail, &active.comments, &views);
    Ok(respond(
        StatusCode::OK,
        &json!({
            "pr": detail,
            "active_review": active,
            "linked_push_request": linked,
            "guide": guide,
        }),
    ))
}

// ---------------------------------------------------------------------------
// PUT .../viewed
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct ViewedBody {
    #[serde(deserialize_with = "null_default")]
    path: String,
    #[serde(deserialize_with = "null_default")]
    patch_hash: String,
    #[serde(deserialize_with = "null_default")]
    viewed: bool,
}

async fn set_viewed(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let body: ViewedBody = decode_body(body, false).await?;
    store(&state)
        .set_file_viewed(
            ws,
            uid,
            &owner,
            &repo,
            number,
            &body.path,
            &body.patch_hash,
            body.viewed,
        )
        .await
        .map_err(gh_err)?;
    let view = if body.viewed {
        GUIDE_VIEW_VIEWED
    } else {
        GUIDE_VIEW_UNVIEWED
    };
    Ok(respond(
        StatusCode::OK,
        &json!({ "path": body.path.trim(), "view": view }),
    ))
}

// ---------------------------------------------------------------------------
// GET .../file
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct FileContentQuery {
    path: String,
    #[serde(rename = "ref")]
    git_ref: String,
}

async fn file_content(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    Query(query): Query<FileContentQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, _) = parse_pr_params(&owner, &repo, &number)?;
    let path = validate_repo_file_path(&query.path).map_err(app_err)?;
    let git_ref = validate_git_ref(&query.git_ref).map_err(app_err)?;
    let token = require_github_token(&state, ws).await?;
    let content = github_service()
        .get_file_content(&token, &owner, &repo, &path, &git_ref)
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &content))
}

// ---------------------------------------------------------------------------
// GET .../checks/{check_id}/log
// ---------------------------------------------------------------------------

async fn check_log(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number, check_id)): Path<(String, String, String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, _) = parse_pr_params(&owner, &repo, &number)?;
    let check_id = match check_id.trim().parse::<i64>() {
        Ok(id) if id > 0 => id,
        _ => return Err(invalid("check_id", "must be a positive integer")),
    };
    let token = require_github_token(&state, ws).await?;
    let log = github_service()
        .get_check_run_log(&token, &owner, &repo, check_id)
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &log))
}

// ---------------------------------------------------------------------------
// POST .../prereview
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct PrereviewBody {
    #[serde(deserialize_with = "null_default")]
    angles: Vec<String>,
}

async fn prereview(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let body: PrereviewBody = decode_body(body, true).await?;
    let token = require_github_token(&state, ws).await?;
    let detail = github_service()
        .get_pr_detail(&token, &owner, &repo, number)
        .await
        .map_err(gh_err)?;
    let result = run_parallel_pre_review(&store(&state), ws, uid, &detail, &body.angles)
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &result))
}

// ---------------------------------------------------------------------------
// PUT .../review
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReviewBody {
    #[serde(deserialize_with = "null_default")]
    event: String,
    #[serde(deserialize_with = "null_default")]
    body: String,
    #[serde(deserialize_with = "null_default")]
    head_sha: String,
    #[serde(deserialize_with = "null_default")]
    base_sha: String,
    #[serde(deserialize_with = "null_default")]
    title: String,
    #[serde(deserialize_with = "null_default")]
    pr_url: String,
}

async fn upsert_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let body: ReviewBody = decode_body(body, false).await?;
    let url = body.pr_url.trim();
    let url = if url.is_empty() {
        pr_url(&owner, &repo, number)
    } else {
        url.to_owned()
    };
    let review = store(&state)
        .upsert_draft_review(
            ws,
            uid,
            DraftReviewInput {
                repo_owner: owner,
                repo_name: repo,
                pr_number: number,
                pr_url: url,
                title: body.title,
                head_sha: body.head_sha,
                base_sha: body.base_sha,
                draft_event: body.event,
                draft_body: body.body,
            },
        )
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &review))
}

// ---------------------------------------------------------------------------
// POST .../comments
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct AddCommentBody {
    review_id: Option<Uuid>,
    #[serde(deserialize_with = "null_default")]
    path: String,
    #[serde(deserialize_with = "null_default")]
    line: i32,
    #[serde(deserialize_with = "null_default")]
    side: String,
    start_line: Option<i32>,
    #[serde(deserialize_with = "null_default")]
    body: String,
    #[serde(deserialize_with = "null_default")]
    head_sha: String,
}

async fn add_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let body: AddCommentBody = decode_body(body, false).await?;
    let st = store(&state);
    let review_id = match body.review_id {
        Some(id) if !id.is_nil() => id,
        _ => {
            st.upsert_draft_review(
                ws,
                uid,
                DraftReviewInput {
                    pr_url: pr_url(&owner, &repo, number),
                    repo_owner: owner,
                    repo_name: repo,
                    pr_number: number,
                    head_sha: body.head_sha,
                    draft_event: "COMMENT".to_owned(),
                    ..Default::default()
                },
            )
            .await
            .map_err(gh_err)?
            .id
        }
    };
    let comment = st
        .add_comment(
            ws,
            uid,
            review_id,
            AddCommentInput {
                path: body.path,
                line: body.line,
                side: body.side,
                start_line: body.start_line,
                body: body.body,
                source: "user".to_owned(),
                status: "draft".to_owned(),
                ..Default::default()
            },
        )
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::CREATED, &comment))
}

// ---------------------------------------------------------------------------
// PATCH / DELETE /comments/{id}, promote, dismiss
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct UpdateCommentBody {
    body: Option<String>,
    line: Option<i32>,
    side: Option<String>,
    start_line: Option<i32>,
}

async fn update_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let id = parse_id(&id, "comment")?;
    let body: UpdateCommentBody = decode_body(body, false).await?;
    let comment = store(&state)
        .update_comment(
            ws,
            uid,
            id,
            UpdateCommentInput {
                body: body.body,
                line: body.line,
                side: body.side,
                start_line: body.start_line,
            },
        )
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &comment))
}

async fn delete_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id, "comment")?;
    store(&state)
        .delete_comment(user.workspace_id, user.id, id)
        .await
        .map_err(gh_err)?;
    Ok(no_content())
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PromoteBody {
    #[serde(deserialize_with = "null_default")]
    body: String,
}

async fn promote_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id, "comment")?;
    let body: PromoteBody = decode_body(body, true).await?;
    let comment = store(&state)
        .promote_suggestion(user.workspace_id, user.id, id, &body.body)
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &comment))
}

async fn dismiss_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id, "comment")?;
    let comment = store(&state)
        .dismiss_suggestion(user.workspace_id, user.id, id)
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &comment))
}

// ---------------------------------------------------------------------------
// POST /reviews/{id}/submit and /reject
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct SubmitBody {
    #[serde(deserialize_with = "null_default")]
    event: String,
    #[serde(deserialize_with = "null_default")]
    body: String,
    #[serde(deserialize_with = "null_default")]
    commit_id: String,
}

async fn submit_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let review_id = parse_id(&id, "review")?;
    let body: SubmitBody = decode_body(body, true).await?;
    let token = require_github_token(&state, ws).await?;
    let st = store(&state);
    let (rev, prior_status, comments) = st
        .claim_review_for_submit(ws, uid, review_id)
        .await
        .map_err(gh_err)?;

    let event = match body.event.trim() {
        "" => rev.draft_event.clone(),
        e => e.to_owned(),
    };
    let review_body = if body.body.is_empty() {
        rev.draft_body.clone()
    } else {
        body.body
    };
    let commit_id = match body.commit_id.trim() {
        "" => rev.head_sha.clone(),
        c => c.to_owned(),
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
            body: c.body.clone(),
            ..Default::default()
        });
        submitted_ids.push(c.id);
    }

    // The claim is only released by this task finishing: it runs detached so a
    // dropped connection (Go cancels the GitHub call, then reverts on a fresh
    // context) can't leave the review stuck in `submitting`.
    let rev_id = rev.id;
    let (owner, repo, pr_number) = (rev.repo_owner.clone(), rev.repo_name.clone(), rev.pr_number);
    let task = tokio::spawn(async move {
        let submitted = github_service()
            .submit_pr_review(
                &token,
                &owner,
                &repo,
                pr_number,
                SubmitReviewInput {
                    event,
                    body: review_body,
                    commit_id,
                    comments: gh_comments,
                },
            )
            .await;
        let submitted = match submitted {
            Ok(s) => s,
            Err(e) => {
                let _ = st.revert_review_submit(rev_id, &prior_status).await;
                return Err(gh_err(e));
            }
        };
        let updated = st
            .mark_review_submitted(rev_id, &submitted_ids)
            .await
            .map_err(gh_err)?;
        Ok(respond(
            StatusCode::OK,
            &json!({
                "review": updated,
                "github_review": submitted,
                "submitted_comments": submitted_ids.len(),
            }),
        ))
    });
    task.await
        .map_err(|e| ApiError::internal("submit review task", e))?
}

async fn reject_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id, "review")?;
    let review = store(&state)
        .reject_review(user.workspace_id, user.id, id)
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &review))
}

// ---------------------------------------------------------------------------
// POST .../threads/reply and /threads/resolve
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReplyBody {
    #[serde(deserialize_with = "null_default")]
    in_reply_to_id: i64,
    #[serde(deserialize_with = "null_default")]
    body: String,
}

async fn reply_thread(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let body: ReplyBody = decode_body(body, false).await?;
    if body.in_reply_to_id <= 0 || body.body.trim().is_empty() {
        return Err(invalid("body", "in_reply_to_id and body are required"));
    }
    let token = require_github_token(&state, ws).await?;
    let reply = github_service()
        .reply_to_review_comment(
            &token,
            &owner,
            &repo,
            number,
            body.in_reply_to_id,
            &body.body,
        )
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::CREATED, &reply))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ResolveBody {
    #[serde(deserialize_with = "null_default")]
    thread_node_id: String,
    #[serde(deserialize_with = "null_default")]
    resolved: bool,
}

async fn resolve_thread(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    parse_pr_params(&owner, &repo, &number)?;
    let body: ResolveBody = decode_body(body, false).await?;
    if body.thread_node_id.trim().is_empty() {
        return Err(invalid("thread_node_id", "required"));
    }
    let token = require_github_token(&state, ws).await?;
    github_service()
        .resolve_review_thread(&token, &body.thread_node_id, body.resolved)
        .await
        .map_err(gh_err)?;
    Ok(respond(
        StatusCode::OK,
        &json!({ "thread_node_id": body.thread_node_id, "resolved": body.resolved }),
    ))
}

// ---------------------------------------------------------------------------
// POST .../merge
// ---------------------------------------------------------------------------

async fn merge_pr(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let input: MergeInput = decode_body(body, false).await?;
    let token = require_github_token(&state, ws).await?;
    let result = github_service()
        .merge_pr(&token, &owner, &repo, number, input)
        .await
        .map_err(gh_err)?;
    Ok(respond(StatusCode::OK, &result))
}

// ---------------------------------------------------------------------------
// POST .../fix-loop
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct FixLoopBody {
    #[serde(deserialize_with = "null_default")]
    mode: String,
    #[serde(deserialize_with = "null_default")]
    extra_instructions: String,
}

fn is_pr_check_failure(conclusion: &str) -> bool {
    matches!(
        conclusion.trim().to_lowercase().as_str(),
        "failure" | "timed_out" | "action_required" | "startup_failure"
    )
}

/// The last `max` bytes of `s`, moved forward to a char boundary.
fn tail_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

async fn fix_loop(
    State(state): State<AppState>,
    ext: Extensions,
    Path((owner, repo, number)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (uid, ws) = (user.id, user.workspace_id);
    let (owner, repo, number) = parse_pr_params(&owner, &repo, &number)?;
    let body: FixLoopBody = decode_body(body, true).await?;
    let mode = body.mode.trim().to_lowercase();
    let mode = if mode.is_empty() {
        "all".to_owned()
    } else {
        mode
    };
    if !matches!(mode.as_str(), "all" | "ci" | "review") {
        return Err(invalid("mode", "must be all, ci, or review"));
    }

    let token = require_github_token(&state, ws).await?;
    let gh = github_service();
    let detail = gh
        .get_pr_detail(&token, &owner, &repo, number)
        .await
        .map_err(gh_err)?;

    let mut failing_checks: Vec<&PRCheckRun> = Vec::new();
    let mut check_logs: HashMap<i64, String> = HashMap::new();
    if mode == "all" || mode == "ci" {
        for cr in &detail.check_runs {
            if cr.status == "completed" && is_pr_check_failure(&cr.conclusion) {
                failing_checks.push(cr);
                if check_logs.len() < 3
                    && let Ok(log) = gh.get_check_run_log(&token, &owner, &repo, cr.id).await
                    && !log.log.trim().is_empty()
                {
                    check_logs.insert(cr.id, tail_bytes(&log.log, 4000).to_owned());
                }
            }
        }
    }

    let mut unresolved: Vec<&PRReviewThreadItem> = Vec::new();
    if mode == "all" || mode == "review" {
        unresolved.extend(
            detail
                .threads
                .iter()
                .filter(|t| !t.resolved && !t.comments.is_empty()),
        );
    }

    let prompt = build_fix_loop_prompt(
        &detail,
        &mode,
        &failing_checks,
        &check_logs,
        &unresolved,
        &body.extra_instructions,
    );
    let linked = find_linked_push_request(&state, ws, uid, &owner, &repo, number).await;

    let mut chat_id: Option<Uuid> = None;
    let mut message_id: Option<Uuid> = None;
    let mut linked_id: Option<Uuid> = None;
    if let Some(l) = &linked {
        linked_id = Some(l.id);
        let mut msg = ChatMessageInput::default();
        msg.body = prompt.clone();
        // Go ignores a failed post and starts a fresh chat instead.
        if let Ok(m) = state.runs.post_chat_message(ws, uid, l.chat_id, msg).await {
            chat_id = Some(l.chat_id);
            message_id = Some(m.id);
        }
    }
    let chat_id = match chat_id {
        Some(id) => id,
        None => {
            let mut title = format!("Fix PR #{number}: {}", detail.title);
            if title.chars().count() > 180 {
                title = title.chars().take(179).collect::<String>() + "…";
            }
            let mut msg = ChatMessageInput::default();
            msg.body = prompt;
            let chat = state
                .runs
                .start_chat(
                    ws,
                    uid,
                    ChatInput {
                        title,
                        repo_url: format!("https://github.com/{owner}/{repo}.git"),
                        message: Some(msg),
                        ..Default::default()
                    },
                )
                .await
                .map_err(app_err)?;
            chat.id
        }
    };

    Ok(respond(
        StatusCode::CREATED,
        &json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "linked_push_request_id": linked_id,
            "repository": detail.repository,
            "pr_number": detail.number,
            "branch": detail.head_ref,
            "failing_checks": failing_checks.len(),
            "unresolved_threads": unresolved.len(),
        }),
    ))
}

/// Go's `buildWorkbenchFixLoopPrompt`.
fn build_fix_loop_prompt(
    detail: &PRDetail,
    mode: &str,
    failing_checks: &[&PRCheckRun],
    check_logs: &HashMap<i64, String>,
    unresolved: &[&PRReviewThreadItem],
    extra: &str,
) -> String {
    use std::fmt::Write as _;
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

    if !unresolved.is_empty() {
        let _ = write!(b, "## Unresolved Review Threads ({})\n\n", unresolved.len());
        for (i, th) in unresolved.iter().enumerate() {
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

    if failing_checks.is_empty() && unresolved.is_empty() {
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
    if detail.head_ref.is_empty() {
        b.push_str(
            "1. Commit your changes on the PR branch and call `request_push` so the PR updates.\n",
        );
    } else {
        let _ = writeln!(
            b,
            "1. Commit your changes on `{}` and call `request_push` targeting that branch so the PR updates.",
            detail.head_ref
        );
    }
    b.push_str("2. If you addressed review threads, stage draft replies with `draft_pr_thread_reply` so the person can review and send them.\n");
    b
}

#[cfg(test)]
mod tests {

    #[test]
    fn pr_params_refuse_path_tricks() {
        assert!(parse_pr_params("octo-org", "my.repo_1", "7").is_ok());
        for (o, r) in [
            ("..", "r"),
            ("o", "."),
            ("o/x", "r"),
            ("o", "r?x"),
            ("", "r"),
            ("o", "%2e%2e"),
        ] {
            assert!(parse_pr_params(o, r, "7").is_err(), "{o}/{r}");
        }
        assert!(parse_pr_params("o", "r", "0").is_err());
    }

    use super::*;

    #[test]
    fn tail_bytes_keeps_char_boundary() {
        assert_eq!(tail_bytes("abcdef", 3), "def");
        assert_eq!(tail_bytes("abc", 10), "abc");
        // "é" is two bytes; cutting inside it moves forward.
        assert_eq!(tail_bytes("éa", 2), "a");
        assert_eq!(tail_bytes("éé", 3), "é");
    }

    #[test]
    fn check_failure_conclusions() {
        assert!(is_pr_check_failure(" Failure "));
        assert!(is_pr_check_failure("timed_out"));
        assert!(!is_pr_check_failure("success"));
        assert!(!is_pr_check_failure(""));
    }
}
