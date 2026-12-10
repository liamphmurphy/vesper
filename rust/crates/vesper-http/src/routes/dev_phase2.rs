//! Phase 3b Dev domain HTTP routes (`vesper-dev` + `vesper-knowledge` folder syncs).
//!
//! Ported from `server/internal/httpapi/{github_reviews,playgrounds,dev_workspace,war_room,browser_extension,browser_copilot,evals,skill_proposals,checkpoints,folder_sync,packs}.go`.

use std::collections::HashSet;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;
use vesper_dev::browserext::{
    self, CoPilotCommandResultInput, MAX_PROMPT_RUNES, MAX_SELECTION_RUNES, MAX_TITLE_RUNES,
    STOP_BY_PERSON, STOP_NEVER_SHARE, Service as BrowserExtService,
    ServiceError as BrowserExtError, SetCoPilotParams, Snapshot as BrowserSnapshot,
    StartInput as BrowserStartInput,
};
use vesper_dev::checkpoints::{
    CaptureRequest as CheckpointCaptureRequest, CheckpointError, Service as CheckpointsService,
};
use vesper_dev::devworkspace;
use vesper_dev::evals::{
    Assertion as EvalAssertion, CreateSuiteInput, RunInput as EvalRunInput,
    Service as EvalsService, UpdateSuiteInput, builtin_preset_summaries,
};
use vesper_dev::packs::{self, ExistingInventory, Pack, PackCustomApp, SCHEMA_VERSION_V1};
use vesper_dev::playground::Spec as PlaygroundSpec;
use vesper_dev::skillproposals::{
    ActiveSkill, EnqueueMiningJobRequest, MiningPayload, ProposeRequest,
    Service as SkillProposalsService, normalize_scope,
};
use vesper_dev::warroom::{
    CommitDecisionInput, CreateSessionInput, PHASE_ALL, RecordOutcomeInput,
    Service as WarRoomService, SuggestPanelInput,
};
use vesper_harness::agentdef::Skill as AgentSkill;
use vesper_knowledge::wiki::{
    FolderSyncCreateInput, FolderSyncService, FolderSyncUpdateInput, Save as WikiSave,
    Service as WikiService,
};
use vesper_proto::error::ErrorCode;
use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    // GitHub PR review
    ("GET", "/github/review-requests"),
    // Playgrounds
    ("GET", "/chats/{id}/playground"),
    ("POST", "/chats/{id}/playground/{action}"),
    // Dev workspace
    ("GET", "/dev-workspace"),
    ("PATCH", "/dev-workspace"),
    ("POST", "/dev-workspace/action"),
    ("POST", "/dev-workspace/open-branch"),
];

const MAX_JSON_BODY: usize = 2 << 20;
const MAX_PACK_BODY: usize = 4 << 20;
const MAX_BROWSER_BODY: usize = 3 << 20;
const CLIPPINGS_FOLDER: &str = "Clippings";

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        // GitHub PR review (OpenAPI)
        .route(
            "/api/v1/github/review-requests",
            get(list_github_review_requests),
        )
        // Playgrounds (OpenAPI)
        .route("/api/v1/chats/{id}/playground", get(get_chat_playground))
        .route(
            "/api/v1/chats/{id}/playground/{action}",
            post(chat_playground_action),
        )
        // Dev workspace (OpenAPI)
        .route(
            "/api/v1/dev-workspace",
            get(get_dev_workspace).patch(update_dev_workspace),
        )
        .route("/api/v1/dev-workspace/action", post(dev_workspace_action))
        .route(
            "/api/v1/dev-workspace/open-branch",
            post(open_dev_workspace_branch),
        )
        // War Room
        .route(
            "/api/v1/war-room/sessions",
            get(list_war_room_sessions).post(create_war_room_session),
        )
        .route(
            "/api/v1/war-room/sessions/{id}",
            get(get_war_room_session).delete(delete_war_room_session),
        )
        .route(
            "/api/v1/war-room/sessions/{id}/run",
            post(run_war_room_session),
        )
        .route(
            "/api/v1/war-room/sessions/{id}/commit",
            post(commit_war_room_session),
        )
        .route(
            "/api/v1/war-room/decisions",
            get(list_war_room_decisions).post(create_war_room_decision),
        )
        .route(
            "/api/v1/war-room/decisions/due",
            get(list_due_war_room_decisions),
        )
        .route(
            "/api/v1/war-room/decisions/{id}/outcome",
            post(record_war_room_decision_outcome),
        )
        .route(
            "/api/v1/war-room/calibration",
            get(get_war_room_calibration),
        )
        .route(
            "/api/v1/war-room/suggest-panel",
            post(suggest_war_room_panel),
        )
        // Browser Extension
        .route(
            "/api/v1/browser-extension-token",
            post(mint_browser_extension_token),
        )
        .route(
            "/api/v1/chats/{id}/browser-share",
            get(get_chat_browser_share),
        )
        .route(
            "/api/v1/chats/{id}/browser-share/stop",
            post(stop_chat_browser_share),
        )
        .route(
            "/api/v1/browser-extension/config",
            get(get_browser_extension_config),
        )
        .route(
            "/api/v1/browser-extension/shares",
            post(start_browser_extension_share),
        )
        .route(
            "/api/v1/browser-extension/shares/{share}",
            get(get_browser_extension_share),
        )
        .route(
            "/api/v1/browser-extension/shares/{share}/snapshot",
            post(update_browser_extension_share_snapshot),
        )
        .route(
            "/api/v1/browser-extension/shares/{share}/stop",
            post(stop_browser_extension_share),
        )
        .route("/api/v1/browser-extension/ask", post(browser_extension_ask))
        .route(
            "/api/v1/browser-extension/clip",
            post(browser_extension_clip),
        )
        .route(
            "/api/v1/browser-extension/never-share",
            post(add_browser_extension_never_share),
        )
        .route(
            "/api/v1/browser-extension/never-share/{host}",
            delete(remove_browser_extension_never_share),
        )
        // Browser CoPilot
        .route(
            "/api/v1/chats/{id}/browser-copilot",
            post(set_chat_browser_copilot),
        )
        .route(
            "/api/v1/browser-copilot/pending",
            get(list_pending_browser_copilot),
        )
        .route(
            "/api/v1/browser-copilot/commands/{id}/result",
            post(submit_browser_copilot_result),
        )
        .route(
            "/api/v1/browser-copilot/commands/{id}/decision",
            post(decide_browser_copilot_command),
        )
        .route(
            "/api/v1/browser-copilot/takeover",
            post(takeover_browser_copilot),
        )
        // Evals
        .route(
            "/api/v1/evals/suites",
            get(list_eval_suites).post(create_eval_suite),
        )
        .route(
            "/api/v1/evals/suites/{id}",
            get(get_eval_suite)
                .patch(update_eval_suite)
                .delete(delete_eval_suite),
        )
        .route(
            "/api/v1/evals/suites/{id}/capture-chat",
            post(capture_eval_chat),
        )
        .route(
            "/api/v1/evals/suites/{id}/runs",
            get(list_eval_runs).post(execute_eval_run),
        )
        .route(
            "/api/v1/evals/runs/{runId}",
            get(get_eval_run).delete(delete_eval_run),
        )
        .route("/api/v1/evals/compare", get(compare_eval_runs))
        // Skill Proposals & Mining
        .route("/api/v1/skill-proposals", get(list_skill_proposals))
        .route(
            "/api/v1/skill-proposals/{id}/approve",
            post(approve_skill_proposal),
        )
        .route(
            "/api/v1/skill-proposals/{id}/reject",
            post(reject_skill_proposal),
        )
        .route(
            "/api/v1/skill-proposals/curator-pass",
            post(run_skill_curator_pass),
        )
        .route("/api/v1/active-skills", get(list_active_skills))
        .route("/api/v1/active-skills/{id}", delete(disable_active_skill))
        .route("/api/v1/skill-mining-jobs", get(list_skill_mining_jobs))
        .route(
            "/api/v1/skill-mining-jobs/trigger",
            post(trigger_skill_mining_job),
        )
        // Turn Checkpoints
        .route(
            "/api/v1/chats/{id}/checkpoints",
            get(list_chat_checkpoints).post(create_chat_checkpoint),
        )
        .route(
            "/api/v1/checkpoints/{id}/preview",
            get(preview_checkpoint_rollback),
        )
        .route(
            "/api/v1/checkpoints/{id}/rollback",
            post(rollback_checkpoint),
        )
        // Folder Syncs
        .route(
            "/api/v1/knowledge/folder-syncs",
            get(list_folder_syncs).post(create_folder_sync),
        )
        .route(
            "/api/v1/knowledge/folder-syncs/{id}",
            patch(update_folder_sync).delete(delete_folder_sync),
        )
        .route(
            "/api/v1/knowledge/folder-syncs/{id}/sync",
            post(sync_folder_sync_now),
        )
        .route(
            "/api/v1/knowledge/folder-syncs/{id}/conflicts",
            get(list_folder_sync_conflicts),
        )
        .route(
            "/api/v1/knowledge/folder-syncs/conflicts/{conflict_id}/resolve",
            post(resolve_folder_sync_conflict),
        )
        // Packs
        .route("/api/v1/packs/inspect", post(inspect_pack))
        .route("/api/v1/packs/install", post(install_pack))
        .route("/api/v1/packs/export", get(export_pack))
}

// ---------------------------------------------------------------------------
// Shared Helpers
// ---------------------------------------------------------------------------

async fn read_json<T: for<'de> Deserialize<'de>>(
    body: Body,
    max_bytes: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, max_bytes)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

async fn read_optional_json<T: for<'de> Deserialize<'de> + Default>(
    body: Body,
    max_bytes: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, max_bytes)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    if bytes.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be a UUID",
            field,
        )
    })
}

fn no_store_json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn no_content_no_store() -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn map_db_err(what: &str, err: sqlx::Error) -> ApiError {
    if matches!(err, sqlx::Error::RowNotFound) {
        ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
    } else {
        ApiError::internal(what, err)
    }
}

async fn run_local<F, Fut, T>(f: F) -> T
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
    T: Send + 'static,
{
    // spawn_blocking starts a new task, so carry the request's knowledge
    // viewer (a task-local) across explicitly.
    let viewer = vesper_core::pageview::from();
    let handle = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || {
        let local = tokio::task::LocalSet::new();
        handle.block_on(local.run_until(vesper_core::pageview::with(viewer, f())))
    })
    .await
    {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

fn map_checkpoint_err(err: CheckpointError) -> ApiError {
    match err {
        CheckpointError::NotFound => {
            ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
        }
        other => ApiError::internal("checkpoints", other),
    }
}

fn map_browser_err(err: BrowserExtError) -> ApiError {
    match err {
        BrowserExtError::Policy(p) => {
            ApiError::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, p.to_string())
        }
        BrowserExtError::App(app) => ApiError::from(app),
        other => ApiError::internal("browserext", other),
    }
}

async fn require_own_chat(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    chat_id: Uuid,
) -> Result<(Uuid, Option<String>), ApiError> {
    let row = sqlx::query(
        "SELECT id, created_by, repo_url FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
    )
    .bind(chat_id)
    .bind(ws)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "chat not found"))?;
    let created_by: Uuid = row.get("created_by");
    if created_by != user_id {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "chat not found",
        ));
    }
    let repo: Option<String> = row.get("repo_url");
    Ok((chat_id, repo))
}

// ---------------------------------------------------------------------------
// 1. GitHub PR Review Requests
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GitHubReviewQuery {
    refresh: Option<bool>,
}

async fn list_github_review_requests(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<GitHubReviewQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;

    // Go reveals the workspace's `git:pat` secret; no secret (or no secrets
    // key) is "not configured", not an error.
    let token = super::github_prs::reveal_github_token(&state, ws).await?;
    if token.is_empty() {
        return Ok(json_response(
            StatusCode::OK,
            &json!({
                "configured": false,
                "synced_at": Utc::now(),
                "items": [],
            }),
        ));
    }

    // One shared service per API URL, so its feed cache survives requests.
    let refresh = q.refresh.unwrap_or(false);
    let feed = super::github_prs::github_service()
        .list_review_requests(ws, &token, refresh)
        .await
        .map_err(super::github_prs::gh_err)?;

    let items: Vec<Value> = feed
        .items
        .into_iter()
        .map(|it| {
            let mut obj = json!({
                "id": it.id,
                "number": it.number,
                "title": it.title,
                "url": it.url,
                "repository": it.repository,
                "author_login": it.author_login,
                "draft": it.draft,
                "direct": it.direct,
                "team": it.team,
                "additions": it.additions,
                "deletions": it.deletions,
                "created_at": it.created_at,
                "updated_at": it.updated_at,
            });
            if !it.author_avatar_url.is_empty() {
                obj["author_avatar_url"] = json!(it.author_avatar_url);
            }
            if !it.teams.is_empty() {
                obj["teams"] = json!(it.teams);
            }
            obj
        })
        .collect();

    let mut out = json!({
        "configured": true,
        "synced_at": feed.synced_at,
        "items": items,
    });
    if !feed.viewer_login.is_empty() {
        out["viewer_login"] = json!(feed.viewer_login);
    }
    Ok(json_response(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// 2. Playgrounds
// ---------------------------------------------------------------------------

fn playground_row_to_json(row: &sqlx::postgres::PgRow) -> Value {
    let spec_bytes: Option<Vec<u8>> = row.try_get("spec").ok();
    let spec: PlaygroundSpec = spec_bytes
        .as_deref()
        .and_then(|b| serde_json::from_slice(b).ok())
        .unwrap_or_default();

    let processes: Vec<Value> = spec
        .processes
        .iter()
        .map(|p| json!({"name": p.name, "port": p.port}))
        .collect();
    let services: Vec<Value> = spec
        .services
        .iter()
        .map(|sv| json!({"image": sv.image, "name": sv.name}))
        .collect();
    let routes: Vec<Value> = spec
        .routes
        .iter()
        .map(|r| json!({"path": r.path, "process": r.process}))
        .collect();

    json!({
        "id": row.get::<Uuid, _>("id"),
        "chat_id": row.get::<Uuid, _>("chat_id"),
        "state": row.get::<String, _>("state"),
        "step": row.get::<Option<String>, _>("step"),
        "branch": row.get::<Option<String>, _>("branch"),
        "action": row.get::<Option<String>, _>("action"),
        "error": row.get::<Option<String>, _>("error"),
        "error_log": row.get::<Option<String>, _>("error_log"),
        "stop_reason": row.get::<Option<String>, _>("stop_reason"),
        "port": row.get::<Option<i32>, _>("port"),
        "idle_ttl_seconds": row.get::<Option<i32>, _>("idle_ttl_s"),
        "started_at": row.get::<Option<DateTime<Utc>>, _>("started_at"),
        "data_reset_at": row.get::<Option<DateTime<Utc>>, _>("data_reset_at"),
        "last_used_at": row.get::<Option<DateTime<Utc>>, _>("last_used_at"),
        "updated_at": row.get::<DateTime<Utc>, _>("updated_at"),
        "openapi": spec.openapi,
        "openapi_inferred": spec.openapi_inferred,
        "openapi_commit": spec.openapi_commit,
        "processes": processes,
        "services": services,
        "routes": routes,
    })
}

async fn get_chat_playground(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let (_, repo) = require_own_chat(&state, user.workspace_id, user.id, chat_id).await?;

    let saved_spec = if let Some(ref repo_url) = repo {
        let key = vesper_runner::testenv::repo_key(repo_url);
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM playground_specs WHERE workspace_id = $1 AND repo = $2)",
        )
        .bind(user.workspace_id)
        .bind(&key)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(false);
        exists
    } else {
        false
    };

    let row = sqlx::query(
        "SELECT id, chat_id, state, step, branch, action, error, error_log, stop_reason, \
                port, idle_ttl_s, started_at, data_reset_at, last_used_at, updated_at, spec \
         FROM playgrounds WHERE chat_id = $1 AND workspace_id = $2",
    )
    .bind(chat_id)
    .bind(user.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get playground", e))?;

    let playground = row.as_ref().map(playground_row_to_json);
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "playground": playground,
            "saved_spec": saved_spec,
        }),
    ))
}

async fn chat_playground_action(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, action)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    require_own_chat(&state, user.workspace_id, user.id, chat_id).await?;

    if !matches!(action.as_str(), "start" | "reset" | "stop") {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "action must be start, reset, or stop",
            "action",
        ));
    }

    let row = sqlx::query(
        "UPDATE playgrounds SET action = $3, updated_at = now() \
         WHERE chat_id = $1 AND workspace_id = $2 \
         RETURNING id, chat_id, state, step, branch, action, error, error_log, stop_reason, \
                   port, idle_ttl_s, started_at, data_reset_at, last_used_at, updated_at, spec",
    )
    .bind(chat_id)
    .bind(user.workspace_id)
    .bind(&action)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("playground action", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "playground not found",
        )
    })?;

    Ok(json_response(StatusCode::OK, &playground_row_to_json(&row)))
}

// ---------------------------------------------------------------------------
// 3. Dev Workspace
// ---------------------------------------------------------------------------

fn dev_workspace_row_to_json(row: &sqlx::postgres::PgRow) -> Value {
    let repos_raw: Value = row
        .try_get("repos")
        .unwrap_or_else(|_| Value::Array(vec![]));
    let extra_packages_raw: Value = row
        .try_get("extra_packages")
        .unwrap_or_else(|_| Value::Array(vec![]));
    json!({
        "enabled": row.get::<bool, _>("enabled"),
        "nix_mode": row.get::<String, _>("nix_mode"),
        "repos": repos_raw,
        "extra_packages": extra_packages_raw,
        "custom_zshrc": row.get::<Option<String>, _>("custom_zshrc"),
        "custom_tmux_conf": row.get::<Option<String>, _>("custom_tmux_conf"),
        "custom_gitconfig": row.get::<Option<String>, _>("custom_gitconfig"),
        "tmux_prefix": row.get::<String, _>("tmux_prefix"),
        "state": row.get::<String, _>("state"),
        "step": row.get::<Option<String>, _>("step"),
        "action": row.get::<Option<String>, _>("action"),
        "error": row.get::<Option<String>, _>("error"),
        "target_repo": row.get::<Option<String>, _>("target_repo"),
        "target_branch": row.get::<Option<String>, _>("target_branch"),
        "target_pr_number": row.get::<Option<i32>, _>("target_pr_number"),
        "updated_at": row.get::<DateTime<Utc>, _>("updated_at"),
    })
}

async fn get_dev_workspace(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let row = sqlx::query(
        "SELECT enabled, nix_mode, repos, extra_packages, custom_zshrc, custom_tmux_conf, \
                custom_gitconfig, tmux_prefix, state, step, action, error, \
                target_repo, target_branch, target_pr_number, updated_at \
         FROM dev_workspaces WHERE workspace_id = $1",
    )
    .bind(user.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get dev workspace", e))?;

    match row {
        None => Ok(json_response(
            StatusCode::OK,
            &json!({
                "enabled": false,
                "nix_mode": "default",
                "repos": [],
                "extra_packages": [],
                "tmux_prefix": "C-b",
                "state": "stopped",
                "updated_at": Utc::now(),
            }),
        )),
        Some(r) => Ok(json_response(
            StatusCode::OK,
            &dev_workspace_row_to_json(&r),
        )),
    }
}

#[derive(Deserialize)]
struct UpdateDevWorkspaceBody {
    enabled: Option<bool>,
    nix_mode: Option<String>,
    repos: Option<Vec<String>>,
    extra_packages: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    custom_zshrc: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    custom_tmux_conf: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    custom_gitconfig: Option<Option<String>>,
    tmux_prefix: Option<String>,
}

fn deserialize_optional_nullable<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

async fn update_dev_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let req: UpdateDevWorkspaceBody = read_json(body, MAX_JSON_BODY).await?;

    let cur = sqlx::query(
        "SELECT enabled, nix_mode, repos, extra_packages, custom_zshrc, custom_tmux_conf, \
                custom_gitconfig, tmux_prefix, state \
         FROM dev_workspaces WHERE workspace_id = $1",
    )
    .bind(ws)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get dev workspace", e))?;

    let has_cur = cur.is_some();
    let cur_enabled = cur
        .as_ref()
        .map(|r| r.get::<bool, _>("enabled"))
        .unwrap_or(false);
    let cur_state = cur
        .as_ref()
        .map(|r| r.get::<String, _>("state"))
        .unwrap_or_else(|| "stopped".to_owned());
    let cur_nix_mode = cur
        .as_ref()
        .map(|r| r.get::<String, _>("nix_mode"))
        .unwrap_or_else(|| "default".to_owned());
    let cur_repos: Vec<devworkspace::RepoSpec> = cur
        .as_ref()
        .and_then(|r| r.try_get::<Value, _>("repos").ok())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let cur_extra_packages: Vec<String> = cur
        .as_ref()
        .and_then(|r| r.try_get::<Value, _>("extra_packages").ok())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let mut custom_zshrc = cur
        .as_ref()
        .and_then(|r| r.get::<Option<String>, _>("custom_zshrc"));
    let mut custom_tmux_conf = cur
        .as_ref()
        .and_then(|r| r.get::<Option<String>, _>("custom_tmux_conf"));
    let mut custom_gitconfig = cur
        .as_ref()
        .and_then(|r| r.get::<Option<String>, _>("custom_gitconfig"));
    let mut tmux_prefix = cur
        .as_ref()
        .map(|r| r.get::<String, _>("tmux_prefix"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "C-b".to_owned());

    let enabled = req.enabled.unwrap_or(cur_enabled);
    let nix_mode = req.nix_mode.filter(|s| !s.is_empty()).unwrap_or_else(|| {
        if cur_nix_mode.is_empty() {
            "default".to_owned()
        } else {
            cur_nix_mode
        }
    });

    let mut repos = cur_repos;
    let mut repos_changed = false;
    if let Some(raw_repos) = req.repos {
        let mut resolved = Vec::with_capacity(raw_repos.len());
        let mut seen = HashSet::new();
        for raw in raw_repos {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    "required",
                    "repository",
                ));
            }
            let norm = devworkspace::normalize_repo_url(trimmed);
            if seen.insert(norm.clone()) {
                resolved.push(norm);
            }
        }
        repos = devworkspace::derive_repo_dirs(&resolved);
        repos_changed = true;
    }

    let mut extra_packages = cur_extra_packages;
    let mut packages_changed = false;
    if let Some(raw_pkgs) = req.extra_packages {
        let mut next_pkgs = Vec::with_capacity(raw_pkgs.len());
        let mut seen = HashSet::new();
        for raw in raw_pkgs {
            let pkg = devworkspace::validate_nix_package(&raw).map_err(|e| {
                ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    e.to_string(),
                    "extra_packages",
                )
            })?;
            if seen.insert(pkg.clone()) {
                next_pkgs.push(pkg);
            }
        }
        extra_packages = next_pkgs;
        packages_changed = true;
    }

    let mut shell_changed = false;
    let apply_shell =
        |slot: &mut Option<String>, incoming: Option<Option<String>>, changed: &mut bool| {
            if let Some(opt) = incoming {
                let next = opt.filter(|s| !s.trim().is_empty());
                if *slot != next {
                    *slot = next;
                    *changed = true;
                }
            }
        };
    apply_shell(&mut custom_zshrc, req.custom_zshrc, &mut shell_changed);
    apply_shell(
        &mut custom_tmux_conf,
        req.custom_tmux_conf,
        &mut shell_changed,
    );
    apply_shell(
        &mut custom_gitconfig,
        req.custom_gitconfig,
        &mut shell_changed,
    );
    if let Some(prefix) = req.tmux_prefix
        && prefix != tmux_prefix
    {
        tmux_prefix = prefix;
        shell_changed = true;
    }

    let action: Option<&str> = if !enabled && has_cur && (cur_enabled || cur_state != "stopped") {
        Some("stop")
    } else if enabled
        && (!has_cur
            || !cur_enabled
            || cur_state == "stopped"
            || cur_state == "error"
            || packages_changed)
    {
        Some("start")
    } else if enabled && (repos_changed || shell_changed) {
        Some("sync")
    } else {
        None
    };

    let repos_json =
        serde_json::to_value(&repos).map_err(|e| ApiError::internal("marshal repos", e))?;
    let extra_pkgs_json = serde_json::to_value(&extra_packages)
        .map_err(|e| ApiError::internal("marshal extra_packages", e))?;

    let row = sqlx::query(
        "INSERT INTO dev_workspaces ( \
            workspace_id, user_id, enabled, nix_mode, repos, extra_packages, \
            custom_zshrc, custom_tmux_conf, custom_gitconfig, tmux_prefix, action \
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
         ON CONFLICT (workspace_id) DO UPDATE SET \
            enabled = EXCLUDED.enabled, \
            nix_mode = EXCLUDED.nix_mode, \
            repos = EXCLUDED.repos, \
            extra_packages = EXCLUDED.extra_packages, \
            custom_zshrc = EXCLUDED.custom_zshrc, \
            custom_tmux_conf = EXCLUDED.custom_tmux_conf, \
            custom_gitconfig = EXCLUDED.custom_gitconfig, \
            tmux_prefix = EXCLUDED.tmux_prefix, \
            action = COALESCE(EXCLUDED.action, dev_workspaces.action), \
            updated_at = now() \
         RETURNING enabled, nix_mode, repos, extra_packages, custom_zshrc, custom_tmux_conf, \
                   custom_gitconfig, tmux_prefix, state, step, action, error, \
                   target_repo, target_branch, target_pr_number, updated_at",
    )
    .bind(ws)
    .bind(user.id)
    .bind(enabled)
    .bind(&nix_mode)
    .bind(&repos_json)
    .bind(&extra_pkgs_json)
    .bind(&custom_zshrc)
    .bind(&custom_tmux_conf)
    .bind(&custom_gitconfig)
    .bind(&tmux_prefix)
    .bind(action)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("upsert dev workspace", e))?;

    Ok(json_response(
        StatusCode::OK,
        &dev_workspace_row_to_json(&row),
    ))
}

#[derive(Deserialize)]
struct DevWorkspaceActionBody {
    action: String,
}

async fn dev_workspace_action(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let req: DevWorkspaceActionBody = read_json(body, MAX_JSON_BODY).await?;

    let cur = sqlx::query("SELECT enabled FROM dev_workspaces WHERE workspace_id = $1")
        .bind(ws)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("get dev workspace", e))?;

    let Some(cur) = cur else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "Enable the persistent dev workspace in Settings first.",
        ));
    };
    let enabled: bool = cur.get("enabled");
    if !enabled && req.action != "stop" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "Enable the persistent dev workspace in Settings first.",
        ));
    }

    let row = sqlx::query(
        "UPDATE dev_workspaces SET action = $2, updated_at = now() \
         WHERE workspace_id = $1 \
         RETURNING enabled, nix_mode, repos, extra_packages, custom_zshrc, custom_tmux_conf, \
                   custom_gitconfig, tmux_prefix, state, step, action, error, \
                   target_repo, target_branch, target_pr_number, updated_at",
    )
    .bind(ws)
    .bind(&req.action)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("request dev workspace action", e))?;

    Ok(json_response(
        StatusCode::OK,
        &dev_workspace_row_to_json(&row),
    ))
}

#[derive(Deserialize)]
struct OpenDevWorkspaceBranchBody {
    repository: String,
    branch: String,
    pr_number: Option<i32>,
}

async fn open_dev_workspace_branch(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let req: OpenDevWorkspaceBranchBody = read_json(body, MAX_JSON_BODY).await?;

    let cur = sqlx::query("SELECT enabled, repos FROM dev_workspaces WHERE workspace_id = $1")
        .bind(ws)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("get dev workspace", e))?;

    let Some(cur) = cur else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "Enable the persistent dev workspace in Settings first.",
        ));
    };
    if !cur.get::<bool, _>("enabled") {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "Enable the persistent dev workspace in Settings first.",
        ));
    }

    let repo_trimmed = req.repository.trim();
    if repo_trimmed.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "required",
            "repository",
        ));
    }
    let repo_url = devworkspace::normalize_repo_url(repo_trimmed);
    let branch = devworkspace::validate_branch_name(&req.branch).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            e.to_string(),
            "branch",
        )
    })?;

    let repos: Vec<devworkspace::RepoSpec> = cur
        .try_get::<Value, _>("repos")
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let dir = devworkspace::resolve_repo_dir(&repos, &repo_url);
    let step = format!("Opening {dir} ({branch})");
    let pr_num = req.pr_number.filter(|&n| n > 0);

    let row = sqlx::query(
        "UPDATE dev_workspaces \
         SET action = 'open_branch', target_repo = $2, target_branch = $3, \
             target_pr_number = $4, step = $5, updated_at = now() \
         WHERE workspace_id = $1 \
         RETURNING enabled, nix_mode, repos, extra_packages, custom_zshrc, custom_tmux_conf, \
                   custom_gitconfig, tmux_prefix, state, step, action, error, \
                   target_repo, target_branch, target_pr_number, updated_at",
    )
    .bind(ws)
    .bind(&repo_url)
    .bind(&branch)
    .bind(pr_num)
    .bind(&step)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("open dev workspace branch", e))?;

    Ok(json_response(
        StatusCode::OK,
        &dev_workspace_row_to_json(&row),
    ))
}

// ---------------------------------------------------------------------------
// 4. War Room
// ---------------------------------------------------------------------------

async fn list_war_room_sessions(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = WarRoomService::new(state.pool.clone());
    let sessions = svc.list_sessions(user.workspace_id, user.id, 100).await?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "sessions": sessions }),
    ))
}

#[derive(Deserialize)]
struct CreateWarRoomSessionBody {
    #[serde(flatten)]
    input: CreateSessionInput,
    auto_run: Option<bool>,
}

async fn create_war_room_session(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateWarRoomSessionBody = read_json(body, MAX_JSON_BODY).await?;
    let svc = WarRoomService::new(state.pool.clone());
    let sess = svc
        .create_session(user.workspace_id, user.id, req.input)
        .await?;
    let auto_run = req.auto_run.unwrap_or(true);
    let detail = if auto_run {
        svc.enqueue_deliberation(user.workspace_id, user.id, sess.id, PHASE_ALL)
            .await?
    } else {
        svc.get_session(user.workspace_id, user.id, sess.id).await?
    };
    state.hub.publish(&json!({
        "type": "war_room.updated",
        "session_id": sess.id.to_string(),
        "status": detail.session.status,
    }));
    Ok(no_store_json(StatusCode::CREATED, &detail))
}

async fn get_war_room_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let session_id = parse_uuid(&id, "id")?;
    let svc = WarRoomService::new(state.pool.clone());
    let detail = svc
        .get_session(user.workspace_id, user.id, session_id)
        .await?;
    Ok(no_store_json(StatusCode::OK, &detail))
}

async fn delete_war_room_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let session_id = parse_uuid(&id, "id")?;
    let svc = WarRoomService::new(state.pool.clone());
    svc.delete_session(user.workspace_id, user.id, session_id)
        .await?;
    state.hub.publish(&json!({
        "type": "war_room.updated",
        "session_id": session_id.to_string(),
        "deleted": true,
    }));
    Ok(no_content_no_store())
}

#[derive(Deserialize, Default)]
struct RunWarRoomBody {
    #[serde(default)]
    phase: String,
}

async fn run_war_room_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let session_id = parse_uuid(&id, "id")?;
    let req: RunWarRoomBody = read_optional_json(body, 256 << 10).await?;
    let svc = WarRoomService::new(state.pool.clone());
    let detail = svc
        .enqueue_deliberation(user.workspace_id, user.id, session_id, &req.phase)
        .await?;
    state.hub.publish(&json!({
        "type": "war_room.updated",
        "session_id": session_id.to_string(),
        "status": detail.session.status,
    }));
    Ok(no_store_json(StatusCode::OK, &detail))
}

async fn commit_war_room_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let session_id = parse_uuid(&id, "id")?;
    let req: CommitDecisionInput = read_json(body, MAX_JSON_BODY).await?;
    let svc = WarRoomService::new(state.pool.clone());
    let entry = svc
        .commit_decision(user.workspace_id, user.id, Some(session_id), req)
        .await?;
    state.hub.publish(&json!({
        "type": "war_room.updated",
        "session_id": session_id.to_string(),
        "decision_id": entry.id.to_string(),
    }));
    Ok(no_store_json(StatusCode::CREATED, &entry))
}

#[derive(Deserialize)]
struct StatusQuery {
    #[serde(default)]
    status: String,
}

async fn list_war_room_decisions(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<StatusQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let svc = WarRoomService::new(state.pool.clone());
    let decisions = svc
        .list_decisions(user.workspace_id, user.id, q.status.trim())
        .await?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "decisions": decisions }),
    ))
}

#[derive(Deserialize)]
struct CreateWarRoomDecisionBody {
    #[serde(flatten)]
    input: CommitDecisionInput,
    war_room_session_id: Option<Uuid>,
}

async fn create_war_room_decision(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateWarRoomDecisionBody = read_json(body, MAX_JSON_BODY).await?;
    let svc = WarRoomService::new(state.pool.clone());
    let entry = svc
        .commit_decision(
            user.workspace_id,
            user.id,
            req.war_room_session_id,
            req.input,
        )
        .await?;
    state.hub.publish(&json!({
        "type": "war_room.updated",
        "decision_id": entry.id.to_string(),
    }));
    Ok(no_store_json(StatusCode::CREATED, &entry))
}

async fn list_due_war_room_decisions(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = WarRoomService::new(state.pool.clone());
    let decisions = svc.list_due_decisions(user.workspace_id, user.id).await?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "decisions": decisions }),
    ))
}

async fn record_war_room_decision_outcome(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let decision_id = parse_uuid(&id, "id")?;
    let req: RecordOutcomeInput = read_json(body, 1 << 20).await?;
    let svc = WarRoomService::new(state.pool.clone());
    let entry = svc
        .record_outcome(user.workspace_id, user.id, decision_id, req)
        .await?;
    state.hub.publish(&json!({
        "type": "war_room.updated",
        "decision_id": entry.id.to_string(),
        "outcome": entry.outcome,
    }));
    Ok(no_store_json(StatusCode::OK, &entry))
}

async fn get_war_room_calibration(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = WarRoomService::new(state.pool.clone());
    let stats = svc
        .get_calibration_stats(user.workspace_id, user.id)
        .await?;
    Ok(no_store_json(StatusCode::OK, &stats))
}

async fn suggest_war_room_panel(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: SuggestPanelInput = read_json(body, 1 << 20).await?;
    let svc = WarRoomService::new(state.pool.clone());
    let panel = svc.suggest_panel(user.workspace_id, user.id, req).await?;
    Ok(no_store_json(StatusCode::OK, &panel))
}

// ---------------------------------------------------------------------------
// 5. Browser Extension
// ---------------------------------------------------------------------------

async fn authenticate_browser_ext(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(Uuid, Uuid), ApiError> {
    let auth_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let user_id = browserext::token_user(&state.pool, auth_header)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                "the built-in browser's token was refused: reopen Vesper to renew it",
            )
        })?;
    let ws: Uuid = sqlx::query_scalar("SELECT workspace_id FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("lookup browser ext user", e))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                "the built-in browser's token was refused: reopen Vesper to renew it",
            )
        })?;
    Ok((user_id, ws))
}

#[derive(Deserialize, Default)]
struct BrowserSnapshotIn {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    text: String,
    #[allow(dead_code)]
    #[serde(default)]
    selection: String,
    #[serde(default)]
    screenshot_base64: String,
    #[serde(default)]
    incognito: bool,
}

impl BrowserSnapshotIn {
    fn decode(self) -> Result<BrowserSnapshot, ApiError> {
        let screenshot = if self.screenshot_base64.trim().is_empty() {
            Vec::new()
        } else {
            base64::engine::general_purpose::STANDARD
                .decode(self.screenshot_base64.trim())
                .map_err(|_| {
                    ApiError::with_field(
                        StatusCode::BAD_REQUEST,
                        ErrorCode::Invalid,
                        "invalid base64 screenshot",
                        "screenshot_base64",
                    )
                })?
        };
        Ok(BrowserSnapshot {
            url: self.url,
            title: self.title,
            text: self.text,
            screenshot: if screenshot.is_empty() {
                None
            } else {
                Some(screenshot)
            },
            incognito: self.incognito,
        })
    }
}

async fn browser_ext_config_json(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
) -> Result<Value, ApiError> {
    let svc = BrowserExtService::new(state.pool.clone());
    let never_share = svc
        .never_share_list(user_id)
        .await
        .map_err(map_browser_err)?;
    let personas = sqlx::query(
        "SELECT id, name, is_default FROM personas WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY is_default DESC, last_used_at DESC NULLS LAST, lower(btrim(name)), id",
    )
    .bind(ws)
    .bind(user_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list personas", e))?
    .into_iter()
    .map(|r| {
        json!({
            "id": r.get::<Uuid, _>("id"),
            "name": r.get::<String, _>("name"),
            "is_default": r.get::<bool, _>("is_default"),
        })
    })
    .collect::<Vec<_>>();
    let chats = sqlx::query(
        "SELECT id, title, persona_id FROM chat_sessions \
         WHERE workspace_id = $1 AND created_by = $2 AND NOT archived AND NOT hidden AND NOT temporary \
         ORDER BY last_message_at DESC NULLS LAST, created_at DESC LIMIT 8",
    )
    .bind(ws)
    .bind(user_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("recent browser share chats", e))?
    .into_iter()
    .map(|r| {
        json!({
            "id": r.get::<Uuid, _>("id"),
            "title": r.get::<String, _>("title"),
            "persona_id": r.get::<Option<Uuid>, _>("persona_id"),
        })
    })
    .collect::<Vec<_>>();
    let active: Vec<vesper_db::models::BrowserShare> = sqlx::query_as(
        "SELECT * FROM browser_shares WHERE user_id = $1 AND stopped_at IS NULL \
         ORDER BY started_at DESC",
    )
    .bind(user_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("active browser shares", e))?;
    let mut shares = Vec::with_capacity(active.len());
    for sh in &active {
        shares.push(browser_share_out(state, ws, sh).await?);
    }
    Ok(json!({
        "personas": personas,
        "chats": chats,
        "never_share": {
            "builtin": browserext::BUILTIN_NEVER_SHARE,
            "mine": never_share,
        },
        "shares": shares,
    }))
}

async fn mint_browser_extension_token(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let token = browserext::mint_token(&state.pool, user.id)
        .await
        .map_err(|e| ApiError::internal("mint browser extension token", e))?;
    Ok(no_store_json(
        StatusCode::CREATED,
        &json!({ "token": token }),
    ))
}

async fn get_chat_browser_share(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    require_own_chat(&state, user.workspace_id, user.id, chat_id).await?;

    let sh: Option<vesper_db::models::BrowserShare> = sqlx::query_as(
        "SELECT * FROM browser_shares WHERE chat_id = $1 AND user_id = $2 \
         ORDER BY (stopped_at IS NULL) DESC, started_at DESC LIMIT 1",
    )
    .bind(chat_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat browser share", e))?;

    let share = match sh {
        Some(sh) => Some(browser_share_out(&state, user.workspace_id, &sh).await?),
        None => None,
    };
    Ok(no_store_json(StatusCode::OK, &json!({ "share": share })))
}

async fn stop_chat_browser_share(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    require_own_chat(&state, user.workspace_id, user.id, chat_id).await?;

    let active_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM browser_shares \
         WHERE chat_id = $1 AND user_id = $2 AND stopped_at IS NULL",
    )
    .bind(chat_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("active browser share", e))?;

    let Some(share_id) = active_id else {
        return Ok(no_store_json(StatusCode::OK, &json!({ "share": null })));
    };
    let svc = BrowserExtService::new(state.pool.clone());
    let sh = svc
        .stop(user.id, share_id, STOP_BY_PERSON)
        .await
        .map_err(map_browser_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "share": browser_share_out(&state, user.workspace_id, &sh).await? }),
    ))
}

/// Go `browserShareOut`: the share plus its chat title and recent reads.
async fn browser_share_out(
    state: &AppState,
    ws: Uuid,
    sh: &vesper_db::models::BrowserShare,
) -> Result<Value, ApiError> {
    let chat_title: Option<String> =
        sqlx::query_scalar("SELECT title FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
            .bind(sh.chat_id)
            .bind(ws)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get chat session", e))?;
    let reads = sqlx::query(
        "SELECT r.url, r.read_at, coalesce(p.name, '')::text AS persona_name \
         FROM browser_share_reads r LEFT JOIN personas p ON p.id = r.persona_id \
         WHERE r.share_id = $1 ORDER BY r.read_at DESC LIMIT 20",
    )
    .bind(sh.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list browser share reads", e))?
    .into_iter()
    .map(|r| {
        json!({
            "persona": r.get::<String, _>("persona_name"),
            "url": r.get::<String, _>("url"),
            "read_at": r.get::<DateTime<Utc>, _>("read_at"),
        })
    })
    .collect::<Vec<_>>();
    Ok(json!({
        "id": sh.id,
        "chat_id": sh.chat_id,
        "chat_title": chat_title.unwrap_or_default(),
        "tab_id": sh.tab_id,
        "url": sh.url,
        "title": sh.title,
        "until": sh.until,
        "include_screenshot": sh.include_screenshot,
        "copilot_enabled": sh.copilot_enabled,
        "copilot_paused": sh.copilot_paused,
        "copilot_pause_reason": sh.copilot_pause_reason,
        "origin_host": sh.origin_host,
        "started_at": sh.started_at,
        "snapshot_at": sh.snapshot_at,
        "stopped_at": sh.stopped_at,
        "stop_reason": sh.stop_reason,
        "reads": reads,
    }))
}

async fn get_browser_extension_config(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let cfg = browser_ext_config_json(&state, ws, user_id).await?;
    Ok(no_store_json(StatusCode::OK, &cfg))
}

#[derive(Deserialize)]
struct StartBrowserShareBody {
    #[serde(flatten)]
    snapshot: BrowserSnapshotIn,
    chat_id: Option<Uuid>,
    persona_id: Option<Uuid>,
    #[serde(default)]
    tab_id: String,
    #[serde(default)]
    until: String,
    #[serde(default)]
    include_screenshot: bool,
}

async fn start_browser_extension_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let req: StartBrowserShareBody = read_json(body, MAX_BROWSER_BODY).await?;
    let snap = req.snapshot.decode()?;

    let svc = BrowserExtService::new(state.pool.clone());
    let mine = svc
        .never_share_list(user_id)
        .await
        .map_err(map_browser_err)?;
    if browserext::check_url(&snap.url, &mine).is_err() || snap.incognito {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "page cannot be shared",
        ));
    }

    let chat_id = if let Some(cid) = req.chat_id {
        cid
    } else {
        let title_raw = format!(
            "Safari: {}",
            snap.title.split_whitespace().collect::<Vec<_>>().join(" ")
        );
        let (title, _) = browserext::clip(&title_raw, 200);
        let chat = state
            .runs
            .start_chat(
                ws,
                user_id,
                ChatInput {
                    persona_id: req.persona_id,
                    title,
                    ..Default::default()
                },
            )
            .await?;
        chat.id
    };

    let sh = svc
        .start(
            ws,
            user_id,
            BrowserStartInput {
                chat_id,
                tab_id: req.tab_id,
                until: req.until,
                include_screenshot: req.include_screenshot,
                snapshot: snap,
            },
        )
        .await
        .map_err(map_browser_err)?;
    Ok(no_store_json(
        StatusCode::CREATED,
        &browser_share_out(&state, ws, &sh).await?,
    ))
}

async fn get_browser_extension_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(share): Path<String>,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let share_id = parse_uuid(&share, "share")?;
    let sh: vesper_db::models::BrowserShare =
        sqlx::query_as("SELECT * FROM browser_shares WHERE id = $1 AND user_id = $2")
            .bind(share_id)
            .bind(user_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get browser share", e))?
            .ok_or_else(|| {
                ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
            })?;
    Ok(no_store_json(
        StatusCode::OK,
        &browser_share_out(&state, ws, &sh).await?,
    ))
}

async fn update_browser_extension_share_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(share): Path<String>,
    body: Body,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let share_id = parse_uuid(&share, "share")?;
    let req: BrowserSnapshotIn = read_json(body, MAX_BROWSER_BODY).await?;
    let snap = req.decode()?;
    let svc = BrowserExtService::new(state.pool.clone());
    let sh = svc
        .update(user_id, share_id, snap)
        .await
        .map_err(map_browser_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &browser_share_out(&state, ws, &sh).await?,
    ))
}

#[derive(Deserialize, Default)]
struct StopBrowserShareBody {
    #[serde(default)]
    reason: String,
}

async fn stop_browser_extension_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(share): Path<String>,
    body: Body,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let share_id = parse_uuid(&share, "share")?;
    let req: StopBrowserShareBody = read_optional_json(body, 4 << 10).await?;
    let svc = BrowserExtService::new(state.pool.clone());
    let sh = svc
        .stop(user_id, share_id, &req.reason)
        .await
        .map_err(map_browser_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &browser_share_out(&state, ws, &sh).await?,
    ))
}

#[derive(Deserialize)]
struct BrowserAskBody {
    persona_id: Option<Uuid>,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[allow(dead_code)]
    #[serde(default)]
    selection: String,
    #[serde(default)]
    incognito: bool,
}

async fn browser_extension_ask(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let req: BrowserAskBody = read_json(body, 256 << 10).await?;

    let mut prompt = req.prompt.trim().to_owned();
    if prompt.is_empty() {
        prompt = "Explain this.".to_owned();
    }
    let (clipped_prompt, cut) = browserext::clip(&prompt, MAX_PROMPT_RUNES);
    if cut {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("at most {MAX_PROMPT_RUNES} characters"),
            "prompt",
        ));
    }
    let (mut sel, sel_cut) = browserext::clip(&req.selection, MAX_SELECTION_RUNES);
    if sel_cut {
        sel.push_str("\n[cut: the selection was longer]");
    }

    let svc = BrowserExtService::new(state.pool.clone());
    let mine = svc
        .never_share_list(user_id)
        .await
        .map_err(map_browser_err)?;
    if req.incognito || browserext::check_url(&req.url, &mine).is_err() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "page cannot be shared",
        ));
    }

    let title = req.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let (chat_title, _) = browserext::clip(&title, 200);
    let mut msg = ChatMessageInput::default();
    msg.body = browserext::ask_message(&clipped_prompt, &title, &req.url, &sel);
    let chat = state
        .runs
        .start_chat(
            ws,
            user_id,
            ChatInput {
                persona_id: req.persona_id,
                title: chat_title,
                message: Some(msg),
                ..Default::default()
            },
        )
        .await?;

    Ok(no_store_json(
        StatusCode::CREATED,
        &json!({
            "chat_id": chat.id,
            "href": format!("/chat/{}", chat.id),
        }),
    ))
}

#[derive(Deserialize)]
struct BrowserClipBody {
    #[serde(default, rename = "as")]
    kind: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[allow(dead_code)]
    #[serde(default)]
    selection: String,
    #[serde(default)]
    incognito: bool,
}

async fn browser_extension_clip(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let req: BrowserClipBody = read_json(body, 256 << 10).await?;

    let svc = BrowserExtService::new(state.pool.clone());
    let mine = svc
        .never_share_list(user_id)
        .await
        .map_err(map_browser_err)?;
    if req.incognito || browserext::check_url(&req.url, &mine).is_err() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "page cannot be shared",
        ));
    }

    let parsed = url::Url::parse(&req.url).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid url",
            "url",
        )
    })?;
    let site = parsed
        .host_str()
        .unwrap_or("")
        .trim_start_matches("www.")
        .to_owned();
    let norm_title = req.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let (mut title, _) = browserext::clip(&norm_title, MAX_TITLE_RUNES);
    if title.is_empty() {
        title = format!("{site}{}", parsed.path().trim_end_matches('/'));
    }
    let (sel, _) = browserext::clip(&req.selection, MAX_SELECTION_RUNES);

    match req.kind.as_str() {
        "link" => {
            let existing: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM library_items WHERE workspace_id = $1 AND user_id = $2 AND url = $3 LIMIT 1",
            )
            .bind(ws)
            .bind(user_id)
            .bind(&req.url)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("check library link", e))?;
            if let Some(id) = existing {
                return Ok(no_store_json(
                    StatusCode::OK,
                    &json!({
                        "kind": "link",
                        "id": id,
                        "href": "/library",
                        "state": "already_saved",
                    }),
                ));
            }
            let (note, _) = browserext::clip(sel.trim(), 300);
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO library_items (workspace_id, user_id, title, content_type, url, note, site) \
                 VALUES ($1, $2, $3, 'link', $4, $5, $6) RETURNING id",
            )
            .bind(ws)
            .bind(user_id)
            .bind(&title)
            .bind(&req.url)
            .bind(&note)
            .bind(&site)
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ApiError::internal("create library link", e))?;

            Ok(no_store_json(
                StatusCode::CREATED,
                &json!({
                    "kind": "link",
                    "id": id,
                    "href": "/library",
                    "state": "saved",
                }),
            ))
        }
        "note" => {
            let mut props = serde_json::Map::new();
            props.insert("type".to_owned(), json!("literature"));
            props.insert("source".to_owned(), json!(req.url));
            props.insert("source_title".to_owned(), json!(title));
            props.insert("source_site".to_owned(), json!(site));
            props.insert("clipped_from".to_owned(), json!("safari"));

            let state_c = state.clone();
            let title_c = title.clone();
            let url_c = req.url.clone();
            let saved = run_local(move || async move {
                let wiki = wiki_service(&state_c);
                wiki.save_as_user(
                    ws,
                    user_id,
                    WikiSave {
                        auto_path: true,
                        folder: CLIPPINGS_FOLDER.to_owned(),
                        title: Some(title_c.clone()),
                        body: browserext::clip_body(&title_c, &url_c, &sel),
                        properties: Some(props),
                        mode: "create".to_owned(),
                        ..Default::default()
                    },
                )
                .await
            })
            .await?;
            Ok(no_store_json(
                StatusCode::CREATED,
                &json!({
                    "kind": "note",
                    "id": saved.note.id,
                    "href": format!("/knowledge/{}", saved.note.id),
                    "state": "saved",
                }),
            ))
        }
        _ => Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "note or link",
            "as",
        )),
    }
}

#[derive(Deserialize)]
struct NeverShareBody {
    host: String,
}

async fn add_browser_extension_never_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let req: NeverShareBody = read_json(body, 4 << 10).await?;
    let host = browserext::normalize_host(&req.host).ok_or_else(|| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "a site like bank.example.com",
            "host",
        )
    })?;

    let svc = BrowserExtService::new(state.pool.clone());
    svc.add_never_share(user_id, &host)
        .await
        .map_err(map_browser_err)?;

    let active_rows =
        sqlx::query("SELECT id, url FROM browser_shares WHERE user_id = $1 AND stopped_at IS NULL")
            .bind(user_id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("active browser shares", e))?;

    for row in active_rows {
        let share_id: Uuid = row.get("id");
        let url: String = row.get("url");
        if browserext::check_url(&url, std::slice::from_ref(&host)).is_err() {
            let _ = svc.stop(user_id, share_id, STOP_NEVER_SHARE).await;
        }
    }

    let cfg = browser_ext_config_json(&state, ws, user_id).await?;
    Ok(no_store_json(StatusCode::OK, &cfg))
}

async fn remove_browser_extension_never_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_host): Path<String>,
) -> Handled {
    let (user_id, ws) = authenticate_browser_ext(&state, &headers).await?;
    let host = browserext::normalize_host(&raw_host).ok_or_else(|| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "a site like bank.example.com",
            "host",
        )
    })?;
    let svc = BrowserExtService::new(state.pool.clone());
    svc.remove_never_share(user_id, &host)
        .await
        .map_err(map_browser_err)?;
    let cfg = browser_ext_config_json(&state, ws, user_id).await?;
    Ok(no_store_json(StatusCode::OK, &cfg))
}

// ---------------------------------------------------------------------------
// 6. Browser CoPilot
// ---------------------------------------------------------------------------

fn publish_copilot_event(state: &AppState, chat_id: Uuid, ids: &[Uuid]) {
    let id_strs: Vec<String> = ids
        .iter()
        .filter(|id| !id.is_nil())
        .map(ToString::to_string)
        .collect();
    state.hub.publish(&json!({
        "type": "browser_copilot.updated",
        "chat_id": chat_id.to_string(),
        "ids": id_strs,
    }));
}

#[derive(Deserialize)]
struct SetCoPilotBody {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    pause_reason: String,
    share_id: Option<Uuid>,
    #[serde(default)]
    tab_id: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
}

async fn set_chat_browser_copilot(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    require_own_chat(&state, user.workspace_id, user.id, chat_id).await?;
    let req: SetCoPilotBody = read_json(body, 64 << 10).await?;

    let svc = BrowserExtService::new(state.pool.clone());
    let st = svc
        .set_copilot(
            user.workspace_id,
            user.id,
            chat_id,
            SetCoPilotParams {
                enabled: req.enabled,
                paused: req.paused,
                pause_reason: req.pause_reason,
                share_id: req.share_id,
                tab_id: req.tab_id,
                raw_url: req.url,
                title: req.title,
            },
        )
        .await
        .map_err(map_browser_err)?;
    publish_copilot_event(&state, chat_id, &[st.share_id]);
    Ok(no_store_json(StatusCode::OK, &json!({ "copilot": st })))
}

#[derive(Deserialize)]
struct TabIdQuery {
    #[serde(default)]
    tab_id: String,
}

async fn list_pending_browser_copilot(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<TabIdQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let svc = BrowserExtService::new(state.pool.clone());
    let (sessions, commands) = svc
        .list_pending_copilot(user.id, &q.tab_id)
        .await
        .map_err(map_browser_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "sessions": sessions, "commands": commands }),
    ))
}

async fn submit_browser_copilot_result(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cmd_id = parse_uuid(&id, "id")?;
    let req: CoPilotCommandResultInput = read_json(body, MAX_BROWSER_BODY).await?;
    let svc = BrowserExtService::new(state.pool.clone());
    let cmd = svc
        .submit_copilot_result(user.id, cmd_id, req)
        .await
        .map_err(map_browser_err)?;
    publish_copilot_event(&state, cmd.chat_id, &[cmd.id]);
    Ok(no_store_json(StatusCode::OK, &json!({ "command": cmd })))
}

#[derive(Deserialize)]
struct DecideCoPilotBody {
    #[serde(default)]
    approved: bool,
    #[serde(default)]
    note: String,
}

async fn decide_browser_copilot_command(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cmd_id = parse_uuid(&id, "id")?;
    let req: DecideCoPilotBody = read_json(body, 16 << 10).await?;
    let svc = BrowserExtService::new(state.pool.clone());
    let cmd = svc
        .decide_copilot_command(user.id, cmd_id, req.approved, &req.note)
        .await
        .map_err(map_browser_err)?;
    publish_copilot_event(&state, cmd.chat_id, &[cmd.id]);
    Ok(no_store_json(StatusCode::OK, &json!({ "command": cmd })))
}

#[derive(Deserialize)]
struct TakeOverCoPilotBody {
    share_id: Option<Uuid>,
    chat_id: Option<Uuid>,
    #[serde(default)]
    tab_id: String,
    #[serde(default)]
    resume: bool,
}

async fn takeover_browser_copilot(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: TakeOverCoPilotBody = read_json(body, 16 << 10).await?;
    let svc = BrowserExtService::new(state.pool.clone());
    let st = svc
        .take_over_copilot(
            user.workspace_id,
            user.id,
            req.share_id,
            req.chat_id,
            &req.tab_id,
            req.resume,
        )
        .await
        .map_err(map_browser_err)?;
    publish_copilot_event(&state, st.chat_id, &[st.share_id]);
    Ok(no_store_json(StatusCode::OK, &json!({ "copilot": st })))
}

// ---------------------------------------------------------------------------
// 7. Evals
// ---------------------------------------------------------------------------

async fn list_eval_suites(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = EvalsService::new(state.pool.clone());
    let suites = svc.list_suites(user.workspace_id, user.id).await?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "suites": suites,
            "presets": builtin_preset_summaries(),
        }),
    ))
}

#[derive(Deserialize)]
struct CreateEvalSuiteBody {
    preset: Option<String>,
    #[serde(flatten)]
    input: CreateSuiteInput,
}

async fn create_eval_suite(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateEvalSuiteBody = read_json(body, MAX_JSON_BODY).await?;
    let svc = EvalsService::new(state.pool.clone());
    if let Some(preset_id) = req
        .preset
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (suite, created) = svc
            .install_preset(user.workspace_id, user.id, preset_id)
            .await?;
        let status = if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        };
        return Ok(no_store_json(status, &suite));
    }
    let suite = svc
        .create_suite(user.workspace_id, user.id, req.input)
        .await?;
    Ok(no_store_json(StatusCode::CREATED, &suite))
}

async fn get_eval_suite(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let suite_id = parse_uuid(&id, "id")?;
    let svc = EvalsService::new(state.pool.clone());
    let suite = svc.get_suite(user.workspace_id, user.id, suite_id).await?;
    Ok(no_store_json(StatusCode::OK, &suite))
}

async fn update_eval_suite(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let suite_id = parse_uuid(&id, "id")?;
    let req: UpdateSuiteInput = read_json(body, MAX_JSON_BODY).await?;
    let svc = EvalsService::new(state.pool.clone());
    let suite = svc
        .update_suite(user.workspace_id, user.id, suite_id, req)
        .await?;
    Ok(no_store_json(StatusCode::OK, &suite))
}

async fn delete_eval_suite(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let suite_id = parse_uuid(&id, "id")?;
    let svc = EvalsService::new(state.pool.clone());
    svc.delete_suite(user.workspace_id, user.id, suite_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct CaptureEvalChatBody {
    chat_id: Uuid,
    #[serde(default)]
    message_seq: i32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    assertions: Vec<EvalAssertion>,
}

async fn capture_eval_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let suite_id = parse_uuid(&id, "id")?;
    let req: CaptureEvalChatBody = read_json(body, 1 << 20).await?;
    if req.chat_id.is_nil() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "is required",
            "chat_id",
        ));
    }
    let svc = EvalsService::new(state.pool.clone());
    let (suite, eval_case) = svc
        .capture_from_chat(
            user.workspace_id,
            user.id,
            suite_id,
            req.chat_id,
            req.message_seq,
            &req.name,
            req.assertions,
        )
        .await?;
    Ok(no_store_json(
        StatusCode::CREATED,
        &json!({ "suite": suite, "case": eval_case }),
    ))
}

async fn list_eval_runs(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let suite_id = parse_uuid(&id, "id")?;
    let svc = EvalsService::new(state.pool.clone());
    let runs = svc.list_runs(user.workspace_id, user.id, suite_id).await?;
    Ok(no_store_json(StatusCode::OK, &json!({ "runs": runs })))
}

async fn execute_eval_run(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let suite_id = parse_uuid(&id, "id")?;
    let req: EvalRunInput = read_json(body, 256 << 10).await?;
    let svc = EvalsService::new(state.pool.clone());
    let detail = svc
        .execute_run(user.workspace_id, user.id, suite_id, req)
        .await?;
    Ok(no_store_json(StatusCode::CREATED, &detail))
}

async fn get_eval_run(
    State(state): State<AppState>,
    ext: Extensions,
    Path(run_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let run_id = parse_uuid(&run_id, "runId")?;
    let svc = EvalsService::new(state.pool.clone());
    let detail = svc.get_run(user.workspace_id, user.id, run_id).await?;
    Ok(no_store_json(StatusCode::OK, &detail))
}

async fn delete_eval_run(
    State(state): State<AppState>,
    ext: Extensions,
    Path(run_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let run_id = parse_uuid(&run_id, "runId")?;
    let svc = EvalsService::new(state.pool.clone());
    svc.delete_run(user.workspace_id, user.id, run_id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct CompareEvalsQuery {
    #[serde(default)]
    baseline: String,
    #[serde(default)]
    candidate: String,
}

async fn compare_eval_runs(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CompareEvalsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let baseline = parse_uuid(&q.baseline, "baseline")?;
    let candidate = parse_uuid(&q.candidate, "candidate")?;
    let svc = EvalsService::new(state.pool.clone());
    let cmp = svc
        .compare_runs(user.workspace_id, user.id, baseline, candidate)
        .await?;
    Ok(no_store_json(StatusCode::OK, &cmp))
}

// ---------------------------------------------------------------------------
// 8. Skill Proposals & Mining
// ---------------------------------------------------------------------------

async fn list_skill_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<StatusQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let svc = SkillProposalsService::new(Some(state.pool.clone()));
    let items = svc.list(user.workspace_id, &q.status).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": items }),
    ))
}

async fn approve_skill_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let prop_id = parse_uuid(&id, "id")?;
    let ws = user.workspace_id;
    let svc = SkillProposalsService::new(Some(state.pool.clone()));

    let p = svc
        .resolve(ws, prop_id, true, Some(|_prop: &_| Ok(())))
        .await
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, e.to_string()))?;

    let (norm_scope, norm_target) = normalize_scope(&p.scope, &p.target_id);
    if p.kind == "curator_cleanup" {
        svc.disable_active_skill_by_name(ws, &norm_scope, &norm_target, &p.name)
            .await?;
    } else {
        let replaces = p.replaces_skill.trim();
        if !replaces.is_empty() && replaces != p.name {
            svc.disable_active_skill_by_name(ws, &norm_scope, &norm_target, replaces)
                .await?;
        }
        svc.upsert_active_skill(ActiveSkill {
            id: Uuid::nil(),
            workspace_id: ws,
            scope: norm_scope,
            target_id: norm_target,
            name: p.name.clone(),
            description: p.description.clone(),
            body: p.body.clone(),
            source_proposal_id: Some(p.id),
            enabled: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await?;
    }

    Ok(json_response(StatusCode::OK, &json!({ "proposal": p })))
}

#[derive(Deserialize, Default)]
struct RejectSkillProposalBody {
    #[serde(default)]
    reason: String,
}

async fn reject_skill_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let prop_id = parse_uuid(&id, "id")?;
    let req: RejectSkillProposalBody = read_optional_json(body, 64 << 10).await?;
    let svc = SkillProposalsService::new(Some(state.pool.clone()));
    let p = svc
        .resolve_with_reason(
            user.workspace_id,
            prop_id,
            false,
            &req.reason,
            None::<fn(&_) -> Result<(), _>>,
        )
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "proposal": p })))
}

#[derive(Deserialize)]
struct CuratorPassBody {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    target_id: String,
    #[serde(default)]
    skills: Vec<AgentSkill>,
}

async fn run_skill_curator_pass(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: CuratorPassBody = read_json(body, MAX_JSON_BODY).await?;
    let scope = if req.scope.is_empty() {
        "project"
    } else {
        req.scope.as_str()
    };
    let svc = SkillProposalsService::new(Some(state.pool.clone()));
    let created = svc
        .run_curator_pass(user.workspace_id, scope, &req.target_id, &req.skills)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": created }),
    ))
}

#[derive(Deserialize)]
struct ActiveSkillsQuery {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    target_id: String,
}

async fn list_active_skills(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ActiveSkillsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let svc = SkillProposalsService::new(Some(state.pool.clone()));
    let skills = svc
        .list_active_skills(user.workspace_id, &q.scope, &q.target_id)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "skills": skills })))
}

async fn disable_active_skill(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let skill_id = parse_uuid(&id, "id")?;
    let svc = SkillProposalsService::new(Some(state.pool.clone()));
    svc.disable_active_skill_by_id(user.workspace_id, skill_id)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "disabled": true, "id": skill_id }),
    ))
}

#[derive(Deserialize)]
struct SkillMiningJobsQuery {
    chat_id: Option<String>,
    limit: Option<i64>,
}

async fn list_skill_mining_jobs(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<SkillMiningJobsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = match q
        .chat_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_uuid(raw, "chat_id")?),
        None => None,
    };
    let limit = q.limit.filter(|&n| n > 0 && n <= 100).unwrap_or(20);
    let svc = SkillProposalsService::new(Some(state.pool.clone()));
    let jobs = svc
        .list_mining_jobs(user.workspace_id, chat_id, limit)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "jobs": jobs })))
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct TriggerSkillMiningBody {
    chat_id: String,
    #[serde(default)]
    note: String,
}

async fn trigger_skill_mining_job(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let req: TriggerSkillMiningBody = read_json(body, 64 << 10).await?;
    let chat_id = parse_uuid(&req.chat_id, "chat_id")?;

    let row = sqlx::query(
        "SELECT id, created_by, temporary, title, harness, model, local_only \
         FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
    )
    .bind(chat_id)
    .bind(ws)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| map_db_err("get chat for mining", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "chat not found"))?;

    let created_by: Uuid = row.get("created_by");
    if created_by != user.id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "chat belongs to another user",
        ));
    }
    if row.get::<bool, _>("temporary") {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "temporary chats cannot be mined for skills",
        ));
    }

    let svc = SkillProposalsService::new(Some(state.pool.clone()));
    let (job, created) = svc
        .enqueue_mining_job(EnqueueMiningJobRequest {
            workspace_id: ws,
            chat_id: Some(chat_id),
            run_id: None,
            turn_id: None,
            persona_id: None,
            space_id: None,
            harness: row.get::<String, _>("harness"),
            model: row.get::<String, _>("model"),
            local_only: row.get::<bool, _>("local_only"),
            source_kind: "manual".to_owned(),
            source_event_id: format!("manual:{chat_id}"),
            payload: MiningPayload::default(),
            run_after: None,
        })
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "job": job, "created": created }),
    ))
}

// ---------------------------------------------------------------------------
// 9. Turn Checkpoints
// ---------------------------------------------------------------------------

async fn list_chat_checkpoints(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let svc = CheckpointsService::new(Some(state.pool.clone()), "");
    let items = svc
        .list_by_chat(user.workspace_id, chat_id)
        .await
        .map_err(map_checkpoint_err)?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "checkpoints": items }),
    ))
}

#[derive(Deserialize)]
struct CreateCheckpointBody {
    #[serde(default)]
    turn_index: i32,
    #[serde(default)]
    workspace_path: String,
    #[serde(default)]
    knowledge_page_ids: Vec<String>,
    #[serde(default)]
    knowledge_version_ids: Vec<String>,
}

async fn create_chat_checkpoint(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: CreateCheckpointBody = read_json(body, MAX_JSON_BODY).await?;
    let svc = CheckpointsService::new(Some(state.pool.clone()), "");
    let cp = svc
        .capture_pre_turn(CheckpointCaptureRequest {
            workspace_id: user.workspace_id,
            chat_id,
            turn_index: req.turn_index,
            workspace_path: req.workspace_path,
            knowledge_page_ids: req.knowledge_page_ids,
            knowledge_version_ids: req.knowledge_version_ids,
            max_snapshot_bytes: 0,
        })
        .await
        .map_err(map_checkpoint_err)?;
    Ok(json_response(StatusCode::OK, &json!({ "checkpoint": cp })))
}

async fn preview_checkpoint_rollback(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cp_id = parse_uuid(&id, "id")?;
    let svc = CheckpointsService::new(Some(state.pool.clone()), "");
    let cp = svc
        .get(user.workspace_id, cp_id)
        .await
        .map_err(map_checkpoint_err)?;
    let preview = svc
        .preview_rollback(cp, None)
        .await
        .map_err(map_checkpoint_err)?;
    Ok(json_response(StatusCode::OK, &preview))
}

#[derive(Deserialize, Default)]
struct RollbackCheckpointBody {
    #[serde(default)]
    selected_files: Vec<String>,
}

async fn rollback_checkpoint(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cp_id = parse_uuid(&id, "id")?;
    let req: RollbackCheckpointBody = read_optional_json(body, 256 << 10).await?;
    let svc = CheckpointsService::new(Some(state.pool.clone()), "");
    let cp = svc
        .get(user.workspace_id, cp_id)
        .await
        .map_err(map_checkpoint_err)?;
    svc.execute_rollback(&cp, &req.selected_files)
        .await
        .map_err(map_checkpoint_err)?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "rolled_back": true, "checkpoint_id": cp.id }),
    ))
}

// ---------------------------------------------------------------------------
// 10. Folder Syncs
// ---------------------------------------------------------------------------

fn wiki_service(state: &AppState) -> WikiService {
    let artifacts = vesper_knowledge::artifacts::Service {
        pool: state.pool.clone(),
        blobs: Some(state.blobs.clone()),
        bucket: "artifacts".to_owned(),
    };
    WikiService::new(state.pool.clone(), artifacts)
}

pub(crate) fn folder_sync_service(state: &AppState) -> FolderSyncService {
    FolderSyncService::new(wiki_service(state))
}

async fn list_folder_syncs(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = folder_sync_service(&state);
    let items = svc.list_syncs(user.workspace_id, user.id).await?;
    Ok(json_response(StatusCode::OK, &json!({ "syncs": items })))
}

async fn create_folder_sync(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let uid = user.id;
    let req: FolderSyncCreateInput = read_json(body, MAX_JSON_BODY).await?;
    let (created, report) = run_local(move || async move {
        let svc = folder_sync_service(&state);
        let mut created = svc.create_sync(ws, uid, req).await?;
        let mut report = None;
        if created.enabled
            && let Ok((synced, rep)) = svc.sync_now(ws, uid, created.id).await
        {
            created = synced;
            report = Some(rep);
        }
        Ok::<_, vesper_core::error::AppError>((created, report))
    })
    .await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "sync": created, "report": report }),
    ))
}

async fn update_folder_sync(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sync_id = parse_uuid(&id, "id")?;
    let req: FolderSyncUpdateInput = read_json(body, MAX_JSON_BODY).await?;
    let svc = folder_sync_service(&state);
    let updated = svc
        .update_sync(user.workspace_id, user.id, sync_id, req)
        .await?;
    Ok(json_response(StatusCode::OK, &updated))
}

async fn delete_folder_sync(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let sync_id = parse_uuid(&id, "id")?;
    let svc = folder_sync_service(&state);
    svc.delete_sync(user.workspace_id, user.id, sync_id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn sync_folder_sync_now(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let uid = user.id;
    let sync_id = parse_uuid(&id, "id")?;
    let (updated, report) =
        run_local(
            move || async move { folder_sync_service(&state).sync_now(ws, uid, sync_id).await },
        )
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "sync": updated, "report": report }),
    ))
}

async fn list_folder_sync_conflicts(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<StatusQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let sync_id = parse_uuid(&id, "id")?;
    let svc = folder_sync_service(&state);
    let items = svc
        .list_conflicts(user.workspace_id, user.id, sync_id, q.status.trim())
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "conflicts": items }),
    ))
}

#[derive(Deserialize)]
struct ResolveConflictBody {
    resolution: String,
}

async fn resolve_folder_sync_conflict(
    State(state): State<AppState>,
    ext: Extensions,
    Path(conflict_id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let uid = user.id;
    let cid = parse_uuid(&conflict_id, "conflict_id")?;
    let req: ResolveConflictBody = read_json(body, 64 << 10).await?;
    let resolved = run_local(move || async move {
        folder_sync_service(&state)
            .resolve_conflict(ws, uid, cid, &req.resolution)
            .await
    })
    .await?;
    Ok(json_response(StatusCode::OK, &resolved))
}

// ---------------------------------------------------------------------------
// 11. Packs
// ---------------------------------------------------------------------------

async fn load_existing_pack_inventory(
    state: &AppState,
    ws: Uuid,
) -> Result<ExistingInventory, ApiError> {
    let mut inv = ExistingInventory::default();
    let app_slugs: Vec<String> =
        sqlx::query_scalar("SELECT slug FROM custom_apps WHERE workspace_id = $1")
            .bind(ws)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list custom_apps for pack", e))?;
    inv.custom_app_slugs = app_slugs.into_iter().collect();

    let base_names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM knowledge_bases WHERE workspace_id = $1")
            .bind(ws)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list knowledge_bases for pack", e))?;
    inv.base_names = base_names.into_iter().collect();

    let wf_names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM workflows WHERE workspace_id = $1")
            .bind(ws)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list workflows for pack", e))?;
    inv.workflow_names = wf_names.into_iter().collect();

    Ok(inv)
}

async fn inspect_pack(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let pack: Pack = read_json(body, MAX_PACK_BODY).await?;
    let existing = load_existing_pack_inventory(&state, user.workspace_id).await?;
    let rep = packs::inspect(pack, &existing);
    Ok(json_response(StatusCode::OK, &rep))
}

async fn install_pack(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let pack: Pack = read_json(body, MAX_PACK_BODY).await?;
    let existing = load_existing_pack_inventory(&state, ws).await?;
    let rep = packs::inspect(pack.clone(), &existing);
    if !rep.safe_to_install {
        return Ok(json_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &json!({
                "error": "pack failed static safety or validation inspection",
                "report": rep,
            }),
        ));
    }

    let sp_svc = SkillProposalsService::new(Some(state.pool.clone()));
    let mut staged_skills = Vec::new();
    for sk in &pack.skills {
        let target = if sk.target_handle.trim().is_empty() {
            "default".to_owned()
        } else {
            sk.target_handle.trim().to_owned()
        };
        if let Ok(prop) = sp_svc
            .propose(ProposeRequest {
                workspace_id: ws,
                kind: "propose".to_owned(),
                scope: "global".to_owned(),
                target_id: target,
                name: sk.name.clone(),
                description: sk.description.clone(),
                body: sk.body.clone(),
                rationale: format!("Imported from Vesper Pack {} ({})", pack.slug, pack.version),
                ..Default::default()
            })
            .await
        {
            staged_skills.push(prop);
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &json!({
            "installed": true,
            "pack": pack.slug,
            "report": rep,
            "staged_skills": staged_skills,
            "planned_changes": rep.diff,
        }),
    ))
}

#[derive(Deserialize)]
struct ExportPackQuery {
    #[serde(default)]
    slug: String,
    #[serde(default)]
    name: String,
}

async fn export_pack(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ExportPackQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let slug = if q.slug.trim().is_empty() {
        "workspace-pack".to_owned()
    } else {
        q.slug.trim().to_owned()
    };
    let name = if q.name.trim().is_empty() {
        "Workspace Pack".to_owned()
    } else {
        q.name.trim().to_owned()
    };

    let rows = sqlx::query(
        "SELECT slug, name, description FROM custom_apps WHERE workspace_id = $1 ORDER BY slug ASC LIMIT 50",
    )
    .bind(user.workspace_id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let custom_apps: Vec<PackCustomApp> = rows
        .into_iter()
        .map(|r| PackCustomApp {
            slug: r.get("slug"),
            name: r.get("name"),
            description: r
                .get::<Option<String>, _>("description")
                .unwrap_or_default(),
            ..Default::default()
        })
        .collect();

    let out = Pack {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        slug,
        name,
        version: "1.0.0".to_owned(),
        capability_profile: "propose_only".to_owned(),
        custom_apps,
        ..Default::default()
    };
    Ok(json_response(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn router_builds_without_panicking() {
        let _r: Router<AppState> = router();
    }

    #[test]
    fn openapi_routes_are_unique_and_relative() {
        let mut seen = HashMap::new();
        for &(method, path) in OPENAPI_ROUTES {
            assert!(
                path.starts_with('/') && !path.starts_with("/api/v1"),
                "OpenAPI route path must be relative to /api/v1: {method} {path}"
            );
            assert!(
                seen.insert((method, path), true).is_none(),
                "duplicate OpenAPI route: {method} {path}"
            );
        }
        assert_eq!(OPENAPI_ROUTES.len(), 7);
    }
}
