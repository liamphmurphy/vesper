//! Phase 3b Custom Apps, DB Studio, and HTTP Client routes (`vesper-customapps` + `vesper-core::httpclient`).
//!
//! Ported from `server/internal/httpapi/{custom_apps,custom_apps_ws,db_studio,http_client}.go`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_customapps::customapps::{
    Capabilities, CreateInput, HlsRelay, Manifest, McpCallContext, Media, MediaBlobs, Mounts, Nix,
    Service as CustomAppsService, SqlStatement, UpdateInput, classify_sql, classify_sql_batch,
    mode_for,
};
use vesper_customapps::dbstudio::{
    CreateConnectionInput, QueryRequest, SaveQueryInput, Service as DbStudioService,
};
use vesper_harness::agentdef::Mode;
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

pub(crate) mod httpclient;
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

pub(crate) fn custom_apps_service(state: &AppState) -> CustomAppsService {
    let mut svc = CustomAppsService::new(state.pool.clone());
    svc.media = Some(Media::new(
        state.pool.clone(),
        Arc::clone(&state.blobs) as Arc<dyn MediaBlobs>,
        ARTIFACT_BUCKET,
    ));
    svc.hls_relay = Some(HlsRelay::new());
    svc.nix = Some(Nix::new(state.pool.clone()));
    svc
}

pub(crate) fn db_studio_service(state: &AppState) -> DbStudioService {
    DbStudioService::new(state.pool.clone(), None)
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
    connector: Option<String>,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    arguments: Value,
    #[serde(default)]
    approved: bool,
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
            if conn == format!("app:{slug}") || conn == slug {
                (
                    "app.mcp:call".to_owned(),
                    format!("Call MCP tool {tool} on {}", app.summary.name),
                )
            } else {
                (
                    format!("mcp.{conn}:call"),
                    format!("Call MCP tool {conn}.{tool}"),
                )
            }
        }
        "api" => {
            return Err(ApiError::new(
                StatusCode::NOT_IMPLEMENTED,
                ErrorCode::Invalid,
                "in-process API invoke dispatch is not yet wired on the Rust server",
            ));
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

    let mode = mode_for(&app.summary.capabilities, &cap_key);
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
    if mode == MODE_REQUIRES_APPROVAL && !b.approved {
        return Ok(json_response(
            StatusCode::OK,
            &json!({
                "status": "approval_required",
                "capability": cap_key,
                "summary": summary,
            }),
        ));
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
                &json!({ "status": "ok", "sql": res }),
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
                &json!({ "status": "ok", "sql_batch": res }),
            ))
        }
        "mcp" => {
            let tool = b.tool.unwrap_or_default();
            let args = match b.arguments {
                Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            let mcp_app = svc
                .get_mcp_server(u.workspace_id, u.id, &slug)
                .await
                .map_err(ApiError::from)?;
            let res = svc
                .call_mcp_tool(&mcp_app, &tool, args, McpCallContext::default())
                .await
                .map_err(ApiError::from)?;
            Ok(json_response(
                StatusCode::OK,
                &json!({ "status": "ok", "data": res }),
            ))
        }
        _ => unreachable!(),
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

#[derive(Debug, Deserialize)]
struct CustomAppWsQuery {
    #[serde(default)]
    url: String,
    #[serde(default)]
    approved: bool,
}

async fn custom_app_ws(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
    Query(q): Query<CustomAppWsQuery>,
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
    if raw_url.is_empty()
        || raw_url.len() > 2048
        || parsed.scheme() != "wss"
        || parsed.host_str().is_none()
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

    Err(ApiError::new(
        StatusCode::UPGRADE_REQUIRED,
        ErrorCode::Invalid,
        "WebSocket upgrade required",
    ))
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
// HTTP Client handlers (Go `http_client.go`; logic in `httpclient.rs`)
// ---------------------------------------------------------------------------

fn http_service(state: &AppState) -> HttpClientService {
    HttpClientService::new(state.pool.clone())
}

fn http_id(raw: &str, name: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| AppError::invalid(name, "must be a UUID").into())
}

/// Go `httpClientJSON`: the whole body, capped, required and valid JSON.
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

/// Go `strconv.Atoi(r.URL.Query().Get("limit"))`, ignoring errors.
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
    // Go reads the options only when the request has a body.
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
}
