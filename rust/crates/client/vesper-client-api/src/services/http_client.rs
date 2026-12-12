//! Native HTTP Client Workbench REST API services (Wave 4b).
//!
//! Typed Rust REST client for `/api/v1/http/...` workspaces, environments,
//! folders, saved requests, executions, history, and collection imports.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;
const DEFAULT_RUN_TIMEOUT_SECS: f64 = 60.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(char::from(byte));
        } else {
            out.push('%');
            let hi = (byte >> 4) & 0x0F;
            let lo = byte & 0x0F;
            out.push(hex_upper(hi));
            out.push(hex_upper(lo));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

fn effective_timeout(timeout_secs: Option<f64>, fallback: f64) -> f64 {
    match timeout_secs {
        Some(secs) if secs.is_finite() && secs > 0.0 => secs,
        _ => fallback,
    }
}

fn default_true() -> bool {
    true
}

fn default_grant_type() -> String {
    "client_credentials".to_string()
}

fn default_auth_none() -> String {
    "none".to_string()
}

fn default_env_color() -> String {
    "green".to_string()
}

fn default_method_get() -> String {
    "GET".to_string()
}

fn default_body_mode_none() -> String {
    "none".to_string()
}

fn default_timeout_ms() -> i64 {
    30_000
}

fn default_auth_config_none() -> ApiHttpClientAuthConfig {
    ApiHttpClientAuthConfig {
        auth_type: "none".to_string(),
        token: None,
        username: None,
        password: None,
        api_key_name: None,
        api_key_value: None,
        api_key_in: None,
        oauth2: None,
    }
}

fn default_auth_config_inherit() -> ApiHttpClientAuthConfig {
    ApiHttpClientAuthConfig {
        auth_type: "inherit".to_string(),
        token: None,
        username: None,
        password: None,
        api_key_name: None,
        api_key_value: None,
        api_key_in: None,
        oauth2: None,
    }
}

fn deserialize_non_empty_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt.filter(|s| !s.is_empty()))
}

// ============================================================================
// Core Value Types
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientKeyValue {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub value: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientEnvVar {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret_handle: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientOAuth2Config {
    #[serde(default = "default_grant_type")]
    pub grant_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub audience: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientAuthConfig {
    #[serde(rename = "type", default = "default_auth_none")]
    pub auth_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_in: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth2: Option<ApiHttpClientOAuth2Config>,
}

// ============================================================================
// Domain Entities
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientWorkspace {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub active_environment_id: Option<String>,
    #[serde(default = "default_auth_config_none")]
    pub default_auth: ApiHttpClientAuthConfig,
    #[serde(default)]
    pub default_headers: Vec<ApiHttpClientKeyValue>,
    #[serde(default)]
    pub default_vars: Vec<ApiHttpClientEnvVar>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientEnvironment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub http_workspace_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_env_color")]
    pub color: String,
    #[serde(default)]
    pub variables: Vec<ApiHttpClientEnvVar>,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientFolder {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub http_workspace_id: String,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_auth_config_inherit")]
    pub default_auth: ApiHttpClientAuthConfig,
    #[serde(default)]
    pub default_headers: Vec<ApiHttpClientKeyValue>,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub http_workspace_id: String,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_method_get")]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub params: Vec<ApiHttpClientKeyValue>,
    #[serde(default)]
    pub headers: Vec<ApiHttpClientKeyValue>,
    #[serde(default = "default_auth_config_inherit")]
    pub auth: ApiHttpClientAuthConfig,
    #[serde(default = "default_body_mode_none")]
    pub body_mode: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub body_form: Vec<ApiHttpClientKeyValue>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: i64,
    #[serde(default = "default_true")]
    pub follow_redirects: bool,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientExecution {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub http_workspace_id: String,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub environment_id: Option<String>,
    #[serde(default)]
    pub environment_name: String,
    #[serde(default = "default_method_get")]
    pub method: String,
    #[serde(default)]
    pub resolved_url: String,
    #[serde(default)]
    pub request_headers: HashMap<String, String>,
    #[serde(default)]
    pub request_body: String,
    #[serde(default)]
    pub status_code: i64,
    #[serde(default)]
    pub status_text: String,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub response_headers: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub response_body: String,
    #[serde(default)]
    pub response_truncated: bool,
    #[serde(default, deserialize_with = "deserialize_non_empty_string")]
    pub error: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientWorkspaceBundle {
    pub workspace: ApiHttpClientWorkspace,
    #[serde(default)]
    pub environments: Vec<ApiHttpClientEnvironment>,
    #[serde(default)]
    pub folders: Vec<ApiHttpClientFolder>,
    #[serde(default)]
    pub requests: Vec<ApiHttpClientRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientWorkspaceList {
    #[serde(default)]
    pub workspaces: Vec<ApiHttpClientWorkspace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientExecutionList {
    #[serde(default)]
    pub executions: Vec<ApiHttpClientExecution>,
}

// ============================================================================
// Mutation & Import Inputs / Results
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientWorkspaceInput {
    pub name: String,
    pub description: String,
    pub active_environment_id: Option<String>,
    pub default_auth: ApiHttpClientAuthConfig,
    pub default_headers: Vec<ApiHttpClientKeyValue>,
    pub default_vars: Vec<ApiHttpClientEnvVar>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_environments: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientEnvironmentInput {
    pub name: String,
    pub color: String,
    pub variables: Vec<ApiHttpClientEnvVar>,
    pub sort_order: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientFolderInput {
    pub parent_folder_id: Option<String>,
    pub name: String,
    pub default_auth: ApiHttpClientAuthConfig,
    pub default_headers: Vec<ApiHttpClientKeyValue>,
    pub sort_order: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientRequestDraftInput {
    pub folder_id: Option<String>,
    pub name: String,
    pub method: String,
    pub url: String,
    pub params: Vec<ApiHttpClientKeyValue>,
    pub headers: Vec<ApiHttpClientKeyValue>,
    pub auth: ApiHttpClientAuthConfig,
    pub body_mode: String,
    pub body: String,
    pub body_form: Vec<ApiHttpClientKeyValue>,
    pub timeout_ms: i64,
    pub follow_redirects: bool,
    pub sort_order: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientRunRequestOptions {
    pub environment_id: Option<String>,
    #[serde(rename = "override", skip_serializing_if = "Option::is_none")]
    pub override_request: Option<ApiHttpClientRequestDraftInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientImportFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientImportInput {
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zip_base64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ApiHttpClientImportFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHttpClientImportResult {
    #[serde(default)]
    pub folders_created: i64,
    #[serde(default)]
    pub requests_created: i64,
    #[serde(default)]
    pub environments_created: i64,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Serialize)]
struct ActiveEnvironmentPatchBody {
    environment_id: Option<String>,
}

// ============================================================================
// Workspaces Endpoints
// ============================================================================

/// `GET /api/v1/http/workspaces`
#[uniffi::export]
pub async fn api_http_client_list_workspaces(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiHttpClientWorkspaceList, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/http/workspaces", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/http/workspaces/{id}`
#[uniffi::export]
pub async fn api_http_client_get_workspace_bundle(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiHttpClientWorkspaceBundle, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/http/workspaces/{}", percent_encode_component(&id));
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/http/workspaces`
#[uniffi::export]
pub async fn api_http_client_create_workspace(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiHttpClientWorkspaceInput,
) -> Result<ApiHttpClientWorkspaceBundle, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/http/workspaces",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PUT /api/v1/http/workspaces/{id}`
#[uniffi::export]
pub async fn api_http_client_update_workspace(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiHttpClientWorkspaceInput,
) -> Result<ApiHttpClientWorkspace, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/http/workspaces/{}", percent_encode_component(&id));
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PATCH /api/v1/http/workspaces/{id}/active-environment`
#[uniffi::export]
pub async fn api_http_client_set_active_environment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workspace_id: String,
    environment_id: Option<String>,
) -> Result<ApiHttpClientWorkspace, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/workspaces/{}/active-environment",
        percent_encode_component(&workspace_id)
    );
    let body = ActiveEnvironmentPatchBody { environment_id };
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/http/workspaces/{id}`
#[uniffi::export]
pub async fn api_http_client_delete_workspace(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/http/workspaces/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// Environments Endpoints
// ============================================================================

/// `POST /api/v1/http/workspaces/{id}/environments`
#[uniffi::export]
pub async fn api_http_client_create_environment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workspace_id: String,
    body: ApiHttpClientEnvironmentInput,
) -> Result<ApiHttpClientEnvironment, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/workspaces/{}/environments",
        percent_encode_component(&workspace_id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/http/environments/{id}`
#[uniffi::export]
pub async fn api_http_client_update_environment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiHttpClientEnvironmentInput,
) -> Result<ApiHttpClientEnvironment, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/environments/{}",
        percent_encode_component(&id)
    );
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/http/environments/{id}`
#[uniffi::export]
pub async fn api_http_client_delete_environment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/environments/{}",
        percent_encode_component(&id)
    );
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// Folders Endpoints
// ============================================================================

/// `POST /api/v1/http/workspaces/{id}/folders`
#[uniffi::export]
pub async fn api_http_client_create_folder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workspace_id: String,
    body: ApiHttpClientFolderInput,
) -> Result<ApiHttpClientFolder, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/workspaces/{}/folders",
        percent_encode_component(&workspace_id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/http/folders/{id}`
#[uniffi::export]
pub async fn api_http_client_update_folder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiHttpClientFolderInput,
) -> Result<ApiHttpClientFolder, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/http/folders/{}", percent_encode_component(&id));
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/http/folders/{id}`
#[uniffi::export]
pub async fn api_http_client_delete_folder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/http/folders/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// Requests Endpoints
// ============================================================================

/// `POST /api/v1/http/workspaces/{id}/requests`
#[uniffi::export]
pub async fn api_http_client_create_request(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workspace_id: String,
    body: ApiHttpClientRequestDraftInput,
) -> Result<ApiHttpClientRequest, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/workspaces/{}/requests",
        percent_encode_component(&workspace_id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/http/requests/{id}`
#[uniffi::export]
pub async fn api_http_client_update_request(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiHttpClientRequestDraftInput,
) -> Result<ApiHttpClientRequest, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/http/requests/{}", percent_encode_component(&id));
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/http/requests/{id}`
#[uniffi::export]
pub async fn api_http_client_delete_request(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/http/requests/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// Execution, History & Import Endpoints
// ============================================================================

/// `GET /api/v1/http/requests/{id}/executions[?limit={limit}]`
#[uniffi::export]
pub async fn api_http_client_list_request_executions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    request_id: String,
    limit: Option<i64>,
) -> Result<ApiHttpClientExecutionList, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let base = format!(
        "/api/v1/http/requests/{}/executions",
        percent_encode_component(&request_id)
    );
    let path = match limit {
        Some(limit) => format!("{base}?limit={limit}"),
        None => base,
    };
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/http/workspaces/{id}/executions[?limit={limit}]`
#[uniffi::export]
pub async fn api_http_client_list_workspace_executions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workspace_id: String,
    limit: Option<i64>,
) -> Result<ApiHttpClientExecutionList, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let base = format!(
        "/api/v1/http/workspaces/{}/executions",
        percent_encode_component(&workspace_id)
    );
    let path = match limit {
        Some(limit) => format!("{base}?limit={limit}"),
        None => base,
    };
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/http/requests/{id}/run`
#[uniffi::export]
pub async fn api_http_client_run_request(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    request_id: String,
    options: Option<ApiHttpClientRunRequestOptions>,
    timeout_secs: Option<f64>,
) -> Result<ApiHttpClientExecution, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/requests/{}/run",
        percent_encode_component(&request_id)
    );
    let body = options.unwrap_or(ApiHttpClientRunRequestOptions {
        environment_id: None,
        override_request: None,
    });
    let timeout = effective_timeout(timeout_secs, DEFAULT_RUN_TIMEOUT_SECS);
    client.send_json("POST", &path, Some(&body), timeout).await
}

/// `POST /api/v1/http/workspaces/{id}/import`
#[uniffi::export]
pub async fn api_http_client_import_collection(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workspace_id: String,
    body: ApiHttpClientImportInput,
) -> Result<ApiHttpClientImportResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/http/workspaces/{}/import",
        percent_encode_component(&workspace_id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    impl FakeTransport {
        fn new(status_code: u16, body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code,
                    body: body.to_vec(),
                },
            })
        }

        fn captured(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn block_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok".to_string(),
            }),
        }
    }

    fn sample_workspace_input() -> ApiHttpClientWorkspaceInput {
        ApiHttpClientWorkspaceInput {
            name: "Payments API".to_string(),
            description: "Core payments".to_string(),
            active_environment_id: None,
            default_auth: default_auth_config_none(),
            default_headers: vec![ApiHttpClientKeyValue {
                key: "X-Client".to_string(),
                value: "vesper".to_string(),
                enabled: true,
            }],
            default_vars: vec![ApiHttpClientEnvVar {
                key: "base_url".to_string(),
                value: "https://api.example.com".to_string(),
                secret_handle: String::new(),
                enabled: true,
            }],
            seed_environments: Some(true),
        }
    }

    fn sample_request_draft() -> ApiHttpClientRequestDraftInput {
        ApiHttpClientRequestDraftInput {
            folder_id: Some("fld-1".to_string()),
            name: "List Users".to_string(),
            method: "GET".to_string(),
            url: "{{base_url}}/users".to_string(),
            params: vec![ApiHttpClientKeyValue {
                key: "page".to_string(),
                value: "1".to_string(),
                enabled: true,
            }],
            headers: vec![],
            auth: default_auth_config_inherit(),
            body_mode: "none".to_string(),
            body: String::new(),
            body_form: vec![],
            timeout_ms: 30_000,
            follow_redirects: true,
            sort_order: 0,
        }
    }

    #[test]
    fn workspaces_crud_and_active_environment() {
        let list_fake = FakeTransport::new(
            200,
            br#"{"workspaces":[{"id":"ws-1","name":"Payments API"}]}"#,
        );
        let list = block_ready(api_http_client_list_workspaces(
            test_config(),
            list_fake.clone(),
        ))
        .expect("list ok");
        assert_eq!(list.workspaces.len(), 1);
        assert_eq!(list.workspaces[0].id, "ws-1");
        assert_eq!(list.workspaces[0].default_auth.auth_type, "none");
        assert_eq!(
            list_fake.captured().url,
            "http://127.0.0.1:8080/api/v1/http/workspaces"
        );

        let create_fake = FakeTransport::new(
            201,
            br#"{"workspace":{"id":"ws-1","name":"Payments API"},"environments":[],"folders":[],"requests":[]}"#,
        );
        let created = block_ready(api_http_client_create_workspace(
            test_config(),
            create_fake.clone(),
            sample_workspace_input(),
        ))
        .expect("create ok");
        assert_eq!(created.workspace.id, "ws-1");
        let create_req = create_fake.captured();
        assert_eq!(create_req.method, "POST");
        let create_body = String::from_utf8(create_req.body.expect("body")).expect("utf8");
        assert!(create_body.contains(r#""seed_environments":true"#));
        assert!(create_body.contains(r#""active_environment_id":null"#));

        let bundle_fake =
            FakeTransport::new(200, br#"{"workspace":{"id":"ws/1","name":"Payments API"}}"#);
        let bundle = block_ready(api_http_client_get_workspace_bundle(
            test_config(),
            bundle_fake.clone(),
            "ws/1".to_string(),
        ))
        .expect("bundle ok");
        assert_eq!(bundle.workspace.name, "Payments API");
        assert_eq!(
            bundle_fake.captured().url,
            "http://127.0.0.1:8080/api/v1/http/workspaces/ws%2F1"
        );

        let update_fake = FakeTransport::new(200, br#"{"id":"ws-1","name":"Updated"}"#);
        let updated = block_ready(api_http_client_update_workspace(
            test_config(),
            update_fake.clone(),
            "ws-1".to_string(),
            sample_workspace_input(),
        ))
        .expect("update ok");
        assert_eq!(updated.name, "Updated");
        assert_eq!(update_fake.captured().method, "PUT");

        let patch_fake = FakeTransport::new(
            200,
            br#"{"id":"ws-1","name":"Payments API","active_environment_id":null}"#,
        );
        let patched = block_ready(api_http_client_set_active_environment(
            test_config(),
            patch_fake.clone(),
            "ws-1".to_string(),
            None,
        ))
        .expect("patch ok");
        assert_eq!(patched.active_environment_id, None);
        let patch_req = patch_fake.captured();
        assert_eq!(patch_req.method, "PATCH");
        assert_eq!(
            patch_req.url,
            "http://127.0.0.1:8080/api/v1/http/workspaces/ws-1/active-environment"
        );
        assert_eq!(
            String::from_utf8(patch_req.body.expect("body")).expect("utf8"),
            r#"{"environment_id":null}"#
        );

        let delete_fake = FakeTransport::new(204, b"");
        block_ready(api_http_client_delete_workspace(
            test_config(),
            delete_fake.clone(),
            "ws-1".to_string(),
        ))
        .expect("delete ok");
        assert_eq!(delete_fake.captured().method, "DELETE");
    }

    #[test]
    fn environments_and_folders_crud() {
        let env_input = ApiHttpClientEnvironmentInput {
            name: "Staging".to_string(),
            color: "amber".to_string(),
            variables: vec![ApiHttpClientEnvVar {
                key: "token".to_string(),
                value: String::new(),
                secret_handle: "sec_1".to_string(),
                enabled: true,
            }],
            sort_order: 1,
        };
        let create_env = FakeTransport::new(
            201,
            br#"{"id":"env-1","http_workspace_id":"ws-1","name":"Staging","color":"amber","sort_order":1}"#,
        );
        let env = block_ready(api_http_client_create_environment(
            test_config(),
            create_env.clone(),
            "ws-1".to_string(),
            env_input.clone(),
        ))
        .expect("create env ok");
        assert_eq!(env.color, "amber");
        assert_eq!(
            create_env.captured().url,
            "http://127.0.0.1:8080/api/v1/http/workspaces/ws-1/environments"
        );

        let update_env = FakeTransport::new(
            200,
            br#"{"id":"env-1","http_workspace_id":"ws-1","name":"Prod","color":"red"}"#,
        );
        let updated_env = block_ready(api_http_client_update_environment(
            test_config(),
            update_env.clone(),
            "env-1".to_string(),
            env_input,
        ))
        .expect("update env ok");
        assert_eq!(updated_env.name, "Prod");
        assert_eq!(update_env.captured().method, "PUT");

        let delete_env = FakeTransport::new(204, b"");
        block_ready(api_http_client_delete_environment(
            test_config(),
            delete_env.clone(),
            "env-1".to_string(),
        ))
        .expect("delete env ok");
        assert_eq!(
            delete_env.captured().url,
            "http://127.0.0.1:8080/api/v1/http/environments/env-1"
        );

        let folder_input = ApiHttpClientFolderInput {
            parent_folder_id: None,
            name: "Users".to_string(),
            default_auth: default_auth_config_inherit(),
            default_headers: vec![],
            sort_order: 0,
        };
        let create_folder = FakeTransport::new(
            201,
            br#"{"id":"fld-1","http_workspace_id":"ws-1","name":"Users"}"#,
        );
        let folder = block_ready(api_http_client_create_folder(
            test_config(),
            create_folder.clone(),
            "ws-1".to_string(),
            folder_input.clone(),
        ))
        .expect("create folder ok");
        assert_eq!(folder.default_auth.auth_type, "inherit");
        assert_eq!(
            create_folder.captured().url,
            "http://127.0.0.1:8080/api/v1/http/workspaces/ws-1/folders"
        );

        let update_folder = FakeTransport::new(
            200,
            br#"{"id":"fld-1","http_workspace_id":"ws-1","name":"Accounts"}"#,
        );
        let updated_folder = block_ready(api_http_client_update_folder(
            test_config(),
            update_folder.clone(),
            "fld-1".to_string(),
            folder_input,
        ))
        .expect("update folder ok");
        assert_eq!(updated_folder.name, "Accounts");
        assert_eq!(update_folder.captured().method, "PUT");

        let delete_folder = FakeTransport::new(204, b"");
        block_ready(api_http_client_delete_folder(
            test_config(),
            delete_folder.clone(),
            "fld-1".to_string(),
        ))
        .expect("delete folder ok");
        assert_eq!(
            delete_folder.captured().url,
            "http://127.0.0.1:8080/api/v1/http/folders/fld-1"
        );
    }

    #[test]
    fn requests_executions_history_and_import() {
        let draft = sample_request_draft();
        let create_req = FakeTransport::new(
            201,
            br#"{"id":"req-1","http_workspace_id":"ws-1","name":"List Users"}"#,
        );
        let req_item = block_ready(api_http_client_create_request(
            test_config(),
            create_req.clone(),
            "ws-1".to_string(),
            draft.clone(),
        ))
        .expect("create req ok");
        assert_eq!(req_item.method, "GET");
        assert_eq!(req_item.timeout_ms, 30_000);
        assert!(req_item.follow_redirects);

        let update_req = FakeTransport::new(
            200,
            br#"{"id":"req-1","http_workspace_id":"ws-1","name":"List Users v2","method":"POST"}"#,
        );
        let updated_req = block_ready(api_http_client_update_request(
            test_config(),
            update_req.clone(),
            "req-1".to_string(),
            draft.clone(),
        ))
        .expect("update req ok");
        assert_eq!(updated_req.method, "POST");
        assert_eq!(update_req.captured().method, "PUT");

        let delete_req = FakeTransport::new(204, b"");
        block_ready(api_http_client_delete_request(
            test_config(),
            delete_req.clone(),
            "req-1".to_string(),
        ))
        .expect("delete req ok");
        assert_eq!(
            delete_req.captured().url,
            "http://127.0.0.1:8080/api/v1/http/requests/req-1"
        );

        let run_fake = FakeTransport::new(
            200,
            br#"{"id":"ex-1","http_workspace_id":"ws-1","status_code":200,"status_text":"200 OK","duration_ms":42,"response_headers":{"content-type":["application/json"]},"response_body":"{}","error":""}"#,
        );
        let exec = block_ready(api_http_client_run_request(
            test_config(),
            run_fake.clone(),
            "req-1".to_string(),
            Some(ApiHttpClientRunRequestOptions {
                environment_id: Some("env-1".to_string()),
                override_request: Some(draft),
            }),
            Some(45.0),
        ))
        .expect("run ok");
        assert_eq!(exec.status_code, 200);
        assert_eq!(exec.error, None);
        assert_eq!(
            exec.response_headers.get("content-type"),
            Some(&vec!["application/json".to_string()])
        );
        let captured_run = run_fake.captured();
        assert_eq!(captured_run.method, "POST");
        assert_eq!(
            captured_run.url,
            "http://127.0.0.1:8080/api/v1/http/requests/req-1/run"
        );
        assert!((captured_run.timeout_secs - 45.0).abs() < f64::EPSILON);
        let run_body = String::from_utf8(captured_run.body.expect("body")).expect("utf8");
        assert!(run_body.contains(r#""override":{"#));

        let hist_fake = FakeTransport::new(200, br#"{"executions":[]}"#);
        let hist = block_ready(api_http_client_list_request_executions(
            test_config(),
            hist_fake.clone(),
            "req-1".to_string(),
            Some(25),
        ))
        .expect("history ok");
        assert!(hist.executions.is_empty());
        assert_eq!(
            hist_fake.captured().url,
            "http://127.0.0.1:8080/api/v1/http/requests/req-1/executions?limit=25"
        );

        let ws_hist_fake = FakeTransport::new(200, br#"{"executions":[]}"#);
        let ws_hist = block_ready(api_http_client_list_workspace_executions(
            test_config(),
            ws_hist_fake.clone(),
            "ws-1".to_string(),
            Some(50),
        ))
        .expect("ws history ok");
        assert!(ws_hist.executions.is_empty());
        assert_eq!(
            ws_hist_fake.captured().url,
            "http://127.0.0.1:8080/api/v1/http/workspaces/ws-1/executions?limit=50"
        );

        let import_fake = FakeTransport::new(
            200,
            br#"{"folders_created":2,"requests_created":5,"environments_created":1,"warnings":["skipped binary"]}"#,
        );
        let import_res = block_ready(api_http_client_import_collection(
            test_config(),
            import_fake.clone(),
            "ws-1".to_string(),
            ApiHttpClientImportInput {
                format: "curl".to_string(),
                content: Some("curl https://api.example.com/health".to_string()),
                zip_base64: None,
                files: None,
                folder_id: None,
            },
        ))
        .expect("import ok");
        assert_eq!(import_res.folders_created, 2);
        assert_eq!(import_res.requests_created, 5);
        assert_eq!(import_res.environments_created, 1);
        assert_eq!(import_res.warnings, vec!["skipped binary".to_string()]);
        let import_req = import_fake.captured();
        assert_eq!(import_req.method, "POST");
        assert_eq!(
            import_req.url,
            "http://127.0.0.1:8080/api/v1/http/workspaces/ws-1/import"
        );
    }
}
