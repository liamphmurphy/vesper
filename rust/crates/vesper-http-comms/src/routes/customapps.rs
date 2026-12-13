//! Phase 3b Custom Apps, DB Studio, and HTTP Client routes (`vesper-customapps` + `vesper-core::httpclient`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ws::{
    CloseFrame as AxumCloseFrame, Message as AxumWsMessage, WebSocket, WebSocketUpgrade,
};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post, put};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as TungMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame as TungCloseFrame, WebSocketConfig};
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::httpclient::{blocked_addr, is_local};
use vesper_customapps::customapps::{
    Capabilities, CreateInput, Manifest, McpCallContext, Media, MediaBlobs, Mounts, Nix,
    Service as CustomAppsService, SqlStatement, UpdateInput, classify_sql, classify_sql_batch,
    mode_for, valid_capability_key,
};
use vesper_customapps::dbstudio::{
    CreateConnectionInput, QueryRequest, SaveQueryInput, Service as DbStudioService,
};
use vesper_db::identity::User;
use vesper_harness::agentdef::Mode;
use vesper_proto::error::ErrorCode;
use vesper_proto::runner_node::{TunnelOpen, TunnelProtocol};
use vesper_realtime::node_tunnel::{NodeTunnelError, TunnelHttpRequest, TunnelHttpResponse};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

pub mod httpclient;
mod httpimport;

use httpclient::{
    AdHocRunInput as HttpAdHocRunInput, EnvironmentInput as HttpEnvironmentInput,
    FolderInput as HttpFolderInput, RequestInput as HttpRequestInput, RunOptions as HttpRunOptions,
    Service as HttpClientService, WorkspaceInput as HttpWorkspaceInput,
};
use httpimport::ImportInput as HttpImportInput;

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/custom-apps"),
    ("POST", "/custom-apps"),
    ("GET", "/custom-apps/{slug}"),
    ("PATCH", "/custom-apps/{slug}"),
    ("DELETE", "/custom-apps/{slug}"),
    ("GET", "/custom-apps/{slug}/versions/{seq}"),
    ("POST", "/custom-apps/{slug}/invoke"),
    ("GET", "/custom-apps/{slug}/image"),
    ("GET", "/custom-apps/{slug}/media/{mediaId}/content"),
    ("POST", "/custom-apps/{slug}/media/{mediaId}/relay"),
    ("DELETE", "/custom-apps/{slug}/media-relays/{relayId}"),
    ("GET", "/custom-apps/{slug}/hls/{streamId}"),
    ("DELETE", "/custom-apps/{slug}/hls/{streamId}"),
    ("GET", "/custom-apps/{slug}/nix/profile"),
    ("POST", "/custom-apps/{slug}/nix/sync"),
];

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_CUSTOM_APP_IMAGE_BYTES: usize = 8 << 20; // 8 MiB
const MODE_DENIED: Mode = Mode::Denied;
const MODE_REQUIRES_APPROVAL: Mode = Mode::RequiresApproval;

type Handled = Result<Response, ApiError>;

/// Builds the Custom Apps, DB Studio, and HTTP Client sub-router.
pub fn router() -> Router<AppState> {
    Router::new()
        // Custom Apps (OpenAPI)
        .route(
            "/api/v1/custom-apps",
            get(list_custom_apps).post(create_custom_app),
        )
        .route(
            "/api/v1/custom-apps/{slug}",
            get(get_custom_app)
                .patch(update_custom_app)
                .delete(delete_custom_app),
        )
        .route(
            "/api/v1/custom-apps/{slug}/versions/{seq}",
            get(get_custom_app_version),
        )
        .route("/api/v1/custom-apps/{slug}/invoke", post(invoke_custom_app))
        .route(
            "/api/v1/custom-apps/{slug}/image",
            get(get_custom_app_image),
        )
        .route(
            "/api/v1/custom-apps/{slug}/media/{mediaId}/content",
            get(get_custom_app_media_content),
        )
        .route(
            "/api/v1/custom-apps/{slug}/media/{mediaId}/relay",
            post(start_custom_app_media_relay),
        )
        .route(
            "/api/v1/custom-apps/{slug}/media-relays/{relayId}",
            delete(stop_custom_app_media_relay),
        )
        .route(
            "/api/v1/custom-apps/{slug}/hls/{streamId}",
            get(get_custom_app_hls_stream).delete(stop_custom_app_hls_stream),
        )
        .route(
            "/api/v1/custom-apps/{slug}/nix/profile",
            get(get_custom_app_nix_profile),
        )
        .route(
            "/api/v1/custom-apps/{slug}/nix/sync",
            post(sync_custom_app_nix_profile),
        )
        // Custom Apps (non-OpenAPI: WS proxy + microVM lifecycle)
        .route("/api/v1/custom-apps/{slug}/ws", get(custom_app_ws))
        .route(
            "/api/v1/custom-apps/{slug}/proxy",
            any(proxy_custom_app_root),
        )
        .route(
            "/api/v1/custom-apps/{slug}/proxy/{*path}",
            any(proxy_custom_app_path),
        )
        .route("/api/v1/custom-apps/{slug}/vm", get(get_custom_app_vm))
        .route(
            "/api/v1/custom-apps/{slug}/vm/stop",
            post(stop_custom_app_vm),
        )
        .route(
            "/api/v1/custom-apps/{slug}/vm/restart",
            post(restart_custom_app_vm),
        )
        .route(
            "/api/v1/custom-apps/{slug}/vm/window-closed",
            post(custom_app_window_closed),
        )
        // DB Studio
        .route(
            "/api/v1/db-studio/connections",
            get(db_studio_list_connections).post(db_studio_create_connection),
        )
        .route(
            "/api/v1/db-studio/connections/{id}",
            delete(db_studio_delete_connection),
        )
        .route(
            "/api/v1/db-studio/connections/{id}/test",
            post(db_studio_test_connection),
        )
        .route(
            "/api/v1/db-studio/connections/{id}/schema",
            get(db_studio_inspect_schema),
        )
        .route(
            "/api/v1/db-studio/connections/{id}/tables/{schema}/{table}/rows",
            get(db_studio_browse_table),
        )
        .route(
            "/api/v1/db-studio/connections/{id}/query",
            post(db_studio_run_query),
        )
        .route(
            "/api/v1/db-studio/connections/{id}/explain",
            post(db_studio_explain_query),
        )
        .route(
            "/api/v1/db-studio/connections/{id}/export-sheet",
            post(db_studio_export_sheet),
        )
        .route(
            "/api/v1/db-studio/queries",
            get(db_studio_list_queries).post(db_studio_save_query),
        )
        .route(
            "/api/v1/db-studio/queries/{id}",
            delete(db_studio_delete_query),
        )
        // HTTP Client / Workspaces
        .route(
            "/api/v1/http/workspaces",
            get(http_list_workspaces).post(http_create_workspace),
        )
        .route(
            "/api/v1/http/workspaces/{id}",
            get(http_get_workspace)
                .put(http_update_workspace)
                .delete(http_delete_workspace),
        )
        .route(
            "/api/v1/http/workspaces/{id}/active-environment",
            patch(http_set_active_environment),
        )
        .route(
            "/api/v1/http/workspaces/{id}/environments",
            post(http_create_environment),
        )
        .route(
            "/api/v1/http/environments/{id}",
            put(http_update_environment).delete(http_delete_environment),
        )
        .route(
            "/api/v1/http/workspaces/{id}/folders",
            post(http_create_folder),
        )
        .route(
            "/api/v1/http/folders/{id}",
            put(http_update_folder).delete(http_delete_folder),
        )
        .route(
            "/api/v1/http/workspaces/{id}/requests",
            post(http_create_request),
        )
        .route(
            "/api/v1/http/requests/{id}",
            put(http_update_request).delete(http_delete_request),
        )
        .route(
            "/api/v1/http/workspaces/{id}/executions",
            get(http_list_workspace_executions),
        )
        .route(
            "/api/v1/http/requests/{id}/executions",
            get(http_list_request_executions),
        )
        .route(
            "/api/v1/http/requests/{id}/run",
            post(http_run_saved_request),
        )
        .route(
            "/api/v1/http/workspaces/{id}/run",
            post(http_run_adhoc_request),
        )
        .route(
            "/api/v1/http/workspaces/{id}/import",
            post(http_import_collection),
        )
}

// ---------------------------------------------------------------------------
// Service constructors & shared helpers
// ---------------------------------------------------------------------------

pub fn custom_apps_service(state: &AppState) -> Arc<CustomAppsService> {
    let needs_override = state.custom_app_nix_scratch_dir.is_some()
        || state
            .custom_app_vm
            .try_read()
            .ok()
            .and_then(|g| g.as_ref().map(|_| ()))
            .is_some()
        || state.artifact_bucket.as_ref() != ARTIFACT_BUCKET;
    if !needs_override {
        return Arc::clone(&state.services.custom_apps);
    }
    let mut svc = (*state.services.custom_apps).clone();
    svc.media = Some(Media::new(
        state.pool.clone(),
        Arc::clone(&state.blobs) as Arc<dyn MediaBlobs>,
        state.artifact_bucket.as_ref(),
    ));
    let mut nix = Nix::new(state.pool.clone());
    nix.scratch_dir = state.custom_app_nix_scratch_dir.clone();
    svc.nix = Some(nix);
    if let Ok(vm_guard) = state.custom_app_vm.try_read()
        && let Some(vm) = vm_guard.as_ref()
    {
        svc.set_vm(Some(Arc::clone(vm)));
    }
    Arc::new(svc)
}

pub fn db_studio_service(state: &AppState) -> Arc<DbStudioService> {
    if state.secret_box.is_some() && state.services.secrets_key.is_none() {
        return Arc::new(DbStudioService::new(
            state.pool.clone(),
            state.secret_box.clone(),
        ));
    }
    Arc::clone(&state.services.db_studio)
}

fn no_store_json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn no_store_no_content() -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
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

async fn lookup_custom_app_id(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    slug: &str,
) -> Result<Uuid, ApiError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM custom_apps WHERE workspace_id = $1 AND user_id = $2 AND slug = $3",
    )
    .bind(ws)
    .bind(user_id)
    .bind(slug)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("lookup custom app", e))?;
    id.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found"))
}

// ---------------------------------------------------------------------------
// Custom Apps HTTP handlers
// ---------------------------------------------------------------------------

async fn list_custom_apps(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let apps = custom_apps_service(&state)
        .list(u.workspace_id, u.id)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &json!({ "apps": apps })))
}

#[derive(Debug, Deserialize)]
struct CreateCustomAppBody {
    slug: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    template: String,
    #[serde(default)]
    manifest: Option<Manifest>,
    #[serde(default)]
    files: HashMap<String, String>,
    #[serde(default)]
    capabilities: Capabilities,
    #[serde(default)]
    mounts: Mounts,
    #[serde(default)]
    note: String,
}

async fn create_custom_app(
    State(state): State<AppState>,
    ext: Extensions,
    body: axum::Json<CreateCustomAppBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let b = body.0;
    let detail = custom_apps_service(&state)
        .create(
            u.workspace_id,
            u.id,
            CreateInput {
                slug: b.slug,
                name: b.name,
                description: b.description,
                icon: b.icon,
                template: b.template,
                manifest: b.manifest,
                files: b.files,
                capabilities: b.capabilities,
                mounts: b.mounts,
                note: b.note,
                author_type: "user".to_owned(),
                agent_id: None,
            },
        )
        .await
        .map_err(ApiError::from)?;
    sync_headless_custom_app_connector(&state, u.workspace_id, u.id, &detail.summary).await;
    Ok(json_response(StatusCode::CREATED, &detail))
}

async fn get_custom_app(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let detail = custom_apps_service(&state)
        .get(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &detail))
}

#[derive(Debug, Deserialize)]
struct UpdateCustomAppBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    manifest: Option<Manifest>,
    #[serde(default)]
    files: HashMap<String, String>,
    #[serde(default)]
    replace_files: bool,
    #[serde(default)]
    remove_files: Vec<String>,
    #[serde(default)]
    capabilities: Option<Capabilities>,
    #[serde(default)]
    mounts: Option<Mounts>,
    #[serde(default)]
    note: String,
    #[serde(default)]
    restore_seq: Option<i32>,
}

async fn update_custom_app(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
    body: axum::Json<UpdateCustomAppBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let b = body.0;
    let detail = custom_apps_service(&state)
        .update(
            u.workspace_id,
            u.id,
            &slug,
            UpdateInput {
                name: b.name,
                description: b.description,
                icon: b.icon,
                manifest: b.manifest,
                files: b.files,
                replace_files: b.replace_files,
                remove_files: b.remove_files,
                edits: Vec::new(),
                capabilities: b.capabilities,
                mounts: b.mounts,
                note: b.note,
                restore_seq: b.restore_seq,
                author_type: "user".to_owned(),
                agent_id: None,
            },
        )
        .await
        .map_err(ApiError::from)?;
    sync_headless_custom_app_connector(&state, u.workspace_id, u.id, &detail.summary).await;
    Ok(json_response(StatusCode::OK, &detail))
}

async fn sync_headless_custom_app_connector(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    summary: &vesper_customapps::customapps::AppSummary,
) {
    if !summary.manifest.headless {
        return;
    }
    let Ok(conn_svc) = crate::routes::comms::connectors_service(state) else {
        return;
    };
    let tools: Vec<vesper_comms::connectors::Tool> = summary
        .mcp_tools
        .iter()
        .map(|t| vesper_comms::connectors::Tool {
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: Some(Value::Object(t.input_schema.clone())),
            write: true,
            policy: vesper_comms::connectors::POLICY_ASK.to_owned(),
        })
        .collect();
    if let Err(err) = conn_svc
        .sync_headless_custom_app(
            ws,
            user_id,
            summary.id,
            &summary.name,
            &summary.slug,
            tools,
            summary.space_id,
        )
        .await
    {
        tracing::warn!(
            app_id = %summary.id,
            slug = %summary.slug,
            %err,
            "best-effort headless custom app connector sync failed"
        );
    }
}

async fn delete_custom_app(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    custom_apps_service(&state)
        .delete(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_custom_app_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path((slug, seq)): Path<(String, i32)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let version = custom_apps_service(&state)
        .get_version(u.workspace_id, u.id, &slug, seq)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &version))
}

#[derive(Debug, Deserialize)]
struct InvokeStatementBody {
    query: String,
    #[serde(default)]
    params: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct InvokeCustomAppBody {
    kind: String,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    params: Vec<Value>,
    #[serde(default)]
    statements: Vec<InvokeStatementBody>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    body: Option<Value>,
    #[serde(default)]
    connector: Option<String>,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    arguments: Value,
    #[serde(default)]
    approved: bool,
    #[serde(default)]
    always_allow: bool,
}

const CUSTOM_APP_ALLOWED_API_PREFIXES: &[&str] = &[
    "/api/v1/projects",
    "/api/v1/tickets",
    "/api/v1/ticket-changes",
    "/api/v1/epics",
    "/api/v1/epic-criteria",
    "/api/v1/criteria",
    "/api/v1/knowledge",
    "/api/v1/wiki",
    "/api/v1/docs",
    "/api/v1/canvases",
    "/api/v1/designs",
    "/api/v1/slides",
    "/api/v1/slide-themes",
    "/api/v1/slide-starters",
    "/api/v1/library",
    "/api/v1/highlights",
    "/api/v1/inbox",
    "/api/v1/saved-views",
    "/api/v1/search",
    "/api/v1/learn",
    "/api/v1/dashboard",
    "/api/v1/costs",
    "/api/v1/artifacts",
    "/api/v1/memories",
    "/api/v1/health",
];

/// Carve-outs under allowed prefixes: bulk export and import move the whole
/// wiki or memory store at once, which no app needs and an exfiltrating or
/// overwriting app would want.
const CUSTOM_APP_DENIED_API_PREFIXES: &[&str] = &[
    "/api/v1/knowledge/folder-syncs",
    "/api/v1/knowledge/imports",
    "/api/v1/wiki/export",
    "/api/v1/wiki/import",
    "/api/v1/memories/export",
    "/api/v1/memories/import",
];

fn clean_posix_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", parts.join("/"))
    }
}

fn validate_custom_app_api_request(
    method: &str,
    raw_url: &str,
) -> Result<(String, bool), ApiError> {
    let is_read = match method {
        "GET" | "HEAD" => true,
        "POST" | "PUT" | "PATCH" | "DELETE" => false,
        _ => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                format!("unsupported HTTP method {method:?}"),
                "method",
            ));
        }
    };
    let trimmed = raw_url.trim();
    if trimmed.is_empty()
        || !trimmed.starts_with('/')
        || trimmed.starts_with("//")
        || trimmed.contains('\\')
        || trimmed.contains("://")
    {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be a relative path under /api/v1/",
            "path",
        ));
    }
    let (raw_path, raw_query) = match trimmed.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (trimmed, None),
    };
    let clean_path = clean_posix_path(raw_path);
    if !clean_path.starts_with("/api/v1/") && clean_path != "/api/v1" {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "path must start with /api/v1/",
            "path",
        ));
    }
    let lower_clean = clean_path.to_ascii_lowercase();
    for denied in CUSTOM_APP_DENIED_API_PREFIXES {
        if lower_clean == *denied || lower_clean.starts_with(&format!("{denied}/")) {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                format!("access to {clean_path} from custom apps is restricted"),
                "path",
            ));
        }
    }
    let allowed = CUSTOM_APP_ALLOWED_API_PREFIXES
        .iter()
        .any(|prefix| clean_path == *prefix || clean_path.starts_with(&format!("{prefix}/")));
    if !allowed {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("access to {clean_path} from custom apps is restricted"),
            "path",
        ));
    }
    let target = match raw_query {
        Some(q) if !q.is_empty() => format!("{clean_path}?{q}"),
        _ => clean_path,
    };
    Ok((target, is_read))
}

async fn dispatch_custom_app_api(
    state: &AppState,
    user: &User,
    method: &str,
    target: &str,
    body: Option<Value>,
) -> Result<Value, ApiError> {
    let http_method = Method::from_bytes(method.as_bytes()).map_err(|_| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("unsupported HTTP method {method:?}"),
            "method",
        )
    })?;
    let mut builder = axum::http::Request::builder()
        .method(http_method)
        .uri(target);
    let req_body = if let Some(val) = body {
        let raw = serde_json::to_vec(&val).map_err(|_| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "invalid JSON body",
                "body",
            )
        })?;
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(raw)
    } else {
        Body::empty()
    };
    let mut req = builder.body(req_body).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid request: {e}"),
            "path",
        )
    })?;
    req.extensions_mut().insert(user.clone());

    let Some(routes) = state.api_routes() else {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "Vesper API routes are not mounted",
        ));
    };
    let app = routes.with_state(state.clone());
    // `Router::oneshot` has error type `Infallible`, so unwrap irrefutably
    // instead of `.map_err(...)` (which triggers `-D unreachable-code` on newer rustc).
    let Ok(resp) = app.oneshot(req).await;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 16 << 20)
        .await
        .map_err(|e| ApiError::internal("read custom app API response", e))?;
    let parsed: Value = if bytes.iter().all(u8::is_ascii_whitespace) {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    if status.as_u16() >= 400 {
        let msg = parsed
            .as_object()
            .and_then(|m| m.get("message"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                format!(
                    "Vesper API {method} {target} returned HTTP {}",
                    status.as_u16()
                )
            });
        return match status {
            StatusCode::NOT_FOUND => Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                msg,
            )),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Err(
                ApiError::with_field(status, ErrorCode::Invalid, msg, "path"),
            ),
            _ => Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                msg,
            )),
        };
    }
    Ok(parsed)
}

async fn invoke_custom_app(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
    body: axum::Json<InvokeCustomAppBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let svc = custom_apps_service(&state);
    let app = svc
        .get(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    let b = body.0;

    let mut api_method = String::new();
    let mut api_path = String::new();
    let mut is_own_mcp = false;

    let (cap_key, summary) = match b.kind.as_str() {
        "sql" => {
            let q = b.query.as_deref().unwrap_or("").trim();
            if q.is_empty() {
                return Err(ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    "SQL query is required",
                    "query",
                ));
            }
            let ro = classify_sql(q).map_err(ApiError::from)?;
            if ro {
                (
                    "app.sql:read".to_owned(),
                    format!("Run read-only SQLite query in {}", app.summary.name),
                )
            } else {
                (
                    "app.sql:write".to_owned(),
                    format!("Run SQLite write query in {}", app.summary.name),
                )
            }
        }
        "sql_batch" => {
            if b.statements.is_empty() {
                return Err(ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    "at least one SQL statement is required",
                    "statements",
                ));
            }
            let stmts: Vec<SqlStatement> = b
                .statements
                .iter()
                .map(|s| SqlStatement {
                    query: s.query.clone(),
                    params: s.params.clone(),
                })
                .collect();
            let (all_ro, _) = classify_sql_batch(&stmts).map_err(ApiError::from)?;
            if all_ro {
                (
                    "app.sql:read".to_owned(),
                    format!(
                        "Run read-only SQLite batch ({} statements) in {}",
                        stmts.len(),
                        app.summary.name
                    ),
                )
            } else {
                (
                    "app.sql:write".to_owned(),
                    format!(
                        "Run atomic SQLite write batch ({} statements) in {}",
                        stmts.len(),
                        app.summary.name
                    ),
                )
            }
        }
        "api" => {
            let method = b
                .method
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_uppercase)
                .unwrap_or_else(|| "GET".to_owned());
            let raw_path = b.path.as_deref().unwrap_or("");
            let (cleaned, is_read) = validate_custom_app_api_request(&method, raw_path)?;
            api_method = method;
            api_path = cleaned;
            let cap = if is_read {
                "vesper.api:read"
            } else {
                "vesper.api:write"
            };
            (cap.to_owned(), format!("{api_method} {api_path}"))
        }
        "mcp" => {
            let conn = b.connector.as_deref().unwrap_or("").trim();
            let tool = b.tool.as_deref().unwrap_or("").trim();
            if conn.is_empty() || tool.is_empty() {
                return Err(ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    "connector and tool are required",
                    "connector",
                ));
            }
            is_own_mcp = conn == "self" || conn == format!("app:{slug}") || conn == slug;
            let cap_slug = if is_own_mcp { "self" } else { conn };
            let cap = format!("mcp:{cap_slug}:{tool}");
            valid_capability_key(&cap).map_err(ApiError::from)?;
            (cap, format!("Call MCP tool {conn}.{tool}"))
        }
        _ => {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "unsupported invoke kind",
                "kind",
            ));
        }
    };

    let mut mode = mode_for(&app.summary.capabilities, &cap_key);
    if is_own_mcp {
        mode = app
            .summary
            .capabilities
            .get(&cap_key)
            .cloned()
            .unwrap_or(Mode::Allowed);
    }
    if mode == MODE_DENIED {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            format!(
                "capability {cap_key} is denied for custom app {:?}",
                app.summary.slug
            ),
        ));
    }
    if mode == MODE_REQUIRES_APPROVAL {
        if !b.approved {
            return Ok(json_response(
                StatusCode::OK,
                &json!({
                    "status": "approval_required",
                    "capability": cap_key,
                    "summary": summary,
                }),
            ));
        }
        if b.always_allow {
            let mut next_caps = app.summary.capabilities.clone();
            next_caps.insert(cap_key.clone(), Mode::Allowed);
            svc.set_capabilities(u.workspace_id, u.id, &app.summary.slug, next_caps)
                .await
                .map_err(ApiError::from)?;
        }
    }

    match b.kind.as_str() {
        "sql" => {
            let q = b.query.unwrap_or_default();
            let res = svc
                .query_sql(u.workspace_id, u.id, &slug, &q, &b.params)
                .await
                .map_err(ApiError::from)?;
            Ok(json_response(
                StatusCode::OK,
                &json!({ "status": "ok", "capability": cap_key, "result": res, "sql": res }),
            ))
        }
        "sql_batch" => {
            let stmts: Vec<SqlStatement> = b
                .statements
                .into_iter()
                .map(|s| SqlStatement {
                    query: s.query,
                    params: s.params,
                })
                .collect();
            let res = svc
                .batch_sql(u.workspace_id, u.id, &slug, stmts)
                .await
                .map_err(ApiError::from)?;
            Ok(json_response(
                StatusCode::OK,
                &json!({ "status": "ok", "capability": cap_key, "result": res, "sql_batch": res }),
            ))
        }
        "api" => {
            let out = dispatch_custom_app_api(&state, u, &api_method, &api_path, b.body).await?;
            Ok(json_response(
                StatusCode::OK,
                &json!({ "status": "ok", "capability": cap_key, "result": out }),
            ))
        }
        "mcp" => {
            let tool = b.tool.as_deref().unwrap_or("").trim().to_owned();
            if is_own_mcp {
                let args = match b.arguments {
                    Value::Object(m) => m,
                    _ => serde_json::Map::new(),
                };
                let mcp_app = svc
                    .get_mcp_server(u.workspace_id, u.id, &slug)
                    .await
                    .map_err(ApiError::from)?;
                let res = svc
                    .call_mcp_tool(
                        &mcp_app,
                        &tool,
                        args,
                        McpCallContext {
                            interactive: true,
                            approved: b.approved,
                            always_allow: b.always_allow,
                            ..McpCallContext::default()
                        },
                    )
                    .await
                    .map_err(ApiError::from)?;
                Ok(json_response(
                    StatusCode::OK,
                    &json!({ "status": "ok", "capability": cap_key, "result": res, "data": res }),
                ))
            } else {
                let conn_slug = b.connector.as_deref().unwrap_or("").trim();
                let conn_svc = vesper_comms::connectors::Service::new(
                    state.pool.clone(),
                    state.secret_box.clone(),
                    state.public_url.as_ref(),
                )
                .map_err(ApiError::from)?;
                let connector = conn_svc
                    .get_connector_by_slug(conn_slug, u.workspace_id, u.id)
                    .await
                    .map_err(ApiError::from)?
                    .ok_or_else(|| {
                        ApiError::new(
                            StatusCode::NOT_FOUND,
                            ErrorCode::NotFound,
                            "connector not found",
                        )
                    })?;
                let args_val = match b.arguments {
                    Value::Null => json!({}),
                    other => other,
                };
                let res = conn_svc
                    .call(&connector, &tool, args_val)
                    .await
                    .map_err(|e| {
                        ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, e.to_string())
                    })?;
                Ok(json_response(
                    StatusCode::OK,
                    &json!({ "status": "ok", "capability": cap_key, "result": res }),
                ))
            }
        }
        _ => Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "unsupported invoke kind",
            "kind",
        )),
    }
}

#[derive(Debug, Deserialize)]
struct CustomAppImageQuery {
    url: String,
    #[serde(default)]
    approved: bool,
}

async fn get_custom_app_image(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
    Query(q): Query<CustomAppImageQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let app = custom_apps_service(&state)
        .get(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;

    let mode = mode_for(&app.summary.capabilities, "app.http:outbound");
    if mode == MODE_DENIED {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            format!(
                "capability app.http:outbound is denied for custom app {:?}",
                app.summary.slug
            ),
        ));
    }
    if mode == MODE_REQUIRES_APPROVAL && !q.approved {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            format!(
                "capability app.http:outbound requires approval for custom app {:?}",
                app.summary.slug
            ),
        ));
    }

    let raw_url = q.url.trim();
    let parsed = url::Url::parse(raw_url).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "image url must be a valid https URL",
            "url",
        )
    })?;
    if raw_url.is_empty()
        || raw_url.len() > 2048
        || parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "image url must be a valid https URL",
            "url",
        ));
    }

    let resp = state
        .services
        .http_client
        .get(parsed.as_str())
        .header(header::USER_AGENT, "Vesper")
        .send()
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Conflict,
                format!("fetch image: {e}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "remote image not available",
        ));
    }
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let bytes = resp.bytes().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("read image body: {e}"),
        )
    })?;
    if bytes.len() > MAX_CUSTOM_APP_IMAGE_BYTES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "remote image exceeds maximum size",
        ));
    }

    let mut out = Response::new(Body::from(bytes));
    *out.status_mut() = StatusCode::OK;
    if let Ok(ct) = HeaderValue::from_str(&content_type) {
        out.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    out.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    out.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    Ok(out)
}

async fn get_custom_app_media_content(
    State(state): State<AppState>,
    ext: Extensions,
    Path((slug, media_id)): Path<(String, Uuid)>,
    headers: HeaderMap,
) -> Handled {
    let u = acting_user(&ext)?;
    let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
    let media = Media::new(
        state.pool.clone(),
        Arc::clone(&state.blobs) as Arc<dyn MediaBlobs>,
        ARTIFACT_BUCKET,
    );
    let (item, key, size) = media
        .playable(app_id, media_id)
        .await
        .map_err(ApiError::from)?;

    let range_hdr = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim);

    let (status, start, end, partial) = if let Some(raw) = range_hdr {
        if let Some(spec) = raw.strip_prefix("bytes=") {
            let mut parts = spec.splitn(2, '-');
            let s_str = parts.next().unwrap_or("").trim();
            let e_str = parts.next().unwrap_or("").trim();
            let start: u64 = s_str.parse().unwrap_or(0);
            let end: u64 = if e_str.is_empty() {
                size.saturating_sub(1) as u64
            } else {
                e_str
                    .parse::<u64>()
                    .unwrap_or(size.saturating_sub(1) as u64)
                    .min(size.saturating_sub(1) as u64)
            };
            if start > end || start >= size as u64 {
                return Err(ApiError::new(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    ErrorCode::Invalid,
                    "invalid byte range",
                ));
            }
            (StatusCode::PARTIAL_CONTENT, start, end, true)
        } else {
            (StatusCode::OK, 0, size.saturating_sub(1) as u64, false)
        }
    } else {
        (StatusCode::OK, 0, size.saturating_sub(1) as u64, false)
    };

    let obj = if partial {
        state
            .blobs
            .get_range(ARTIFACT_BUCKET, &key, start, end)
            .await
    } else {
        state.blobs.get(ARTIFACT_BUCKET, &key).await
    }
    .map_err(|e| match e {
        vesper_core::blob::BlobError::NotFound => {
            ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
        }
        other => ApiError::internal("read media blob", other),
    })?;

    let mut data = Vec::new();
    let mut reader = obj.body;
    tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut data)
        .await
        .map_err(|e| ApiError::internal("stream media blob", e))?;

    let mut resp = Response::new(Body::from(data));
    *resp.status_mut() = status;
    if let Ok(ct) = HeaderValue::from_str(&item.content_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    resp.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if partial && let Ok(cr) = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")) {
        resp.headers_mut().insert(header::CONTENT_RANGE, cr);
    }
    Ok(resp)
}

async fn start_custom_app_media_relay(
    State(state): State<AppState>,
    ext: Extensions,
    Path((slug, media_id)): Path<(String, Uuid)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
    let media = Media::new(
        state.pool.clone(),
        Arc::clone(&state.blobs) as Arc<dyn MediaBlobs>,
        ARTIFACT_BUCKET,
    );
    let (item, key, size) = media
        .playable(app_id, media_id)
        .await
        .map_err(ApiError::from)?;
    let blobs = Arc::clone(&state.blobs);
    let relayed = state
        .services
        .hls_relay
        .start_media(
            app_id,
            media_id,
            &item.content_type,
            size,
            Arc::new(move |start, end, partial| {
                let blobs = Arc::clone(&blobs);
                let key = key.clone();
                Box::pin(async move {
                    let obj = if partial {
                        blobs
                            .get_range(ARTIFACT_BUCKET, &key, start as u64, end as u64)
                            .await
                    } else {
                        blobs.get(ARTIFACT_BUCKET, &key).await
                    }
                    .map_err(|e| format!("relay blob read: {e}"))?;
                    let mut buf = Vec::new();
                    let mut reader = obj.body;
                    tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut buf)
                        .await
                        .map_err(|e| format!("relay blob stream: {e}"))?;
                    Ok(buf)
                })
            }),
        )
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &relayed))
}

async fn stop_custom_app_media_relay(
    State(state): State<AppState>,
    ext: Extensions,
    Path((slug, relay_id)): Path<(String, Uuid)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
    state
        .services
        .hls_relay
        .stop_media(app_id, relay_id)
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_custom_app_hls_stream(
    State(state): State<AppState>,
    ext: Extensions,
    Path((slug, stream_id)): Path<(String, Uuid)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
    let st = state
        .services
        .hls_relay
        .get(app_id, stream_id)
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn stop_custom_app_hls_stream(
    State(state): State<AppState>,
    ext: Extensions,
    Path((slug, stream_id)): Path<(String, Uuid)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
    state
        .services
        .hls_relay
        .stop(app_id, stream_id)
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

const CUSTOM_APP_TUNNEL_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CUSTOM_APP_PROXY_BODY_BYTES: usize = 16 << 20;

#[derive(Debug, Default, Deserialize)]
struct CustomAppNodeQuery {
    #[serde(default)]
    node_id: Option<String>,
}

fn extract_customapp_capability_ports(capabilities: &[String]) -> Vec<u16> {
    let mut ports = Vec::new();
    for cap in capabilities {
        let lower = cap.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("customapp:port=")
            && let Ok(port) = rest.trim().parse::<u16>()
            && port > 0
            && !ports.contains(&port)
        {
            ports.push(port);
        }
    }
    ports
}

fn select_advertised_customapp_port(
    capabilities: &[String],
    header_port: Option<u16>,
) -> Option<u16> {
    let advertised = extract_customapp_capability_ports(capabilities);
    match header_port {
        Some(port) => advertised.contains(&port).then_some(port),
        None => advertised.first().copied(),
    }
}

async fn has_local_custom_app_vm(state: &AppState) -> bool {
    state.custom_app_vm.read().await.is_some()
}

fn resolve_remote_customapp_node(
    state: &AppState,
    workspace_id: Uuid,
    query_node_id: Option<&str>,
    headers: &HeaderMap,
) -> Option<(String, u16)> {
    let requested_node = query_node_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("x-vesper-node-id")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let header_port = headers
        .get("x-vesper-node-port")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0);

    let connected = state.node_leases.connected_nodes(workspace_id);
    if let Some(req_id) = requested_node {
        let snap = connected.iter().find(|n| n.node_id == req_id)?;
        if !state.node_tunnels.has_node(&snap.node_id) {
            return None;
        }
        if let Some(tracked) = state
            .node_workloads
            .list_for_workspace(workspace_id)
            .into_iter()
            .find(|w| {
                w.node_id == snap.node_id
                    && w.kind == vesper_proto::runner_node::WorkloadKind::CustomApp
                    && w.state == vesper_proto::runner_node::WorkloadState::Running
            })
            && let Some(port) = tracked.select_port(header_port)
        {
            return Some((snap.node_id.clone(), port));
        }
        let port = select_advertised_customapp_port(&snap.capabilities, header_port)?;
        return Some((snap.node_id.clone(), port));
    }

    if let Some(tracked) = state
        .node_workloads
        .list_for_workspace(workspace_id)
        .into_iter()
        .find(|w| {
            w.kind == vesper_proto::runner_node::WorkloadKind::CustomApp
                && w.state == vesper_proto::runner_node::WorkloadState::Running
                && state.node_tunnels.has_node(&w.node_id)
        })
        && let Some(port) = tracked.select_port(header_port)
    {
        return Some((tracked.node_id, port));
    }

    connected.iter().find_map(|n| {
        if !state.node_tunnels.has_node(&n.node_id) {
            return None;
        }
        select_advertised_customapp_port(&n.capabilities, header_port)
            .map(|p| (n.node_id.clone(), p))
    })
}

fn is_hop_by_hop_customapp_header(name: &str) -> bool {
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
        || name.eq_ignore_ascii_case("x-vesper-node-id")
        || name.eq_ignore_ascii_case("x-vesper-node-port")
}

fn map_customapp_tunnel_err(err: NodeTunnelError) -> ApiError {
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

fn customapp_tunnel_resp_to_axum(resp: TunnelHttpResponse) -> Response {
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out = Response::new(Body::from(resp.body));
    *out.status_mut() = status;
    for (name, val) in resp.headers {
        if is_hop_by_hop_customapp_header(&name)
            || vesper_http_base::proxy_headers::is_vesper_set_cookie(&name, &val)
        {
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

#[allow(clippy::too_many_arguments)]
async fn proxy_customapp_http_over_tunnel(
    state: &AppState,
    node_id: &str,
    port: u16,
    workload_id: Option<String>,
    method: Method,
    path_and_query: String,
    headers: &HeaderMap,
    body: Vec<u8>,
) -> Handled {
    let mut fwd_headers = Vec::new();
    fwd_headers.push(("Host".to_owned(), format!("127.0.0.1:{port}")));
    for (name, val) in headers {
        let n = name.as_str();
        if is_hop_by_hop_customapp_header(n) {
            continue;
        }
        if let Ok(v) = val.to_str()
            && let Some(v) = vesper_http_base::proxy_headers::forward_header_value(n, v)
        {
            fwd_headers.push((n.to_owned(), v));
        }
    }
    let req = TunnelHttpRequest {
        method: method.as_str().to_owned(),
        path_and_query: path_and_query.clone(),
        headers: fwd_headers,
        body,
    };
    let open = TunnelOpen {
        tunnel_id: format!("ca-http-{}", Uuid::now_v7()),
        workload_id,
        run_id: None,
        protocol: TunnelProtocol::Http,
        target_host: "127.0.0.1".to_owned(),
        target_port: port,
        path: Some(path_and_query),
    };
    let resp = state
        .node_tunnels
        .proxy_http(node_id, open, &req, CUSTOM_APP_TUNNEL_HTTP_TIMEOUT)
        .await
        .map_err(map_customapp_tunnel_err)?;
    Ok(customapp_tunnel_resp_to_axum(resp))
}

async fn proxy_customapp_ws_over_tunnel(
    state: &AppState,
    node_id: &str,
    port: u16,
    workload_id: Option<String>,
    path_and_query: String,
    protocols: &[String],
    ws: WebSocketUpgrade,
) -> Handled {
    let ws_url = format!("ws://127.0.0.1:{port}{path_and_query}");
    let mut upstream_req = ws_url.into_client_request().map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid custom app WebSocket URI: {e}"),
        )
    })?;
    upstream_req
        .headers_mut()
        .insert(header::USER_AGENT, HeaderValue::from_static("Vesper"));
    if !protocols.is_empty()
        && let Ok(hv) = HeaderValue::from_str(&protocols.join(", "))
    {
        upstream_req
            .headers_mut()
            .insert(header::SEC_WEBSOCKET_PROTOCOL, hv);
    }

    let open = TunnelOpen {
        tunnel_id: format!("ca-ws-{}", Uuid::now_v7()),
        workload_id,
        run_id: None,
        protocol: TunnelProtocol::WebSocket,
        target_host: "127.0.0.1".to_owned(),
        target_port: port,
        path: Some(path_and_query),
    };
    let stream = state
        .node_tunnels
        .open_tunnel(node_id, open, CUSTOM_APP_WS_DIAL_TIMEOUT)
        .await
        .map_err(map_customapp_tunnel_err)?;

    let (upstream, upstream_resp) = tokio::time::timeout(
        CUSTOM_APP_WS_DIAL_TIMEOUT,
        tokio_tungstenite::client_async(upstream_req, stream),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::Conflict,
            "remote custom app WebSocket handshake timed out",
        )
    })?
    .map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("remote custom app WebSocket upgrade failed: {e}"),
        )
    })?;

    let negotiated_proto = upstream_resp
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    let mut upgrade = ws.max_message_size(MAX_CUSTOM_APP_WS_MESSAGE_BYTES);
    if let Some(proto) = negotiated_proto {
        upgrade = upgrade.protocols([proto]);
    }
    Ok(upgrade.on_upgrade(move |client| pump_custom_app_ws(client, upstream)))
}

#[allow(clippy::too_many_arguments)]
async fn proxy_custom_app_root(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
    body: Body,
) -> Handled {
    proxy_custom_app_inner(state, slug, "", method, uri, headers, ext, ws, body).await
}

#[allow(clippy::too_many_arguments)]
async fn proxy_custom_app_path(
    State(state): State<AppState>,
    Path((slug, subpath)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
    body: Body,
) -> Handled {
    proxy_custom_app_inner(state, slug, &subpath, method, uri, headers, ext, ws, body).await
}

#[allow(clippy::too_many_arguments)]
async fn proxy_custom_app_inner(
    state: AppState,
    slug: String,
    subpath: &str,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
    if has_local_custom_app_vm(&state).await {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "local custom app VM is active; remote node proxy is only used when local VM is disabled",
        ));
    }
    let Some((node_id, port)) =
        resolve_remote_customapp_node(&state, u.workspace_id, None, &headers)
    else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Conflict,
            "no connected workspace runner node advertises customapp:port",
        ));
    };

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

    if let Ok(ws_upgrade) = ws {
        let protocols = headers
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| parse_custom_app_ws_protocols(raw).ok())
            .unwrap_or_default();
        return proxy_customapp_ws_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app_id.to_string()),
            path_and_query,
            &protocols,
            ws_upgrade,
        )
        .await;
    }

    let req_bytes = to_bytes(body, MAX_CUSTOM_APP_PROXY_BODY_BYTES)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "custom app request body exceeds maximum size",
            )
        })?;
    proxy_customapp_http_over_tunnel(
        &state,
        &node_id,
        port,
        Some(app_id.to_string()),
        method,
        path_and_query,
        &headers,
        req_bytes.to_vec(),
    )
    .await
}

async fn get_custom_app_nix_profile(
    State(state): State<AppState>,
    Query(q): Query<CustomAppNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    if !has_local_custom_app_vm(&state).await
        && let Some((node_id, port)) =
            resolve_remote_customapp_node(&state, u.workspace_id, q.node_id.as_deref(), &headers)
    {
        let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
        let pq = uri.path_and_query().map_or_else(
            || format!("/api/v1/custom-apps/{slug}/nix/profile"),
            |p| p.as_str().to_owned(),
        );
        return proxy_customapp_http_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app_id.to_string()),
            Method::GET,
            pq,
            &headers,
            Vec::new(),
        )
        .await;
    }
    let st = custom_apps_service(&state)
        .nix_profile_status(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn sync_custom_app_nix_profile(
    State(state): State<AppState>,
    Query(q): Query<CustomAppNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    if !has_local_custom_app_vm(&state).await
        && let Some((node_id, port)) =
            resolve_remote_customapp_node(&state, u.workspace_id, q.node_id.as_deref(), &headers)
    {
        let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
        let pq = uri.path_and_query().map_or_else(
            || format!("/api/v1/custom-apps/{slug}/nix/sync"),
            |p| p.as_str().to_owned(),
        );
        return proxy_customapp_http_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app_id.to_string()),
            Method::POST,
            pq,
            &headers,
            Vec::new(),
        )
        .await;
    }
    let st = custom_apps_service(&state)
        .sync_nix_profile(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

const MAX_CUSTOM_APP_WS_MESSAGE_BYTES: usize = 1 << 20; // 1 MiB per frame
const CUSTOM_APP_WS_DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const CUSTOM_APP_WS_WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CUSTOM_APP_WS_PROTOCOLS: usize = 4;

#[derive(Debug, Deserialize)]
struct CustomAppWsQuery {
    #[serde(default)]
    url: String,
    #[serde(default)]
    approved: bool,
    #[serde(default)]
    protocols: String,
    #[serde(default)]
    node_id: Option<String>,
}

fn parse_custom_app_ws_protocols(raw: &str) -> Result<Vec<String>, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parts: Vec<&str> = trimmed.split(',').collect();
    if parts.len() > MAX_CUSTOM_APP_WS_PROTOCOLS {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("at most {MAX_CUSTOM_APP_WS_PROTOCOLS} subprotocols allowed"),
            "protocols",
        ));
    }
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if p.len() > 64 || p.contains([' ', '\t', '\r', '\n', ',', ';']) {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("invalid subprotocol {p:?}"),
                "protocols",
            ));
        }
        out.push(p.to_owned());
    }
    Ok(out)
}

async fn custom_app_ws(
    State(state): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    Path(slug): Path<String>,
    Query(q): Query<CustomAppWsQuery>,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Handled {
    let u = acting_user(&ext)?;
    let app = custom_apps_service(&state)
        .get(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;

    let raw_url = q.url.trim();
    let is_remote_node_ws_target = raw_url.is_empty()
        || (raw_url.starts_with('/') && !raw_url.starts_with("//"))
        || raw_url.starts_with("ws://127.0.0.1")
        || raw_url.starts_with("ws://localhost");

    if is_remote_node_ws_target
        && !has_local_custom_app_vm(&state).await
        && let Some((node_id, port)) =
            resolve_remote_customapp_node(&state, u.workspace_id, q.node_id.as_deref(), &headers)
    {
        let protocols = parse_custom_app_ws_protocols(&q.protocols)?;
        let Ok(ws_upgrade) = ws else {
            return Err(ApiError::new(
                StatusCode::UPGRADE_REQUIRED,
                ErrorCode::Invalid,
                "WebSocket upgrade required",
            ));
        };
        let target_pq = if raw_url.is_empty() {
            uri.path_and_query().map_or_else(
                || format!("/api/v1/custom-apps/{slug}/ws"),
                |p| p.as_str().to_owned(),
            )
        } else if raw_url.starts_with('/') {
            raw_url.to_owned()
        } else if let Ok(parsed_ws) = url::Url::parse(raw_url) {
            match parsed_ws.query() {
                Some(qs) if !qs.is_empty() => format!("{}?{qs}", parsed_ws.path()),
                _ => parsed_ws.path().to_owned(),
            }
        } else {
            format!("/api/v1/custom-apps/{slug}/ws")
        };

        return proxy_customapp_ws_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app.summary.id.to_string()),
            target_pq,
            &protocols,
            ws_upgrade,
        )
        .await;
    }

    let mode = mode_for(&app.summary.capabilities, "app.ws:outbound");
    if mode == MODE_DENIED {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            format!(
                "capability app.ws:outbound is denied for custom app {:?}",
                app.summary.slug
            ),
        ));
    }
    if mode == MODE_REQUIRES_APPROVAL && !q.approved {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            format!(
                "capability app.ws:outbound requires approval for custom app {:?}",
                app.summary.slug
            ),
        ));
    }

    let raw_url = q.url.trim();
    let parsed = url::Url::parse(raw_url).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "url must be a valid wss URL",
            "url",
        )
    })?;
    let host = parsed.host_str().unwrap_or("");
    if raw_url.is_empty()
        || raw_url.len() > 2048
        || parsed.scheme() != "wss"
        || host.is_empty()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "url must be a valid wss URL",
            "url",
        ));
    }

    let protocols = parse_custom_app_ws_protocols(&q.protocols)?;

    // SSRF guard: reject localhost, private, loopback, link-local, and metadata IPs.
    if is_local(host) {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "blocked private or loopback host",
            "url",
        ));
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved = tokio::time::timeout(
        CUSTOM_APP_WS_DIAL_TIMEOUT,
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            "upstream DNS lookup timed out",
        )
    })?
    .map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("failed to resolve upstream host: {e}"),
        )
    })?;
    let mut saw_addr = false;
    for addr in resolved {
        saw_addr = true;
        if blocked_addr(addr.ip()) {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "blocked private or non-public IP address",
                "url",
            ));
        }
    }
    if !saw_addr {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            "upstream host resolved to no addresses",
        ));
    }

    let Ok(ws) = ws else {
        return Err(ApiError::new(
            StatusCode::UPGRADE_REQUIRED,
            ErrorCode::Invalid,
            "WebSocket upgrade required",
        ));
    };

    let mut upstream_req = parsed.as_str().into_client_request().map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "url must be a valid wss URL",
            "url",
        )
    })?;
    upstream_req
        .headers_mut()
        .insert(header::USER_AGENT, HeaderValue::from_static("Vesper"));
    if !protocols.is_empty()
        && let Ok(hv) = HeaderValue::from_str(&protocols.join(", "))
    {
        upstream_req
            .headers_mut()
            .insert(header::SEC_WEBSOCKET_PROTOCOL, hv);
    }

    let mut ws_cfg = WebSocketConfig::default();
    ws_cfg.max_message_size = Some(MAX_CUSTOM_APP_WS_MESSAGE_BYTES);

    let (upstream, upstream_resp) = tokio::time::timeout(
        CUSTOM_APP_WS_DIAL_TIMEOUT,
        tokio_tungstenite::connect_async_with_config(upstream_req, Some(ws_cfg), false),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            "upstream WebSocket dial timed out",
        )
    })?
    .map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("failed to connect upstream: {e}"),
        )
    })?;

    let negotiated_proto = upstream_resp
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    let mut upgrade = ws.max_message_size(MAX_CUSTOM_APP_WS_MESSAGE_BYTES);
    if let Some(proto) = negotiated_proto {
        upgrade = upgrade.protocols([proto]);
    }
    Ok(upgrade.on_upgrade(move |client| pump_custom_app_ws(client, upstream)))
}

async fn pump_custom_app_ws<S>(client: WebSocket, upstream: tokio_tungstenite::WebSocketStream<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut client_tx, mut client_rx) = client.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();

    let c2u = async {
        while let Some(msg) = client_rx.next().await {
            let Ok(msg) = msg else {
                break;
            };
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
                    let _ = tokio::time::timeout(
                        CUSTOM_APP_WS_WRITE_TIMEOUT,
                        upstream_tx.send(TungMessage::Close(close)),
                    )
                    .await;
                    break;
                }
            };
            if tokio::time::timeout(CUSTOM_APP_WS_WRITE_TIMEOUT, upstream_tx.send(out))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = upstream_tx.close().await;
    };

    let u2c = async {
        while let Some(msg) = upstream_rx.next().await {
            let Ok(msg) = msg else {
                break;
            };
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
                    let _ = tokio::time::timeout(
                        CUSTOM_APP_WS_WRITE_TIMEOUT,
                        client_tx.send(AxumWsMessage::Close(close)),
                    )
                    .await;
                    break;
                }
                TungMessage::Frame(_) => continue,
            };
            if tokio::time::timeout(CUSTOM_APP_WS_WRITE_TIMEOUT, client_tx.send(out))
                .await
                .is_err()
            {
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

async fn get_custom_app_vm(
    State(state): State<AppState>,
    Query(q): Query<CustomAppNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    if !has_local_custom_app_vm(&state).await
        && let Some((node_id, port)) =
            resolve_remote_customapp_node(&state, u.workspace_id, q.node_id.as_deref(), &headers)
    {
        let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
        let pq = uri.path_and_query().map_or_else(
            || format!("/api/v1/custom-apps/{slug}/vm"),
            |p| p.as_str().to_owned(),
        );
        return proxy_customapp_http_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app_id.to_string()),
            Method::GET,
            pq,
            &headers,
            Vec::new(),
        )
        .await;
    }
    let st = custom_apps_service(&state)
        .app_vm_status(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn stop_custom_app_vm(
    State(state): State<AppState>,
    Query(q): Query<CustomAppNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    if !has_local_custom_app_vm(&state).await
        && let Some((node_id, port)) =
            resolve_remote_customapp_node(&state, u.workspace_id, q.node_id.as_deref(), &headers)
    {
        let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
        let pq = uri.path_and_query().map_or_else(
            || format!("/api/v1/custom-apps/{slug}/vm/stop"),
            |p| p.as_str().to_owned(),
        );
        return proxy_customapp_http_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app_id.to_string()),
            Method::POST,
            pq,
            &headers,
            Vec::new(),
        )
        .await;
    }
    let st = custom_apps_service(&state)
        .stop_app_vm(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn restart_custom_app_vm(
    State(state): State<AppState>,
    Query(q): Query<CustomAppNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    if !has_local_custom_app_vm(&state).await
        && let Some((node_id, port)) =
            resolve_remote_customapp_node(&state, u.workspace_id, q.node_id.as_deref(), &headers)
    {
        let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
        let pq = uri.path_and_query().map_or_else(
            || format!("/api/v1/custom-apps/{slug}/vm/restart"),
            |p| p.as_str().to_owned(),
        );
        return proxy_customapp_http_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app_id.to_string()),
            Method::POST,
            pq,
            &headers,
            Vec::new(),
        )
        .await;
    }
    let st = custom_apps_service(&state)
        .restart_app_vm(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn custom_app_window_closed(
    State(state): State<AppState>,
    Query(q): Query<CustomAppNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    if !has_local_custom_app_vm(&state).await
        && let Some((node_id, port)) =
            resolve_remote_customapp_node(&state, u.workspace_id, q.node_id.as_deref(), &headers)
    {
        let app_id = lookup_custom_app_id(&state, u.workspace_id, u.id, &slug).await?;
        let pq = uri.path_and_query().map_or_else(
            || format!("/api/v1/custom-apps/{slug}/vm/window-closed"),
            |p| p.as_str().to_owned(),
        );
        return proxy_customapp_http_over_tunnel(
            &state,
            &node_id,
            port,
            Some(app_id.to_string()),
            Method::POST,
            pq,
            &headers,
            Vec::new(),
        )
        .await;
    }
    custom_apps_service(&state)
        .notify_app_window_closed(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// DB Studio HTTP handlers
// ---------------------------------------------------------------------------

async fn db_studio_list_connections(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let conns = db_studio_service(&state)
        .list_connections(u.workspace_id, u.id)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "connections": conns }),
    ))
}

async fn db_studio_create_connection(
    State(state): State<AppState>,
    ext: Extensions,
    body: axum::Json<CreateConnectionInput>,
) -> Handled {
    let u = acting_user(&ext)?;
    let conn = db_studio_service(&state)
        .create_connection(u.workspace_id, u.id, body.0)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::CREATED, &conn))
}

async fn db_studio_delete_connection(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    db_studio_service(&state)
        .delete_connection(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_no_content())
}

async fn db_studio_test_connection(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let res = db_studio_service(&state)
        .test_connection(u.workspace_id, u.id, id.trim())
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::OK, &res))
}

async fn db_studio_inspect_schema(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let res = db_studio_service(&state)
        .inspect_schema(u.workspace_id, u.id, id.trim())
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::OK, &res))
}

#[derive(Debug, Deserialize)]
struct BrowseTableQuery {
    #[serde(default)]
    limit: usize,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    sort_col: String,
    #[serde(default)]
    sort_dir: String,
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

async fn db_studio_browse_table(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, schema, table)): Path<(String, String, String)>,
    Query(q): Query<BrowseTableQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws = u.workspace_id;
    let uid = u.id;
    let res = run_local(move || async move {
        db_studio_service(&state)
            .browse_table(
                ws,
                uid,
                id.trim(),
                schema.trim(),
                table.trim(),
                q.limit,
                q.offset,
                &q.sort_col,
                &q.sort_dir,
            )
            .await
    })
    .await
    .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::OK, &res))
}

#[derive(Debug, Deserialize)]
struct RunQueryBody {
    sql: String,
    #[serde(default)]
    read_only: Option<bool>,
    #[serde(default)]
    max_rows: usize,
    #[serde(default)]
    timeout_ms: i32,
}

async fn db_studio_run_query(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<RunQueryBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws = u.workspace_id;
    let uid = u.id;
    let b = body.0;
    let res = run_local(move || async move {
        db_studio_service(&state)
            .run_query(
                ws,
                uid,
                id.trim(),
                QueryRequest {
                    sql: b.sql,
                    read_only: b.read_only.unwrap_or(true),
                    max_rows: b.max_rows,
                    timeout_ms: b.timeout_ms,
                    force_read_only: false,
                },
            )
            .await
    })
    .await
    .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::OK, &res))
}

#[derive(Debug, Deserialize)]
struct ExplainQueryBody {
    sql: String,
    #[serde(default)]
    analyze: Option<bool>,
}

async fn db_studio_explain_query(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<ExplainQueryBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws = u.workspace_id;
    let uid = u.id;
    let b = body.0;
    let res = run_local(move || async move {
        db_studio_service(&state)
            .explain_query(ws, uid, id.trim(), &b.sql, b.analyze.unwrap_or(true))
            .await
    })
    .await
    .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::OK, &res))
}

#[derive(Debug, Deserialize)]
struct ExportSheetBody {
    #[serde(default)]
    title: String,
    #[serde(default)]
    sql: String,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    rows: Vec<Vec<Value>>,
}

async fn db_studio_export_sheet(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<ExportSheetBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let b = body.0;
    let conn_id = id.trim();
    let (cols, rows) = if b.columns.is_empty() && !b.sql.trim().is_empty() {
        let state_c = state.clone();
        let ws = u.workspace_id;
        let uid = u.id;
        let conn_id_owned = conn_id.to_owned();
        let sql_owned = b.sql;
        let res = run_local(move || async move {
            db_studio_service(&state_c)
                .run_query(
                    ws,
                    uid,
                    &conn_id_owned,
                    QueryRequest {
                        sql: sql_owned,
                        read_only: true,
                        max_rows: 1000,
                        timeout_ms: 0,
                        force_read_only: true,
                    },
                )
                .await
        })
        .await
        .map_err(ApiError::from)?;
        (res.columns, res.rows)
    } else {
        (b.columns, b.rows)
    };
    if cols.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "provide sql or non-empty columns/rows to export",
            "sql",
        ));
    }
    let title = if b.title.trim().is_empty() {
        format!("SQL Export ({conn_id})")
    } else {
        b.title.trim().to_owned()
    };
    let wb_id = Uuid::new_v4();
    let description = format!("Exported from Native Database Studio ({conn_id})");
    sqlx::query(
        "INSERT INTO sheet_workbooks (id, workspace_id, user_id, title, description, version) \
         VALUES ($1, $2, $3, $4, $5, 1)",
    )
    .bind(wb_id)
    .bind(u.workspace_id)
    .bind(u.id)
    .bind(&title)
    .bind(&description)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create exported workbook", e))?;

    Ok(no_store_json(
        StatusCode::CREATED,
        &json!({
            "workbook_id": wb_id,
            "title": title,
            "row_count": rows.len(),
            "href": format!("/sheets/{wb_id}"),
        }),
    ))
}

#[derive(Debug, Deserialize)]
struct ListSavedQueriesQuery {
    #[serde(default)]
    connection_key: String,
}

async fn db_studio_list_queries(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListSavedQueriesQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let queries = db_studio_service(&state)
        .list_saved_queries(u.workspace_id, u.id, q.connection_key.trim())
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "queries": queries }),
    ))
}

async fn db_studio_save_query(
    State(state): State<AppState>,
    ext: Extensions,
    body: axum::Json<SaveQueryInput>,
) -> Handled {
    let u = acting_user(&ext)?;
    let saved = db_studio_service(&state)
        .save_query(u.workspace_id, u.id, body.0)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::CREATED, &saved))
}

async fn db_studio_delete_query(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    db_studio_service(&state)
        .delete_saved_query(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_no_content())
}

// ---------------------------------------------------------------------------
// HTTP Client handlers
// ---------------------------------------------------------------------------

fn http_service(state: &AppState) -> HttpClientService {
    HttpClientService::new(state.pool.clone())
}

fn http_id(raw: &str, name: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| AppError::invalid(name, "must be a UUID").into())
}

/// The whole body, capped, required and valid JSON.
async fn http_json<T: serde::de::DeserializeOwned>(
    body: Body,
    max_bytes: usize,
) -> Result<T, ApiError> {
    let bytes = axum::body::to_bytes(body, max_bytes + 1)
        .await
        .map_err(|_| AppError::invalid("body", "request body too large"))?;
    if bytes.len() > max_bytes {
        return Err(AppError::invalid("body", "request body too large").into());
    }
    if bytes.is_empty() {
        return Err(AppError::invalid("body", "required").into());
    }
    serde_json::from_slice(&bytes).map_err(|_| AppError::invalid("body", "invalid JSON").into())
}

async fn http_list_workspaces(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let list = http_service(&state).list_workspaces(u.workspace_id).await?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "workspaces": list }),
    ))
}

async fn http_create_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let input: HttpWorkspaceInput = http_json(body, 1 << 20).await?;
    let bundle = http_service(&state)
        .create_workspace(u.workspace_id, u.id, input)
        .await?;
    Ok(no_store_json(StatusCode::CREATED, &bundle))
}

async fn http_get_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let bundle = http_service(&state)
        .get_workspace_bundle(u.workspace_id, id)
        .await?;
    Ok(no_store_json(StatusCode::OK, &bundle))
}

async fn http_update_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let input: HttpWorkspaceInput = http_json(body, 1 << 20).await?;
    let out = http_service(&state)
        .update_workspace(u.workspace_id, id, input)
        .await?;
    Ok(no_store_json(StatusCode::OK, &out))
}

#[derive(Debug, Deserialize)]
struct ActiveEnvironmentBody {
    #[serde(default)]
    environment_id: Option<Uuid>,
}

async fn http_set_active_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let input: ActiveEnvironmentBody = http_json(body, 64 << 10).await?;
    let out = http_service(&state)
        .set_active_environment(u.workspace_id, id, input.environment_id)
        .await?;
    Ok(no_store_json(StatusCode::OK, &out))
}

async fn http_delete_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    http_service(&state)
        .delete_workspace(u.workspace_id, id)
        .await?;
    Ok(no_store_no_content())
}

async fn http_create_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws_id = http_id(&ws_id, "id")?;
    let input: HttpEnvironmentInput = http_json(body, 1 << 20).await?;
    let out = http_service(&state)
        .create_environment(u.workspace_id, ws_id, input)
        .await?;
    Ok(no_store_json(StatusCode::CREATED, &out))
}

async fn http_update_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let input: HttpEnvironmentInput = http_json(body, 1 << 20).await?;
    let out = http_service(&state)
        .update_environment(u.workspace_id, id, input)
        .await?;
    Ok(no_store_json(StatusCode::OK, &out))
}

async fn http_delete_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    http_service(&state)
        .delete_environment(u.workspace_id, id)
        .await?;
    Ok(no_store_no_content())
}

async fn http_create_folder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws_id = http_id(&ws_id, "id")?;
    let input: HttpFolderInput = http_json(body, 1 << 20).await?;
    let out = http_service(&state)
        .create_folder(u.workspace_id, ws_id, input)
        .await?;
    Ok(no_store_json(StatusCode::CREATED, &out))
}

async fn http_update_folder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let input: HttpFolderInput = http_json(body, 1 << 20).await?;
    let out = http_service(&state)
        .update_folder(u.workspace_id, id, input)
        .await?;
    Ok(no_store_json(StatusCode::OK, &out))
}

async fn http_delete_folder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    http_service(&state)
        .delete_folder(u.workspace_id, id)
        .await?;
    Ok(no_store_no_content())
}

async fn http_create_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws_id = http_id(&ws_id, "id")?;
    let input: HttpRequestInput = http_json(body, 4 << 20).await?;
    let out = http_service(&state)
        .create_request(u.workspace_id, ws_id, input)
        .await?;
    Ok(no_store_json(StatusCode::CREATED, &out))
}

async fn http_update_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let input: HttpRequestInput = http_json(body, 4 << 20).await?;
    let out = http_service(&state)
        .update_request(u.workspace_id, id, input)
        .await?;
    Ok(no_store_json(StatusCode::OK, &out))
}

async fn http_delete_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    http_service(&state)
        .delete_request(u.workspace_id, id)
        .await?;
    Ok(no_store_no_content())
}

/// The `limit` query value, ignoring parse errors.
fn http_limit(q: &HashMap<String, String>) -> i64 {
    q.get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
}

async fn http_list_workspace_executions(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let list = http_service(&state)
        .list_executions_by_workspace(u.workspace_id, id, http_limit(&q))
        .await?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "executions": list }),
    ))
}

async fn http_list_request_executions(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    let list = http_service(&state)
        .list_executions_by_request(u.workspace_id, id, http_limit(&q))
        .await?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "executions": list }),
    ))
}

async fn http_run_saved_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = http_id(&id, "id")?;
    // The options are read only when the request has a body.
    let bytes = axum::body::to_bytes(body, (4 << 20) + 1)
        .await
        .map_err(|_| AppError::invalid("body", "request body too large"))?;
    let opts: HttpRunOptions = if bytes.is_empty() {
        HttpRunOptions::default()
    } else if bytes.len() > 4 << 20 {
        return Err(AppError::invalid("body", "request body too large").into());
    } else {
        serde_json::from_slice(&bytes).map_err(|_| AppError::invalid("body", "invalid JSON"))?
    };
    let exec = http_service(&state)
        .run_saved_request(u.workspace_id, u.id, id, opts)
        .await?;
    Ok(no_store_json(StatusCode::OK, &exec))
}

async fn http_run_adhoc_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws_id = http_id(&ws_id, "id")?;
    let input: HttpAdHocRunInput = http_json(body, 4 << 20).await?;
    let exec = http_service(&state)
        .run_adhoc_request(u.workspace_id, u.id, ws_id, input)
        .await?;
    Ok(no_store_json(StatusCode::OK, &exec))
}

async fn http_import_collection(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws_id = http_id(&ws_id, "id")?;
    let input: HttpImportInput = http_json(body, 24 << 20).await?;
    let res = http_service(&state)
        .import_collection(u.workspace_id, ws_id, input)
        .await?;
    Ok(no_store_json(StatusCode::OK, &res))
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn router_constructs_without_panicking() {
        let _r: Router<AppState> = router();
    }

    #[test]
    fn openapi_routes_are_unique_and_relative() {
        let mut seen = HashSet::new();
        assert!(!OPENAPI_ROUTES.is_empty());
        for &(method, path) in OPENAPI_ROUTES {
            assert!(
                path.starts_with('/'),
                "path must start with '/': {method} {path}"
            );
            assert!(
                !path.starts_with("/api/v1"),
                "path must be relative to /api/v1: {method} {path}"
            );
            assert!(
                seen.insert((method, path)),
                "duplicate OPENAPI_ROUTES entry: {method} {path}"
            );
        }
        assert_eq!(OPENAPI_ROUTES.len(), 15);
    }

    #[test]
    fn custom_app_api_denies_bulk_wiki_and_memory_transfer() {
        for path in [
            "/api/v1/wiki/export",
            "/api/v1/wiki/import",
            "/api/v1/memories/export",
            "/api/v1/memories/import",
            "/api/v1/Wiki/Export?format=zip",
            "/api/v1/wiki/pages/../export",
            "/api/v1/memories/export/",
        ] {
            assert!(
                validate_custom_app_api_request("GET", path).is_err(),
                "{path} should be denied"
            );
            assert!(
                validate_custom_app_api_request("POST", path).is_err(),
                "{path} should be denied"
            );
        }
    }

    #[test]
    fn custom_app_api_still_allows_ordinary_wiki_and_memory_calls() {
        for (method, path) in [
            ("GET", "/api/v1/wiki/pages"),
            ("GET", "/api/v1/memories?q=export"),
            ("POST", "/api/v1/memories"),
            ("GET", "/api/v1/wiki/exports-guide"),
        ] {
            assert!(
                validate_custom_app_api_request(method, path).is_ok(),
                "{method} {path} should be allowed"
            );
        }
    }
}
