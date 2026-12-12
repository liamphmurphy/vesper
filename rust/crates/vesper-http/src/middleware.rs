//! Go's `requestLog`, `signedIn` and `localUser` middleware
//! (`httpapi/server.go`, `signin.go`), with the companion bearer-token
//! helpers from `companion.go`.

use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use uuid::Uuid;
use vesper_proto::auth::{
    AUTH_DEVICE_TOKEN_PATH, AUTH_LOGIN_PATH, AUTH_SETUP_PATH, AUTH_STATUS_PATH,
};
use vesper_proto::error::ErrorCode;
use vesper_proto::health::HEALTH_PATH;
use vesper_realtime::companion::{
    DEVICE_TOKEN_PREFIX, authenticate_device_token, is_owner_device_platform,
};

use crate::AppState;
use crate::error::ApiError;
use crate::session::{session_token, valid_session};
use crate::signin::{SIGN_IN_MESSAGE, SIGN_IN_PATH};

// Paths of routes that arrive in Phase 3 but whose auth treatment must
// already match Go's, so a request for them is refused or let through the
// same way on either server.
const COMPANION_PAIR_PATH: &str = "/api/v1/companion/pair";
const CLI_AUTH_START_PATH: &str = "/api/v1/cli-auth/start";
const CLI_AUTH_POLL_PREFIX: &str = "/api/v1/cli-auth/poll/";
const CONNECTOR_CALLBACK_PATH: &str = "/api/v1/connector-oauth/callback";
const AGENT_API_PREFIX: &str = "/api/v1/agent/";
const RUNNER_NODES_API_PREFIX: &str = "/api/v1/runner-nodes/";
const BROWSER_EXTENSION_PREFIX: &str = "/api/v1/browser-extension/";
const AUTOMATION_WEBHOOK_PREFIX: &str = "/api/v1/webhooks/triggers/";

/// The request path percent-decoded, as Go's `r.URL.Path` is. The auth
/// checks match on it so `%2e%2e` tricks see what Go sees.
#[derive(Debug, Clone)]
pub(crate) struct DecodedPath(pub String);

/// Marks a request authenticated by a paired device's bearer token (Go's
/// `withCompanionAuth`), for handlers that treat companions differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompanionAuth {
    pub device_id: Uuid,
    pub owner_scope: bool,
}

fn path_of(req: &Request) -> String {
    req.extensions()
        .get::<DecodedPath>()
        .map_or_else(|| req.uri().path().to_owned(), |p| p.0.clone())
}

/// Logs one line per request (Go's `requestLog`). Outermost, so it also
/// decodes the path for the layers inside it; Go's server refuses a path
/// with a bad escape before any handler runs, with no log line.
pub(crate) async fn request_log(mut req: Request, next: Next) -> Response {
    let Some(path) = percent_decode(req.uri().path()) else {
        return (
            StatusCode::BAD_REQUEST,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CONNECTION, "close"),
            ],
            "400 Bad Request",
        )
            .into_response();
    };
    req.extensions_mut().insert(DecodedPath(path.clone()));
    let method = req.method().clone();
    let start = Instant::now();
    let resp = next.run(req).await;
    // Go logs when the handler returns, which for /events is when the
    // stream ends; here the line is written once the headers are ready.
    tracing::info!(
        method = %method,
        path = %path,
        status = resp.status().as_u16(),
        ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        "http"
    );
    resp
}

/// Refuses person-facing requests from anything but a signed-in browser
/// (or a paired device). Agent containers can reach the API, so arriving
/// isn't proof of being the person.
pub(crate) async fn signed_in(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let path = path_of(&req);
    if !person_facing(&path) {
        return next.run(req).await;
    }
    if cross_origin_write(req.method(), req.headers()) {
        return cross_origin_refused().into_response();
    }
    if s.anonymous_api {
        return next.run(req).await;
    }
    if let Some(bearer) = companion_bearer_token(req.headers()) {
        return companion(s, bearer, path, req, next).await;
    }
    match valid_session(&s.pool, &session_token(req.headers())).await {
        Ok(true) => next.run(req).await,
        Ok(false) => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            SIGN_IN_MESSAGE,
        )
        .into_response(),
        Err(e) => ApiError::internal("browser session lookup", e).into_response(),
    }
}

async fn companion(
    s: AppState,
    bearer: String,
    path: String,
    mut req: Request,
    next: Next,
) -> Response {
    let dev = match authenticate_device_token(&s.pool, &bearer).await {
        Ok(dev) => dev,
        Err(e) => return ApiError::internal("companion device token lookup", e).into_response(),
    };
    let cli_device = dev
        .as_ref()
        .is_some_and(|d| d.platform == "cli" || d.platform == "tui");
    let owner_device = dev
        .as_ref()
        .is_some_and(|d| is_owner_device_platform(&d.platform));
    if !cli_device && !owner_device && !s.companion_enabled {
        return forbidden("companion access is disabled").into_response();
    }
    let Some(dev) = dev else {
        return ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "paired device token is invalid or revoked",
        )
        .into_response();
    };
    if owner_device {
        if owner_device_route_blocked(&path) {
            return forbidden(
                "owner device tokens cannot change the owner password or redeem browser sign-in codes",
            )
            .into_response();
        }
    } else if companion_route_blocked(&path) {
        return forbidden("companion devices are not permitted to access this endpoint")
            .into_response();
    }
    req.extensions_mut().insert(CompanionAuth {
        device_id: dev.id,
        owner_scope: owner_device,
    });
    next.run(req).await
}

/// Attaches the acting user to every API request (Go's `localUser`): there
/// is one person, the workspace's first user.
pub(crate) async fn local_user(
    State(s): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = path_of(&req);
    if path == HEALTH_PATH
        || !path.starts_with("/api/")
        || path.starts_with(AGENT_API_PREFIX)
        || path.starts_with(RUNNER_NODES_API_PREFIX)
    {
        return next.run(req).await;
    }
    match vesper_db::identity::get_local_user(&s.pool).await {
        Ok(Some(user)) => {
            // Go's auth.WithUser also makes the user the knowledge viewer
            // (pageview.Person), so their private pages are visible to them.
            let id = user.id;
            req.extensions_mut().insert(user);
            vesper_core::pageview::person(id, next.run(req)).await
        }
        Ok(None) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::NoUser,
            "no workspace user yet: restart the API to seed one",
        )
        .into_response(),
        Err(e) => ApiError::internal("local user lookup", e).into_response(),
    }
}

/// Whether a path serves the person's browser, as opposed to agents (bearer
/// tokens on /mcp and /api/v1/agent/), probes, sign-in itself and the
/// connector OAuth callback (a cross-site redirect, so it arrives without
/// the SameSite=Strict cookie; its one-time state protects it).
pub(crate) fn person_facing(path: &str) -> bool {
    if path == "/events" {
        return true;
    }
    if !path.starts_with("/api/") {
        return false;
    }
    let open = [
        HEALTH_PATH,
        SIGN_IN_PATH,
        AUTH_STATUS_PATH,
        AUTH_SETUP_PATH,
        AUTH_LOGIN_PATH,
        AUTH_DEVICE_TOKEN_PATH,
        COMPANION_PAIR_PATH,
        CLI_AUTH_START_PATH,
        CONNECTOR_CALLBACK_PATH,
    ];
    let open_prefixes = [
        CLI_AUTH_POLL_PREFIX,
        AGENT_API_PREFIX,
        RUNNER_NODES_API_PREFIX,
        // The built-in browser: its own bearer token, not a session.
        BROWSER_EXTENSION_PREFIX,
        // Local/Tailscale automation webhooks carry X-Vesper-Webhook-Secret.
        AUTOMATION_WEBHOOK_PREFIX,
    ];
    !(open.contains(&path) || open_prefixes.iter().any(|p| path.starts_with(p)))
}

/// A state-changing request a browser made for another origin.
/// SameSite=Strict stops other sites, not other origins on the same site: a
/// playground is served from this host on another port, runs code an agent
/// wrote, and the browser sends it the session cookie. Callers that don't
/// send Sec-Fetch-Site (curl, the CLI, agents) aren't browsers driven by a page.
pub(crate) fn cross_origin_write(method: &Method, headers: &HeaderMap) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    let site = headers
        .get("Sec-Fetch-Site")
        .map(|v| v.as_bytes())
        .unwrap_or_default();
    !site.is_empty() && site != b"same-origin" && site != b"none"
}

pub(crate) fn cross_origin_refused() -> ApiError {
    forbidden("cross-origin writes are refused")
}

fn forbidden(message: &str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
}

/// A `Bearer vcd_…` device token from the Authorization header.
pub(crate) fn companion_bearer_token(headers: &HeaderMap) -> Option<String> {
    let h = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let scheme = h.get(..7)?;
    if h.len() <= 7 || !scheme.eq_ignore_ascii_case("Bearer ") {
        return None;
    }
    let token = h.get(7..)?.trim();
    token
        .starts_with(DEVICE_TOKEN_PREFIX)
        .then(|| token.to_owned())
}

/// High-privilege, exfiltration, credential or desktop-only surfaces a
/// paired mobile companion token must never reach.
const COMPANION_BLOCKED_PREFIXES: &[&str] = &[
    "/api/v1/instance",
    "/api/v1/wiki/export",
    "/api/v1/wiki/import",
    "/api/v1/memories/export",
    "/api/v1/memories/import",
    "/api/v1/secrets",
    "/api/v1/api-secrets",
    "/api/v1/api-secret-approvals",
    "/api/v1/api-secret-proposals",
    "/api/v1/user-secrets",
    "/api/v1/mail/account",
    "/api/v1/connectors",
    "/api/v1/connector-approvals",
    "/api/v1/connector-proposals",
    "/api/v1/companion/pairing-code",
    "/api/v1/companion/devices",
    "/api/v1/companion/apns",
    "/api/v1/sign-in",
    "/api/v1/sign-ins",
    "/api/v1/auth",
    "/api/v1/auth-profiles",
    "/api/v1/browser-extension-token",
    "/api/v1/runner",
    "/api/v1/vm-deps",
    "/api/v1/vm-dependency-requests",
    "/api/v1/repository-push-policies",
    "/api/v1/knowledge/folder-syncs",
    "/api/v1/knowledge/imports",
    "/api/v1/local-models",
    "/api/v1/automations/triggers",
    "/api/v1/custom-apps",
    "/api/v1/http",
    "/api/v1/browser-copilot",
    "/api/v1/db-studio",
];

fn has_path_prefix(clean: &str, prefix: &str) -> bool {
    clean
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Browser-session-exclusive credential rotation and sign-in redemption routes
/// that even owner-scoped desktop `vcd_` tokens must never reach.
fn owner_device_route_blocked(raw_path: &str) -> bool {
    let p = clean_path(&format!("/{raw_path}")).to_lowercase();
    has_path_prefix(&p, "/api/v1/auth/password") || has_path_prefix(&p, "/api/v1/sign-in")
}

/// Go's `companionRouteBlocked`.
pub(crate) fn companion_route_blocked(raw_path: &str) -> bool {
    let p = clean_path(&format!("/{raw_path}")).to_lowercase();
    if COMPANION_BLOCKED_PREFIXES
        .iter()
        .any(|prefix| has_path_prefix(&p, prefix))
    {
        return true;
    }
    // Media provider API key mutations: /api/v1/media/providers/{id}/secret
    if has_path_prefix(&p, "/api/v1/media/providers")
        && (p.ends_with("/secret") || p.contains("/secret/"))
    {
        return true;
    }
    // Chat-scoped API secret and connector management.
    if has_path_prefix(&p, "/api/v1/chats")
        && [
            "/api-secrets",
            "/api-secret-approvals",
            "/api-secret-proposals",
            "/connector-approvals",
            "/connector-proposals",
        ]
        .iter()
        .any(|s| p.contains(s))
    {
        return true;
    }
    // Local-only privacy lock toggles.
    p.ends_with("/local-only")
}

/// Go's `path.Clean` for a rooted path: collapses slashes, drops `.`,
/// resolves `..` (never above the root) and strips a trailing slash.
fn clean_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Percent-decodes a request path as Go's URL parser does; `None` for a
/// malformed escape. Invalid UTF-8 after decoding is replaced, since a
/// Rust string can't hold it.
fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if !bytes.contains(&b'%') {
        return Some(path.to_owned());
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let s = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(s, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn person_facing_matches_go() {
        for p in [
            "/events",
            "/api/v1/bootstrap",
            "/api/v1/auth/password",
            "/api/v1/agent",
        ] {
            assert!(person_facing(p), "{p}");
        }
        for p in [
            "/",
            "/sign-in",
            "/mcp",
            "/api/v1/health",
            "/api/v1/sign-in",
            "/api/v1/auth/status",
            "/api/v1/auth/setup",
            "/api/v1/auth/login",
            "/api/v1/auth/device-token",
            "/api/v1/companion/pair",
            "/api/v1/cli-auth/start",
            "/api/v1/cli-auth/poll/x",
            "/api/v1/connector-oauth/callback",
            "/api/v1/agent/tools/whoami",
            "/api/v1/browser-extension/x",
            "/api/v1/webhooks/triggers/x",
        ] {
            assert!(!person_facing(p), "{p}");
        }
    }

    #[test]
    fn bearer_tokens() {
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::AUTHORIZATION, HeaderValue::from_str(v).unwrap());
            m
        };
        assert_eq!(
            companion_bearer_token(&h("  bEaReR  vcd_abc ")).as_deref(),
            Some("vcd_abc")
        );
        assert_eq!(companion_bearer_token(&h("Bearer other")), None);
        assert_eq!(companion_bearer_token(&h("Bearer ")), None);
        assert_eq!(companion_bearer_token(&HeaderMap::new()), None);
    }

    #[test]
    fn companion_blocks_like_go() {
        for p in [
            "/api/v1/auth/password",
            "/api/v1/AUTH",
            "/api/v1/chats/../secrets/x",
            "/api/v1/media/providers/g/secret",
            "/api/v1/chats/1/connector-approvals",
            "/api/v1/spaces/1/local-only",
        ] {
            assert!(companion_route_blocked(p), "{p}");
        }
        for p in ["/api/v1/chats/1", "/api/v1/authx", "/events"] {
            assert!(!companion_route_blocked(p), "{p}");
        }
    }

    #[test]
    fn owner_device_blocks_only_password_and_sign_in() {
        for p in [
            "/api/v1/auth/password",
            "/api/v1/AUTH/PASSWORD",
            "/api/v1/chats/../auth/password",
            "/api/v1/sign-in",
        ] {
            assert!(owner_device_route_blocked(p), "{p}");
        }
        for p in [
            "/api/v1/secrets",
            "/api/v1/api-secrets",
            "/api/v1/companion/devices",
            "/api/v1/companion/pairing-code",
            "/api/v1/runner/test-environments",
            "/api/v1/sign-ins",
            "/events",
        ] {
            assert!(!owner_device_route_blocked(p), "{p}");
        }
    }

    #[test]
    fn clean_and_decode() {
        assert_eq!(clean_path("//a/./b/../c/"), "/a/c");
        assert_eq!(clean_path("/../.."), "/");
        assert_eq!(
            percent_decode("/api/v1/agent/%2e%2e/x").as_deref(),
            Some("/api/v1/agent/../x")
        );
        assert_eq!(percent_decode("/a%zz"), None);
        assert_eq!(percent_decode("/a%2"), None);
    }

    #[test]
    fn cross_origin_writes() {
        let h = |site: &str| {
            let mut m = HeaderMap::new();
            m.insert("Sec-Fetch-Site", HeaderValue::from_str(site).unwrap());
            m
        };
        assert!(cross_origin_write(&Method::PUT, &h("same-site")));
        assert!(cross_origin_write(&Method::POST, &h("cross-site")));
        assert!(!cross_origin_write(&Method::POST, &h("same-origin")));
        assert!(!cross_origin_write(&Method::POST, &h("none")));
        assert!(!cross_origin_write(&Method::POST, &HeaderMap::new()));
        assert!(!cross_origin_write(&Method::GET, &h("cross-site")));
    }
}
