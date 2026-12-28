//! Compute runner node enrollment, outbound WebSocket link (`/api/v1/runner-nodes/{ws,connect}`),
//! and owner mesh management REST routes.

mod remote_review;

use std::str::FromStr as _;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::identity::User;
use vesper_db::models::RunnerNode;
use vesper_db::runner_nodes::{
    MintEnrollmentTokenParams, NodeHeartbeatUpdate, RUNNER_TOKEN_PREFIX, RedeemEnrollmentParams,
    RunnerNodeError, authenticate_node_token, clear_node_draining_on_boot,
    list_workspace_runner_nodes, mint_enrollment_token, record_node_session_heartbeat,
    redeem_enrollment_token, revoke_runner_node, set_node_admin_state, set_node_power_policy,
};
use vesper_node_proto::{
    ClientFrame, NODE_FEATURE_TURN_COMPLETE_ACK, NodeAdminState, NodePowerState,
    RUNNER_NODE_ENROLL_PATH, RUNNER_NODE_WS_PATH, RefreshedLogin, RefreshedLoginOutcome,
    RefreshedLoginStatus, RunnerTurnEvent, RunningLease, ServerFrame, TurnJobEvent, TurnJobKind,
    TurnJobResult,
};
use vesper_proto::error::ErrorCode;
use vesper_realtime::companion::{authenticate_device_token, is_owner_device_platform};
use vesper_realtime::node_lease::{
    AcceptedNodeLease, AdoptableLease, CompleteNodeTurnInput, CompletedNodeTurn,
    ConnectedNodeSnapshot, NodeConnectionHandle, NodeHeartbeatInput, NodeLeaseError,
    NodeRegistration, OrphanedNodeTurn, TurnEventsDecision, cap_reported_leases,
    reported_running_leases,
};
use vesper_runner::chatmodels::RefreshRefusal;
use vesper_runner::engine::chat_images::{IMAGE_FAIL_ERROR, image_failure_message};
use vesper_runner::engine::pr_gates::settle_remote_infer_result;
use vesper_runner::engine::runner_session::session_gone;
use vesper_runner::prgates::config::{RepoConfig, parse_repo_config_json};
use vesper_runner::store::code_review::get_repository_push_policy;
use vesper_runner::store::placement::{self, Placement};
use vesper_runner::store::{
    chat as qchat, chat_image_jobs as qimages, code_review as qcr, node_scheduler as qsched,
    repositories as qrepo, runner as qrunner, runs as qruns, subagent_jobs as qsub,
};

use crate::error::{ApiError, json_response};
use crate::middleware::{
    CompanionAuth, companion_bearer_token, cross_origin_refused, cross_origin_write,
};
use crate::session::{session_token, valid_session};
use crate::signin::SIGN_IN_MESSAGE;
use crate::{AppState, acting_user};

/// Alias WebSocket connection path alongside [`RUNNER_NODE_WS_PATH`].
pub const RUNNER_NODE_CONNECT_PATH: &str = "/api/v1/runner-nodes/connect";

const MAX_JSON_BODY_BYTES: usize = 64 * 1024;
const MAX_ENROLLMENT_TTL_SECS: u64 = 7 * 24 * 3600;
const TURN_EXECUTION_LEASE_SECS: i64 = 90;
/// Largest WebSocket message a runner node may send (a `TurnEvents` batch or
/// a `TurnComplete` with a long final text fits comfortably).
const MAX_NODE_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// How long a freshly upgraded node connection may take to send `NodeHello`.
const NODE_HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Where chat attachments, including a node turn's generated images, are kept.
const CHAT_ATTACHMENT_BUCKET: &str = "artifacts";

/// How often a session expires its node's unaccepted leases.
const LEASE_SWEEP_INTERVAL: Duration = Duration::from_secs(5);
/// Takeovers of a node's live session within `NODE_TAKEOVER_WINDOW` that mean
/// two runners share its credential, not a reconnect after a dropped link:
/// from then on a superseded session is closed with `NODE_CLOSE_SUPERSEDED`.
const DUPLICATE_NODE_TAKEOVERS: usize = 3;
/// Capability a terminal (TUI) node advertises to pin a chat to itself.
const LOCAL_TUI_CAPABILITY: &str = "local_tui";

/// The authenticated identity behind one runner node WebSocket session.
struct NodeSession {
    node_id: String,
    workspace_id: Uuid,
    /// SHA-256 of the credential the session authenticated with: the session
    /// ends once the node is revoked or re-enrolled with a new credential.
    token_hash: Vec<u8>,
    /// Whether the node understands `ServerFrame::TurnCompleteAck`.
    acks_completions: bool,
}
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/runner-nodes"),
    ("PUT", "/runner-nodes"),
    ("PATCH", "/runner-nodes/{id}"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/runner-nodes",
            get(handle_list_runner_nodes).put(save_placement),
        )
        .route(
            "/api/v1/runner-nodes/enrollment-tokens",
            post(handle_mint_enrollment_token),
        )
        .route(RUNNER_NODE_ENROLL_PATH, post(handle_enroll_runner_node))
        .route(RUNNER_NODE_WS_PATH, get(handle_runner_node_ws))
        .route(RUNNER_NODE_CONNECT_PATH, get(handle_runner_node_ws))
        .route(
            "/api/v1/runner-nodes/{id}",
            patch(handle_patch_runner_node).delete(handle_delete_runner_node),
        )
}

fn default_slot_limit() -> i32 {
    4
}

fn default_power_state() -> String {
    "unknown".to_owned()
}

/// Request payload for `POST /api/v1/runner-nodes/enroll`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct EnrollNodeRequest {
    #[serde(alias = "token")]
    pub enrollment_token: Option<String>,
    pub node_id: String,
    pub name: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub backends: Vec<String>,
    pub capabilities: Vec<String>,
    #[serde(default = "default_slot_limit")]
    pub slot_limit: i32,
    #[serde(default = "default_power_state")]
    pub power_state: String,
    pub ac_only: bool,
    pub tailscale_addrs: Vec<String>,
    pub disk_stats: serde_json::Value,
    #[serde(default)]
    pub sandbox_kind: String,
    #[serde(default, alias = "resources")]
    pub resource_stats: serde_json::Value,
    pub version: String,
}

/// Response payload for `POST /api/v1/runner-nodes/enroll`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollNodeResponse {
    pub node_id: String,
    pub workspace_id: String,
    pub node_token: String,
    pub ws_url: String,
    pub server_version: String,
}

/// Request payload for `POST /api/v1/runner-nodes/enrollment-tokens`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct MintEnrollmentTokenRequest {
    pub label: String,
    pub ttl_secs: Option<u64>,
}

/// Response payload for `POST /api/v1/runner-nodes/enrollment-tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintEnrollmentTokenResponse {
    pub id: String,
    pub label: String,
    pub enrollment_token: String,
    pub expires_at: DateTime<Utc>,
}

/// Request payload for `PATCH /api/v1/runner-nodes/{id}`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PatchRunnerNodeRequest {
    pub labels: Option<Vec<String>>,
    pub state: Option<String>,
    pub ac_only: Option<bool>,
    pub grace_period_secs: Option<u64>,
    pub reason: Option<String>,
}

/// Wire representation of an enrolled compute node enriched with live `NodeLeaseCoordinator` state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerNodeDto {
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub user_labels: Vec<String>,
    pub id: String,
    pub node_id: String,
    pub workspace_id: String,
    pub name: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub backends: Vec<String>,
    pub capabilities: Vec<String>,
    pub slot_limit: i32,
    pub active_slots: i32,
    pub live_active_slots: u32,
    pub connected: bool,
    pub power_state: String,
    pub ac_only: bool,
    pub state: String,
    pub tailscale_addrs: Vec<String>,
    pub disk_stats: serde_json::Value,
    #[serde(default)]
    pub sandbox_kind: String,
    #[serde(default)]
    pub resource_stats: serde_json::Value,
    pub version: String,
    pub enrolled_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<DateTime<Utc>>,
}

impl RunnerNodeDto {
    fn from_row(row: RunnerNode, live: Option<&ConnectedNodeSnapshot>) -> Self {
        let connected = live.is_some();
        let live_active_slots = live.map_or(0, ConnectedNodeSnapshot::effective_active_slots);
        let power_state = live.map_or_else(
            || row.power_state.clone(),
            |snap| snap.power_state.as_str().to_owned(),
        );
        let last_heartbeat_at = match (row.last_heartbeat_at, live.map(|s| s.last_heartbeat_at)) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let node_id = row.id.clone();
        Self {
            labels: placement::labels(&row),
            user_labels: row.labels,
            id: row.id,
            node_id,
            workspace_id: row.workspace_id.to_string(),
            name: row.name,
            hostname: row.hostname,
            os: row.os,
            arch: row.arch,
            backends: row.backends,
            capabilities: row.capabilities,
            slot_limit: row.slot_limit,
            active_slots: row.active_slots,
            live_active_slots,
            connected,
            power_state,
            ac_only: row.ac_only,
            state: row.state,
            tailscale_addrs: row.tailscale_addrs,
            disk_stats: row.disk_stats,
            sandbox_kind: row.sandbox_kind,
            resource_stats: row.resource_stats,
            version: row.version,
            enrolled_at: row.enrolled_at,
            last_heartbeat_at,
        }
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let prefix = raw.get(..7)?;
    if !prefix.eq_ignore_ascii_case("Bearer ") {
        return None;
    }
    let token = raw.get(7..)?.trim();
    (!token.is_empty()).then_some(token)
}

async fn load_local_user(pool: &PgPool) -> Result<User, ApiError> {
    match vesper_db::identity::get_local_user(pool).await {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::NoUser,
            "no workspace user yet: restart the API to seed one",
        )),
        Err(err) => Err(ApiError::internal("local user lookup", err)),
    }
}

/// Authenticates owner/admin REST endpoints under `/api/v1/runner-nodes*`.
///
/// Remember `/api/v1/runner-nodes/*` (with trailing slash) bypasses `middleware::signed_in`
/// and `middleware::local_user` so node-facing `vre_`/`vrn_` routes don't require a browser
/// session. This helper seamlessly authenticates:
/// 1. `acting_user(&ext)` if middleware or a test already injected `User` (rejecting non-owner mobile companions),
/// 2. `state.anonymous_api` (`VESPER_NO_SIGNIN=1`),
/// 3. Owner-scoped `vcd_` device bearer tokens (`macos-owner` / `desktop-owner`),
/// 4. Valid `vesper_session` browser cookies.
async fn authenticate_owner_request(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    ext: &Extensions,
) -> Result<User, ApiError> {
    if cross_origin_write(method, headers) {
        return Err(cross_origin_refused());
    }

    if let Ok(user) = acting_user(ext) {
        if ext.get::<CompanionAuth>().is_some_and(|c| !c.owner_scope) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "companion devices are not permitted to access this endpoint",
            ));
        }
        return Ok(user.clone());
    }

    if state.anonymous_api {
        return load_local_user(&state.pool).await;
    }

    if let Some(bearer) = companion_bearer_token(headers) {
        let dev = authenticate_device_token(&state.pool, &bearer)
            .await
            .map_err(|e| ApiError::internal("companion device token lookup", e))?;
        let Some(dev) = dev else {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                "paired device token is invalid or revoked",
            ));
        };
        if !is_owner_device_platform(&dev.platform) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "companion devices are not permitted to access this endpoint",
            ));
        }
        return load_local_user(&state.pool).await;
    }

    let cookie_tok = session_token(headers);
    match valid_session(&state.pool, &cookie_tok).await {
        Ok(true) => load_local_user(&state.pool).await,
        Ok(false) => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            SIGN_IN_MESSAGE,
        )),
        Err(err) => Err(ApiError::internal("browser session lookup", err)),
    }
}

async fn read_json_body<T: serde::de::DeserializeOwned + Default>(
    body: Body,
    allow_empty_default: bool,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY_BYTES).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "request body is too large or unreadable",
        )
    })?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        if allow_empty_default {
            return Ok(T::default());
        }
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "request body must be valid JSON",
        ));
    }
    serde_json::from_slice(&bytes).map_err(|err| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON body: {err}"),
        )
    })
}

fn public_ws_url(public_url: &str) -> String {
    let base = public_url.trim().trim_end_matches('/');
    if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}{RUNNER_NODE_WS_PATH}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}{RUNNER_NODE_WS_PATH}")
    } else if base.starts_with("wss://") || base.starts_with("ws://") {
        format!("{base}{RUNNER_NODE_WS_PATH}")
    } else {
        format!("ws://{base}{RUNNER_NODE_WS_PATH}")
    }
}

fn map_runner_node_error(what: &str, err: RunnerNodeError) -> ApiError {
    match err {
        RunnerNodeError::InvalidEnrollmentToken => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "invalid, expired, or already redeemed enrollment token",
        ),
        RunnerNodeError::InvalidNodeId(reason) => {
            if reason.contains("another workspace") {
                ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, reason)
            } else {
                ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    reason,
                    "node_id",
                )
            }
        }
        RunnerNodeError::NodeRevoked(_) => {
            ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, err.to_string())
        }
        RunnerNodeError::InvalidField { field, reason } => ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            reason,
            field,
        ),
        other => ApiError::internal(what, other),
    }
}

// ---------------------------------------------------------------------------
// Owner / Admin REST handlers
// ---------------------------------------------------------------------------

async fn handle_list_runner_nodes(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = authenticate_owner_request(&state, &method, &headers, &ext).await?;
    let rows = list_workspace_runner_nodes(&state.pool, user.workspace_id)
        .await
        .map_err(|e| ApiError::internal("list workspace runner nodes", e))?;

    let live_map: std::collections::HashMap<String, ConnectedNodeSnapshot> = state
        .node_leases
        .connected_nodes(user.workspace_id)
        .into_iter()
        .map(|s| (s.node_id.clone(), s))
        .collect();

    let nodes: Vec<RunnerNodeDto> = rows
        .into_iter()
        .map(|row| {
            let live = live_map.get(&row.id);
            RunnerNodeDto::from_row(row, live)
        })
        .collect();

    let defaults:Value=sqlx::query_scalar("SELECT coalesce(jsonb_object_agg(workload,placement),'{}'::jsonb) FROM runner_placement_defaults WHERE workspace_id=$1")
        .bind(user.workspace_id).fetch_one(&state.pool).await.map_err(|e|ApiError::internal("read placement defaults",e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "nodes": nodes, "defaults":defaults }),
    ))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavePlacement {
    workload: String,
    placement: Option<Placement>,
}

async fn save_placement(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    ext: Extensions,
    body: Body,
) -> Result<Response, ApiError> {
    let user = authenticate_owner_request(&state, &method, &headers, &ext).await?;
    let input: SavePlacement = read_json_body(body, false).await?;
    let invalid = |msg| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, ErrorCode::Invalid, msg);
    if !placement::WORKLOADS.contains(&input.workload.as_str()) {
        return Err(invalid("Unknown workload"));
    }
    let policy = input
        .placement
        .ok_or_else(|| invalid("Missing placement"))?;
    policy.validate().map_err(invalid)?;
    sqlx::query(
        "INSERT INTO runner_placement_defaults (workspace_id,workload,placement) VALUES ($1,$2,$3)
        ON CONFLICT(workspace_id,workload) DO UPDATE SET placement=excluded.placement",
    )
    .bind(user.workspace_id)
    .bind(input.workload)
    .bind(sqlx::types::Json(&policy))
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("save placement", e))?;
    Ok(json_response(StatusCode::OK, &policy))
}

async fn handle_mint_enrollment_token(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    ext: Extensions,
    body: Body,
) -> Result<Response, ApiError> {
    let user = authenticate_owner_request(&state, &method, &headers, &ext).await?;
    let req: MintEnrollmentTokenRequest = read_json_body(body, true).await?;

    let ttl = match req.ttl_secs {
        Some(0) => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "ttl_secs must be greater than 0",
                "ttl_secs",
            ));
        }
        Some(s) if s > MAX_ENROLLMENT_TTL_SECS => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "ttl_secs exceeds maximum 7-day enrollment window",
                "ttl_secs",
            ));
        }
        Some(s) => Some(Duration::from_secs(s)),
        None => None,
    };

    let minted = mint_enrollment_token(
        &state.pool,
        &MintEnrollmentTokenParams {
            workspace_id: user.workspace_id,
            created_by_user_id: Some(user.id),
            label: req.label,
            ttl,
        },
    )
    .await
    .map_err(|e| map_runner_node_error("mint enrollment token", e))?;

    let mut resp = json_response(
        StatusCode::CREATED,
        &MintEnrollmentTokenResponse {
            id: minted.record.id.to_string(),
            label: minted.record.label,
            enrollment_token: minted.plaintext_token,
            expires_at: minted.record.expires_at,
        },
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

async fn handle_patch_runner_node(
    State(state): State<AppState>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    ext: Extensions,
    body: Body,
) -> Result<Response, ApiError> {
    let node_id = id.trim().to_owned();
    if node_id.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "node id is required",
            "id",
        ));
    }
    let req: PatchRunnerNodeRequest = read_json_body(body, false).await?;
    if req.state.is_none() && req.ac_only.is_none() && req.labels.is_none() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "at least one of 'state', 'labels' or 'ac_only' must be provided",
        ));
    }

    let parsed_state = match req.state.as_deref() {
        Some(raw) => Some(NodeAdminState::from_str(raw).map_err(|msg| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                msg,
                "state",
            )
        })?),
        None => None,
    };

    // Allow a node to cordon/drain itself with its own `vrn_…` bearer credential
    // (for `vesper runner drain`), otherwise require owner authentication.
    let workspace_id = if let Some(bearer) = extract_bearer_token(&headers)
        && bearer.starts_with(RUNNER_TOKEN_PREFIX)
    {
        let authed = authenticate_node_token(&state.pool, bearer)
            .await
            .map_err(|e| ApiError::internal("authenticate runner node token", e))?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthenticated,
                    "invalid or revoked runner node token",
                )
            })?;
        let self_drain_only = authed.id == node_id
            && req.labels.is_none()
            && req.ac_only.is_none()
            && matches!(
                parsed_state,
                Some(NodeAdminState::Cordoned | NodeAdminState::Draining)
            );
        if !self_drain_only {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "runner node tokens may only cordon or drain their own node",
            ));
        }
        authed.workspace_id
    } else {
        authenticate_owner_request(&state, &method, &headers, &ext)
            .await?
            .workspace_id
    };

    let mut updated_row: Option<RunnerNode> = None;
    if let Some(mut labels) = req.labels {
        if labels.len() > 32 || !labels.iter().all(|l| placement::valid_label(l)) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "Use up to 32 labels of 1–64 letters, digits, periods, underscores or hyphens",
            ));
        }
        labels.iter_mut().for_each(|l| l.make_ascii_lowercase());
        labels.sort();
        labels.dedup();
        updated_row=sqlx::query_as("UPDATE runner_nodes SET labels=$3 WHERE workspace_id=$1 AND id=$2 AND revoked_at IS NULL RETURNING *")
            .bind(workspace_id).bind(&node_id).bind(labels).fetch_optional(&state.pool).await
            .map_err(|e|ApiError::internal("save runner labels",e))?;
        if updated_row.is_none() {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "runner node not found",
            ));
        }
    }
    if let Some(admin_state) = parsed_state {
        let row = set_node_admin_state(&state.pool, workspace_id, &node_id, admin_state.as_str())
            .await
            .map_err(|e| map_runner_node_error("set runner node admin state", e))?;
        let Some(row) = row else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "runner node not found",
            ));
        };
        updated_row = Some(row);
    }

    if let Some(ac_only) = req.ac_only {
        let row = set_node_power_policy(&state.pool, workspace_id, &node_id, ac_only)
            .await
            .map_err(|e| ApiError::internal("set runner node power policy", e))?;
        let Some(row) = row else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "runner node not found",
            ));
        };
        updated_row = Some(row);
    }

    let Some(row) = updated_row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "runner node not found",
        ));
    };

    state
        .node_leases
        .update_node_policy(&node_id, parsed_state, req.ac_only);

    if let Some(admin_state) = parsed_state
        && matches!(
            admin_state,
            NodeAdminState::Cordoned | NodeAdminState::Draining
        )
    {
        let _ = state
            .node_leases
            .send_drain(&node_id, admin_state, req.grace_period_secs, req.reason)
            .await;
    }

    let live = state.node_leases.connected_node(&node_id);
    Ok(json_response(
        StatusCode::OK,
        &RunnerNodeDto::from_row(row, live.as_ref()),
    ))
}

async fn handle_delete_runner_node(
    State(state): State<AppState>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = authenticate_owner_request(&state, &method, &headers, &ext).await?;
    let node_id = id.trim();
    if node_id.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "node id is required",
            "id",
        ));
    }

    let revoked = revoke_runner_node(&state.pool, user.workspace_id, node_id)
        .await
        .map_err(|e| ApiError::internal("revoke runner node", e))?;
    if revoked.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "runner node not found",
        ));
    }

    let _ = state
        .node_leases
        .send_drain(
            node_id,
            NodeAdminState::Draining,
            Some(0),
            Some("node revoked".to_owned()),
        )
        .await;
    let orphaned = state.node_leases.unregister_node(node_id);
    state.node_tunnels.drop_node_tunnels(node_id);
    state.node_jobs.on_node_disconnected(node_id);
    state.node_workloads.on_node_disconnected(node_id);
    requeue_orphaned_turns(&state.pool, &orphaned).await;

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Node-facing enrollment & WebSocket handlers
// ---------------------------------------------------------------------------

async fn handle_enroll_runner_node(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let req: EnrollNodeRequest = read_json_body(body, false).await?;
    let token = req
        .enrollment_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| extract_bearer_token(&headers))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                "missing runner enrollment token",
            )
        })?;

    let redeemed = redeem_enrollment_token(
        &state.pool,
        token,
        &RedeemEnrollmentParams {
            node_id: req.node_id,
            name: req.name,
            hostname: req.hostname,
            os: req.os,
            arch: req.arch,
            backends: req.backends,
            capabilities: req.capabilities,
            slot_limit: req.slot_limit,
            power_state: req.power_state,
            ac_only: req.ac_only,
            tailscale_addrs: req.tailscale_addrs,
            disk_stats: req.disk_stats,
            sandbox_kind: req.sandbox_kind,
            resource_stats: req.resource_stats,
            version: req.version,
        },
    )
    .await
    .map_err(|e| map_runner_node_error("redeem enrollment token", e))?;

    if redeemed.rotated_existing {
        // The node id was re-keyed: its previous credential is dead, so end
        // the session it may still hold (its token-bound heartbeat check
        // would end it anyway). Its leases stay running in the database for
        // the re-keyed node to re-adopt, or for the expiry reaper.
        let dropped = state.node_leases.unregister_node(&redeemed.node.id);
        tracing::info!(
            node_id = %redeemed.node.id,
            dropped_leases = dropped.len(),
            "runner node re-enrolled; closed its previous session"
        );
    }

    Ok(json_response(
        StatusCode::CREATED,
        &EnrollNodeResponse {
            node_id: redeemed.node.id,
            workspace_id: redeemed.node.workspace_id.to_string(),
            node_token: redeemed.node_token,
            ws_url: public_ws_url(&state.public_url),
            server_version: state.version.to_string(),
        },
    ))
}

async fn handle_runner_node_ws(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let Some(token) = extract_bearer_token(&headers) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "missing runner node bearer token",
        ));
    };

    let node = authenticate_node_token(&state.pool, token)
        .await
        .map_err(|e| ApiError::internal("authenticate runner node token", e))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                "invalid or revoked runner node token",
            )
        })?;

    Ok(ws
        .max_message_size(MAX_NODE_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| run_node_ws_session(socket, node, state)))
}

async fn run_node_ws_session(socket: WebSocket, db_node: RunnerNode, state: AppState) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    // The deadline covers only receiving the hello: registration and lease
    // re-adoption after it must not be cut short half-way (that would leave
    // a registered connection nobody serves).
    let frame = match tokio::time::timeout(
        NODE_HELLO_TIMEOUT,
        read_node_hello_frame(&mut ws_tx, &mut ws_rx, &db_node),
    )
    .await
    {
        Ok(Some(frame)) => frame,
        Ok(None) => return,
        Err(_) => {
            tracing::warn!(node_id = %db_node.id, "runner node sent no node_hello in time");
            let _ = close_ws(&mut ws_tx, 1008, "node_hello timeout").await;
            return;
        }
    };
    let Some((handle, session)) = await_node_hello(&mut ws_tx, frame, &db_node, &state).await
    else {
        return;
    };

    let connection_id = handle.connection_id;
    let node_id = handle.node_id;
    let mut outbound_rx = handle.rx;
    // A node heartbeats every `heartbeat_interval_secs`; three missed beats
    // (or a half-open TCP connection) end the session.
    let idle_limit = Duration::from_secs(
        state
            .node_leases
            .heartbeat_interval_secs()
            .saturating_mul(3)
            .max(30),
    );
    let idle = tokio::time::sleep(idle_limit);
    tokio::pin!(idle);
    let mut lease_sweep = tokio::time::interval(LEASE_SWEEP_INTERVAL);
    lease_sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let (tunnel_ctrl_tx, mut tunnel_ctrl_rx) = tokio::sync::mpsc::channel::<ServerFrame>(128);
    let (tunnel_bin_tx, mut tunnel_bin_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(
        vesper_realtime::node_tunnel::DEFAULT_TUNNEL_CHANNEL_CAPACITY,
    );
    state
        .node_tunnels
        .register_node(node_id.clone(), tunnel_ctrl_tx, tunnel_bin_tx);
    state.node_jobs.on_node_reconnected(&node_id);

    loop {
        tokio::select! {
            maybe_out = outbound_rx.recv() => {
                let Some(frame) = maybe_out else {
                    // A newer session of this node took over (see
                    // `register_node_with_leases`) again and again: two
                    // runners share its credential. Tell this one, so it stops
                    // instead of taking the session back a few seconds later.
                    // One takeover can be a single runner's own reconnect
                    // registering before a stalled earlier attempt: that one
                    // gets the normal close and reconnects.
                    let superseded = state
                        .node_leases
                        .connection_id(&node_id)
                        .is_some_and(|holder| holder != connection_id)
                        && state.node_leases.recent_takeovers(&node_id)
                            >= DUPLICATE_NODE_TAKEOVERS;
                    let _ = if superseded {
                        close_ws(
                            &mut ws_tx,
                            vesper_node_proto::NODE_CLOSE_SUPERSEDED,
                            vesper_node_proto::NODE_CLOSE_SUPERSEDED_REASON,
                        )
                        .await
                    } else {
                        close_ws(&mut ws_tx, 1000, "session closed").await
                    };
                    break;
                };
                if send_server_frame(&mut ws_tx, &frame).await.is_err() {
                    break;
                }
            }
            Some(ctrl_frame) = tunnel_ctrl_rx.recv() => {
                if send_server_frame(&mut ws_tx, &ctrl_frame).await.is_err() {
                    break;
                }
            }
            Some(bin_frame) = tunnel_bin_rx.recv() => {
                if ws_tx.send(Message::Binary(bin_frame.into())).await.is_err() {
                    break;
                }
            }
            maybe_in = ws_rx.next() => {
                idle.as_mut().reset(tokio::time::Instant::now() + idle_limit);
                match maybe_in {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Binary(bytes))) => {
                        // Never await a per-tunnel send here: a slow tunnel consumer must not stall
                        // heartbeats, turn events or other tunnels on this node link. A full
                        // queue closes just that tunnel.
                        if let Err(err) = state.node_tunnels.handle_inbound_data(&node_id, &bytes) {
                            tracing::debug!(
                                node_id = %node_id,
                                len = bytes.len(),
                                %err,
                                "ignored binary tunnel frame from runner node"
                            );
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        if !handle_node_text_frame(&mut ws_tx, &session, &state, text.as_str()).await {
                            break;
                        }
                    }
                }
            }
            () = &mut idle => {
                tracing::warn!(node_id = %node_id, "runner node went silent; closing its session");
                let _ = close_ws(&mut ws_tx, 1001, "idle timeout").await;
                break;
            }
            _ = lease_sweep.tick() => {
                if !expire_unaccepted_node_leases(&mut ws_tx, &state, &node_id).await {
                    break;
                }
            }
        }
    }

    let orphaned = state
        .node_leases
        .unregister_connection(&node_id, connection_id);
    // A newer session of this node already took over: leave its state alone.
    let replaced = state.node_leases.is_node_connected(&node_id);
    if !replaced {
        state.node_tunnels.drop_node_tunnels(&node_id);
        state.node_jobs.on_node_disconnected(&node_id);
        state.node_workloads.on_node_disconnected(&node_id);
    }
    let mut accepted_remaining = 0usize;
    if !orphaned.is_empty() {
        // Accepted leases stay `running` in the database: the node is likely
        // still executing them and re-adopts them when it reconnects. If it
        // doesn't, the expiry reaper (`requeue_interrupted`) requeues them
        // once their claim (renewed by heartbeats) lapses. Leases the node
        // never accepted are requeued now.
        tracing::warn!(
            node_id = %node_id,
            orphaned_count = orphaned.len(),
            "runner node disconnected with active turn leases; awaiting reconnect"
        );
        let (accepted, unaccepted): (Vec<OrphanedNodeTurn>, Vec<OrphanedNodeTurn>) =
            orphaned.into_iter().partition(|o| o.accepted);
        accepted_remaining = accepted.len();
        requeue_unaccepted_turns(&state.pool, &unaccepted).await;
    }
    // Update `active_slots` to the remaining accepted leases without
    // refreshing `last_heartbeat_at`: a socket close is not a heartbeat, and
    // resetting `last_heartbeat_at = now()` here would delay stale-heartbeat
    // detection (`waiting_for_host` and `requeue_interrupted`).
    if !replaced
        && let Err(err) = sqlx::query(
            "UPDATE runner_nodes SET active_slots = $2 \
             WHERE id = $1 AND revoked_at IS NULL AND token_hash = $3",
        )
        .bind(&node_id)
        .bind(i32::try_from(accepted_remaining).unwrap_or(i32::MAX))
        .bind(&session.token_hash)
        .execute(&state.pool)
        .await
    {
        tracing::warn!(node_id = %node_id, %err, "record runner node disconnect");
    }
}

/// Expires the node's leases that were assigned but never accepted: requeues
/// their turns, frees their slots and tells the node to drop them. Returns
/// `false` if the WebSocket failed.
async fn expire_unaccepted_node_leases(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    state: &AppState,
    node_id: &str,
) -> bool {
    let expired = state.node_leases.expire_unaccepted_leases(Some(node_id));
    if expired.is_empty() {
        return true;
    }
    tracing::warn!(
        node_id = %node_id,
        expired = expired.len(),
        "runner node never accepted assigned turns; requeuing them"
    );
    requeue_unaccepted_turns(&state.pool, &expired).await;
    for item in &expired {
        if let Err(err) =
            vesper_runner::store::node_scheduler::release_node_turn_slot(&state.pool, node_id).await
        {
            tracing::warn!(node_id = %node_id, %err, "release expired lease slot");
        }
        let cancel = ServerFrame::CancelTurn {
            turn_id: item.turn_id.clone(),
            lease_id: item.lease_id.clone(),
            reason: Some("lease_expired".to_owned()),
        };
        if send_server_frame(ws_tx, &cancel).await.is_err() {
            return false;
        }
    }
    true
}

/// Waits for the node's first text frame (answering pings meanwhile).
async fn read_node_hello_frame(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    ws_rx: &mut SplitStream<WebSocket>,
    db_node: &RunnerNode,
) -> Option<ClientFrame> {
    while let Some(msg) = ws_rx.next().await {
        match msg {
            Err(_) | Ok(Message::Close(_)) => return None,
            Ok(Message::Ping(payload)) => {
                if ws_tx.send(Message::Pong(payload)).await.is_err() {
                    return None;
                }
            }
            Ok(Message::Pong(_) | Message::Binary(_)) => {}
            Ok(Message::Text(text)) => {
                return match serde_json::from_str(text.as_str()) {
                    Ok(f) => Some(f),
                    Err(err) => {
                        tracing::warn!(node_id = %db_node.id, %err, "invalid NodeHello JSON");
                        let _ = close_ws(ws_tx, 1008, "invalid frame").await;
                        None
                    }
                };
            }
        }
    }
    None
}

async fn await_node_hello(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    frame: ClientFrame,
    db_node: &RunnerNode,
    state: &AppState,
) -> Option<(NodeConnectionHandle, NodeSession)> {
    let admin_state = NodeAdminState::from_str(&db_node.state).unwrap_or_default();
    let mut reg = match NodeRegistration::from_hello(
        db_node.workspace_id,
        admin_state,
        db_node.ac_only,
        &frame,
    ) {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(node_id = %db_node.id, %err, "rejected NodeHello");
            let _ = close_ws(ws_tx, 1008, "invalid node_hello").await;
            return None;
        }
    };

    if reg.node_id != db_node.id {
        tracing::warn!(
            expected = %db_node.id,
            actual = %reg.node_id,
            "runner node_hello node_id mismatch"
        );
        let _ = close_ws(ws_tx, 1008, "node_id mismatch").await;
        return None;
    }

    let session = NodeSession {
        node_id: db_node.id.clone(),
        workspace_id: db_node.workspace_id,
        token_hash: db_node.token_hash.clone(),
        acks_completions: reg
            .capabilities
            .iter()
            .any(|c| c == NODE_FEATURE_TURN_COMPLETE_ACK),
    };
    reg.pinned_chat_id = validate_pinned_chat(&state.pool, db_node, &reg).await;

    let reported = reported_running_leases(&frame);
    let fresh_boot = matches!(
        frame,
        ClientFrame::NodeHello {
            fresh_boot: true,
            ..
        }
    );
    if fresh_boot
        && reg.admin_state == NodeAdminState::Draining
        && reg.active_slots == 0
        && reported.is_empty()
    {
        match clear_node_draining_on_boot(
            &state.pool,
            db_node.workspace_id,
            &db_node.id,
            &session.token_hash,
        )
        .await
        {
            Ok(Some(_)) => {
                reg.admin_state = NodeAdminState::Active;
                tracing::info!(
                    node_id = %db_node.id,
                    "cleared draining state on fresh runner boot"
                );
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(
                    node_id = %db_node.id,
                    %err,
                    "clear draining state on fresh runner boot"
                );
            }
        }
    }

    let hb_update = NodeHeartbeatUpdate {
        active_slots: i32::try_from(reg.active_slots).unwrap_or(i32::MAX),
        slot_limit: Some(i32::try_from(reg.slot_limit).unwrap_or(i32::MAX)),
        power_state: Some(reg.power_state.as_str().to_owned()),
        ac_only: None,
        backends: Some(reg.backends.clone()),
        capabilities: Some(reg.capabilities.clone()),
        tailscale_addrs: Some(reg.tailscale_addrs.clone()),
        disk_stats: serde_json::to_value(&reg.disk_stats).ok(),
        sandbox_kind: Some(reg.sandbox_kind.as_str().to_owned()),
        resource_stats: (!reg.resources.is_empty())
            .then(|| serde_json::to_value(&reg.resources).ok())
            .flatten(),
        version: (!reg.version.is_empty()).then(|| reg.version.clone()),
    };
    match record_node_session_heartbeat(&state.pool, &db_node.id, &session.token_hash, &hb_update)
        .await
    {
        Ok(Some(fresh_row)) => {
            if let Ok(db_state) = NodeAdminState::from_str(&fresh_row.state) {
                reg.admin_state = db_state;
            }
        }
        Ok(None) => {
            let _ = close_ws(ws_tx, 1008, "node revoked").await;
            return None;
        }
        Err(err) => {
            tracing::warn!(node_id = %db_node.id, %err, "record initial node heartbeat");
        }
    }

    // Leases the node still holds: kept when this process already
    // knows them, re-adopted when the database confirms them, and
    // cancelled on the node otherwise.
    let triage = state
        .node_leases
        .triage_reported_leases(&session.node_id, &reported);
    let (adopt, unverified) =
        match verify_reported_leases(&state.pool, &session, &triage.unknown).await {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(node_id = %db_node.id, %err, "verify reported leases");
                let _ = close_ws(ws_tx, 1011, "lease verification failed").await;
                return None;
            }
        };
    let adopted_ids: Vec<String> = adopt.iter().map(|a| a.turn_id.clone()).collect();

    let handle = match state
        .node_leases
        .register_node_with_leases(reg, &reported, adopt)
    {
        Ok(h) => h,
        Err(err) => {
            tracing::warn!(node_id = %db_node.id, %err, "register_node failed");
            let _ = close_ws(ws_tx, 1008, "registration failed").await;
            return None;
        }
    };
    if handle.recent_takeovers >= DUPLICATE_NODE_TAKEOVERS {
        tracing::warn!(
            node_id = %db_node.id,
            takeovers = handle.recent_takeovers,
            window_secs = vesper_realtime::node_lease::NODE_TAKEOVER_WINDOW.as_secs(),
            "runner node keeps taking over its own session: two runners may be \
             connected with this node's credential (a second copy on the same data \
             dir, or a copied node.key); superseded sessions are told to stop"
        );
    } else if handle.recent_takeovers > 0 {
        tracing::info!(node_id = %db_node.id, "runner node session replaced a live one");
    }

    if send_server_frame(ws_tx, &handle.welcome).await.is_err() {
        state
            .node_leases
            .unregister_connection(&db_node.id, handle.connection_id);
        return None;
    }

    let cancels = triage
        .conflicting
        .iter()
        .chain(&unverified)
        .chain(&handle.rejected_leases);
    if !cancel_node_leases(ws_tx, cancels, "lease_not_held").await {
        state
            .node_leases
            .unregister_connection(&db_node.id, handle.connection_id);
        return None;
    }
    if !adopted_ids.is_empty() {
        tracing::info!(
            node_id = %db_node.id,
            adopted = adopted_ids.len(),
            "runner node re-adopted its running turns"
        );
        renew_running_turn_ttls(&state.pool, &session, &adopted_ids).await;
    }
    // The previous session's leases this node no longer reports,
    // and turns persisted as leased to it that nobody holds now:
    // it is not running them, so they run again.
    requeue_orphaned_turns(&state.pool, &handle.orphaned_turns).await;
    // A node from before `running_leases` reports its turns only in
    // heartbeats: leave its persisted leases to the first heartbeat (or the
    // lease expiry) instead of rerunning turns it is still running.
    if session.acks_completions {
        let mut keep: Vec<String> = state.node_leases.leased_turn_ids();
        keep.extend(reported.iter().map(|l| l.turn_id.clone()));
        requeue_unreported_node_turns(&state.pool, &session, &keep).await;
    }
    Some((handle, session))
}

/// Sends `CancelTurn` for each lease (the node stops a turn only when the
/// lease id matches its own). Returns `false` if the WebSocket failed.
async fn cancel_node_leases<'a>(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    leases: impl Iterator<Item = &'a RunningLease>,
    reason: &str,
) -> bool {
    for lease in leases {
        let cancel = ServerFrame::CancelTurn {
            turn_id: lease.turn_id.clone(),
            lease_id: lease.lease_id.clone(),
            reason: Some(reason.to_owned()),
        };
        if send_server_frame(ws_tx, &cancel).await.is_err() {
            return false;
        }
    }
    true
}

/// Keeps a node's self-asserted `pinned_chat_id` only when the chat exists in
/// the node's workspace, the node advertises the terminal capability, and (if
/// the node's enrollment code recorded who minted it) that person owns the
/// chat. Otherwise the pin is ignored, so the node gets no exclusive routing.
async fn validate_pinned_chat(
    pool: &PgPool,
    db_node: &RunnerNode,
    reg: &NodeRegistration,
) -> Option<String> {
    let pinned = reg.pinned_chat_id.as_deref()?;
    let reject = |why: &str| {
        tracing::warn!(node_id = %db_node.id, chat_id = %pinned, why, "ignored runner node chat pin");
        None
    };
    if !reg.capabilities.iter().any(|c| c == LOCAL_TUI_CAPABILITY) {
        return reject("node lacks the local_tui capability");
    }
    let Ok(chat_id) = Uuid::parse_str(pinned) else {
        return reject("chat id is not a uuid");
    };
    let owner: Option<Option<Uuid>> = match sqlx::query_scalar(
        "SELECT created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
    )
    .bind(chat_id)
    .bind(db_node.workspace_id)
    .fetch_optional(pool)
    .await
    {
        Ok(o) => o,
        Err(err) => {
            tracing::warn!(node_id = %db_node.id, %err, "look up pinned chat");
            return None;
        }
    };
    let Some(owner) = owner else {
        return reject("chat is not in the node's workspace");
    };
    let minter: Option<Option<Uuid>> = match sqlx::query_scalar(
        "SELECT created_by_user_id FROM runner_enrollment_tokens \
         WHERE redeemed_node_id = $1 AND workspace_id = $2 \
         ORDER BY redeemed_at DESC NULLS LAST LIMIT 1",
    )
    .bind(&db_node.id)
    .bind(db_node.workspace_id)
    .fetch_optional(pool)
    .await
    {
        Ok(m) => m,
        Err(err) => {
            tracing::warn!(node_id = %db_node.id, %err, "look up node enrollment");
            return None;
        }
    };
    if let Some(Some(minted_by)) = minter
        && owner != Some(minted_by)
    {
        return reject("chat belongs to someone other than the node's enroller");
    }
    Some(chat_id.to_string())
}

/// Checks node-reported leases against the persisted assignment: a lease is
/// adoptable only when its turn is `running`, recorded as leased to this node
/// under the same lease id, and its run is in the node's workspace. Returns
/// the adoptable leases (with run and chat from the database) and the rest.
async fn verify_reported_leases(
    pool: &PgPool,
    session: &NodeSession,
    reported: &[RunningLease],
) -> sqlx::Result<(Vec<AdoptableLease>, Vec<RunningLease>)> {
    if reported.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut ids = Vec::new();
    let mut unverified = Vec::new();
    for lease in reported {
        match Uuid::parse_str(&lease.turn_id) {
            Ok(id) => ids.push(id),
            Err(_) => unverified.push(lease.clone()),
        }
    }
    let rows: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
        "SELECT t.id, t.run_id, t.node_lease_id \
         FROM run_turns t JOIN runs r ON r.id = t.run_id \
         WHERE t.id = ANY($1::uuid[]) AND t.status = 'running' \
           AND t.leased_node_id = $2 AND r.workspace_id = $3",
    )
    .bind(&ids)
    .bind(&session.node_id)
    .bind(session.workspace_id)
    .fetch_all(pool)
    .await?;
    let mut adopt = Vec::new();
    for lease in reported {
        let row = rows.iter().find(|(id, _, held)| {
            id.to_string() == lease.turn_id && held.as_deref() == Some(lease.lease_id.as_str())
        });
        match row {
            Some((turn_id, run_id, _)) => {
                let chat_id = qruns::chat_session_of_run(pool, *run_id)
                    .await?
                    .map(|c| c.id.to_string());
                adopt.push(AdoptableLease {
                    turn_id: turn_id.to_string(),
                    lease_id: lease.lease_id.clone(),
                    run_id: run_id.to_string(),
                    chat_id,
                    workspace_id: session.workspace_id,
                });
            }
            None if !unverified.contains(lease) => unverified.push(lease.clone()),
            None => {}
        }
    }
    Ok((adopt, unverified))
}

/// Leases persisted for this node among `turn_ids` that `known` doesn't
/// already cover: running turns of the node's workspace whose recorded
/// holder is this node, under their recorded lease id.
async fn persisted_leases_for_turn_ids(
    pool: &PgPool,
    session: &NodeSession,
    turn_ids: &[String],
    known: &[RunningLease],
) -> Vec<RunningLease> {
    let ids: Vec<Uuid> = turn_ids
        .iter()
        .filter(|t| !known.iter().any(|l| &l.turn_id == *t))
        .filter_map(|t| Uuid::parse_str(t.trim()).ok())
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let rows: Result<Vec<(Uuid, String)>, _> = sqlx::query_as(
        "SELECT t.id, t.node_lease_id \
         FROM run_turns t JOIN runs r ON r.id = t.run_id \
         WHERE t.id = ANY($1::uuid[]) AND t.status = 'running' \
           AND t.leased_node_id = $2 AND t.node_lease_id IS NOT NULL \
           AND r.workspace_id = $3",
    )
    .bind(&ids)
    .bind(&session.node_id)
    .bind(session.workspace_id)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => rows
            .into_iter()
            .map(|(turn_id, lease_id)| RunningLease {
                turn_id: turn_id.to_string(),
                lease_id,
            })
            .collect(),
        Err(err) => {
            tracing::warn!(node_id = %session.node_id, %err, "look up persisted node leases");
            Vec::new()
        }
    }
}

/// Re-adopts (after DB verification) the leases a node reports that this
/// process does not know, and cancels on the node the ones it must not run.
/// Returns `false` if the WebSocket failed.
async fn reconcile_reported_leases(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    session: &NodeSession,
    state: &AppState,
    reported: &[RunningLease],
) -> bool {
    if reported.is_empty() {
        return true;
    }
    let triage = state
        .node_leases
        .triage_reported_leases(&session.node_id, reported);
    let (adopt, unverified) = match verify_reported_leases(&state.pool, session, &triage.unknown)
        .await
    {
        Ok(v) => v,
        Err(err) => {
            // Transient: try again on the next heartbeat.
            tracing::warn!(node_id = %session.node_id, %err, "verify reported leases");
            return cancel_node_leases(ws_tx, triage.conflicting.iter(), "lease_not_held").await;
        }
    };
    let adopted_ids: Vec<String> = adopt.iter().map(|a| a.turn_id.clone()).collect();
    let rejected = state.node_leases.adopt_leases(&session.node_id, adopt);
    if !adopted_ids.is_empty() {
        tracing::info!(
            node_id = %session.node_id,
            adopted = adopted_ids.len(),
            "runner node re-adopted its running turns"
        );
    }
    cancel_node_leases(
        ws_tx,
        triage
            .conflicting
            .iter()
            .chain(&unverified)
            .chain(&rejected),
        "lease_not_held",
    )
    .await
}

/// Processes a single JSON `ClientFrame` after `NodeHello`. Returns `false` if the
/// WebSocket session should terminate.
async fn handle_node_text_frame(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    session: &NodeSession,
    state: &AppState,
    text: &str,
) -> bool {
    let authed_node_id = session.node_id.as_str();
    let frame: ClientFrame = match serde_json::from_str(text) {
        Ok(f) => f,
        Err(err) => {
            tracing::warn!(node_id = %authed_node_id, %err, "malformed runner node frame");
            let _ = close_ws(ws_tx, 1008, "invalid frame").await;
            return false;
        }
    };

    match frame {
        ClientFrame::EmbeddedTurnRequest(request) => {
            // Job staging can legitimately outlive its turn. Its one-use
            // capability is minted locally for the assigned job only.
            vesper_runner::engine::node_control::dispatch(authed_node_id, request, |turn, run| {
                state
                    .node_leases
                    .node_accepted_leases(authed_node_id)
                    .iter()
                    .any(|(t, r)| t == turn && r == run)
            });
            true
        }
        ClientFrame::NodeHello { .. } => {
            let _ = close_ws(ws_tx, 1008, "duplicate node_hello").await;
            false
        }
        ClientFrame::Heartbeat {
            node_id: _,
            active_slots,
            slot_limit,
            power_state,
            ac_only,
            disk_stats,
            resources,
            running_turn_ids,
            tailscale_addrs,
            capabilities,
            running_leases,
        } => {
            // The node counts only turns it accepted. Keep the slots of
            // turns assigned to it and not yet accepted, or the scheduler
            // over-commits the node until its next heartbeat.
            let reserved = state
                .node_leases
                .connected_node(authed_node_id)
                .map_or(active_slots, |live| {
                    active_slots.max(u32::try_from(live.leased_turns).unwrap_or(u32::MAX))
                });
            let db_update = NodeHeartbeatUpdate {
                active_slots: i32::try_from(reserved).unwrap_or(i32::MAX),
                slot_limit: Some(i32::try_from(slot_limit).unwrap_or(i32::MAX)),
                power_state: Some(power_state.as_str().to_owned()),
                ac_only: None,
                backends: None,
                capabilities: (!capabilities.is_empty()).then(|| capabilities.clone()),
                tailscale_addrs: (!tailscale_addrs.is_empty()).then(|| tailscale_addrs.clone()),
                disk_stats: serde_json::to_value(&disk_stats).ok(),
                sandbox_kind: None,
                resource_stats: (!resources.is_empty())
                    .then(|| serde_json::to_value(&resources).ok())
                    .flatten(),
                version: None,
            };
            let mut db_ac_only: Option<bool> = None;
            match record_node_session_heartbeat(
                &state.pool,
                authed_node_id,
                &session.token_hash,
                &db_update,
            )
            .await
            {
                Ok(Some(fresh_row)) => {
                    db_ac_only = Some(fresh_row.ac_only);
                    let db_state = NodeAdminState::from_str(&fresh_row.state).ok();
                    state.node_leases.update_node_policy(
                        authed_node_id,
                        db_state,
                        Some(fresh_row.ac_only || ac_only),
                    );
                }
                Ok(None) => {
                    let _ = close_ws(ws_tx, 1008, "node revoked").await;
                    return false;
                }
                Err(err) => {
                    tracing::warn!(node_id = %authed_node_id, %err, "record node heartbeat");
                }
            }

            let report_cap = usize::try_from(slot_limit)
                .unwrap_or(usize::MAX)
                .saturating_add(vesper_node_proto::MAX_EXTRA_REPORTED_LEASES);
            let running_turn_ids: Vec<String> =
                running_turn_ids.into_iter().take(report_cap).collect();
            let mut running_leases = cap_reported_leases(&running_leases, slot_limit);
            // A node from before `running_leases` reports only turn ids: the
            // ones the database records as leased to this very node are
            // taken under their persisted lease id (the one the node holds).
            let persisted = persisted_leases_for_turn_ids(
                &state.pool,
                session,
                &running_turn_ids,
                &running_leases,
            )
            .await;
            running_leases.extend(persisted);
            let effective_ac_only = db_ac_only.unwrap_or(ac_only) || ac_only;
            // Only ever sent back to this node, about turns it says it runs.
            let turns_to_evict = if effective_ac_only && power_state == NodePowerState::Battery {
                running_turn_ids.clone()
            } else {
                Vec::new()
            };

            let ack = match state.node_leases.handle_heartbeat(NodeHeartbeatInput {
                node_id: authed_node_id.to_owned(),
                active_slots,
                slot_limit,
                power_state,
                ac_only: effective_ac_only,
                disk_stats,
                resources,
                running_turn_ids,
                tailscale_addrs,
                capabilities,
            }) {
                Ok(ack) => ack,
                Err(_) => return false,
            };

            if send_server_frame(ws_tx, &ack).await.is_err() {
                return false;
            }

            if !reconcile_reported_leases(ws_tx, session, state, &running_leases).await {
                return false;
            }
            // Renew only the claims this node verifiably holds.
            let held: Vec<String> = state
                .node_leases
                .node_accepted_leases(authed_node_id)
                .into_iter()
                .map(|(turn_id, _)| turn_id)
                .collect();
            renew_running_turn_ttls(&state.pool, session, &held).await;

            for raw_tid in turns_to_evict {
                let tid = raw_tid.trim();
                if tid.is_empty() {
                    continue;
                }
                let cancel = ServerFrame::CancelTurn {
                    turn_id: tid.to_owned(),
                    lease_id: String::new(),
                    reason: Some("ac_only_battery_pause".to_owned()),
                };
                if send_server_frame(ws_tx, &cancel).await.is_err() {
                    return false;
                }
            }
            true
        }
        ClientFrame::LeaseAccept {
            turn_id,
            run_id,
            lease_id,
            workspace_host_path,
        } => {
            let accepted = match state.node_leases.handle_lease_accept(
                authed_node_id,
                &turn_id,
                &run_id,
                &lease_id,
            ) {
                Ok(a) => a,
                Err(err) => {
                    tracing::warn!(node_id = %authed_node_id, %turn_id, %err, "lease_accept rejected");
                    return true;
                }
            };
            match persist_lease_accept(&state.pool, &accepted).await {
                Ok(true) => {
                    if let Some(path) = workspace_host_path.as_deref().map(str::trim).filter(|p| {
                        p.starts_with('/') && p.len() <= 4096 && !p.chars().any(char::is_control)
                    }) && let Ok(rid) = Uuid::parse_str(&accepted.run_id)
                        && let Err(err) =
                            qrunner::set_run_workspace_host_path(&state.pool, rid, Some(path)).await
                    {
                        tracing::warn!(run = %rid, %err, "record node run workspace host path");
                    }
                    true
                }
                Ok(false) => {
                    // The turn is no longer running (or not in this node's
                    // workspace): the lease is void, so the node must stop.
                    tracing::warn!(
                        node_id = %authed_node_id,
                        %turn_id,
                        "accepted lease's turn is no longer running; cancelling it"
                    );
                    if state
                        .node_leases
                        .drop_lease(authed_node_id, &turn_id, &lease_id)
                        && let Err(err) =
                            vesper_runner::store::node_scheduler::release_node_turn_slot(
                                &state.pool,
                                authed_node_id,
                            )
                            .await
                    {
                        tracing::warn!(node_id = %authed_node_id, %err, "release void lease slot");
                    }
                    let cancel = ServerFrame::CancelTurn {
                        turn_id,
                        lease_id,
                        reason: Some("lease_void".to_owned()),
                    };
                    send_server_frame(ws_tx, &cancel).await.is_ok()
                }
                Err(err) => {
                    // Transient: the lease stays; the next heartbeat renews
                    // the claim and a reconnect re-adopts only if persisted.
                    tracing::error!(node_id = %authed_node_id, %turn_id, %err, "persist lease accept");
                    true
                }
            }
        }
        ClientFrame::LeaseReject {
            turn_id,
            run_id,
            lease_id,
            reason,
            retryable,
        } => {
            match state.node_leases.handle_lease_reject(
                authed_node_id,
                &turn_id,
                &run_id,
                &lease_id,
                reason,
                retryable,
            ) {
                Ok(rejected) => {
                    persist_lease_rejection(&state.pool, &rejected).await;
                    if let Err(err) = vesper_runner::store::node_scheduler::release_node_turn_slot(
                        &state.pool,
                        authed_node_id,
                    )
                    .await
                    {
                        tracing::warn!(node_id = %authed_node_id, %err, "release rejected lease slot");
                    }
                }
                Err(err) => {
                    tracing::warn!(node_id = %authed_node_id, %turn_id, %err, "lease_reject ignored");
                }
            }
            true
        }
        ClientFrame::TurnEvents {
            turn_id,
            lease_id,
            batch_seq,
            items,
        } => {
            let accepted = match state.node_leases.begin_turn_events(
                authed_node_id,
                &turn_id,
                &lease_id,
                batch_seq,
            ) {
                TurnEventsDecision::InvalidLease => false,
                TurnEventsDecision::Duplicate => true,
                TurnEventsDecision::New { run_id, chat_id } => {
                    // Stored before the ack, so a node that resends an
                    // unacked batch never loses events (a duplicate batch
                    // is acked unstored). A failed write is acked as not
                    // accepted so the node resends it.
                    let dispatch_ms = state.node_leases.dispatch_ms(&turn_id);
                    match persist_turn_run_events(
                        &state.pool,
                        &run_id,
                        &turn_id,
                        dispatch_ms,
                        &items,
                    )
                    .await
                    {
                        Ok(()) => {
                            state.node_leases.publish_turn_events(
                                &state.hub,
                                &turn_id,
                                &run_id,
                                chat_id.as_deref(),
                                batch_seq,
                                &items,
                            );
                            true
                        }
                        Err(err) => {
                            tracing::error!(run = %run_id, %turn_id, batch_seq, %err, "store turn run events");
                            state
                                .node_leases
                                .rollback_turn_events(&turn_id, &lease_id, batch_seq);
                            false
                        }
                    }
                }
            };
            let ack = ServerFrame::TurnEventsAck {
                turn_id,
                batch_seq,
                accepted,
            };
            send_server_frame(ws_tx, &ack).await.is_ok()
        }
        ClientFrame::TurnCheckpoint {
            turn_id,
            run_id,
            lease_id,
            checkpoint_branch,
            commit_sha,
            error,
        } => {
            match state.node_leases.handle_turn_checkpoint(
                authed_node_id,
                &turn_id,
                &run_id,
                &lease_id,
                checkpoint_branch,
                commit_sha,
                error,
            ) {
                Ok(cp) => {
                    if let Ok(run_uuid) = Uuid::parse_str(&cp.run_id) {
                        let res = if let Some(err_msg) =
                            cp.error.as_deref().filter(|s| !s.is_empty())
                        {
                            qrunner::set_run_checkpoint_error(&state.pool, Some(err_msg), run_uuid)
                                .await
                        } else if cp.checkpoint_branch.is_some() {
                            qrunner::set_run_checkpoint(
                                &state.pool,
                                cp.checkpoint_branch.as_deref(),
                                run_uuid,
                            )
                            .await
                        } else {
                            Ok(())
                        };
                        if let Err(err) = res {
                            tracing::error!(run = %run_uuid, %err, "store turn checkpoint");
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(node_id = %authed_node_id, %turn_id, %err, "turn_checkpoint ignored");
                }
            }
            true
        }
        ClientFrame::TurnComplete {
            turn_id,
            run_id,
            lease_id,
            session_id,
            exit_code,
            usage,
            final_text,
            checkpoint_branch,
            error,
            refreshed_logins,
        } => {
            let input = CompleteNodeTurnInput {
                node_id: authed_node_id.to_owned(),
                turn_id: turn_id.clone(),
                run_id,
                lease_id: lease_id.clone(),
                session_id,
                exit_code,
                usage,
                final_text,
                checkpoint_branch,
                error,
            };
            let acked = settle_node_turn_complete(state, session, input, &refreshed_logins).await;
            if acked && session.acks_completions {
                let ack = ServerFrame::TurnCompleteAck { turn_id, lease_id };
                return send_server_frame(ws_tx, &ack).await.is_ok();
            }
            true
        }
        ClientFrame::RefreshedLogins { logins, seq } => {
            // Rotations from between turns (warm sessions, subagents, usage
            // checks), sent as soon as the node sees them.
            let outcomes = save_refreshed_logins(state, session, None, &logins).await;
            if let Some(seq) = seq {
                let ack = ServerFrame::RefreshedLoginsAck { seq, outcomes };
                return send_server_frame(ws_tx, &ack).await.is_ok();
            }
            true
        }
        ClientFrame::WorkloadStatus {
            workload_id,
            kind,
            state: wl_state,
            endpoints,
            message,
        } => {
            let Some(workspace_id) = state
                .node_leases
                .connected_node(authed_node_id)
                .map(|n| n.workspace_id)
            else {
                tracing::warn!(
                    node_id = %authed_node_id,
                    %workload_id,
                    "dropping workload status from node with unresolved workspace"
                );
                return true;
            };
            tracing::debug!(
                node_id = %authed_node_id,
                %workload_id,
                ?kind,
                ?wl_state,
                "runner node workload status"
            );
            if state
                .node_workloads
                .record_status(
                    authed_node_id,
                    workspace_id,
                    workload_id.clone(),
                    kind,
                    wl_state,
                    endpoints,
                    message,
                )
                .is_none()
            {
                tracing::warn!(
                    node_id = %authed_node_id,
                    %workload_id,
                    "ignored workload status for a workload owned by another node/workspace"
                );
            }
            true
        }
        ClientFrame::TunnelOpenAck {
            tunnel_id,
            accepted,
            error,
        } => {
            let _ = state
                .node_tunnels
                .handle_open_ack(authed_node_id, &tunnel_id, accepted, error);
            true
        }
        ClientFrame::TunnelClose(close) => {
            let _ = state.node_tunnels.handle_close(authed_node_id, close);
            true
        }
        ClientFrame::TurnJobEvent(ev) => {
            persist_turn_job_event(state, session, &ev).await;
            true
        }
        ClientFrame::TurnJobResult(res) => {
            match turn_job_owner_run(state, session, res.kind, &res.job_id, &res.run_id).await {
                Some(_) => settle_turn_job_result(&state.pool, session.workspace_id, &res).await,
                None => tracing::warn!(
                    node_id = %authed_node_id,
                    job_id = %res.job_id,
                    kind = ?res.kind,
                    "ignored turn job result for a job this node does not hold"
                ),
            }
            true
        }
        ClientFrame::NodeJobEvent(ev) => {
            state.node_jobs.handle_event(authed_node_id, ev);
            true
        }
        ClientFrame::NodeJobResult(res) => {
            state.node_jobs.handle_result(authed_node_id, res);
            true
        }
        ClientFrame::PolicyDecision {
            turn_id,
            request_id,
            decision,
        } => {
            tracing::debug!(
                node_id = %authed_node_id,
                %turn_id,
                %request_id,
                ?decision,
                "runner node policy decision"
            );
            true
        }
        ClientFrame::ClassifyToolResult(res) => {
            if !state
                .node_leases
                .complete_classify_tool(authed_node_id, res)
            {
                tracing::debug!(
                    node_id = %authed_node_id,
                    "ignored late or unknown classify_tool_result"
                );
            }
            true
        }
    }
}

async fn persist_turn_job_event(state: &AppState, session: &NodeSession, ev: &TurnJobEvent) {
    if ev.kind != TurnJobKind::Subagent {
        return;
    }
    let (event_type, mut pl) = match &ev.event {
        RunnerTurnEvent::ToolCall {
            call_id,
            tool,
            input,
        } => {
            let mut pl = serde_json::Map::new();
            pl.insert("id".into(), json!(call_id));
            pl.insert("tool".into(), json!(tool));
            pl.insert("input".into(), input.clone());
            ("tool_call", pl)
        }
        RunnerTurnEvent::ToolResult {
            call_id,
            tool,
            output,
            is_error,
        } => {
            let mut pl = serde_json::Map::new();
            pl.insert("id".into(), json!(call_id));
            pl.insert("tool".into(), json!(tool));
            pl.insert("output".into(), output.clone());
            pl.insert("is_error".into(), json!(is_error));
            ("tool_result", pl)
        }
        _ => return,
    };

    // The event lands on the job's own run, and only for a job this node holds.
    if turn_job_owner_run(state, session, ev.kind, &ev.job_id, &ev.run_id)
        .await
        .is_none()
    {
        tracing::debug!(node_id = %session.node_id, job_id = %ev.job_id, "ignored turn job event");
        return;
    }
    let Ok(job_uuid) = Uuid::parse_str(ev.job_id.trim()) else {
        return;
    };
    let job = match qsub::get_subagent_job(&state.pool, job_uuid).await {
        Ok(Some(job)) => job,
        Ok(None) => return,
        Err(err) => {
            tracing::warn!(job_id = %job_uuid, %err, "load subagent job for event");
            return;
        }
    };
    qsub::tag_subagent_event_payload(&mut pl, &job, None);
    if let Err(err) = qruns::add_run_event(
        &state.pool,
        job.run_id,
        event_type,
        &serde_json::Value::Object(pl),
    )
    .await
    {
        tracing::error!(run = %job.run_id, %err, "store subagent event");
    }
}

/// Returns the run of the turn job `job_id` (a `subagent_jobs`,
/// `pr_gate_jobs` or `push_requests` row, by `kind`) when the job is in this
/// node's workspace, the frame's `run_id` (if any) is the job's, and the run
/// is this node's: it holds a lease on one of the run's turns, or the run is
/// assigned to it (where the dispatcher sends the run's jobs).
async fn turn_job_owner_run(
    state: &AppState,
    session: &NodeSession,
    kind: TurnJobKind,
    job_id: &str,
    frame_run_id: &str,
) -> Option<Uuid> {
    let job_uuid = Uuid::parse_str(job_id.trim()).ok()?;
    let sql = match kind {
        TurnJobKind::Subagent => {
            "SELECT r.id, coalesce(r.assigned_node_id, r.runner_id) \
             FROM subagent_jobs j JOIN runs r ON r.id = j.run_id \
             WHERE j.id = $1 AND r.workspace_id = $2"
        }
        TurnJobKind::PrGate => {
            "SELECT r.id, coalesce(r.assigned_node_id, r.runner_id) \
             FROM pr_gate_jobs j JOIN runs r ON r.id = j.run_id \
             WHERE j.id = $1 AND r.workspace_id = $2"
        }
        TurnJobKind::PushStage => {
            "SELECT r.id, coalesce(r.assigned_node_id, r.runner_id) \
             FROM push_requests pr \
             JOIN chat_sessions cs ON cs.id = pr.chat_id \
             JOIN runs r ON r.id = coalesce(pr.run_id, cs.current_run_id) \
             WHERE pr.id = $1 AND pr.workspace_id = $2 AND r.workspace_id = $2"
        }
    };
    let row: Option<(Uuid, Option<String>)> = match sqlx::query_as(sql)
        .bind(job_uuid)
        .bind(session.workspace_id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(row) => row,
        Err(err) => {
            tracing::warn!(job_id = %job_uuid, %err, "look up turn job owner");
            return None;
        }
    };
    let (run_id, assigned) = row?;
    let frame_run = frame_run_id.trim();
    if !frame_run.is_empty() && frame_run != run_id.to_string() {
        return None;
    }
    let owns = assigned.as_deref() == Some(session.node_id.as_str())
        || state
            .node_leases
            .node_holds_run(&session.node_id, &run_id.to_string());
    owns.then_some(run_id)
}

/// The last context size a batch of turn events reported, if any.
fn latest_context_tokens(items: &[vesper_node_proto::TurnEventItem]) -> Option<i64> {
    items.iter().rev().find_map(|item| match &item.event {
        RunnerTurnEvent::Usage { usage } if usage.context_tokens > 0 => Some(usage.context_tokens),
        _ => None,
    })
}

/// Stores a main turn's canonical harness events in `run_events`, as the
/// legacy runner did for every event its session saw: the run's activity
/// history, its opening line and skill mining read them back.
async fn persist_turn_run_events(
    pool: &PgPool,
    run_id: &str,
    turn_id: &str,
    dispatch_ms: Option<i64>,
    items: &[vesper_node_proto::TurnEventItem],
) -> sqlx::Result<()> {
    // The context meter follows the turn as it works, as the legacy
    // runner's mid-turn context writes did: only the batch's latest size.
    if let Some(n) = latest_context_tokens(items)
        && let Ok(rid) = Uuid::parse_str(run_id)
        && let Err(err) = qrunner::set_run_context_tokens(pool, rid, n).await
    {
        tracing::warn!(run = %rid, %err, "record node turn context size");
    }
    let mut events: Vec<(String, Value)> = items
        .iter()
        .filter_map(|item| match &item.event {
            RunnerTurnEvent::RunEvent {
                event_type,
                payload,
            } if !event_type.trim().is_empty() => Some((event_type.clone(), payload.clone())),
            _ => None,
        })
        .collect();
    if events.is_empty() {
        return Ok(());
    }
    // The run comes from the server's own lease, never from the node.
    let Ok(rid) = Uuid::parse_str(run_id) else {
        tracing::warn!(%run_id, %turn_id, "turn lease has no run; events not stored");
        return Ok(());
    };
    // The turn's row is only read when a batch carries the turn's timing
    // (which gains its queue wait). Every other batch stays one insert.
    if events.iter().any(|(_, payload)| is_turn_timing(payload))
        && let Ok(tid) = Uuid::parse_str(turn_id)
        && let Some(turn) = qrunner::get_turn(pool, tid).await?
        && turn.run_id == rid
        && let Some(claimed) = turn.process_started_at
    {
        let queue_wait_ms = (claimed - turn.started_at).num_milliseconds().max(0);
        for (_, payload) in &mut events {
            add_control_plane_timing(payload, queue_wait_ms, dispatch_ms);
        }
    }
    let (types, payloads): (Vec<String>, Vec<String>) = events
        .into_iter()
        .map(|(event_type, payload)| (event_type, payload.to_string()))
        .unzip();
    qruns::add_run_events(pool, rid, &types, &payloads).await?;
    Ok(())
}

fn is_turn_timing(payload: &Value) -> bool {
    payload.get("state").and_then(Value::as_str) == Some(vesper_node_proto::TURN_TIMING_STATE)
}

/// Completes a node's `turn_timing` event with what only the control plane
/// knows: how long the turn waited between being created and a node claiming
/// it, and how long the dispatcher then took to compile and send it (when it
/// was recorded). `total_ms` is then the whole send-to-end time, as the
/// retired in-process runner reported it. Any other event is left alone.
fn add_control_plane_timing(payload: &mut Value, queue_wait_ms: i64, dispatch_ms: Option<i64>) {
    if !is_turn_timing(payload) {
        return;
    }
    let Some(fields) = payload.as_object_mut() else {
        return;
    };
    fields.insert("queue_wait_ms".into(), json!(queue_wait_ms));
    if let Some(dispatch_ms) = dispatch_ms {
        fields.insert("dispatch_ms".into(), json!(dispatch_ms));
    }
    if let Some(node_total_ms) = fields.get("node_total_ms").and_then(Value::as_i64) {
        let total = queue_wait_ms + dispatch_ms.unwrap_or(0) + node_total_ms;
        fields.insert("total_ms".into(), json!(total));
    }
}

/// A node answers an `infer` job with the manifest files it read
/// (`{"infer_files": ..}`); runs the inference on them here, with the saved
/// storage state, so the stored result matches the embedded path's. Any other
/// result is returned as is.
async fn settle_remote_infer(pool: &PgPool, job_id: Uuid, result: &Value) -> Value {
    if result.get("infer_files").is_none() {
        return result.clone();
    }
    let params: Value = sqlx::query_scalar("SELECT params FROM pr_gate_jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    let (mut storage, mut internal) = (String::new(), RepoConfig::default());
    let repo = params
        .get("repository")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if let Some(uid) = params
        .get("user_id")
        .and_then(Value::as_str)
        .and_then(|u| Uuid::parse_str(u).ok())
        .filter(|u| !u.is_nil())
        && !repo.is_empty()
        && let Ok(Some(pol)) = get_repository_push_policy(pool, uid, repo).await
    {
        storage = pol.gate_storage;
        internal = parse_repo_config_json(&pol.gate_config);
    }
    settle_remote_infer_result(result, &storage, internal).unwrap_or_else(|| result.clone())
}

async fn settle_turn_job_result(pool: &PgPool, workspace_id: Uuid, res: &TurnJobResult) {
    let Ok(job_uuid) = Uuid::parse_str(res.job_id.trim()) else {
        tracing::warn!(job_id = %res.job_id, kind = ?res.kind, "ignoring TurnJobResult with non-UUID job_id");
        return;
    };

    match res.kind {
        TurnJobKind::Subagent => {
            let input_tokens = res
                .result
                .get("input_tokens")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let output_tokens = res
                .result
                .get("output_tokens")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let cached_tokens = res
                .result
                .get("cached_tokens")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let cost_usd = res
                .result
                .get("cost_usd")
                .and_then(serde_json::Value::as_f64);
            let tool_calls = res
                .result
                .get("tool_calls")
                .and_then(serde_json::Value::as_i64)
                .and_then(|v| i32::try_from(v.max(0)).ok())
                .unwrap_or(0);
            let merge_status = res
                .result
                .get("merge_status")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty());
            let conflict_files = res
                .result
                .get("conflict_files")
                .and_then(serde_json::Value::as_array)
                .cloned();
            let stat = |key: &str| {
                res.result
                    .get(key)
                    .and_then(serde_json::Value::as_i64)
                    .and_then(|v| i32::try_from(v.max(0)).ok())
            };
            let files_changed = stat("files_changed");
            let lines_added = stat("lines_added");
            let lines_removed = stat("lines_removed");
            let diff_patch = res
                .result
                .get("diff_patch")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty());

            let updated_rows = if res.ok {
                let result_text = res
                    .result
                    .get("result_text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let conflicts_json = conflict_files.as_ref().map(|c| json!(c));
                sqlx::query(
                    "UPDATE subagent_jobs \
                     SET status = 'completed', \
                         result_text = $2, \
                         input_tokens = $3, \
                         output_tokens = $4, \
                         cached_tokens = $5, \
                         cost_usd = $6, \
                         tool_calls = GREATEST(tool_calls, $7), \
                         merge_status = COALESCE($8, merge_status), \
                         conflict_files = COALESCE($9, conflict_files), \
                         files_changed = COALESCE($10, files_changed), \
                         lines_added = COALESCE($11, lines_added), \
                         lines_removed = COALESCE($12, lines_removed), \
                         diff_patch = COALESCE($13, diff_patch), \
                         completed_at = now() \
                     WHERE id = $1 AND status NOT IN ('completed', 'failed', 'canceled')",
                )
                .bind(job_uuid)
                .bind(result_text)
                .bind(input_tokens)
                .bind(output_tokens)
                .bind(cached_tokens)
                .bind(cost_usd)
                .bind(tool_calls)
                .bind(merge_status)
                .bind(conflicts_json)
                .bind(files_changed)
                .bind(lines_added)
                .bind(lines_removed)
                .bind(diff_patch)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
                .unwrap_or(0)
            } else {
                let err_msg = res.error.as_deref().unwrap_or("subagent job failed");
                sqlx::query(
                    "UPDATE subagent_jobs \
                     SET status = 'failed', \
                         error = $2, \
                         input_tokens = $3, \
                         output_tokens = $4, \
                         cached_tokens = $5, \
                         cost_usd = $6, \
                         tool_calls = GREATEST(tool_calls, $7), \
                         completed_at = now() \
                     WHERE id = $1 AND status NOT IN ('completed', 'failed', 'canceled')",
                )
                .bind(job_uuid)
                .bind(err_msg)
                .bind(input_tokens)
                .bind(output_tokens)
                .bind(cached_tokens)
                .bind(cost_usd)
                .bind(tool_calls)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
                .unwrap_or(0)
            };

            let job_row = qsub::get_subagent_job(pool, job_uuid).await.ok().flatten();
            if let Some(job) = &job_row {
                // The job's tool-policy token dies with it.
                let label = vesper_runner::runs::subagents::subagent_policy_token_label(job.id);
                let _ = qsub::revoke_subagent_policy_token(pool, job.run_id, &label).await;
                // A subagent's usage counts toward its run, as the legacy
                // runner's record_subagent_usage did, even when the job was
                // cancelled before its result came back.
                let cost_micros = cost_usd.map_or(0, |c| (c * 1_000_000.0) as i64).max(0);
                let first_settlement = updated_rows > 0 || job.status == "canceled";
                if first_settlement
                    && (input_tokens != 0
                        || output_tokens != 0
                        || cost_micros != 0
                        || tool_calls != 0)
                {
                    let _ = qruns::add_run_usage(
                        pool,
                        &qruns::AddRunUsageParams {
                            id: job.run_id,
                            tool_calls,
                            input_tokens,
                            output_tokens,
                            cost_usd_micros: cost_micros,
                            cost_source: (cost_micros > 0).then(|| "harness".to_owned()),
                        },
                    )
                    .await;
                }
            }
            if updated_rows > 0
                && let Some(job) = job_row
            {
                let mut pl = qsub::subagent_lifecycle_payload(&job, "subagent_finished", None);
                if res.ok {
                    pl.insert("status".into(), json!("completed"));
                } else {
                    pl.insert("status".into(), json!("failed"));
                    let err_msg = res.error.as_deref().unwrap_or("subagent job failed");
                    pl.insert("error".into(), json!(err_msg));
                }
                pl.insert("tool_calls".into(), json!(job.tool_calls));
                pl.insert("input_tokens".into(), json!(job.input_tokens));
                pl.insert("output_tokens".into(), json!(job.output_tokens));
                pl.insert("cached_tokens".into(), json!(job.cached_tokens));
                if let Some(cost) = job.cost_usd {
                    pl.insert("cost_usd".into(), json!(cost));
                }
                let ended_at = job.completed_at.unwrap_or_else(Utc::now);
                pl.insert(
                    "ended_at".into(),
                    json!(ended_at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
                );
                if let Some(started_at) = job.started_at {
                    let queued_ms = (started_at - job.created_at).num_milliseconds().max(0);
                    let duration_ms = (ended_at - started_at).num_milliseconds().max(0);
                    pl.insert("queued_ms".into(), json!(queued_ms));
                    pl.insert("duration_ms".into(), json!(duration_ms));
                }
                if let Some(ms) = merge_status {
                    pl.insert("isolated".into(), json!(true));
                    pl.insert("merge_status".into(), json!(ms));
                    pl.insert("files_changed".into(), json!(job.files_changed));
                    pl.insert("lines_added".into(), json!(job.lines_added));
                    pl.insert("lines_removed".into(), json!(job.lines_removed));
                }
                if let Some(ref conflicts) = conflict_files
                    && !conflicts.is_empty()
                {
                    pl.insert("conflict_files".into(), json!(conflicts));
                }
                let _ = qruns::add_run_event(
                    pool,
                    job.run_id,
                    "lifecycle",
                    &serde_json::Value::Object(pl),
                )
                .await;
            }
        }
        TurnJobKind::PrGate => {
            if res.ok {
                let result = settle_remote_infer(pool, job_uuid, &res.result).await;
                if let Err(err) = sqlx::query(
                    "UPDATE pr_gate_jobs \
                     SET status = 'completed', \
                         result = $2, \
                         completed_at = now() \
                     WHERE id = $1 AND status NOT IN ('completed', 'failed', 'canceled')",
                )
                .bind(job_uuid)
                .bind(&result)
                .execute(pool)
                .await
                {
                    tracing::error!(job_id = %job_uuid, %err, "settle pr gate job");
                }
            } else {
                let err_msg = res.error.as_deref().unwrap_or("pr gate job failed");
                let result_opt = (!res.result.is_null()).then_some(&res.result);
                if let Err(err) = sqlx::query(
                    "UPDATE pr_gate_jobs \
                     SET status = 'failed', \
                         result = $2, \
                         error = $3, \
                         completed_at = now() \
                     WHERE id = $1 AND status NOT IN ('completed', 'failed', 'canceled')",
                )
                .bind(job_uuid)
                .bind(result_opt)
                .bind(err_msg)
                .execute(pool)
                .await
                {
                    tracing::error!(job_id = %job_uuid, %err, "settle failed pr gate job");
                }
            }
        }
        TurnJobKind::PushStage => {
            if res
                .result
                .get("already_settled")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                return;
            }
            let failure = if res.ok {
                remote_review::settle(pool, workspace_id, job_uuid, &res.result)
                    .await
                    .err()
            } else {
                Some(res.error.as_deref().unwrap_or("push stage failed"))
            };
            if let Some(err_msg) = failure {
                let res = sqlx::query(
                    "UPDATE push_requests \
                     SET error = $2, \
                         state = 'failed' \
                     WHERE id = $1 AND workspace_id = $3 AND state = 'staging'",
                )
                .bind(job_uuid)
                .bind(err_msg)
                .bind(workspace_id)
                .execute(pool)
                .await;
                if let Err(err) = res {
                    tracing::error!(push_request = %job_uuid, %err, "settle push stage failure");
                }
            }
        }
    }
}

/// Renews the execution claims of `turn_ids` that are persisted as leased to
/// this node, in its workspace.
async fn renew_running_turn_ttls(pool: &PgPool, session: &NodeSession, turn_ids: &[String]) {
    let uuids: Vec<Uuid> = turn_ids
        .iter()
        .filter_map(|raw| Uuid::parse_str(raw.trim()).ok())
        .collect();
    if uuids.is_empty() {
        return;
    }
    let expires_at = Utc::now() + chrono::Duration::seconds(TURN_EXECUTION_LEASE_SECS);
    if let Err(err) = sqlx::query(
        "UPDATE run_turns t SET execution_expires_at = $2 \
         FROM runs r \
         WHERE t.id = ANY($1::uuid[]) AND t.status = 'running' \
           AND t.leased_node_id = $3 AND r.id = t.run_id AND r.workspace_id = $4",
    )
    .bind(&uuids)
    .bind(expires_at)
    .bind(&session.node_id)
    .bind(session.workspace_id)
    .execute(pool)
    .await
    {
        tracing::warn!(node_id = %session.node_id, %err, "renew node turn claims");
    }
}

/// Records a lease the node accepted on its turn row: which node holds it,
/// under which lease id, and a fresh execution claim. Returns `Ok(false)` when
/// the turn is not running anymore or not this lease's run in its workspace
/// (the lease is void). The run is marked running and assigned to the node.
async fn persist_lease_accept(pool: &PgPool, accepted: &AcceptedNodeLease) -> sqlx::Result<bool> {
    let (Ok(turn_uuid), Ok(run_uuid)) = (
        Uuid::parse_str(&accepted.turn_id),
        Uuid::parse_str(&accepted.run_id),
    ) else {
        return Ok(false);
    };
    let expires_at = Utc::now() + chrono::Duration::seconds(TURN_EXECUTION_LEASE_SECS);
    qsched::accept_node_lease(
        pool,
        &qsched::AcceptedLease {
            turn_id: turn_uuid,
            run_id: run_uuid,
            workspace_id: accepted.workspace_id,
            node_id: &accepted.node_id,
            lease_id: &accepted.lease_id,
            execution_expires_at: expires_at,
        },
    )
    .await
}

/// Requeues turns of leases a node no longer holds (it reconnected without
/// them, or was revoked), unless the turn is persisted as leased to another
/// node meanwhile.
async fn requeue_orphaned_turns(pool: &PgPool, orphaned: &[OrphanedNodeTurn]) {
    for item in orphaned {
        if let Ok(turn_uuid) = Uuid::parse_str(&item.turn_id)
            && let Err(err) = qsched::requeue_node_turn(
                pool,
                turn_uuid,
                qsched::NodeTurnRequeue::Orphaned {
                    node_id: &item.node_id,
                },
            )
            .await
        {
            tracing::error!(turn = %turn_uuid, %err, "requeue orphaned node turn");
        }
    }
}

/// Requeues turns whose lease the node never accepted (so it was never
/// persisted on the row): the lease expired, or the node disconnected first.
async fn requeue_unaccepted_turns(pool: &PgPool, orphaned: &[OrphanedNodeTurn]) {
    for item in orphaned.iter().filter(|o| !o.accepted) {
        if let Ok(turn_uuid) = Uuid::parse_str(&item.turn_id)
            && let Err(err) = qsched::requeue_node_turn(
                pool,
                turn_uuid,
                qsched::NodeTurnRequeue::Unaccepted {
                    node_id: &item.node_id,
                    lease_id: &item.lease_id,
                },
            )
            .await
        {
            tracing::error!(turn = %turn_uuid, %err, "requeue unaccepted node turn");
        }
    }
}

/// Requeues running turns persisted as leased to this node that it did not
/// report on (re)connect and nobody holds in memory: the node is not running
/// them anymore, so there is no point waiting for their claim to lapse.
async fn requeue_unreported_node_turns(pool: &PgPool, session: &NodeSession, keep: &[String]) {
    let keep: Vec<Uuid> = keep
        .iter()
        .filter_map(|t| Uuid::parse_str(t).ok())
        .collect();
    match qsched::requeue_unreported_node_turns(pool, &session.node_id, session.workspace_id, &keep)
        .await
    {
        Ok(requeued) if requeued > 0 => tracing::warn!(
            node_id = %session.node_id,
            requeued,
            "runner node reconnected without turns it had accepted; requeued them"
        ),
        Ok(_) => {}
        Err(err) => {
            tracing::error!(node_id = %session.node_id, %err, "requeue unreported node turns")
        }
    }
}

async fn persist_lease_rejection(
    pool: &PgPool,
    rejected: &vesper_realtime::node_lease::RejectedNodeTurn,
) {
    let turn_uuid = Uuid::parse_str(&rejected.turn_id).ok();
    let run_uuid = Uuid::parse_str(&rejected.run_id).ok();

    if rejected.retryable {
        if let Some(tid) = turn_uuid
            && let Err(err) =
                qsched::requeue_node_turn(pool, tid, qsched::NodeTurnRequeue::Rejected).await
        {
            tracing::error!(turn = %tid, %err, "requeue rejected node turn");
        }
        // Keep the run's assigned node: it still holds the run's checkout
        // and harness session, and the scheduler fails the run over when
        // that node can't take it, with the cold handoff that needs.
        return;
    }

    if let Some(tid) = turn_uuid {
        let _ = qrunner::finish_turn(pool, tid, Some(1), None, &json!({})).await;
    }
    if let Some(rid) = run_uuid {
        if let Ok(Some(chat)) = qruns::chat_session_of_run(pool, rid).await {
            let _ = qruns::set_run_state(pool, rid, "waiting", Some("human_reply"), None).await;
            let _ = qchat::set_chat_run_state(pool, chat.id, Some(rid), "failed").await;
            if let Some(parent_id) = chat.parent_chat_id {
                let _ = qchat::bump_chat_revision(pool, parent_id).await;
            }
            let _ =
                append_chat_system_message(pool, chat.id, rid, turn_uuid, &rejected.reason).await;
            let _ = qruns::add_run_event(
                pool,
                rid,
                "lifecycle",
                &json!({"state": "failed", "reason": rejected.reason}),
            )
            .await;
        } else {
            let _ = qruns::set_run_state(pool, rid, "failed", None, Some(&rejected.reason)).await;
        }
    }
}

async fn append_chat_system_message(
    pool: &PgPool,
    chat_id: Uuid,
    run_id: Uuid,
    turn_id: Option<Uuid>,
    body: &str,
) -> Option<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id, run_turn_id) \
         SELECT $1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), \
                'system', $2, $3, $4 \
         RETURNING id",
    )
    .bind(chat_id)
    .bind(body)
    .bind(run_id)
    .bind(turn_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

async fn try_restart_gone_chat_session(
    pool: &PgPool,
    runs: &vesper_runner::runs::Service,
    workspace_id: Uuid,
    run_id: Uuid,
    turn_id: Uuid,
    exit_code: Option<i32>,
    usage_json: &serde_json::Value,
) -> bool {
    let Ok(mut tx) = pool.begin().await else {
        return false;
    };
    let Ok(Some(chat_row)) = qchat::chat_session_for_run(&mut *tx, Some(run_id)).await else {
        return false;
    };
    let Ok(Some(locked_chat)) = qchat::lock_chat_session(&mut *tx, chat_row.id, workspace_id).await
    else {
        return false;
    };
    let Ok(Some(locked_run)) = qruns::lock_run(&mut *tx, run_id).await else {
        return false;
    };
    if locked_run.state != "running" {
        return false;
    }
    let Ok(Some(turn_row)) = qrunner::get_turn(&mut *tx, turn_id).await else {
        return false;
    };
    let restarted = match runs
        .restart_chat_segment(&mut tx, locked_chat, &locked_run, &turn_row)
        .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(run = %run_id, %err, "restart chat segment on session_gone");
            return false;
        }
    };
    if !restarted {
        return false;
    }
    if qrunner::finish_turn(&mut *tx, turn_id, exit_code, None, usage_json)
        .await
        .is_err()
    {
        return false;
    }
    tx.commit().await.is_ok()
}

/// Logs a failed best-effort write of a turn's settlement.
fn log_write<T, E: std::fmt::Display>(what: &str, run: Uuid, res: Result<T, E>) {
    if let Err(err) = res {
        tracing::error!(run = %run, %err, "{what}");
    }
}

/// Settles a `TurnComplete` from a node: validates it against the lease,
/// persists it, and only then drops the lease. Returns whether the node may
/// drop its copy of the completion (persisted, already settled, or not
/// applicable); `false` means "resend it" (persisting failed, or another
/// delivery of it is being settled right now).
async fn settle_node_turn_complete(
    state: &AppState,
    session: &NodeSession,
    input: CompleteNodeTurnInput,
    refreshed_logins: &[RefreshedLogin],
) -> bool {
    let node_id = session.node_id.as_str();
    let mut begun = state.node_leases.begin_turn_complete(input.clone());
    if matches!(begun, Err(NodeLeaseError::UnknownTurn(_))) {
        // After a control-plane restart the completion can arrive before any
        // heartbeat re-adopted its lease: re-adopt it now if the database
        // confirms it.
        let lease = RunningLease {
            turn_id: input.turn_id.clone(),
            lease_id: input.lease_id.clone(),
        };
        if let Ok((adopt, _)) =
            verify_reported_leases(&state.pool, session, std::slice::from_ref(&lease)).await
            && !adopt.is_empty()
            && state.node_leases.adopt_leases(node_id, adopt).is_empty()
        {
            begun = state.node_leases.begin_turn_complete(input.clone());
        }
    }
    let settled = match begun {
        Ok(settled) => settled,
        Err(NodeLeaseError::SettlementInProgress(_)) => return false,
        Err(err) => {
            // Already settled, superseded, or not this node's: nothing to
            // persist, and nothing the node should keep resending.
            tracing::warn!(node_id = %node_id, turn_id = %input.turn_id, %err, "turn_complete ignored");
            return true;
        }
    };
    // Only once the lease proved the turn is this node's. Saved before the
    // settlement so a resend after a failed write saves it again (a no-op
    // once saved).
    save_refreshed_logins(state, session, Some(&settled.turn_id), refreshed_logins).await;
    if let Err(err) = persist_turn_completion(
        &state.pool,
        &state.runs,
        &state.blobs,
        Some(state.services.photos.clone()),
        &settled,
    )
    .await
    {
        tracing::error!(
            node_id = %node_id,
            turn_id = %settled.turn_id,
            %err,
            "persist turn completion; keeping the lease for the node to resend"
        );
        state
            .node_leases
            .abort_turn_complete(&settled.turn_id, &settled.lease_id);
        return false;
    }
    state
        .node_leases
        .finish_turn_complete(Some(&state.hub), &settled);
    if let Err(err) =
        vesper_runner::store::node_scheduler::release_node_turn_slot(&state.pool, node_id).await
    {
        tracing::warn!(node_id = %node_id, %err, "release settled turn slot");
    }
    // What the turn drafted on designs becomes the person's to see now (the
    // legacy runner's finish_chat_turn). Best effort: opening the design
    // publishes what this misses.
    if settled.chat_id.is_some()
        && let Ok(tid) = Uuid::parse_str(&settled.turn_id)
        && let Err(err) = crate::chat_ports::designs_service(state)
            .publish_settled(None, Some(tid))
            .await
    {
        tracing::warn!(turn = %tid, %err, "publish design drafts");
    }
    true
}

/// Saves the plan logins a zero-DB node's VMs rotated, during a turn or
/// between turns, so the next turn isn't handed a spent refresh token. A node
/// only ever writes its own workspace's logins, and only a valid refresh of
/// the stored one (`save_refreshed_login`): the login was read from a VM an
/// agent could write to. Failures are logged; the turn still settles.
/// Returns what became of each login, in order, for a
/// [`ServerFrame::RefreshedLoginsAck`].
async fn save_refreshed_logins(
    state: &AppState,
    session: &NodeSession,
    turn_id: Option<&str>,
    logins: &[RefreshedLogin],
) -> Vec<RefreshedLoginOutcome> {
    let mut outcomes = Vec::with_capacity(logins.len());
    for login in logins {
        let outcome = |status, reason: Option<&str>| RefreshedLoginOutcome {
            harness: login.harness.clone(),
            scope: login.scope.clone(),
            status,
            reason: reason.map(str::to_owned),
        };
        let scope_ws = vesper_runner::engine::prepare::parse_codex_auth_scope(&login.scope)
            .ok()
            .map(|(ws, _)| ws);
        if scope_ws != Some(session.workspace_id) {
            tracing::warn!(
                node_id = %session.node_id,
                ?turn_id,
                harness = %login.harness,
                "dropping a refreshed login for another workspace"
            );
            outcomes.push(outcome(
                RefreshedLoginStatus::Refused,
                Some("not this node's workspace"),
            ));
            continue;
        }
        let saved = vesper_runner::chatmodels::save_refreshed_login(
            &state.services.secrets,
            session.workspace_id,
            &login.harness,
            &login.login,
        )
        .await;
        outcomes.push(match saved {
            Ok(None) => outcome(RefreshedLoginStatus::Saved, None),
            Ok(Some(RefreshRefusal::Stale)) => outcome(RefreshedLoginStatus::Stale, None),
            Ok(Some(RefreshRefusal::Mismatch(reason))) => {
                outcome(RefreshedLoginStatus::Refused, Some(reason))
            }
            // Signed out (or secrets off) since: nothing left to refresh.
            Err(AppError::NotFound | AppError::NoSecretsKey(_)) => {
                outcome(RefreshedLoginStatus::Refused, Some("no stored login"))
            }
            Err(err) => {
                tracing::warn!(
                    node_id = %session.node_id,
                    ?turn_id,
                    harness = %login.harness,
                    %err,
                    "save refreshed login"
                );
                outcome(RefreshedLoginStatus::Failed, None)
            }
        });
    }
    outcomes
}

/// Persists a settled node turn. The run and turn come from the server's
/// lease; the turn must belong to the run, in the lease's workspace. Returns
/// `Err` only when the turn's own settlement could not be written (the turn
/// would run again), so the caller keeps the lease for the node to resend; a
/// turn that was already settled is `Ok`. Every other failed write is logged.
async fn persist_turn_completion(
    pool: &PgPool,
    runs: &vesper_runner::runs::Service,
    blobs: &vesper_core::blob::Store,
    photos: Option<std::sync::Arc<vesper_knowledge::photos::Service>>,
    settled: &CompletedNodeTurn,
) -> sqlx::Result<()> {
    let (Ok(tid), Ok(rid)) = (
        Uuid::parse_str(&settled.turn_id),
        Uuid::parse_str(&settled.run_id),
    ) else {
        tracing::warn!(
            turn_id = %settled.turn_id,
            run_id = %settled.run_id,
            "node turn lease without a valid turn or run; nothing to settle"
        );
        return Ok(());
    };
    let turn_row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT t.status, t.leased_node_id FROM run_turns t JOIN runs r ON r.id = t.run_id \
         WHERE t.id = $1 AND t.run_id = $2 AND r.workspace_id = $3",
    )
    .bind(tid)
    .bind(rid)
    .bind(settled.workspace_id)
    .fetch_optional(pool)
    .await?;
    let turn_status = match &turn_row {
        Some((status, leased)) if leased.as_deref().is_some_and(|n| n != settled.node_id) => {
            tracing::warn!(turn = %tid, %status, node = %settled.node_id, "node turn is leased to another node; ignoring its completion");
            return Ok(());
        }
        Some((status, _)) => Some(status.as_str()),
        None => None,
    };
    match turn_status {
        None => {
            tracing::warn!(turn = %tid, run = %rid, "settled node turn not found in its run; ignoring");
            return Ok(());
        }
        Some("running") => {}
        // Requeued (the node was gone past its lease): the turn runs again,
        // so a late completion or a stop's exit from the stale node must not
        // settle it.
        Some("pending") => {
            tracing::info!(turn = %tid, node = %settled.node_id, "node turn was requeued; ignoring the stale completion");
            return Ok(());
        }
        Some(status) => {
            tracing::info!(turn = %tid, %status, "node turn already settled; ignoring the resend");
            return Ok(());
        }
    }
    // Claim the settlement atomically: the check above is a plain read, and
    // the expiry sweep (`requeue_interrupted`) could flip the turn back to
    // pending before `finish_turn` marks it done, so it would both settle
    // and run again. Pushing the execution deadline out under the same
    // conditions keeps the sweep off the turn while it settles; no row means
    // it changed in between.
    let claimed = sqlx::query(
        "UPDATE run_turns \
         SET execution_expires_at = greatest(coalesce(execution_expires_at, now()), now() + interval '10 minutes') \
         WHERE id = $1 AND status = 'running' \
           AND (leased_node_id IS NULL OR leased_node_id = $2)",
    )
    .bind(tid)
    .bind(&settled.node_id)
    .execute(pool)
    .await?
    .rows_affected();
    if claimed == 0 {
        tracing::info!(turn = %tid, node = %settled.node_id, "node turn changed before it settled; ignoring the completion");
        return Ok(());
    }
    let turn_uuid = Some(tid);

    let usage_json = serde_json::to_value(&settled.usage).unwrap_or_else(|_| json!({}));
    let exit_code = settled
        .exit_code
        .or_else(|| Some(if settled.error.is_some() { 1 } else { 0 }));
    let failed = settled
        .error
        .as_deref()
        .is_some_and(|e| !e.trim().is_empty())
        || settled.exit_code.is_some_and(|code| code != 0);

    // Subagents only run beside their parent turn: the node kills its
    // running ones as the turn settles, and what is still queued or running
    // here ends with it (the legacy runner's subagent worker stop).
    log_write(
        "end subagent jobs at turn end",
        rid,
        qsub::end_subagent_jobs_for_finished_turn(pool, rid, "parent turn ended").await,
    );
    // A live tool approval card is held open by the turn's hook; once the
    // turn is over nothing can act on it (a server restart mid-wait leaves
    // one pending), so it must not linger as a card the person can approve.
    log_write(
        "expire live tool approvals at turn end",
        rid,
        qruns::expire_live_tool_approvals(pool, rid).await,
    );
    // The turn's final context size, before the chat settles (its rollover
    // check reads it). A turn that never reached a request (a rejected
    // resume, an early crash) keeps the last known size.
    if settled.usage.context_tokens > 0
        && let Err(err) =
            qrunner::set_run_context_tokens(pool, rid, settled.usage.context_tokens).await
    {
        tracing::warn!(run = %rid, %err, "record node turn context size");
    }

    let run = qruns::get_run(pool, rid, settled.workspace_id).await?;
    let chat = qruns::chat_session_of_run(pool, rid).await?;

    // If a resumed chat turn failed because the harness CLI lost the session
    // (e.g. `conversation "<id>" not found`), transparently restart the chat
    // segment on a fresh run carrying conversation history, just like the
    // legacy runner.
    let had_prior_session = run
        .as_ref()
        .and_then(|r| r.harness_session_id.as_deref())
        .is_some_and(|s| !s.trim().is_empty());
    let is_session_gone = failed
        && had_prior_session
        && (settled.error.as_deref().is_some_and(session_gone)
            || session_gone(&settled.final_text));
    if is_session_gone
        && chat.is_some()
        && try_restart_gone_chat_session(
            pool,
            runs,
            settled.workspace_id,
            rid,
            tid,
            exit_code,
            &usage_json,
        )
        .await
    {
        return Ok(());
    }

    // A chat turn settles through the legacy runner's own transaction, so
    // relays, follow-ups, steers, remediation and image follow-up turns,
    // coordinator children, asides and Eval Lab segments behave as before.
    if chat.is_some() {
        if let Some(sid) = settled.session_id.as_deref().filter(|s| !s.is_empty()) {
            log_write(
                "store run session",
                rid,
                qrunner::set_run_session(pool, rid, Some(sid)).await,
            );
        }
        let checkpoint_push_failed = run
            .as_ref()
            .and_then(|r| r.checkpoint_error.as_deref())
            .is_some_and(|e| !e.trim().is_empty());
        if !checkpoint_push_failed
            && let Some(branch) = settled
                .checkpoint_branch
                .as_deref()
                .filter(|s| !s.is_empty())
        {
            log_write(
                "store run checkpoint",
                rid,
                qrunner::set_run_checkpoint(pool, Some(branch), rid).await,
            );
            if let Some(chat_row) = chat.as_ref()
                && let Ok(repos) = qrepo::chat_repositories(pool, chat_row.id).await
                && let Some(primary) = repos.first()
            {
                log_write(
                    "store chat repository checkpoint",
                    rid,
                    qrepo::set_repository_checkpoint(
                        pool,
                        chat_row.id,
                        &primary.repo_url,
                        Some(branch),
                    )
                    .await,
                );
            }
        }
        let error = if failed {
            Some(
                settled
                    .error
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        format!(
                            "The chat turn stopped (exit {}). Send another message to retry.",
                            exit_code.unwrap_or(1)
                        )
                    }),
            )
        } else {
            None
        };
        // A harness that wrote its reply and then exited non-zero keeps the
        // reply; the failure shows as a notice after it.
        let reply_survived = error.is_some() && !settled.final_text.trim().is_empty();
        let skill_usage = crate::runs_seams::SkillUsageAdapter::new(pool.clone());
        // Complete public visuals before storage so replay, previews and
        // every client see the same result. No network under a DB lock.
        let mut final_text = vesper_knowledge::composition::without_snapshots(&settled.final_text);
        if !failed
            && let Some(chat) = chat.as_ref()
            && !chat.hidden
            && run.as_ref().is_some_and(|r| r.state == "running")
            && let Ok(Some(turn)) = vesper_knowledge::composition::VisualTurn::load(
                pool,
                settled.workspace_id,
                chat.id,
                tid,
            )
            .await
            && let Some(rich) = turn
                .enrich(
                    pool,
                    photos
                        .as_deref()
                        .map(|service| (service, settled.workspace_id)),
                    &final_text,
                )
                .await
        {
            final_text = rich;
        }
        let settle = vesper_runner::engine::chat::settle_node_chat_turn(
            pool,
            runs.clone(),
            vesper_runner::engine::chat::NodeChatTurn {
                run_id: rid,
                workspace_id: settled.workspace_id,
                turn_id: tid,
                final_text,
                error: if reply_survived { None } else { error.clone() },
                exit_code: if reply_survived {
                    0
                } else {
                    exit_code.unwrap_or(0)
                },
                input_tokens: settled.usage.input_tokens,
                output_tokens: settled.usage.output_tokens,
                cached_tokens: settled.usage.cache_read_tokens,
                context_tokens: settled.usage.context_tokens,
                cost_usd: settled.usage.cost_usd,
                log_key: None,
            },
            vesper_runner::engine::chat::NodeSettleDeps {
                images: Some(vesper_runner::engine::chat::NodeImageStore {
                    blobs,
                    bucket: CHAT_ATTACHMENT_BUCKET,
                }),
                skill_usage: Some(&skill_usage),
            },
        )
        .await;
        match settle {
            Ok(_) => {
                if let Some(reason) = error {
                    if reply_survived && let Some(chat_row) = &chat {
                        let _ =
                            append_chat_system_message(pool, chat_row.id, rid, turn_uuid, &reason)
                                .await;
                    }
                    // Like the legacy runner's `end`, leave a visible trace.
                    log_write(
                        "store turn failure event",
                        rid,
                        qruns::add_run_event(
                            pool,
                            rid,
                            "lifecycle",
                            &json!({"state": "failed", "reason": reason}),
                        )
                        .await,
                    );
                }
                return Ok(());
            }
            Err(err) => {
                tracing::error!(run = %rid, turn = %tid, %err, "settle node chat turn; saving the reply directly");
            }
        }
    }

    // The turn's own settlement: if this fails the turn would run again, so
    // the caller keeps the lease and the node resends.
    qrunner::finish_turn(pool, tid, exit_code, None, &usage_json).await?;
    // A failed turn's generate_image requests never run (legacy
    // `settle_chat_turn`). Failed before any message is written: the control
    // plane's chat image worker only takes a turn's queued jobs once its
    // reply or notice exists.
    let mut dropped_images = Vec::new();
    if failed {
        match qimages::fail_queued_chat_image_jobs(
            pool,
            "the reply failed before the image could be made",
            rid,
            tid,
        )
        .await
        {
            Ok(jobs) => dropped_images = jobs,
            Err(err) => tracing::error!(run = %rid, %err, "fail queued chat image jobs"),
        }
    }

    // A workflow image step's staged pictures become the step's images; any
    // other turn's staged slots are deleted. Why the step failed ends the run
    // `failed` below, as the legacy runner's `finish_workflow_image_step` did.
    let image_failure = match &run {
        Some(run_row) if chat.is_none() => {
            vesper_runner::engine::workflow_images::settle_node_workflow_images(
                pool,
                vesper_runner::engine::chat::NodeImageStore {
                    blobs,
                    bucket: CHAT_ATTACHMENT_BUCKET,
                },
                vesper_runner::engine::workflow_images::NodeWorkflowTurn {
                    run: run_row,
                    turn_id: tid,
                    failed,
                    final_text: &settled.final_text,
                    error: settled.error.as_deref().unwrap_or_default(),
                },
            )
            .await
        }
        _ => None,
    };
    let failed = failed || image_failure.is_some();

    if let Some(sid) = settled.session_id.as_deref().filter(|s| !s.is_empty()) {
        log_write(
            "store run session",
            rid,
            qrunner::set_run_session(pool, rid, Some(sid)).await,
        );
    }
    let checkpoint_push_failed = run
        .as_ref()
        .and_then(|r| r.checkpoint_error.as_deref())
        .is_some_and(|e| !e.trim().is_empty());
    if !checkpoint_push_failed
        && let Some(branch) = settled
            .checkpoint_branch
            .as_deref()
            .filter(|s| !s.is_empty())
    {
        log_write(
            "store run checkpoint",
            rid,
            qrunner::set_run_checkpoint(pool, Some(branch), rid).await,
        );
    }

    let cost_micros = (settled.usage.cost_usd * 1_000_000.0) as i64;
    log_write(
        "add run usage",
        rid,
        qruns::add_run_usage(
            pool,
            &qruns::AddRunUsageParams {
                id: rid,
                tool_calls: 0,
                input_tokens: settled.usage.input_tokens,
                output_tokens: settled.usage.output_tokens,
                cost_usd_micros: cost_micros.max(0),
                cost_source: (cost_micros > 0).then(|| "harness".to_owned()),
            },
        )
        .await,
    );

    let mut saved_msg_id: Option<Uuid> = None;
    if !settled.final_text.trim().is_empty()
        && let Some(chat_row) = &chat
    {
        // Always persist non-empty assistant output even if the harness exited
        // non-zero (e.g. exit 1 after emitting its final reply), so the reply
        // is never silently dropped.
        match sqlx::query_scalar(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, harness, model, run_id, run_turn_id) \
             SELECT $1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), \
                    'assistant', $2, $3, $4, $5, $6 \
             WHERE NOT EXISTS ( \
                 SELECT 1 FROM chat_messages \
                 WHERE session_id = $1 AND role = 'assistant' AND run_turn_id IS NOT DISTINCT FROM $6 \
                   AND $6 IS NOT NULL \
             ) \
             RETURNING id",
        )
        .bind(chat_row.id)
        .bind(&settled.final_text)
        .bind(&chat_row.harness)
        .bind(&chat_row.model)
        .bind(rid)
        .bind(turn_uuid)
        .fetch_optional(pool)
        .await
        {
            Ok(id) => saved_msg_id = id,
            Err(err) => tracing::error!(run = %rid, %err, "store node turn reply"),
        }
        if saved_msg_id.is_some() {
            log_write(
                "link push requests to reply",
                rid,
                qcr::link_push_requests_to_message(pool, saved_msg_id, Some(rid), turn_uuid).await,
            );
        }
    }

    if failed {
        let outcome = image_failure
            .or_else(|| {
                settled
                    .error
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                format!(
                    "The chat turn stopped (exit {}). Send another message to retry.",
                    settled.exit_code.unwrap_or(1)
                )
            });
        // Like the legacy runner's `end`, leave a visible trace of the failure.
        log_write(
            "store turn failure event",
            rid,
            qruns::add_run_event(
                pool,
                rid,
                "lifecycle",
                &json!({"state": "failed", "reason": outcome}),
            )
            .await,
        );
        if let Some(chat_row) = &chat {
            let sys_id =
                append_chat_system_message(pool, chat_row.id, rid, turn_uuid, &outcome).await;
            if saved_msg_id.is_none() && sys_id.is_some() {
                log_write(
                    "link push requests to notice",
                    rid,
                    qcr::link_push_requests_to_message(pool, sys_id, Some(rid), turn_uuid).await,
                );
            }
            for job in &dropped_images {
                let body = image_failure_message(
                    IMAGE_FAIL_ERROR,
                    job.error.as_deref().unwrap_or("error"),
                );
                let _ = append_chat_system_message(pool, chat_row.id, rid, turn_uuid, &body).await;
            }
            // Leave the chat run in `waiting` (matching legacy `idle_chat`) so
            // the next message can continue the chat instead of hitting 409
            // "the chat run is not ready for a message".
            log_write(
                "set chat run waiting",
                rid,
                qruns::set_run_state(pool, rid, "waiting", Some("human_reply"), None).await,
            );
            log_write(
                "set chat run state",
                rid,
                qchat::set_chat_run_state(pool, chat_row.id, Some(rid), "failed").await,
            );
            if let Some(parent_id) = chat_row.parent_chat_id {
                log_write(
                    "bump parent chat revision",
                    rid,
                    qchat::bump_chat_revision(pool, parent_id).await,
                );
            }
            if let Some(run_row) = &run {
                match pool.acquire().await {
                    Ok(mut conn) => log_write(
                        "recompute agent status",
                        rid,
                        vesper_runner::runs::recompute_agent_status(&mut conn, run_row.agent_id)
                            .await,
                    ),
                    Err(err) => tracing::error!(run = %rid, %err, "recompute agent status"),
                }
            }
        } else {
            log_write(
                "set run failed",
                rid,
                qruns::set_run_state(pool, rid, "failed", None, Some(&outcome)).await,
            );
        }
        return Ok(());
    }

    let has_more_turns = match qrunner::has_pending_turn(pool, rid).await {
        Ok(more) => more,
        Err(err) => {
            tracing::error!(run = %rid, %err, "check pending turns");
            false
        }
    };
    if has_more_turns {
        log_write(
            "set run running",
            rid,
            qruns::set_run_state(pool, rid, "running", None, None).await,
        );
    } else if let Some(chat_row) = &chat {
        log_write(
            "set chat run waiting",
            rid,
            qruns::set_run_state(pool, rid, "waiting", Some("human_reply"), None).await,
        );
        log_write(
            "set chat run idle",
            rid,
            qchat::set_chat_run_state(pool, chat_row.id, Some(rid), "idle").await,
        );
        if let Some(parent_id) = chat_row.parent_chat_id {
            log_write(
                "bump parent chat revision",
                rid,
                qchat::bump_chat_revision(pool, parent_id).await,
            );
        }
    } else {
        let outcome =
            (!settled.final_text.trim().is_empty()).then_some(settled.final_text.as_str());
        log_write(
            "set run completed",
            rid,
            qruns::set_run_state(pool, rid, "completed", None, outcome).await,
        );
    }
    Ok(())
}

async fn send_server_frame(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    frame: &ServerFrame,
) -> Result<(), axum::Error> {
    let raw = match serde_json::to_string(frame) {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(%err, "serialize runner node ServerFrame");
            return Ok(());
        }
    };
    ws_tx.send(Message::Text(raw.into())).await
}

async fn close_ws(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    code: u16,
    reason: &'static str,
) -> Result<(), axum::Error> {
    ws_tx
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await
}

#[cfg(test)]
mod queue_wait_tests {
    use super::*;

    #[test]
    fn turn_timing_gains_queue_wait_and_a_total() {
        let mut payload = json!({"state": "turn_timing", "node_total_ms": 3000, "setup_ms": 900});
        add_control_plane_timing(&mut payload, 8300, None);
        assert_eq!(payload["queue_wait_ms"], 8300);
        assert_eq!(payload["total_ms"], 11_300);
        assert_eq!(payload["setup_ms"], 900, "the node's stages are kept");
    }

    /// The dispatcher's claim-to-send time is part of the send-to-end time.
    #[test]
    fn turn_timing_gains_dispatch_time_in_its_total() {
        let mut payload = json!({"state": "turn_timing", "node_total_ms": 3000});
        add_control_plane_timing(&mut payload, 8300, Some(450));
        assert_eq!(payload["dispatch_ms"], 450);
        assert_eq!(payload["total_ms"], 11_750);
    }

    #[test]
    fn a_timing_without_a_node_total_still_gets_queue_wait() {
        let mut payload = json!({"state": "turn_timing"});
        add_control_plane_timing(&mut payload, 50, None);
        assert_eq!(payload["queue_wait_ms"], 50);
        assert!(payload.get("total_ms").is_none());
        assert!(payload.get("dispatch_ms").is_none());
    }

    #[test]
    fn other_events_are_left_alone() {
        let mut payload = json!({"state": "workspace_ready", "node_total_ms": 1});
        let before = payload.clone();
        add_control_plane_timing(&mut payload, 50, Some(5));
        assert_eq!(payload, before);
        let mut not_an_object = json!("turn_timing");
        add_control_plane_timing(&mut not_an_object, 50, Some(5));
        assert_eq!(not_an_object, json!("turn_timing"));
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use axum::http::Request;
    use tokio::net::TcpListener;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMsg;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_db::testdb::{self, TestDb};
    use vesper_node_proto::{
        NODE_FEATURE_REFRESHED_LOGINS, NODE_FEATURE_REFRESHED_LOGINS_ACK, RunnerTurnEvent,
        RunnerTurnUsage,
    };
    use vesper_node_proto::{
        NodeDiskStats, NodePowerState, PreparedTurnSpec, RUNNER_NODE_PROTOCOL_VERSION,
        TurnEventItem,
    };
    use vesper_realtime::companion::mint_device_token;
    use vesper_realtime::hub::Hub;
    use vesper_runner::agents::store::{CreateAgentParams, create_agent};

    use super::*;

    struct TestApp {
        db: TestDb,
        state: AppState,
        app: Router,
        user: User,
        _blob_dir: tempfile::TempDir,
    }

    async fn setup_test_app(anonymous_api: bool) -> Option<TestApp> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(
            &db.pool,
            &vesper_db::seed::Options::default(),
            vesper_core::auth::hash_password,
        )
        .await
        .unwrap();
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .unwrap()
            .unwrap();
        let blob_dir = tempfile::tempdir().unwrap();
        let blobs = Arc::new(blob::Store::with_dir(
            blob_dir.path(),
            vec!["artifacts".into(), "run-logs".into()],
        ));
        blobs.ensure_buckets().await.unwrap();

        let mut state = AppState::new(db.pool.clone(), Hub::new(), blobs, "0.2.0-test")
            .with_urls("http://127.0.0.1:8000", "http://127.0.0.1:8000");
        state.anonymous_api = anonymous_api;
        state.companion_enabled = true;
        // The playground proxy route the reverse-tunnel case drives lives in
        // `vesper-http-dev`.
        let app = vesper_http_base::assemble(
            state.clone(),
            crate::router().merge(vesper_http_dev::routes::dev_workbench::router()),
            Vec::new(),
        );
        Some(TestApp {
            db,
            state,
            app,
            user,
            _blob_dir: blob_dir,
        })
    }

    async fn read_ws_frame(
        stream: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> ServerFrame {
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(3), stream.next())
                .await
                .expect("timed out waiting for ws frame")
                .expect("ws stream ended")
                .expect("ws error");
            if let WsMsg::Text(t) = msg {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    #[test]
    fn public_ws_url_converts_http_and_https_cleanly() {
        assert_eq!(
            public_ws_url("http://localhost:8000/"),
            "ws://localhost:8000/api/v1/runner-nodes/ws"
        );
        assert_eq!(
            public_ws_url("https://vesper.tailnet.ts.net"),
            "wss://vesper.tailnet.ts.net/api/v1/runner-nodes/ws"
        );
    }

    #[tokio::test]
    async fn owner_auth_modes_enroll_ws_connect_patch_drain_and_revoke() {
        let Some(env) = setup_test_app(false).await else {
            return;
        };

        // 1. Unauthenticated owner calls are rejected with 401.
        let unauth_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enrollment-tokens")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"label":"Mac Mini"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

        // 2. Non-owner mobile companion vcd_ token is rejected with 403 Forbidden.
        let (_, ios_tok) = mint_device_token(&env.db.pool, env.user.id, "Liam iPhone", "ios")
            .await
            .unwrap();
        let ios_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enrollment-tokens")
                    .header(header::AUTHORIZATION, format!("Bearer {ios_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"label":"Blocked"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ios_resp.status(), StatusCode::FORBIDDEN);

        // 3. Owner vcd_ token (`macos-owner`) mints a one-time `vre_…` enrollment code.
        let (_, owner_tok) =
            mint_device_token(&env.db.pool, env.user.id, "Liam Mac", "macos-owner")
                .await
                .unwrap();
        let mint_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enrollment-tokens")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"label":"Studio Node","ttl_secs":600}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mint_resp.status(), StatusCode::CREATED);
        assert_eq!(mint_resp.headers()[header::CACHE_CONTROL], "no-store");
        let minted: MintEnrollmentTokenResponse =
            serde_json::from_slice(&to_bytes(mint_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        assert!(minted.enrollment_token.starts_with("vre_"));
        assert_eq!(minted.label, "Studio Node");

        // 4. Redeem `vre_…` via POST /api/v1/runner-nodes/enroll -> 201 Created + `vrn_…`.
        let enroll_body = json!({
            "enrollment_token": minted.enrollment_token,
            "node_id": "node-studio-1",
            "name": "Studio M2",
            "hostname": "studio.local",
            "os": "macos",
            "arch": "aarch64",
            "backends": ["claude-code", "codex"],
            "capabilities": ["apple_hv"],
            "slot_limit": 4,
            "power_state": "ac",
            "ac_only": false
        });
        let enroll_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enroll")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(enroll_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(enroll_resp.status(), StatusCode::CREATED);
        let enrolled: EnrollNodeResponse =
            serde_json::from_slice(&to_bytes(enroll_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(enrolled.node_id, "node-studio-1");
        assert!(enrolled.node_token.starts_with("vrn_"));
        assert_eq!(
            enrolled.ws_url,
            "ws://127.0.0.1:8000/api/v1/runner-nodes/ws"
        );

        // Replaying spent `vre_…` fails with 401.
        let replay_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enroll")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(enroll_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay_resp.status(), StatusCode::UNAUTHORIZED);

        let label_body = r#"{"labels":["Always-On","cloud"]}"#;
        let forged = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/api/v1/runner-nodes/node-studio-1")
                    .header(
                        header::AUTHORIZATION,
                        format!("Bearer {}", enrolled.node_token),
                    )
                    .body(Body::from(label_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(forged.status(), StatusCode::FORBIDDEN);
        for (method, path, body) in [
            (
                Method::PATCH,
                "/api/v1/runner-nodes/node-studio-1",
                label_body,
            ),
            (
                Method::PUT,
                "/api/v1/runner-nodes",
                r#"{"workload":"wisp","placement":{"mode":"require","targets":["label:always-on"]}}"#,
            ),
        ] {
            let response = env
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        // 5. Boot real TCP listener to exercise WebSocket `/api/v1/runner-nodes/connect` alias,
        // turn events, turn settlement, PATCH drain push, and DELETE revocation.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let app_for_server = env.app.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app_for_server).await;
        });

        let mut ws_req = format!("ws://{addr}/api/v1/runner-nodes/connect")
            .into_client_request()
            .unwrap();
        ws_req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {}", enrolled.node_token).parse().unwrap(),
        );
        let (mut ws, _) = connect_async(ws_req).await.unwrap();

        let hello = ClientFrame::NodeHello {
            protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
            node_id: "node-studio-1".into(),
            name: "Studio M2".into(),
            hostname: "studio.local".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["claude-code".into()],
            capabilities: vec!["apple_hv".into()],
            slot_limit: 4,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            tailscale_addrs: vec!["100.64.0.2".into()],
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0.2.0".into(),
            pinned_chat_id: None,
            running_leases: vec![],
            fresh_boot: false,
        };
        ws.send(WsMsg::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::Welcome { ref node_id, .. } if node_id == "node-studio-1"
        ));

        // Create a managed run + running turn, assign via `node_leases`, and settle via `TurnComplete`.
        let agent = create_agent(
            &env.db.pool,
            &CreateAgentParams {
                workspace_id: env.user.workspace_id,
                name: "MeshWorker".into(),
                handle: "mesh-worker".into(),
                color_index: 1,
                role: "Worker".into(),
                specialty: "Mesh".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .unwrap();
        let run = qruns::create_run(
            &env.db.pool,
            &qruns::CreateRunParams {
                workspace_id: env.user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "claude-sonnet-4-6".into(),
                purpose: "workflow".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let turn_id: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 1, 'start', 'Solve ticket', 'running') RETURNING id",
        )
        .bind(run.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();

        let lease_id = env
            .state
            .node_leases
            .assign_turn(
                "node-studio-1",
                PreparedTurnSpec {
                    turn_id: turn_id.to_string(),
                    run_id: run.id.to_string(),
                    workspace_id: env.user.workspace_id.to_string(),
                    seq: 1,
                    backend: "claude-code".into(),
                    prompt: "Solve ticket".into(),
                    ..PreparedTurnSpec::default()
                },
                45,
            )
            .await
            .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::AssignTurn { .. }
        ));
        // Accepting the lease records it on the turn row, so a reconnect
        // can re-adopt it.
        ws.send(WsMsg::Text(
            serde_json::to_string(&ClientFrame::LeaseAccept {
                turn_id: turn_id.to_string(),
                run_id: run.id.to_string(),
                lease_id: lease_id.clone(),
                workspace_host_path: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (node, lease): (Option<String>, Option<String>) = sqlx::query_as(
                    "SELECT leased_node_id, node_lease_id FROM run_turns WHERE id = $1",
                )
                .bind(turn_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
                if node.as_deref() == Some("node-studio-1") {
                    assert_eq!(lease.as_deref(), Some(lease_id.as_str()));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();

        // Browser session cookie lists nodes -> sees `connected: true` and `live_active_slots: 1`.
        let browser_tok = crate::session::new_session(&env.db.pool).await.unwrap();
        let list_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/runner-nodes")
                    .header(header::COOKIE, format!("vesper_session={browser_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_resp.status(), StatusCode::OK);
        let list_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(list_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(list_json["defaults"]["wisp"]["mode"], "require");
        assert_eq!(
            list_json["nodes"][0]["user_labels"],
            json!(["always-on", "cloud"])
        );
        assert_eq!(list_json["nodes"][0]["connected"], true);
        assert_eq!(list_json["nodes"][0]["live_active_slots"], 1);

        // Send TurnEvents + TurnComplete over WS and verify DB settlement!
        let ev_frame = ClientFrame::TurnEvents {
            turn_id: turn_id.to_string(),
            lease_id: lease_id.clone(),
            batch_seq: 1,
            items: vec![
                TurnEventItem::new(
                    1,
                    RunnerTurnEvent::TextDelta {
                        delta: "Working...".into(),
                    },
                ),
                TurnEventItem::new(
                    2,
                    RunnerTurnEvent::RunEvent {
                        event_type: "tool_call".into(),
                        payload: json!({"id": "call-1", "tool": "Read", "input": {"path": "a"}}),
                    },
                ),
            ],
        };
        // Sent twice: a resent batch is acked again but stored once.
        for _ in 0..2 {
            ws.send(WsMsg::Text(
                serde_json::to_string(&ev_frame).unwrap().into(),
            ))
            .await
            .unwrap();
            assert_eq!(
                read_ws_frame(&mut ws).await,
                ServerFrame::TurnEventsAck {
                    turn_id: turn_id.to_string(),
                    batch_seq: 1,
                    accepted: true,
                }
            );
        }
        let stored: Vec<(String, serde_json::Value)> = sqlx::query_as(
            "SELECT type, payload FROM run_events WHERE run_id = $1 AND type = 'tool_call'",
        )
        .bind(run.id)
        .fetch_all(&env.db.pool)
        .await
        .unwrap();
        assert_eq!(
            stored.len(),
            1,
            "the turn's canonical events are stored once"
        );
        assert_eq!(stored[0].1["tool"], "Read");

        let done_frame = ClientFrame::TurnComplete {
            turn_id: turn_id.to_string(),
            run_id: run.id.to_string(),
            lease_id,
            session_id: Some("sess-mesh-1".into()),
            exit_code: Some(0),
            usage: RunnerTurnUsage {
                input_tokens: 250,
                output_tokens: 120,
                cost_usd: 0.01,
                ..RunnerTurnUsage::default()
            },
            final_text: "Ticket solved cleanly.".into(),
            checkpoint_branch: Some("vesper/cp/mesh-1".into()),
            error: None,
            refreshed_logins: Vec::new(),
        };
        ws.send(WsMsg::Text(
            serde_json::to_string(&done_frame).unwrap().into(),
        ))
        .await
        .unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let updated = qruns::get_run(&env.db.pool, run.id, env.user.workspace_id)
                    .await
                    .unwrap()
                    .unwrap();
                if updated.state == "completed" {
                    assert_eq!(updated.harness_session_id.as_deref(), Some("sess-mesh-1"));
                    assert_eq!(
                        updated.checkpoint_branch.as_deref(),
                        Some("vesper/cp/mesh-1")
                    );
                    assert_eq!(updated.input_tokens, 250);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();

        // PATCH /api/v1/runner-nodes/{id} updates DB state + pushes DrainNode to connected WS!
        let patch_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/api/v1/runner-nodes/node-studio-1")
                    .header(header::COOKIE, format!("vesper_session={browser_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"state":"cordoned","ac_only":true,"reason":"upgrading"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(patch_resp.status(), StatusCode::OK);
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::DrainNode {
                admin_state: NodeAdminState::Cordoned,
                ..
            }
        ));

        // DELETE /api/v1/runner-nodes/{id} revokes credential and disconnects node.
        let del_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/v1/runner-nodes/node-studio-1")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
        assert!(!env.state.node_leases.is_node_connected("node-studio-1"));

        server_task.abort();
        env.db.close().await;
    }

    #[tokio::test]
    async fn failed_turn_completion_records_a_lifecycle_event() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let agent = create_agent(
            &env.db.pool,
            &CreateAgentParams {
                workspace_id: env.user.workspace_id,
                name: "FailWorker".into(),
                handle: "fail-worker".into(),
                color_index: 1,
                role: "Worker".into(),
                specialty: "Mesh".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .unwrap();
        let run = qruns::create_run(
            &env.db.pool,
            &qruns::CreateRunParams {
                workspace_id: env.user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "claude-sonnet-4-6".into(),
                purpose: "workflow".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let turn_id: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 1, 'start', 'Set up', 'running') RETURNING id",
        )
        .bind(run.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();
        persist_turn_completion(
            &env.db.pool,
            &env.state.runs,
            &env.state.blobs,
            None,
            &CompletedNodeTurn {
                node_id: "node-1".into(),
                workspace_id: env.user.workspace_id,
                turn_id: turn_id.to_string(),
                run_id: run.id.to_string(),
                chat_id: None,
                lease_id: "lease-1".into(),
                session_id: None,
                exit_code: Some(1),
                usage: RunnerTurnUsage::default(),
                final_text: String::new(),
                checkpoint_branch: None,
                error: Some("repository setup exited 1".into()),
            },
        )
        .await
        .unwrap();
        let updated = qruns::get_run(&env.db.pool, run.id, env.user.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.state, "failed");
        let payload: serde_json::Value = sqlx::query_scalar(
            "SELECT payload FROM run_events WHERE run_id = $1 AND type = 'lifecycle'",
        )
        .bind(run.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();
        assert_eq!(
            payload,
            json!({"state": "failed", "reason": "repository setup exited 1"})
        );
        env.db.close().await;
    }

    #[tokio::test]
    async fn reverse_tunnel_http_proxy_battery_eviction_and_turn_job_settlement() {
        use vesper_node_proto::{TunnelClose, TunnelDataHeader};
        use vesper_realtime::node_tunnel::TunnelDataHeaderExt as _;

        let Some(env) = setup_test_app(true).await else {
            return;
        };

        // Mint enrollment token & enroll a laptop node with `ac_only: true`.
        let mint_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enrollment-tokens")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"label":"MacBook Pro"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mint_resp.status(), StatusCode::CREATED);
        assert_eq!(mint_resp.headers()[header::CACHE_CONTROL], "no-store");
        let minted: MintEnrollmentTokenResponse =
            serde_json::from_slice(&to_bytes(mint_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();

        let enroll_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enroll")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "enrollment_token": minted.enrollment_token,
                            "node_id": "node-laptop-1",
                            "name": "MacBook M3",
                            "hostname": "laptop.local",
                            "os": "macos",
                            "arch": "aarch64",
                            "backends": ["claude-code"],
                            "capabilities": ["desktop:port=9100", "customapp:port=9200"],
                            "slot_limit": 2,
                            "power_state": "ac",
                            "ac_only": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(enroll_resp.status(), StatusCode::CREATED);
        let enrolled: EnrollNodeResponse =
            serde_json::from_slice(&to_bytes(enroll_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let app_for_server = env.app.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app_for_server).await;
        });

        let mut ws_req = format!("ws://{addr}{RUNNER_NODE_WS_PATH}")
            .into_client_request()
            .unwrap();
        ws_req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {}", enrolled.node_token).parse().unwrap(),
        );
        let (mut ws, _) = connect_async(ws_req).await.unwrap();

        let hello = ClientFrame::NodeHello {
            protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
            node_id: "node-laptop-1".into(),
            name: "MacBook M3".into(),
            hostname: "laptop.local".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["claude-code".into()],
            capabilities: vec!["desktop:port=9100".into(), "customapp:port=9200".into()],
            slot_limit: 2,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: true,
            tailscale_addrs: vec![],
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0.2.0".into(),
            pinned_chat_id: None,
            running_leases: vec![],
            fresh_boot: false,
        };
        ws.send(WsMsg::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::Welcome { ref node_id, .. } if node_id == "node-laptop-1"
        ));
        assert!(env.state.node_tunnels.has_node("node-laptop-1"));

        // 1. Battery Heartbeat on `ac_only` node emits `CancelTurn` for each running turn!
        let hb_battery = ClientFrame::Heartbeat {
            node_id: "node-laptop-1".into(),
            active_slots: 1,
            slot_limit: 2,
            power_state: NodePowerState::Battery,
            ac_only: true,
            disk_stats: NodeDiskStats::default(),
            resources: Default::default(),
            running_turn_ids: vec!["turn-battery-1".into()],
            tailscale_addrs: vec![],
            capabilities: vec![],
            running_leases: vec![],
        };
        ws.send(WsMsg::Text(
            serde_json::to_string(&hb_battery).unwrap().into(),
        ))
        .await
        .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::HeartbeatAck { ac_only: true, .. }
        ));
        assert_eq!(
            read_ws_frame(&mut ws).await,
            ServerFrame::CancelTurn {
                turn_id: "turn-battery-1".into(),
                lease_id: String::new(),
                reason: Some("ac_only_battery_pause".into()),
            }
        );

        // 2. TurnJobResult settles subagent_jobs, pr_gate_jobs, and push_requests in Postgres!
        let agent = create_agent(
            &env.db.pool,
            &CreateAgentParams {
                workspace_id: env.user.workspace_id,
                name: "JobWorker".into(),
                handle: "job-worker".into(),
                color_index: 2,
                role: "Worker".into(),
                specialty: "Jobs".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .unwrap();
        let run = qruns::create_run(
            &env.db.pool,
            &qruns::CreateRunParams {
                workspace_id: env.user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "claude-sonnet-4-6".into(),
                purpose: "chat".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        // Job results are only taken from the node the run is assigned to.
        sqlx::query("UPDATE runs SET assigned_node_id = 'node-laptop-1' WHERE id = $1")
            .bind(run.id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) \
             VALUES ($1, 'Tunnel Chat', $2, $3, 'claude-code', 'claude-sonnet-4-6', 'high') RETURNING id",
        )
        .bind(env.user.workspace_id)
        .bind(env.user.id)
        .bind(agent.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();

        let subagent_job_id: Uuid = sqlx::query_scalar(
            "INSERT INTO subagent_jobs (run_id, agent_type, role, prompt, status) \
             VALUES ($1, 'explorer', 'Researcher', 'Inspect tunnels', 'running') RETURNING id",
        )
        .bind(run.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();

        let pr_gate_job_id: Uuid = sqlx::query_scalar(
            "INSERT INTO pr_gate_jobs (run_id, op, status) \
             VALUES ($1, 'run', 'running') RETURNING id",
        )
        .bind(run.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();

        let push_req_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO push_requests (id, workspace_id, user_id, chat_id, run_id, agent_id, \
             repo_url, branch, base_branch, head_sha, staging_ref, title, body, draft, state) \
             VALUES ($1, $2, $3, $4, $5, $6, 'https://github.com/acme/repo.git', 'feat/tun', \
                     'main', 'oldsha00', 'refs/vesper/stage/1', 'Tunnel PR', '', false, 'staging')",
        )
        .bind(push_req_id)
        .bind(env.user.workspace_id)
        .bind(env.user.id)
        .bind(chat_id)
        .bind(run.id)
        .bind(agent.id)
        .execute(&env.db.pool)
        .await
        .unwrap();

        sqlx::query("UPDATE push_requests SET gate_report=$2 WHERE id=$1")
            .bind(push_req_id)
            .bind(json!({"status":"running","gates_skipped":true,"checks":[{"id":"no_secrets_and_patterns","status":"pending"}]}))
            .execute(&env.db.pool).await.unwrap();

        for job_frame in [
            ClientFrame::TurnJobEvent(TurnJobEvent {
                job_id: subagent_job_id.to_string(),
                run_id: run.id.to_string(),
                kind: TurnJobKind::Subagent,
                event: RunnerTurnEvent::ToolCall {
                    call_id: "call-sub-1".into(),
                    tool: "Read".into(),
                    input: json!({"file_path": "src/main.rs"}),
                },
            }),
            ClientFrame::TurnJobEvent(TurnJobEvent {
                job_id: subagent_job_id.to_string(),
                run_id: run.id.to_string(),
                kind: TurnJobKind::Subagent,
                event: RunnerTurnEvent::ToolResult {
                    call_id: "call-sub-1".into(),
                    tool: "Read".into(),
                    output: json!("fn main() {}"),
                    is_error: false,
                },
            }),
            ClientFrame::TurnJobResult(TurnJobResult {
                job_id: subagent_job_id.to_string(),
                run_id: run.id.to_string(),
                kind: TurnJobKind::Subagent,
                ok: true,
                result: json!({
                    "result_text": "Found 3 tunnel endpoints",
                    "input_tokens": 140,
                    "output_tokens": 60,
                    "tool_calls": 1,
                    "cost_usd": 0.0042
                }),
                error: None,
            }),
            ClientFrame::TurnJobResult(TurnJobResult {
                job_id: pr_gate_job_id.to_string(),
                run_id: run.id.to_string(),
                kind: TurnJobKind::PrGate,
                ok: true,
                result: json!({"passed": true, "checks": []}),
                error: None,
            }),
            ClientFrame::TurnJobResult(TurnJobResult {
                job_id: push_req_id.to_string(),
                run_id: run.id.to_string(),
                kind: TurnJobKind::PushStage,
                ok: true,
                result: json!({"branch":"feat/tun","head_sha":"b".repeat(40),"review":{
                    "base_branch":"main","base_sha":"a".repeat(40),"config":"",
                    "commits":format!("{}\x1ffield fix\x1e","b".repeat(40)),
                    "files":[{"path":"app.rs","status":"added","additions":1,"deletions":0,"binary":false,"truncated":false,"patch":"@@ -0,0 +1 @@\n+hello\n"}]}}),
                error: None,
            }),
        ] {
            ws.send(WsMsg::Text(
                serde_json::to_string(&job_frame).unwrap().into(),
            ))
            .await
            .unwrap();
        }

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (sa_status, sa_text, sa_in): (String, String, i64) = sqlx::query_as(
                    "SELECT status, result_text, input_tokens FROM subagent_jobs WHERE id = $1",
                )
                .bind(subagent_job_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
                let gate_status: String =
                    sqlx::query_scalar("SELECT status FROM pr_gate_jobs WHERE id = $1")
                        .bind(pr_gate_job_id)
                        .fetch_one(&env.db.pool)
                        .await
                        .unwrap();
                let (head_sha, push_state): (Option<String>, String) =
                    sqlx::query_as("SELECT head_sha, state FROM push_requests WHERE id = $1")
                        .bind(push_req_id)
                        .fetch_one(&env.db.pool)
                        .await
                        .unwrap();

                if sa_status == "completed"
                    && gate_status == "completed"
                    && head_sha == Some("b".repeat(40))
                    && push_state == "pending"
                {
                    let (files, report): (serde_json::Value, serde_json::Value) =
                        sqlx::query_as("SELECT files,gate_report FROM push_requests WHERE id=$1")
                            .bind(push_req_id)
                            .fetch_one(&env.db.pool)
                            .await
                            .unwrap();
                    assert_eq!(files[0]["path"], "app.rs");
                    assert_eq!(report["status"], "skipped");
                    assert_eq!(report["passed_count"], 1);
                    assert_eq!(report["head_sha"], "b".repeat(40));
                    assert_eq!(sa_text, "Found 3 tunnel endpoints");
                    assert_eq!(sa_in, 140);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();

        let sub_events: Vec<(String, serde_json::Value)> = sqlx::query_as(
            "SELECT type, payload FROM run_events WHERE run_id = $1 ORDER BY seq ASC",
        )
        .bind(run.id)
        .fetch_all(&env.db.pool)
        .await
        .unwrap();
        let sub_id_str = subagent_job_id.to_string();
        assert!(
            sub_events.iter().any(|(typ, pl)| {
                typ == "tool_call"
                    && pl.get("subagent").and_then(serde_json::Value::as_bool) == Some(true)
                    && pl.get("subagent_id").and_then(serde_json::Value::as_str)
                        == Some(sub_id_str.as_str())
                    && pl.get("tool").and_then(serde_json::Value::as_str) == Some("Read")
            }),
            "expected subagent tool_call run_event, got: {sub_events:?}"
        );
        assert!(
            sub_events.iter().any(|(typ, pl)| {
                typ == "tool_result"
                    && pl.get("subagent").and_then(serde_json::Value::as_bool) == Some(true)
                    && pl.get("subagent_id").and_then(serde_json::Value::as_str)
                        == Some(sub_id_str.as_str())
            }),
            "expected subagent tool_result run_event, got: {sub_events:?}"
        );
        assert!(
            sub_events.iter().any(|(typ, pl)| {
                typ == "lifecycle"
                    && pl.get("state").and_then(serde_json::Value::as_str)
                        == Some("subagent_finished")
                    && pl.get("subagent").and_then(serde_json::Value::as_bool) == Some(true)
                    && pl.get("subagent_id").and_then(serde_json::Value::as_str)
                        == Some(sub_id_str.as_str())
                    && pl.get("status").and_then(serde_json::Value::as_str) == Some("completed")
                    && pl.get("tool_calls").and_then(serde_json::Value::as_i64) == Some(1)
            }),
            "expected subagent_finished lifecycle run_event, got: {sub_events:?}"
        );

        // 3. Reverse-tunnel HTTP proxy end-to-end over `/api/v1/runner-nodes/ws` via Playground proxy route!
        sqlx::query(
            "INSERT INTO playgrounds (workspace_id, user_id, chat_id, run_id, spec, state, runner_id, port) \
             VALUES ($1, $2, $3, $4, '{}'::jsonb, 'running', 'node-laptop-1', 8085)",
        )
        .bind(env.user.workspace_id)
        .bind(env.user.id)
        .bind(chat_id)
        .bind(run.id)
        .execute(&env.db.pool)
        .await
        .unwrap();

        let app_for_proxy = env.app.clone();
        let proxy_fut = tokio::spawn(async move {
            app_for_proxy
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(format!(
                            "/api/v1/chats/{chat_id}/playground/proxy/api/hello?ping=1"
                        ))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        });

        // Node receives ServerFrame::TunnelOpen, replies TunnelOpenAck, reads HTTP request binary frame,
        // and sends HTTP/1.1 200 OK binary response frame back over the WS!
        let tunnel_id = match read_ws_frame(&mut ws).await {
            ServerFrame::TunnelOpen(open) => {
                assert_eq!(open.target_host, "127.0.0.1");
                assert_eq!(open.target_port, 8085);
                open.tunnel_id
            }
            other => panic!("expected TunnelOpen, got {other:?}"),
        };
        let ack = ClientFrame::TunnelOpenAck {
            tunnel_id: tunnel_id.clone(),
            accepted: true,
            error: None,
        };
        ws.send(WsMsg::Text(serde_json::to_string(&ack).unwrap().into()))
            .await
            .unwrap();

        let req_bin = loop {
            let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let WsMsg::Binary(b) = msg {
                break b;
            }
        };
        let (req_hdr, req_payload) = TunnelDataHeader::decode(&req_bin).unwrap();
        assert_eq!(req_hdr.tunnel_id, tunnel_id);
        let req_str = std::str::from_utf8(req_payload).unwrap();
        assert!(req_str.starts_with("GET /api/hello?ping=1 HTTP/1.1\r\n"));

        let raw_http_resp =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"proxied\":true}";
        // Content-Length is 16 bytes for `{"proxied":true}`
        let body_json = br#"{"proxied":true}"#;
        let http_wire = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body_json.len()
        );
        let mut full_resp = http_wire.into_bytes();
        full_resp.extend_from_slice(body_json);
        let _ = raw_http_resp;

        let resp_bin = TunnelDataHeader {
            tunnel_id: tunnel_id.clone(),
            seq: 0,
            byte_len: u32::try_from(full_resp.len()).unwrap(),
            eof: true,
        }
        .encode(&full_resp)
        .unwrap();
        ws.send(WsMsg::Binary(resp_bin.into())).await.unwrap();
        ws.send(WsMsg::Text(
            serde_json::to_string(&ClientFrame::TunnelClose(TunnelClose {
                tunnel_id,
                reason: Some("eof".into()),
            }))
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

        let proxy_resp = proxy_fut.await.unwrap();
        assert_eq!(proxy_resp.status(), StatusCode::OK);
        let proxy_body = to_bytes(proxy_resp.into_body(), 4096).await.unwrap();
        assert_eq!(proxy_body.as_ref(), br#"{"proxied":true}"#);

        // Disconnecting WS drops node tunnels cleanly.
        ws.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while env.state.node_tunnels.has_node("node-laptop-1") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        server_task.abort();
        env.db.close().await;
    }

    #[tokio::test]
    async fn failed_chat_turn_preserves_reply_and_keeps_chat_ready_for_followup() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let mut msg_in = vesper_runner::runs::chat::ChatMessageInput::default();
        msg_in.body = "Please run cleanup".into();
        let chat = env
            .state
            .runs
            .start_chat(
                env.user.workspace_id,
                env.user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Node Fail Test".into(),
                    message: Some(msg_in),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let run_id = chat.current_run_id.expect("chat run");
        let turn_id: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
            .bind(run_id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        // The scheduler marks a claimed turn running before the node gets it.
        sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
            .bind(turn_id)
            .execute(&env.db.pool)
            .await
            .unwrap();

        persist_turn_completion(
            &env.db.pool,
            &env.state.runs,
            &env.state.blobs,
            None,
            &CompletedNodeTurn {
                node_id: "node-1".into(),
                workspace_id: env.user.workspace_id,
                turn_id: turn_id.to_string(),
                run_id: run_id.to_string(),
                chat_id: Some(chat.id.to_string()),
                lease_id: "lease-fail-1".into(),
                session_id: Some("sess-1".into()),
                exit_code: Some(1),
                usage: RunnerTurnUsage::default(),
                final_text: "Cleanup finished on branch refactor/three-plane-cleanup.".into(),
                checkpoint_branch: Some("refs/vesper/checkpoints/chat/abc".into()),
                error: Some("microVM harness exited with code 1".into()),
            },
        )
        .await
        .unwrap();

        let run_after = qruns::get_run(&env.db.pool, run_id, env.user.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            run_after.state, "waiting",
            "failed chat turn must leave run waiting so follow-ups do not 409"
        );
        assert_eq!(
            run_after.checkpoint_branch.as_deref(),
            Some("refs/vesper/checkpoints/chat/abc")
        );

        let msgs: Vec<(String, String)> = sqlx::query_as(
            "SELECT role, body_md FROM chat_messages WHERE session_id = $1 ORDER BY seq",
        )
        .bind(chat.id)
        .fetch_all(&env.db.pool)
        .await
        .unwrap();
        assert!(
            msgs.iter()
                .any(|(r, b)| r == "assistant" && b.contains("Cleanup finished")),
            "assistant reply must not be dropped on exit_code != 0: {msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|(r, b)| r == "system" && b.contains("exited with code 1")),
            "system error notice must be visible in chat: {msgs:?}"
        );

        // Sending a follow-up message must succeed (not 409 "not ready for a message").
        let mut followup_in = vesper_runner::runs::chat::ChatMessageInput::default();
        followup_in.body = "Try pushing again".into();
        let followup_msg = env
            .state
            .runs
            .post_chat_message(env.user.workspace_id, env.user.id, chat.id, followup_in)
            .await
            .expect("follow-up after failed chat turn must succeed");
        assert_eq!(followup_msg.run_id, Some(run_id));

        env.db.close().await;
    }

    #[tokio::test]
    async fn chat_turn_settles_through_the_legacy_transaction() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let mut msg_in = vesper_runner::runs::chat::ChatMessageInput::default();
        msg_in.body = "How many runs are going?".into();
        let chat = env
            .state
            .runs
            .start_chat(
                env.user.workspace_id,
                env.user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Node Settle Test".into(),
                    message: Some(msg_in),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let run_id = chat.current_run_id.expect("chat run");
        let turn_id: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
            .bind(run_id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        // The scheduler marks a claimed turn running before the node gets it.
        sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
            .bind(turn_id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        // What the node stored while the turn worked.
        persist_turn_run_events(
            &env.db.pool,
            &run_id.to_string(),
            &turn_id.to_string(),
            None,
            &[
                TurnEventItem::new(
                    1,
                    RunnerTurnEvent::RunEvent {
                        event_type: "message".into(),
                        payload: json!({"role": "assistant", "text": "Let me check what's running."}),
                    },
                ),
                TurnEventItem::new(
                    2,
                    RunnerTurnEvent::RunEvent {
                        event_type: "tool_call".into(),
                        payload: json!({"id": "c1", "tool": "list_runs", "input": {}}),
                    },
                ),
                TurnEventItem::new(
                    3,
                    RunnerTurnEvent::RunEvent {
                        event_type: "lifecycle".into(),
                        payload: json!({
                            "state": vesper_runner::engine::chat::TURN_CODE_CHANGES_STATE,
                            "changes": [{"path": "src/lib.rs", "status": "modified"}],
                        }),
                    },
                ),
                TurnEventItem::new(
                    4,
                    RunnerTurnEvent::Usage {
                        usage: RunnerTurnUsage {
                            context_tokens: 1_500,
                            ..RunnerTurnUsage::default()
                        },
                    },
                ),
            ],
        )
        .await
        .unwrap();
        let context_tokens = |pool: sqlx::PgPool| async move {
            sqlx::query_scalar::<_, i64>("SELECT context_tokens FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        assert_eq!(
            context_tokens(env.db.pool.clone()).await,
            1_500,
            "a mid-turn context size reaches the chat's meter"
        );

        persist_turn_completion(
            &env.db.pool,
            &env.state.runs,
            &env.state.blobs,
            None,
            &CompletedNodeTurn {
                node_id: "node-1".into(),
                workspace_id: env.user.workspace_id,
                turn_id: turn_id.to_string(),
                run_id: run_id.to_string(),
                chat_id: Some(chat.id.to_string()),
                lease_id: "lease-settle-1".into(),
                session_id: Some("sess-1".into()),
                exit_code: Some(0),
                usage: RunnerTurnUsage {
                    input_tokens: 40,
                    output_tokens: 9,
                    context_tokens: 1_800,
                    ..RunnerTurnUsage::default()
                },
                final_text: "Two runs are going.".into(),
                checkpoint_branch: None,
                error: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            context_tokens(env.db.pool.clone()).await,
            1_800,
            "the turn's final context size is recorded"
        );

        // Move the live context on. A historical reply must still describe
        // the execution environment and usage of its own turn.
        sqlx::query("UPDATE runs SET context_tokens = 9999 WHERE id = $1")
            .bind(run_id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        let response = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/chats/{}/messages", chat.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let transcript: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
                .unwrap();
        let messages = transcript["messages"].as_array().unwrap();
        let answer = messages
            .iter()
            .find(|m| m["body_md"] == "Two runs are going.")
            .unwrap();
        assert_eq!(answer["execution_backend"], "microvm");
        assert_eq!(answer["context_tokens"], 1800);
        assert!(
            answer.get("plan_mode").is_none(),
            "a Build reply isn't marked"
        );

        // Had the turn run in Plan mode and been stopped, its reply says so
        // and its plan isn't whole.
        sqlx::query("UPDATE run_turns SET plan_mode = true, exit_code = 143 WHERE id = $1")
            .bind(turn_id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        let response = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/chats/{}/messages", chat.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let stopped: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
                .unwrap();
        let answer = stopped["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["body_md"] == "Two runs are going.")
            .unwrap();
        assert_eq!(answer["plan_mode"], true);
        assert_eq!(answer["plan_finished"], false);
        assert!(
            messages
                .iter()
                .filter(|m| m["role"] == "user")
                .all(|m| m.get("context_tokens").is_none())
        );

        let msgs: Vec<(String, String)> = sqlx::query_as(
            "SELECT role, body_md FROM chat_messages WHERE session_id = $1 AND role = 'assistant' ORDER BY seq",
        )
        .bind(chat.id)
        .fetch_all(&env.db.pool)
        .await
        .unwrap();
        let bodies: Vec<&str> = msgs.iter().map(|(_, b)| b.as_str()).collect();
        assert_eq!(
            bodies,
            ["Let me check what's running.", "Two runs are going."],
            "the opening line stays as its own reply ahead of the answer"
        );
        let changes: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT code_changes FROM chat_messages WHERE session_id = $1 AND role = 'assistant' \
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(chat.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();
        assert_eq!(
            changes.expect("the reply carries the turn's code changes")[0]["path"],
            "src/lib.rs"
        );
        let ended: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM run_events WHERE run_id = $1 AND type = 'lifecycle' \
             AND payload->>'state' = 'turn_ended'",
        )
        .bind(run_id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();
        assert_eq!(ended, 1);
        let (state, tool_calls, input_tokens): (String, i32, i64) =
            sqlx::query_as("SELECT state, tool_calls, input_tokens FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(state, "waiting");
        assert_eq!(tool_calls, 1);
        assert_eq!(input_tokens, 40);
        let turn_status: String = sqlx::query_scalar("SELECT status FROM run_turns WHERE id = $1")
            .bind(turn_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap();
        assert_eq!(turn_status, "done");

        env.db.close().await;
    }

    #[tokio::test]
    async fn retryable_lease_rejection_requeues_without_forgetting_the_owner() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let mut msg = vesper_runner::runs::chat::ChatMessageInput::default();
        msg.body = "Second message".into();
        let chat = env
            .state
            .runs
            .start_chat(
                env.user.workspace_id,
                env.user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Reject Test".into(),
                    message: Some(msg),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let run_id = chat.current_run_id.expect("chat run");
        let turn_id: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap();
        // node-a ran the earlier turns and holds the session; the turn now
        // claimed for it is bounced (node-a is momentarily full).
        sqlx::query("UPDATE runs SET state = 'running', assigned_node_id = 'node-a' WHERE id = $1")
            .bind(run_id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
            .bind(turn_id)
            .execute(&env.db.pool)
            .await
            .unwrap();

        persist_lease_rejection(
            &env.db.pool,
            &vesper_realtime::node_lease::RejectedNodeTurn {
                node_id: "node-a".into(),
                turn_id: turn_id.to_string(),
                run_id: run_id.to_string(),
                chat_id: None,
                lease_id: "lease-1".into(),
                reason: "node at slot_limit capacity".into(),
                retryable: true,
            },
        )
        .await;

        let (status,): (String,) = sqlx::query_as("SELECT status FROM run_turns WHERE id = $1")
            .bind(turn_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap();
        assert_eq!(status, "pending");
        let owner: Option<String> =
            sqlx::query_scalar("SELECT assigned_node_id FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(owner.as_deref(), Some("node-a"));
        env.db.close().await;
    }

    #[tokio::test]
    async fn heartbeat_keeps_slots_of_turns_assigned_but_not_yet_accepted() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let post = |uri: &'static str, body: String| {
            env.app.clone().oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
        };
        let minted: MintEnrollmentTokenResponse = serde_json::from_slice(
            &to_bytes(
                post(
                    "/api/v1/runner-nodes/enrollment-tokens",
                    r#"{"label":"slots"}"#.into(),
                )
                .await
                .unwrap()
                .into_body(),
                16 * 1024,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let enrolled: EnrollNodeResponse = serde_json::from_slice(
            &to_bytes(
                post(
                    "/api/v1/runner-nodes/enroll",
                    json!({
                        "enrollment_token": minted.enrollment_token,
                        "node_id": "node-slots",
                        "name": "slots",
                        "hostname": "slots.local",
                        "os": "linux",
                        "arch": "x86_64",
                        "backends": ["microvm"],
                        "slot_limit": 2,
                        "power_state": "ac"
                    })
                    .to_string(),
                )
                .await
                .unwrap()
                .into_body(),
                16 * 1024,
            )
            .await
            .unwrap(),
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let app = env.app.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let mut ws_req = format!("ws://{addr}{RUNNER_NODE_WS_PATH}")
            .into_client_request()
            .unwrap();
        ws_req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {}", enrolled.node_token).parse().unwrap(),
        );
        let (mut ws, _) = connect_async(ws_req).await.unwrap();
        let hello = ClientFrame::NodeHello {
            protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
            node_id: "node-slots".into(),
            name: "slots".into(),
            hostname: "slots.local".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: vec!["microvm".into()],
            capabilities: vec![],
            slot_limit: 2,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            tailscale_addrs: vec![],
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0.2.0".into(),
            pinned_chat_id: None,
            running_leases: vec![],
            fresh_boot: false,
        };
        ws.send(WsMsg::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::Welcome { .. }
        ));

        // The dispatcher hands the node a turn; the node hasn't accepted it
        // when its next heartbeat (counting only accepted turns) arrives.
        env.state
            .node_leases
            .assign_turn(
                "node-slots",
                PreparedTurnSpec {
                    run_id: Uuid::now_v7().to_string(),
                    turn_id: Uuid::now_v7().to_string(),
                    workspace_id: env.user.workspace_id.to_string(),
                    seq: 1,
                    ..Default::default()
                },
                60,
            )
            .await
            .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::AssignTurn { .. }
        ));
        let heartbeat = ClientFrame::Heartbeat {
            node_id: "node-slots".into(),
            active_slots: 0,
            slot_limit: 2,
            power_state: NodePowerState::Ac,
            ac_only: false,
            disk_stats: NodeDiskStats::default(),
            resources: Default::default(),
            running_turn_ids: vec![],
            tailscale_addrs: vec![],
            capabilities: vec![],
            running_leases: vec![],
        };
        ws.send(WsMsg::Text(
            serde_json::to_string(&heartbeat).unwrap().into(),
        ))
        .await
        .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::HeartbeatAck { .. }
        ));
        let stored: i32 =
            sqlx::query_scalar("SELECT active_slots FROM runner_nodes WHERE id = 'node-slots'")
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(stored, 1, "the heartbeat dropped the assigned turn's slot");

        server.abort();
        env.db.close().await;
    }

    #[tokio::test]
    async fn session_gone_chat_turn_auto_restarts_segment() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let mut resume_msg = vesper_runner::runs::chat::ChatMessageInput::default();
        resume_msg.body = "Follow up on the bug".into();
        let chat = env
            .state
            .runs
            .start_chat(
                env.user.workspace_id,
                env.user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Resume Gone Test".into(),
                    message: Some(resume_msg),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let old_run_id = chat.current_run_id.expect("chat run");
        let turn_id: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
            .bind(old_run_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE runs SET state = 'running', harness_session_id = 'a0b1b104-c2d3-4eb3-99e0-12c1bf624872' WHERE id = $1",
        )
        .bind(old_run_id)
        .execute(&env.db.pool)
        .await
        .unwrap();
        // The scheduler marks a claimed turn running before the node gets it.
        sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
            .bind(turn_id)
            .execute(&env.db.pool)
            .await
            .unwrap();

        persist_turn_completion(
            &env.db.pool,
            &env.state.runs,
            &env.state.blobs,
            None,
            &CompletedNodeTurn {
                node_id: "node-1".into(),
                workspace_id: env.user.workspace_id,
                turn_id: turn_id.to_string(),
                run_id: old_run_id.to_string(),
                chat_id: Some(chat.id.to_string()),
                lease_id: "lease-resume-1".into(),
                session_id: None,
                exit_code: Some(1),
                usage: RunnerTurnUsage::default(),
                final_text: String::new(),
                checkpoint_branch: None,
                error: Some(
                    r#"microVM harness exited with code 1: conversation "a0b1b104-c2d3-4eb3-99e0-12c1bf624872" not found"#
                        .into(),
                ),
            },
        )
        .await
        .unwrap();

        let chat_after = qchat::get_chat_session(&env.db.pool, chat.id, env.user.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(
            chat_after.current_run_id,
            Some(old_run_id),
            "chat must transparently restart onto a fresh run segment when session is gone"
        );
        assert!(chat_after.current_run_id.is_some());
        let old_run = qruns::get_run(&env.db.pool, old_run_id, env.user.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old_run.state, "completed");

        env.db.close().await;
    }

    #[tokio::test]
    async fn already_settled_push_stage_result_preserves_db_state() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let chat = env
            .state
            .runs
            .start_chat(
                env.user.workspace_id,
                env.user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Push Settle Test".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let pr_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO push_requests (id, workspace_id, user_id, chat_id, agent_id, \
             repo_url, branch, base_branch, head_sha, staging_ref, title, body, draft, state, pr_url) \
             VALUES ($1, $2, $3, $4, $5, 'https://github.com/acme/repo.git', 'feat/x', \
                     'main', 'abc123', 'refs/vesper/staging/1', 'PR', '', false, 'pushed', 'https://github.com/acme/repo/pull/9')",
        )
        .bind(pr_id)
        .bind(env.user.workspace_id)
        .bind(env.user.id)
        .bind(chat.id)
        .bind(chat.agent_id)
        .execute(&env.db.pool)
        .await
        .unwrap();

        settle_turn_job_result(
            &env.db.pool,
            env.user.workspace_id,
            &TurnJobResult {
                job_id: pr_id.to_string(),
                run_id: Uuid::new_v4().to_string(),
                kind: TurnJobKind::PushStage,
                ok: true,
                result: json!({"head_sha": "abc123", "already_settled": true}),
                error: None,
            },
        )
        .await;

        let (state, pr_url): (String, Option<String>) =
            sqlx::query_as("SELECT state, pr_url FROM push_requests WHERE id = $1")
                .bind(pr_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(state, "pushed");
        assert_eq!(
            pr_url.as_deref(),
            Some("https://github.com/acme/repo/pull/9")
        );

        // An older process runner only supplied a SHA. Never expose a
        // pending decision with no review and a permanently queued scan.
        sqlx::query("UPDATE push_requests SET state='staging', pr_url=NULL WHERE id=$1")
            .bind(pr_id)
            .execute(&env.db.pool)
            .await
            .unwrap();
        settle_turn_job_result(
            &env.db.pool,
            env.user.workspace_id,
            &TurnJobResult {
                job_id: pr_id.to_string(),
                run_id: Uuid::new_v4().to_string(),
                kind: TurnJobKind::PushStage,
                ok: true,
                result: json!({"branch":"feat/x","head_sha":"a".repeat(40)}),
                error: None,
            },
        )
        .await;
        let (state, error): (String, String) =
            sqlx::query_as("SELECT state,error FROM push_requests WHERE id=$1")
                .bind(pr_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(state, "failed");
        assert!(error.contains("Update the runner"));

        env.db.close().await;
    }

    type NodeWs = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    /// Mints a code and enrolls `node_id` through the API (anonymous mode).
    async fn enroll_test_node(env: &TestApp, node_id: &str) -> axum::response::Response {
        let mint_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enrollment-tokens")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"label":"Lease Node"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mint_resp.status(), StatusCode::CREATED);
        assert_eq!(mint_resp.headers()[header::CACHE_CONTROL], "no-store");
        let minted: MintEnrollmentTokenResponse =
            serde_json::from_slice(&to_bytes(mint_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        env.app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/runner-nodes/enroll")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "enrollment_token": minted.enrollment_token,
                            "node_id": node_id,
                            "name": "Lease Node",
                            "hostname": "lease.local",
                            "os": "linux",
                            "arch": "x86_64",
                            "backends": ["claude-code"],
                            "capabilities": [],
                            "slot_limit": 2,
                            "power_state": "ac",
                            "ac_only": false
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn enrolled_token(env: &TestApp, node_id: &str) -> String {
        let resp = enroll_test_node(env, node_id).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let enrolled: EnrollNodeResponse =
            serde_json::from_slice(&to_bytes(resp.into_body(), 16 * 1024).await.unwrap()).unwrap();
        enrolled.node_token
    }

    async fn serve_app(env: &TestApp) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = env.app.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, task)
    }

    async fn connect_node(
        addr: SocketAddr,
        token: &str,
    ) -> Result<NodeWs, tokio_tungstenite::tungstenite::Error> {
        let mut req = format!("ws://{addr}{RUNNER_NODE_WS_PATH}")
            .into_client_request()
            .unwrap();
        req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        connect_async(req).await.map(|(ws, _)| ws)
    }

    async fn send_frame(ws: &mut NodeWs, frame: &ClientFrame) {
        ws.send(WsMsg::Text(serde_json::to_string(frame).unwrap().into()))
            .await
            .unwrap();
    }

    /// Sends `NodeHello` and returns the `Welcome`.
    async fn hello(
        ws: &mut NodeWs,
        node_id: &str,
        capabilities: &[&str],
        running_leases: Vec<RunningLease>,
        pinned_chat_id: Option<String>,
    ) -> ServerFrame {
        send_frame(
            ws,
            &ClientFrame::NodeHello {
                protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                node_id: node_id.into(),
                name: "Lease Node".into(),
                hostname: "lease.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: capabilities.iter().map(|c| (*c).to_string()).collect(),
                slot_limit: 2,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                tailscale_addrs: vec![],
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.2.0".into(),
                pinned_chat_id,
                running_leases,
                fresh_boot: false,
            },
        )
        .await;
        let welcome = read_ws_frame(ws).await;
        assert!(
            matches!(welcome, ServerFrame::Welcome { .. }),
            "{welcome:?}"
        );
        welcome
    }

    fn heartbeat(node_id: &str, running_leases: Vec<RunningLease>) -> ClientFrame {
        ClientFrame::Heartbeat {
            node_id: node_id.into(),
            active_slots: u32::try_from(running_leases.len()).unwrap(),
            slot_limit: 2,
            power_state: NodePowerState::Ac,
            ac_only: false,
            disk_stats: NodeDiskStats::default(),
            resources: Default::default(),
            running_turn_ids: running_leases.iter().map(|l| l.turn_id.clone()).collect(),
            tailscale_addrs: vec![],
            capabilities: vec![],
            running_leases,
        }
    }

    async fn disconnect(env: &TestApp, mut ws: NodeWs, node_id: &str) {
        ws.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while env.state.node_leases.is_node_connected(node_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn running_turn(env: &TestApp, handle: &str) -> (Uuid, Uuid) {
        let agent = create_agent(
            &env.db.pool,
            &CreateAgentParams {
                workspace_id: env.user.workspace_id,
                name: handle.into(),
                handle: handle.into(),
                color_index: 1,
                role: "Worker".into(),
                specialty: "Leases".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .unwrap();
        let run = qruns::create_run(
            &env.db.pool,
            &qruns::CreateRunParams {
                workspace_id: env.user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "claude-sonnet-4-6".into(),
                purpose: "workflow".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let turn_id: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 1, 'start', 'Work', 'running') RETURNING id",
        )
        .bind(run.id)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();
        (run.id, turn_id)
    }

    async fn turn_lease_row(
        env: &TestApp,
        turn_id: Uuid,
    ) -> (String, Option<String>, Option<String>) {
        sqlx::query_as("SELECT status, leased_node_id, node_lease_id FROM run_turns WHERE id = $1")
            .bind(turn_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn node_frames_cannot_forge_leases_and_reconnects_readopt_verified_ones() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let node = "node-lease-1";
        let token = enrolled_token(&env, node).await;
        let (addr, server_task) = serve_app(&env).await;
        let (run_id, turn_id) = running_turn(&env, "lease-worker").await;

        let mut ws = connect_node(addr, &token).await.unwrap();
        let welcome = hello(
            &mut ws,
            node,
            &[NODE_FEATURE_TURN_COMPLETE_ACK],
            vec![],
            None,
        )
        .await;
        assert!(matches!(
            welcome,
            ServerFrame::Welcome { ref features, .. }
                if features.iter().any(|f| f == NODE_FEATURE_TURN_COMPLETE_ACK)
        ));

        // 1. A heartbeat claiming a turn (by id or by an invented lease) is
        // refused: no lease, no access to the run, and the node is told to stop.
        let forged = RunningLease {
            turn_id: turn_id.to_string(),
            lease_id: "forged".into(),
        };
        send_frame(&mut ws, &heartbeat(node, vec![forged.clone()])).await;
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::HeartbeatAck { .. }
        ));
        assert_eq!(
            read_ws_frame(&mut ws).await,
            ServerFrame::CancelTurn {
                turn_id: turn_id.to_string(),
                lease_id: "forged".into(),
                reason: Some("lease_not_held".into()),
            }
        );
        assert!(
            !env.state
                .node_leases
                .node_holds_run(node, &run_id.to_string())
        );
        assert_eq!(turn_lease_row(&env, turn_id).await.1, None);

        // 2. A real assignment, accepted, is recorded on the turn row.
        let lease_id = env
            .state
            .node_leases
            .assign_turn(
                node,
                PreparedTurnSpec {
                    turn_id: turn_id.to_string(),
                    run_id: run_id.to_string(),
                    workspace_id: env.user.workspace_id.to_string(),
                    seq: 1,
                    backend: "claude-code".into(),
                    prompt: "Work".into(),
                    ..PreparedTurnSpec::default()
                },
                45,
            )
            .await
            .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::AssignTurn { .. }
        ));
        send_frame(
            &mut ws,
            &ClientFrame::LeaseAccept {
                turn_id: turn_id.to_string(),
                run_id: run_id.to_string(),
                lease_id: lease_id.clone(),
                workspace_host_path: None,
            },
        )
        .await;
        // Frames are handled in order: once the heartbeat is acked the
        // LeaseAccept has been persisted.
        send_frame(&mut ws, &heartbeat(node, vec![])).await;
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::HeartbeatAck { .. }
        ));
        let (_, leased_node, leased_id) = turn_lease_row(&env, turn_id).await;
        assert_eq!(leased_node.as_deref(), Some(node));
        assert_eq!(leased_id.as_deref(), Some(lease_id.as_str()));

        // 3. A job result for a run assigned to another node is ignored.
        let (other_run, _) = running_turn(&env, "other-worker").await;
        sqlx::query("UPDATE runs SET assigned_node_id = 'node-elsewhere' WHERE id = $1")
            .bind(other_run)
            .execute(&env.db.pool)
            .await
            .unwrap();
        let gate_id: Uuid = sqlx::query_scalar(
            "INSERT INTO pr_gate_jobs (run_id, op, status) VALUES ($1, 'run', 'running') RETURNING id",
        )
        .bind(other_run)
        .fetch_one(&env.db.pool)
        .await
        .unwrap();
        send_frame(
            &mut ws,
            &ClientFrame::TurnJobResult(TurnJobResult {
                job_id: gate_id.to_string(),
                run_id: other_run.to_string(),
                kind: TurnJobKind::PrGate,
                ok: true,
                result: json!({"passed": true, "checks": []}),
                error: None,
            }),
        )
        .await;
        send_frame(&mut ws, &heartbeat(node, vec![])).await;
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::HeartbeatAck { .. }
        ));
        let gate_status: String =
            sqlx::query_scalar("SELECT status FROM pr_gate_jobs WHERE id = $1")
                .bind(gate_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(
            gate_status, "running",
            "a non-owning node cannot settle the job"
        );

        // 4. A dropped link leaves the accepted turn running for the reaper
        // or the node's return; it is not requeued on the spot.
        disconnect(&env, ws, node).await;
        let (status, leased_node, _) = turn_lease_row(&env, turn_id).await;
        assert_eq!(status, "running");
        assert_eq!(leased_node.as_deref(), Some(node));

        // 5. On reconnect the node reports its lease: the server checks it
        // against the turn row, re-adopts it, and cancels a lease it never
        // granted.
        let bogus = RunningLease {
            turn_id: Uuid::new_v4().to_string(),
            lease_id: "bogus".into(),
        };
        let mut ws = connect_node(addr, &token).await.unwrap();
        hello(
            &mut ws,
            node,
            &[NODE_FEATURE_TURN_COMPLETE_ACK],
            vec![
                RunningLease {
                    turn_id: turn_id.to_string(),
                    lease_id: lease_id.clone(),
                },
                bogus.clone(),
            ],
            None,
        )
        .await;
        assert_eq!(
            read_ws_frame(&mut ws).await,
            ServerFrame::CancelTurn {
                turn_id: bogus.turn_id.clone(),
                lease_id: "bogus".into(),
                reason: Some("lease_not_held".into()),
            }
        );
        assert!(
            env.state
                .node_leases
                .node_holds_run(node, &run_id.to_string())
        );

        // 6. Its completion is settled and acknowledged.
        send_frame(
            &mut ws,
            &ClientFrame::TurnComplete {
                turn_id: turn_id.to_string(),
                run_id: run_id.to_string(),
                lease_id: lease_id.clone(),
                session_id: None,
                exit_code: Some(0),
                usage: RunnerTurnUsage::default(),
                final_text: "Done after a reconnect.".into(),
                checkpoint_branch: None,
                error: None,
                refreshed_logins: Vec::new(),
            },
        )
        .await;
        assert_eq!(
            read_ws_frame(&mut ws).await,
            ServerFrame::TurnCompleteAck {
                turn_id: turn_id.to_string(),
                lease_id,
            }
        );
        let run_state: String = sqlx::query_scalar("SELECT state FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&env.db.pool)
            .await
            .unwrap();
        assert_eq!(run_state, "completed");
        assert!(
            !env.state
                .node_leases
                .node_holds_run(node, &run_id.to_string())
        );

        server_task.abort();
        env.db.close().await;
    }

    fn claude_login(token: &str, expires_in_ms: i64) -> String {
        let expires_at = chrono::Utc::now().timestamp_millis() + expires_in_ms;
        json!({"claudeAiOauth": {
            "accessToken": format!("sk-ant-oat01-{token}"),
            "refreshToken": format!("sk-ant-ort01-{token}"),
            "expiresAt": expires_at,
        }})
        .to_string()
    }

    fn completion(
        turn_id: Uuid,
        run_id: Uuid,
        lease_id: &str,
        logins: Vec<RefreshedLogin>,
    ) -> ClientFrame {
        ClientFrame::TurnComplete {
            turn_id: turn_id.to_string(),
            run_id: run_id.to_string(),
            lease_id: lease_id.into(),
            session_id: None,
            exit_code: Some(0),
            usage: RunnerTurnUsage::default(),
            final_text: "Done.".into(),
            checkpoint_branch: None,
            error: None,
            refreshed_logins: logins,
        }
    }

    /// A zero-DB node's VM rotates the Claude plan login (its refresh token is
    /// single-use): the control plane saves the rotation from the settled
    /// turn, or every later turn it assigns would carry a spent token. Only
    /// the leaseholder's frame counts, only for the node's own workspace, and
    /// only a valid refresh of the stored login.
    #[tokio::test]
    async fn turn_complete_saves_the_logins_the_node_refreshed() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let secret_box =
            vesper_core::secrets::SecretBox::new("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")
                .unwrap()
                .unwrap();
        let state = env.state.clone().with_secret_box(Arc::new(secret_box));
        let app = vesper_http_base::assemble(state.clone(), crate::router(), Vec::new());
        let env = TestApp { state, app, ..env };
        let ws_id = env.user.workspace_id;
        let secrets = &env.state.services.secrets;
        let name = vesper_runner::chatmodels::key_secret("claude-code");
        let stored = claude_login("a", 60_000);
        secrets
            .set(
                ws_id,
                env.user.id,
                vesper_db::secrets::SetInput {
                    name: name.into(),
                    value: stored.clone(),
                    grants_scope: String::new(),
                },
            )
            .await
            .unwrap();
        let current = || async { secrets.reveal(ws_id, name).await.unwrap() };

        let node = "node-login-1";
        let token = enrolled_token(&env, node).await;
        let (addr, server_task) = serve_app(&env).await;
        let (run_id, turn_id) = running_turn(&env, "login-worker").await;
        let mut ws = connect_node(addr, &token).await.unwrap();
        hello(
            &mut ws,
            node,
            &[NODE_FEATURE_TURN_COMPLETE_ACK],
            vec![],
            None,
        )
        .await;
        let lease_id = env
            .state
            .node_leases
            .assign_turn(
                node,
                PreparedTurnSpec {
                    turn_id: turn_id.to_string(),
                    run_id: run_id.to_string(),
                    workspace_id: ws_id.to_string(),
                    seq: 1,
                    backend: "claude-code".into(),
                    prompt: "Work".into(),
                    ..PreparedTurnSpec::default()
                },
                45,
            )
            .await
            .unwrap();
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::AssignTurn { .. }
        ));
        send_frame(
            &mut ws,
            &ClientFrame::LeaseAccept {
                turn_id: turn_id.to_string(),
                run_id: run_id.to_string(),
                lease_id: lease_id.clone(),
                workspace_host_path: None,
            },
        )
        .await;
        let login = |scope: String, value: &str| RefreshedLogin {
            harness: "claude-code".into(),
            scope,
            login: value.into(),
        };

        // A completion under a lease the node doesn't hold saves nothing.
        let forged = claude_login("forged", 3_600_000);
        send_frame(
            &mut ws,
            &completion(
                turn_id,
                run_id,
                "not-the-lease",
                vec![login(ws_id.to_string(), &forged)],
            ),
        )
        .await;
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::TurnCompleteAck { .. }
        ));
        assert_eq!(current().await, stored);

        // The real settlement saves the rotation for its own workspace and
        // drops one naming another workspace.
        let rotated = claude_login("b", 3_600_000);
        let elsewhere = claude_login("c", 7_200_000);
        send_frame(
            &mut ws,
            &completion(
                turn_id,
                run_id,
                &lease_id,
                vec![
                    login(Uuid::new_v4().to_string(), &elsewhere),
                    login(ws_id.to_string(), &rotated),
                ],
            ),
        )
        .await;
        assert_eq!(
            read_ws_frame(&mut ws).await,
            ServerFrame::TurnCompleteAck {
                turn_id: turn_id.to_string(),
                lease_id: lease_id.clone(),
            }
        );
        assert_eq!(current().await, rotated, "the rotation is saved");

        // A resend of an older login (a replayed settlement) leaves it be.
        send_frame(
            &mut ws,
            &completion(
                turn_id,
                run_id,
                &lease_id,
                vec![login(ws_id.to_string(), &stored)],
            ),
        )
        .await;
        assert!(matches!(
            read_ws_frame(&mut ws).await,
            ServerFrame::TurnCompleteAck { .. }
        ));
        assert_eq!(current().await, rotated);

        server_task.abort();
        env.db.close().await;
    }

    /// A login a zero-DB node's VM rotated between turns (a warm session, a
    /// usage check) reaches the control plane without waiting for a settled
    /// turn: a node restart before then would lose it, and the stored login
    /// would no longer refresh. Same rules as the settlement path: the
    /// node's own workspace only, and only a valid refresh.
    #[tokio::test]
    async fn refreshed_logins_frame_saves_a_rotation_between_turns() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let secret_box =
            vesper_core::secrets::SecretBox::new("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")
                .unwrap()
                .unwrap();
        let state = env.state.clone().with_secret_box(Arc::new(secret_box));
        let app = vesper_http_base::assemble(state.clone(), crate::router(), Vec::new());
        let env = TestApp { state, app, ..env };
        let ws_id = env.user.workspace_id;
        let secrets = &env.state.services.secrets;
        let name = vesper_runner::chatmodels::key_secret("claude-code");
        let stored = claude_login("a", 60_000);
        secrets
            .set(
                ws_id,
                env.user.id,
                vesper_db::secrets::SetInput {
                    name: name.into(),
                    value: stored.clone(),
                    grants_scope: String::new(),
                },
            )
            .await
            .unwrap();
        let current = || async { secrets.reveal(ws_id, name).await.unwrap() };

        let node = "node-login-2";
        let token = enrolled_token(&env, node).await;
        let (addr, server_task) = serve_app(&env).await;
        let mut ws = connect_node(addr, &token).await.unwrap();
        let welcome = hello(
            &mut ws,
            node,
            &[NODE_FEATURE_TURN_COMPLETE_ACK],
            vec![],
            None,
        )
        .await;
        assert!(
            matches!(&welcome, ServerFrame::Welcome { features, .. }
                if features.iter().any(|f| f == NODE_FEATURE_REFRESHED_LOGINS)),
            "{welcome:?}"
        );
        let login = |scope: String, value: &str| RefreshedLogin {
            harness: "claude-code".into(),
            scope,
            login: value.into(),
        };
        // The server handles a connection's frames in order, so a heartbeat's
        // ack means the logins before it were handled.
        async fn send_and_sync(ws: &mut NodeWs, node: &str, logins: Vec<RefreshedLogin>) {
            let frame = ClientFrame::RefreshedLogins { logins, seq: None };
            send_frame(ws, &frame).await;
            send_frame(ws, &heartbeat(node, vec![])).await;
            assert!(matches!(
                read_ws_frame(ws).await,
                ServerFrame::HeartbeatAck { .. }
            ));
        }

        let rotated = claude_login("b", 3_600_000);
        let elsewhere = claude_login("c", 7_200_000);
        send_and_sync(
            &mut ws,
            node,
            vec![
                login(Uuid::new_v4().to_string(), &elsewhere),
                login(ws_id.to_string(), &rotated),
            ],
        )
        .await;
        assert_eq!(current().await, rotated, "the rotation is saved");

        send_and_sync(&mut ws, node, vec![login(ws_id.to_string(), &stored)]).await;
        assert_eq!(current().await, rotated, "an older login leaves it be");

        // A numbered frame is answered with what became of each login, so
        // the node knows to send a failed one again and to warn about a
        // refused one.
        assert!(
            matches!(&welcome, ServerFrame::Welcome { features, .. }
                if features.iter().any(|f| f == NODE_FEATURE_REFRESHED_LOGINS_ACK)),
            "{welcome:?}"
        );
        async fn send_numbered(
            ws: &mut NodeWs,
            seq: u64,
            logins: Vec<RefreshedLogin>,
        ) -> Vec<(String, RefreshedLoginStatus)> {
            let frame = ClientFrame::RefreshedLogins {
                logins,
                seq: Some(seq),
            };
            send_frame(ws, &frame).await;
            match read_ws_frame(ws).await {
                ServerFrame::RefreshedLoginsAck {
                    seq: acked,
                    outcomes,
                } => {
                    assert_eq!(acked, seq);
                    outcomes.into_iter().map(|o| (o.scope, o.status)).collect()
                }
                other => panic!("expected refreshed_logins_ack, got {other:?}"),
            }
        }
        let other_ws = Uuid::new_v4().to_string();
        let newer = claude_login("d", 10_800_000);
        assert_eq!(
            send_numbered(
                &mut ws,
                3,
                vec![
                    login(other_ws.clone(), &elsewhere),
                    login(ws_id.to_string(), &newer)
                ]
            )
            .await,
            vec![
                (other_ws, RefreshedLoginStatus::Refused),
                (ws_id.to_string(), RefreshedLoginStatus::Saved),
            ]
        );
        assert_eq!(current().await, newer);
        assert_eq!(
            send_numbered(&mut ws, 4, vec![login(ws_id.to_string(), &rotated)]).await,
            vec![(ws_id.to_string(), RefreshedLoginStatus::Stale)]
        );

        server_task.abort();
        env.db.close().await;
    }

    /// The `Close` frame `ws` receives next (`None` for one without a code).
    async fn next_close_code(ws: &mut NodeWs) -> Option<u16> {
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(msg)) = ws.next().await {
                if let WsMsg::Close(frame) = msg {
                    return frame.map(|f| u16::from(f.code));
                }
            }
            panic!("session ended without a Close frame");
        })
        .await
        .expect("session closed")
    }

    #[tokio::test]
    async fn sessions_that_keep_taking_over_a_node_are_told_they_were_superseded() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let node = "node-dup-1";
        let token = enrolled_token(&env, node).await;
        let (addr, server_task) = serve_app(&env).await;
        let mut current = connect_node(addr, &token).await.unwrap();
        hello(&mut current, node, &[], vec![], None).await;

        // A takeover or two can be one runner's own reconnect registering
        // before a stalled earlier attempt: the replaced session gets the
        // normal close, and its runner reconnects.
        for _ in 0..DUPLICATE_NODE_TAKEOVERS - 1 {
            let mut next = connect_node(addr, &token).await.unwrap();
            hello(&mut next, node, &[], vec![], None).await;
            assert_eq!(next_close_code(&mut current).await, Some(1000));
            current = next;
        }

        // More within the window mean two runners share the credential: the
        // replaced one is told why, so it stops instead of taking it back.
        let replaced_conn = env.state.node_leases.connection_id(node).unwrap();
        let mut newest = connect_node(addr, &token).await.unwrap();
        hello(&mut newest, node, &[], vec![], None).await;
        assert_eq!(
            next_close_code(&mut current).await,
            Some(vesper_node_proto::NODE_CLOSE_SUPERSEDED)
        );
        let newest_conn = env.state.node_leases.connection_id(node).unwrap();
        assert_ne!(newest_conn, replaced_conn);

        // The superseded session ending leaves the new one connected.
        send_frame(&mut newest, &heartbeat(node, vec![])).await;
        assert!(matches!(
            read_ws_frame(&mut newest).await,
            ServerFrame::HeartbeatAck { .. }
        ));
        assert_eq!(env.state.node_leases.connection_id(node), Some(newest_conn));

        // A session the server ends for another reason keeps the normal code.
        let _ = enrolled_token(&env, node).await;
        assert_eq!(next_close_code(&mut newest).await, Some(1000));

        server_task.abort();
        env.db.close().await;
    }

    #[tokio::test]
    async fn re_enrolling_ends_the_old_session_and_revoked_nodes_stay_revoked() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let node = "node-rotate-1";
        let old_token = enrolled_token(&env, node).await;
        let (addr, server_task) = serve_app(&env).await;
        let mut ws = connect_node(addr, &old_token).await.unwrap();
        hello(&mut ws, node, &[], vec![], None).await;

        // Re-enrolling the id rotates its credential and closes the session
        // that authenticated with the old one.
        let new_token = enrolled_token(&env, node).await;
        assert_ne!(new_token, old_token);
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(msg)) = ws.next().await {
                if matches!(msg, WsMsg::Close(_)) {
                    break;
                }
            }
        })
        .await
        .expect("old session closed");
        assert!(connect_node(addr, &old_token).await.is_err());
        let mut ws = connect_node(addr, &new_token).await.unwrap();
        hello(&mut ws, node, &[], vec![], None).await;

        // A revoked id cannot be brought back by enrolling it again.
        let del = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/api/v1/runner-nodes/{node}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            enroll_test_node(&env, node).await.status(),
            StatusCode::CONFLICT
        );
        assert!(connect_node(addr, &new_token).await.is_err());

        server_task.abort();
        env.db.close().await;
    }

    #[tokio::test]
    async fn a_node_can_only_pin_its_owners_chat_with_the_local_tui_capability() {
        let Some(env) = setup_test_app(true).await else {
            return;
        };
        let node = "node-tui-1";
        let token = enrolled_token(&env, node).await;
        let (addr, server_task) = serve_app(&env).await;
        let chat = env
            .state
            .runs
            .start_chat(
                env.user.workspace_id,
                env.user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Pinned".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let chat_id = chat.id.to_string();
        let pinned = |env: &TestApp| {
            env.state
                .node_leases
                .pinned_node_for_chat(env.user.workspace_id, &chat_id)
                .is_some()
        };

        // Without the capability the pin is ignored.
        let mut ws = connect_node(addr, &token).await.unwrap();
        hello(&mut ws, node, &[], vec![], Some(chat_id.clone())).await;
        assert!(!pinned(&env));
        disconnect(&env, ws, node).await;

        // A chat that does not exist in the workspace is refused too.
        let mut ws = connect_node(addr, &token).await.unwrap();
        hello(
            &mut ws,
            node,
            &[LOCAL_TUI_CAPABILITY],
            vec![],
            Some(Uuid::new_v4().to_string()),
        )
        .await;
        assert!(!pinned(&env));
        disconnect(&env, ws, node).await;

        // The enroller's own chat, from a local TUI node, is pinned.
        let mut ws = connect_node(addr, &token).await.unwrap();
        hello(
            &mut ws,
            node,
            &[LOCAL_TUI_CAPABILITY],
            vec![],
            Some(chat_id.clone()),
        )
        .await;
        assert!(pinned(&env));
        disconnect(&env, ws, node).await;

        server_task.abort();
        env.db.close().await;
    }

    #[tokio::test]
    async fn revoke_node_disconnects_in_flight_node_jobs_and_failed_checkpoint_is_not_persisted() {
        let Some(mut env) = setup_test_app(true).await else {
            return;
        };
        env.state.node_jobs = Arc::new(
            vesper_realtime::node_jobs::NodeJobDispatcher::new(Arc::clone(&env.state.node_leases))
                .with_reconnect_grace(Duration::from_millis(30)),
        );
        env.app = vesper_http_base::assemble(env.state.clone(), crate::router(), Vec::new());
        let node = "node-revoke-jobs";
        let token = enrolled_token(&env, node).await;
        let (addr, server_task) = serve_app(&env).await;
        let mut ws = connect_node(addr, &token).await.unwrap();
        hello(&mut ws, node, &["job:*"], vec![], None).await;

        // Dispatch an in-flight NodeJobRequest to `node-revoke-jobs`, then
        // revoke the node over HTTP: `on_node_disconnected` must abort the job
        // within the reconnect grace instead of hanging for the full timeout.
        let jobs = Arc::clone(&env.state.node_jobs);
        let ws_id_str = env.user.workspace_id.to_string();
        let job_fut = tokio::spawn(async move {
            jobs.dispatch_to_node(
                node,
                vesper_node_proto::NodeJobRequest {
                    job_id: "job-revoke-1".into(),
                    workspace_id: ws_id_str,
                    kind: vesper_node_proto::NodeJobKind::ReadWorkspaceFile,
                    payload: json!({"run_id": Uuid::new_v4(), "path": "README.md"}),
                    secrets: std::collections::BTreeMap::new(),
                },
                None,
                Duration::from_secs(10),
            )
            .await
        });
        let _ = read_ws_frame(&mut ws).await;

        let del = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/api/v1/runner-nodes/{node}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::NO_CONTENT);

        let err = tokio::time::timeout(Duration::from_secs(3), job_fut)
            .await
            .expect("job aborted promptly after node revocation")
            .expect("join job task")
            .expect_err("revoked node job must fail");
        assert!(
            matches!(err, vesper_realtime::node_jobs::NodeJobError::NodeDisconnected(ref id) if id == node),
            "expected NodeDisconnected({node}), got {err:?}"
        );

        // Also verify `persist_turn_completion` does not clobber a recorded
        // `checkpoint_error` with an unpushed `checkpoint_branch`.
        let chat = env
            .state
            .runs
            .start_chat(
                env.user.workspace_id,
                env.user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Checkpoint failure guard".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) \
             VALUES ($1, 'https://github.com/acme/vesper.git', '.')",
        )
        .bind(chat.id)
        .execute(&env.db.pool)
        .await
        .unwrap();
        let mut msg = vesper_runner::runs::chat::ChatMessageInput::default();
        msg.body = "hello".into();
        env.state
            .runs
            .post_chat_message(env.user.workspace_id, env.user.id, chat.id, msg)
            .await
            .unwrap();
        let run_id: Uuid =
            sqlx::query_scalar("SELECT current_run_id FROM chat_sessions WHERE id = $1")
                .bind(chat.id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        let turn_id: Uuid =
            sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1 AND seq = 1")
                .bind(run_id)
                .fetch_one(&env.db.pool)
                .await
                .unwrap();

        qrunner::set_run_checkpoint_error(&env.db.pool, Some("remote rejected push"), run_id)
            .await
            .unwrap();
        persist_turn_completion(
            &env.db.pool,
            &env.state.runs,
            &env.state.blobs,
            None,
            &CompletedNodeTurn {
                node_id: node.into(),
                workspace_id: env.user.workspace_id,
                turn_id: turn_id.to_string(),
                run_id: run_id.to_string(),
                chat_id: Some(chat.id.to_string()),
                lease_id: "lease-cp-err".into(),
                session_id: Some("sess-ok".into()),
                exit_code: Some(0),
                usage: RunnerTurnUsage::default(),
                final_text: "Done.".into(),
                checkpoint_branch: Some("refs/vesper/checkpoints/chat/unpushed".into()),
                error: None,
            },
        )
        .await
        .unwrap();

        let after = qruns::get_run(&env.db.pool, run_id, env.user.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            after.checkpoint_branch.is_none(),
            "unpushed checkpoint ref must not be stored when checkpoint_error is present"
        );
        assert_eq!(
            after.checkpoint_error.as_deref(),
            Some("remote rejected push")
        );

        // Non-chat runs must likewise preserve `checkpoint_error` rather than
        // clearing it when `TurnComplete` echoes the unpushed `checkpoint_branch`.
        let (wf_run, wf_turn) = running_turn(&env, "cp-err-workflow").await;
        qrunner::set_run_checkpoint_error(&env.db.pool, Some("non-chat push failed"), wf_run)
            .await
            .unwrap();
        persist_turn_completion(
            &env.db.pool,
            &env.state.runs,
            &env.state.blobs,
            None,
            &CompletedNodeTurn {
                node_id: node.into(),
                workspace_id: env.user.workspace_id,
                turn_id: wf_turn.to_string(),
                run_id: wf_run.to_string(),
                chat_id: None,
                lease_id: "lease-wf-cp-err".into(),
                session_id: Some("sess-wf".into()),
                exit_code: Some(0),
                usage: RunnerTurnUsage::default(),
                final_text: "Workflow done.".into(),
                checkpoint_branch: Some("refs/vesper/checkpoints/wf/unpushed".into()),
                error: None,
            },
        )
        .await
        .unwrap();
        let wf_after = qruns::get_run(&env.db.pool, wf_run, env.user.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert!(wf_after.checkpoint_branch.is_none());
        assert_eq!(
            wf_after.checkpoint_error.as_deref(),
            Some("non-chat push failed")
        );

        server_task.abort();
        env.db.close().await;
    }

    #[tokio::test]
    async fn fresh_boot_clears_draining_but_preserves_cordoned_and_reconnect_draining() {
        let Some(env) = setup_test_app(false).await else {
            return;
        };
        let minted = mint_enrollment_token(
            &env.db.pool,
            &MintEnrollmentTokenParams {
                workspace_id: env.user.workspace_id,
                created_by_user_id: Some(env.user.id),
                label: "Rollout Test".into(),
                ttl: None,
            },
        )
        .await
        .unwrap();
        let redeemed = redeem_enrollment_token(
            &env.db.pool,
            &minted.plaintext_token,
            &RedeemEnrollmentParams {
                node_id: "vesper-runner-0".into(),
                name: "vesper-runner-0".into(),
                hostname: "vesper-runner-0".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["host".into()],
                capabilities: vec![],
                slot_limit: 2,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: vec![],
                disk_stats: json!({}),
                sandbox_kind: "none".into(),
                resource_stats: json!({}),
                version: "0.9.35".into(),
            },
        )
        .await
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let app_for_server = env.app.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app_for_server).await;
        });

        let connect = |fresh_boot: bool| {
            let token = redeemed.node_token.clone();
            async move {
                let mut ws_req = format!("ws://{addr}{RUNNER_NODE_WS_PATH}")
                    .into_client_request()
                    .unwrap();
                ws_req.headers_mut().insert(
                    header::AUTHORIZATION,
                    format!("Bearer {token}").parse().unwrap(),
                );
                let (mut ws, _) = connect_async(ws_req).await.unwrap();
                let hello = ClientFrame::NodeHello {
                    protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                    node_id: "vesper-runner-0".into(),
                    name: "vesper-runner-0".into(),
                    hostname: "vesper-runner-0".into(),
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    backends: vec!["host".into()],
                    capabilities: vec![],
                    slot_limit: 2,
                    active_slots: 0,
                    power_state: NodePowerState::Ac,
                    ac_only: false,
                    tailscale_addrs: vec![],
                    disk_stats: NodeDiskStats::default(),
                    sandbox_kind: Default::default(),
                    resources: Default::default(),
                    version: "0.9.35".into(),
                    pinned_chat_id: None,
                    running_leases: vec![],
                    fresh_boot,
                };
                ws.send(WsMsg::Text(serde_json::to_string(&hello).unwrap().into()))
                    .await
                    .unwrap();
                let welcome = read_ws_frame(&mut ws).await;
                (ws, welcome)
            }
        };

        // 1. Pre-stop drain followed by fresh pod boot -> auto-activates to Active.
        set_node_admin_state(
            &env.db.pool,
            env.user.workspace_id,
            "vesper-runner-0",
            "draining",
        )
        .await
        .unwrap();
        let (mut ws1, welcome1) = connect(true).await;
        assert!(matches!(
            welcome1,
            ServerFrame::Welcome {
                admin_state: NodeAdminState::Active,
                ..
            }
        ));
        let db_state: String =
            sqlx::query_scalar("SELECT state FROM runner_nodes WHERE id = 'vesper-runner-0'")
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(db_state, "active");
        let _ = ws1.close(None).await;

        // 2. Admin drains a live process, then it reconnects in-process (fresh_boot: false) -> stays Draining.
        set_node_admin_state(
            &env.db.pool,
            env.user.workspace_id,
            "vesper-runner-0",
            "draining",
        )
        .await
        .unwrap();
        let (mut ws2, welcome2) = connect(false).await;
        assert!(matches!(
            welcome2,
            ServerFrame::Welcome {
                admin_state: NodeAdminState::Draining,
                ..
            }
        ));
        let db_state: String =
            sqlx::query_scalar("SELECT state FROM runner_nodes WHERE id = 'vesper-runner-0'")
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(db_state, "draining");
        let _ = ws2.close(None).await;

        // 3. Cordoned node stays Cordoned even on fresh_boot: true.
        set_node_admin_state(
            &env.db.pool,
            env.user.workspace_id,
            "vesper-runner-0",
            "cordoned",
        )
        .await
        .unwrap();
        let (mut ws3, welcome3) = connect(true).await;
        assert!(matches!(
            welcome3,
            ServerFrame::Welcome {
                admin_state: NodeAdminState::Cordoned,
                ..
            }
        ));
        let db_state: String =
            sqlx::query_scalar("SELECT state FROM runner_nodes WHERE id = 'vesper-runner-0'")
                .fetch_one(&env.db.pool)
                .await
                .unwrap();
        assert_eq!(db_state, "cordoned");
        let _ = ws3.close(None).await;

        server_task.abort();
        env.db.close().await;
    }
}
