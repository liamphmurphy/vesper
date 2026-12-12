//! Semantic Search, Mail Client/Compose, Owner Auth, Home, Mission Control, and Dock Chats REST API services (Wave 4b).

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::client::{ApiHeaderPair, api_auth_header, api_build_url};
use crate::transport::{
    ApiHttpRequest, ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError,
};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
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
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

fn build_query_path(base: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return base.to_string();
    }
    let mut out = String::from(base);
    out.push('?');
    for (idx, (k, v)) in params.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(&percent_encode_component(v));
    }
    out
}

fn default_true() -> bool {
    true
}

fn default_one_f64() -> f64 {
    1.0
}

fn default_50() -> i64 {
    50
}

fn default_60() -> i64 {
    60
}

fn default_587() -> i64 {
    587
}

fn default_993() -> i64 {
    993
}

fn default_page() -> String {
    "page".to_string()
}

fn default_pin() -> String {
    "pin".to_string()
}

fn default_fresh() -> String {
    "fresh".to_string()
}

fn default_stale() -> String {
    "stale".to_string()
}

fn default_open() -> String {
    "open".to_string()
}

fn default_icloud() -> String {
    "icloud".to_string()
}

fn default_password() -> String {
    "password".to_string()
}

fn default_waiting_for() -> String {
    "waiting_for".to_string()
}

fn default_inbox() -> String {
    "INBOX".to_string()
}

fn default_active() -> String {
    "active".to_string()
}

fn default_pending_approval() -> String {
    "pending_approval".to_string()
}

fn default_all() -> String {
    "all".to_string()
}

fn default_neutral() -> String {
    "neutral".to_string()
}

fn default_general() -> String {
    "general".to_string()
}

fn default_metric() -> String {
    "metric".to_string()
}

fn default_running() -> String {
    "running".to_string()
}

fn default_mission_href() -> String {
    "/mission".to_string()
}

fn default_pending() -> String {
    "pending".to_string()
}

// ============================================================================
// MARK: - Semantic Search
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticRelatedItem {
    #[serde(default = "default_page")]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticRelatedResponse {
    #[serde(default)]
    pub items: Vec<ApiSemanticRelatedItem>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticSearchStatus {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub dim: i64,
    #[serde(default)]
    pub throttled: bool,
    #[serde(default)]
    pub docs: HashMap<String, i64>,
    #[serde(default)]
    pub chunks: HashMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticPowerStateResponse {
    #[serde(default)]
    pub throttled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiContextPreference {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default = "default_page")]
    pub kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default = "default_pin")]
    pub mode: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiContextPreferencesResponse {
    #[serde(default)]
    pub preferences: Vec<ApiContextPreference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiContextPreferenceMutationResponse {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMemoryFreshness {
    #[serde(default = "default_one_f64")]
    pub score: f64,
    #[serde(default = "default_fresh")]
    pub label: String,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub days_since_active: i64,
    #[serde(default)]
    pub threshold_days: i64,
    #[serde(default)]
    pub recall_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMemoryInsightRef {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub snippet: Option<String>,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMemoryInsight {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default = "default_stale")]
    pub kind: String,
    #[serde(default = "default_open")]
    pub status: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub source_refs: Vec<ApiMemoryInsightRef>,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMemoryInsightCounts {
    #[serde(default)]
    pub contradiction: i64,
    #[serde(default)]
    pub stale: i64,
    #[serde(default)]
    pub synthesis: i64,
    #[serde(default)]
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMemoryInsightsResponse {
    #[serde(default)]
    pub insights: Vec<ApiMemoryInsight>,
    #[serde(default)]
    pub counts: ApiMemoryInsightCounts,
    #[serde(default)]
    pub freshness: HashMap<String, ApiMemoryFreshness>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSleepPassStats {
    #[serde(default)]
    pub contradictions: i64,
    #[serde(default)]
    pub stale: i64,
    #[serde(default)]
    pub synthesis: i64,
    #[serde(default)]
    pub upserted: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSleepPassResponse {
    #[serde(default)]
    pub stats: ApiSleepPassStats,
    #[serde(default)]
    pub insights: Vec<ApiMemoryInsight>,
    #[serde(default)]
    pub counts: ApiMemoryInsightCounts,
    #[serde(default)]
    pub freshness: HashMap<String, ApiMemoryFreshness>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticWorkspaceSearchResponse {
    #[serde(default)]
    pub items: Vec<ApiSemanticRelatedItem>,
    #[serde(default)]
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticSourceSetting {
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub excluded_folders: Vec<String>,
    #[serde(default)]
    pub docs: i64,
    #[serde(default)]
    pub chunks: i64,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticSourceSettingsResponse {
    #[serde(default)]
    pub sources: Vec<ApiSemanticSourceSetting>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSemanticReindexResponse {
    #[serde(default)]
    pub embedded: i64,
    #[serde(default)]
    pub skipped: i64,
    #[serde(default)]
    pub status: Option<ApiSemanticSearchStatus>,
}

#[derive(Serialize)]
struct SemanticPowerStateBody {
    throttled: bool,
}

#[derive(Serialize)]
struct SetContextPreferenceBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<String>,
    kind: String,
    id: String,
    mode: String,
}

#[derive(Serialize)]
struct ResolveMemoryInsightBody {
    action: String,
}

#[derive(Serialize)]
struct UpdateSemanticSourceSettingBody {
    source_kind: String,
    enabled: bool,
    local_only: bool,
    excluded_folders: Vec<String>,
}

/// `GET /api/v1/search/related?kind=...&id=...&limit=...[&include_agent=true]`
#[uniffi::export]
pub async fn api_semantic_related(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    kind: String,
    id: String,
    limit: i64,
    include_agent: bool,
) -> Result<ApiSemanticRelatedResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = vec![("kind", kind), ("id", id), ("limit", limit.to_string())];
    if include_agent {
        params.push(("include_agent", "true".to_string()));
    }
    let path = build_query_path("/api/v1/search/related", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/search/status`
#[uniffi::export]
pub async fn api_semantic_status(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiSemanticSearchStatus, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/search/status", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/search/power-state`
#[uniffi::export]
pub async fn api_semantic_set_power_state(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    throttled: bool,
) -> Result<ApiSemanticPowerStateResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = SemanticPowerStateBody { throttled };
    client
        .send_json(
            "POST",
            "/api/v1/search/power-state",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `GET /api/v1/search/context-preferences[?chat_id=...]`
#[uniffi::export]
pub async fn api_semantic_context_preferences(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    chat_id: Option<String>,
) -> Result<ApiContextPreferencesResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(cid) = chat_id.filter(|s| !s.is_empty()) {
        params.push(("chat_id", cid));
    }
    let path = build_query_path("/api/v1/search/context-preferences", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `PUT /api/v1/search/context-preferences`
#[uniffi::export]
pub async fn api_semantic_set_context_preference(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    kind: String,
    id: String,
    mode: String,
    chat_id: Option<String>,
) -> Result<ApiContextPreferenceMutationResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = SetContextPreferenceBody {
        chat_id,
        kind,
        id,
        mode,
    };
    client
        .send_json(
            "PUT",
            "/api/v1/search/context-preferences",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `DELETE /api/v1/search/context-preferences?kind=...&id=...[&chat_id=...]`
#[uniffi::export]
pub async fn api_semantic_delete_context_preference(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    kind: String,
    id: String,
    chat_id: Option<String>,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = vec![("kind", kind), ("id", id)];
    if let Some(cid) = chat_id.filter(|s| !s.is_empty()) {
        params.push(("chat_id", cid));
    }
    let path = build_query_path("/api/v1/search/context-preferences", &params);
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/memories/insights?status=...[&kind=...]`
#[uniffi::export]
pub async fn api_semantic_memory_insights(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    status: String,
    kind: Option<String>,
) -> Result<ApiMemoryInsightsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = vec![("status", status)];
    if let Some(k) = kind.filter(|s| !s.is_empty()) {
        params.push(("kind", k));
    }
    let path = build_query_path("/api/v1/memories/insights", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/memories/insights/run`
#[uniffi::export]
pub async fn api_semantic_run_memory_sleep_pass(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiSleepPassResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json::<(), _>(
            "POST",
            "/api/v1/memories/insights/run",
            None,
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/memories/insights/{id}/resolve`
#[uniffi::export]
pub async fn api_semantic_resolve_memory_insight(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    action: String,
) -> Result<ApiMemoryInsight, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/memories/insights/{}/resolve",
        percent_encode_component(&id)
    );
    let body = ResolveMemoryInsightBody { action };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/search/workspace?q=...&limit=...[&kinds=...][&space_id=...]`
#[uniffi::export]
pub async fn api_semantic_workspace_search(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    query: String,
    kinds: Vec<String>,
    space_id: Option<String>,
    limit: i64,
) -> Result<ApiSemanticWorkspaceSearchResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = vec![("q", query), ("limit", limit.to_string())];
    if !kinds.is_empty() {
        params.push(("kinds", kinds.join(",")));
    }
    if let Some(sid) = space_id.filter(|s| !s.is_empty()) {
        params.push(("space_id", sid));
    }
    let path = build_query_path("/api/v1/search/workspace", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/search/source-settings`
#[uniffi::export]
pub async fn api_semantic_source_settings(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiSemanticSourceSettingsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/search/source-settings", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/search/source-settings`
#[uniffi::export]
pub async fn api_semantic_update_source_setting(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    source_kind: String,
    enabled: bool,
    local_only: bool,
    excluded_folders: Vec<String>,
) -> Result<ApiSemanticSourceSetting, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = UpdateSemanticSourceSettingBody {
        source_kind,
        enabled,
        local_only,
        excluded_folders,
    };
    client
        .send_json(
            "PUT",
            "/api/v1/search/source-settings",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/search/reindex`
#[uniffi::export]
pub async fn api_semantic_reindex(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiSemanticReindexResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json::<(), _>("POST", "/api/v1/search/reindex", None, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// MARK: - Mail Client & Mail Compose
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailProviderPreset {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub imap_host: String,
    #[serde(default = "default_993")]
    pub imap_port: i64,
    #[serde(default)]
    pub smtp_host: String,
    #[serde(default = "default_587")]
    pub smtp_port: i64,
    #[serde(default)]
    pub carddav_url: String,
    #[serde(default = "default_password")]
    pub auth_mode: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailProvidersResponse {
    #[serde(default)]
    pub providers: Vec<ApiMailProviderPreset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailAccountSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default = "default_icloud")]
    pub provider: String,
    #[serde(default = "default_password")]
    pub auth_mode: String,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub dry_run: bool,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub imap_host: String,
    #[serde(default = "default_993")]
    pub imap_port: i64,
    #[serde(default)]
    pub smtp_host: String,
    #[serde(default = "default_587")]
    pub smtp_port: i64,
    #[serde(default)]
    pub carddav_url: String,
    #[serde(default)]
    pub default_folder: String,
    #[serde(default)]
    pub allowed_folders: Vec<String>,
    #[serde(default)]
    pub triage_policy: String,
    #[serde(default)]
    pub pinned_model: String,
    #[serde(default = "default_60")]
    pub poll_interval_seconds: i64,
    #[serde(default)]
    pub signature_md: String,
    #[serde(default)]
    pub oauth_token_expires_at: Option<String>,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub last_inbox_sync_at: Option<String>,
    #[serde(default)]
    pub last_contacts_synced_at: Option<String>,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailAccountsResponse {
    #[serde(default)]
    pub accounts: Vec<ApiMailAccountSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailCreateAccountInput {
    pub display_name: String,
    pub provider: String,
    pub auth_mode: String,
    pub is_primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    pub email: String,
    pub password: String,
    pub imap_host: String,
    pub imap_port: i64,
    pub smtp_host: String,
    pub smtp_port: i64,
    pub carddav_url: String,
    pub default_folder: String,
    pub allowed_folders: Vec<String>,
    pub triage_policy: String,
    pub pinned_model: String,
    pub poll_interval_seconds: i64,
    pub signature_md: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_token_expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailSyncResult {
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub folders_synced: i64,
    #[serde(default)]
    pub messages_synced: i64,
    #[serde(default)]
    pub replies_resolved: i64,
    #[serde(default)]
    pub synced_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailFollowup {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default = "default_waiting_for")]
    pub kind: String,
    #[serde(default = "default_inbox")]
    pub folder: String,
    #[serde(default)]
    pub imap_uid: i64,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub thread_key: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub counterparty_email: String,
    #[serde(default)]
    pub counterparty_name: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub due_at: String,
    #[serde(default = "default_active")]
    pub status: String,
    #[serde(default)]
    pub calendar_event_id: Option<String>,
    #[serde(default)]
    pub resolved_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailFollowupsResponse {
    #[serde(default)]
    pub followups: Vec<ApiMailFollowup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailUpdateFollowupInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailSmtpConfig {
    #[serde(default)]
    pub smtp_host: String,
    #[serde(default = "default_587")]
    pub smtp_port: i64,
    #[serde(default)]
    pub effective_host: String,
    #[serde(default = "default_587")]
    pub effective_port: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailDraft {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body_text: String,
    #[serde(default)]
    pub in_reply_to: String,
    #[serde(default)]
    pub references_hdr: String,
    #[serde(default)]
    pub thread_folder: String,
    #[serde(default)]
    pub thread_uid: i64,
    #[serde(default = "default_pending_approval")]
    pub status: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub imap_draft_uid: Option<i64>,
    #[serde(default)]
    pub sent_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMailDraftsResponse {
    #[serde(default)]
    pub drafts: Vec<ApiMailDraft>,
}

#[derive(Serialize)]
struct UpdateMailSmtpBody {
    smtp_host: String,
    smtp_port: i64,
}

#[derive(Serialize)]
struct ApproveMailDraftBody {
    mode: String,
}

#[derive(Serialize)]
struct RejectMailDraftBody {
    reason: String,
}

/// `GET /api/v1/mail/providers`
#[uniffi::export]
pub async fn api_mail_providers(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiMailProvidersResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/mail/providers", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/mail/accounts`
#[uniffi::export]
pub async fn api_mail_list_accounts(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiMailAccountsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/mail/accounts", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/mail/accounts`
#[uniffi::export]
pub async fn api_mail_create_account(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    input: ApiMailCreateAccountInput,
) -> Result<ApiMailAccountSummary, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/mail/accounts",
            Some(&input),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `DELETE /api/v1/mail/accounts/{id}`
#[uniffi::export]
pub async fn api_mail_delete_account(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/mail/accounts/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/mail/accounts/{id}/primary`
#[uniffi::export]
pub async fn api_mail_set_primary_account(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiMailAccountSummary, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/mail/accounts/{}/primary",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/mail/accounts/{id}/sync`
#[uniffi::export]
pub async fn api_mail_sync_account(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiMailSyncResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/mail/accounts/{}/sync",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/mail/followups/due[?limit=...]`
#[uniffi::export]
pub async fn api_mail_list_due_followups(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    limit: Option<i64>,
) -> Result<ApiMailFollowupsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(lim) = limit {
        params.push(("limit", lim.to_string()));
    }
    let path = build_query_path("/api/v1/mail/followups/due", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `PATCH /api/v1/mail/followups/{id}`
#[uniffi::export]
pub async fn api_mail_update_followup(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    input: ApiMailUpdateFollowupInput,
) -> Result<ApiMailFollowup, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/mail/followups/{}", percent_encode_component(&id));
    client
        .send_json("PATCH", &path, Some(&input), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/mail/smtp`
#[uniffi::export]
pub async fn api_mail_get_smtp_config(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiMailSmtpConfig, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/mail/smtp", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/mail/smtp`
#[uniffi::export]
pub async fn api_mail_update_smtp_config(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    smtp_host: String,
    smtp_port: i64,
) -> Result<ApiMailSmtpConfig, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = UpdateMailSmtpBody {
        smtp_host,
        smtp_port,
    };
    client
        .send_json(
            "PUT",
            "/api/v1/mail/smtp",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `GET /api/v1/mail/drafts[?status=...&limit=...]`
#[uniffi::export]
pub async fn api_mail_list_drafts(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    status: Option<String>,
    limit: Option<i64>,
) -> Result<ApiMailDraftsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(st) = status.filter(|s| !s.is_empty()) {
        params.push(("status", st));
    }
    if let Some(lim) = limit {
        params.push(("limit", lim.to_string()));
    }
    let path = build_query_path("/api/v1/mail/drafts", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/mail/drafts/{id}/approve`
#[uniffi::export]
pub async fn api_mail_approve_draft(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    mode: String,
) -> Result<ApiMailDraft, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/mail/drafts/{}/approve",
        percent_encode_component(&id)
    );
    let body = ApproveMailDraftBody { mode };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/mail/drafts/{id}/reject`
#[uniffi::export]
pub async fn api_mail_reject_draft(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    reason: String,
) -> Result<ApiMailDraft, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/mail/drafts/{}/reject",
        percent_encode_component(&id)
    );
    let body = RejectMailDraftBody { reason };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// MARK: - Owner Auth
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiOwnerAuthStatus {
    #[serde(default)]
    pub claimed: bool,
    #[serde(default)]
    pub password_set: bool,
    #[serde(default)]
    pub signed_in: bool,
    #[serde(default)]
    pub login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ApiOwnerCredentialsResult {
    Success {
        status: ApiOwnerAuthStatus,
    },
    Failure {
        message: String,
        field: Option<String>,
    },
}

#[derive(Serialize)]
struct OwnerAuthCredentialsBody<'a> {
    login: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct OwnerAuthErrorPayload {
    message: Option<String>,
    field: Option<String>,
}

async fn submit_owner_auth(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    action: &str,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    let path = format!("/api/v1/auth/{action}");
    let Ok(url) = api_build_url(config.base_url, path) else {
        return ApiOwnerCredentialsResult::Failure {
            message: "Invalid auth path.".to_string(),
            field: None,
        };
    };

    let mut headers = vec![
        ApiHeaderPair {
            name: "Accept".to_string(),
            value: "application/json".to_string(),
        },
        ApiHeaderPair {
            name: "Content-Type".to_string(),
            value: "application/json".to_string(),
        },
    ];
    if let Some(auth) = config.auth {
        headers.push(api_auth_header(auth));
    }

    let body = serde_json::to_vec(&OwnerAuthCredentialsBody {
        login: &login,
        password: &password,
    })
    .unwrap_or_default();

    let Ok(response) = transport
        .execute(ApiHttpRequest {
            method: "POST".to_string(),
            url,
            headers,
            body: Some(body),
            timeout_secs,
        })
        .await
    else {
        return ApiOwnerCredentialsResult::Failure {
            message: "Couldn't reach Vesper. Is the API running?".to_string(),
            field: None,
        };
    };

    if (200..300).contains(&response.status_code) {
        let status = serde_json::from_slice::<ApiOwnerAuthStatus>(&response.body).unwrap_or(
            ApiOwnerAuthStatus {
                claimed: true,
                password_set: true,
                signed_in: true,
                login: None,
            },
        );
        return ApiOwnerCredentialsResult::Success { status };
    }

    let err = serde_json::from_slice::<OwnerAuthErrorPayload>(&response.body).ok();
    let field = err
        .as_ref()
        .and_then(|e| e.field.as_deref())
        .filter(|f| matches!(*f, "login" | "password"))
        .map(String::from);
    let message = err
        .and_then(|e| e.message)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Something went wrong ({}).", response.status_code));

    ApiOwnerCredentialsResult::Failure { message, field }
}

/// `GET /api/v1/auth/status`
#[uniffi::export]
pub async fn api_owner_auth_status(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    timeout_secs: f64,
) -> Result<ApiOwnerAuthStatus, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client.get_json("/api/v1/auth/status", timeout_secs).await
}

/// `POST /api/v1/auth/setup`
#[uniffi::export]
pub async fn api_owner_auth_setup(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    submit_owner_auth(config, transport, "setup", login, password, timeout_secs).await
}

/// `POST /api/v1/auth/login`
#[uniffi::export]
pub async fn api_owner_auth_login(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    submit_owner_auth(config, transport, "login", login, password, timeout_secs).await
}

/// `POST /api/v1/auth/password`
#[uniffi::export]
pub async fn api_owner_auth_change_password(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    submit_owner_auth(config, transport, "password", login, password, timeout_secs).await
}

// ============================================================================
// MARK: - Home
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeGreeting {
    #[serde(default)]
    pub date_kicker: String,
    #[serde(default)]
    pub headline: String,
    #[serde(default)]
    pub tail: String,
    #[serde(default = "default_neutral")]
    pub tail_tone: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeFocusSummary {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeCounts {
    #[serde(default)]
    pub approvals: i64,
    #[serde(default)]
    pub mail_followups: i64,
    #[serde(default)]
    pub overdue_reminders: i64,
    #[serde(default)]
    pub today_reminders: i64,
    #[serde(default)]
    pub knowledge_reviews: i64,
    #[serde(default)]
    pub calendar_proposals: i64,
    #[serde(default)]
    pub active_runs: i64,
    #[serde(default)]
    pub pending_pushes: i64,
    #[serde(default)]
    pub total_waiting: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeEventSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub start_at: String,
    #[serde(default)]
    pub end_at: String,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub calendar_name: Option<String>,
    #[serde(default)]
    pub calendar_color: Option<String>,
    #[serde(default)]
    pub is_next: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeActiveRun {
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub repo_url: Option<String>,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default = "default_running")]
    pub state: String,
    #[serde(default)]
    pub step_into_run_available: bool,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomePendingPush {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub chat_title: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub pr_number: Option<i64>,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeWaitingItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default = "default_general")]
    pub category: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default = "default_neutral")]
    pub tone: String,
    #[serde(default = "default_mission_href")]
    pub href: String,
    #[serde(default)]
    pub action_label: Option<String>,
    #[serde(default)]
    pub action_kind: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeReminderSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub overdue: bool,
    #[serde(default)]
    pub list_name: Option<String>,
    #[serde(default)]
    pub priority: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeCardItem {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub done: Option<bool>,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeCardAction {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeCard {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub source_label: String,
    #[serde(default)]
    pub source_slug: Option<String>,
    #[serde(default = "default_general")]
    pub category: String,
    #[serde(default = "default_metric")]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub metric_value: Option<String>,
    #[serde(default)]
    pub metric_delta: Option<String>,
    #[serde(default)]
    pub items: Option<Vec<ApiHomeCardItem>>,
    #[serde(default)]
    pub sparkline: Option<Vec<f64>>,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub actions: Option<Vec<ApiHomeCardAction>>,
    #[serde(default = "default_50")]
    pub priority: i64,
    #[serde(default)]
    pub dismissible: bool,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeRecentChat {
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub repo_label: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeAppSummary {
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_general")]
    pub category: String,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default)]
    pub href: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeSummary {
    #[serde(default = "default_all")]
    pub lens: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub greeting: ApiHomeGreeting,
    #[serde(default)]
    pub focus: ApiHomeFocusSummary,
    #[serde(default)]
    pub next_event: Option<ApiHomeEventSummary>,
    #[serde(default)]
    pub counts: ApiHomeCounts,
    #[serde(default)]
    pub active_runs: Vec<ApiHomeActiveRun>,
    #[serde(default)]
    pub pending_pushes: Vec<ApiHomePendingPush>,
    #[serde(default)]
    pub waiting_items: Vec<ApiHomeWaitingItem>,
    #[serde(default)]
    pub today_events: Vec<ApiHomeEventSummary>,
    #[serde(default)]
    pub today_reminders: Vec<ApiHomeReminderSummary>,
    #[serde(default)]
    pub cards: Vec<ApiHomeCard>,
    #[serde(default)]
    pub recent_coding_chats: Vec<ApiHomeRecentChat>,
    #[serde(default)]
    pub home_apps: Vec<ApiHomeAppSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHomeDismissResponse {
    #[serde(default)]
    pub dismissed: bool,
    #[serde(default)]
    pub id: String,
}

/// `GET /api/v1/home/summary?lens={lens}`
#[uniffi::export]
pub async fn api_home_summary(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    lens: String,
) -> Result<ApiHomeSummary, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let effective_lens = if lens.is_empty() {
        "all".to_string()
    } else {
        lens
    };
    let path = build_query_path("/api/v1/home/summary", &[("lens", effective_lens)]);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/home/cards/{id}/dismiss`
#[uniffi::export]
pub async fn api_home_dismiss_card(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiHomeDismissResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/home/cards/{}/dismiss",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// MARK: - Mission Control
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionCodeCommit {
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionCodeChange {
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub old_path: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub patch: Option<String>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionPersonaSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub has_character: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionGateReport {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub draft_pr_url: Option<String>,
    #[serde(default)]
    pub draft_pr_number: Option<i64>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub passed_count: i64,
    #[serde(default)]
    pub failed_count: i64,
    #[serde(default)]
    pub skipped_count: i64,
    #[serde(default)]
    pub running_count: i64,
    #[serde(default)]
    pub total_count: i64,
    #[serde(default)]
    pub block_auto_push: bool,
    #[serde(default)]
    pub require_override: bool,
    #[serde(default)]
    pub gates_skipped: Option<bool>,
    #[serde(default)]
    pub skip_reason: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub verdict: Option<String>,
    #[serde(default)]
    pub error_count: Option<i64>,
    #[serde(default)]
    pub deferred_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionPushRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub chat_title: String,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub base_sha: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default = "default_pending")]
    pub state: String,
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub commits: Vec<ApiMissionCodeCommit>,
    #[serde(default)]
    pub files: Vec<ApiMissionCodeChange>,
    #[serde(default)]
    pub persona: Option<ApiMissionPersonaSummary>,
    #[serde(default)]
    pub gate_report: Option<ApiMissionGateReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionPushRequestsResponse {
    #[serde(default)]
    pub requests: Vec<ApiMissionPushRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionClearRequest {
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_request_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge_review_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_triage_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMissionClearResponse {
    #[serde(default)]
    pub cleared_total: i64,
    #[serde(default)]
    pub inbox_cleared_ids: Vec<String>,
    #[serde(default)]
    pub push_requests_declined: i64,
    #[serde(default)]
    pub knowledge_reviews_dismissed: i64,
    #[serde(default)]
    pub mail_triage_cleared_ids: Vec<String>,
}

/// `GET /api/v1/mission/push-requests`
#[uniffi::export]
pub async fn api_mission_list_pending_push_requests(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiMissionPushRequestsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/mission/push-requests", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/mission/clear`
#[uniffi::export]
pub async fn api_mission_clear(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiMissionClearRequest,
) -> Result<ApiMissionClearResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/mission/clear",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

// ============================================================================
// MARK: - Dock Chats
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDockChatPersonaRef {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub has_character: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDockChatSpaceRef {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDockChatSession {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub auto_model: Option<bool>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub current_run_id: Option<String>,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub repo_url: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub temporary: Option<bool>,
    #[serde(default)]
    pub parent_chat_id: Option<String>,
    #[serde(default)]
    pub anchor_message_id: Option<String>,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub message_count: i64,
    #[serde(default)]
    pub unread: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub last_message_at: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub is_coordinator: Option<bool>,
    #[serde(default)]
    pub parent_coordinator_chat_id: Option<String>,
    #[serde(default)]
    pub persona: Option<ApiDockChatPersonaRef>,
    #[serde(default)]
    pub space: Option<ApiDockChatSpaceRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDockChatsListResponse {
    #[serde(default)]
    pub chats: Vec<ApiDockChatSession>,
}

#[derive(Serialize)]
struct DockChatsAddBody {
    scope: String,
    chat_id: String,
}

/// `GET /api/v1/dock-chats?scope={scope}`
#[uniffi::export]
pub async fn api_dock_chats_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    scope: String,
) -> Result<ApiDockChatsListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = build_query_path("/api/v1/dock-chats", &[("scope", scope)]);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/dock-chats`
#[uniffi::export]
pub async fn api_dock_chats_add(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    scope: String,
    chat_id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = DockChatsAddBody { scope, chat_id };
    client
        .send_empty(
            "POST",
            "/api/v1/dock-chats",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

// ============================================================================
// MARK: - Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::ApiHttpResponse;
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        outcome: Result<ApiHttpResponse, ApiTransportError>,
    }

    impl FakeTransport {
        fn ok(status_code: u16, body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                outcome: Ok(ApiHttpResponse {
                    status_code,
                    body: body.to_vec(),
                }),
            })
        }

        fn err(error: ApiTransportError) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                outcome: Err(error),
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
            self.outcome.clone()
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

    #[test]
    fn semantic_search_endpoints() {
        let fake = FakeTransport::ok(
            200,
            br#"{"items":[{"kind":"page","id":"p1","title":"Notes","score":0.91}],"model":"bge","enabled":true}"#,
        );
        let res = block_ready(api_semantic_related(
            test_config(),
            fake.clone(),
            "page".into(),
            "p0".into(),
            5,
            true,
        ))
        .expect("related");
        assert!(res.enabled);
        assert_eq!(res.items.len(), 1);
        assert_eq!(
            fake.captured().url,
            "http://127.0.0.1:8080/api/v1/search/related?kind=page&id=p0&limit=5&include_agent=true"
        );

        let fake_ws = FakeTransport::ok(200, br#"{"items":[],"model":"bge"}"#);
        let ws = block_ready(api_semantic_workspace_search(
            test_config(),
            fake_ws.clone(),
            "hello world".into(),
            vec!["page".into(), "mail".into()],
            Some("sp-1".into()),
            15,
        ))
        .expect("workspace search");
        assert_eq!(ws.model, "bge");
        assert_eq!(
            fake_ws.captured().url,
            "http://127.0.0.1:8080/api/v1/search/workspace?q=hello%20world&limit=15&kinds=page%2Cmail&space_id=sp-1"
        );

        let fake_del = FakeTransport::ok(204, b"");
        block_ready(api_semantic_delete_context_preference(
            test_config(),
            fake_del.clone(),
            "page".into(),
            "p1".into(),
            Some("c1".into()),
        ))
        .expect("delete pref");
        assert_eq!(fake_del.captured().method, "DELETE");
        assert_eq!(
            fake_del.captured().url,
            "http://127.0.0.1:8080/api/v1/search/context-preferences?kind=page&id=p1&chat_id=c1"
        );

        let fake_resolve = FakeTransport::ok(
            200,
            br#"{"id":"ins-1","kind":"stale","status":"resolved","title":"Old note"}"#,
        );
        let resolved = block_ready(api_semantic_resolve_memory_insight(
            test_config(),
            fake_resolve.clone(),
            "ins/1".into(),
            "dismiss".into(),
        ))
        .expect("resolve insight");
        assert_eq!(resolved.status, "resolved");
        assert_eq!(
            fake_resolve.captured().url,
            "http://127.0.0.1:8080/api/v1/memories/insights/ins%2F1/resolve"
        );

        let fake_reindex = FakeTransport::ok(200, br#"{"embedded":4,"skipped":1}"#);
        let reindex = block_ready(api_semantic_reindex(test_config(), fake_reindex.clone()))
            .expect("reindex");
        assert_eq!(reindex.embedded, 4);
        assert_eq!(fake_reindex.captured().method, "POST");
    }

    #[test]
    fn mail_client_endpoints() {
        let fake_prov = FakeTransport::ok(
            200,
            br#"{"providers":[{"id":"icloud","label":"iCloud","imap_host":"imap.mail.me.com"}]}"#,
        );
        let prov = block_ready(api_mail_providers(test_config(), fake_prov.clone())).expect("ok");
        assert_eq!(prov.providers.len(), 1);
        assert_eq!(prov.providers[0].imap_port, 993);
        assert_eq!(
            fake_prov.captured().url,
            "http://127.0.0.1:8080/api/v1/mail/providers"
        );

        let fake_sync = FakeTransport::ok(
            200,
            br#"{"account_id":"a1","folders_synced":3,"messages_synced":12,"replies_resolved":1,"synced_at":"2026-01-01T00:00:00Z"}"#,
        );
        let sync = block_ready(api_mail_sync_account(
            test_config(),
            fake_sync.clone(),
            "a1".into(),
        ))
        .expect("sync");
        assert_eq!(sync.messages_synced, 12);
        assert_eq!(
            fake_sync.captured().url,
            "http://127.0.0.1:8080/api/v1/mail/accounts/a1/sync"
        );

        let fake_due = FakeTransport::ok(
            200,
            br#"{"followups":[{"id":"f1","subject":"Ping","due_at":"2026-01-02T00:00:00Z"}]}"#,
        );
        let due = block_ready(api_mail_list_due_followups(
            test_config(),
            fake_due.clone(),
            Some(10),
        ))
        .expect("due");
        assert_eq!(due.followups.len(), 1);
        assert_eq!(due.followups[0].kind, "waiting_for");
        assert_eq!(
            fake_due.captured().url,
            "http://127.0.0.1:8080/api/v1/mail/followups/due?limit=10"
        );

        let fake_del = FakeTransport::ok(204, b"");
        block_ready(api_mail_delete_account(
            test_config(),
            fake_del.clone(),
            "a1".into(),
        ))
        .expect("delete");
        assert_eq!(fake_del.captured().method, "DELETE");
    }

    #[test]
    fn mail_compose_endpoints() {
        let fake_smtp = FakeTransport::ok(
            200,
            br#"{"smtp_host":"smtp.example.com","smtp_port":587,"effective_host":"smtp.example.com","effective_port":587}"#,
        );
        let smtp = block_ready(api_mail_update_smtp_config(
            test_config(),
            fake_smtp.clone(),
            "smtp.example.com".into(),
            587,
        ))
        .expect("smtp");
        assert_eq!(smtp.effective_port, 587);
        assert_eq!(fake_smtp.captured().method, "PUT");

        let fake_drafts = FakeTransport::ok(
            200,
            br#"{"drafts":[{"id":"d1","subject":"Hello","status":"pending_approval"}]}"#,
        );
        let drafts = block_ready(api_mail_list_drafts(
            test_config(),
            fake_drafts.clone(),
            Some("pending_approval".into()),
            Some(20),
        ))
        .expect("drafts");
        assert_eq!(drafts.drafts.len(), 1);
        assert_eq!(
            fake_drafts.captured().url,
            "http://127.0.0.1:8080/api/v1/mail/drafts?status=pending_approval&limit=20"
        );

        let fake_approve =
            FakeTransport::ok(200, br#"{"id":"d1","status":"sent","subject":"Hello"}"#);
        let approved = block_ready(api_mail_approve_draft(
            test_config(),
            fake_approve.clone(),
            "d1".into(),
            "send".into(),
        ))
        .expect("approve");
        assert_eq!(approved.status, "sent");
        assert_eq!(
            fake_approve.captured().url,
            "http://127.0.0.1:8080/api/v1/mail/drafts/d1/approve"
        );
    }

    #[test]
    fn owner_auth_status_and_error_parsing() {
        let fake_status = FakeTransport::ok(
            200,
            br#"{"claimed":true,"password_set":false,"signed_in":true,"login":"liam"}"#,
        );
        let status = block_ready(api_owner_auth_status(
            test_config(),
            fake_status.clone(),
            15.0,
        ))
        .expect("status");
        assert_eq!(status.login.as_deref(), Some("liam"));
        assert_eq!(
            fake_status.captured().url,
            "http://127.0.0.1:8080/api/v1/auth/status"
        );

        let fake_field_err = FakeTransport::ok(
            400,
            br#"{"message":"use 8 to 256 characters","field":"password"}"#,
        );
        let setup_res = block_ready(api_owner_auth_setup(
            test_config(),
            fake_field_err.clone(),
            "liam".into(),
            "short".into(),
            15.0,
        ));
        assert_eq!(
            setup_res,
            ApiOwnerCredentialsResult::Failure {
                message: "use 8 to 256 characters".into(),
                field: Some("password".into()),
            }
        );

        let fake_401 = FakeTransport::ok(
            401,
            br#"{"message":"That username and password don't match."}"#,
        );
        let login_res = block_ready(api_owner_auth_login(
            test_config(),
            fake_401.clone(),
            "liam".into(),
            "wrong".into(),
            15.0,
        ));
        assert_eq!(
            login_res,
            ApiOwnerCredentialsResult::Failure {
                message: "That username and password don't match.".into(),
                field: None,
            }
        );

        let fake_pw = FakeTransport::ok(
            200,
            br#"{"claimed":true,"password_set":true,"signed_in":true,"login":"liam"}"#,
        );
        let pw_res = block_ready(api_owner_auth_change_password(
            test_config(),
            fake_pw.clone(),
            "liam".into(),
            "longenough".into(),
            15.0,
        ));
        assert_eq!(
            pw_res,
            ApiOwnerCredentialsResult::Success {
                status: ApiOwnerAuthStatus {
                    claimed: true,
                    password_set: true,
                    signed_in: true,
                    login: Some("liam".into()),
                }
            }
        );
        assert_eq!(
            fake_pw.captured().url,
            "http://127.0.0.1:8080/api/v1/auth/password"
        );

        let fake_unreachable = FakeTransport::err(ApiTransportError::Unreachable {
            message: "offline".into(),
        });
        let unreachable_res = block_ready(api_owner_auth_login(
            test_config(),
            fake_unreachable,
            "liam".into(),
            "pw".into(),
            15.0,
        ));
        assert_eq!(
            unreachable_res,
            ApiOwnerCredentialsResult::Failure {
                message: "Couldn't reach Vesper. Is the API running?".into(),
                field: None,
            }
        );
    }

    #[test]
    fn home_summary_and_dismiss_card() {
        let fake_sum = FakeTransport::ok(
            200,
            br#"{"lens":"work","generated_at":"2026-01-01T00:00:00Z","counts":{"approvals":2,"total_waiting":3}}"#,
        );
        let sum = block_ready(api_home_summary(
            test_config(),
            fake_sum.clone(),
            "work".into(),
        ))
        .expect("home summary");
        assert_eq!(sum.lens, "work");
        assert_eq!(sum.counts.approvals, 2);
        assert_eq!(
            fake_sum.captured().url,
            "http://127.0.0.1:8080/api/v1/home/summary?lens=work"
        );

        let fake_dismiss = FakeTransport::ok(200, br#"{"dismissed":true,"id":"card/1"}"#);
        let res = block_ready(api_home_dismiss_card(
            test_config(),
            fake_dismiss.clone(),
            "card/1".into(),
        ))
        .expect("dismiss");
        assert!(res.dismissed);
        assert_eq!(
            fake_dismiss.captured().url,
            "http://127.0.0.1:8080/api/v1/home/cards/card%2F1/dismiss"
        );
    }

    #[test]
    fn mission_control_endpoints() {
        let fake_list = FakeTransport::ok(
            200,
            br#"{"requests":[{"id":"pr1","chat_id":"c1","repository":"acme/vesper","branch":"feat/x","title":"Add X"}]}"#,
        );
        let list = block_ready(api_mission_list_pending_push_requests(
            test_config(),
            fake_list.clone(),
        ))
        .expect("push requests");
        assert_eq!(list.requests.len(), 1);
        assert_eq!(list.requests[0].state, "pending");
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/mission/push-requests"
        );

        let fake_clear = FakeTransport::ok(
            200,
            br#"{"cleared_total":2,"inbox_cleared_ids":["i1"],"push_requests_declined":1}"#,
        );
        let clear = block_ready(api_mission_clear(
            test_config(),
            fake_clear.clone(),
            ApiMissionClearRequest {
                scope: "all".into(),
                inbox_ids: Some(vec!["i1".into()]),
                push_request_ids: None,
                knowledge_review_ids: None,
                mail_triage_ids: None,
            },
        ))
        .expect("clear");
        assert_eq!(clear.cleared_total, 2);
        assert_eq!(
            fake_clear.captured().url,
            "http://127.0.0.1:8080/api/v1/mission/clear"
        );
    }

    #[test]
    fn dock_chats_endpoints() {
        let fake_list = FakeTransport::ok(
            200,
            br#"{"chats":[{"id":"c1","title":"Dock chat","harness":"codex","model":"o3","state":"idle","unread":1}]}"#,
        );
        let list = block_ready(api_dock_chats_list(
            test_config(),
            fake_list.clone(),
            "app:work".into(),
        ))
        .expect("dock chats list");
        assert_eq!(list.chats.len(), 1);
        assert_eq!(list.chats[0].title, "Dock chat");
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/dock-chats?scope=app%3Awork"
        );

        let fake_add = FakeTransport::ok(204, b"");
        block_ready(api_dock_chats_add(
            test_config(),
            fake_add.clone(),
            "page:123".into(),
            "c1".into(),
        ))
        .expect("dock chats add");
        let req = fake_add.captured();
        assert_eq!(req.method, "POST");
        assert_eq!(req.url, "http://127.0.0.1:8080/api/v1/dock-chats");
        assert_eq!(
            String::from_utf8(req.body.expect("body")).expect("utf8"),
            r#"{"scope":"page:123","chat_id":"c1"}"#
        );
    }
}
