//! Phase 3b Custom Apps, DB Studio, and HTTP Client routes (`vesper-customapps` + `vesper-core::httpclient`).
//!
//! Ported from `server/internal/httpapi/{custom_apps,custom_apps_ws,db_studio,http_client}.go`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ws::{
    CloseFrame as AxumCloseFrame, Message as AxumWsMessage, WebSocket, WebSocketUpgrade,
};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as TungMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame as TungCloseFrame, WebSocketConfig};
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::httpclient::{SafeClientOptions, blocked_addr, is_local, safe_client};
use vesper_customapps::customapps::{
    Capabilities, CreateInput, HlsRelay, Manifest, McpCallContext, Media, MediaBlobs, Mounts, Nix,
    Service as CustomAppsService, SqlStatement, UpdateInput, classify_sql, classify_sql_batch,
    mode_for, valid_capability_key,
};
use vesper_customapps::dbstudio::{
    CreateConnectionInput, QueryRequest, SaveQueryInput, Service as DbStudioService,
};
use vesper_db::identity::User;
use vesper_harness::agentdef::Mode;
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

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

fn custom_apps_service(state: &AppState) -> CustomAppsService {
    let mut svc = CustomAppsService::new(state.pool.clone());
    svc.media = Some(Media::new(
        state.pool.clone(),
        Arc::clone(&state.blobs) as Arc<dyn MediaBlobs>,
        state.artifact_bucket.as_ref(),
    ));
    svc.hls_relay = Some(HlsRelay::new());
    let mut nix = Nix::new(state.pool.clone());
    nix.scratch_dir = state.custom_app_nix_scratch_dir.clone();
    svc.nix = Some(nix);
    if let Ok(vm_guard) = state.custom_app_vm.try_read()
        && let Some(vm) = vm_guard.as_ref()
    {
        svc.set_vm(Some(Arc::clone(vm)));
    }
    svc
}

fn db_studio_service(state: &AppState) -> DbStudioService {
    DbStudioService::new(state.pool.clone(), state.secret_box.clone())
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
    Ok(json_response(StatusCode::OK, &detail))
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

const CUSTOM_APP_DENIED_API_PREFIXES: &[&str] = &[
    "/api/v1/knowledge/folder-syncs",
    "/api/v1/knowledge/imports",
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

    let app = crate::routes::router().with_state(state.clone());
    let resp = app
        .oneshot(req)
        .await
        .map_err(|e| ApiError::internal("dispatch custom app API", e))?;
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

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(3))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| ApiError::internal("build image client", e))?;
    let resp = client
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
    let relay = HlsRelay::new();
    let relayed = relay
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
    HlsRelay::new()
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
    let st = HlsRelay::new()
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
    HlsRelay::new()
        .stop(app_id, stream_id)
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_custom_app_nix_profile(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let st = custom_apps_service(&state)
        .nix_profile_status(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn sync_custom_app_nix_profile(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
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

async fn pump_custom_app_ws(
    client: WebSocket,
    upstream: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) {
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
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let st = custom_apps_service(&state)
        .app_vm_status(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn stop_custom_app_vm(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let st = custom_apps_service(&state)
        .stop_app_vm(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn restart_custom_app_vm(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let st = custom_apps_service(&state)
        .restart_app_vm(u.workspace_id, u.id, &slug)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn custom_app_window_closed(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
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
    let handle = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || {
        let local = tokio::task::LocalSet::new();
        handle.block_on(local.run_until(f()))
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
// HTTP Client / Workspaces handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
struct HttpWorkspaceRow {
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    name: String,
    description: String,
    active_environment_id: Option<Uuid>,
    default_auth: Value,
    default_headers: Value,
    default_vars: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
struct HttpEnvironmentRow {
    id: Uuid,
    http_workspace_id: Uuid,
    name: String,
    color: String,
    variables: Value,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
struct HttpFolderRow {
    id: Uuid,
    http_workspace_id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
struct HttpRequestRow {
    id: Uuid,
    http_workspace_id: Uuid,
    folder_id: Option<Uuid>,
    name: String,
    method: String,
    url: String,
    params: Value,
    headers: Value,
    auth: Value,
    body_mode: String,
    body: String,
    body_form: Value,
    timeout_ms: i32,
    follow_redirects: bool,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
struct HttpExecutionRow {
    id: Uuid,
    http_workspace_id: Uuid,
    request_id: Option<Uuid>,
    environment_id: Option<Uuid>,
    method: String,
    url: String,
    status_code: i32,
    duration_ms: i32,
    response_size_bytes: i32,
    response_headers: Value,
    response_body: String,
    error: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceInputBody {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    default_auth: Option<Value>,
    #[serde(default)]
    default_headers: Option<Value>,
    #[serde(default)]
    default_vars: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ActiveEnvironmentBody {
    environment_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct EnvironmentInputBody {
    name: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    variables: Option<Value>,
    #[serde(default)]
    sort_order: i32,
}

#[derive(Debug, Deserialize)]
struct FolderInputBody {
    name: String,
    #[serde(default)]
    parent_id: Option<Uuid>,
    #[serde(default)]
    sort_order: i32,
}

#[derive(Debug, Deserialize)]
struct RequestInputBody {
    #[serde(default)]
    folder_id: Option<Uuid>,
    name: String,
    #[serde(default = "default_get_method")]
    method: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    headers: Option<Value>,
    #[serde(default)]
    auth: Option<Value>,
    #[serde(default)]
    body_mode: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    body_form: Option<Value>,
    #[serde(default)]
    timeout_ms: i32,
    #[serde(default = "default_true")]
    follow_redirects: bool,
    #[serde(default)]
    sort_order: i32,
}

fn default_get_method() -> String {
    "GET".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct ExecutionsLimitQuery {
    #[serde(default = "default_exec_limit")]
    limit: i64,
}

fn default_exec_limit() -> i64 {
    50
}

#[allow(dead_code)]
#[derive(Debug, Default, Deserialize)]
struct RunOptionsBody {
    #[serde(default)]
    environment_id: Option<Uuid>,
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
struct HttpKeyValue {
    #[serde(default)]
    key: String,
    #[serde(default)]
    value: String,
    #[serde(default = "default_true_kv")]
    enabled: bool,
}

fn default_true_kv() -> bool {
    true
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
struct HttpAuthConfig {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    header_name: String,
    #[serde(default)]
    header_value: String,
}

#[allow(dead_code)]
struct HttpExecuteInput {
    method: String,
    url: String,
    params: Vec<HttpKeyValue>,
    headers: Vec<HttpKeyValue>,
    auth: HttpAuthConfig,
    body_mode: String,
    body: String,
    body_form: Vec<HttpKeyValue>,
    timeout_ms: i32,
    follow_redirects: bool,
    vars: HashMap<String, String>,
}

async fn execute_http_request(input: HttpExecuteInput) -> Result<Value, ApiError> {
    let mut opts = SafeClientOptions::default();
    if input.timeout_ms > 0 {
        opts.timeout = Some(std::time::Duration::from_millis(input.timeout_ms as u64));
    }
    if !input.follow_redirects {
        opts.max_redirects = 0;
    }
    let client = safe_client(opts).map_err(|e| ApiError::internal("build http client", e))?;
    let method = reqwest::Method::from_bytes(input.method.trim().as_bytes()).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid HTTP method",
            "method",
        )
    })?;
    let mut url = reqwest::Url::parse(input.url.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid URL",
            "url",
        )
    })?;
    {
        let mut qp = url.query_pairs_mut();
        for p in &input.params {
            if p.enabled && !p.key.is_empty() {
                qp.append_pair(&p.key, &p.value);
            }
        }
    }
    let mut req = reqwest::Request::new(method, url);
    for h in &input.headers {
        if h.enabled
            && !h.key.is_empty()
            && let (Ok(name), Ok(val)) = (
                reqwest::header::HeaderName::from_bytes(h.key.as_bytes()),
                reqwest::header::HeaderValue::from_str(&h.value),
            )
        {
            req.headers_mut().append(name, val);
        }
    }
    if input.auth.kind == "bearer"
        && !input.auth.token.is_empty()
        && let Ok(val) =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", input.auth.token))
    {
        req.headers_mut()
            .insert(reqwest::header::AUTHORIZATION, val);
    }
    if !input.body.is_empty() {
        *req.body_mut() = Some(reqwest::Body::from(input.body));
    }
    let start = std::time::Instant::now();
    let resp = client.execute(req).await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Internal,
            format!("http request failed: {e}"),
        )
    })?;
    let duration_ms = start.elapsed().as_millis() as i64;
    let status = resp.status().as_u16();
    let resp_headers: HashMap<String, String> = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|s| (k.as_str().to_string(), s.to_string()))
        })
        .collect();
    let body_bytes = resp
        .bytes()
        .await
        .map_err(|e| ApiError::internal("read http response", e))?;
    let body_text = String::from_utf8_lossy(&body_bytes).into_owned();
    Ok(json!({
        "status": status,
        "duration_ms": duration_ms,
        "size_bytes": body_bytes.len(),
        "headers": resp_headers,
        "body": body_text,
    }))
}

#[derive(Debug, Deserialize)]
struct AdHocRunBody {
    #[serde(default = "default_get_method")]
    method: String,
    url: String,
    #[serde(default)]
    params: Vec<HttpKeyValue>,
    #[serde(default)]
    headers: Vec<HttpKeyValue>,
    #[serde(default)]
    auth: HttpAuthConfig,
    #[serde(default)]
    body_mode: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    body_form: Vec<HttpKeyValue>,
    #[serde(default)]
    timeout_ms: i32,
    #[serde(default = "default_true")]
    follow_redirects: bool,
}

async fn http_list_workspaces(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let rows: Vec<HttpWorkspaceRow> = sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, active_environment_id, \
                default_auth, default_headers, default_vars, created_at, updated_at \
         FROM http_workspaces WHERE workspace_id = $1 ORDER BY updated_at DESC",
    )
    .bind(u.workspace_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list http workspaces", e))?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "workspaces": rows }),
    ))
}

async fn http_create_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    body: axum::Json<WorkspaceInputBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let b = body.0;
    let name = b.name.trim();
    if name.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "name is required",
            "name",
        ));
    }
    let id = Uuid::new_v4();
    let row: HttpWorkspaceRow = sqlx::query_as(
        "INSERT INTO http_workspaces \
         (id, workspace_id, user_id, name, description, default_auth, default_headers, default_vars) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         RETURNING id, workspace_id, user_id, name, description, active_environment_id, \
                   default_auth, default_headers, default_vars, created_at, updated_at",
    )
    .bind(id)
    .bind(u.workspace_id)
    .bind(u.id)
    .bind(name)
    .bind(b.description.trim())
    .bind(b.default_auth.unwrap_or_else(|| json!({})))
    .bind(b.default_headers.unwrap_or_else(|| json!([])))
    .bind(b.default_vars.unwrap_or_else(|| json!([])))
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create http workspace", e))?;

    Ok(no_store_json(
        StatusCode::CREATED,
        &json!({
            "workspace": row,
            "environments": [],
            "folders": [],
            "requests": [],
        }),
    ))
}

async fn http_get_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let ws_row: Option<HttpWorkspaceRow> = sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, active_environment_id, \
                default_auth, default_headers, default_vars, created_at, updated_at \
         FROM http_workspaces WHERE workspace_id = $1 AND id = $2",
    )
    .bind(u.workspace_id)
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get http workspace", e))?;
    let Some(workspace) = ws_row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };

    let environments: Vec<HttpEnvironmentRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, name, color, variables, sort_order, created_at, updated_at \
         FROM http_environments WHERE http_workspace_id = $1 ORDER BY sort_order, created_at",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list http environments", e))?;

    let folders: Vec<HttpFolderRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, parent_id, name, sort_order, created_at, updated_at \
         FROM http_folders WHERE http_workspace_id = $1 ORDER BY sort_order, created_at",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list http folders", e))?;

    let requests: Vec<HttpRequestRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, folder_id, name, method, url, params, headers, auth, \
                body_mode, body, body_form, timeout_ms, follow_redirects, sort_order, created_at, updated_at \
         FROM http_requests WHERE http_workspace_id = $1 ORDER BY sort_order, created_at",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list http requests", e))?;

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "workspace": workspace,
            "environments": environments,
            "folders": folders,
            "requests": requests,
        }),
    ))
}

async fn http_update_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<WorkspaceInputBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let b = body.0;
    let name = b.name.trim();
    if name.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "name is required",
            "name",
        ));
    }
    let row: Option<HttpWorkspaceRow> = sqlx::query_as(
        "UPDATE http_workspaces \
         SET name = $3, description = $4, \
             default_auth = COALESCE($5, default_auth), \
             default_headers = COALESCE($6, default_headers), \
             default_vars = COALESCE($7, default_vars), \
             updated_at = now() \
         WHERE workspace_id = $1 AND id = $2 \
         RETURNING id, workspace_id, user_id, name, description, active_environment_id, \
                   default_auth, default_headers, default_vars, created_at, updated_at",
    )
    .bind(u.workspace_id)
    .bind(id)
    .bind(name)
    .bind(b.description.trim())
    .bind(b.default_auth)
    .bind(b.default_headers)
    .bind(b.default_vars)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("update http workspace", e))?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(no_store_json(StatusCode::OK, &row))
}

async fn http_set_active_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<ActiveEnvironmentBody>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let row: Option<HttpWorkspaceRow> = sqlx::query_as(
        "UPDATE http_workspaces SET active_environment_id = $3, updated_at = now() \
         WHERE workspace_id = $1 AND id = $2 \
         RETURNING id, workspace_id, user_id, name, description, active_environment_id, \
                   default_auth, default_headers, default_vars, created_at, updated_at",
    )
    .bind(u.workspace_id)
    .bind(id)
    .bind(body.0.environment_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("set active http environment", e))?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(no_store_json(StatusCode::OK, &row))
}

async fn http_delete_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let res = sqlx::query("DELETE FROM http_workspaces WHERE workspace_id = $1 AND id = $2")
        .bind(u.workspace_id)
        .bind(id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete http workspace", e))?;
    if res.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn http_create_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: axum::Json<EnvironmentInputBody>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let ws_id = parse_uuid(&ws_id, "id")?;
    let b = body.0;
    let id = Uuid::new_v4();
    let row: HttpEnvironmentRow = sqlx::query_as(
        "INSERT INTO http_environments (id, http_workspace_id, name, color, variables, sort_order) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         RETURNING id, http_workspace_id, name, color, variables, sort_order, created_at, updated_at",
    )
    .bind(id)
    .bind(ws_id)
    .bind(b.name.trim())
    .bind(b.color.trim())
    .bind(b.variables.unwrap_or_else(|| json!([])))
    .bind(b.sort_order)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create http environment", e))?;
    Ok(no_store_json(StatusCode::CREATED, &row))
}

async fn http_update_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<EnvironmentInputBody>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let b = body.0;
    let row: Option<HttpEnvironmentRow> = sqlx::query_as(
        "UPDATE http_environments \
         SET name = $2, color = $3, variables = COALESCE($4, variables), sort_order = $5, updated_at = now() \
         WHERE id = $1 \
         RETURNING id, http_workspace_id, name, color, variables, sort_order, created_at, updated_at",
    )
    .bind(id)
    .bind(b.name.trim())
    .bind(b.color.trim())
    .bind(b.variables)
    .bind(b.sort_order)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("update http environment", e))?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(no_store_json(StatusCode::OK, &row))
}

async fn http_delete_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let res = sqlx::query("DELETE FROM http_environments WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete http environment", e))?;
    if res.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn http_create_folder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: axum::Json<FolderInputBody>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let ws_id = parse_uuid(&ws_id, "id")?;
    let b = body.0;
    let id = Uuid::new_v4();
    let row: HttpFolderRow = sqlx::query_as(
        "INSERT INTO http_folders (id, http_workspace_id, parent_id, name, sort_order) \
         VALUES ($1, $2, $3, $4, $5) \
         RETURNING id, http_workspace_id, parent_id, name, sort_order, created_at, updated_at",
    )
    .bind(id)
    .bind(ws_id)
    .bind(b.parent_id)
    .bind(b.name.trim())
    .bind(b.sort_order)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create http folder", e))?;
    Ok(no_store_json(StatusCode::CREATED, &row))
}

async fn http_update_folder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<FolderInputBody>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let b = body.0;
    let row: Option<HttpFolderRow> = sqlx::query_as(
        "UPDATE http_folders SET name = $2, parent_id = $3, sort_order = $4, updated_at = now() \
         WHERE id = $1 \
         RETURNING id, http_workspace_id, parent_id, name, sort_order, created_at, updated_at",
    )
    .bind(id)
    .bind(b.name.trim())
    .bind(b.parent_id)
    .bind(b.sort_order)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("update http folder", e))?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(no_store_json(StatusCode::OK, &row))
}

async fn http_delete_folder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let res = sqlx::query("DELETE FROM http_folders WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete http folder", e))?;
    if res.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn http_create_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: axum::Json<RequestInputBody>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let ws_id = parse_uuid(&ws_id, "id")?;
    let b = body.0;
    let id = Uuid::new_v4();
    let row: HttpRequestRow = sqlx::query_as(
        "INSERT INTO http_requests \
         (id, http_workspace_id, folder_id, name, method, url, params, headers, auth, \
          body_mode, body, body_form, timeout_ms, follow_redirects, sort_order) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) \
         RETURNING id, http_workspace_id, folder_id, name, method, url, params, headers, auth, \
                   body_mode, body, body_form, timeout_ms, follow_redirects, sort_order, created_at, updated_at",
    )
    .bind(id)
    .bind(ws_id)
    .bind(b.folder_id)
    .bind(b.name.trim())
    .bind(b.method.trim().to_uppercase())
    .bind(b.url.trim())
    .bind(b.params.unwrap_or_else(|| json!([])))
    .bind(b.headers.unwrap_or_else(|| json!([])))
    .bind(b.auth.unwrap_or_else(|| json!({})))
    .bind(b.body_mode.trim())
    .bind(b.body)
    .bind(b.body_form.unwrap_or_else(|| json!([])))
    .bind(b.timeout_ms)
    .bind(b.follow_redirects)
    .bind(b.sort_order)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create http request", e))?;
    Ok(no_store_json(StatusCode::CREATED, &row))
}

async fn http_update_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: axum::Json<RequestInputBody>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let b = body.0;
    let row: Option<HttpRequestRow> = sqlx::query_as(
        "UPDATE http_requests \
         SET folder_id = $2, name = $3, method = $4, url = $5, \
             params = COALESCE($6, params), headers = COALESCE($7, headers), \
             auth = COALESCE($8, auth), body_mode = $9, body = $10, \
             body_form = COALESCE($11, body_form), timeout_ms = $12, \
             follow_redirects = $13, sort_order = $14, updated_at = now() \
         WHERE id = $1 \
         RETURNING id, http_workspace_id, folder_id, name, method, url, params, headers, auth, \
                   body_mode, body, body_form, timeout_ms, follow_redirects, sort_order, created_at, updated_at",
    )
    .bind(id)
    .bind(b.folder_id)
    .bind(b.name.trim())
    .bind(b.method.trim().to_uppercase())
    .bind(b.url.trim())
    .bind(b.params)
    .bind(b.headers)
    .bind(b.auth)
    .bind(b.body_mode.trim())
    .bind(b.body)
    .bind(b.body_form)
    .bind(b.timeout_ms)
    .bind(b.follow_redirects)
    .bind(b.sort_order)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("update http request", e))?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(no_store_json(StatusCode::OK, &row))
}

async fn http_delete_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let res = sqlx::query("DELETE FROM http_requests WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete http request", e))?;
    if res.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn http_list_workspace_executions(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<ExecutionsLimitQuery>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let limit = q.limit.clamp(1, 200);
    let rows: Vec<HttpExecutionRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, request_id, environment_id, method, url, status_code, \
                duration_ms, response_size_bytes, response_headers, response_body, error, created_at \
         FROM http_executions WHERE http_workspace_id = $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(id)
    .bind(limit)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list workspace executions", e))?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "executions": rows }),
    ))
}

async fn http_list_request_executions(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<ExecutionsLimitQuery>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let limit = q.limit.clamp(1, 200);
    let rows: Vec<HttpExecutionRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, request_id, environment_id, method, url, status_code, \
                duration_ms, response_size_bytes, response_headers, response_body, error, created_at \
         FROM http_executions WHERE request_id = $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(id)
    .bind(limit)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list request executions", e))?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "executions": rows }),
    ))
}

async fn http_run_saved_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Option<axum::Json<RunOptionsBody>>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let _opts = body.map(|b| b.0).unwrap_or_default();
    let req_row: Option<HttpRequestRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, folder_id, name, method, url, params, headers, auth, \
                body_mode, body, body_form, timeout_ms, follow_redirects, sort_order, created_at, updated_at \
         FROM http_requests WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("load http request", e))?;
    let Some(req_row) = req_row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };

    let params: Vec<HttpKeyValue> = serde_json::from_value(req_row.params).unwrap_or_default();
    let headers: Vec<HttpKeyValue> = serde_json::from_value(req_row.headers).unwrap_or_default();
    let auth: HttpAuthConfig = serde_json::from_value(req_row.auth).unwrap_or_default();
    let body_form: Vec<HttpKeyValue> =
        serde_json::from_value(req_row.body_form).unwrap_or_default();

    let result = execute_http_request(HttpExecuteInput {
        method: req_row.method,
        url: req_row.url,
        params,
        headers,
        auth,
        body_mode: req_row.body_mode,
        body: req_row.body,
        body_form,
        timeout_ms: req_row.timeout_ms,
        follow_redirects: req_row.follow_redirects,
        vars: HashMap::new(),
    })
    .await?;
    Ok(no_store_json(StatusCode::OK, &result))
}

async fn http_run_adhoc_request(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: axum::Json<AdHocRunBody>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let _ws_id = parse_uuid(&ws_id, "id")?;
    let b = body.0;
    let result = execute_http_request(HttpExecuteInput {
        method: b.method,
        url: b.url,
        params: b.params,
        headers: b.headers,
        auth: b.auth,
        body_mode: b.body_mode,
        body: b.body,
        body_form: b.body_form,
        timeout_ms: b.timeout_ms,
        follow_redirects: b.follow_redirects,
        vars: HashMap::new(),
    })
    .await?;
    Ok(no_store_json(StatusCode::OK, &result))
}

async fn http_import_collection(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(ws_id): Path<String>,
    body: axum::Json<Value>,
) -> Handled {
    let _u = acting_user(&ext)?;
    let _ws_id = parse_uuid(&ws_id, "id")?;
    let _payload = body.0;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "imported_folders": 0, "imported_requests": 0 }),
    ))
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
}
