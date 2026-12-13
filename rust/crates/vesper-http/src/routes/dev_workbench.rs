//! Dev workbench HTTP routes (`vesper-dev` + `vesper-knowledge` folder syncs).

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ws::{
    CloseFrame as AxumCloseFrame, Message as AxumWsMessage, WebSocket, WebSocketUpgrade,
    rejection::WebSocketUpgradeRejection,
};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use tokio_tungstenite::tungstenite::Message as TungMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::CloseFrame as TungCloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use uuid::Uuid;
use vesper_dev::browserext::{
    self, CoPilotCommandResultInput, MAX_PROMPT_RUNES, MAX_SELECTION_RUNES, MAX_TITLE_RUNES,
    STOP_BY_PERSON, STOP_NEVER_SHARE, Service as BrowserExtService,
    ServiceError as BrowserExtError, SetCoPilotParams, Snapshot as BrowserSnapshot,
    StartInput as BrowserStartInput,
};
use vesper_dev::checkpoints::{CaptureRequest as CheckpointCaptureRequest, CheckpointError};
use vesper_dev::evals::{
    Assertion as EvalAssertion, CreateSuiteInput, RunInput as EvalRunInput, UpdateSuiteInput,
    builtin_preset_summaries,
};
use vesper_dev::packs::{self, ExistingInventory, Pack, PackCustomApp, SCHEMA_VERSION_V1};
use vesper_dev::playground::Spec as PlaygroundSpec;
use vesper_dev::skillproposals::{
    ActiveSkill, EnqueueMiningJobRequest, MiningPayload, ProposeRequest, normalize_scope,
};
use vesper_dev::warroom::{
    CommitDecisionInput, CreateSessionInput, PHASE_ALL, RecordOutcomeInput, SuggestPanelInput,
};
use vesper_harness::agentdef::Skill as AgentSkill;
use vesper_knowledge::wiki::{
    FolderSyncCreateInput, FolderSyncService, FolderSyncUpdateInput, Save as WikiSave,
    Service as WikiService,
};
use vesper_proto::error::ErrorCode;
use vesper_proto::runner_node::{TunnelOpen, TunnelProtocol};
use vesper_realtime::node_tunnel::{NodeTunnelError, TunnelHttpRequest, TunnelHttpResponse};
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
            "/api/v1/chats/{id}/playground/proxy",
            any(proxy_chat_playground_root),
        )
        .route(
            "/api/v1/chats/{id}/playground/proxy/{*path}",
            any(proxy_chat_playground_path),
        )
        .route(
            "/api/v1/chats/{id}/playground/{action}",
            post(chat_playground_action),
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

    // The workspace's `git:pat` secret is revealed; no secret (or no secrets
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
         RETURNING id, chat_id, run_id, runner_id, state, step, branch, action, error, error_log, \
                   stop_reason, port, idle_ttl_s, started_at, data_reset_at, last_used_at, \
                   updated_at, spec",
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

    // Dispatch `ManageWorkload` directly over the Node Link when a workspace node is connected.
    let existing_runner: Option<String> = row.try_get("runner_id").ok().flatten();
    let run_id: Option<Uuid> = row.try_get("run_id").ok().flatten();
    let spec_val: serde_json::Value = row
        .try_get("spec")
        .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
    let branch: Option<String> = row.try_get("branch").ok().flatten();
    let target_node_id = existing_runner
        .as_deref()
        .map(str::trim)
        .filter(|rid| !rid.is_empty())
        .filter(|rid| {
            state
                .node_leases
                .connected_node(rid)
                .is_some_and(|n| n.workspace_id == user.workspace_id)
        })
        .map(ToOwned::to_owned)
        .or_else(|| {
            state
                .node_leases
                .connected_nodes(user.workspace_id)
                .into_iter()
                .find(|n| {
                    n.pinned_chat_id.is_none()
                        && n.admin_state == vesper_proto::runner_node::NodeAdminState::Active
                })
                .map(|n| n.node_id)
        });

    if let Some(node_id) = target_node_id {
        let wl_action = match action.as_str() {
            "start" => vesper_proto::runner_node::WorkloadAction::Start,
            "reset" => vesper_proto::runner_node::WorkloadAction::Restart,
            _ => vesper_proto::runner_node::WorkloadAction::Stop,
        };
        let wl_spec = vesper_proto::runner_node::WorkloadSpec {
            workload_id: format!("playground:{chat_id}"),
            workspace_id: user.workspace_id.to_string(),
            kind: vesper_proto::runner_node::WorkloadKind::Playground,
            run_id: run_id.map(|r| r.to_string()),
            config: json!({
                "chat_id": chat_id.to_string(),
                "action": action,
                "branch": branch,
                "spec": spec_val,
            }),
            env: std::collections::BTreeMap::new(),
            exposed_ports: Vec::new(),
        };
        if let Ok(tracked) = state
            .node_workloads
            .manage_and_wait(
                &state.node_leases,
                &node_id,
                wl_action,
                wl_spec,
                Duration::from_secs(30),
            )
            .await
        {
            let new_state = match tracked.state {
                vesper_proto::runner_node::WorkloadState::Starting => "starting",
                vesper_proto::runner_node::WorkloadState::Running => "running",
                vesper_proto::runner_node::WorkloadState::Stopping => "stopping",
                vesper_proto::runner_node::WorkloadState::Stopped => "stopped",
                vesper_proto::runner_node::WorkloadState::Failed => "failed",
            };
            let new_port = tracked.primary_port().map(i32::from);
            if let Ok(Some(updated)) = sqlx::query(
                "UPDATE playgrounds \
                 SET runner_id = $3, port = COALESCE($4, port), state = $5, \
                     error = $6, action = NULL, updated_at = now() \
                 WHERE chat_id = $1 AND workspace_id = $2 \
                 RETURNING id, chat_id, state, step, branch, action, error, error_log, \
                           stop_reason, port, idle_ttl_s, started_at, data_reset_at, \
                           last_used_at, updated_at, spec",
            )
            .bind(chat_id)
            .bind(user.workspace_id)
            .bind(&tracked.node_id)
            .bind(new_port)
            .bind(new_state)
            .bind(tracked.message.as_deref())
            .fetch_optional(&state.pool)
            .await
            {
                return Ok(json_response(
                    StatusCode::OK,
                    &playground_row_to_json(&updated),
                ));
            }
        }
    }

    Ok(json_response(StatusCode::OK, &playground_row_to_json(&row)))
}

/// Cookie names that identify a person to Vesper itself: the browser session and the
/// playground agent token. They must never reach (or be set by) agent-written workloads.
const VESPER_COOKIE_NAMES: [&str; 2] = [vesper_core::auth::SESSION_COOKIE, "vesper_playground"];

/// Prefixes of the bearer tokens Vesper mints (agent `vsp_` / legacy `la_`, node `vrn_`,
/// enrollment `vre_`, companion device `vcd_`, pairing code `vcp_`, browser extension `vbx_`).
/// Sessions are cookie-only, so they are handled by [`VESPER_COOKIE_NAMES`].
const VESPER_BEARER_PREFIXES: [&str; 7] = ["vsp_", "la_", "vrn_", "vre_", "vcd_", "vcp_", "vbx_"];

/// Returns the value of a request header that is safe to forward to a proxied workload, or
/// `None` if the header carries only Vesper credentials.
///
/// * `Cookie`: Vesper's own session / playground cookies are removed; the workload's own
///   cookies still pass.
/// * `Authorization`: a `Bearer` token minted by Vesper (agent, node, enrollment, companion
///   device, pairing or browser-extension token) is dropped. Every other credential (`Basic`,
///   custom schemes, or the workload's own bearer tokens such as JWTs) is the workload's and
///   passes, so apps with their own bearer auth keep working behind the proxy.
pub(crate) fn forward_header_value(name: &str, value: &str) -> Option<String> {
    if name.eq_ignore_ascii_case("cookie") {
        let kept: Vec<&str> = value
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
            .filter(|pair| {
                let cname = pair.split('=').next().unwrap_or("").trim();
                !VESPER_COOKIE_NAMES
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(cname))
            })
            .collect();
        return (!kept.is_empty()).then(|| kept.join("; "));
    }
    if name.eq_ignore_ascii_case("authorization") {
        let mut parts = value.split_whitespace();
        let scheme = parts.next().unwrap_or("");
        let token = parts.next().unwrap_or("");
        let vesper_token = scheme.eq_ignore_ascii_case("bearer")
            && VESPER_BEARER_PREFIXES.iter().any(|p| token.starts_with(p));
        return (!vesper_token).then(|| value.to_owned());
    }
    Some(value.to_owned())
}

/// Whether a workload response header would set one of Vesper's own cookies on the API origin.
pub(crate) fn is_vesper_set_cookie(name: &str, value: &str) -> bool {
    name.eq_ignore_ascii_case("set-cookie") && {
        let cname = value.split('=').next().unwrap_or("").trim();
        VESPER_COOKIE_NAMES
            .iter()
            .any(|v| v.eq_ignore_ascii_case(cname))
    }
}

/// Whether `runner_id` names a registered Node Link node (as opposed to this host's own
/// in-process playground engine, whose id is not a `runner_nodes` row).
async fn runner_id_is_node(state: &AppState, runner_id: &str) -> Result<bool, ApiError> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM runner_nodes WHERE id = $1::text)")
        .bind(runner_id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("check playground runner node", e))
}

const MAX_PLAYGROUND_PROXY_BODY: usize = 16 << 20;
const PLAYGROUND_TUNNEL_TIMEOUT: Duration = Duration::from_secs(30);
const PLAYGROUND_WS_TIMEOUT: Duration = Duration::from_secs(10);

fn is_hop_by_hop_proxy_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-authenticate")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("upgrade")
        || name.eq_ignore_ascii_case("content-length")
        || name.eq_ignore_ascii_case("host")
}

fn map_playground_tunnel_err(err: NodeTunnelError) -> ApiError {
    match err {
        NodeTunnelError::NodeNotConnected(_) | NodeTunnelError::NodeDisconnected(_) => {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Conflict,
                err.to_string(),
            )
        }
        NodeTunnelError::OpenTimeout { .. } => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::Conflict,
            err.to_string(),
        ),
        other => ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            other.to_string(),
        ),
    }
}

fn tunnel_http_response_to_axum(resp: TunnelHttpResponse) -> Response {
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out = Response::new(Body::from(resp.body));
    *out.status_mut() = status;
    for (name, val) in resp.headers {
        if is_hop_by_hop_proxy_header(&name) || is_vesper_set_cookie(&name, &val) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            axum::http::header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&val),
        ) {
            out.headers_mut().append(hn, hv);
        }
    }
    out
}

async fn pump_proxied_ws<S>(client: WebSocket, upstream: tokio_tungstenite::WebSocketStream<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut client_tx, mut client_rx) = client.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();

    let c2u = async {
        while let Some(Ok(msg)) = client_rx.next().await {
            let out = match msg {
                AxumWsMessage::Text(t) => TungMessage::Text(t.as_str().to_owned().into()),
                AxumWsMessage::Binary(b) => TungMessage::Binary(b),
                AxumWsMessage::Ping(p) => TungMessage::Ping(p),
                AxumWsMessage::Pong(p) => TungMessage::Pong(p),
                AxumWsMessage::Close(cf) => {
                    let close = cf.map(|f| TungCloseFrame {
                        code: CloseCode::from(f.code),
                        reason: f.reason.as_str().to_owned().into(),
                    });
                    let _ = upstream_tx.send(TungMessage::Close(close)).await;
                    break;
                }
            };
            if upstream_tx.send(out).await.is_err() {
                break;
            }
        }
        let _ = upstream_tx.close().await;
    };

    let u2c = async {
        while let Some(Ok(msg)) = upstream_rx.next().await {
            let out = match msg {
                TungMessage::Text(t) => AxumWsMessage::Text(t.as_str().to_owned().into()),
                TungMessage::Binary(b) => AxumWsMessage::Binary(b),
                TungMessage::Ping(p) => AxumWsMessage::Ping(p),
                TungMessage::Pong(p) => AxumWsMessage::Pong(p),
                TungMessage::Close(cf) => {
                    let close = cf.map(|f| AxumCloseFrame {
                        code: f.code.into(),
                        reason: f.reason.as_str().to_owned().into(),
                    });
                    let _ = client_tx.send(AxumWsMessage::Close(close)).await;
                    break;
                }
                TungMessage::Frame(_) => continue,
            };
            if client_tx.send(out).await.is_err() {
                break;
            }
        }
        let _ = client_tx.close().await;
    };

    tokio::select! {
        () = c2u => {}
        () = u2c => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn proxy_chat_playground_root(
    State(state): State<AppState>,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    body: Body,
) -> Handled {
    proxy_chat_playground_inner(state, id, "", method, uri, headers, ext, ws, body).await
}

#[allow(clippy::too_many_arguments)]
async fn proxy_chat_playground_path(
    State(state): State<AppState>,
    Path((id, subpath)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    body: Body,
) -> Handled {
    proxy_chat_playground_inner(state, id, &subpath, method, uri, headers, ext, ws, body).await
}

#[allow(clippy::too_many_arguments)]
async fn proxy_chat_playground_inner(
    state: AppState,
    id: String,
    subpath: &str,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    require_own_chat(&state, user.workspace_id, user.id, chat_id).await?;

    let row = sqlx::query(
        "SELECT id, run_id, runner_id, port, state \
         FROM playgrounds WHERE chat_id = $1 AND workspace_id = $2",
    )
    .bind(chat_id)
    .bind(user.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get playground proxy target", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "playground not found",
        )
    })?;

    let pg_id: Uuid = row.get("id");
    let run_id: Option<Uuid> = row.get("run_id");
    let runner_id: Option<String> = row.get("runner_id");
    let port_i32: Option<i32> = row.get("port");
    let pg_state: String = row.get("state");

    let Some(port) = port_i32
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| pg_state == "running" && p > 0)
    else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "playground is not running",
        ));
    };

    let _ = sqlx::query("UPDATE playgrounds SET last_used_at = now() WHERE id = $1")
        .bind(pg_id)
        .execute(&state.pool)
        .await;

    let clean_sub = subpath.trim_start_matches('/');
    let base_path = if clean_sub.is_empty() {
        "/".to_owned()
    } else {
        format!("/{clean_sub}")
    };
    let path_and_query = match uri.query().filter(|q| !q.is_empty()) {
        Some(q) => format!("{base_path}?{q}"),
        None => base_path,
    };

    let tracked_any = state
        .node_workloads
        .get(&format!("playground:{chat_id}"))
        .filter(|w| w.workspace_id == user.workspace_id);
    let tracked_node_offline = tracked_any
        .as_ref()
        .is_some_and(|w| !state.node_tunnels.has_node(&w.node_id));
    let tracked_pg = tracked_any.filter(|w| state.node_tunnels.has_node(&w.node_id));
    let port = tracked_pg
        .as_ref()
        .and_then(|w| w.primary_port())
        .unwrap_or(port);
    // Name the registry key when the node tracks this playground, so the node can also check
    // the port against the workload's advertised endpoints.
    let tunnel_workload_id = if tracked_pg.is_some() {
        format!("playground:{chat_id}")
    } else {
        pg_id.to_string()
    };
    let remote_node_id = tracked_pg.map(|w| w.node_id).or_else(|| {
        runner_id
            .as_deref()
            .map(str::trim)
            .filter(|rid| !rid.is_empty())
            .filter(|rid| {
                state
                    .node_leases
                    .connected_node(rid)
                    .is_some_and(|n| n.workspace_id == user.workspace_id)
                    && state.node_tunnels.has_node(rid)
            })
            .map(ToOwned::to_owned)
    });

    // A playground placed on a Node Link node (its `runner_id` is a registered node) is only
    // reachable through that node's tunnel. Never fall back to dialing the node-reported port on
    // this server's own loopback (API, database, ...) when the node is offline.
    if remote_node_id.is_none() {
        let tracked_remote = tracked_node_offline;
        let on_node = match runner_id
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            Some(rid) => runner_id_is_node(&state, rid).await?,
            None => false,
        };
        if tracked_remote || on_node {
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Conflict,
                "playground runner is offline",
            ));
        }
    }

    if let Ok(ws_upgrade) = ws {
        let ws_url = format!("ws://127.0.0.1:{port}{path_and_query}");
        let mut upstream_req = ws_url.into_client_request().map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("invalid playground WebSocket path: {e}"),
            )
        })?;
        if let Some(proto) = headers.get(header::SEC_WEBSOCKET_PROTOCOL) {
            upstream_req
                .headers_mut()
                .insert(header::SEC_WEBSOCKET_PROTOCOL, proto.clone());
        }

        if let Some(node_id) = remote_node_id {
            let open = TunnelOpen {
                tunnel_id: format!("pg-ws-{}", Uuid::now_v7()),
                workload_id: Some(tunnel_workload_id.clone()),
                run_id: run_id.map(|r| r.to_string()),
                protocol: TunnelProtocol::WebSocket,
                target_host: "127.0.0.1".to_owned(),
                target_port: port,
                path: Some(path_and_query),
            };
            let stream = state
                .node_tunnels
                .open_tunnel(&node_id, open, PLAYGROUND_WS_TIMEOUT)
                .await
                .map_err(map_playground_tunnel_err)?;
            let (upstream, upstream_resp) = tokio::time::timeout(
                PLAYGROUND_WS_TIMEOUT,
                tokio_tungstenite::client_async(upstream_req, stream),
            )
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::GATEWAY_TIMEOUT,
                    ErrorCode::Conflict,
                    "playground WebSocket handshake timed out",
                )
            })?
            .map_err(|e| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    ErrorCode::Conflict,
                    format!("playground WebSocket upgrade failed: {e}"),
                )
            })?;
            let mut upgrade = ws_upgrade;
            if let Some(proto) = upstream_resp
                .headers()
                .get(header::SEC_WEBSOCKET_PROTOCOL)
                .and_then(|v| v.to_str().ok())
            {
                upgrade = upgrade.protocols([proto.to_owned()]);
            }
            return Ok(upgrade.on_upgrade(move |client| pump_proxied_ws(client, upstream)));
        }

        let tcp = tokio::time::timeout(
            PLAYGROUND_WS_TIMEOUT,
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                ErrorCode::Conflict,
                "local playground TCP connect timed out",
            )
        })?
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Conflict,
                format!("local playground connect failed: {e}"),
            )
        })?;
        let (upstream, upstream_resp) = tokio::time::timeout(
            PLAYGROUND_WS_TIMEOUT,
            tokio_tungstenite::client_async(upstream_req, tcp),
        )
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                ErrorCode::Conflict,
                "local playground WebSocket handshake timed out",
            )
        })?
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Conflict,
                format!("local playground WebSocket upgrade failed: {e}"),
            )
        })?;
        let mut upgrade = ws_upgrade;
        if let Some(proto) = upstream_resp
            .headers()
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|v| v.to_str().ok())
        {
            upgrade = upgrade.protocols([proto.to_owned()]);
        }
        return Ok(upgrade.on_upgrade(move |client| pump_proxied_ws(client, upstream)));
    }

    let req_bytes = to_bytes(body, MAX_PLAYGROUND_PROXY_BODY)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "playground request body exceeds maximum size",
            )
        })?;

    if let Some(node_id) = remote_node_id {
        let mut fwd_headers = Vec::new();
        fwd_headers.push(("Host".to_owned(), format!("127.0.0.1:{port}")));
        for (name, val) in &headers {
            let n = name.as_str();
            if is_hop_by_hop_proxy_header(n) {
                continue;
            }
            if let Ok(v) = val.to_str()
                && let Some(v) = forward_header_value(n, v)
            {
                fwd_headers.push((n.to_owned(), v));
            }
        }
        let tunnel_req = TunnelHttpRequest {
            method: method.as_str().to_owned(),
            path_and_query: path_and_query.clone(),
            headers: fwd_headers,
            body: req_bytes.to_vec(),
        };
        let open = TunnelOpen {
            tunnel_id: format!("pg-http-{}", Uuid::now_v7()),
            workload_id: Some(tunnel_workload_id.clone()),
            run_id: run_id.map(|r| r.to_string()),
            protocol: TunnelProtocol::Http,
            target_host: "127.0.0.1".to_owned(),
            target_port: port,
            path: Some(path_and_query),
        };
        let resp = state
            .node_tunnels
            .proxy_http(&node_id, open, &tunnel_req, PLAYGROUND_TUNNEL_TIMEOUT)
            .await
            .map_err(map_playground_tunnel_err)?;
        return Ok(tunnel_http_response_to_axum(resp));
    }

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(PLAYGROUND_TUNNEL_TIMEOUT)
        .build()
        .map_err(|e| ApiError::internal("build playground proxy client", e))?;

    let req_method = reqwest::Method::from_bytes(method.as_str().as_bytes()).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "unsupported HTTP method",
        )
    })?;
    let local_url = format!("http://127.0.0.1:{port}{path_and_query}");
    let mut builder = client.request(req_method, &local_url);
    for (name, val) in &headers {
        if is_hop_by_hop_proxy_header(name.as_str()) {
            continue;
        }
        let Some(v) = val
            .to_str()
            .ok()
            .and_then(|v| forward_header_value(name.as_str(), v))
        else {
            continue;
        };
        builder = builder.header(name, v);
    }
    if !req_bytes.is_empty() {
        builder = builder.body(req_bytes.to_vec());
    }
    let upstream_resp = builder.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("local playground request failed: {e}"),
        )
    })?;
    let resp_status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let resp_headers = upstream_resp.headers().clone();
    let resp_bytes = upstream_resp.bytes().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("read local playground response: {e}"),
        )
    })?;

    let mut out = Response::new(Body::from(resp_bytes));
    *out.status_mut() = resp_status;
    for (name, val) in &resp_headers {
        if is_hop_by_hop_proxy_header(name.as_str())
            || val
                .to_str()
                .is_ok_and(|v| is_vesper_set_cookie(name.as_str(), v))
        {
            continue;
        }
        out.headers_mut().append(name.clone(), val.clone());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 4. War Room
// ---------------------------------------------------------------------------

async fn list_war_room_sessions(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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
    let svc = &state.services.war_room;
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

/// The share plus its chat title and recent reads.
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

            let wiki = wiki_service(&state);
            let saved = wiki
                .save_as_user(
                    ws,
                    user_id,
                    WikiSave {
                        auto_path: true,
                        folder: CLIPPINGS_FOLDER.to_owned(),
                        title: Some(title.clone()),
                        body: browserext::clip_body(&title, &req.url, &sel),
                        properties: Some(props),
                        mode: "create".to_owned(),
                        ..Default::default()
                    },
                )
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.evals;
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
    let svc = &state.services.skill_proposals;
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
    let svc = &state.services.skill_proposals;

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
    let svc = &state.services.skill_proposals;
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
    let svc = &state.services.skill_proposals;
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
    let svc = &state.services.skill_proposals;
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
    let svc = &state.services.skill_proposals;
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
    let svc = &state.services.skill_proposals;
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

    let svc = &state.services.skill_proposals;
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
    let svc = &state.services.checkpoints;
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
    let svc = &state.services.checkpoints;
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
    let svc = &state.services.checkpoints;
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
    let svc = &state.services.checkpoints;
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

fn wiki_service(state: &AppState) -> Arc<WikiService> {
    Arc::clone(&state.services.wiki)
}

pub(crate) fn folder_sync_service(state: &AppState) -> Arc<FolderSyncService> {
    state
        .folder_sync
        .clone()
        .unwrap_or_else(|| Arc::clone(&state.services.folder_sync))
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
    let svc = folder_sync_service(&state);
    let mut created = svc.create_sync(ws, uid, req).await?;
    let mut report = None;
    if created.enabled
        && let Ok((synced, rep)) = svc.sync_now(ws, uid, created.id).await
    {
        created = synced;
        report = Some(rep);
    }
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
    let (updated, report) = folder_sync_service(&state)
        .sync_now(ws, uid, sync_id)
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
    let resolved = folder_sync_service(&state)
        .resolve_conflict(ws, uid, cid, &req.resolution)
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

    let sp_svc = &state.services.skill_proposals;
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
        assert_eq!(OPENAPI_ROUTES.len(), 3);
    }

    #[test]
    fn workbench_forward_header_strips_vesper_credentials() {
        assert_eq!(
            forward_header_value(
                "Cookie",
                "a=1; vesper_session=tok; vesper_playground=x; b=2"
            )
            .as_deref(),
            Some("a=1; b=2")
        );
        assert_eq!(forward_header_value("cookie", "vesper_session=tok"), None);
        assert_eq!(
            forward_header_value("Authorization", "Bearer vsp_abc"),
            None
        );
        assert_eq!(
            forward_header_value("authorization", "bEaReR  vsp_abc"),
            None
        );
        assert_eq!(
            forward_header_value("Authorization", "Bearer vrn_node").as_deref(),
            None
        );
        assert_eq!(
            forward_header_value("Authorization", "Bearer eyJhbGciOi.app.jwt").as_deref(),
            Some("Bearer eyJhbGciOi.app.jwt")
        );
        assert_eq!(
            forward_header_value("Authorization", "Basic dTpw").as_deref(),
            Some("Basic dTpw")
        );
        assert_eq!(
            forward_header_value("Accept", "*/*").as_deref(),
            Some("*/*")
        );
    }

    #[test]
    fn workbench_workload_set_cookie_cannot_set_vesper_session() {
        assert!(is_vesper_set_cookie(
            "Set-Cookie",
            "vesper_session=evil; Path=/"
        ));
        assert!(is_vesper_set_cookie("set-cookie", " vesper_playground=x"));
        assert!(!is_vesper_set_cookie("Set-Cookie", "app_pref=1; Path=/"));
        assert!(!is_vesper_set_cookie("X-Other", "vesper_session=evil"));
    }
}
