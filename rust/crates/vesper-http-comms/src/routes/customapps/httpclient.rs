//! HTTP client domain: workspaces, environments, folders, requests, execution
//! history and the SSRF-guarded runner.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClientOptions, SafeHttpError, blocked_addr, safe_client};
use vesper_core::secrets::{SecretBox, SecretsError};

pub const AUTH_INHERIT: &str = "inherit";
pub const AUTH_NONE: &str = "none";
pub const AUTH_BEARER: &str = "bearer";
pub const AUTH_BASIC: &str = "basic";
pub const AUTH_APIKEY: &str = "apikey";
pub const AUTH_OAUTH2: &str = "oauth2";

pub const API_KEY_IN_HEADER: &str = "header";
pub const API_KEY_IN_QUERY: &str = "query";

pub const BODY_NONE: &str = "none";
pub const BODY_JSON: &str = "json";
pub const BODY_RAW: &str = "raw";
pub const BODY_FORM_URLENCODED: &str = "form_urlencoded";
pub const BODY_MULTIPART: &str = "multipart";

const DEFAULT_TIMEOUT_MS: i32 = 30_000;
const MIN_TIMEOUT_MS: i32 = 100;
const MAX_TIMEOUT_MS: i32 = 120_000;
const MAX_EXEC_LIMIT: i64 = 100;
const MAX_RESPONSE_BYTES: usize = 2 << 20;
const MAX_REDIRECTS: usize = 10;
/// How long before it expires an OAuth access token counts as stale.
const REFRESH_EARLY: i64 = 60;

pub(super) const VALID_METHODS: [&str; 7] =
    ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const VALID_BODY_MODES: [&str; 5] = [
    BODY_NONE,
    BODY_JSON,
    BODY_RAW,
    BODY_FORM_URLENCODED,
    BODY_MULTIPART,
];
const VALID_COLORS: [&str; 6] = ["green", "amber", "red", "blue", "purple", "gray"];

/// Decodes JSON `null` into a field's zero value.
fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

/// A toggleable key-value pair for headers, query params or form fields.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeyValue {
    #[serde(default, deserialize_with = "nullable")]
    pub key: String,
    #[serde(default, deserialize_with = "nullable")]
    pub value: String,
    #[serde(default, deserialize_with = "nullable")]
    pub enabled: bool,
}

/// A workspace or environment variable; with `secret_handle` set the value is
/// resolved from `user_secrets` when it is used.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EnvVar {
    #[serde(default, deserialize_with = "nullable")]
    pub key: String,
    #[serde(default, deserialize_with = "nullable")]
    pub value: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub secret_handle: String,
    #[serde(default, deserialize_with = "nullable")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OAuth2Config {
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub grant_type: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub token_url: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub client_id: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub client_secret: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub scope: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub audience: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AuthConfig {
    #[serde(rename = "type", default, deserialize_with = "nullable")]
    pub kind: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub token: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub username: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub password: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub api_key_name: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub api_key_value: String,
    #[serde(
        default,
        deserialize_with = "nullable",
        skip_serializing_if = "is_empty_str"
    )]
    pub api_key_in: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth2: Option<OAuth2Config>,
}

impl AuthConfig {
    pub fn of(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Workspace {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub active_environment_id: Option<Uuid>,
    pub default_auth: AuthConfig,
    pub default_headers: Vec<KeyValue>,
    pub default_vars: Vec<EnvVar>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Environment {
    pub id: Uuid,
    pub http_workspace_id: Uuid,
    pub name: String,
    pub color: String,
    pub variables: Vec<EnvVar>,
    pub sort_order: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub id: Uuid,
    pub http_workspace_id: Uuid,
    pub parent_folder_id: Option<Uuid>,
    pub name: String,
    pub default_auth: AuthConfig,
    pub default_headers: Vec<KeyValue>,
    pub sort_order: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Request {
    pub id: Uuid,
    pub http_workspace_id: Uuid,
    pub folder_id: Option<Uuid>,
    pub name: String,
    pub method: String,
    pub url: String,
    pub params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub auth: AuthConfig,
    pub body_mode: String,
    pub body: String,
    pub body_form: Vec<KeyValue>,
    pub timeout_ms: i32,
    pub follow_redirects: bool,
    pub sort_order: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One server-side HTTP call and its masked response.
#[derive(Debug, Clone, Serialize)]
pub struct Execution {
    pub id: Uuid,
    pub http_workspace_id: Uuid,
    pub request_id: Option<Uuid>,
    pub environment_id: Option<Uuid>,
    pub environment_name: String,
    pub method: String,
    pub resolved_url: String,
    pub request_headers: BTreeMap<String, String>,
    pub request_body: String,
    pub status_code: i32,
    pub status_text: String,
    pub duration_ms: i32,
    pub size_bytes: i32,
    pub response_headers: BTreeMap<String, Vec<String>>,
    pub response_body: String,
    pub response_truncated: bool,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub error: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceBundle {
    pub workspace: Workspace,
    pub environments: Vec<Environment>,
    pub folders: Vec<Folder>,
    pub requests: Vec<Request>,
}

// ---------------------------------------------------------------------------
// Inputs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize)]
pub struct WorkspaceInput {
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub description: String,
    #[serde(default)]
    pub active_environment_id: Option<Uuid>,
    #[serde(default, deserialize_with = "nullable")]
    pub default_auth: AuthConfig,
    #[serde(default, deserialize_with = "nullable")]
    pub default_headers: Vec<KeyValue>,
    #[serde(default, deserialize_with = "nullable")]
    pub default_vars: Vec<EnvVar>,
    #[serde(default, deserialize_with = "nullable")]
    pub seed_environments: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EnvironmentInput {
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub color: String,
    #[serde(default, deserialize_with = "nullable")]
    pub variables: Vec<EnvVar>,
    #[serde(default, deserialize_with = "nullable")]
    pub sort_order: i32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FolderInput {
    #[serde(default)]
    pub parent_folder_id: Option<Uuid>,
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub default_auth: AuthConfig,
    #[serde(default, deserialize_with = "nullable")]
    pub default_headers: Vec<KeyValue>,
    #[serde(default, deserialize_with = "nullable")]
    pub sort_order: i32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RequestInput {
    #[serde(default)]
    pub folder_id: Option<Uuid>,
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub method: String,
    #[serde(default, deserialize_with = "nullable")]
    pub url: String,
    #[serde(default, deserialize_with = "nullable")]
    pub params: Vec<KeyValue>,
    #[serde(default, deserialize_with = "nullable")]
    pub headers: Vec<KeyValue>,
    #[serde(default, deserialize_with = "nullable")]
    pub auth: AuthConfig,
    #[serde(default, deserialize_with = "nullable")]
    pub body_mode: String,
    #[serde(default, deserialize_with = "nullable")]
    pub body: String,
    #[serde(default, deserialize_with = "nullable")]
    pub body_form: Vec<KeyValue>,
    #[serde(default, deserialize_with = "nullable")]
    pub timeout_ms: i32,
    #[serde(default)]
    pub follow_redirects: Option<bool>,
    #[serde(default, deserialize_with = "nullable")]
    pub sort_order: i32,
}

/// The sheets data-feed port onto the HTTP Client: runs a saved request with
/// default options.
pub struct SheetsFeedRunner(pub Service);

impl vesper_knowledge::sheets::ports::SavedRequestRunner for SheetsFeedRunner {
    fn run_saved_request<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        request_id: Uuid,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<vesper_knowledge::sheets::ports::HttpExecution, AppError>,
    > {
        Box::pin(async move {
            let ex = self
                .0
                .run_saved_request(ws, user, request_id, RunOptions::default())
                .await?;
            Ok(vesper_knowledge::sheets::ports::HttpExecution {
                error: ex.error,
                status_code: ex.status_code,
                response_body: ex.response_body,
            })
        })
    }
}

/// Options for running a saved request.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunOptions {
    pub expected_versions: Option<serde_json::Value>,
    #[serde(default)]
    pub environment_id: Option<Uuid>,
    #[serde(default, rename = "override")]
    pub override_request: Option<RequestInput>,
}

/// Executes an unsaved request inside a workspace.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdHocRunInput {
    #[serde(default)]
    pub environment_id: Option<Uuid>,
    #[serde(default)]
    pub request_id: Option<Uuid>,
    #[serde(default, deserialize_with = "nullable")]
    pub request: RequestInput,
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct WorkspaceRow {
    id: Uuid,
    name: String,
    description: String,
    active_environment_id: Option<Uuid>,
    default_auth: Value,
    default_headers: Value,
    default_vars: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct EnvironmentRow {
    id: Uuid,
    http_workspace_id: Uuid,
    name: String,
    color: String,
    variables: Value,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct FolderRow {
    id: Uuid,
    http_workspace_id: Uuid,
    parent_folder_id: Option<Uuid>,
    name: String,
    default_auth: Value,
    default_headers: Value,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct RequestRow {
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

#[derive(sqlx::FromRow)]
struct ExecutionRow {
    id: Uuid,
    http_workspace_id: Uuid,
    request_id: Option<Uuid>,
    environment_id: Option<Uuid>,
    environment_name: String,
    method: String,
    resolved_url: String,
    request_headers: Value,
    request_body: String,
    status_code: i32,
    status_text: String,
    duration_ms: i32,
    size_bytes: i32,
    response_headers: Value,
    response_body: String,
    response_truncated: bool,
    error: String,
    created_at: DateTime<Utc>,
}

/// A stored value that won't decode falls back.
fn decode<T: DeserializeOwned + Default>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

fn decode_auth(v: &Value, fallback: &str) -> AuthConfig {
    let mut a: AuthConfig =
        serde_json::from_value(v.clone()).unwrap_or_else(|_| AuthConfig::of(fallback));
    if a.kind.is_empty() {
        a.kind = fallback.to_owned();
    }
    a
}

fn workspace_from_row(r: WorkspaceRow) -> Workspace {
    Workspace {
        id: r.id,
        name: r.name,
        description: r.description,
        active_environment_id: r.active_environment_id,
        default_auth: decode_auth(&r.default_auth, AUTH_NONE),
        default_headers: decode(&r.default_headers),
        default_vars: decode(&r.default_vars),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn env_from_row(r: EnvironmentRow) -> Environment {
    Environment {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        name: r.name,
        color: r.color,
        variables: decode(&r.variables),
        sort_order: r.sort_order,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn folder_from_row(r: FolderRow) -> Folder {
    Folder {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        parent_folder_id: r.parent_folder_id,
        name: r.name,
        default_auth: decode_auth(&r.default_auth, AUTH_INHERIT),
        default_headers: decode(&r.default_headers),
        sort_order: r.sort_order,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn request_from_row(r: RequestRow) -> Request {
    Request {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        folder_id: r.folder_id,
        name: r.name,
        method: r.method,
        url: r.url,
        params: decode(&r.params),
        headers: decode(&r.headers),
        auth: decode_auth(&r.auth, AUTH_INHERIT),
        body_mode: r.body_mode,
        body: r.body,
        body_form: decode(&r.body_form),
        timeout_ms: r.timeout_ms,
        follow_redirects: r.follow_redirects,
        sort_order: r.sort_order,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn execution_from_row(r: ExecutionRow) -> Execution {
    Execution {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        request_id: r.request_id,
        environment_id: r.environment_id,
        environment_name: r.environment_name,
        method: r.method,
        resolved_url: r.resolved_url,
        request_headers: decode(&r.request_headers),
        request_body: r.request_body,
        status_code: r.status_code,
        status_text: r.status_text,
        duration_ms: r.duration_ms,
        size_bytes: r.size_bytes,
        response_headers: decode(&r.response_headers),
        response_body: r.response_body,
        response_truncated: r.response_truncated,
        error: r.error,
        created_at: r.created_at,
    }
}

fn to_json<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// No row is a 404, anything else an internal error.
fn db(e: sqlx::Error) -> AppError {
    match e {
        sqlx::Error::RowNotFound => AppError::NotFound,
        other => AppError::internal(other),
    }
}

fn is_unique_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "23505")
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn valid_name(field: &str, raw: &str, max_len: usize) -> Result<String, AppError> {
    let v = raw.trim();
    if v.is_empty() || v.len() > max_len {
        return Err(AppError::invalid(
            field,
            format!("must be 1-{max_len} characters"),
        ));
    }
    Ok(v.to_owned())
}

pub fn valid_auth(mut a: AuthConfig, allow_inherit: bool) -> Result<AuthConfig, AppError> {
    let mut t = a.kind.trim().to_lowercase();
    if t.is_empty() {
        t = if allow_inherit {
            AUTH_INHERIT.to_owned()
        } else {
            AUTH_NONE.to_owned()
        };
    }
    match t.as_str() {
        AUTH_INHERIT => {
            if !allow_inherit {
                return Err(AppError::invalid(
                    "auth.type",
                    "workspace default auth cannot be inherit",
                ));
            }
        }
        AUTH_NONE | AUTH_BEARER | AUTH_BASIC => {}
        AUTH_APIKEY => {
            let mut place = a.api_key_in.trim().to_lowercase();
            if place.is_empty() {
                place = API_KEY_IN_HEADER.to_owned();
            }
            if place != API_KEY_IN_HEADER && place != API_KEY_IN_QUERY {
                return Err(AppError::invalid(
                    "auth.api_key_in",
                    "must be header or query",
                ));
            }
            a.api_key_in = place;
        }
        AUTH_OAUTH2 => {
            let o = a.oauth2.get_or_insert_with(|| OAuth2Config {
                grant_type: "client_credentials".to_owned(),
                ..OAuth2Config::default()
            });
            if o.grant_type.is_empty() {
                o.grant_type = "client_credentials".to_owned();
            }
            if o.grant_type != "client_credentials" {
                return Err(AppError::invalid(
                    "auth.oauth2.grant_type",
                    "only client_credentials is supported",
                ));
            }
        }
        _ => {
            return Err(AppError::invalid(
                "auth.type",
                "must be inherit, none, bearer, basic, apikey, or oauth2",
            ));
        }
    }
    a.kind = t;
    Ok(a)
}

fn clean_env_vars(input: &[EnvVar]) -> Vec<EnvVar> {
    input
        .iter()
        .map(|v| EnvVar {
            key: v.key.trim().to_owned(),
            secret_handle: v.secret_handle.trim().to_owned(),
            ..v.clone()
        })
        .collect()
}

pub fn normalize_method(raw: &str) -> Result<String, AppError> {
    let mut m = raw.trim().to_uppercase();
    if m.is_empty() {
        m = "GET".to_owned();
    }
    if !VALID_METHODS.contains(&m.as_str()) {
        return Err(AppError::invalid(
            "method",
            format!("must be one of {}", VALID_METHODS.join(", ")),
        ));
    }
    Ok(m)
}

pub fn normalize_body_mode(raw: &str) -> Result<String, AppError> {
    let mut m = raw.trim().to_lowercase();
    if m.is_empty() {
        m = BODY_NONE.to_owned();
    }
    if !VALID_BODY_MODES.contains(&m.as_str()) {
        return Err(AppError::invalid(
            "body_mode",
            format!("must be one of {}", VALID_BODY_MODES.join(", ")),
        ));
    }
    Ok(m)
}

fn normalize_env_color(raw: &str) -> String {
    let c = raw.trim().to_lowercase();
    if VALID_COLORS.contains(&c.as_str()) {
        c
    } else {
        "green".to_owned()
    }
}

fn clamp_timeout(ms: i32) -> i32 {
    if ms <= 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
    }
}

/// Quotes the short names the messages mention.
fn quoted(s: &str) -> String {
    format!("{s:?}")
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

/// Manages HTTP workspaces, environments, folders, requests and execution.
#[derive(Clone)]
pub struct Service {
    pub(super) pool: PgPool,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn get_workspace_row(&self, ws: Uuid, id: Uuid) -> Result<WorkspaceRow, AppError> {
        sqlx::query_as("SELECT * FROM http_workspaces WHERE id = $1 AND workspace_id = $2")
            .bind(id)
            .bind(ws)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn get_environment_row(&self, ws: Uuid, id: Uuid) -> Result<EnvironmentRow, sqlx::Error> {
        sqlx::query_as(
            "SELECT e.* FROM http_environments e
             JOIN http_workspaces w ON w.id = e.http_workspace_id
             WHERE e.id = $1 AND w.workspace_id = $2",
        )
        .bind(id)
        .bind(ws)
        .fetch_one(&self.pool)
        .await
    }

    async fn get_folder_row(&self, ws: Uuid, id: Uuid) -> Result<FolderRow, sqlx::Error> {
        sqlx::query_as(
            "SELECT f.* FROM http_folders f
             JOIN http_workspaces w ON w.id = f.http_workspace_id
             WHERE f.id = $1 AND w.workspace_id = $2",
        )
        .bind(id)
        .bind(ws)
        .fetch_one(&self.pool)
        .await
    }

    async fn get_request_row(&self, ws: Uuid, id: Uuid) -> Result<RequestRow, sqlx::Error> {
        sqlx::query_as(
            "SELECT r.* FROM http_requests r
             JOIN http_workspaces w ON w.id = r.http_workspace_id
             WHERE r.id = $1 AND w.workspace_id = $2",
        )
        .bind(id)
        .bind(ws)
        .fetch_one(&self.pool)
        .await
    }

    /// Checks `id` is a workspace of `ws`: 404 otherwise.
    pub async fn require_workspace(&self, ws: Uuid, id: Uuid) -> Result<(), AppError> {
        self.get_workspace_row(ws, id).await.map(|_| ())
    }

    pub async fn list_workspaces(&self, ws: Uuid) -> Result<Vec<Workspace>, AppError> {
        let rows: Vec<WorkspaceRow> = sqlx::query_as(
            "SELECT * FROM http_workspaces WHERE workspace_id = $1
             ORDER BY updated_at DESC, created_at DESC",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(workspace_from_row).collect())
    }

    pub async fn get_workspace_bundle(
        &self,
        ws: Uuid,
        id: Uuid,
    ) -> Result<WorkspaceBundle, AppError> {
        let workspace = workspace_from_row(self.get_workspace_row(ws, id).await?);
        let envs: Vec<EnvironmentRow> = sqlx::query_as(
            "SELECT * FROM http_environments WHERE http_workspace_id = $1
             ORDER BY sort_order, created_at",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let folders = self.list_folder_rows(id).await?;
        let reqs: Vec<RequestRow> = sqlx::query_as(
            "SELECT * FROM http_requests WHERE http_workspace_id = $1
             ORDER BY sort_order, created_at",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(WorkspaceBundle {
            workspace,
            environments: envs.into_iter().map(env_from_row).collect(),
            folders: folders.into_iter().map(folder_from_row).collect(),
            requests: reqs.into_iter().map(request_from_row).collect(),
        })
    }

    async fn list_folder_rows(&self, http_ws: Uuid) -> Result<Vec<FolderRow>, AppError> {
        sqlx::query_as(
            "SELECT * FROM http_folders WHERE http_workspace_id = $1
             ORDER BY sort_order, created_at",
        )
        .bind(http_ws)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    async fn insert_environment(
        &self,
        http_ws: Uuid,
        name: &str,
        color: &str,
        vars: &[EnvVar],
        sort_order: i32,
    ) -> Result<EnvironmentRow, sqlx::Error> {
        sqlx::query_as(
            "INSERT INTO http_environments (http_workspace_id, name, color, variables, sort_order)
             VALUES ($1, $2, $3, $4, $5) RETURNING *",
        )
        .bind(http_ws)
        .bind(name)
        .bind(color)
        .bind(to_json(&vars))
        .bind(sort_order)
        .fetch_one(&self.pool)
        .await
    }

    /// Creates a workspace, optionally seeding nonprod/prod environments.
    pub async fn create_workspace(
        &self,
        ws: Uuid,
        user: Uuid,
        input: WorkspaceInput,
    ) -> Result<WorkspaceBundle, AppError> {
        let name = valid_name("name", &input.name, 120)?;
        let auth = valid_auth(input.default_auth, false)?;
        let row: WorkspaceRow = sqlx::query_as(
            "INSERT INTO http_workspaces
               (workspace_id, user_id, name, description, default_auth, default_headers, default_vars)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING *",
        )
        .bind(ws)
        .bind(user)
        .bind(&name)
        .bind(input.description.trim())
        .bind(to_json(&auth))
        .bind(to_json(&input.default_headers))
        .bind(to_json(&clean_env_vars(&input.default_vars)))
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        if input.seed_environments {
            let var = |url: &str| {
                vec![EnvVar {
                    key: "base_url".to_owned(),
                    value: url.to_owned(),
                    secret_handle: String::new(),
                    enabled: true,
                }]
            };
            let nonprod = self
                .insert_environment(
                    row.id,
                    "nonprod",
                    "green",
                    &var("https://api.nonprod.example.com"),
                    0,
                )
                .await
                .map_err(db)?;
            self.insert_environment(row.id, "prod", "red", &var("https://api.example.com"), 1)
                .await
                .map_err(db)?;
            sqlx::query(
                "UPDATE http_workspaces SET active_environment_id = $3, updated_at = now()
                 WHERE id = $1 AND workspace_id = $2",
            )
            .bind(row.id)
            .bind(ws)
            .bind(nonprod.id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        }
        self.get_workspace_bundle(ws, row.id).await
    }

    pub async fn update_workspace(
        &self,
        ws: Uuid,
        id: Uuid,
        input: WorkspaceInput,
    ) -> Result<Workspace, AppError> {
        let name = valid_name("name", &input.name, 120)?;
        let auth = valid_auth(input.default_auth, false)?;
        if let Some(env_id) = input.active_environment_id {
            let env = self
                .get_environment_row(ws, env_id)
                .await
                .map_err(|_| AppError::invalid("active_environment_id", "unknown environment"))?;
            if env.http_workspace_id != id {
                return Err(AppError::invalid(
                    "active_environment_id",
                    "environment belongs to another workspace",
                ));
            }
        }
        let row: WorkspaceRow = sqlx::query_as(
            "UPDATE http_workspaces
             SET name = $3, description = $4, active_environment_id = $5,
                 default_auth = $6, default_headers = $7, default_vars = $8, updated_at = now()
             WHERE id = $1 AND workspace_id = $2 RETURNING *",
        )
        .bind(id)
        .bind(ws)
        .bind(&name)
        .bind(input.description.trim())
        .bind(input.active_environment_id)
        .bind(to_json(&auth))
        .bind(to_json(&input.default_headers))
        .bind(to_json(&clean_env_vars(&input.default_vars)))
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(workspace_from_row(row))
    }

    pub async fn set_active_environment(
        &self,
        ws: Uuid,
        id: Uuid,
        env_id: Option<Uuid>,
    ) -> Result<Workspace, AppError> {
        if let Some(env_id) = env_id {
            let env = self
                .get_environment_row(ws, env_id)
                .await
                .map_err(|_| AppError::invalid("environment_id", "unknown environment"))?;
            if env.http_workspace_id != id {
                return Err(AppError::invalid(
                    "environment_id",
                    "environment belongs to another workspace",
                ));
            }
        }
        let row: WorkspaceRow = sqlx::query_as(
            "UPDATE http_workspaces SET active_environment_id = $3, updated_at = now()
             WHERE id = $1 AND workspace_id = $2 RETURNING *",
        )
        .bind(id)
        .bind(ws)
        .bind(env_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(workspace_from_row(row))
    }

    pub async fn delete_workspace(&self, ws: Uuid, id: Uuid) -> Result<(), AppError> {
        let n = sqlx::query("DELETE FROM http_workspaces WHERE id = $1 AND workspace_id = $2")
            .bind(id)
            .bind(ws)
            .execute(&self.pool)
            .await
            .map_err(db)?
            .rows_affected();
        if n == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    pub async fn create_environment(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        input: EnvironmentInput,
    ) -> Result<Environment, AppError> {
        self.require_workspace(ws, http_ws).await?;
        let name = valid_name("name", &input.name, 80)?;
        match self
            .insert_environment(
                http_ws,
                &name,
                &normalize_env_color(&input.color),
                &clean_env_vars(&input.variables),
                input.sort_order,
            )
            .await
        {
            Ok(row) => Ok(env_from_row(row)),
            Err(e) if is_unique_violation(&e) => Err(AppError::conflict_field(
                "name",
                format!("environment {} already exists", quoted(&name)),
            )),
            Err(e) => Err(AppError::internal(e)),
        }
    }

    pub async fn update_environment(
        &self,
        ws: Uuid,
        env_id: Uuid,
        input: EnvironmentInput,
    ) -> Result<Environment, AppError> {
        let name = valid_name("name", &input.name, 80)?;
        let res: Result<EnvironmentRow, sqlx::Error> = sqlx::query_as(
            "UPDATE http_environments e
             SET name = $3, color = $4, variables = $5, sort_order = $6, updated_at = now()
             FROM http_workspaces w
             WHERE e.id = $1 AND e.http_workspace_id = w.id AND w.workspace_id = $2
             RETURNING e.*",
        )
        .bind(env_id)
        .bind(ws)
        .bind(&name)
        .bind(normalize_env_color(&input.color))
        .bind(to_json(&clean_env_vars(&input.variables)))
        .bind(input.sort_order)
        .fetch_one(&self.pool)
        .await;
        match res {
            Ok(row) => Ok(env_from_row(row)),
            Err(e) if is_unique_violation(&e) => Err(AppError::conflict_field(
                "name",
                format!("environment {} already exists", quoted(&name)),
            )),
            Err(e) => Err(db(e)),
        }
    }

    pub async fn delete_environment(&self, ws: Uuid, env_id: Uuid) -> Result<(), AppError> {
        let n = sqlx::query(
            "DELETE FROM http_environments e USING http_workspaces w
             WHERE e.id = $1 AND e.http_workspace_id = w.id AND w.workspace_id = $2",
        )
        .bind(env_id)
        .bind(ws)
        .execute(&self.pool)
        .await
        .map_err(db)?
        .rows_affected();
        if n == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    async fn check_parent_folder(
        &self,
        http_ws: Uuid,
        self_id: Option<Uuid>,
        parent_id: Option<Uuid>,
    ) -> Result<(), AppError> {
        let Some(parent_id) = parent_id else {
            return Ok(());
        };
        if self_id == Some(parent_id) {
            return Err(AppError::invalid(
                "parent_folder_id",
                "folder cannot be its own parent",
            ));
        }
        let rows = self.list_folder_rows(http_ws).await?;
        let by_id: HashMap<Uuid, &FolderRow> = rows.iter().map(|r| (r.id, r)).collect();
        let mut cur = Some(parent_id);
        let mut depth = 0;
        while let Some(id) = cur {
            if depth > 64 {
                return Err(AppError::invalid(
                    "parent_folder_id",
                    "folder hierarchy cycle",
                ));
            }
            let Some(f) = by_id.get(&id) else {
                return Err(AppError::invalid(
                    "parent_folder_id",
                    "parent folder not in this workspace",
                ));
            };
            if self_id == Some(f.id) {
                return Err(AppError::invalid(
                    "parent_folder_id",
                    "folder hierarchy cannot contain a cycle",
                ));
            }
            cur = f.parent_folder_id;
            depth += 1;
        }
        Ok(())
    }

    pub async fn create_folder(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        input: FolderInput,
    ) -> Result<Folder, AppError> {
        self.require_workspace(ws, http_ws).await?;
        let name = valid_name("name", &input.name, 120)?;
        let auth = valid_auth(input.default_auth, true)?;
        self.check_parent_folder(http_ws, None, input.parent_folder_id)
            .await?;
        let row: FolderRow = sqlx::query_as(
            "INSERT INTO http_folders
               (http_workspace_id, parent_folder_id, name, default_auth, default_headers, sort_order)
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING *",
        )
        .bind(http_ws)
        .bind(input.parent_folder_id)
        .bind(&name)
        .bind(to_json(&auth))
        .bind(to_json(&input.default_headers))
        .bind(input.sort_order)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(folder_from_row(row))
    }

    pub async fn update_folder(
        &self,
        ws: Uuid,
        folder_id: Uuid,
        input: FolderInput,
    ) -> Result<Folder, AppError> {
        let existing = self.get_folder_row(ws, folder_id).await.map_err(db)?;
        let name = valid_name("name", &input.name, 120)?;
        let auth = valid_auth(input.default_auth, true)?;
        self.check_parent_folder(
            existing.http_workspace_id,
            Some(folder_id),
            input.parent_folder_id,
        )
        .await?;
        let row: FolderRow = sqlx::query_as(
            "UPDATE http_folders f
             SET parent_folder_id = $3, name = $4, default_auth = $5, default_headers = $6,
                 sort_order = $7, updated_at = now()
             FROM http_workspaces w
             WHERE f.id = $1 AND f.http_workspace_id = w.id AND w.workspace_id = $2
             RETURNING f.*",
        )
        .bind(folder_id)
        .bind(ws)
        .bind(input.parent_folder_id)
        .bind(&name)
        .bind(to_json(&auth))
        .bind(to_json(&input.default_headers))
        .bind(input.sort_order)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(folder_from_row(row))
    }

    /// The folder `id` of `ws`, for the importer's metadata update.
    pub async fn get_folder(&self, ws: Uuid, id: Uuid) -> Result<Folder, AppError> {
        self.get_folder_row(ws, id)
            .await
            .map(folder_from_row)
            .map_err(db)
    }

    /// Checks `folder` belongs to `http_ws`: `invalid` otherwise.
    pub async fn require_folder_in(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        folder: Uuid,
    ) -> Result<(), AppError> {
        match self.get_folder_row(ws, folder).await {
            Ok(f) if f.http_workspace_id == http_ws => Ok(()),
            _ => Err(AppError::invalid(
                "folder_id",
                "unknown folder in this workspace",
            )),
        }
    }

    pub async fn delete_folder(&self, ws: Uuid, folder_id: Uuid) -> Result<(), AppError> {
        let n = sqlx::query(
            "DELETE FROM http_folders f USING http_workspaces w
             WHERE f.id = $1 AND f.http_workspace_id = w.id AND w.workspace_id = $2",
        )
        .bind(folder_id)
        .bind(ws)
        .execute(&self.pool)
        .await
        .map_err(db)?
        .rows_affected();
        if n == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    pub async fn create_request(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        input: RequestInput,
    ) -> Result<Request, AppError> {
        self.require_workspace(ws, http_ws).await?;
        if let Some(folder) = input.folder_id {
            self.require_folder_in(ws, http_ws, folder).await?;
        }
        let name = valid_name("name", &input.name, 160)?;
        let method = normalize_method(&input.method)?;
        let body_mode = normalize_body_mode(&input.body_mode)?;
        let auth = valid_auth(input.auth, true)?;
        let timeout = clamp_timeout(input.timeout_ms);
        let follow = input.follow_redirects.unwrap_or(true);
        let row: RequestRow = sqlx::query_as(
            "INSERT INTO http_requests (
               http_workspace_id, folder_id, name, method, url, params, headers, auth,
               body_mode, body, body_form, timeout_ms, follow_redirects, sort_order)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
             RETURNING *",
        )
        .bind(http_ws)
        .bind(input.folder_id)
        .bind(&name)
        .bind(&method)
        .bind(input.url.trim())
        .bind(to_json(&input.params))
        .bind(to_json(&input.headers))
        .bind(to_json(&auth))
        .bind(&body_mode)
        .bind(&input.body)
        .bind(to_json(&input.body_form))
        .bind(timeout)
        .bind(follow)
        .bind(input.sort_order)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(request_from_row(row))
    }

    pub async fn update_request(
        &self,
        ws: Uuid,
        req_id: Uuid,
        input: RequestInput,
    ) -> Result<Request, AppError> {
        let existing = self.get_request_row(ws, req_id).await.map_err(db)?;
        if let Some(folder) = input.folder_id {
            self.require_folder_in(ws, existing.http_workspace_id, folder)
                .await?;
        }
        let name = valid_name("name", &input.name, 160)?;
        let method = normalize_method(&input.method)?;
        let body_mode = normalize_body_mode(&input.body_mode)?;
        let auth = valid_auth(input.auth, true)?;
        let timeout = clamp_timeout(input.timeout_ms);
        let follow = input.follow_redirects.unwrap_or(existing.follow_redirects);
        let row: RequestRow = sqlx::query_as(
            "UPDATE http_requests r
             SET folder_id = $3, name = $4, method = $5, url = $6, params = $7, headers = $8,
                 auth = $9, body_mode = $10, body = $11, body_form = $12, timeout_ms = $13,
                 follow_redirects = $14, sort_order = $15, updated_at = now()
             FROM http_workspaces w
             WHERE r.id = $1 AND r.http_workspace_id = w.id AND w.workspace_id = $2
             RETURNING r.*",
        )
        .bind(req_id)
        .bind(ws)
        .bind(input.folder_id)
        .bind(&name)
        .bind(&method)
        .bind(input.url.trim())
        .bind(to_json(&input.params))
        .bind(to_json(&input.headers))
        .bind(to_json(&auth))
        .bind(&body_mode)
        .bind(&input.body)
        .bind(to_json(&input.body_form))
        .bind(timeout)
        .bind(follow)
        .bind(input.sort_order)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(request_from_row(row))
    }

    pub async fn delete_request(&self, ws: Uuid, req_id: Uuid) -> Result<(), AppError> {
        let n = sqlx::query(
            "DELETE FROM http_requests r USING http_workspaces w
             WHERE r.id = $1 AND r.http_workspace_id = w.id AND w.workspace_id = $2",
        )
        .bind(req_id)
        .bind(ws)
        .execute(&self.pool)
        .await
        .map_err(db)?
        .rows_affected();
        if n == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    fn exec_limit(limit: i64) -> i64 {
        if limit <= 0 || limit > MAX_EXEC_LIMIT {
            30
        } else {
            limit
        }
    }

    pub async fn list_executions_by_workspace(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        limit: i64,
    ) -> Result<Vec<Execution>, AppError> {
        self.require_workspace(ws, http_ws).await?;
        let rows: Vec<ExecutionRow> = sqlx::query_as(
            "SELECT e.* FROM http_executions e
             JOIN http_workspaces w ON w.id = e.http_workspace_id
             WHERE e.http_workspace_id = $1 AND w.workspace_id = $2
             ORDER BY e.created_at DESC LIMIT $3",
        )
        .bind(http_ws)
        .bind(ws)
        .bind(Self::exec_limit(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(execution_from_row).collect())
    }

    pub async fn list_executions_by_request(
        &self,
        ws: Uuid,
        req_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Execution>, AppError> {
        self.get_request_row(ws, req_id).await.map_err(db)?;
        let rows: Vec<ExecutionRow> = sqlx::query_as(
            "SELECT e.* FROM http_executions e
             JOIN http_workspaces w ON w.id = e.http_workspace_id
             WHERE e.request_id = $1 AND w.workspace_id = $2
             ORDER BY e.created_at DESC LIMIT $3",
        )
        .bind(req_id)
        .bind(ws)
        .bind(Self::exec_limit(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(execution_from_row).collect())
    }
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

/// A `user_secrets` row, the columns a request needs.
#[derive(Debug, Clone, sqlx::FromRow)]
struct SecretRow {
    id: Uuid,
    workspace_id: Uuid,
    handle: String,
    kind: String,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
    allowed_hosts: Vec<String>,
    read_policy: String,
    write_policy: String,
    expires_at: Option<DateTime<Utc>>,
    signed_in_at: Option<DateTime<Utc>>,
    oauth_error: String,
}

#[derive(Default)]
struct ResolvedVars {
    values: HashMap<String, String>,
    secret_vars: HashMap<String, String>,
    /// Secrets this request resolved, by handle (sorted).
    used_secrets: BTreeMap<String, SecretRow>,
    secret_cache: HashMap<String, String>,
    secret_values: Vec<String>,
    /// Canonical names of custom credential headers (apikey in header mode).
    credential_headers: Vec<String>,
}

/// Headers with canonical keys and replace-on-set semantics.
#[derive(Default)]
struct Headers(Vec<(String, String)>);

impl Headers {
    fn set(&mut self, key: &str, value: &str) {
        let key = canonical_header_key(key);
        self.0.retain(|(k, _)| *k != key);
        self.0.push((key, value.to_owned()));
    }

    fn get(&self, key: &str) -> &str {
        let key = canonical_header_key(key);
        self.0
            .iter()
            .find(|(k, _)| *k == key)
            .map_or("", |(_, v)| v.as_str())
    }
}

pub fn canonical_header_key(k: &str) -> String {
    let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
    if k.is_empty() || !k.chars().all(token) {
        return k.to_owned();
    }
    let mut upper = true;
    let mut out = String::with_capacity(k.len());
    for c in k.chars() {
        out.push(if upper {
            c.to_ascii_uppercase()
        } else {
            c.to_ascii_lowercase()
        });
        upper = c == '-';
    }
    out
}

fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Keys sorted, values in insertion order.
fn encode_values(pairs: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = pairs.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    sorted
        .iter()
        .map(|(k, v)| format!("{}={}", query_escape(k), query_escape(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn mask_secrets(s: &str, secrets: &[String]) -> String {
    if s.is_empty() || secrets.is_empty() {
        return s.to_owned();
    }
    let mut uniq: Vec<&String> = Vec::new();
    for sec in secrets {
        if sec.len() >= 3 && !uniq.contains(&sec) {
            uniq.push(sec);
        }
    }
    uniq.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut forms: Vec<String> = Vec::new();
    for sec in uniq {
        for f in secret_forms(sec) {
            if f.len() >= 3 && !forms.contains(&f) {
                forms.push(f);
            }
        }
    }
    forms.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = s.to_owned();
    for f in forms {
        out = out.replace(f.as_str(), "[secret]");
    }
    out
}

/// Every representation a secret can take once it is part of a request:
/// raw, `query_escape`d, percent-encoded (both hex cases), form-urlencoded,
/// the URL builder's path-segment encoding and its query normalisation.
fn secret_forms(sec: &str) -> Vec<String> {
    let pct_all = |lower: bool| -> String {
        sec.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ if lower => format!("%{b:02x}"),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    let qe = query_escape(sec);
    let mut forms = vec![
        sec.to_owned(),
        qe.replace('+', "%20"),
        qe.to_lowercase(),
        pct_all(false),
        pct_all(true),
        url::form_urlencoded::byte_serialize(sec.as_bytes()).collect(),
        qe,
    ];
    if let Ok(mut u) = Url::parse("http://h/") {
        if let Ok(mut segs) = u.path_segments_mut() {
            segs.push(sec);
        }
        forms.push(u.path().trim_start_matches('/').to_owned());
        u.set_path("/");
        u.set_query(Some(sec));
        if let Some(q) = u.query() {
            forms.push(q.to_owned());
        }
        u.set_query(None);
        u.set_fragment(Some(sec));
        if let Some(f) = u.fragment() {
            forms.push(f.to_owned());
        }
    }
    forms
}

/// Drops credentials a redirect must not carry to another host.
fn strip_credential_headers(headers: &mut Headers, custom: &[String]) {
    headers.0.retain(|(k, _)| {
        !matches!(
            k.as_str(),
            "Authorization" | "Www-Authenticate" | "Cookie" | "Cookie2" | "Proxy-Authorization"
        ) && !custom.contains(k)
    });
}

fn mask_header_map(h: &Headers, secrets: &[String]) -> BTreeMap<String, String> {
    h.0.iter()
        .map(|(k, v)| {
            let lk = k.to_lowercase();
            if lk == "authorization" || lk == "proxy-authorization" || lk == "x-api-key" {
                (k.clone(), "[redacted]".to_owned())
            } else {
                (k.clone(), mask_secrets(v, secrets))
            }
        })
        .collect()
}

pub fn parse_external_url(raw: &str) -> Result<Url, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return Err(AppError::invalid(
            "url",
            "enter a full http:// or https:// URL",
        ));
    }
    let bad_scheme = || {
        AppError::invalid(
            "url",
            "URL must start with http:// or https:// and include a host",
        )
    };
    let u = Url::parse(trimmed).map_err(|_| bad_scheme())?;
    if u.host().is_none() || (u.scheme() != "https" && u.scheme() != "http") {
        return Err(bad_scheme());
    }
    let host = u
        .host_str()
        .unwrap_or("")
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host == "host.docker.internal"
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return Err(AppError::invalid(
            "url",
            "only external hosts are allowed in v1 (local/private hosts are blocked)",
        ));
    }
    let ip = match u.host() {
        Some(url::Host::Ipv4(ip)) => Some(std::net::IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(std::net::IpAddr::V6(ip)),
        _ => None,
    };
    if ip.is_some_and(blocked_addr) {
        return Err(AppError::invalid(
            "url",
            "only external hosts are allowed in v1 (private/loopback IPs are blocked)",
        ));
    }
    Ok(u)
}

fn effective_port(u: &Url) -> u16 {
    u.port_or_known_default().unwrap_or(0)
}

fn validate_secret_for_url(
    now: DateTime<Utc>,
    method: &str,
    u: &Url,
    sec: &SecretRow,
) -> Result<(), AppError> {
    let url_err = |msg: String| AppError::invalid("url", msg);
    let h = quoted(&sec.handle);
    if sec.expires_at.is_some_and(|e| now >= e) {
        return Err(url_err(format!("secret {h} has expired")));
    }
    if sec.kind == "oauth" {
        if sec.signed_in_at.is_none() {
            return Err(url_err(format!("secret {h} is not signed in")));
        }
        if !sec.oauth_error.is_empty() {
            return Err(url_err(format!(
                "secret {h} needs signing in again ({})",
                sec.oauth_error
            )));
        }
    }
    let mut m = method.trim().to_uppercase();
    if m.is_empty() {
        m = "GET".to_owned();
    }
    let write = m != "GET" && m != "HEAD";
    let policy = if write {
        &sec.write_policy
    } else {
        &sec.read_policy
    };
    if policy == "off" {
        let kind = if write { "write" } else { "read" };
        return Err(url_err(format!(
            "{kind} requests with secret {h} are turned off"
        )));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(url_err(format!(
            "URL cannot contain credentials when using secret {h}"
        )));
    }
    let host = u
        .host_str()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_lowercase();
    if !sec.allowed_hosts.contains(&host) {
        return Err(url_err(format!(
            "secret {h} can only be sent to {}",
            sec.allowed_hosts.join(", ")
        )));
    }
    if u.scheme() != "https" {
        return Err(url_err(format!("secret {h} requires https")));
    }
    Ok(())
}

/// Workspace, then the folder chain, then the request.
fn resolve_inheritance(
    ws: &Workspace,
    folders: &[Folder],
    req: &Request,
) -> (AuthConfig, Vec<KeyValue>) {
    let by_id: HashMap<Uuid, &Folder> = folders.iter().map(|f| (f.id, f)).collect();
    let mut chain: Vec<&Folder> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = req.folder_id;
    while let Some(id) = cur {
        if !seen.insert(id) {
            break;
        }
        let Some(f) = by_id.get(&id) else { break };
        chain.push(f);
        cur = f.parent_folder_id;
    }
    chain.reverse();

    let mut auth = ws.default_auth.clone();
    if auth.kind.is_empty() || auth.kind == AUTH_INHERIT {
        auth = AuthConfig::of(AUTH_NONE);
    }
    for f in &chain {
        if !f.default_auth.kind.is_empty() && f.default_auth.kind != AUTH_INHERIT {
            auth = f.default_auth.clone();
        }
    }
    if !req.auth.kind.is_empty() && req.auth.kind != AUTH_INHERIT {
        auth = req.auth.clone();
    }

    let mut merged = merge_headers(&ws.default_headers, &[]);
    for f in &chain {
        merged = merge_headers(&merged, &f.default_headers);
    }
    merged = merge_headers(&merged, &req.headers);
    (auth, merged)
}

fn merge_headers(base: &[KeyValue], overlays: &[KeyValue]) -> Vec<KeyValue> {
    let mut order: Vec<String> = Vec::new();
    let mut by_lower: HashMap<String, KeyValue> = HashMap::new();
    for kv in base.iter().chain(overlays) {
        let k = kv.key.trim();
        if k.is_empty() {
            continue;
        }
        let lk = k.to_lowercase();
        if !by_lower.contains_key(&lk) {
            order.push(lk.clone());
        }
        by_lower.insert(
            lk,
            KeyValue {
                key: k.to_owned(),
                value: kv.value.clone(),
                enabled: kv.enabled,
            },
        );
    }
    order
        .into_iter()
        .filter_map(|lk| by_lower.remove(&lk))
        .collect()
}

fn apply_request_override(mut base: Request, input: RequestInput) -> Result<Request, AppError> {
    let method = normalize_method(&input.method)?;
    let body_mode = normalize_body_mode(&input.body_mode)?;
    let auth = valid_auth(input.auth, true)?;
    base.folder_id = input.folder_id;
    if !input.name.trim().is_empty() {
        base.name = input.name.trim().to_owned();
    }
    base.method = method;
    base.url = input.url.trim().to_owned();
    base.params = input.params;
    base.headers = input.headers;
    base.auth = auth;
    base.body_mode = body_mode;
    base.body = input.body;
    base.body_form = input.body_form;
    base.timeout_ms = clamp_timeout(input.timeout_ms);
    if let Some(f) = input.follow_redirects {
        base.follow_redirects = f;
    }
    Ok(base)
}

fn is_placeholder_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')
}

/// A piece of a string with `{{ name }}` placeholders.
#[derive(Debug, PartialEq)]
enum Piece<'a> {
    Lit(&'a str),
    Var { full: &'a str, name: &'a str },
}

/// Splits `raw` into literal text and placeholders
/// (`{{ name }}` with `[a-zA-Z0-9_.:-]+` names).
fn scan_placeholders(raw: &str) -> Vec<Piece<'_>> {
    let bytes = raw.as_bytes();
    let space = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | 0x0c | b'\r');
    let mut out = Vec::new();
    let mut lit_start = 0;
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let mut j = i + 2;
            while j < bytes.len() && space(bytes[j]) {
                j += 1;
            }
            let name_start = j;
            while j < bytes.len() && is_placeholder_name_char(bytes[j]) {
                j += 1;
            }
            let name_end = j;
            while j < bytes.len() && space(bytes[j]) {
                j += 1;
            }
            if name_end > name_start
                && j + 1 < bytes.len()
                && bytes[j] == b'}'
                && bytes[j + 1] == b'}'
            {
                if lit_start < i {
                    out.push(Piece::Lit(&raw[lit_start..i]));
                }
                out.push(Piece::Var {
                    full: &raw[i..j + 2],
                    name: &raw[name_start..name_end],
                });
                i = j + 2;
                lit_start = i;
                continue;
            }
        }
        i += 1;
    }
    if lit_start < raw.len() {
        out.push(Piece::Lit(&raw[lit_start..]));
    }
    out
}

/// A response and what the caller needs to record about the call.
enum SendOutcome {
    Response(reqwest::Response),
    /// The call failed after it was allowed to start; recorded as the
    /// execution's `error`.
    Failed(String),
}

/// What the runner needs to know about one request.
struct Prepared {
    method: String,
    url: Url,
    headers: Headers,
    body: Option<Vec<u8>>,
    follow_redirects: bool,
    timeout: Duration,
    /// Extra header names to drop on a cross-host redirect.
    credential_headers: Vec<String>,
}

impl Service {
    async fn lookup_secret(
        &self,
        ws: Uuid,
        user: Uuid,
        handle: &str,
    ) -> Result<(SecretRow, String), AppError> {
        let handle = handle.trim();
        let sec: Option<SecretRow> = sqlx::query_as(
            "SELECT id, workspace_id, handle, kind, nonce, ciphertext, allowed_hosts,
                    read_policy, write_policy, expires_at, signed_in_at, oauth_error
             FROM user_secrets WHERE workspace_id = $1 AND user_id = $2 AND handle = $3",
        )
        .bind(ws)
        .bind(user)
        .bind(handle)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let sec = sec.ok_or_else(|| {
            AppError::invalid("variables", format!("secret {} not found", quoted(handle)))
        })?;
        let val = Self::secret_value(&sec)?;
        Ok((sec, val))
    }

    /// Reads a secret's value, without any OAuth refresh.
    fn secret_value(sec: &SecretRow) -> Result<String, AppError> {
        let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
        let bx = SecretBox::new(&raw)
            .map_err(AppError::from)?
            .ok_or(AppError::from(SecretsError::NoKey))?;
        let scope = format!("user-secret:{}", sec.id);
        if sec.kind != "oauth" {
            let pt = bx.open(sec.workspace_id, &scope, &sec.nonce, &sec.ciphertext)?;
            return Ok(String::from_utf8_lossy(&pt).into_owned());
        }
        if sec.signed_in_at.is_none() {
            return Err(AppError::invalid(
                "url",
                format!(
                    "{} isn't signed in yet. Ask the person to sign in from Customization › Secrets.",
                    sec.handle
                ),
            ));
        }
        #[derive(Deserialize, Default)]
        struct Credential {
            #[serde(default)]
            access_token: String,
            #[serde(default)]
            expires_at: Option<DateTime<Utc>>,
        }
        let pt = bx.open(sec.workspace_id, &scope, &sec.nonce, &sec.ciphertext)?;
        let c: Credential = serde_json::from_slice(&pt).map_err(AppError::internal)?;
        // A zero expiry (year 1) means the token doesn't expire.
        let expiry = c.expires_at.filter(|t| t.year() > 1);
        let fresh = !c.access_token.is_empty()
            && expiry.is_none_or(|e| Utc::now() + chrono::Duration::seconds(REFRESH_EARLY) < e);
        if fresh {
            return Ok(c.access_token);
        }
        // Refreshing needs the OAuth token exchange, which isn't ported yet.
        Err(AppError::conflict(format!(
            "the access token for secret {} has expired and refreshing OAuth tokens isn't supported by this server yet; sign in again from Customization › Secrets",
            quoted(&sec.handle)
        )))
    }

    async fn resolve_secret_handle(
        &self,
        ws: Uuid,
        user: Uuid,
        handle: &str,
        vars: &mut ResolvedVars,
    ) -> Result<String, AppError> {
        let h = handle.trim();
        if let Some(v) = vars.secret_cache.get(h) {
            return Ok(v.clone());
        }
        let (sec, val) = self.lookup_secret(ws, user, h).await?;
        vars.secret_cache.insert(h.to_owned(), val.clone());
        vars.secret_cache.insert(sec.handle.clone(), val.clone());
        vars.used_secrets.insert(sec.handle.clone(), sec);
        if !val.is_empty() {
            vars.secret_values.push(val.clone());
        }
        Ok(val)
    }

    async fn interpolate(
        &self,
        ws: Uuid,
        user: Uuid,
        raw: &str,
        vars: &mut ResolvedVars,
    ) -> Result<String, AppError> {
        if !raw.contains("{{") {
            return Ok(raw.to_owned());
        }
        let mut out = String::with_capacity(raw.len());
        for piece in scan_placeholders(raw) {
            match piece {
                Piece::Lit(lit) => out.push_str(lit),
                Piece::Var { full, name } => {
                    if let Some(handle) = name.strip_prefix("secret:") {
                        out.push_str(&self.resolve_secret_handle(ws, user, handle, vars).await?);
                    } else if let Some(handle) = vars.secret_vars.get(name).cloned() {
                        out.push_str(&self.resolve_secret_handle(ws, user, &handle, vars).await?);
                    } else if let Some(v) = vars.values.get(name) {
                        out.push_str(v);
                    } else {
                        out.push_str(full);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Runs a saved request (optionally with unsaved UI overrides and a
    /// specific environment).
    pub async fn run_saved_request(
        &self,
        ws: Uuid,
        user: Uuid,
        req_id: Uuid,
        opts: RunOptions,
    ) -> Result<Execution, AppError> {
        let row = self.get_request_row(ws, req_id).await.map_err(db)?;
        let mut req = request_from_row(row);
        if let Some(over) = opts.override_request {
            req = apply_request_override(req, over)?;
        }
        let (http_ws, id) = (req.http_workspace_id, req.id);
        self.execute(
            ws,
            user,
            http_ws,
            Some(id),
            req,
            opts.environment_id,
            opts.expected_versions,
        )
        .await
    }

    /// Runs an ad-hoc request inside a workspace.
    pub async fn run_adhoc_request(
        &self,
        ws: Uuid,
        user: Uuid,
        http_ws: Uuid,
        input: AdHocRunInput,
    ) -> Result<Execution, AppError> {
        if let Some(rid) = input.request_id {
            // The saved request must exist in this account and in the same
            // HTTP workspace the run is attached to.
            let row = self.get_request_row(ws, rid).await.map_err(db)?;
            if row.http_workspace_id != http_ws {
                return Err(AppError::NotFound);
            }
        }
        let r = input.request;
        let method = normalize_method(&r.method)?;
        let body_mode = normalize_body_mode(&r.body_mode)?;
        let auth = valid_auth(r.auth, true)?;
        let now = Utc::now();
        let req = Request {
            id: Uuid::nil(),
            http_workspace_id: http_ws,
            folder_id: r.folder_id,
            name: r.name,
            method,
            url: r.url.trim().to_owned(),
            params: r.params,
            headers: r.headers,
            auth,
            body_mode,
            body: r.body,
            body_form: r.body_form,
            timeout_ms: clamp_timeout(r.timeout_ms),
            follow_redirects: r.follow_redirects.unwrap_or(true),
            sort_order: 0,
            created_at: now,
            updated_at: now,
        };
        self.execute(
            ws,
            user,
            http_ws,
            input.request_id,
            req,
            input.environment_id,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(
        &self,
        ws: Uuid,
        user: Uuid,
        http_ws: Uuid,
        req_id: Option<Uuid>,
        req: Request,
        env_override: Option<Uuid>,
        expected: Option<serde_json::Value>,
    ) -> Result<Execution, AppError> {
        let mut vars = ResolvedVars::default();
        let res = self
            .execute_inner(
                ws,
                user,
                http_ws,
                req_id,
                req,
                env_override,
                expected,
                &mut vars,
            )
            .await;
        // Backstop: no message may carry a resolved secret, including
        // internal errors, which are logged.
        res.map_err(|e| match e {
            AppError::Internal(err) => {
                AppError::internal(mask_secrets(&err.to_string(), &vars.secret_values))
            }
            AppError::Invalid { field, message } => AppError::Invalid {
                field,
                message: mask_secrets(&message, &vars.secret_values),
            },
            AppError::Conflict { field, message } => AppError::Conflict {
                field,
                message: mask_secrets(&message, &vars.secret_values),
            },
            other => other,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_inner(
        &self,
        ws: Uuid,
        user: Uuid,
        http_ws: Uuid,
        req_id: Option<Uuid>,
        req: Request,
        env_override: Option<Uuid>,
        expected: Option<serde_json::Value>,
        vars: &mut ResolvedVars,
    ) -> Result<Execution, AppError> {
        let hws = workspace_from_row(self.get_workspace_row(ws, http_ws).await?);
        let env_id = if expected.is_some() {
            env_override
        } else {
            env_override.or(hws.active_environment_id)
        };
        let active_env = match env_id {
            Some(id) => {
                let row = self
                    .get_environment_row(ws, id)
                    .await
                    .map_err(|_| AppError::invalid("environment_id", "unknown environment"))?;
                if row.http_workspace_id != http_ws {
                    return Err(AppError::invalid(
                        "environment_id",
                        "environment belongs to another workspace",
                    ));
                }
                Some(env_from_row(row))
            }
            None => None,
        };
        let folders: Vec<Folder> = self
            .list_folder_rows(http_ws)
            .await?
            .into_iter()
            .map(folder_from_row)
            .collect();
        if let Some(reviewed) = expected {
            let versions = folders
                .iter()
                .map(|f| (f.id.to_string(), serde_json::json!(f.updated_at)))
                .collect::<serde_json::Map<_, _>>();
            if reviewed
                != serde_json::json!({"workspace":hws.updated_at,"request":req.updated_at,"environment":active_env.as_ref().map(|e|e.updated_at),"folders":versions})
            {
                return Err(AppError::conflict(
                    "The HTTP request or environment changed. Review it before sending.",
                ));
            }
        }
        let (eff_auth, eff_headers) = resolve_inheritance(&hws, &folders, &req);

        for list in [
            Some(&hws.default_vars),
            active_env.as_ref().map(|e| &e.variables),
        ]
        .into_iter()
        .flatten()
        {
            for v in list {
                if !v.enabled || v.key.trim().is_empty() {
                    continue;
                }
                let key = v.key.trim().to_owned();
                if !v.secret_handle.is_empty() {
                    // Decryption waits until the variable is interpolated so
                    // only the secrets this request uses are checked.
                    vars.secret_vars
                        .insert(key.clone(), v.secret_handle.clone());
                    vars.values.remove(&key);
                } else {
                    vars.values.insert(key.clone(), v.value.clone());
                    vars.secret_vars.remove(&key);
                }
            }
        }

        let raw_url = self.interpolate(ws, user, &req.url, vars).await?;
        let mut u = parse_external_url(&raw_url)?;

        let mut query: Vec<(String, String)> = u
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        for p in &req.params {
            if !p.enabled || p.key.trim().is_empty() {
                continue;
            }
            let k = self.interpolate(ws, user, &p.key, vars).await?;
            let v = self.interpolate(ws, user, &p.value, vars).await?;
            query.push((k, v));
        }

        let mut hdr = Headers::default();
        for h in &eff_headers {
            if !h.enabled || h.key.trim().is_empty() {
                continue;
            }
            let k = self.interpolate(ws, user, &h.key, vars).await?;
            let v = self.interpolate(ws, user, &h.value, vars).await?;
            if k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
                return Err(AppError::invalid(
                    "headers",
                    format!(
                        "header {} contains invalid line break",
                        quoted(h.key.trim())
                    ),
                ));
            }
            hdr.set(&k, &v);
        }

        self.apply_auth(ws, user, &eff_auth, vars, &mut hdr, &mut query)
            .await?;
        let encoded = encode_values(&query);
        u.set_query(if encoded.is_empty() {
            None
        } else {
            Some(&encoded)
        });

        let mut body: Option<Vec<u8>> = None;
        let mut recorded_body = String::new();
        match req.body_mode.as_str() {
            BODY_JSON | BODY_RAW => {
                let b = self.interpolate(ws, user, &req.body, vars).await?;
                recorded_body = b.clone();
                body = Some(b.into_bytes());
                if hdr.get("Content-Type").is_empty() {
                    hdr.set(
                        "Content-Type",
                        if req.body_mode == BODY_JSON {
                            "application/json"
                        } else {
                            "text/plain; charset=utf-8"
                        },
                    );
                }
            }
            BODY_FORM_URLENCODED => {
                let mut form = Vec::new();
                for kv in &req.body_form {
                    if !kv.enabled || kv.key.trim().is_empty() {
                        continue;
                    }
                    let k = self.interpolate(ws, user, &kv.key, vars).await?;
                    let v = self.interpolate(ws, user, &kv.value, vars).await?;
                    form.push((k, v));
                }
                let enc = encode_values(&form);
                recorded_body = enc.clone();
                body = Some(enc.into_bytes());
                if hdr.get("Content-Type").is_empty() {
                    hdr.set("Content-Type", "application/x-www-form-urlencoded");
                }
            }
            BODY_MULTIPART => {
                let boundary =
                    Uuid::new_v4().simple().to_string() + &Uuid::new_v4().simple().to_string();
                let mut buf = String::new();
                for kv in &req.body_form {
                    if !kv.enabled || kv.key.trim().is_empty() {
                        continue;
                    }
                    let k = self.interpolate(ws, user, &kv.key, vars).await?;
                    let v = self.interpolate(ws, user, &kv.value, vars).await?;
                    let name = k.replace('\\', "\\\\").replace('"', "\\\"");
                    buf.push_str(&format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{v}\r\n"
                    ));
                }
                buf.push_str(&format!("--{boundary}--\r\n"));
                recorded_body = buf.clone();
                body = Some(buf.into_bytes());
                hdr.set(
                    "Content-Type",
                    &format!("multipart/form-data; boundary={boundary}"),
                );
            }
            _ => {}
        }

        // Every user_secrets handle resolved into this request must allow the
        // method, scheme and host before anything is dialed.
        let used: Vec<SecretRow> = vars.used_secrets.values().cloned().collect();
        for sec in &used {
            validate_secret_for_url(Utc::now(), &req.method, &u, sec)?;
        }

        let timeout = Duration::from_millis(clamp_timeout(req.timeout_ms) as u64);
        let masked_url = mask_secrets(u.as_str(), &vars.secret_values);
        let masked_req_hdrs = mask_header_map(&hdr, &vars.secret_values);
        let masked_req_body = mask_secrets(&recorded_body, &vars.secret_values);
        let prepared = Prepared {
            method: req.method.clone(),
            url: u.clone(),
            headers: hdr,
            body,
            follow_redirects: req.follow_redirects,
            timeout,
            credential_headers: vars.credential_headers.clone(),
        };

        let start = Instant::now();
        let outcome = self.send(prepared, &used).await?;
        let duration_ms = i32::try_from(start.elapsed().as_millis()).unwrap_or(i32::MAX);

        let (env_name, stored_env_id) = match &active_env {
            Some(e) => (e.name.clone(), Some(e.id)),
            None => (String::new(), None),
        };

        let mut status_code = 0;
        let mut status_text = String::new();
        let mut size_bytes = 0;
        let mut resp_hdrs: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut resp_body = String::new();
        let mut truncated = false;
        let mut err_text = String::new();
        match outcome {
            SendOutcome::Failed(msg) => err_text = mask_secrets(&msg, &vars.secret_values),
            SendOutcome::Response(mut resp) => {
                let status = resp.status();
                status_code = i32::from(status.as_u16());
                status_text = format!(
                    "{} {}",
                    status.as_u16(),
                    status.canonical_reason().unwrap_or("")
                )
                .trim()
                .to_owned();
                for (k, v) in resp.headers() {
                    let val = String::from_utf8_lossy(v.as_bytes()).into_owned();
                    resp_hdrs
                        .entry(canonical_header_key(k.as_str()))
                        .or_default()
                        .push(mask_secrets(&val, &vars.secret_values));
                }
                let mut raw: Vec<u8> = Vec::new();
                loop {
                    match resp.chunk().await {
                        Ok(Some(chunk)) => {
                            if raw.len() + chunk.len() > MAX_RESPONSE_BYTES {
                                let take = MAX_RESPONSE_BYTES - raw.len();
                                raw.extend_from_slice(&chunk[..take]);
                                truncated = true;
                                break;
                            }
                            raw.extend_from_slice(&chunk);
                        }
                        Ok(None) => break,
                        Err(e) => {
                            err_text = mask_secrets(&e.to_string(), &vars.secret_values);
                            break;
                        }
                    }
                }
                size_bytes = i32::try_from(raw.len()).unwrap_or(i32::MAX);
                resp_body = mask_secrets(&String::from_utf8_lossy(&raw), &vars.secret_values);
            }
        }

        let saved: ExecutionRow = sqlx::query_as(
            "INSERT INTO http_executions (
               http_workspace_id, request_id, environment_id, environment_name,
               method, resolved_url, request_headers, request_body,
               status_code, status_text, duration_ms, size_bytes,
               response_headers, response_body, response_truncated, error)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
             RETURNING *",
        )
        .bind(http_ws)
        .bind(req_id)
        .bind(stored_env_id)
        .bind(&env_name)
        .bind(&req.method)
        .bind(&masked_url)
        .bind(to_json(&masked_req_hdrs))
        .bind(&masked_req_body)
        .bind(status_code)
        .bind(&status_text)
        .bind(duration_ms)
        .bind(size_bytes)
        .bind(to_json(&resp_hdrs))
        .bind(&resp_body)
        .bind(truncated)
        .bind(&err_text)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(execution_from_row(saved))
    }

    async fn apply_auth(
        &self,
        ws: Uuid,
        user: Uuid,
        auth: &AuthConfig,
        vars: &mut ResolvedVars,
        hdr: &mut Headers,
        query: &mut Vec<(String, String)>,
    ) -> Result<(), AppError> {
        match auth.kind.as_str() {
            AUTH_BEARER => {
                let tok = self.interpolate(ws, user, &auth.token, vars).await?;
                if !tok.is_empty() {
                    vars.secret_values.push(tok.clone());
                    if hdr.get("Authorization").is_empty() {
                        hdr.set("Authorization", &format!("Bearer {tok}"));
                    }
                }
            }
            AUTH_BASIC => {
                let u = self.interpolate(ws, user, &auth.username, vars).await?;
                let p = self.interpolate(ws, user, &auth.password, vars).await?;
                if !p.is_empty() {
                    vars.secret_values.push(p.clone());
                }
                use base64::Engine as _;
                let creds = base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"));
                vars.secret_values.push(creds.clone());
                if hdr.get("Authorization").is_empty() {
                    hdr.set("Authorization", &format!("Basic {creds}"));
                }
            }
            AUTH_APIKEY => {
                let name = self.interpolate(ws, user, &auth.api_key_name, vars).await?;
                let val = self
                    .interpolate(ws, user, &auth.api_key_value, vars)
                    .await?;
                if !val.is_empty() {
                    vars.secret_values.push(val.clone());
                }
                if name.trim().is_empty() {
                    return Ok(());
                }
                if auth.api_key_in == API_KEY_IN_QUERY {
                    query.retain(|(k, _)| *k != name);
                    query.push((name, val));
                } else {
                    vars.credential_headers.push(canonical_header_key(&name));
                    if hdr.get(&name).is_empty() {
                        hdr.set(&name, &val);
                    }
                }
            }
            AUTH_OAUTH2 => {
                let Some(o) = &auth.oauth2 else {
                    return Err(AppError::invalid(
                        "auth.oauth2",
                        "oauth2 configuration is required",
                    ));
                };
                let mut ov = ResolvedVars {
                    values: vars.values.clone(),
                    secret_vars: vars.secret_vars.clone(),
                    ..ResolvedVars::default()
                };
                let token_url = self.interpolate(ws, user, &o.token_url, &mut ov).await?;
                let client_id = self.interpolate(ws, user, &o.client_id, &mut ov).await?;
                let client_secret = self
                    .interpolate(ws, user, &o.client_secret, &mut ov)
                    .await?;
                let scope = self.interpolate(ws, user, &o.scope, &mut ov).await?;
                let audience = self.interpolate(ws, user, &o.audience, &mut ov).await?;
                vars.secret_values.extend(ov.secret_values.iter().cloned());
                if !client_secret.is_empty() {
                    vars.secret_values.push(client_secret.clone());
                }
                let used: Vec<SecretRow> = ov.used_secrets.values().cloned().collect();
                let tok = self
                    .fetch_oauth2_client_credentials(
                        &token_url,
                        &client_id,
                        &client_secret,
                        &scope,
                        &audience,
                        &used,
                    )
                    .await?;
                if !tok.is_empty() {
                    vars.secret_values.push(tok.clone());
                    if hdr.get("Authorization").is_empty() {
                        hdr.set("Authorization", &format!("Bearer {tok}"));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn fetch_oauth2_client_credentials(
        &self,
        token_url: &str,
        client_id: &str,
        client_secret: &str,
        scope: &str,
        audience: &str,
        used: &[SecretRow],
    ) -> Result<String, AppError> {
        let parsed = parse_external_url(token_url)
            .map_err(|e| AppError::invalid("auth.oauth2.token_url", e.to_string()))?;
        for sec in used {
            validate_secret_for_url(Utc::now(), "POST", &parsed, sec)?;
        }
        let mut form = vec![("grant_type".to_owned(), "client_credentials".to_owned())];
        for (k, v) in [
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("scope", scope),
            ("audience", audience),
        ] {
            if !v.is_empty() {
                form.push((k.to_owned(), v.to_owned()));
            }
        }
        let mut headers = Headers::default();
        headers.set("Content-Type", "application/x-www-form-urlencoded");
        headers.set("Accept", "application/json");
        let prepared = Prepared {
            method: "POST".to_owned(),
            url: parsed,
            headers,
            body: Some(encode_values(&form).into_bytes()),
            follow_redirects: false,
            timeout: Duration::from_secs(15),
            credential_headers: Vec::new(),
        };
        let outcome = self.send(prepared, used).await?;
        let mut resp = match outcome {
            SendOutcome::Response(r) => r,
            SendOutcome::Failed(msg) => {
                return Err(AppError::internal(format!(
                    "oauth2 token request failed: {msg}"
                )));
            }
        };
        let status = resp.status().as_u16();
        let mut raw: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(AppError::internal)? {
            raw.extend_from_slice(&chunk);
            if raw.len() > 256 << 10 {
                raw.truncate(256 << 10);
                break;
            }
        }
        if !(200..300).contains(&status) {
            return Err(AppError::invalid(
                "auth.oauth2",
                format!("token endpoint returned {status}"),
            ));
        }
        let parsed: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        match parsed.get("access_token").and_then(Value::as_str) {
            Some(t) if !t.is_empty() => Ok(t.to_owned()),
            _ => Err(AppError::invalid(
                "auth.oauth2",
                "token endpoint response missing access_token",
            )),
        }
    }

    /// Sends the request through the SSRF-guarded client, following redirects
    /// by hand so each hop is checked.
    async fn send(&self, p: Prepared, used: &[SecretRow]) -> Result<SendOutcome, AppError> {
        let client = safe_client(SafeClientOptions {
            allow_local: false,
            timeout: Some(p.timeout),
            max_redirects: 0,
            https_only_redirects: false,
            ..SafeClientOptions::default()
        })
        .map_err(AppError::internal)?;
        let deadline = Instant::now() + p.timeout;
        let orig = p.url.clone();
        let mut method = p.method.clone();
        let mut url = p.url.clone();
        let mut headers = p.headers;
        let mut body = p.body;
        let mut hops = 0usize;
        loop {
            hops += 1;
            let m = match reqwest::Method::from_bytes(method.as_bytes()) {
                Ok(m) => m,
                Err(_) => return Ok(SendOutcome::Failed(format!("invalid method {method:?}"))),
            };
            let mut rq = reqwest::Request::new(m, url.clone());
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(SendOutcome::Failed(format!(
                    "the request timed out after {} s",
                    p.timeout.as_secs()
                )));
            }
            *rq.timeout_mut() = Some(remaining);
            for (k, v) in &headers.0 {
                match (
                    reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                    reqwest::header::HeaderValue::from_str(v),
                ) {
                    (Ok(n), Ok(val)) => {
                        rq.headers_mut().append(n, val);
                    }
                    (Err(_), _) => {
                        return Ok(SendOutcome::Failed(format!(
                            "net/http: invalid header field name {k:?}"
                        )));
                    }
                    (_, Err(_)) => {
                        return Ok(SendOutcome::Failed(format!(
                            "net/http: invalid header field value for {k:?}"
                        )));
                    }
                }
            }
            if !rq.headers().contains_key(reqwest::header::USER_AGENT) {
                rq.headers_mut().insert(
                    reqwest::header::USER_AGENT,
                    reqwest::header::HeaderValue::from_static("vesper-http-client"),
                );
            }
            if let Some(b) = &body {
                *rq.body_mut() = Some(reqwest::Body::from(b.clone()));
            }
            let resp = match client.execute(rq).await {
                Ok(r) => r,
                Err(SafeHttpError::Blocked(b)) => {
                    return Err(AppError::invalid("url", b.reason));
                }
                Err(e) => return Ok(SendOutcome::Failed(e.to_string())),
            };
            let status = resp.status().as_u16();
            let is_redirect = matches!(status, 301 | 302 | 303 | 307 | 308);
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let (true, true, Some(location)) = (is_redirect, p.follow_redirects, location) else {
                return Ok(SendOutcome::Response(resp));
            };
            if hops >= MAX_REDIRECTS {
                return Ok(SendOutcome::Failed(format!(
                    "stopped after {MAX_REDIRECTS} redirects"
                )));
            }
            let Ok(next) = url.join(&location) else {
                return Ok(SendOutcome::Failed(format!(
                    "failed to parse Location header {location:?}"
                )));
            };
            if matches!(status, 301..=303) && method != "GET" && method != "HEAD" {
                method = "GET".to_owned();
                body = None;
                headers.0.retain(|(k, _)| {
                    !matches!(
                        k.as_str(),
                        "Content-Type" | "Content-Length" | "Content-Encoding"
                    )
                });
            }
            let parsed_next = parse_external_url(next.as_str())?;
            if !used.is_empty() {
                for sec in used {
                    validate_secret_for_url(Utc::now(), &method, &parsed_next, sec)?;
                }
                let same = parsed_next
                    .host_str()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(orig.host_str().unwrap_or(""))
                    && parsed_next.scheme() == orig.scheme()
                    && effective_port(&parsed_next) == effective_port(&orig);
                if !same {
                    return Err(AppError::invalid(
                        "url",
                        format!(
                            "redirect to {} is blocked while secrets are attached",
                            host_with_port(&parsed_next)
                        ),
                    ));
                }
            }
            // Credentials only travel to the original host or its subdomains.
            let ihost = orig.host_str().unwrap_or("").to_lowercase();
            let dhost = parsed_next.host_str().unwrap_or("").to_lowercase();
            if dhost != ihost && !dhost.ends_with(&format!(".{ihost}")) {
                strip_credential_headers(&mut headers, &p.credential_headers);
            }
            url = parsed_next;
        }
    }
}

fn host_with_port(u: &Url) -> String {
    match u.port() {
        Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
        None => u.host_str().unwrap_or("").to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_secret(hosts: &[&str]) -> SecretRow {
        SecretRow {
            id: Uuid::nil(),
            workspace_id: Uuid::nil(),
            handle: "gh".to_owned(),
            kind: "token".to_owned(),
            nonce: Vec::new(),
            ciphertext: Vec::new(),
            allowed_hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
            read_policy: "allow".to_owned(),
            write_policy: "allow".to_owned(),
            expires_at: None,
            signed_in_at: None,
            oauth_error: String::new(),
        }
    }

    #[test]
    fn host_mismatch_error_never_echoes_the_resolved_host() {
        // `https://{{secret:gh}}.example.com/` resolves to a host built from
        // the secret's own value.
        let u = Url::parse("https://ghp_abc123.example.com/").unwrap();
        let err = validate_secret_for_url(Utc::now(), "GET", &u, &test_secret(&["api.github.com"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("api.github.com"), "{err}");
        assert!(!err.contains("ghp_abc123"), "{err}");
    }

    #[test]
    fn mask_covers_every_encoding_of_a_secret() {
        let sec = "ab+/c=d e".to_owned();
        let secrets = vec![sec.clone()];
        for form in secret_forms(&sec) {
            let masked = mask_secrets(&format!("x{form}y"), &secrets);
            assert_eq!(masked, "x[secret]y", "form {form:?}");
        }
        let q = encode_values(&[("k".to_owned(), sec.clone())]);
        assert_eq!(mask_secrets(&q, &secrets), "k=[secret]");
        let mut u = Url::parse("https://h.test/p").unwrap();
        u.set_query(Some(&q));
        assert!(!mask_secrets(u.as_str(), &secrets).contains("ab"));
        let mut u = Url::parse("https://h.test/").unwrap();
        u.path_segments_mut().unwrap().push(&sec);
        assert_eq!(
            mask_secrets(u.as_str(), &secrets),
            "https://h.test/[secret]"
        );
    }

    #[test]
    fn cross_host_redirects_drop_custom_credential_headers() {
        let mut h = Headers::default();
        for (k, v) in [
            ("Authorization", "a"),
            ("Proxy-Authorization", "p"),
            ("X-Api-Key", "k"),
            ("X-Keep", "ok"),
        ] {
            h.set(k, v);
        }
        strip_credential_headers(&mut h, &["X-Api-Key".to_owned()]);
        assert_eq!(h.0, vec![("X-Keep".to_owned(), "ok".to_owned())]);
    }

    #[test]
    fn canonical_keys_match_go() {
        assert_eq!(canonical_header_key("content-type"), "Content-Type");
        assert_eq!(canonical_header_key("x-API-key"), "X-Api-Key");
        assert_eq!(canonical_header_key("bad key"), "bad key");
    }

    #[test]
    fn query_values_encode_sorted_like_go() {
        let q = vec![
            ("b".to_owned(), "x y".to_owned()),
            ("a".to_owned(), "1&2".to_owned()),
            ("b".to_owned(), "~".to_owned()),
        ];
        assert_eq!(encode_values(&q), "a=1%262&b=x+y&b=~");
    }

    #[test]
    fn placeholders_are_found_with_inner_spaces() {
        let parts = scan_placeholders("a {{ x.y }} b {{nope c");
        assert_eq!(
            parts,
            [
                Piece::Lit("a "),
                Piece::Var {
                    full: "{{ x.y }}",
                    name: "x.y"
                },
                Piece::Lit(" b {{nope c"),
            ]
        );
    }

    #[test]
    fn masking_hides_longest_secrets_first() {
        let secrets = vec!["abc".to_owned(), "abcdef".to_owned(), "x".to_owned()];
        assert_eq!(
            mask_secrets("abcdef abc x", &secrets),
            "[secret] [secret] x"
        );
    }

    #[test]
    fn external_urls_reject_local_hosts() {
        assert!(parse_external_url("https://api.example.com/x").is_ok());
        for bad in [
            "http://localhost:1/",
            "http://10.0.0.1/",
            "http://[::1]/",
            "http://foo.internal/",
            "ftp://example.com/",
            "",
        ] {
            assert!(parse_external_url(bad).is_err(), "{bad}");
        }
    }

    fn secret(hosts: &[&str]) -> SecretRow {
        SecretRow {
            id: Uuid::nil(),
            workspace_id: Uuid::nil(),
            handle: "tok".into(),
            kind: "static".into(),
            nonce: vec![],
            ciphertext: vec![],
            allowed_hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
            read_policy: "allow".into(),
            write_policy: "off".into(),
            expires_at: None,
            signed_in_at: None,
            oauth_error: String::new(),
        }
    }

    #[test]
    fn secrets_only_go_to_allowed_https_hosts_and_methods() {
        let now = Utc::now();
        let sec = secret(&["api.example.com"]);
        let ok = Url::parse("https://api.example.com/x").unwrap();
        assert!(validate_secret_for_url(now, "GET", &ok, &sec).is_ok());
        // Writes are turned off for this secret.
        assert!(validate_secret_for_url(now, "POST", &ok, &sec).is_err());
        let other = Url::parse("https://evil.example.com/x").unwrap();
        assert!(validate_secret_for_url(now, "GET", &other, &sec).is_err());
        let plain = Url::parse("http://api.example.com/x").unwrap();
        assert!(validate_secret_for_url(now, "GET", &plain, &sec).is_err());
        let creds = Url::parse("https://u:p@api.example.com/x").unwrap();
        assert!(validate_secret_for_url(now, "GET", &creds, &sec).is_err());
        let mut expired = secret(&["api.example.com"]);
        expired.expires_at = Some(now - chrono::Duration::seconds(1));
        assert!(validate_secret_for_url(now, "GET", &ok, &expired).is_err());
    }

    #[test]
    fn inheritance_overlays_request_over_folder_over_workspace() {
        let now = Utc::now();
        let ws = Workspace {
            id: Uuid::nil(),
            name: String::new(),
            description: String::new(),
            active_environment_id: None,
            default_auth: AuthConfig {
                kind: AUTH_BEARER.into(),
                token: "w".into(),
                ..Default::default()
            },
            default_headers: vec![KeyValue {
                key: "X-A".into(),
                value: "ws".into(),
                enabled: true,
            }],
            default_vars: vec![],
            created_at: now,
            updated_at: now,
        };
        let fid = Uuid::from_u128(1);
        let folder = Folder {
            id: fid,
            http_workspace_id: Uuid::nil(),
            parent_folder_id: None,
            name: String::new(),
            default_auth: AuthConfig::of(AUTH_INHERIT),
            default_headers: vec![KeyValue {
                key: "x-a".into(),
                value: "folder".into(),
                enabled: true,
            }],
            sort_order: 0,
            created_at: now,
            updated_at: now,
        };
        let req = Request {
            id: Uuid::nil(),
            http_workspace_id: Uuid::nil(),
            folder_id: Some(fid),
            name: String::new(),
            method: "GET".into(),
            url: String::new(),
            params: vec![],
            headers: vec![],
            auth: AuthConfig::of(AUTH_INHERIT),
            body_mode: BODY_NONE.into(),
            body: String::new(),
            body_form: vec![],
            timeout_ms: 0,
            follow_redirects: true,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        };
        let (auth, headers) = resolve_inheritance(&ws, &[folder], &req);
        assert_eq!(auth.kind, AUTH_BEARER);
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].value, "folder");
    }
}
