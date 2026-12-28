//! API Secrets and Instance Export / Backup Encryption routes.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{Extensions, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;
use vesper_core::auth::random_secret;
use vesper_core::blob;
use vesper_core::secrets::SecretBox;
use vesper_db::identity::User;
use vesper_dev::transfer::{BACKUP_PASSWORD_SCOPE, ENCRYPTED_EXTENSION, Exporter};
use vesper_proto::error::ErrorCode;
use vesper_runner::personas::store::{Persona, get_persona};
use vesper_runner::runs::chat_personas::chat_speaker_id;
use vesper_runner::runs::coordinator::sync_coordinator_child_state;
use vesper_runner::store::chat as q_chat;
use vesper_runner::store::models::ChatSession;

use crate::error::{ApiError, json_response};
use crate::middleware::CompanionAuth;
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/api-secrets"),
    ("POST", "/api-secrets"),
    ("PATCH", "/api-secrets/{id}"),
    ("DELETE", "/api-secrets/{id}"),
    ("GET", "/api-secrets/{id}/calls"),
    ("POST", "/api-secrets/{id}/sign-in"),
    ("POST", "/api-secret-approvals/{id}"),
    ("POST", "/api-secret-proposals/{id}/decline"),
    ("GET", "/chats/{id}/api-secrets"),
    ("GET", "/chats/{id}/api-secret-approvals"),
    ("GET", "/chats/{id}/api-secret-proposals"),
    ("POST", "/chats/{id}/api-secrets/{secret_id}/disable"),
    ("GET", "/instance/export"),
    ("GET", "/instance/backup-encryption"),
    ("PUT", "/instance/backup-encryption"),
    ("DELETE", "/instance/backup-encryption"),
];

const PLACEMENT_BEARER: &str = "bearer";
const PLACEMENT_HEADER: &str = "header";
const PLACEMENT_QUERY: &str = "query";
const PLACEMENT_BASIC: &str = "basic";

const POLICY_ALLOW: &str = "allow";
const POLICY_ASK: &str = "ask";
const POLICY_OFF: &str = "off";

const KIND_STATIC: &str = "static";
const KIND_OAUTH: &str = "oauth";

const MAX_VALUE_BYTES: usize = 16 << 10;
const MAX_HOSTS: usize = 10;
const MAX_SCOPES: usize = 30;
const MIN_BACKUP_PASSWORD_LEN: usize = 8;
const MAX_BACKUP_PASSWORD_LEN: usize = 256;
const JSON_BODY_LIMIT: usize = 64 * 1024;

/// Where sign-in providers return the browser.
const OAUTH_CALLBACK_PATH: &str = "/api/v1/connector-oauth/callback";

const RESERVED_HEADERS: &[&str] = &[
    "host",
    "cookie",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "proxy-authorization",
    "te",
    "upgrade",
];

type Handled = Result<Response, ApiError>;

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/api-secrets",
            get(handle_list_api_secrets).post(handle_create_api_secret),
        )
        .route(
            "/api/v1/api-secrets/{id}",
            patch(handle_update_api_secret).delete(handle_delete_api_secret),
        )
        .route(
            "/api/v1/api-secrets/{id}/calls",
            get(handle_list_api_secret_calls),
        )
        .route(
            "/api/v1/api-secrets/{id}/sign-in",
            post(handle_sign_in_api_secret),
        )
        .route(
            "/api/v1/api-secret-approvals/{id}",
            post(handle_decide_api_secret_approval),
        )
        .route(
            "/api/v1/api-secret-proposals/{id}/decline",
            post(handle_decline_api_secret_proposal),
        )
        .route(
            "/api/v1/chats/{id}/api-secrets",
            get(handle_list_chat_api_secrets),
        )
        .route(
            "/api/v1/chats/{id}/api-secret-approvals",
            get(handle_list_api_secret_approvals),
        )
        .route(
            "/api/v1/chats/{id}/api-secret-proposals",
            get(handle_list_api_secret_proposals),
        )
        .route(
            "/api/v1/chats/{id}/api-secrets/{secret_id}/disable",
            post(handle_disable_chat_api_secret),
        )
        .route("/api/v1/instance/export", get(handle_export_instance))
        .route(
            "/api/v1/instance/backup-encryption",
            get(handle_get_backup_encryption)
                .put(handle_set_backup_encryption)
                .delete(handle_clear_backup_encryption),
        )
}

// ---------------------------------------------------------------------------
// Shared error & request helpers
// ---------------------------------------------------------------------------

fn invalid(field: &str, msg: impl Into<String>) -> ApiError {
    ApiError::with_field(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::Invalid,
        msg,
        field,
    )
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, msg)
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
}

fn user_secrets_no_key() -> ApiError {
    conflict("set SECRETS_KEY on the server to store secrets")
}

fn backup_secrets_no_key() -> ApiError {
    conflict("Set SECRETS_KEY (openssl rand -base64 32) and restart the API to store secrets")
}

fn secret_scope(id: Uuid) -> String {
    format!("user-secret:{id}")
}

fn secret_box_from_env() -> Result<Option<SecretBox>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw).map_err(|e| ApiError::internal("secrets key", e))
}

fn is_companion_auth(ext: &Extensions) -> bool {
    ext.get::<CompanionAuth>().is_some_and(|c| !c.owner_scope)
}

fn oauth_redirect_uri(state: &AppState) -> String {
    format!(
        "{}{}",
        state.public_url.trim_end_matches('/'),
        OAUTH_CALLBACK_PATH
    )
}

fn parse_uuid_param(raw: &str, field: &str, msg: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| ApiError::with_field(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg, field))
}

async fn read_json_body<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })
}

fn blob_buckets_from_env() -> Vec<String> {
    let raw = std::env::var("BLOB_BUCKETS")
        .unwrap_or_else(|_| vesper_core::config::DEFAULT_BLOB_BUCKETS.to_owned());
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn blob_store_from_env() -> blob::Store {
    let dir = std::env::var("BLOB_DIR").unwrap_or_else(|_| ".vesper-run/blobs".to_owned());
    blob::Store::with_dir(PathBuf::from(dir), blob_buckets_from_env())
}

// ---------------------------------------------------------------------------
// Validation helpers
// ---------------------------------------------------------------------------

fn valid_name(name: &str) -> Result<String, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 60 {
        return Err(invalid("name", "must be 1–60 characters"));
    }
    Ok(trimmed.to_owned())
}

fn handle_for(name: &str) -> Result<String, ApiError> {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let mut h = out.trim_matches('-').to_owned();
    if h.is_empty() {
        return Err(invalid("name", "use at least one letter or digit"));
    }
    if h.as_bytes()[0].is_ascii_digit() {
        h = format!("s-{h}");
    }
    if h.len() > 36 {
        h.truncate(36);
        while h.ends_with('-') {
            h.pop();
        }
    }
    Ok(h)
}

fn is_valid_header_name(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_valid_query_name(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'[' | b']'))
}

fn valid_placement(placement: &str, key: &str) -> Result<String, ApiError> {
    let key = key.trim();
    match placement {
        PLACEMENT_BEARER | PLACEMENT_BASIC => Ok(String::new()),
        PLACEMENT_HEADER => {
            if !is_valid_header_name(key) {
                return Err(invalid(
                    "placement_key",
                    "enter a header name, e.g. X-Api-Key",
                ));
            }
            if RESERVED_HEADERS.contains(&key.to_ascii_lowercase().as_str()) {
                return Err(invalid("placement_key", "that header can't carry a secret"));
            }
            Ok(key.to_owned())
        }
        PLACEMENT_QUERY => {
            if !is_valid_query_name(key) {
                return Err(invalid(
                    "placement_key",
                    "enter a query parameter name, e.g. api_key",
                ));
            }
            Ok(key.to_owned())
        }
        _ => Err(invalid(
            "placement",
            "must be bearer, header, query or basic",
        )),
    }
}

fn valid_policy(field: &str, policy: &str) -> Result<(), ApiError> {
    if matches!(policy, POLICY_ALLOW | POLICY_ASK | POLICY_OFF) {
        Ok(())
    } else {
        Err(invalid(field, "must be allow, ask or off"))
    }
}

fn is_valid_hostname(h: &str) -> bool {
    if h.is_empty() {
        return false;
    }
    for label in h.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return false;
        }
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return false;
        }
        if !(last.is_ascii_lowercase() || last.is_ascii_digit()) {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        {
            return false;
        }
    }
    true
}

fn normalize_host(raw: &str) -> Result<String, ApiError> {
    let lowered = raw.trim().to_lowercase();
    let mut s = lowered.as_str();
    if let Some(i) = s.find("://") {
        s = &s[i + 3..];
    }
    if let Some(i) = s.find(['/', '?', '#']) {
        s = &s[..i];
    }
    if let Some(i) = s.rfind('@') {
        s = &s[i + 1..];
    }
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(i) = rest.find(']') {
            s = &rest[..i];
        }
    } else if s.matches(':').count() == 1
        && let Some(i) = s.rfind(':')
    {
        s = &s[..i];
    }
    let h = s.strip_suffix('.').unwrap_or(s);
    if h.parse::<IpAddr>().is_ok() || is_valid_hostname(h) {
        return Ok(h.to_owned());
    }
    Err(invalid(
        "allowed_hosts",
        "enter hostnames like api.example.com (no wildcards)",
    ))
}

fn valid_hosts(raw: &[String]) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let h = normalize_host(item)?;
        if !out.contains(&h) {
            out.push(h);
        }
    }
    if out.is_empty() {
        return Err(invalid(
            "allowed_hosts",
            "add at least one host the secret may be sent to",
        ));
    }
    if out.len() > MAX_HOSTS {
        return Err(invalid("allowed_hosts", "at most 10 hosts"));
    }
    Ok(out)
}

fn valid_value(placement: &str, value: &str) -> Result<(), ApiError> {
    if value.is_empty() || value.len() > MAX_VALUE_BYTES {
        return Err(invalid("value", "must be 1 B–16 KB of text"));
    }
    if value.contains(['\r', '\n']) && placement != PLACEMENT_QUERY {
        return Err(invalid("value", "can't contain line breaks"));
    }
    if placement == PLACEMENT_BASIC && !value.contains(':') {
        return Err(invalid("value", "for Basic auth, enter username:password"));
    }
    Ok(())
}

fn jwt_expiry(value: &str) -> Option<DateTime<Utc>> {
    let mut parts = value.trim().split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let raw = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let exp = claims.get("exp")?.as_f64()?;
    if !exp.is_finite() || exp <= 0.0 {
        return None;
    }
    DateTime::from_timestamp(exp as i64, 0)
}

fn is_local_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare == "localhost"
        || bare == "host.docker.internal"
        || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn endpoint_url(field: &str, raw: &str) -> Result<String, ApiError> {
    let raw = raw.trim();
    let parsed = url::Url::parse(raw).map_err(|_| invalid(field, "enter a full URL"))?;
    let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err(invalid(field, "enter a full URL"));
    };
    if raw.len() > 2000 {
        return Err(invalid(field, "enter a full URL"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid(field, "the URL can't contain credentials"));
    }
    let scheme = parsed.scheme();
    if scheme != "https" && !(scheme == "http" && is_local_host(&host.to_lowercase())) {
        return Err(invalid(field, "use https (http only works for localhost)"));
    }
    Ok(raw.to_owned())
}

fn normalize_scopes(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        for scope in item.split([',', ' ', '\n', '\t']) {
            if !scope.is_empty() && !out.iter().any(|existing: &String| existing == scope) {
                out.push(scope.to_owned());
            }
        }
    }
    out
}

fn valid_oauth(input: &NewApiSecretOAuthIn) -> Result<OAuthSettings, ApiError> {
    let authorize_url = endpoint_url("oauth.authorize_url", &input.authorize_url)?;
    let token_url = endpoint_url("oauth.token_url", &input.token_url)?;
    let client_id = input.client_id.trim().to_owned();
    if client_id.is_empty() || client_id.len() > 500 {
        return Err(invalid("oauth.client_id", "enter the OAuth client ID"));
    }
    let client_secret = input.client_secret.as_deref().unwrap_or("");
    if client_secret.len() > MAX_VALUE_BYTES {
        return Err(invalid("oauth.client_secret", "is too long"));
    }
    let scopes = normalize_scopes(input.scopes.as_deref().unwrap_or(&[]));
    if scopes.len() > MAX_SCOPES {
        return Err(invalid("oauth.scopes", "at most 30 scopes"));
    }
    let has_client_secret = !client_secret.trim().is_empty();
    Ok(OAuthSettings {
        authorize_url,
        token_url,
        client_id,
        scopes,
        has_client_secret,
        verifier: None,
        redirect: None,
    })
}

fn validate_backup_password(password: &str) -> Result<(), ApiError> {
    let n = password.chars().count();
    if !(MIN_BACKUP_PASSWORD_LEN..=MAX_BACKUP_PASSWORD_LEN).contains(&n) {
        return Err(invalid(
            "password",
            format!("use {MIN_BACKUP_PASSWORD_LEN} to {MAX_BACKUP_PASSWORD_LEN} characters"),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Database row models
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct UserSecretRow {
    id: Uuid,
    workspace_id: Uuid,
    name: String,
    handle: String,
    placement: String,
    placement_key: String,
    allowed_hosts: Vec<String>,
    read_policy: String,
    write_policy: String,
    expires_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    revision: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    kind: String,
    oauth: serde_json::Value,
    signed_in_at: Option<DateTime<Utc>>,
    oauth_error: String,
}

#[derive(sqlx::FromRow)]
struct UserSecretPersonaRow {
    secret_id: Uuid,
    persona_id: Uuid,
}

#[derive(sqlx::FromRow)]
struct UserSecretCallRow {
    id: Uuid,
    chat_id: Option<Uuid>,
    method: String,
    host: String,
    path: String,
    decision: String,
    status: Option<i32>,
    error: String,
    redactions: i32,
    duration_ms: i32,
    created_at: DateTime<Utc>,
    persona_name: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ChatSecretUsageRow {
    id: Uuid,
    name: String,
    handle: String,
    calls: i32,
    last_used_at: DateTime<Utc>,
    methods: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct PendingApprovalRow {
    id: Uuid,
    secret_id: Uuid,
    persona_id: Option<Uuid>,
    method: String,
    url: String,
    headers: serde_json::Value,
    body: String,
    created_at: DateTime<Utc>,
    secret_name: String,
    secret_handle: String,
    secret_placement: String,
    secret_placement_key: String,
}

#[derive(sqlx::FromRow)]
struct ApprovalRow {
    workspace_id: Uuid,
    user_id: Uuid,
    secret_id: Uuid,
    chat_id: Uuid,
    method: String,
}

#[derive(sqlx::FromRow)]
struct ProposalRow {
    id: Uuid,
    proposed_by: Option<Uuid>,
    name: String,
    host: String,
    placement: String,
    placement_key: String,
    reason: String,
    state: String,
    created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct BackupEncryptionRow {
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
    updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Internal OAuth JSON structures (stored in `user_secrets.oauth` / sealed)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct OAuthSettings {
    #[serde(default)]
    authorize_url: String,
    #[serde(default)]
    token_url: String,
    #[serde(default)]
    client_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    has_client_secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    redirect: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Default, Serialize)]
struct OAuthCredential {
    #[serde(skip_serializing_if = "String::is_empty")]
    client_secret: String,
}

fn parse_oauth_settings(val: &serde_json::Value) -> OAuthSettings {
    let mut st: OAuthSettings = serde_json::from_value(val.clone()).unwrap_or_default();
    st.verifier = None;
    st.redirect = None;
    st
}

// ---------------------------------------------------------------------------
// Wire DTOs (matching `api/openapi.yaml`)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ApiSecretOAuthDto {
    authorize_url: String,
    token_url: String,
    client_id: String,
    scopes: Vec<String>,
    has_client_secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_in_at: Option<DateTime<Utc>>,
    error: String,
}

#[derive(Serialize)]
struct ApiSecretDto {
    id: Uuid,
    name: String,
    handle: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    oauth: Option<ApiSecretOAuthDto>,
    placement: String,
    placement_key: String,
    allowed_hosts: Vec<String>,
    read_policy: String,
    write_policy: String,
    persona_ids: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used_at: Option<DateTime<Utc>>,
    revision: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ApiSecretListOut {
    secrets: Vec<ApiSecretDto>,
    key_configured: bool,
    oauth_redirect_uri: String,
}

#[derive(Deserialize)]
struct NewApiSecretOAuthIn {
    #[serde(default)]
    authorize_url: String,
    #[serde(default)]
    token_url: String,
    #[serde(default)]
    client_id: String,
    client_secret: Option<String>,
    scopes: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct NewApiSecretIn {
    #[serde(default)]
    name: String,
    value: Option<String>,
    oauth: Option<NewApiSecretOAuthIn>,
    #[serde(default)]
    placement: String,
    placement_key: Option<String>,
    #[serde(default)]
    allowed_hosts: Vec<String>,
    read_policy: Option<String>,
    write_policy: Option<String>,
    persona_ids: Option<Vec<Uuid>>,
    proposal_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct ApiSecretPatchIn {
    revision: i32,
    name: Option<String>,
    value: Option<String>,
    placement: Option<String>,
    placement_key: Option<String>,
    allowed_hosts: Option<Vec<String>>,
    read_policy: Option<String>,
    write_policy: Option<String>,
    persona_ids: Option<Vec<Uuid>>,
}

#[derive(Serialize)]
struct ApiSecretSignInOut {
    secret: ApiSecretDto,
    authorize_url: String,
}

#[derive(Serialize)]
struct ApiSecretCallDto {
    id: Uuid,
    method: String,
    host: String,
    path: String,
    decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<i32>,
    error: String,
    redactions: i32,
    duration_ms: i32,
    persona_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ApiSecretCallListOut {
    calls: Vec<ApiSecretCallDto>,
}

#[derive(Serialize)]
struct ChatApiSecretDto {
    id: Uuid,
    name: String,
    handle: String,
    calls: i32,
    methods: Vec<String>,
    last_used_at: DateTime<Utc>,
    enabled: bool,
}

#[derive(Serialize)]
struct ChatApiSecretListOut {
    secrets: Vec<ChatApiSecretDto>,
}

#[derive(Serialize, Clone)]
struct PersonaCapabilitiesDto {
    code: bool,
    images: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    personas: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    svg: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connectors: Option<bool>,
}

#[derive(Serialize, Clone)]
struct PersonaSummaryDto {
    id: Uuid,
    name: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_character: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    capabilities: Option<PersonaCapabilitiesDto>,
}

#[derive(Serialize)]
struct ApiSecretApprovalDto {
    id: Uuid,
    secret_id: Uuid,
    secret_name: String,
    secret_handle: String,
    placement: String,
    placement_key: String,
    method: String,
    url: String,
    headers: HashMap<String, String>,
    body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona: Option<PersonaSummaryDto>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ApiSecretApprovalListOut {
    approvals: Vec<ApiSecretApprovalDto>,
}

#[derive(Deserialize)]
struct ApprovalDecisionIn {
    #[serde(default)]
    decision: String,
}

#[derive(Serialize)]
struct ApiSecretProposalDto {
    id: Uuid,
    name: String,
    host: String,
    placement: String,
    placement_key: String,
    reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    proposed_by: Option<PersonaSummaryDto>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ApiSecretProposalListOut {
    proposals: Vec<ApiSecretProposalDto>,
}

#[derive(Serialize)]
struct BackupEncryptionStatusOut {
    enabled: bool,
    key_configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct SetBackupEncryptionIn {
    #[serde(default)]
    password: String,
}

// ---------------------------------------------------------------------------
// Store & DTO conversion helpers
// ---------------------------------------------------------------------------

const USER_SECRET_COLUMNS: &str = "id, workspace_id, name, handle, placement, placement_key, \
     allowed_hosts, read_policy, write_policy, expires_at, last_used_at, revision, created_at, \
     updated_at, kind, oauth, signed_in_at, oauth_error";

fn to_persona_summary(p: &Persona) -> PersonaSummaryDto {
    let avatar_url = p
        .avatar_key
        .as_ref()
        .map(|_| format!("/api/v1/personas/{}/avatar?v={}", p.id, p.revision));
    let has_character = p.character_svg.as_ref().map(|_| true);
    PersonaSummaryDto {
        id: p.id,
        name: p.name.clone(),
        color: p.color.clone(),
        avatar_url,
        has_character,
        capabilities: Some(PersonaCapabilitiesDto {
            code: p.can_code,
            images: p.can_generate_images,
            image_engine: Some(p.image_engine.clone()),
            personas: Some(p.can_create_personas),
            svg: Some(p.can_create_svgs),
            workflows: Some(p.can_create_workflows),
            connectors: Some(p.can_create_connectors),
        }),
    }
}

async fn to_api_secrets<'e>(
    db: impl PgExecutor<'e>,
    rows: &[UserSecretRow],
) -> Result<Vec<ApiSecretDto>, ApiError> {
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let access: Vec<UserSecretPersonaRow> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT secret_id, persona_id FROM user_secret_personas \
             WHERE secret_id = ANY($1::uuid[]) ORDER BY secret_id, persona_id",
        )
        .bind(&ids)
        .fetch_all(db)
        .await
        .map_err(|e| ApiError::internal("list user secret personas", e))?
    };

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let persona_ids: Vec<Uuid> = access
            .iter()
            .filter(|a| a.secret_id == r.id)
            .map(|a| a.persona_id)
            .collect();
        let oauth = if r.kind == KIND_OAUTH {
            let st = parse_oauth_settings(&r.oauth);
            Some(ApiSecretOAuthDto {
                authorize_url: st.authorize_url,
                token_url: st.token_url,
                client_id: st.client_id,
                scopes: st.scopes,
                has_client_secret: st.has_client_secret,
                signed_in_at: r.signed_in_at,
                error: r.oauth_error.clone(),
            })
        } else {
            None
        };
        out.push(ApiSecretDto {
            id: r.id,
            name: r.name.clone(),
            handle: r.handle.clone(),
            kind: r.kind.clone(),
            oauth,
            placement: r.placement.clone(),
            placement_key: r.placement_key.clone(),
            allowed_hosts: r.allowed_hosts.clone(),
            read_policy: r.read_policy.clone(),
            write_policy: r.write_policy.clone(),
            persona_ids,
            expires_at: r.expires_at,
            last_used_at: r.last_used_at,
            revision: r.revision,
            created_at: r.created_at,
            updated_at: r.updated_at,
        });
    }
    Ok(out)
}

async fn to_api_secret<'e>(
    db: impl PgExecutor<'e>,
    row: &UserSecretRow,
) -> Result<ApiSecretDto, ApiError> {
    let mut list = to_api_secrets(db, std::slice::from_ref(row)).await?;
    list.pop()
        .ok_or_else(|| ApiError::internal("to_api_secret", "empty result"))
}

async fn own_api_secret(pool: &PgPool, user: &User, id: Uuid) -> Result<UserSecretRow, ApiError> {
    let sql = format!(
        "SELECT {USER_SECRET_COLUMNS} FROM user_secrets \
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    );
    sqlx::query_as::<_, UserSecretRow>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(user.workspace_id)
        .bind(user.id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal("get user secret", e))?
        .ok_or_else(not_found)
}

async fn own_chat(pool: &PgPool, user: &User, id: Uuid) -> Result<ChatSession, ApiError> {
    let chat = q_chat::get_chat_session(pool, id, user.workspace_id)
        .await
        .map_err(|e| ApiError::internal("get chat session", e))?;
    match chat {
        Some(c) if c.created_by == user.id => Ok(c),
        _ => Err(not_found()),
    }
}

async fn set_secret_personas(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ws: Uuid,
    user_id: Uuid,
    secret_id: Uuid,
    ids: &[Uuid],
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM user_secret_personas WHERE secret_id = $1")
        .bind(secret_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| ApiError::internal("clear user secret personas", e))?;

    for &pid in ids {
        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(pid)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| ApiError::internal("check persona", e))?;
        if exists.is_none() {
            return Err(invalid("persona_ids", "unknown persona"));
        }
        sqlx::query(
            "INSERT INTO user_secret_personas (secret_id, persona_id) VALUES ($1, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(secret_id)
        .bind(pid)
        .execute(&mut **tx)
        .await
        .map_err(|e| ApiError::internal("add user secret persona", e))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// API Secrets handlers
// ---------------------------------------------------------------------------

async fn handle_list_api_secrets(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let sql = format!(
        "SELECT {USER_SECRET_COLUMNS} FROM user_secrets \
         WHERE workspace_id = $1 AND user_id = $2 ORDER BY lower(name), id"
    );
    let rows: Vec<UserSecretRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(u.workspace_id)
        .bind(u.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list user secrets", e))?;

    let secrets = to_api_secrets(&state.pool, &rows).await?;
    let key_configured = secret_box_from_env()?.is_some();
    Ok(json_response(
        StatusCode::OK,
        &ApiSecretListOut {
            secrets,
            key_configured,
            oauth_redirect_uri: oauth_redirect_uri(&state),
        },
    ))
}

async fn handle_create_api_secret(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let input: NewApiSecretIn = read_json_body(body, JSON_BODY_LIMIT).await?;
    let Some(secret_box) = secret_box_from_env()? else {
        return Err(user_secrets_no_key());
    };

    let name = valid_name(&input.name)?;
    let value = input.value.as_deref().unwrap_or("");
    let mut placement = input.placement.clone();

    let oauth_settings = if let Some(oauth_in) = &input.oauth {
        if !value.is_empty() {
            return Err(invalid(
                "value",
                "leave the value out: Vesper gets the token when you sign in",
            ));
        }
        if !placement.is_empty() && placement != PLACEMENT_BEARER {
            return Err(invalid(
                "placement",
                "an OAuth secret is always sent as Authorization: Bearer",
            ));
        }
        placement = PLACEMENT_BEARER.to_owned();
        Some(valid_oauth(oauth_in)?)
    } else {
        None
    };

    let placement_key = valid_placement(&placement, input.placement_key.as_deref().unwrap_or(""))?;
    let allowed_hosts = valid_hosts(&input.allowed_hosts)?;

    let read_policy = input
        .read_policy
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(POLICY_ALLOW);
    let write_policy = input
        .write_policy
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(POLICY_ASK);
    valid_policy("read_policy", read_policy)?;
    valid_policy("write_policy", write_policy)?;

    if oauth_settings.is_none() {
        valid_value(&placement, value)?;
    }

    let base_handle = handle_for(&name)?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin create user secret tx", e))?;

    let mut handle = base_handle.clone();
    let mut suffix: u32 = 2;
    loop {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM user_secrets \
             WHERE workspace_id = $1 AND user_id = $2 AND handle = $3)::bool",
        )
        .bind(u.workspace_id)
        .bind(u.id)
        .bind(&handle)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("check user secret handle", e))?;
        if !taken {
            break;
        }
        if suffix > 50 {
            return Err(invalid(
                "name",
                "you already have many secrets with this name",
            ));
        }
        handle = format!("{base_handle}-{suffix}");
        suffix += 1;
    }

    let proposal: Option<ProposalRow> = if let Some(pid) = input.proposal_id {
        let p: Option<ProposalRow> = sqlx::query_as(
            "SELECT p.id, p.proposed_by, p.name, p.host, p.placement, p.placement_key, \
                    p.reason, p.state, p.created_at \
             FROM user_secret_proposals p JOIN chat_sessions c ON c.id = p.chat_id \
             WHERE p.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
        )
        .bind(pid)
        .bind(u.workspace_id)
        .bind(u.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("get user secret proposal", e))?;
        match p {
            Some(row) if row.state == "pending" => Some(row),
            _ => return Err(invalid("proposal_id", "that request is no longer open")),
        }
    } else {
        None
    };

    let id = Uuid::now_v7();
    let scope = secret_scope(id);
    let (kind, oauth_json, expires_at, sealed) = if let Some(st) = &oauth_settings {
        let oauth_json =
            serde_json::to_value(st).map_err(|e| ApiError::internal("encode oauth settings", e))?;
        let cred = OAuthCredential {
            client_secret: input
                .oauth
                .as_ref()
                .and_then(|o| o.client_secret.as_deref())
                .unwrap_or("")
                .trim()
                .to_owned(),
        };
        let raw_cred = serde_json::to_vec(&cred)
            .map_err(|e| ApiError::internal("encode oauth credential", e))?;
        let sealed = secret_box
            .seal(u.workspace_id, &scope, &raw_cred)
            .map_err(|e| ApiError::internal("seal oauth credential", e))?;
        (KIND_OAUTH, oauth_json, None, sealed)
    } else {
        let sealed = secret_box
            .seal(u.workspace_id, &scope, value.as_bytes())
            .map_err(|e| ApiError::internal("seal user secret", e))?;
        (
            KIND_STATIC,
            serde_json::json!({}),
            jwt_expiry(value),
            sealed,
        )
    };

    let insert_sql = format!(
        "INSERT INTO user_secrets \
         (id, workspace_id, user_id, name, handle, placement, placement_key, allowed_hosts, \
          read_policy, write_policy, nonce, ciphertext, expires_at, kind, oauth) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) \
         RETURNING {USER_SECRET_COLUMNS}"
    );
    let created: UserSecretRow = sqlx::query_as(sqlx::AssertSqlSafe(insert_sql.as_str()))
        .bind(id)
        .bind(u.workspace_id)
        .bind(u.id)
        .bind(&name)
        .bind(&handle)
        .bind(&placement)
        .bind(&placement_key)
        .bind(&allowed_hosts)
        .bind(read_policy)
        .bind(write_policy)
        .bind(&sealed.nonce)
        .bind(&sealed.ciphertext)
        .bind(expires_at)
        .bind(kind)
        .bind(&oauth_json)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("create user secret", e))?;

    if let Some(p) = &proposal {
        sqlx::query(
            "UPDATE user_secret_proposals SET state = 'approved', secret_id = $2, decided_at = now() \
             WHERE id = $1 AND state = 'pending'",
        )
        .bind(p.id)
        .bind(created.id)
        .execute(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("finish user secret proposal", e))?;

        if let Some(proposed_by) = p.proposed_by {
            sqlx::query(
                "INSERT INTO user_secret_personas (secret_id, persona_id) VALUES ($1, $2) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(created.id)
            .bind(proposed_by)
            .execute(&mut *tx)
            .await
            .map_err(|e| ApiError::internal("grant proposal persona", e))?;
        }
    }

    if let Some(mut ids) = input.persona_ids {
        if input.proposal_id.is_some() {
            let granted: Vec<Uuid> = sqlx::query_scalar(
                "SELECT persona_id FROM user_secret_personas WHERE secret_id = $1",
            )
            .bind(created.id)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| ApiError::internal("list granted personas", e))?;
            for gid in granted {
                if !ids.contains(&gid) {
                    ids.push(gid);
                }
            }
        }
        set_secret_personas(&mut tx, u.workspace_id, u.id, created.id, &ids).await?;
    }

    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit create user secret", e))?;

    let dto = to_api_secret(&state.pool, &created).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn handle_update_api_secret(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid_param(&raw_id, "id", "invalid secret id")?;
    let input: ApiSecretPatchIn = read_json_body(body, JSON_BODY_LIMIT).await?;

    let cur = own_api_secret(&state.pool, u, id).await?;

    if cur.kind == KIND_OAUTH {
        if input.value.is_some() {
            return Err(invalid(
                "value",
                "an OAuth secret's token comes from signing in; sign in again instead",
            ));
        }
        if input
            .placement
            .as_deref()
            .is_some_and(|p| p != PLACEMENT_BEARER)
        {
            return Err(invalid(
                "placement",
                "an OAuth secret is always sent as Authorization: Bearer",
            ));
        }
    }

    let name = match &input.name {
        Some(n) => valid_name(n)?,
        None => cur.name.clone(),
    };

    let mut placement = cur.placement.clone();
    let mut placement_key = cur.placement_key.clone();
    if input.placement.is_some() || input.placement_key.is_some() {
        if let Some(p) = &input.placement {
            placement = p.clone();
        }
        if placement != cur.placement && input.value.is_none() {
            return Err(invalid(
                "value",
                "enter the value again when changing how it's sent",
            ));
        }
        placement_key = valid_placement(&placement, input.placement_key.as_deref().unwrap_or(""))?;
    }

    let allowed_hosts = match &input.allowed_hosts {
        Some(h) => valid_hosts(h)?,
        None => cur.allowed_hosts.clone(),
    };
    let read_policy = input
        .read_policy
        .clone()
        .unwrap_or_else(|| cur.read_policy.clone());
    let write_policy = input
        .write_policy
        .clone()
        .unwrap_or_else(|| cur.write_policy.clone());
    valid_policy("read_policy", &read_policy)?;
    valid_policy("write_policy", &write_policy)?;

    // Validate new value and SECRETS_KEY before starting the transaction if updating value.
    let new_sealed = if let Some(val) = &input.value {
        let Some(secret_box) = secret_box_from_env()? else {
            return Err(user_secrets_no_key());
        };
        valid_value(&placement, val)?;
        let sealed = secret_box
            .seal(cur.workspace_id, &secret_scope(cur.id), val.as_bytes())
            .map_err(|e| ApiError::internal("seal updated user secret", e))?;
        Some((sealed, jwt_expiry(val)))
    } else {
        None
    };

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin update user secret tx", e))?;

    let update_sql = format!(
        "UPDATE user_secrets \
         SET name = $4, placement = $5, placement_key = $6, allowed_hosts = $7, \
             read_policy = $8, write_policy = $9, revision = revision + 1, updated_at = now() \
         WHERE id = $1 AND workspace_id = $2 AND revision = $3 \
         RETURNING {USER_SECRET_COLUMNS}"
    );
    let mut updated = sqlx::query_as::<_, UserSecretRow>(sqlx::AssertSqlSafe(update_sql.as_str()))
        .bind(cur.id)
        .bind(u.workspace_id)
        .bind(input.revision)
        .bind(&name)
        .bind(&placement)
        .bind(&placement_key)
        .bind(&allowed_hosts)
        .bind(&read_policy)
        .bind(&write_policy)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("update user secret", e))?
        .ok_or_else(|| conflict("the secret changed; reload and try again"))?;

    if let Some((sealed, expires_at)) = new_sealed {
        let set_val_sql = format!(
            "UPDATE user_secrets \
             SET nonce = $2, ciphertext = $3, expires_at = $4, revision = revision + 1, updated_at = now() \
             WHERE id = $1 RETURNING {USER_SECRET_COLUMNS}"
        );
        updated = sqlx::query_as::<_, UserSecretRow>(sqlx::AssertSqlSafe(set_val_sql.as_str()))
            .bind(updated.id)
            .bind(&sealed.nonce)
            .bind(&sealed.ciphertext)
            .bind(expires_at)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| ApiError::internal("set user secret value", e))?;
    }

    if let Some(ids) = &input.persona_ids {
        set_secret_personas(&mut tx, u.workspace_id, u.id, cur.id, ids).await?;
    }

    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit update user secret", e))?;

    let dto = to_api_secret(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn handle_delete_api_secret(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid_param(&raw_id, "id", "invalid secret id")?;
    let res = sqlx::query(
        "DELETE FROM user_secrets WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(id)
    .bind(u.workspace_id)
    .bind(u.id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("delete user secret", e))?;
    if res.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_list_api_secret_calls(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid_param(&raw_id, "id", "invalid secret id")?;
    let sec = own_api_secret(&state.pool, u, id).await?;

    let rows: Vec<UserSecretCallRow> = sqlx::query_as(
        "SELECT c.id, c.chat_id, c.method, c.host, c.path, c.decision, c.status, c.error, \
                c.redactions, c.duration_ms, c.created_at, p.name AS persona_name \
         FROM user_secret_calls c LEFT JOIN personas p ON p.id = c.persona_id \
         WHERE c.secret_id = $1 ORDER BY c.created_at DESC, c.id DESC LIMIT 200",
    )
    .bind(sec.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list user secret calls", e))?;

    let calls = rows
        .into_iter()
        .map(|r| ApiSecretCallDto {
            id: r.id,
            method: r.method,
            host: r.host,
            path: r.path,
            decision: r.decision,
            status: r.status,
            error: r.error,
            redactions: r.redactions,
            duration_ms: r.duration_ms,
            persona_name: r.persona_name.unwrap_or_default(),
            chat_id: r.chat_id,
            created_at: r.created_at,
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &ApiSecretCallListOut { calls },
    ))
}

async fn handle_sign_in_api_secret(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid_param(&raw_id, "id", "invalid secret id")?;
    let sec = own_api_secret(&state.pool, u, id).await?;

    if sec.kind != KIND_OAUTH {
        return Err(conflict("this secret doesn't use OAuth sign-in"));
    }

    let redirect = oauth_redirect_uri(&state);
    let verifier = random_secret().map_err(|e| ApiError::internal("oauth verifier", e))?;
    let oauth_state = random_secret().map_err(|e| ApiError::internal("oauth state", e))?;

    let mut st = parse_oauth_settings(&sec.oauth);
    st.verifier = Some(verifier.clone());
    st.redirect = Some(redirect.clone());
    let oauth_json =
        serde_json::to_value(&st).map_err(|e| ApiError::internal("encode oauth settings", e))?;

    sqlx::query(
        "UPDATE user_secrets SET oauth = $2, oauth_state = $3, updated_at = now() WHERE id = $1",
    )
    .bind(sec.id)
    .bind(&oauth_json)
    .bind(&oauth_state)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("begin user secret oauth", e))?;

    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let authorize_url = {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("access_type", "offline")
            .append_pair("client_id", &st.client_id)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "consent")
            .append_pair("redirect_uri", &redirect)
            .append_pair("response_type", "code")
            .append_pair("state", &oauth_state);
        if !st.scopes.is_empty() {
            ser.append_pair("scope", &st.scopes.join(" "));
        }
        let sep = if st.authorize_url.contains('?') {
            "&"
        } else {
            "?"
        };
        format!("{}{sep}{}", st.authorize_url, ser.finish())
    };

    let secret = to_api_secret(&state.pool, &sec).await?;
    Ok(json_response(
        StatusCode::OK,
        &ApiSecretSignInOut {
            secret,
            authorize_url,
        },
    ))
}

async fn handle_list_chat_api_secrets(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid_param(&raw_id, "id", "invalid chat id")?;
    let chat = own_chat(&state.pool, u, id).await?;

    let rows: Vec<ChatSecretUsageRow> = sqlx::query_as(
        "SELECT s.id, s.name, s.handle, count(*)::int AS calls, \
                max(c.created_at)::timestamptz AS last_used_at, \
                array_agg(DISTINCT c.method ORDER BY c.method)::text[] AS methods \
         FROM user_secret_calls c JOIN user_secrets s ON s.id = c.secret_id \
         WHERE c.chat_id = $1 AND s.workspace_id = $2 AND s.user_id = $3 \
         GROUP BY s.id, s.name, s.handle ORDER BY max(c.created_at) DESC",
    )
    .bind(chat.id)
    .bind(u.workspace_id)
    .bind(u.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("chat secret usage", e))?;

    let secrets = rows
        .into_iter()
        .map(|r| {
            let enabled = chat
                .secret_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(&r.id));
            ChatApiSecretDto {
                id: r.id,
                name: r.name,
                handle: r.handle,
                calls: r.calls,
                methods: r.methods,
                last_used_at: r.last_used_at,
                enabled,
            }
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &ChatApiSecretListOut { secrets },
    ))
}

async fn handle_disable_chat_api_secret(
    State(state): State<AppState>,
    Path((raw_chat_id, raw_secret_id)): Path<(String, String)>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&raw_chat_id, "id", "invalid chat id")?;
    let secret_id = parse_uuid_param(&raw_secret_id, "secret_id", "invalid secret id")?;

    let chat = own_chat(&state.pool, u, chat_id).await?;
    let _ = own_api_secret(&state.pool, u, secret_id).await?;

    let mut allowed = match chat.secret_ids.clone() {
        Some(ids) => ids,
        None => {
            if let Some(speaker) = chat_speaker_id(&chat) {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT s.id FROM user_secrets s \
                     JOIN user_secret_personas sp ON sp.secret_id = s.id \
                     WHERE s.workspace_id = $1 AND s.user_id = $2 AND sp.persona_id = $3 \
                     ORDER BY s.handle",
                )
                .bind(u.workspace_id)
                .bind(u.id)
                .bind(speaker)
                .fetch_all(&state.pool)
                .await
                .map_err(|e| ApiError::internal("user secrets for persona", e))?
            } else {
                Vec::new()
            }
        }
    };
    allowed.retain(|&id| id != secret_id);

    sqlx::query("UPDATE chat_sessions SET secret_ids = $2::uuid[] WHERE id = $1")
        .bind(chat.id)
        .bind(&allowed)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("set chat secrets", e))?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_list_api_secret_approvals(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&raw_id, "id", "invalid chat id")?;
    let _ = own_chat(&state.pool, u, chat_id).await?;

    let rows: Vec<PendingApprovalRow> = sqlx::query_as(
        "SELECT a.id, a.secret_id, a.persona_id, a.method, a.url, a.headers, a.body, \
                a.created_at, s.name AS secret_name, s.handle AS secret_handle, \
                s.placement AS secret_placement, s.placement_key AS secret_placement_key \
         FROM user_secret_approvals a JOIN user_secrets s ON s.id = a.secret_id \
         WHERE a.chat_id = $1 AND a.state = 'pending' ORDER BY a.created_at",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("pending user secret approvals", e))?;

    let mut approvals = Vec::with_capacity(rows.len());
    for r in rows {
        let headers: HashMap<String, String> =
            serde_json::from_value(r.headers).unwrap_or_default();
        let persona = if let Some(pid) = r.persona_id {
            get_persona(&state.pool, pid, u.workspace_id, u.id)
                .await
                .ok()
                .flatten()
                .map(|p| to_persona_summary(&p))
        } else {
            None
        };
        approvals.push(ApiSecretApprovalDto {
            id: r.id,
            secret_id: r.secret_id,
            secret_name: r.secret_name,
            secret_handle: r.secret_handle,
            placement: r.secret_placement,
            placement_key: r.secret_placement_key,
            method: r.method,
            url: r.url,
            headers,
            body: r.body,
            persona,
            created_at: r.created_at,
        });
    }

    Ok(json_response(
        StatusCode::OK,
        &ApiSecretApprovalListOut { approvals },
    ))
}

async fn handle_decide_api_secret_approval(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid_param(&raw_id, "id", "invalid approval id")?;
    let input: ApprovalDecisionIn = read_json_body(body, JSON_BODY_LIMIT).await?;
    let decision = input.decision.as_str();

    if decision == "always" {
        let existing: Option<ApprovalRow> = sqlx::query_as(
            "SELECT workspace_id, user_id, secret_id, chat_id, method \
             FROM user_secret_approvals WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("get user secret approval", e))?;
        let Some(a) = existing.filter(|a| a.workspace_id == u.workspace_id && a.user_id == u.id)
        else {
            return Err(not_found());
        };
        if a.method != "GET" && a.method != "HEAD" {
            return Err(invalid(
                "decision",
                "only reads can be always allowed from here; set writes to Allow in the secret's settings",
            ));
        }
    }

    let next_state = if decision == "deny" {
        "denied"
    } else {
        "allowed"
    };
    let decided: Option<ApprovalRow> = sqlx::query_as(
        "UPDATE user_secret_approvals SET state = $2, decided_at = now() \
         WHERE id = $1 AND workspace_id = $3 AND user_id = $4 AND state = 'pending' \
         RETURNING workspace_id, user_id, secret_id, chat_id, method",
    )
    .bind(id)
    .bind(next_state)
    .bind(u.workspace_id)
    .bind(u.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("decide user secret approval", e))?;

    let Some(a) = decided else {
        return Err(conflict("this request is no longer waiting"));
    };

    if decision == "always" {
        sqlx::query(
            "UPDATE user_secrets \
             SET read_policy = $2, revision = revision + 1, updated_at = now() \
             WHERE id = $1",
        )
        .bind(a.secret_id)
        .bind(POLICY_ALLOW)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("set user secret read policy", e))?;
    }

    if !a.chat_id.is_nil()
        && let Ok(mut conn) = state.pool.acquire().await
        && let Err(err) = sync_coordinator_child_state(&mut conn, a.chat_id).await
    {
        tracing::warn!(
            chat = %a.chat_id,
            err = %err,
            "sync coordinator child state after secret approval"
        );
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_list_api_secret_proposals(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&raw_id, "id", "invalid chat id")?;
    let _ = own_chat(&state.pool, u, chat_id).await?;

    let rows: Vec<ProposalRow> = sqlx::query_as(
        "SELECT id, proposed_by, name, host, placement, placement_key, reason, state, created_at \
         FROM user_secret_proposals \
         WHERE chat_id = $1 AND state = 'pending' ORDER BY created_at, id",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list user secret proposals", e))?;

    let mut proposals = Vec::with_capacity(rows.len());
    for r in rows {
        let proposed_by = if let Some(pid) = r.proposed_by {
            get_persona(&state.pool, pid, u.workspace_id, u.id)
                .await
                .ok()
                .flatten()
                .map(|p| to_persona_summary(&p))
        } else {
            None
        };
        proposals.push(ApiSecretProposalDto {
            id: r.id,
            name: r.name,
            host: r.host,
            placement: r.placement,
            placement_key: r.placement_key,
            reason: r.reason,
            proposed_by,
            created_at: r.created_at,
        });
    }

    Ok(json_response(
        StatusCode::OK,
        &ApiSecretProposalListOut { proposals },
    ))
}

async fn handle_decline_api_secret_proposal(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid_param(&raw_id, "id", "invalid proposal id")?;

    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM user_secret_proposals p JOIN chat_sessions c ON c.id = p.chat_id \
         WHERE p.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
    )
    .bind(id)
    .bind(u.workspace_id)
    .bind(u.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get user secret proposal", e))?;

    if exists.is_none() {
        return Err(not_found());
    }

    sqlx::query(
        "UPDATE user_secret_proposals SET state = 'declined', decided_at = now() \
         WHERE id = $1 AND state = 'pending'",
    )
    .bind(id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("decline user secret proposal", e))?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Instance Export & Backup Encryption handlers
// ---------------------------------------------------------------------------

async fn handle_get_backup_encryption(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let key_configured = secret_box_from_env()?.is_some();

    let row: Option<BackupEncryptionRow> = sqlx::query_as(
        "SELECT nonce, ciphertext, updated_at FROM backup_encryption WHERE workspace_id = $1",
    )
    .bind(u.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get backup encryption", e))?;

    let out = match row {
        None => BackupEncryptionStatusOut {
            enabled: false,
            key_configured,
            updated_at: None,
        },
        Some(r) => BackupEncryptionStatusOut {
            enabled: true,
            key_configured,
            updated_at: Some(r.updated_at),
        },
    };
    Ok(json_response(StatusCode::OK, &out))
}

async fn handle_set_backup_encryption(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let Some(secret_box) = secret_box_from_env()? else {
        return Err(backup_secrets_no_key());
    };
    let input: SetBackupEncryptionIn = read_json_body(body, JSON_BODY_LIMIT).await?;
    validate_backup_password(&input.password)?;

    let sealed = secret_box
        .seal(
            u.workspace_id,
            BACKUP_PASSWORD_SCOPE,
            input.password.as_bytes(),
        )
        .map_err(|e| ApiError::internal("seal backup encryption password", e))?;

    let updated_at: DateTime<Utc> = sqlx::query_scalar(
        "INSERT INTO backup_encryption (workspace_id, nonce, ciphertext) \
         VALUES ($1, $2, $3) \
         ON CONFLICT (workspace_id) DO UPDATE \
         SET nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext, updated_at = now() \
         RETURNING updated_at",
    )
    .bind(u.workspace_id)
    .bind(&sealed.nonce)
    .bind(&sealed.ciphertext)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("upsert backup encryption", e))?;

    Ok(json_response(
        StatusCode::OK,
        &BackupEncryptionStatusOut {
            enabled: true,
            key_configured: true,
            updated_at: Some(updated_at),
        },
    ))
}

async fn handle_clear_backup_encryption(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    sqlx::query("DELETE FROM backup_encryption WHERE workspace_id = $1")
        .bind(u.workspace_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete backup encryption", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// Zip and encryption use synchronous Write. Bound backpressure to four
// chunks and keep compression and password derivation off the async workers.
struct ExportSink(flume::Sender<Vec<u8>>);

impl std::io::Write for ExportSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let len = bytes.len().min(64 * 1024);
        self.0
            .send_timeout(bytes[..len].to_vec(), std::time::Duration::from_secs(60))
            .map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(len)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn export_body(exporter: Exporter, password: String) -> Body {
    use std::io::Write;
    let (tx, rx) = flume::bounded(4);
    let runtime = tokio::runtime::Handle::current();
    let worker = tokio::task::spawn_blocking(move || {
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, ExportSink(tx));
        runtime.block_on(exporter.export_with_password(&mut writer, &password))?;
        writer.flush()?;
        Ok::<_, vesper_dev::transfer::TransferError>(())
    });
    // Verify worker completion even if it produced a partial ZIP before
    // failing. Never signal a successful EOF or expose internal DB errors.
    Body::from_stream(futures_util::stream::try_unfold(
        (rx, worker),
        |(rx, worker)| async move {
            if let Ok(chunk) = rx.recv_async().await {
                return Ok(Some((chunk, (rx, worker))));
            }
            match worker.await {
                Ok(Ok(())) => Ok(None),
                _ => Err(std::io::Error::other("instance export interrupted")),
            }
        },
    ))
}

async fn handle_export_instance(State(state): State<AppState>, ext: Extensions) -> Handled {
    if is_companion_auth(&ext) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to export instance backups",
        ));
    }
    let u = acting_user(&ext)?;

    let row: Option<BackupEncryptionRow> = sqlx::query_as(
        "SELECT nonce, ciphertext, updated_at FROM backup_encryption WHERE workspace_id = $1",
    )
    .bind(u.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get backup encryption", e))?;

    let password = if let Some(r) = row {
        let Some(secret_box) = secret_box_from_env()? else {
            return Err(conflict(
                "backup encryption is enabled, but SECRETS_KEY isn't configured",
            ));
        };
        let pt = secret_box
            .open(u.workspace_id, BACKUP_PASSWORD_SCOPE, &r.nonce, &r.ciphertext)
            .map_err(|_| {
                conflict(
                    "stored backup encryption password couldn't be decrypted; check SECRETS_KEY or reset the backup password",
                )
            })?;
        String::from_utf8(pt).map_err(|_| {
            conflict(
                "stored backup encryption password couldn't be decrypted; check SECRETS_KEY or reset the backup password",
            )
        })?
    } else {
        String::new()
    };

    let exporter = Exporter {
        pool: state.pool.clone(),
        blobs: blob_store_from_env(),
        app_version: state.version.to_string(),
        secrets_key: std::env::var("SECRETS_KEY").unwrap_or_default(),
        known_buckets: blob_buckets_from_env(),
    };

    let date = Utc::now().format("%Y-%m-%d");
    let encrypted = !password.is_empty();
    let filename = if encrypted {
        format!("vesper-export-{date}{ENCRYPTED_EXTENSION}")
    } else {
        format!("vesper-export-{date}.zip")
    };
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
        .map_err(|e| ApiError::internal("export content-disposition", e))?;
    let content_type = if encrypted {
        HeaderValue::from_static("application/octet-stream")
    } else {
        HeaderValue::from_static("application/zip")
    };

    let mut resp = Response::new(export_body(exporter, password));
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if encrypted {
        headers.insert(
            HeaderName::from_static("x-vesper-backup-encrypted"),
            HeaderValue::from_static("true"),
        );
    }
    Ok(resp)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[allow(clippy::unwrap_used, clippy::panic)]
    async fn export_body_streams_an_importable_multi_chunk_archive() {
        use std::io::{Cursor, Read};
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let dir = tempfile::tempdir().unwrap();
        let blobs = blob::Store::with_dir(dir.path(), vec!["uploads".into()]);
        blobs.ensure_buckets().await.unwrap();
        let bytes = vec![42u8; 512 * 1024];
        blobs
            .put(
                "uploads",
                "large",
                Cursor::new(&bytes),
                bytes.len() as u64,
                "application/octet-stream",
            )
            .await
            .unwrap();
        let body = export_body(
            Exporter {
                pool: db.pool.clone(),
                blobs,
                app_version: String::new(),
                secrets_key: String::new(),
                known_buckets: vec![],
            },
            String::new(),
        );
        let archive = to_bytes(body, 4 * 1024 * 1024).await.unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
        let mut restored = Vec::new();
        zip.by_name("blobs/0000000")
            .unwrap()
            .read_to_end(&mut restored)
            .unwrap();
        assert_eq!(restored, bytes);
        db.close().await;
    }

    #[tokio::test]
    #[allow(clippy::unwrap_used)]
    async fn export_stops_on_disconnect_and_propagates_producer_failure() {
        use std::io::Write;
        let (tx, rx) = flume::bounded(1);
        let task =
            tokio::task::spawn_blocking(move || ExportSink(tx).write_all(&vec![42; 256 * 1024]));
        assert_eq!(rx.recv_async().await.unwrap().len(), 64 * 1024);
        drop(rx);
        assert_eq!(
            task.await.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );

        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .unwrap();
        pool.close().await;
        let failed = export_body(
            Exporter {
                pool,
                blobs: blob::Store::with_dir(std::env::temp_dir(), vec![]),
                app_version: String::new(),
                secrets_key: String::new(),
                known_buckets: vec![],
            },
            String::new(),
        );
        assert!(to_bytes(failed, usize::MAX).await.is_err());
    }

    #[test]
    fn openapi_routes_cover_all_16_endpoints() {
        let expected: &[(&str, &str)] = &[
            ("GET", "/api-secrets"),
            ("POST", "/api-secrets"),
            ("PATCH", "/api-secrets/{id}"),
            ("DELETE", "/api-secrets/{id}"),
            ("GET", "/api-secrets/{id}/calls"),
            ("POST", "/api-secrets/{id}/sign-in"),
            ("POST", "/api-secret-approvals/{id}"),
            ("POST", "/api-secret-proposals/{id}/decline"),
            ("GET", "/chats/{id}/api-secrets"),
            ("GET", "/chats/{id}/api-secret-approvals"),
            ("GET", "/chats/{id}/api-secret-proposals"),
            ("POST", "/chats/{id}/api-secrets/{secret_id}/disable"),
            ("GET", "/instance/export"),
            ("GET", "/instance/backup-encryption"),
            ("PUT", "/instance/backup-encryption"),
            ("DELETE", "/instance/backup-encryption"),
        ];
        assert_eq!(OPENAPI_ROUTES.len(), 16);
        assert_eq!(OPENAPI_ROUTES, expected);
    }

    #[test]
    fn handle_for_normalizes_and_prefixes_digits() {
        assert_eq!(handle_for("Stripe API Key").unwrap(), "stripe-api-key");
        assert_eq!(handle_for("123 Service").unwrap(), "s-123-service");
        assert!(handle_for("!!!").is_err());
        let long = "a".repeat(50);
        assert_eq!(handle_for(&long).unwrap().len(), 36);
    }

    #[test]
    fn placement_validation_rules() {
        assert_eq!(valid_placement("bearer", "ignored").unwrap(), "");
        assert_eq!(valid_placement("basic", "ignored").unwrap(), "");
        assert_eq!(valid_placement("header", "X-Api-Key").unwrap(), "X-Api-Key");
        assert!(valid_placement("header", "Host").is_err());
        assert!(valid_placement("header", "bad header").is_err());
        assert_eq!(valid_placement("query", "api_key").unwrap(), "api_key");
        assert!(valid_placement("query", "").is_err());
        assert!(valid_placement("cookie", "sid").is_err());
    }

    #[test]
    fn host_normalization_and_validation() {
        assert_eq!(
            normalize_host("https://API.Example.com:8443/v1?x=1").unwrap(),
            "api.example.com"
        );
        assert_eq!(normalize_host("127.0.0.1:8080").unwrap(), "127.0.0.1");
        assert_eq!(normalize_host("[::1]:8080").unwrap(), "::1");
        assert!(normalize_host("*.example.com").is_err());
        assert!(valid_hosts(&[]).is_err());
        let dedup = valid_hosts(&[
            "api.example.com".to_owned(),
            "HTTPS://API.EXAMPLE.COM/path".to_owned(),
        ])
        .unwrap();
        assert_eq!(dedup, vec!["api.example.com"]);
    }

    #[test]
    fn oauth_endpoint_and_scope_validation() {
        assert_eq!(
            endpoint_url("oauth.authorize_url", "https://auth.example.com/authorize").unwrap(),
            "https://auth.example.com/authorize"
        );
        assert_eq!(
            endpoint_url("oauth.token_url", "http://localhost:9000/token").unwrap(),
            "http://localhost:9000/token"
        );
        assert!(endpoint_url("oauth.token_url", "http://example.com/token").is_err());
        assert!(endpoint_url("oauth.token_url", "https://u:p@example.com/token").is_err());
        assert_eq!(
            normalize_scopes(&["read,write read".to_owned(), "admin".to_owned()]),
            vec!["read", "write", "admin"]
        );
    }

    #[test]
    fn value_and_jwt_expiry_validation() {
        assert!(valid_value("bearer", "tok_123").is_ok());
        assert!(valid_value("bearer", "").is_err());
        assert!(valid_value("bearer", "line1\nline2").is_err());
        assert!(valid_value("query", "line1\nline2").is_ok());
        assert!(valid_value("basic", "useronly").is_err());
        assert!(valid_value("basic", "user:pass").is_ok());

        let payload = URL_SAFE_NO_PAD.encode(r#"{"exp":1893456000}"#);
        let jwt = format!("eyJhbGciOiJub25lIn0.{payload}.sig");
        let exp = jwt_expiry(&jwt).unwrap();
        assert_eq!(exp.timestamp(), 1893456000);
        assert!(jwt_expiry("not-a-jwt").is_none());
    }

    #[test]
    fn backup_password_length_bounds() {
        assert!(validate_backup_password("short").is_err());
        assert!(validate_backup_password("12345678").is_ok());
        assert!(validate_backup_password(&"a".repeat(256)).is_ok());
        assert!(validate_backup_password(&"a".repeat(257)).is_err());
    }
}
