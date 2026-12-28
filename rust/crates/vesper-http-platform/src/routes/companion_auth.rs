//! Companion pairing/devices/APNs, CLI auth, profile, sign-ins, onboarding, and bootstrap routes.

use std::io::Cursor;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;
use vesper_core::auth::{UserEmails, normalize_emails, random_secret};
use vesper_core::blob::BlobError;
use vesper_core::secrets::SecretBox;
use vesper_db::identity::{self, User};
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};
use vesper_proto::error::ErrorCode;
use vesper_realtime::companion::{
    BONJOUR_SERVICE_TYPE, CompanionDevice, CompanionError, PairingPayload, discover_network,
    encode_pairing_uri, is_owner_device_platform, mint_device_token, new_pairing_code,
    redeem_pairing_code,
};
use vesper_realtime::push::{
    Alert, ApnsClient, CATEGORY_INFO, DEFAULT_BUNDLE_ID, DeviceTarget, ENV_PRODUCTION, PushError,
    parse_p8_private_key, validate_device_token, validate_environment,
};
use vesper_runner::chatmodels::{
    Catalog, Harness, claude_plan_login, key_secret, parse_antigravity_auth, parse_codex_auth,
};
use vesper_runner::runs::chat_compact::effective_workspace_auto_rollover;
use vesper_runner::runs::inbox::inbox_needs_you;

use crate::cli_auth::{CliAuthSession, CliAuthStatus};
use crate::error::{ApiError, json_response, text_error};
use crate::middleware::{CompanionAuth, cross_origin_refused, cross_origin_write};
use crate::session::{session_token, valid_session};
use crate::signin::SIGN_IN_MESSAGE;

mod passkey_page;
#[cfg(test)]
mod tests;
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/me"),
    ("PATCH", "/me"),
    ("PUT", "/me/avatar"),
    ("DELETE", "/me/avatar"),
    ("POST", "/me/onboarding/complete"),
    ("POST", "/harness/{harness}/verify"),
    ("GET", "/users/{userId}/avatar"),
    ("GET", "/bootstrap"),
    ("GET", "/inbox"),
    ("POST", "/inbox/read"),
    ("POST", "/inbox/unread"),
    ("POST", "/inbox/read-all"),
    ("POST", "/inbox/unread-all"),
    ("POST", "/sign-ins"),
    ("GET", "/sign-ins/{id}"),
    ("DELETE", "/sign-ins/{id}"),
    ("POST", "/sign-ins/{id}/code"),
];

const CLI_AUTH_START_PATH: &str = "/api/v1/cli-auth/start";
const CLI_AUTH_POLL_PATH: &str = "/api/v1/cli-auth/poll/{id}";
const CLI_AUTH_VERIFY_PREFIX: &str = "/auth/cli/";
const CLI_AUTH_POLL_TOKEN_HEADER: &str = "X-Vesper-Poll-Token";
const CLI_AUTH_SESSION_TTL_SECS: i64 = 5 * 60;
const CLI_AUTH_MAX_PENDING: usize = 64;
/// Where the approved page sends a phone's in-app sign-in sheet; the iOS app
/// listens for this scheme to close the sheet.
const MOBILE_SIGN_IN_RETURN_URL: &str = "vesper://companion/signed-in";

/// Phones sign in through the same browser approval as the CLI, but get a
/// companion-scoped token like a QR pairing does.
fn is_mobile_sign_in_platform(platform: &str) -> bool {
    matches!(platform, "ios" | "ipados")
}

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_PROFILE_FIELD: usize = 80;
const MAX_AVATAR_BYTES: usize = 1 << 20; // 1 MB
const MAX_AVATAR_SIDE: u32 = 2048;
const SIGN_IN_TTL_SECS: i64 = 15 * 60;
const APNS_SECRET_SCOPE: &str = "apns_p8";

const USER_COLUMNS: &str = "id, workspace_id, name, email, initials, role_title, avatar_color, password_hash, \
     created_at, updated_at, avatar_key, avatar_content_type, extra_emails, login, password_set_at, \
     claimed_at, onboarded_at";

type Handled = Result<Response, ApiError>;

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        // CLI auth
        .route(CLI_AUTH_START_PATH, post(handle_cli_auth_start))
        .route(CLI_AUTH_POLL_PATH, get(handle_cli_auth_poll))
        .route("/auth/cli/{code}", get(handle_cli_auth_verify_page))
        .route("/auth/cli/{code}/approve", post(handle_cli_auth_approve))
        .route("/auth/cli/{code}/deny", post(handle_cli_auth_deny))
        // Companion pairing / devices / push / live activities / APNs
        .route("/api/v1/companion/status", get(handle_companion_status))
        .route(
            "/api/v1/companion/pairing-code",
            post(handle_companion_pairing_code),
        )
        .route(
            "/api/v1/companion/devices",
            get(handle_companion_list_devices),
        )
        .route(
            "/api/v1/companion/devices/{id}",
            delete(handle_companion_revoke_device),
        )
        .route("/api/v1/companion/pair", post(handle_companion_pair))
        .route(
            "/api/v1/companion/push-token",
            put(handle_companion_register_push_token).delete(handle_companion_clear_push_token),
        )
        .route(
            "/api/v1/companion/live-activity-start-token",
            put(handle_companion_register_live_activity_start_token)
                .delete(handle_companion_clear_live_activity_start_token),
        )
        .route(
            "/api/v1/companion/live-activities/{run_id}/token",
            put(handle_companion_register_live_activity_token)
                .delete(handle_companion_clear_live_activity_token),
        )
        .route(
            "/api/v1/companion/apns",
            get(handle_companion_get_apns)
                .put(handle_companion_save_apns)
                .delete(handle_companion_delete_apns),
        )
        .route(
            "/api/v1/companion/apns/test",
            post(handle_companion_test_apns),
        )
        // Profile
        .route(
            "/api/v1/me",
            get(handle_get_profile).patch(handle_update_profile),
        )
        .route(
            "/api/v1/me/avatar",
            put(handle_upload_profile_avatar).delete(handle_delete_profile_avatar),
        )
        .route("/api/v1/users/{userId}/avatar", get(handle_get_user_avatar))
        // Onboarding & harness verification
        .route(
            "/api/v1/me/onboarding/complete",
            post(handle_complete_onboarding),
        )
        .route(
            "/api/v1/harness/{harness}/verify",
            post(handle_verify_harness),
        )
        // Bootstrap & Inbox
        .route("/api/v1/bootstrap", get(handle_get_bootstrap))
        .route("/api/v1/inbox", get(handle_list_inbox))
        .route("/api/v1/inbox/read", post(handle_read_inbox_item))
        .route("/api/v1/inbox/unread", post(handle_unread_inbox_item))
        .route("/api/v1/inbox/read-all", post(handle_read_all_inbox_items))
        .route(
            "/api/v1/inbox/unread-all",
            post(handle_unread_all_inbox_items),
        )
        // Provider sign-ins
        .route("/api/v1/sign-ins", post(handle_start_sign_in))
        .route(
            "/api/v1/sign-ins/{id}",
            get(handle_get_sign_in).delete(handle_cancel_sign_in),
        )
        .route(
            "/api/v1/sign-ins/{id}/code",
            post(handle_submit_sign_in_code),
        )
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

fn is_companion_auth(ext: &Extensions) -> bool {
    ext.get::<CompanionAuth>().is_some_and(|c| !c.owner_scope)
}

fn companion_device_id(ext: &Extensions) -> Option<Uuid> {
    ext.get::<CompanionAuth>()
        .map(|a| a.device_id)
        .filter(|id| !id.is_nil())
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn html_response(status: StatusCode, body: String) -> Response {
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        body,
    )
        .into_response()
}

fn secret_box_from_env() -> Result<Option<SecretBox>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw).map_err(|e| ApiError::internal("secrets key", e))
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

async fn read_optional_json_body<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<Option<T>, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })?;
    let trimmed = bytes.iter().position(|b| !b.is_ascii_whitespace());
    if trimmed.is_none() {
        return Ok(None);
    }
    let val = serde_json::from_slice(&bytes).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })?;
    Ok(Some(val))
}

fn parse_uuid_param(raw: &str, field: &str, msg: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| ApiError::with_field(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg, field))
}

async fn browser_session_signed_in(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<bool, sqlx::Error> {
    if state.anonymous_api {
        return Ok(true);
    }
    let tok = session_token(headers);
    if tok.is_empty() {
        return Ok(false);
    }
    valid_session(&state.pool, &tok).await
}

fn cli_auth_verify_url(headers: &HeaderMap, code: &str) -> String {
    let scheme = if headers
        .get("X-Forwarded-Proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"))
    {
        "https"
    } else {
        "http"
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or("localhost:8000");
    let escaped: String = url::form_urlencoded::byte_serialize(code.as_bytes()).collect();
    format!("{scheme}://{host}{CLI_AUTH_VERIFY_PREFIX}{escaped}")
}

fn cli_auth_html(title: &str, body: &str) -> String {
    let escaped = html_escape(title);
    format!(
        r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>{escaped} — Vesper</title>
<style>body{{font-family:system-ui,-apple-system,sans-serif;max-width:460px;margin:12vh auto;padding:0 20px;line-height:1.5;}}</style>
</head>
<body><h1>{escaped}</h1>{body}</body>
</html>"#
    )
}

// ---------------------------------------------------------------------------
// 1. CLI Auth handlers
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct CliAuthStartIn {
    #[serde(default)]
    device_name: String,
    #[serde(default)]
    platform: String,
}

#[derive(Serialize)]
struct CliAuthStartOut {
    session_id: String,
    poll_token: String,
    code: String,
    verify_url: String,
    expires_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct CliAuthPollOut {
    status: CliAuthStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_name: Option<String>,
}

async fn handle_cli_auth_start(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    if cross_origin_write(&method, &headers) {
        return Err(cross_origin_refused());
    }
    let input: CliAuthStartIn = read_optional_json_body(body, 8 * 1024)
        .await?
        .unwrap_or_default();

    let platform = match input.platform.trim().to_lowercase().as_str() {
        "cli" => "cli".to_owned(),
        "tui" => "tui".to_owned(),
        "macos-owner" => "macos-owner".to_owned(),
        "desktop-owner" => "desktop-owner".to_owned(),
        "ios" => "ios".to_owned(),
        "ipados" => "ipados".to_owned(),
        _ => "tui".to_owned(),
    };
    // A phone's token is refused while companion access is off, so say so
    // now rather than after the person has approved it in the browser.
    if is_mobile_sign_in_platform(&platform) && !state.companion_enabled {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "phone access is turned off on this server (COMPANION_ENABLED)",
        ));
    }

    let mut device_name = input.device_name.trim().to_owned();
    if device_name.is_empty() {
        device_name = if is_owner_device_platform(&platform) {
            "Vesper Mac".to_owned()
        } else if is_mobile_sign_in_platform(&platform) {
            "iPhone".to_owned()
        } else {
            "vesper-tui".to_owned()
        };
    }
    device_name = truncate_utf8_bytes(&device_name, 80).to_owned();

    let session_id = random_secret().map_err(|e| ApiError::internal("cli auth token", e))?;
    let poll_token = random_secret().map_err(|e| ApiError::internal("cli auth token", e))?;
    let code = random_secret().map_err(|e| ApiError::internal("cli auth token", e))?;
    let csrf_token = random_secret().map_err(|e| ApiError::internal("cli auth token", e))?;

    let now = Utc::now();
    let expires_at = now + TimeDelta::seconds(CLI_AUTH_SESSION_TTL_SECS);
    {
        let mut inner = state.cli_auth.lock_inner();
        inner.prune(now);
        if inner.by_id.len() >= CLI_AUTH_MAX_PENDING {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::Conflict,
                "too many pending CLI sign-in requests; try again shortly",
            ));
        }
        let sess = CliAuthSession {
            code: code.clone(),
            poll_token: poll_token.clone(),
            csrf_token,
            device_name,
            platform,
            status: CliAuthStatus::Pending,
            expires_at,
            device_id: None,
            device_token: None,
            host_name: None,
            consumed: false,
        };
        inner.by_code.insert(code.clone(), session_id.clone());
        inner.by_id.insert(session_id.clone(), sess);
    }

    let verify_url = cli_auth_verify_url(&headers, &code);
    Ok(json_response(
        StatusCode::CREATED,
        &CliAuthStartOut {
            session_id,
            poll_token,
            code,
            verify_url,
            expires_at,
        },
    ))
}

async fn handle_cli_auth_poll(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Handled {
    let id = id.trim();
    let poll_token = headers
        .get(CLI_AUTH_POLL_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();
    if id.is_empty() || poll_token.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "missing poll token",
        ));
    }

    let now = Utc::now();
    let mut inner = state.cli_auth.lock_inner();
    inner.prune(now);

    let Some(sess) = inner.by_id.get(id) else {
        return Ok(json_response(
            StatusCode::OK,
            &CliAuthPollOut {
                status: CliAuthStatus::Expired,
                device_id: None,
                device_name: None,
                device_token: None,
                host_name: None,
            },
        ));
    };

    if !constant_time_eq(sess.poll_token.as_bytes(), poll_token.as_bytes()) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "invalid poll token",
        ));
    }

    let out = match sess.status {
        CliAuthStatus::Approved => {
            let out = CliAuthPollOut {
                status: CliAuthStatus::Approved,
                device_id: sess.device_id,
                device_name: Some(sess.device_name.clone()),
                device_token: sess.device_token.clone(),
                host_name: sess.host_name.clone().filter(|h| !h.is_empty()),
            };
            let code = sess.code.clone();
            inner.by_id.remove(id);
            inner.by_code.remove(&code);
            out
        }
        CliAuthStatus::Denied => {
            let code = sess.code.clone();
            inner.by_id.remove(id);
            inner.by_code.remove(&code);
            CliAuthPollOut {
                status: CliAuthStatus::Denied,
                device_id: None,
                device_name: None,
                device_token: None,
                host_name: None,
            }
        }
        status => CliAuthPollOut {
            status,
            device_id: None,
            device_name: None,
            device_token: None,
            host_name: None,
        },
    };
    Ok(json_response(StatusCode::OK, &out))
}

async fn handle_cli_auth_verify_page(
    State(state): State<AppState>,
    Path(code): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let signed_in = match browser_session_signed_in(&state, &headers).await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(err = %e, "cli-auth session check");
            return text_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
        }
    };
    if !signed_in {
        let next: String =
            url::form_urlencoded::byte_serialize(uri.to_string().as_bytes()).collect();
        // Render the passkey sign-in here rather than redirecting: the
        // ceremonies are same-origin, and a reload lands on Approve/Deny.
        // The code is deliberately not looked up for an anonymous visitor.
        return html_response(
            StatusCode::OK,
            cli_auth_html("Sign in to Vesper", &passkey_page::sign_in_body(&next)),
        );
    }

    let code = code.trim();
    let found = {
        let mut inner = state.cli_auth.lock_inner();
        inner.prune(Utc::now());
        inner
            .by_code
            .get(code)
            .and_then(|id| inner.by_id.get(id))
            .filter(|s| s.status == CliAuthStatus::Pending)
            .map(|s| {
                (
                    s.device_name.clone(),
                    s.platform.clone(),
                    s.csrf_token.clone(),
                )
            })
    };

    let Some((device_name, platform, csrf)) = found else {
        return html_response(
            StatusCode::NOT_FOUND,
            cli_auth_html(
                "Sign-in link expired",
                "This Vesper CLI sign-in link has expired or was already used. Start a new login from your terminal.",
            ),
        );
    };

    let escaped_code: String = url::form_urlencoded::byte_serialize(code.as_bytes()).collect();
    let escaped_csrf = html_escape(&csrf);
    let owner_access = is_owner_device_platform(&platform);
    let (title, prompt) = if is_mobile_sign_in_platform(&platform) {
        (
            "Approve Vesper iPhone sign-in",
            format!(
                "<p>Approve <strong>{}</strong> (<code>{}</code>) as a companion device? \
                 It can use chats, Knowledge and Needs You, but not secrets or runner settings.</p>",
                html_escape(&device_name),
                html_escape(&platform),
            ),
        )
    } else if owner_access {
        (
            "Approve Vesper desktop owner access",
            format!(
                "<p>Approve full desktop owner access for <strong>{}</strong> (<code>{}</code>)? \
                 Grants full remote profile access including secrets, runner settings, and folder syncs.</p>",
                html_escape(&device_name),
                html_escape(&platform),
            ),
        )
    } else {
        (
            "Approve Vesper CLI sign-in",
            format!(
                "<p>Approve terminal sign-in for <strong>{}</strong> (<code>{}</code>)?</p>",
                html_escape(&device_name),
                html_escape(&platform),
            ),
        )
    };
    let body = format!(
        r#"{prompt}
<form method="POST" action="{CLI_AUTH_VERIFY_PREFIX}{escaped_code}/approve" style="display:inline-block;margin-right:12px;">
  <input type="hidden" name="csrf" value="{escaped_csrf}" />
  <button type="submit" style="padding:8px 18px;font-weight:600;cursor:pointer;">Approve</button>
</form>
<form method="POST" action="{CLI_AUTH_VERIFY_PREFIX}{escaped_code}/deny" style="display:inline-block;">
  <input type="hidden" name="csrf" value="{escaped_csrf}" />
  <button type="submit" style="padding:8px 18px;cursor:pointer;">Deny</button>
</form>"#,
    ) + &passkey_page::add_passkey_body();
    html_response(StatusCode::OK, cli_auth_html(title, &body))
}

async fn handle_cli_auth_approve(
    State(state): State<AppState>,
    Path(code): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_cli_auth_decision(state, code, method, uri, headers, body, true).await
}

async fn handle_cli_auth_deny(
    State(state): State<AppState>,
    Path(code): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_cli_auth_decision(state, code, method, uri, headers, body, false).await
}

async fn handle_cli_auth_decision(
    state: AppState,
    code: String,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
    approve: bool,
) -> Response {
    if cross_origin_write(&method, &headers) {
        return text_error(StatusCode::FORBIDDEN, "cross-origin writes are refused");
    }
    let signed_in = match browser_session_signed_in(&state, &headers).await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(err = %e, "cli-auth session check");
            return text_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
        }
    };
    if !signed_in {
        return text_error(StatusCode::UNAUTHORIZED, SIGN_IN_MESSAGE);
    }

    let raw_body = match to_bytes(body, 16 * 1024).await {
        Ok(b) => b,
        Err(_) => return text_error(StatusCode::BAD_REQUEST, "invalid form"),
    };
    let csrf = url::form_urlencoded::parse(&raw_body)
        .find(|(k, _)| k == "csrf")
        .or_else(|| {
            uri.query()
                .and_then(|q| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "csrf"))
        })
        .map(|(_, v)| v.trim().to_owned())
        .unwrap_or_default();

    let code = code.trim();
    let decision_info = {
        let mut inner = state.cli_auth.lock_inner();
        inner.prune(Utc::now());
        let Some(sess_id) = inner.by_code.get(code).cloned() else {
            return html_response(
                StatusCode::NOT_FOUND,
                cli_auth_html(
                    "Sign-in link expired",
                    "This Vesper CLI sign-in link has expired or was already used.",
                ),
            );
        };
        let Some(sess) = inner.by_id.get_mut(&sess_id) else {
            return html_response(
                StatusCode::NOT_FOUND,
                cli_auth_html(
                    "Sign-in link expired",
                    "This Vesper CLI sign-in link has expired or was already used.",
                ),
            );
        };
        if sess.status != CliAuthStatus::Pending {
            return html_response(
                StatusCode::NOT_FOUND,
                cli_auth_html(
                    "Sign-in link expired",
                    "This Vesper CLI sign-in link has expired or was already used.",
                ),
            );
        }
        if !constant_time_eq(sess.csrf_token.as_bytes(), csrf.as_bytes()) {
            return text_error(StatusCode::FORBIDDEN, "invalid confirmation token");
        }
        if !approve {
            sess.status = CliAuthStatus::Denied;
            return html_response(
                StatusCode::OK,
                cli_auth_html(
                    "Sign-in denied",
                    "The terminal sign-in request was denied. You can close this tab.",
                ),
            );
        }
        (sess_id, sess.device_name.clone(), sess.platform.clone())
    };

    let (sess_id, device_name, platform) = decision_info;

    let user = match identity::get_local_user(&state.pool).await {
        Ok(Some(u)) => u,
        Ok(None) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "no workspace user yet"),
        Err(e) => {
            tracing::error!(err = %e, "cli-auth local user lookup");
            return text_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
        }
    };

    let (dev, token) = match mint_device_token(&state.pool, user.id, &device_name, &platform).await
    {
        Ok(pair) => pair,
        Err(e) => {
            tracing::error!(err = %e, "cli-auth mint device token");
            return text_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
        }
    };
    let host_name = companion_host_name(companion_route(&state).as_ref()).await;

    {
        let mut inner = state.cli_auth.lock_inner();
        if let Some(cur) = inner.by_id.get_mut(&sess_id)
            && cur.status == CliAuthStatus::Pending
        {
            cur.status = CliAuthStatus::Approved;
            cur.device_id = Some(dev.id);
            cur.device_token = Some(token);
            cur.host_name = Some(host_name);
        }
    }

    if is_mobile_sign_in_platform(&platform) {
        // The app opened this page in an in-app browser sheet that closes when
        // it navigates to the app's scheme; the link covers a plain browser.
        let body = format!(
            "<p>Signed in <strong>{}</strong>. Return to the Vesper app.</p>\
             <p><a href=\"{MOBILE_SIGN_IN_RETURN_URL}\">Open Vesper</a></p>\
             <script>location.href = \"{MOBILE_SIGN_IN_RETURN_URL}\";</script>",
            html_escape(&device_name)
        );
        return html_response(StatusCode::OK, cli_auth_html("Approved", &body));
    }

    let approved_msg = if is_owner_device_platform(&platform) {
        format!(
            "Approved full desktop owner access for <strong>{}</strong> (<code>{}</code>) — \
             grants full remote profile access including secrets, runner settings, and folder syncs. \
             You can close this tab and return to Vesper.",
            html_escape(&device_name),
            html_escape(&platform),
        )
    } else {
        format!(
            "Signed in <strong>{}</strong>. You can close this tab and return to your terminal.",
            html_escape(&device_name)
        )
    };
    html_response(StatusCode::OK, cli_auth_html("Approved", &approved_msg))
}

// ---------------------------------------------------------------------------
// 2. Companion Pairing, Devices, Push Tokens, Live Activities & APNs
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct CompanionDeviceOut {
    id: Uuid,
    name: String,
    platform: String,
    created_at: DateTime<Utc>,
    last_used_at: DateTime<Utc>,
    apns_registered: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    apns_environment: String,
    live_activity_registered: bool,
}

#[derive(Serialize)]
struct CompanionStatusOut {
    enabled: bool,
    port: i64,
    host_name: String,
    bonjour_service: &'static str,
    cert_fingerprint: String,
    lan_addresses: Vec<String>,
    tailscale_addresses: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    tailscale_dns: String,
    devices: Vec<CompanionDeviceOut>,
}

#[derive(Serialize)]
struct CompanionPairingCodeOut {
    code: String,
    expires_at: DateTime<Utc>,
    payload_uri: String,
    payload: PairingPayload,
}

#[derive(Deserialize)]
struct CompanionPairIn {
    #[serde(default)]
    code: String,
    #[serde(default)]
    device_name: String,
    #[serde(default)]
    platform: String,
}

#[derive(Serialize)]
struct CompanionPairOut {
    device_id: Uuid,
    device_name: String,
    device_token: String,
    host_name: String,
}

#[derive(Deserialize)]
struct CompanionPushTokenIn {
    #[serde(default)]
    token: String,
    #[serde(default)]
    environment: String,
}

#[derive(Deserialize)]
struct LiveActivityTokenIn {
    #[serde(default)]
    token: String,
}

#[derive(Serialize)]
struct ApnsConfigView {
    configured: bool,
    enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    team_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    key_id: String,
    bundle_id: String,
    default_environment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<DateTime<Utc>>,
    registered_devices: usize,
}

#[derive(Deserialize)]
struct ApnsConfigIn {
    #[serde(default)]
    team_id: String,
    #[serde(default)]
    key_id: String,
    #[serde(default)]
    bundle_id: String,
    #[serde(default)]
    default_environment: String,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    private_key_p8: String,
}

#[derive(Serialize)]
struct ApnsDeliveryResult {
    device_id: Uuid,
    device_name: String,
    environment: String,
    sent: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

#[derive(sqlx::FromRow)]
struct StoredApnsConfig {
    team_id: String,
    key_id: String,
    bundle_id: String,
    default_environment: String,
    enabled: bool,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct LiveActivityTokenRow {
    device_id: Uuid,
    run_id: Uuid,
    push_token: String,
}

fn map_companion_devices(rows: Vec<CompanionDevice>) -> Vec<CompanionDeviceOut> {
    rows.into_iter()
        .map(|r| {
            let env = if !r.apns_token.is_empty() || !r.live_activity_start_token.is_empty() {
                r.apns_environment
            } else {
                String::new()
            };
            CompanionDeviceOut {
                id: r.id,
                name: r.name,
                platform: r.platform,
                created_at: r.created_at,
                last_used_at: r.last_used_at,
                apns_registered: !r.apns_token.is_empty(),
                apns_environment: env,
                live_activity_registered: !r.live_activity_start_token.is_empty(),
            }
        })
        .collect()
}

async fn list_active_companion_devices(
    pool: &sqlx::PgPool,
    user_id: Uuid,
) -> Result<Vec<CompanionDevice>, ApiError> {
    sqlx::query_as(
        "SELECT * FROM companion_devices WHERE user_id = $1 AND revoked_at IS NULL ORDER BY created_at DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal("list companion devices", e))
}

async fn list_pushable_companion_devices(
    pool: &sqlx::PgPool,
    user_id: Uuid,
) -> Result<Vec<CompanionDevice>, ApiError> {
    sqlx::query_as(
        "SELECT * FROM companion_devices WHERE user_id = $1 AND revoked_at IS NULL AND apns_token <> '' ORDER BY last_used_at DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal("list pushable companion devices", e))
}

/// How a paired phone reaches this server.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CompanionRoute {
    /// `vesper app`'s self-signed TLS listener, which the phone pins by fingerprint.
    Listener { port: u16, cert_fingerprint: String },
    /// A standalone server's public HTTPS origin, verified with the system trust store.
    ServerUrl { url: String, host: String },
}

fn companion_route(state: &AppState) -> Option<CompanionRoute> {
    let listener = state
        .companion_info
        .read()
        .ok()
        .and_then(|guard| guard.clone())
        .filter(|info| info.enabled && info.port != 0 && !info.cert_fingerprint.is_empty());
    match listener {
        Some(info) => Some(CompanionRoute::Listener {
            port: info.port,
            cert_fingerprint: info.cert_fingerprint,
        }),
        None => public_https_route(&state.public_url),
    }
}

/// The phone joins absolute API paths onto the base URL, so only an HTTPS
/// origin (no path prefix) can be handed to it.
fn public_https_route(public_url: &str) -> Option<CompanionRoute> {
    let parsed = url::Url::parse(public_url.trim()).ok()?;
    if parsed.scheme() != "https" || !matches!(parsed.path(), "" | "/") {
        return None;
    }
    let host = parsed.host_str()?.to_owned();
    Some(CompanionRoute::ServerUrl {
        url: parsed.origin().ascii_serialization(),
        host,
    })
}

/// The name a phone shows for this server: the machine's name for the desktop
/// app, or the public host for a standalone server (a pod's hostname means nothing).
async fn companion_host_name(route: Option<&CompanionRoute>) -> String {
    match route {
        Some(CompanionRoute::ServerUrl { host, .. }) => host.clone(),
        _ => discover_network().await.host_name,
    }
}

async fn handle_companion_status(State(state): State<AppState>, extensions: Extensions) -> Handled {
    let user = acting_user(&extensions)?;
    let rows = list_active_companion_devices(&state.pool, user.id).await?;
    let net_info = discover_network().await;
    let (port, cert_fingerprint) = match companion_route(&state) {
        Some(CompanionRoute::Listener {
            port,
            cert_fingerprint,
        }) => (i64::from(port), cert_fingerprint),
        _ => (0, String::new()),
    };
    Ok(json_response(
        StatusCode::OK,
        &CompanionStatusOut {
            enabled: state.companion_enabled,
            port,
            host_name: net_info.host_name,
            bonjour_service: BONJOUR_SERVICE_TYPE,
            cert_fingerprint,
            lan_addresses: net_info.lan_addresses,
            tailscale_addresses: net_info.tailscale_addresses,
            tailscale_dns: net_info.tailscale_dns,
            devices: map_companion_devices(rows),
        },
    ))
}

async fn handle_companion_pairing_code(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    if is_companion_auth(&extensions) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to mint pairing codes",
        ));
    }
    if !state.companion_enabled {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "companion access is disabled; enable it in Settings -> iPhone Companion first",
        ));
    }
    // Refuse before minting: a QR the phone can't follow is worse than none.
    let Some(route) = companion_route(&state) else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "phones can't reach this server yet; set PUBLIC_URL to its https:// address",
        ));
    };
    let (code, expires_at) = new_pairing_code(&state.pool)
        .await
        .map_err(|e| ApiError::internal("mint companion pairing code", e))?;

    let payload = match route {
        CompanionRoute::Listener {
            port,
            cert_fingerprint,
        } => {
            let net_info = discover_network().await;
            let mut ts_hosts = Vec::with_capacity(net_info.tailscale_addresses.len() + 1);
            if !net_info.tailscale_dns.is_empty() {
                ts_hosts.push(net_info.tailscale_dns);
            }
            ts_hosts.extend(net_info.tailscale_addresses);
            PairingPayload {
                version: 1,
                name: net_info.host_name,
                port: i64::from(port),
                cert_sha256: cert_fingerprint,
                code: code.clone(),
                lan_hosts: net_info.lan_addresses,
                tailscale_hosts: ts_hosts,
                bonjour_service: BONJOUR_SERVICE_TYPE.to_owned(),
                server_url: String::new(),
            }
        }
        CompanionRoute::ServerUrl { url, host } => PairingPayload {
            version: 1,
            name: host,
            code: code.clone(),
            server_url: url,
            ..PairingPayload::default()
        },
    };
    let payload_uri = encode_pairing_uri(&payload)
        .map_err(|e| ApiError::internal("encode companion pairing uri", e))?;

    Ok(json_response(
        StatusCode::CREATED,
        &CompanionPairingCodeOut {
            code,
            expires_at,
            payload_uri,
            payload,
        },
    ))
}

async fn handle_companion_list_devices(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    let user = acting_user(&extensions)?;
    let rows = list_active_companion_devices(&state.pool, user.id).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "devices": map_companion_devices(rows) }),
    ))
}

async fn handle_companion_revoke_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
    extensions: Extensions,
) -> Handled {
    if is_companion_auth(&extensions) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to revoke devices",
        ));
    }
    let user = acting_user(&extensions)?;
    let device_id = parse_uuid_param(&id, "id", "invalid device id")?;
    let revoked: Option<(Uuid,)> = sqlx::query_as(
        "UPDATE companion_devices \
         SET revoked_at = now(), apns_token = '', apns_updated_at = NULL, \
             live_activity_start_token = '', live_activity_start_updated_at = NULL \
         WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL \
         RETURNING id",
    )
    .bind(device_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("revoke companion device", e))?;

    if revoked.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "device not found",
        ));
    }
    let _ = sqlx::query("DELETE FROM companion_live_activity_tokens WHERE device_id = $1")
        .bind(device_id)
        .execute(&state.pool)
        .await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_companion_pair(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Handled {
    if cross_origin_write(&method, &headers) {
        return Err(cross_origin_refused());
    }
    if !state.companion_enabled {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "companion access is disabled; enable it in Settings -> iPhone Companion first",
        ));
    }
    let user = acting_user(&extensions)?;
    let input: CompanionPairIn = read_json_body(body, 16 * 1024).await?;
    let (dev, token) = redeem_pairing_code(
        &state.pool,
        user.id,
        &input.code,
        &input.device_name,
        &input.platform,
    )
    .await
    .map_err(|e| match e {
        CompanionError::BadPairingCode => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "invalid or expired pairing code",
        ),
        other => ApiError::internal("redeem companion pairing code", other),
    })?;
    let host_name = companion_host_name(companion_route(&state).as_ref()).await;
    Ok(json_response(
        StatusCode::CREATED,
        &CompanionPairOut {
            device_id: dev.id,
            device_name: dev.name,
            device_token: token,
            host_name,
        },
    ))
}

async fn handle_companion_register_push_token(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let Some(dev_id) = companion_device_id(&extensions) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "push tokens can only be registered by a paired companion device",
        ));
    };
    let input: CompanionPushTokenIn = read_json_body(body, 8 * 1024).await?;
    let token = validate_device_token(&input.token).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            e.to_string(),
            "token",
        )
    })?;
    let env = validate_environment(&input.environment).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            e.to_string(),
            "environment",
        )
    })?;
    let dev: Option<CompanionDevice> = sqlx::query_as(
        "UPDATE companion_devices SET apns_token = $2, apns_environment = $3, apns_updated_at = now() \
         WHERE id = $1 AND revoked_at IS NULL RETURNING *",
    )
    .bind(dev_id)
    .bind(&token)
    .bind(env)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("register companion push token", e))?;
    let Some(dev) = dev else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "device_id": dev.id,
            "registered": !dev.apns_token.is_empty(),
            "environment": dev.apns_environment,
        }),
    ))
}

async fn handle_companion_clear_push_token(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    let Some(dev_id) = companion_device_id(&extensions) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "push tokens can only be cleared by a paired companion device",
        ));
    };
    sqlx::query(
        "UPDATE companion_devices SET apns_token = '', apns_updated_at = NULL WHERE id = $1",
    )
    .bind(dev_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("clear companion push token", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_companion_register_live_activity_start_token(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let Some(dev_id) = companion_device_id(&extensions) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "live activity tokens can only be registered by a paired companion device",
        ));
    };
    let input: CompanionPushTokenIn = read_json_body(body, 8 * 1024).await?;
    let token = validate_device_token(&input.token).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            e.to_string(),
            "token",
        )
    })?;
    let env = validate_environment(&input.environment).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            e.to_string(),
            "environment",
        )
    })?;
    let dev: Option<CompanionDevice> = sqlx::query_as(
        "UPDATE companion_devices \
         SET live_activity_start_token = $2, apns_environment = $3, live_activity_start_updated_at = now() \
         WHERE id = $1 AND revoked_at IS NULL RETURNING *",
    )
    .bind(dev_id)
    .bind(&token)
    .bind(env)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("register live activity start token", e))?;
    let Some(dev) = dev else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "device_id": dev.id,
            "registered": !dev.live_activity_start_token.is_empty(),
            "environment": dev.apns_environment,
        }),
    ))
}

async fn handle_companion_clear_live_activity_start_token(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    let Some(dev_id) = companion_device_id(&extensions) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "live activity tokens can only be cleared by a paired companion device",
        ));
    };
    sqlx::query(
        "UPDATE companion_devices SET live_activity_start_token = '', live_activity_start_updated_at = NULL WHERE id = $1",
    )
    .bind(dev_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("clear companion live activity start token", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_companion_register_live_activity_token(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let Some(dev_id) = companion_device_id(&extensions) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "live activity tokens can only be registered by a paired companion device",
        ));
    };
    let run_id = parse_uuid_param(&run_id, "run_id", "invalid run_id")?;
    let input: LiveActivityTokenIn = read_json_body(body, 8 * 1024).await?;
    let token = validate_device_token(&input.token).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            e.to_string(),
            "token",
        )
    })?;
    let row: Option<LiveActivityTokenRow> = sqlx::query_as(
        "INSERT INTO companion_live_activity_tokens (device_id, run_id, push_token, updated_at) \
         SELECT cd.id, r.id, $3::text, now() \
         FROM companion_devices cd \
         JOIN users u ON u.id = cd.user_id \
         JOIN runs r ON r.id = $2::uuid AND r.workspace_id = u.workspace_id \
         WHERE cd.id = $1::uuid AND cd.revoked_at IS NULL \
         ON CONFLICT (device_id, run_id) DO UPDATE SET \
             push_token = EXCLUDED.push_token, \
             updated_at = now() \
         RETURNING device_id, run_id, push_token",
    )
    .bind(dev_id)
    .bind(run_id)
    .bind(&token)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("register live activity token", e))?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "device_id": row.device_id,
            "run_id": row.run_id,
            "registered": !row.push_token.is_empty(),
        }),
    ))
}

async fn handle_companion_clear_live_activity_token(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
    extensions: Extensions,
) -> Handled {
    let Some(dev_id) = companion_device_id(&extensions) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "live activity tokens can only be cleared by a paired companion device",
        ));
    };
    let run_id = parse_uuid_param(&run_id, "run_id", "invalid run_id")?;
    sqlx::query("DELETE FROM companion_live_activity_tokens WHERE device_id = $1 AND run_id = $2")
        .bind(dev_id)
        .bind(run_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("clear companion live activity token", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn load_raw_apns_config(
    pool: &sqlx::PgPool,
    workspace_id: Uuid,
) -> Result<Option<StoredApnsConfig>, ApiError> {
    sqlx::query_as(
        "SELECT team_id, key_id, bundle_id, default_environment, enabled, nonce, ciphertext, updated_at \
         FROM apns_configs WHERE workspace_id = $1",
    )
    .bind(workspace_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal("load apns config", e))
}

async fn get_apns_config_view(
    pool: &sqlx::PgPool,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<ApnsConfigView, ApiError> {
    let devices = list_pushable_companion_devices(pool, user_id).await?;
    let mut view = ApnsConfigView {
        configured: false,
        enabled: false,
        team_id: String::new(),
        key_id: String::new(),
        bundle_id: DEFAULT_BUNDLE_ID.to_owned(),
        default_environment: ENV_PRODUCTION.to_owned(),
        updated_at: None,
        registered_devices: devices.len(),
    };
    if let Some(raw) = load_raw_apns_config(pool, workspace_id).await? {
        view.configured = true;
        view.enabled = raw.enabled;
        view.team_id = raw.team_id;
        view.key_id = raw.key_id;
        view.bundle_id = raw.bundle_id;
        view.default_environment = raw.default_environment;
        view.updated_at = Some(raw.updated_at);
    }
    Ok(view)
}

fn is_apple_id_10(s: &str) -> bool {
    s.len() == 10
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

async fn handle_companion_get_apns(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    if is_companion_auth(&extensions) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to read APNs configuration",
        ));
    }
    let user = acting_user(&extensions)?;
    let view = get_apns_config_view(&state.pool, user.workspace_id, user.id).await?;
    Ok(json_response(StatusCode::OK, &view))
}

async fn handle_companion_save_apns(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    if is_companion_auth(&extensions) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to configure APNs",
        ));
    }
    let user = acting_user(&extensions)?;
    let input: ApnsConfigIn = read_json_body(body, 32 * 1024).await?;

    let Some(secret_box) = secret_box_from_env()? else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "SECRETS_KEY is not configured; cannot encrypt APNs private key",
        ));
    };

    let team_id = input.team_id.trim().to_uppercase();
    if !is_apple_id_10(&team_id) {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "team_id must be a 10-character Apple Team ID",
            "team_id",
        ));
    }
    let key_id = input.key_id.trim().to_uppercase();
    if !is_apple_id_10(&key_id) {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "key_id must be a 10-character APNs Key ID",
            "key_id",
        ));
    }
    let mut bundle_id = input.bundle_id.trim().to_owned();
    if bundle_id.is_empty() {
        bundle_id = DEFAULT_BUNDLE_ID.to_owned();
    }
    if bundle_id.len() > 200
        || bundle_id
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
    {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "invalid bundle_id",
            "bundle_id",
        ));
    }
    let default_env = validate_environment(&input.default_environment).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            e.to_string(),
            "default_environment",
        )
    })?;
    let enabled = input.enabled.unwrap_or(true);

    let existing = load_raw_apns_config(&state.pool, user.workspace_id).await?;
    let trimmed_p8 = input.private_key_p8.trim();
    let (nonce, ciphertext) = if !trimmed_p8.is_empty() {
        parse_p8_private_key(trimmed_p8).map_err(|e| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                e.to_string(),
                "private_key_p8",
            )
        })?;
        let sealed = secret_box
            .seal(user.workspace_id, APNS_SECRET_SCOPE, trimmed_p8.as_bytes())
            .map_err(|e| ApiError::internal("seal APNs key", e))?;
        (sealed.nonce, sealed.ciphertext)
    } else if let Some(ex) = existing {
        (ex.nonce, ex.ciphertext)
    } else {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "private_key_p8 is required when configuring APNs",
            "private_key_p8",
        ));
    };

    sqlx::query(
        "INSERT INTO apns_configs (workspace_id, team_id, key_id, bundle_id, default_environment, enabled, nonce, ciphertext, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now()) \
         ON CONFLICT (workspace_id) DO UPDATE SET \
             team_id = EXCLUDED.team_id, \
             key_id = EXCLUDED.key_id, \
             bundle_id = EXCLUDED.bundle_id, \
             default_environment = EXCLUDED.default_environment, \
             enabled = EXCLUDED.enabled, \
             nonce = EXCLUDED.nonce, \
             ciphertext = EXCLUDED.ciphertext, \
             updated_at = now()",
    )
    .bind(user.workspace_id)
    .bind(&team_id)
    .bind(&key_id)
    .bind(&bundle_id)
    .bind(default_env)
    .bind(enabled)
    .bind(&nonce)
    .bind(&ciphertext)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("save apns config", e))?;

    let view = get_apns_config_view(&state.pool, user.workspace_id, user.id).await?;
    Ok(json_response(StatusCode::OK, &view))
}

async fn handle_companion_delete_apns(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    if is_companion_auth(&extensions) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to delete APNs configuration",
        ));
    }
    let user = acting_user(&extensions)?;
    sqlx::query("DELETE FROM apns_configs WHERE workspace_id = $1")
        .bind(user.workspace_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete apns config", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_companion_test_apns(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    if is_companion_auth(&extensions) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to trigger test pushes",
        ));
    }
    let user = acting_user(&extensions)?;
    let Some(raw) = load_raw_apns_config(&state.pool, user.workspace_id).await? else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "APNs is not configured; upload your .p8 Auth Key first",
        ));
    };
    if !raw.enabled {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "APNs push delivery is disabled",
        ));
    }
    let Some(secret_box) = secret_box_from_env()? else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "SECRETS_KEY is not configured; cannot decrypt APNs private key",
        ));
    };
    let pem_bytes = secret_box
        .open(
            user.workspace_id,
            APNS_SECRET_SCOPE,
            &raw.nonce,
            &raw.ciphertext,
        )
        .map_err(|e| ApiError::internal("open apns key", e))?;
    let pem_str =
        std::str::from_utf8(&pem_bytes).map_err(|e| ApiError::internal("apns key utf8", e))?;
    let key = parse_p8_private_key(pem_str).map_err(|e| ApiError::internal("parse p8 key", e))?;
    let client = ApnsClient::new(&raw.team_id, &raw.key_id, &raw.bundle_id, key)
        .map_err(|e| ApiError::internal("build apns client", e))?;
    let default_env = raw.default_environment;

    let devices = list_pushable_companion_devices(&state.pool, user.id).await?;
    let alert = Alert {
        id: format!("test-{}", Uuid::new_v4()),
        title: "Vesper test notification".to_owned(),
        body: "Direct APNs delivery from your Mac is working.".to_owned(),
        badge: -1,
        category: CATEGORY_INFO.to_owned(),
        created_at: Some(Utc::now()),
        ..Alert::default()
    };

    let mut results = Vec::with_capacity(devices.len());
    for d in devices {
        let env = if d.apns_environment.is_empty() {
            default_env.clone()
        } else {
            d.apns_environment
        };
        let target = DeviceTarget {
            device_id: d.id,
            device_name: d.name.clone(),
            token: d.apns_token,
            environment: env.clone(),
        };
        let mut res = ApnsDeliveryResult {
            device_id: d.id,
            device_name: d.name,
            environment: env,
            sent: false,
            error: String::new(),
        };
        match client.send(&target, &alert).await {
            Ok(()) => res.sent = true,
            Err(err) => {
                if matches!(err, PushError::Unregistered(_)) {
                    let _ = sqlx::query(
                        "UPDATE companion_devices SET apns_token = '', apns_updated_at = NULL WHERE id = $1",
                    )
                    .bind(d.id)
                    .execute(&state.pool)
                    .await;
                }
                res.error = err.to_string();
            }
        }
        results.push(res);
    }

    Ok(json_response(
        StatusCode::OK,
        &json!({ "results": results }),
    ))
}

// ---------------------------------------------------------------------------
// 3. Profile handlers (`/api/v1/me`, `/api/v1/me/avatar`, `/api/v1/users/{userId}/avatar`)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct UserOut {
    id: Uuid,
    name: String,
    email: String,
    initials: String,
    role_title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    emails: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    onboarded_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    harness_connected: Option<bool>,
}

#[derive(Deserialize)]
struct ProfilePatchIn {
    name: Option<String>,
    role_title: Option<String>,
    emails: Option<Vec<String>>,
}

fn user_avatar_url(u: &User) -> Option<String> {
    u.avatar_key.as_ref()?;
    Some(format!(
        "/api/v1/users/{}/avatar?v={}",
        u.id,
        u.updated_at.timestamp()
    ))
}

fn to_user(u: &User) -> UserOut {
    UserOut {
        id: u.id,
        name: u.name.clone(),
        email: u.email.clone(),
        initials: u.initials.clone(),
        role_title: u.role_title.clone(),
        avatar_color: u.avatar_color.clone(),
        avatar_url: user_avatar_url(u),
        emails: None,
        onboarded_at: None,
        harness_connected: None,
    }
}

async fn harness_connected(state: &AppState, workspace_id: Uuid) -> Result<bool, ApiError> {
    if !state.runs.require_harness_key {
        return Ok(true);
    }
    let key_names: &[&str] = &["harness:anthropic", "harness:openai", "harness:google"];
    let has_secret: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM secrets WHERE workspace_id = $1 AND name = ANY($2))",
    )
    .bind(workspace_id)
    .bind(key_names)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("check harness secrets", e))?;
    if has_secret {
        return Ok(true);
    }
    let has_local: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM local_model_providers WHERE workspace_id = $1 AND enabled = true)",
    )
    .bind(workspace_id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("check local model providers", e))?;
    Ok(has_local)
}

async fn to_me(state: &AppState, u: &User) -> Result<UserOut, ApiError> {
    let mut out = to_user(u);
    let emails: Vec<String> = UserEmails {
        email: &u.email,
        extra_emails: &u.extra_emails,
    }
    .all()
    .map(ToOwned::to_owned)
    .collect();
    out.emails = Some(emails);
    out.onboarded_at = u.onboarded_at;
    out.harness_connected = Some(harness_connected(state, u.workspace_id).await?);
    Ok(out)
}

fn initials_of(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    let Some(first_word) = parts.first() else {
        return String::new();
    };
    let mut out = String::new();
    if let Some(c) = first_word.chars().next() {
        out.push(c);
    }
    if parts.len() > 1
        && let Some(last_word) = parts.last()
        && let Some(c) = last_word.chars().next()
    {
        out.push(c);
    }
    out.to_uppercase()
}

fn validate_profile_field(field: &str, v: &str, required: bool) -> Result<String, ApiError> {
    let v = v.trim();
    if required && v.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            field,
        ));
    }
    if v.chars().count() > MAX_PROFILE_FIELD {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("at most {MAX_PROFILE_FIELD} characters"),
            field,
        ));
    }
    if v.chars().any(char::is_control) {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must not contain control characters",
            field,
        ));
    }
    Ok(v.to_owned())
}

async fn handle_get_profile(State(state): State<AppState>, extensions: Extensions) -> Handled {
    let user = acting_user(&extensions)?;
    let out = to_me(&state, user).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn handle_update_profile(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let patch: ProfilePatchIn = read_json_body(body, 64 * 1024).await?;
    if patch.name.is_none() && patch.role_title.is_none() && patch.emails.is_none() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "send name, role_title or emails",
            "body",
        ));
    }

    let name = match patch.name.as_deref() {
        Some(n) => validate_profile_field("name", n, true)?,
        None => user.name.clone(),
    };
    let role_title = match patch.role_title.as_deref() {
        Some(r) => validate_profile_field("role_title", r, false)?,
        None => user.role_title.clone(),
    };
    let emails = match patch.emails.as_deref() {
        Some(list) => normalize_emails(list).map_err(ApiError::from)?,
        None => UserEmails {
            email: &user.email,
            extra_emails: &user.extra_emails,
        }
        .all()
        .map(ToOwned::to_owned)
        .collect(),
    };
    let primary = emails.first().map(String::as_str).unwrap_or("");
    let extras: &[String] = if emails.len() > 1 { &emails[1..] } else { &[] };
    let initials = initials_of(&name);

    let updated: Result<User, sqlx::Error> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET name = $3, initials = $4, role_title = $5, email = $6, extra_emails = $7, updated_at = now() \
         WHERE id = $1 AND workspace_id = $2 RETURNING {USER_COLUMNS}"
    )))
    .bind(user.id)
    .bind(user.workspace_id)
    .bind(&name)
    .bind(&initials)
    .bind(&role_title)
    .bind(primary)
    .bind(extras)
    .fetch_one(&state.pool)
    .await;

    let updated = match updated {
        Ok(u) => u,
        Err(sqlx::Error::Database(db_err))
            if db_err.code().as_deref() == Some("23505")
                && db_err.constraint() == Some("users_email_key") =>
        {
            return Err(ApiError::with_field(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                format!("{primary} is already another person's primary email"),
                "emails",
            ));
        }
        Err(e) => return Err(ApiError::internal("update user profile", e)),
    };

    let out = to_me(&state, &updated).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn set_user_avatar(
    pool: &sqlx::PgPool,
    u: &User,
    key: Option<&str>,
    content_type: Option<&str>,
) -> Result<(User, Option<String>), ApiError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin avatar tx", e))?;
    let cur: User = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE id = $1 AND workspace_id = $2 FOR UPDATE"
    )))
    .bind(u.id)
    .bind(u.workspace_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| ApiError::internal("lock user for avatar", e))?;

    if key.is_none() && cur.avatar_key.is_none() {
        let _ = tx.rollback().await;
        return Ok((cur, None));
    }

    let out: User = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET avatar_key = $3, avatar_content_type = $4, updated_at = now() \
         WHERE id = $1 AND workspace_id = $2 RETURNING {USER_COLUMNS}"
    )))
    .bind(u.id)
    .bind(u.workspace_id)
    .bind(key)
    .bind(content_type)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| ApiError::internal("set user avatar", e))?;

    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit avatar tx", e))?;
    Ok((out, cur.avatar_key))
}

async fn handle_upload_profile_avatar(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let bytes = read_multipart_avatar_file(&headers, body).await?;
    let ct = check_avatar(&bytes)?;

    let key = format!(
        "users/{}/{}/avatar/{}",
        user.workspace_id,
        user.id,
        Uuid::new_v4()
    );
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &key,
            Cursor::new(bytes.as_slice()),
            bytes.len() as u64,
            ct,
        )
        .await
        .map_err(|e| ApiError::internal("put user avatar blob", e))?;

    let (out, old_key) = match set_user_avatar(&state.pool, user, Some(&key), Some(ct)).await {
        Ok(res) => res,
        Err(err) => {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &key).await;
            return Err(err);
        }
    };
    if let Some(old) = old_key
        && let Err(e) = state.blobs.delete(ARTIFACT_BUCKET, &old).await
    {
        tracing::warn!(key = %old, err = %e, "delete replaced user avatar");
    }

    let profile = to_me(&state, &out).await?;
    Ok(json_response(StatusCode::OK, &profile))
}

async fn handle_delete_profile_avatar(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    let user = acting_user(&extensions)?;
    let (out, old_key) = set_user_avatar(&state.pool, user, None, None).await?;
    if let Some(old) = old_key
        && let Err(e) = state.blobs.delete(ARTIFACT_BUCKET, &old).await
    {
        tracing::warn!(key = %old, err = %e, "delete user avatar");
    }
    let profile = to_me(&state, &out).await?;
    Ok(json_response(StatusCode::OK, &profile))
}

async fn handle_get_user_avatar(
    State(state): State<AppState>,
    Path(user_id): Path<String>,
    extensions: Extensions,
) -> Handled {
    let caller = acting_user(&extensions)?;
    let target_id = parse_uuid_param(&user_id, "userId", "invalid user id")?;
    let target = identity::get_user(&state.pool, target_id, caller.workspace_id)
        .await
        .map_err(|e| ApiError::internal("get user for avatar", e))?;
    let Some(target) = target else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    let (Some(key), Some(ct)) = (
        target.avatar_key.as_deref(),
        target.avatar_content_type.as_deref(),
    ) else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    if !matches!(ct, "image/png" | "image/jpeg" | "image/webp") {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    let mut obj = match state.blobs.get(ARTIFACT_BUCKET, key).await {
        Ok(obj) => obj,
        Err(BlobError::NotFound) => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "not found",
            ));
        }
        Err(e) => return Err(ApiError::internal("get user avatar blob", e)),
    };
    let mut buf = Vec::with_capacity(usize::try_from(obj.content_length).unwrap_or(0));
    obj.body
        .read_to_end(&mut buf)
        .await
        .map_err(|e| ApiError::internal("read user avatar blob", e))?;

    let ct_val = HeaderValue::from_str(ct)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let mut resp = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, ct_val),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'none'; sandbox"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("inline"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=86400"),
            ),
        ],
        buf,
    )
        .into_response();
    if obj.content_length > 0
        && let Ok(len_val) = HeaderValue::from_str(&obj.content_length.to_string())
    {
        resp.headers_mut().insert(header::CONTENT_LENGTH, len_val);
    }
    Ok(resp)
}

// Multipart + avatar image validation.

async fn read_multipart_avatar_file(headers: &HeaderMap, body: Body) -> Result<Vec<u8>, ApiError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let boundary = extract_multipart_boundary(ct).ok_or_else(|| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            "file",
        )
    })?;
    let raw = to_bytes(body, MAX_AVATAR_BYTES + 128 * 1024)
        .await
        .map_err(|_| {
            ApiError::with_field(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::Invalid,
                "avatars are limited to 1 MB",
                "file",
            )
        })?;
    let delim = format!("--{boundary}");
    let delim_bytes = delim.as_bytes();
    let start_pos = find_subslice(&raw, delim_bytes).ok_or_else(|| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        )
    })?;
    let after_delim = &raw[start_pos + delim_bytes.len()..];
    if after_delim.starts_with(b"--") {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            "file",
        ));
    }
    let after_crlf = after_delim
        .strip_prefix(b"\r\n")
        .or_else(|| after_delim.strip_prefix(b"\n"))
        .ok_or_else(|| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "malformed multipart form",
                "body",
            )
        })?;
    let (header_bytes, rest) = if let Some(idx) = find_subslice(after_crlf, b"\r\n\r\n") {
        (&after_crlf[..idx], &after_crlf[idx + 4..])
    } else if let Some(idx) = find_subslice(after_crlf, b"\n\n") {
        (&after_crlf[..idx], &after_crlf[idx + 2..])
    } else {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        ));
    };

    let part_headers = String::from_utf8_lossy(header_bytes);
    let field_name = extract_disposition_name(&part_headers).unwrap_or_default();
    if field_name != "file" {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("send only the file field (got \"{field_name}\")"),
            "file",
        ));
    }

    let next_delim_crlf = format!("\r\n--{boundary}");
    let next_delim_lf = format!("\n--{boundary}");
    let file_bytes = if let Some(idx) = find_subslice(rest, next_delim_crlf.as_bytes()) {
        &rest[..idx]
    } else if let Some(idx) = find_subslice(rest, next_delim_lf.as_bytes()) {
        &rest[..idx]
    } else {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        ));
    };

    if file_bytes.len() > MAX_AVATAR_BYTES {
        return Err(ApiError::with_field(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "avatars are limited to 1 MB",
            "file",
        ));
    }
    Ok(file_bytes.to_vec())
}

fn extract_multipart_boundary(ct: &str) -> Option<String> {
    let mut parts = ct.split(';');
    let media = parts.next()?.trim();
    if !media.eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    for param in parts {
        let (k, v) = param.trim().split_once('=')?;
        if k.trim().eq_ignore_ascii_case("boundary") {
            let b = v.trim().trim_matches('"');
            if !b.is_empty() {
                return Some(b.to_owned());
            }
        }
    }
    None
}

fn extract_disposition_name(headers: &str) -> Option<String> {
    for line in headers.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case("content-disposition") {
            continue;
        }
        for param in v.split(';') {
            if let Some((pk, pv)) = param.trim().split_once('=')
                && pk.trim().eq_ignore_ascii_case("name")
            {
                return Some(pv.trim().trim_matches('"').to_owned());
            }
        }
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn unsupported_avatar(msg: impl Into<String>) -> ApiError {
    ApiError::with_field(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ErrorCode::Invalid,
        msg,
        "file",
    )
}

fn check_avatar(b: &[u8]) -> Result<&'static str, ApiError> {
    if b.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "the file is empty",
            "file",
        ));
    }
    if b.len() > MAX_AVATAR_BYTES {
        return Err(ApiError::with_field(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "avatars are limited to 1 MB",
            "file",
        ));
    }
    let ct = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        check_png(b)?;
        "image/png"
    } else if b.len() >= 3 && b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        check_jpeg(b)?;
        "image/jpeg"
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        check_webp(b)?;
        "image/webp"
    } else {
        return Err(unsupported_avatar(
            "avatars must be PNG, JPEG or WebP images",
        ));
    };
    if contains_markup(b) {
        return Err(unsupported_avatar(
            "the image contains markup or script; export it again as a plain PNG, JPEG or WebP",
        ));
    }
    Ok(ct)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn check_png(b: &[u8]) -> Result<(), ApiError> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !b.starts_with(SIG) {
        return Err(unsupported_avatar("the file isn't a valid PNG image"));
    }
    let mut p = SIG.len();
    let mut first = true;
    loop {
        if b.len().saturating_sub(p) < 12 {
            return Err(unsupported_avatar("the file isn't a valid PNG image"));
        }
        let n = u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
        if n > b.len() - p - 12 {
            return Err(unsupported_avatar("the file isn't a valid PNG image"));
        }
        let typ = &b[p + 4..p + 8];
        let data_start = p + 8;
        let data_end = data_start + n;
        let expected_crc = u32::from_be_bytes([
            b[data_end],
            b[data_end + 1],
            b[data_end + 2],
            b[data_end + 3],
        ]);
        if crc32_ieee(&b[p + 4..data_end]) != expected_crc {
            return Err(unsupported_avatar("the file isn't a valid PNG image"));
        }
        if first {
            if typ != b"IHDR" || n < 13 {
                return Err(unsupported_avatar("the file isn't a valid PNG image"));
            }
            let width = u32::from_be_bytes([
                b[data_start],
                b[data_start + 1],
                b[data_start + 2],
                b[data_start + 3],
            ]);
            let height = u32::from_be_bytes([
                b[data_start + 4],
                b[data_start + 5],
                b[data_start + 6],
                b[data_start + 7],
            ]);
            if width < 1 || height < 1 || width > MAX_AVATAR_SIDE || height > MAX_AVATAR_SIDE {
                return Err(ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    format!("avatars are limited to {MAX_AVATAR_SIDE}×{MAX_AVATAR_SIDE} pixels"),
                    "file",
                ));
            }
            first = false;
        }
        p = data_end + 4;
        if typ == b"IEND" {
            break;
        }
    }
    if p != b.len() {
        return Err(unsupported_avatar(
            "the file has extra data after the PNG image",
        ));
    }
    Ok(())
}

fn walk_jpeg(b: &[u8]) -> Result<usize, ApiError> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return Err(unsupported_avatar("the file isn't a valid JPEG image"));
    }
    let mut p = 2;
    loop {
        if p >= b.len() || b[p] != 0xFF {
            return Err(unsupported_avatar("the file isn't a valid JPEG image"));
        }
        while p < b.len() && b[p] == 0xFF {
            p += 1;
        }
        if p >= b.len() {
            return Err(unsupported_avatar("the file isn't a valid JPEG image"));
        }
        let m = b[p];
        p += 1;
        if m == 0xD9 {
            return Ok(p);
        }
        if m == 0x01 || (0xD0..=0xD7).contains(&m) {
            continue;
        }
        if m == 0x00 || m == 0xD8 {
            return Err(unsupported_avatar("the file isn't a valid JPEG image"));
        }
        if b.len() - p < 2 {
            return Err(unsupported_avatar("the file isn't a valid JPEG image"));
        }
        let n = u16::from_be_bytes([b[p], b[p + 1]]) as usize;
        if n < 2 || n > b.len() - p {
            return Err(unsupported_avatar("the file isn't a valid JPEG image"));
        }
        p += n;
        if m == 0xDA {
            while p + 1 < b.len()
                && (b[p] != 0xFF || b[p + 1] == 0x00 || (0xD0..=0xD7).contains(&b[p + 1]))
            {
                p += 1;
            }
            if p + 1 >= b.len() {
                return Err(unsupported_avatar("the file isn't a valid JPEG image"));
            }
        }
    }
}

fn check_jpeg(b: &[u8]) -> Result<(), ApiError> {
    let mut p = walk_jpeg(b)?;
    while p < b.len() {
        if b.len() - p < 2 || b[p] != 0xFF || b[p + 1] != 0xD8 {
            return Err(unsupported_avatar(
                "the file has extra data after the JPEG image",
            ));
        }
        let n = walk_jpeg(&b[p..])
            .map_err(|_| unsupported_avatar("the file has extra data after the JPEG image"))?;
        p += n;
    }
    Ok(())
}

fn check_webp(b: &[u8]) -> Result<(), ApiError> {
    if b.len() < 20 || &b[0..4] != b"RIFF" || &b[8..12] != b"WEBP" {
        return Err(unsupported_avatar("the file isn't a valid WebP image"));
    }
    let size = u64::from(u32::from_le_bytes([b[4], b[5], b[6], b[7]]));
    let expected = size + 8;
    if expected < b.len() as u64 {
        return Err(unsupported_avatar(
            "the file has extra data after the WebP image",
        ));
    }
    if expected != b.len() as u64 {
        return Err(unsupported_avatar("the file isn't a valid WebP image"));
    }
    let mut p = 12;
    let mut first = true;
    while p < b.len() {
        if b.len() - p < 8 {
            return Err(unsupported_avatar("the file isn't a valid WebP image"));
        }
        let fourcc = &b[p..p + 4];
        let n = u64::from(u32::from_le_bytes([b[p + 4], b[p + 5], b[p + 6], b[p + 7]]));
        if first && fourcc != b"VP8 " && fourcc != b"VP8L" && fourcc != b"VP8X" {
            return Err(unsupported_avatar("the file isn't a valid WebP image"));
        }
        first = false;
        let end = (p as u64) + 8 + n + (n & 1);
        if end > b.len() as u64 {
            return Err(unsupported_avatar("the file isn't a valid WebP image"));
        }
        p = end as usize;
    }
    Ok(())
}

fn contains_markup(b: &[u8]) -> bool {
    let lower: Vec<u8> = b.iter().map(u8::to_ascii_lowercase).collect();
    for needle in [
        b"<!doctype html".as_slice(),
        b"<?xml-stylesheet".as_slice(),
        b"javascript:".as_slice(),
    ] {
        if find_subslice(&lower, needle).is_some() {
            return true;
        }
    }
    let tags: &[&[u8]] = &[
        b"<script", b"<html", b"<svg", b"<iframe", b"<body", b"<head", b"<object", b"<embed",
        b"<style", b"<meta", b"<link", b"<form", b"<base", b"<img", b"<video", b"<audio", b"<math",
    ];
    for tag in tags {
        let mut offset = 0;
        while let Some(pos) = find_subslice(&lower[offset..], tag) {
            let after = offset + pos + tag.len();
            if let Some(&next) = lower.get(after)
                && (next.is_ascii_whitespace() || next == b'/' || next == b'>')
            {
                return true;
            }
            offset += pos + 1;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// 4. Onboarding & Harness Verification
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct HarnessVerifyIn {
    kind: String,
    credential: String,
}

#[derive(Serialize)]
struct HarnessVerifyModelOut {
    id: String,
    label: String,
}

#[derive(Serialize)]
struct HarnessVerifyOut {
    ok: bool,
    models: Vec<HarnessVerifyModelOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn verify_result(h: Harness) -> HarnessVerifyOut {
    let ok = h.available && !h.models.is_empty();
    let models = h
        .models
        .into_iter()
        .map(|m| HarnessVerifyModelOut {
            id: m.id,
            label: m.label,
        })
        .collect();
    HarnessVerifyOut {
        ok,
        models,
        checking: h.checking.then_some(true),
        error: (!ok && !h.unavailable_reason.is_empty()).then_some(h.unavailable_reason),
    }
}

fn check_harness_credential(harness: &str, kind: &str, v: &str) -> Result<(), ApiError> {
    if v.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "paste a credential first",
            "credential",
        ));
    }
    let claude_sub = claude_plan_login(v);
    let codex_login = parse_codex_auth(v).is_some();
    let agy_login = parse_antigravity_auth(v).is_some();

    match (harness, kind) {
        (HARNESS_CLAUDE_CODE, "subscription") if !claude_sub => Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "a Claude subscription login is ~/.claude/.credentials.json from `claude auth login --claudeai` or a `sk-ant-oat` setup-token",
            "credential",
        )),
        (HARNESS_CLAUDE_CODE, "api_key") if claude_sub || !v.starts_with("sk-ant-") => {
            Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "an Anthropic API key starts with sk-ant-",
                "credential",
            ))
        }
        (HARNESS_CODEX, "subscription") if !codex_login => Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "paste the whole ~/.codex/auth.json from `codex login` (a ChatGPT sign-in)",
            "credential",
        )),
        (HARNESS_CODEX, "api_key") if codex_login || !v.starts_with("sk-") => {
            Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "an OpenAI API key starts with sk-",
                "credential",
            ))
        }
        (HARNESS_ANTIGRAVITY, "subscription") if !agy_login => Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "sign in to Antigravity in Settings to capture a native Antigravity login",
            "credential",
        )),
        (HARNESS_ANTIGRAVITY, "api_key") => Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "Antigravity uses a native Google Antigravity sign-in rather than an API key",
            "credential",
        )),
        (_, k) if k != "subscription" && k != "api_key" => Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be subscription or api_key",
            "kind",
        )),
        _ => Ok(()),
    }
}

async fn handle_complete_onboarding(
    State(state): State<AppState>,
    extensions: Extensions,
) -> Handled {
    let user = acting_user(&extensions)?;
    let out: User = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET onboarded_at = coalesce(onboarded_at, now()) \
         WHERE id = $1 AND workspace_id = $2 RETURNING {USER_COLUMNS}"
    )))
    .bind(user.id)
    .bind(user.workspace_id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("complete onboarding", e))?;
    let profile = to_me(&state, &out).await?;
    Ok(json_response(StatusCode::OK, &profile))
}

async fn handle_verify_harness(
    State(state): State<AppState>,
    Path(harness): Path<String>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let secret_name = key_secret(&harness);
    if secret_name.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("unknown harness \"{harness}\""),
            "harness",
        ));
    }
    let cat = state.runs.chat_catalog();
    let maybe_req: Option<HarnessVerifyIn> = read_optional_json_body(body, 32 * 1024).await?;

    if let Some(req) = maybe_req {
        if !state.runs.require_harness_key {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "this server's runs use the claude, codex and agy sign-ins on its host: sign the CLI in there and verify without pasting",
                "credential",
            ));
        }
        let v = req.credential.trim();
        check_harness_credential(&harness, &req.kind, v)?;
        let Some(secret_box) = secret_box_from_env()? else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "secrets: SECRETS_KEY is not set",
            ));
        };
        if !Catalog::plan_login(&harness, v) {
            match cat.check_key(&harness, v).await {
                Ok(models) if !models.is_empty() => {}
                Ok(_) => {
                    return Ok(json_response(
                        StatusCode::OK,
                        &verify_result(Harness {
                            unavailable_reason: "no chat models available".to_owned(),
                            ..Harness::default()
                        }),
                    ));
                }
                Err(err) => {
                    return Ok(json_response(
                        StatusCode::OK,
                        &verify_result(Harness {
                            unavailable_reason: err.to_string(),
                            ..Harness::default()
                        }),
                    ));
                }
            }
        }
        let prev: Option<(Uuid, Vec<u8>, Vec<u8>)> = sqlx::query_as(
            "SELECT id, nonce, ciphertext FROM secrets WHERE workspace_id = $1 AND name = $2 LIMIT 1",
        )
        .bind(user.workspace_id)
        .bind(secret_name)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("find existing harness secret", e))?;
        let had = prev.is_some();

        let sealed = secret_box
            .seal(user.workspace_id, secret_name, v.as_bytes())
            .map_err(|e| ApiError::internal("seal harness secret", e))?;
        let saved_id: Uuid = sqlx::query_scalar(
            "INSERT INTO secrets (id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id) \
             VALUES ($1, $2, $3, 'workspace', $4, $5, $6) \
             ON CONFLICT (workspace_id, name) DO UPDATE \
             SET nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext, created_by_user_id = EXCLUDED.created_by_user_id \
             RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(user.workspace_id)
        .bind(secret_name)
        .bind(&sealed.nonce)
        .bind(&sealed.ciphertext)
        .bind(user.id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("upsert harness secret", e))?;

        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|e| ApiError::internal("acquire conn", e))?;
        let checked = cat
            .check(Some(&mut *conn), user.workspace_id, &harness)
            .await;
        drop(conn);

        if let Ok(Some(h)) = &checked
            && ((h.available && !h.models.is_empty()) || (h.checking && !had))
        {
            return Ok(json_response(StatusCode::OK, &verify_result(h.clone())));
        }

        // Restore previous value or remove the newly stored secret.
        if let Some((_, old_nonce, old_ct)) = prev {
            let _ = sqlx::query(
                "UPDATE secrets SET nonce = $3, ciphertext = $4 WHERE workspace_id = $1 AND name = $2",
            )
            .bind(user.workspace_id)
            .bind(secret_name)
            .bind(&old_nonce)
            .bind(&old_ct)
            .execute(&state.pool)
            .await;
        } else {
            let _ = sqlx::query("DELETE FROM secrets WHERE id = $1 AND workspace_id = $2")
                .bind(saved_id)
                .bind(user.workspace_id)
                .execute(&state.pool)
                .await;
        }

        let mut h = checked.map_err(ApiError::from)?.unwrap_or_default();
        if h.checking {
            h = Harness {
                unavailable_reason: "The runner hasn't listed the new login's models yet, so the working one stays. Try again once the runner is up, or replace it in Settings → Provider credentials.".to_owned(),
                ..Harness::default()
            };
        }
        return Ok(json_response(StatusCode::OK, &verify_result(h)));
    }

    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let h = cat
        .check(Some(&mut *conn), user.workspace_id, &harness)
        .await
        .map_err(ApiError::from)?
        .unwrap_or_default();
    Ok(json_response(StatusCode::OK, &verify_result(h)))
}

// ---------------------------------------------------------------------------
// 5. Bootstrap (`/api/v1/bootstrap`)
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct WorkspaceRow {
    id: Uuid,
    name: String,
    slug: String,
    default_auto_rollover_tokens: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct InboxSummaryRow {
    kind: String,
    summary: String,
    resolved: bool,
    read: bool,
    unread_count: i32,
}

#[derive(Serialize)]
struct WorkspaceOut {
    id: Uuid,
    name: String,
    slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_auto_rollover_tokens: Option<i64>,
    effective_default_auto_rollover_tokens: i64,
}

#[derive(Serialize)]
struct BootstrapCountsOut {
    inbox: i32,
    needs_you: i32,
    wiki_suggestions: i32,
}

#[derive(Serialize)]
struct BootstrapOut {
    workspace: WorkspaceOut,
    me: UserOut,
    users: Vec<UserOut>,
    counts: BootstrapCountsOut,
}

const LIST_INBOX_SUMMARY_SQL: &str = r#"
WITH items AS (
 SELECT ('approval:'||a.id)::text AS id, 'approval'::text AS kind,
 a.action_summary AS summary, a.created_at, a.state <> 'pending' AS resolved
 FROM approval_requests a JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND cs.created_by=$2
 UNION ALL
 SELECT ('pr_ci_failed:push:'||pr.id)::text, 'pr_ci_failed'::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.failed_checks_count||' failing CI check'||CASE WHEN pf.failed_checks_count=1 THEN '' ELSE 's' END)::text,
 coalesce(pf.ci_failed_at, pf.updated_at)::timestamptz, false
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.ci_state='failing' AND pf.failed_checks_count > 0
 UNION ALL
 SELECT ('pr_review_comments:push:'||pr.id)::text, 'pr_review_comments'::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.unresolved_threads||' unresolved review comment'||CASE WHEN pf.unresolved_threads=1 THEN '' ELSE 's' END)::text,
 coalesce(pf.review_updated_at, pf.updated_at)::timestamptz, false
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.unresolved_threads > 0
 UNION ALL
 SELECT 'pr_approved:'||g.id||':'||(extract(epoch FROM g.approved_at)*1000)::bigint,'pr_approved',
 'Pull request '||g.repository||'#'||g.number||' approved'||CASE WHEN g.approver<>'' THEN ' by '||g.approver ELSE '' END,
 g.approved_at, false
 FROM github_pr_approvals g
 WHERE g.workspace_id=$1 AND g.approved_at>now()-interval '14 days'
 UNION ALL
 SELECT 'suggestion:'||v.id,'suggestion',v.note,v.created_at,v.state<>'suggested'
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND v.state IN ('suggested','published','rejected') AND (v.based_on_version_id IS NOT NULL OR v.state <> 'published')
 UNION ALL
 SELECT 'mockup:'||v.id,'mockup',
 CASE v.review_state WHEN 'pending' THEN 'Mockup '||v.label||' is waiting for your approval'
 WHEN 'approved' THEN 'Mockup '||v.label||' approved' ELSE 'Changes requested on mockup '||v.label END,
 v.created_at,(v.review_state<>'pending' OR v.id<>ar.current_version_id)
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND ar.type='mockup' AND v.review_state IS NOT NULL
 UNION ALL
 SELECT 'scheduled:'||r.id,'scheduled',CASE WHEN r.state='failed' THEN 'Failed: '||r.error ELSE left(r.summary,240) END,
 r.finished_at,false
 FROM scheduled_task_runs r JOIN scheduled_tasks st ON st.id=r.task_id
 WHERE st.workspace_id=$1 AND st.user_id=$2 AND r.finished_at IS NOT NULL
 AND ((st.kind='custom_app' AND r.state='failed') OR (st.kind<>'custom_app' AND r.state IN ('done','failed')))
 UNION ALL
 SELECT 'connector_approval:'||a.id,'connector_approval','Wants to use '||a.tool,a.created_at,a.state<>'pending'
 FROM connector_approvals a
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'secret_approval:'||a.id,'secret_approval','Wants to send '||a.method||' to '||coalesce(substring(a.url FROM '^[a-z]+://([^/?#]+)'),a.url),a.created_at,a.state<>'pending'
 FROM user_secret_approvals a
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'vm_dep_approval:'||r.id,'vm_dep_approval',
 coalesce(nullif(r.reason,''), CASE WHEN r.kind='capability' THEN 'Wants to enable '||r.capability ELSE array_to_string(r.packages, ', ') END),
 r.created_at,r.state<>'pending'
 FROM vm_dependency_requests r
 WHERE r.workspace_id=$1 AND r.user_id=$2 AND r.state='pending'
 UNION ALL
 SELECT 'secret_expiring:'||us.id||':'||extract(epoch FROM us.expires_at)::bigint,'secret_expiring',
 CASE WHEN us.expires_at<=now() THEN 'Expired. Replace it to keep using it.' ELSE 'Expires within a day. Replace it to keep using it.' END,
 us.expires_at-interval '1 day',false
 FROM user_secrets us
 WHERE us.workspace_id=$1 AND us.user_id=$2 AND us.expires_at<now()+interval '1 day'
 UNION ALL
 SELECT 'workflow_gate:'||s.id,'workflow_gate','A workflow step is waiting for your approval',s.created_at,s.state<>'waiting'
 FROM workflow_steps s JOIN workflow_runs wr ON wr.id=s.run_id
 WHERE wr.workspace_id=$1 AND wr.user_id=$2 AND (s.state='waiting' OR s.decision<>'')
 UNION ALL
 SELECT ('budget_paused:'||cs.id)::text, 'budget_paused'::text,
 CASE cs.budget_paused_reason
   WHEN 'rate_limit' THEN 'Paused after hitting a provider rate limit — continue when ready or stop & summarize'
   ELSE 'Paused after reaching its token budget cap (' || coalesce(cs.token_budget_cap::text, 'cap') || ' tokens) — continue with more tokens or stop & summarize'
 END::text,
 cs.updated_at, (cs.coordinator_state <> 'paused_budget')
 FROM chat_sessions cs
 WHERE cs.workspace_id=$1 AND cs.created_by=$2
   AND cs.parent_coordinator_chat_id IS NOT NULL AND NOT cs.archived
   AND cs.coordinator_state='paused_budget'
 UNION ALL
 SELECT ('space_memory_proposal:'||smp.id)::text, 'space_memory_proposal'::text,
 coalesce(nullif(smp.why, ''), left(smp.fact, 240))::text,
 smp.created_at, (smp.state <> 'pending')
 FROM space_memory_proposals smp
 WHERE smp.workspace_id=$1 AND smp.user_id=$2 AND smp.state='pending'
 UNION ALL
 SELECT ('skill_proposal:'||sp.id)::text, 'skill_proposal'::text,
 coalesce(nullif(sp.evidence_summary,''), nullif(sp.rationale,''), left(sp.description, 240))::text,
 sp.created_at, (sp.status <> 'pending')
 FROM skill_proposals sp LEFT JOIN chat_sessions cs ON cs.id=sp.chat_id
 WHERE sp.workspace_id=$1 AND sp.status='pending'
   AND (sp.chat_id IS NULL OR cs.created_by=$2)
 UNION ALL
 SELECT ('goal_paused:'||gr.id)::text, 'goal_paused'::text,
 coalesce(nullif(gr.pause_summary,''), 'Goal run paused and needs your input.')::text,
 gr.updated_at, false::boolean
 FROM goal_runs gr JOIN chat_sessions cs ON cs.id=gr.chat_id
 WHERE gr.workspace_id=$1 AND gr.status='paused_needs_you' AND cs.created_by=$2
)
SELECT items.kind, items.summary, items.resolved,
 false::boolean AS read,
 (count(*) FILTER (WHERE NOT items.resolved) OVER ())::int AS unread_count
FROM items LEFT JOIN inbox_reads rd ON rd.user_id=$2 AND rd.item_id=items.id
WHERE (rd.read_at IS NULL OR rd.read_at<items.created_at)
ORDER BY items.resolved,
 CASE WHEN items.kind IN ('merged','pr_approved') OR (items.kind='scheduled' AND items.summary NOT LIKE 'Failed: %') THEN 2 WHEN items.kind='mention' THEN 1 ELSE 0 END,
 items.created_at DESC, items.id LIMIT 500
"#;

async fn handle_get_bootstrap(State(state): State<AppState>, extensions: Extensions) -> Handled {
    let user = acting_user(&extensions)?;
    let ws: WorkspaceRow = sqlx::query_as(
        "SELECT id, name, slug, default_auto_rollover_tokens FROM workspaces WHERE id = $1",
    )
    .bind(user.workspace_id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get workspace", e))?;

    let users: Vec<User> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE workspace_id = $1 ORDER BY name"
    )))
    .bind(user.workspace_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list users", e))?;

    let profile = to_me(&state, user).await?;
    let eff_rollover = effective_workspace_auto_rollover(
        ws.default_auto_rollover_tokens,
        state.runs.rollover_context_tokens,
    );

    let items: Vec<InboxSummaryRow> = sqlx::query_as(LIST_INBOX_SUMMARY_SQL)
        .bind(user.workspace_id)
        .bind(user.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list inbox for bootstrap", e))?;

    let inbox_count = items.first().map_or(0, |it| it.unread_count);
    let mut needs_you = 0i32;
    for it in &items {
        if !it.resolved && !it.read && inbox_needs_you(&it.kind, &it.summary) {
            needs_you += 1;
        }
    }

    let wiki_suggestions: i32 = sqlx::query_scalar(
        "SELECT count(*)::int FROM artifact_versions v JOIN artifacts ar ON ar.id = v.artifact_id \
         WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id = $1 AND v.state = 'suggested'",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("count wiki suggestions", e))?;

    let out = BootstrapOut {
        workspace: WorkspaceOut {
            id: ws.id,
            name: ws.name,
            slug: ws.slug,
            default_auto_rollover_tokens: ws.default_auto_rollover_tokens,
            effective_default_auto_rollover_tokens: eff_rollover,
        },
        me: profile,
        users: users.iter().map(to_user).collect(),
        counts: BootstrapCountsOut {
            inbox: inbox_count,
            needs_you,
            wiki_suggestions,
        },
    };
    Ok(json_response(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// 5b. Inbox (`/api/v1/inbox`, `/api/v1/inbox/{read,unread,read-all,unread-all}`)
// ---------------------------------------------------------------------------

const MAX_BULK_INBOX_IDS: usize = 500;

#[derive(Deserialize)]
struct ListInboxQuery {
    space_id: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct InboxItemRow {
    id: String,
    kind: String,
    title: String,
    summary: String,
    href: String,
    created_at: DateTime<Utc>,
    resolved: bool,
    run_id: Option<Uuid>,
    artifact_id: Option<Uuid>,
    chat_id: Option<Uuid>,
    space_id: Option<Uuid>,
    agent_id: Option<Uuid>,
    agent_handle: String,
    agent_name: String,
    agent_color_index: i32,
    read: bool,
}

#[derive(Serialize)]
struct InboxAgentRefOut {
    id: Uuid,
    handle: String,
    name: String,
    color_index: i32,
}

#[derive(Serialize)]
struct InboxItemOut {
    id: String,
    kind: String,
    needs_you: bool,
    title: String,
    summary: String,
    href: String,
    created_at: DateTime<Utc>,
    resolved: bool,
    read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<InboxAgentRefOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct InboxItemIdReq {
    id: String,
}

#[derive(Deserialize, Default)]
pub(crate) struct ReadAllInboxReq {
    pub(crate) ids: Option<Vec<String>>,
    pub(crate) scope: Option<String>,
    pub(crate) space_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct UnreadAllInboxReq {
    ids: Vec<String>,
}

const LIST_INBOX_SQL: &str = r#"
WITH items AS (
 SELECT ('approval:'||a.id)::text AS id, 'approval'::text AS kind,
 coalesce(nullif(cs.title, ''), 'Chat')::text AS title, a.action_summary AS summary,
 ('/chat/'||cs.id)::text AS href, a.created_at,
 a.state <> 'pending' AS resolved, a.agent_id, a.run_id, NULL::uuid AS artifact_id, cs.id::uuid AS chat_id, cs.space_id::uuid AS space_id
 FROM approval_requests a JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND cs.created_by=$2
 UNION ALL
 SELECT ('pr_ci_failed:push:'||pr.id)::text, 'pr_ci_failed'::text,
 coalesce(nullif(pr.title,''), nullif(cs.title,''), 'Pull request')::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.failed_checks_count||' failing CI check'||CASE WHEN pf.failed_checks_count=1 THEN '' ELSE 's' END)::text,
 ('/chat/'||pr.chat_id)::text, coalesce(pf.ci_failed_at, pf.updated_at)::timestamptz, false,
 pr.agent_id, pr.run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.ci_state='failing' AND pf.failed_checks_count > 0
 UNION ALL
 SELECT ('pr_review_comments:push:'||pr.id)::text, 'pr_review_comments'::text,
 coalesce(nullif(pr.title,''), nullif(cs.title,''), 'Pull request')::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.unresolved_threads||' unresolved review comment'||CASE WHEN pf.unresolved_threads=1 THEN '' ELSE 's' END)::text,
 ('/chat/'||pr.chat_id)::text, coalesce(pf.review_updated_at, pf.updated_at)::timestamptz, false,
 pr.agent_id, pr.run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.unresolved_threads > 0
 UNION ALL
 SELECT 'pr_approved:'||g.id||':'||(extract(epoch FROM g.approved_at)*1000)::bigint,'pr_approved',g.title,
 'Pull request '||g.repository||'#'||g.number||' approved'||CASE WHEN g.approver<>'' THEN ' by '||g.approver ELSE '' END,
 g.url,g.approved_at,false,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM github_pr_approvals g
 WHERE g.workspace_id=$1 AND g.approved_at>now()-interval '14 days'
 UNION ALL
 SELECT 'suggestion:'||v.id,'suggestion',ar.title,v.note,'/wiki/'||ar.path,v.created_at,v.state<>'suggested',
 CASE WHEN v.created_by_type='agent' THEN v.created_by_id END,NULL::uuid,ar.id,NULL::uuid,NULL::uuid
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND v.state IN ('suggested','published','rejected') AND (v.based_on_version_id IS NOT NULL OR v.state <> 'published')
 UNION ALL
 SELECT 'mockup:'||v.id,'mockup',ar.title,
 CASE v.review_state WHEN 'pending' THEN 'Mockup '||v.label||' is waiting for your approval'
 WHEN 'approved' THEN 'Mockup '||v.label||' approved' ELSE 'Changes requested on mockup '||v.label END,
 '/artifacts/'||ar.id||'/review',
 v.created_at,(v.review_state<>'pending' OR v.id<>ar.current_version_id),
 CASE WHEN v.created_by_type='agent' THEN v.created_by_id END,NULL::uuid,ar.id,NULL::uuid,NULL::uuid
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND ar.type='mockup' AND v.review_state IS NOT NULL
 UNION ALL
 SELECT 'scheduled:'||r.id,'scheduled',st.name,CASE WHEN r.state='failed' THEN 'Failed: '||r.error ELSE left(r.summary,240) END,
 coalesce(CASE WHEN st.kind='custom_app' THEN coalesce('/apps/'||ca.slug,'/scheduled') WHEN r.workflow_run_id IS NOT NULL THEN '/workflows/runs/'||r.workflow_run_id WHEN r.chat_id IS NOT NULL AND r.trigger_message_id IS NOT NULL THEN '/chat/'||r.chat_id||'?message='||r.trigger_message_id ELSE '/chat/'||r.chat_id END,'/scheduled'),r.finished_at,false,NULL::uuid,NULL::uuid,NULL::uuid,r.chat_id::uuid,cs.space_id::uuid
 FROM scheduled_task_runs r JOIN scheduled_tasks st ON st.id=r.task_id LEFT JOIN custom_apps ca ON ca.id=st.custom_app_id LEFT JOIN chat_sessions cs ON cs.id=r.chat_id
 WHERE st.workspace_id=$1 AND st.user_id=$2 AND r.finished_at IS NOT NULL
 AND ((st.kind='custom_app' AND r.state='failed') OR (st.kind<>'custom_app' AND r.state IN ('done','failed')))
 UNION ALL
 SELECT 'connector_approval:'||a.id,'connector_approval',cn.name,'Wants to use '||a.tool,'/chat/'||a.chat_id,a.created_at,a.state<>'pending',NULL::uuid,NULL::uuid,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM connector_approvals a JOIN connectors cn ON cn.id=a.connector_id LEFT JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'secret_approval:'||a.id,'secret_approval',us.name,'Wants to send '||a.method||' to '||coalesce(substring(a.url FROM '^[a-z]+://([^/?#]+)'),a.url),'/chat/'||a.chat_id,a.created_at,a.state<>'pending',NULL::uuid,NULL::uuid,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM user_secret_approvals a JOIN user_secrets us ON us.id=a.secret_id LEFT JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'vm_dep_approval:'||r.id,'vm_dep_approval',
 CASE
   WHEN r.kind='capability' THEN 'VM capability: '||r.capability
   WHEN r.kind='space_packages' THEN 'Update Space Nix packages'
   WHEN r.kind='space_resources' THEN 'Update Space resource limits'
   ELSE 'Install '||coalesce(array_length(r.packages,1),0)::text||' Nix package(s)'
 END,
 coalesce(nullif(r.reason,''), CASE WHEN r.kind='capability' THEN 'Wants to enable '||r.capability ELSE array_to_string(r.packages, ', ') END),
 '/chat/'||r.chat_id,r.created_at,r.state<>'pending',NULL::uuid,r.run_id,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM vm_dependency_requests r LEFT JOIN chat_sessions cs ON cs.id=r.chat_id
 WHERE r.workspace_id=$1 AND r.user_id=$2 AND r.state='pending'
 UNION ALL
 SELECT 'secret_expiring:'||us.id||':'||extract(epoch FROM us.expires_at)::bigint,'secret_expiring',us.name,
 CASE WHEN us.expires_at<=now() THEN 'Expired. Replace it to keep using it.' ELSE 'Expires within a day. Replace it to keep using it.' END,
 '/settings?section=secrets&tab=api&secret='||us.id,us.expires_at-interval '1 day',false,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM user_secrets us
 WHERE us.workspace_id=$1 AND us.user_id=$2 AND us.expires_at<now()+interval '1 day'
 UNION ALL
 SELECT 'workflow_gate:'||s.id,'workflow_gate',wr.name,'A workflow step is waiting for your approval','/workflows/runs/'||wr.id,s.created_at,s.state<>'waiting',NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM workflow_steps s JOIN workflow_runs wr ON wr.id=s.run_id
 WHERE wr.workspace_id=$1 AND wr.user_id=$2 AND (s.state='waiting' OR s.decision<>'')
 UNION ALL
 SELECT ('budget_paused:'||cs.id)::text, 'budget_paused'::text,
 coalesce(nullif(cs.title, ''), 'Child thread')::text,
 CASE cs.budget_paused_reason
   WHEN 'rate_limit' THEN 'Paused after hitting a provider rate limit — continue when ready or stop & summarize'
   ELSE 'Paused after reaching its token budget cap (' || coalesce(cs.token_budget_cap::text, 'cap') || ' tokens) — continue with more tokens or stop & summarize'
 END::text,
 ('/chat/'||cs.id)::text, cs.updated_at,
 (cs.coordinator_state <> 'paused_budget'), cs.agent_id, cs.current_run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM chat_sessions cs
 WHERE cs.workspace_id=$1 AND cs.created_by=$2
   AND cs.parent_coordinator_chat_id IS NOT NULL AND NOT cs.archived
   AND cs.coordinator_state='paused_budget'
 UNION ALL
 SELECT ('space_memory_proposal:'||smp.id)::text, 'space_memory_proposal'::text,
 smp.title::text,
 coalesce(nullif(smp.why, ''), left(smp.fact, 240))::text,
 ('/spaces/'||smp.space_id)::text, smp.created_at,
 (smp.state <> 'pending'), NULL::uuid, smp.run_id, NULL::uuid, smp.coordinator_chat_id::uuid, smp.space_id::uuid
 FROM space_memory_proposals smp
 WHERE smp.workspace_id=$1 AND smp.user_id=$2 AND smp.state='pending'
 UNION ALL
 SELECT ('skill_proposal:'||sp.id)::text, 'skill_proposal'::text,
 CASE sp.kind
   WHEN 'curator_cleanup' THEN 'Remove stale skill: '||sp.name
   WHEN 'auto_mined' THEN 'Learned skill: '||sp.name
   ELSE 'Skill proposal: '||sp.name
 END::text,
 coalesce(nullif(sp.evidence_summary,''), nullif(sp.rationale,''), left(sp.description, 240))::text,
 CASE
   WHEN sp.chat_id IS NOT NULL THEN '/chat/'||sp.chat_id
   WHEN sp.scope='space' AND sp.target_id<>'' THEN '/spaces/'||sp.target_id
   ELSE '/settings?section=personas'
 END::text,
 sp.created_at,
 (sp.status <> 'pending'), NULL::uuid, sp.source_run_id, NULL::uuid, sp.chat_id::uuid, cs.space_id::uuid
 FROM skill_proposals sp LEFT JOIN chat_sessions cs ON cs.id=sp.chat_id
 WHERE sp.workspace_id=$1 AND sp.status='pending'
   AND (sp.chat_id IS NULL OR cs.created_by=$2)
 UNION ALL
 SELECT 'goal_paused:'||gr.id, 'goal_paused'::text,
  ('Goal paused: '||gr.title)::text,
  coalesce(nullif(gr.pause_summary,''), 'Goal run paused and needs your input.')::text,
  ('/chat/'||gr.chat_id)::text,
  gr.updated_at,
  false::boolean, cs.agent_id, cs.current_run_id, NULL::uuid, gr.chat_id::uuid, cs.space_id::uuid
 FROM goal_runs gr JOIN chat_sessions cs ON cs.id=gr.chat_id
 WHERE gr.workspace_id=$1 AND gr.status='paused_needs_you' AND cs.created_by=$2
)
SELECT items.id, items.kind, items.title, items.summary, items.href, items.created_at, items.resolved,
 items.run_id, items.artifact_id, items.chat_id, items.space_id, ag.id AS agent_id,
 coalesce(ag.handle,'')::text AS agent_handle, coalesce(ag.name,'')::text AS agent_name,
 coalesce(ag.color_index,0)::int AS agent_color_index,
 false::boolean AS read
FROM items LEFT JOIN inbox_reads rd ON rd.user_id=$2 AND rd.item_id=items.id
LEFT JOIN agents ag ON ag.id=items.agent_id
WHERE ($3::uuid IS NULL OR items.space_id=$3)
  AND (rd.read_at IS NULL OR rd.read_at<items.created_at)
ORDER BY items.resolved,
 CASE WHEN items.kind IN ('merged','pr_approved') OR (items.kind='scheduled' AND items.summary NOT LIKE 'Failed: %') THEN 2 WHEN items.kind='mention' THEN 1 ELSE 0 END,
 items.created_at DESC, items.id LIMIT 500
"#;

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        s.chars().take(max).collect()
    }
}

fn inbox_validation_err(field: &str, msg: &str) -> ApiError {
    ApiError::with_field(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::Invalid,
        msg,
        field,
    )
}

fn validate_inbox_ids(ids: &[String]) -> Result<Vec<String>, ApiError> {
    if ids.len() > MAX_BULK_INBOX_IDS {
        return Err(inbox_validation_err("ids", "at most 500 item ids"));
    }
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    let mut clean = Vec::with_capacity(ids.len());
    for raw in ids {
        let id = raw.trim();
        if id.is_empty() || id.len() > 200 {
            return Err(inbox_validation_err("ids", "invalid item id"));
        }
        if seen.insert(id.to_owned()) {
            clean.push(id.to_owned());
        }
    }
    Ok(clean)
}

async fn handle_list_inbox(
    State(state): State<AppState>,
    Query(query): Query<ListInboxQuery>,
    extensions: Extensions,
) -> Handled {
    let user = acting_user(&extensions)?;
    let rows: Vec<InboxItemRow> = sqlx::query_as(LIST_INBOX_SQL)
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(query.space_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list inbox", e))?;

    let items: Vec<InboxItemOut> = rows
        .into_iter()
        .map(|r| {
            let needs_you = inbox_needs_you(&r.kind, &r.summary);
            let summary = if r.kind == "mention" {
                clip_chars(&r.summary, 240)
            } else {
                r.summary
            };
            let agent = r.agent_id.map(|id| InboxAgentRefOut {
                id,
                handle: r.agent_handle,
                name: r.agent_name,
                color_index: r.agent_color_index,
            });
            InboxItemOut {
                id: r.id,
                kind: r.kind,
                needs_you,
                title: r.title,
                summary,
                href: r.href,
                created_at: r.created_at,
                resolved: r.resolved,
                read: r.read,
                agent,
                run_id: r.run_id,
                artifact_id: r.artifact_id,
                chat_id: r.chat_id,
                space_id: r.space_id,
            }
        })
        .collect();
    Ok(json_response(StatusCode::OK, &json!({ "items": items })))
}

async fn handle_read_inbox_item(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let req: InboxItemIdReq = read_json_body(body, 64 * 1024).await?;
    if req.id.is_empty() || req.id.len() > 200 {
        return Err(inbox_validation_err("id", "invalid item id"));
    }
    sqlx::query(
        "INSERT INTO inbox_reads (user_id, item_id, read_at) VALUES ($1, $2, clock_timestamp()) \
         ON CONFLICT (user_id, item_id) DO UPDATE SET read_at = clock_timestamp()",
    )
    .bind(user.id)
    .bind(&req.id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("read inbox item", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_unread_inbox_item(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let req: InboxItemIdReq = read_json_body(body, 64 * 1024).await?;
    if req.id.is_empty() || req.id.len() > 200 {
        return Err(inbox_validation_err("id", "invalid item id"));
    }
    sqlx::query("DELETE FROM inbox_reads WHERE user_id = $1 AND item_id = $2")
        .bind(user.id)
        .bind(&req.id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("unread inbox item", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn handle_read_all_inbox_items(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let req: ReadAllInboxReq = read_optional_json_body(body, 256 * 1024)
        .await?
        .unwrap_or_default();
    let ids = read_all_inbox(&state, user, &req).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "cleared_count": ids.len(), "cleared_ids": ids }),
    ))
}

/// Marks the given (or all matching) inbox items read and returns their ids;
/// shared with Mission clear.
pub(crate) async fn read_all_inbox(
    state: &AppState,
    user: &User,
    req: &ReadAllInboxReq,
) -> Result<Vec<String>, ApiError> {
    let ids = if let Some(explicit) = req.ids.as_deref() {
        validate_inbox_ids(explicit)?
    } else {
        let scope = req.scope.as_deref().unwrap_or("all");
        if !matches!(scope, "all" | "needs_you" | "updates") {
            return Err(inbox_validation_err(
                "scope",
                "must be all, needs_you, or updates",
            ));
        }
        let rows: Vec<InboxItemRow> = sqlx::query_as(LIST_INBOX_SQL)
            .bind(user.workspace_id)
            .bind(user.id)
            .bind(req.space_id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list inbox for read-all", e))?;
        rows.into_iter()
            .filter(|r| !r.resolved && !r.read)
            .filter(|r| {
                let ny = inbox_needs_you(&r.kind, &r.summary);
                match scope {
                    "needs_you" => ny,
                    "updates" => !ny,
                    _ => true,
                }
            })
            .map(|r| r.id)
            .collect()
    };

    if !ids.is_empty() {
        sqlx::query(
            "INSERT INTO inbox_reads (user_id, item_id, read_at) \
             SELECT $1::uuid, unnest($2::text[]), clock_timestamp() \
             ON CONFLICT (user_id, item_id) DO UPDATE SET read_at = clock_timestamp()",
        )
        .bind(user.id)
        .bind(&ids)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("read all inbox items", e))?;
    }
    Ok(ids)
}

async fn handle_unread_all_inbox_items(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let req: UnreadAllInboxReq = read_json_body(body, 256 * 1024).await?;
    let ids = validate_inbox_ids(&req.ids)?;
    if ids.is_empty() {
        return Err(inbox_validation_err(
            "ids",
            "at least one item id is required",
        ));
    }
    sqlx::query("DELETE FROM inbox_reads WHERE user_id = $1::uuid AND item_id = ANY($2::text[])")
        .bind(user.id)
        .bind(&ids)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("unread all inbox items", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// 6. Provider Sign-ins (`/api/v1/sign-ins`, `/api/v1/sign-ins/{id}`, `/api/v1/sign-ins/{id}/code`)
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct SignInRow {
    id: Uuid,
    provider: String,
    status: String,
    url: String,
    user_code: String,
    pasted_code: Option<String>,
    error: String,
    expires_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct SignInOut {
    id: Uuid,
    provider: String,
    status: String,
    url: String,
    user_code: String,
    needs_code: bool,
    error: String,
    expires_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct StartSignInIn {
    provider: String,
    #[serde(default)]
    github_workflow: bool,
}

#[derive(Deserialize)]
struct SubmitSignInCodeIn {
    code: String,
}

fn to_sign_in(s: SignInRow) -> SignInOut {
    let needs_code = (s.provider == "claude" || s.provider == "antigravity")
        && s.status == "running"
        && !s.url.is_empty()
        && s.pasted_code.is_none();
    SignInOut {
        id: s.id,
        provider: s.provider,
        status: s.status,
        url: s.url,
        user_code: s.user_code,
        needs_code,
        error: s.error,
        expires_at: s.expires_at,
    }
}

const EXPIRE_SIGN_INS_SQL: &str = r#"
UPDATE sign_ins SET status = 'failed', pasted_code = NULL, updated_at = now(),
  error = CASE WHEN expires_at <= now() THEN 'The sign-in timed out. Start it again.'
               ELSE 'The runner stopped during sign-in. Start it again.' END
WHERE status IN ('pending', 'running', 'verifying')
  AND (expires_at <= now()
       OR (runner_id IS NOT NULL AND runner_id <> $1))
"#;

const SIGN_IN_COLUMNS: &str =
    "id, provider, status, url, user_code, pasted_code, error, expires_at";

async fn handle_start_sign_in(
    State(state): State<AppState>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let input: StartSignInIn = read_json_body(body, 8 * 1024).await?;
    if input.github_workflow && input.provider != "github" {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "Workflow access requires GitHub sign-in.",
            "github_workflow",
        ));
    }
    if !matches!(
        input.provider.as_str(),
        "claude" | "codex" | "github" | "antigravity"
    ) {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be claude, codex, github or antigravity",
            "provider",
        ));
    }
    if secret_box_from_env()?.is_none() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "Secrets can't be stored until SECRETS_KEY is set.",
        ));
    }
    let live = state
        .node_jobs
        .pick_capable_node(user.workspace_id, vesper_node_proto::NodeJobKind::SignIn)
        .is_some();
    if !live {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "Signing in from Settings needs an active Vesper runner. Start Vesper or add the key by hand.",
        ));
    }

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin sign_in tx", e))?;
    sqlx::query(EXPIRE_SIGN_INS_SQL)
        .bind(vesper_runner::engine::signin::sign_in_driver_id())
        .execute(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("expire sign_ins", e))?;
    sqlx::query(
        "UPDATE sign_ins SET status = 'cancelled', pasted_code = NULL, updated_at = now() \
         WHERE workspace_id = $1 AND provider = $2 AND status IN ('pending', 'running', 'verifying')",
    )
    .bind(user.workspace_id)
    .bind(&input.provider)
    .execute(&mut *tx)
    .await
    .map_err(|e| ApiError::internal("cancel active sign_ins", e))?;
    let row: SignInRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO sign_ins (workspace_id, provider, requested_by, expires_at, github_workflow) \
         VALUES ($1, $2, $3, $4, $5) RETURNING {SIGN_IN_COLUMNS}"
    )))
    .bind(user.workspace_id)
    .bind(&input.provider)
    .bind(user.id)
    .bind(Utc::now() + TimeDelta::seconds(SIGN_IN_TTL_SECS))
    .bind(input.github_workflow)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| ApiError::internal("create sign_in", e))?;
    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit sign_in tx", e))?;

    Ok(json_response(StatusCode::CREATED, &to_sign_in(row)))
}

async fn handle_get_sign_in(
    State(state): State<AppState>,
    Path(id): Path<String>,
    extensions: Extensions,
) -> Handled {
    let user = acting_user(&extensions)?;
    let sign_in_id = parse_uuid_param(&id, "id", "invalid sign-in id")?;
    sqlx::query(EXPIRE_SIGN_INS_SQL)
        .bind(vesper_runner::engine::signin::sign_in_driver_id())
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("expire sign_ins", e))?;
    let row: Option<SignInRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SIGN_IN_COLUMNS} FROM sign_ins WHERE id = $1 AND workspace_id = $2"
    )))
    .bind(sign_in_id)
    .bind(user.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get sign_in", e))?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    };
    Ok(json_response(StatusCode::OK, &to_sign_in(row)))
}

async fn handle_submit_sign_in_code(
    State(state): State<AppState>,
    Path(id): Path<String>,
    extensions: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&extensions)?;
    let sign_in_id = parse_uuid_param(&id, "id", "invalid sign-in id")?;
    let input: SubmitSignInCodeIn = read_json_body(body, 16 * 1024).await?;
    let code = input.code.trim();
    if code.is_empty()
        || code.len() > 2000
        || code.chars().any(|r| (r as u32) < 0x20 || r == '\x7f')
    {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be the single-line code from the sign-in page",
            "code",
        ));
    }

    let row: Option<SignInRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE sign_ins SET pasted_code = $3, updated_at = now() \
         WHERE id = $1 AND workspace_id = $2 AND provider IN ('claude', 'antigravity') \
           AND status = 'running' AND url <> '' \
         RETURNING {SIGN_IN_COLUMNS}"
    )))
    .bind(sign_in_id)
    .bind(user.workspace_id)
    .bind(code)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("submit sign_in code", e))?;

    let Some(row) = row else {
        let exists: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM sign_ins WHERE id = $1 AND workspace_id = $2")
                .bind(sign_in_id)
                .bind(user.workspace_id)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::internal("get sign_in", e))?;
        if exists.is_none() {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "not found",
            ));
        }
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "This sign-in isn't waiting for a code any more.",
        ));
    };
    Ok(json_response(StatusCode::OK, &to_sign_in(row)))
}

async fn handle_cancel_sign_in(
    State(state): State<AppState>,
    Path(id): Path<String>,
    extensions: Extensions,
) -> Handled {
    let user = acting_user(&extensions)?;
    let sign_in_id = parse_uuid_param(&id, "id", "invalid sign-in id")?;
    let res = sqlx::query(
        "UPDATE sign_ins SET status = 'cancelled', pasted_code = NULL, updated_at = now() \
         WHERE id = $1 AND workspace_id = $2 AND status IN ('pending', 'running', 'verifying')",
    )
    .bind(sign_in_id)
    .bind(user.workspace_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("cancel sign_in", e))?;

    if res.rows_affected() == 0 {
        let exists: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM sign_ins WHERE id = $1 AND workspace_id = $2")
                .bind(sign_in_id)
                .bind(user.workspace_id)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::internal("get sign_in", e))?;
        if exists.is_none() {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "not found",
            ));
        }
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
