//! Password sign-in for the instance's owner (Go's `httpapi/owner_signin.go`).
//!
//! A fresh install is unclaimed: the first browser to open it picks a
//! username and password at setup, which claims it for good. After that,
//! login trades them for a session, and the password route changes them from
//! a signed-in browser. Setup, login and status answer browsers that aren't
//! signed in yet, so the session check skips them and each enforces what it
//! needs itself; the password change sits behind the session check.

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use serde_json::Value;
use tokio::sync::Mutex;
use vesper_core::auth::{check_password, hash_password, hash_secret};
use vesper_db::identity::{self, User};
use vesper_proto::auth::{
    AuthCredentials, AuthDeviceTokenRequest, AuthDeviceTokenResponse, AuthStatus, FIELD_LOGIN,
    FIELD_PASSWORD, MAX_AUTH_BODY, MAX_PASSWORD_LEN, MIN_PASSWORD_LEN,
};
use vesper_proto::error::ErrorCode;
use vesper_realtime::companion::{
    authenticate_device_token, is_owner_device_platform, mint_device_token,
};

use crate::AppState;
use crate::error::{ApiError, go_encode};
use crate::middleware::{companion_bearer_token, cross_origin_refused, cross_origin_write};
use crate::session::{new_session, session_cookie, session_token, valid_session};
use crate::signin::SIGN_IN_MESSAGE;

const BAD_BODY: &str = "send a JSON body with login and password";
const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
const MAX_LOGIN_FAILURES: usize = 10;

type Handled = Result<Response, ApiError>;

/// The user the local-user middleware attached; Go answers 503 without one.
fn acting_user(user: Option<axum::Extension<User>>) -> Result<User, ApiError> {
    user.map(|axum::Extension(u)| u).ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::NoUser,
            "no workspace user yet",
        )
    })
}

pub(crate) async fn status(
    State(s): State<AppState>,
    user: Option<axum::Extension<User>>,
    headers: HeaderMap,
) -> Handled {
    let u = acting_user(user)?;
    let signed_in = has_session(&s, &headers)
        .await
        .map_err(|e| ApiError::internal("auth status", e))?
        || has_owner_device_token(&s, &headers)
            .await
            .map_err(|e| ApiError::internal("auth status", e))?;
    Ok(auth_status(&u, signed_in, None))
}

/// Sets the owner's username and password: on an unclaimed install for
/// anyone (first run), on a claimed one without a password only for a
/// signed-in browser. A browser that wasn't signed in gets a session.
pub(crate) async fn setup(
    State(s): State<AppState>,
    method: Method,
    headers: HeaderMap,
    user: Option<axum::Extension<User>>,
    body: Body,
) -> Handled {
    if cross_origin_write(&method, &headers) {
        return Err(cross_origin_refused());
    }
    let u = acting_user(user)?;
    let creds = read_credentials(body).await?;
    let signed_in = has_session(&s, &headers)
        .await
        .map_err(|e| ApiError::internal("auth setup", e))?;
    let hash = hash_off_thread(creds.password).await?;
    let updated = identity::set_owner_password(&s.pool, u.id, Some(&creds.login), &hash, signed_in)
        .await
        .map_err(|e| ApiError::internal("set owner password", e))?;
    let Some(updated) = updated else {
        return Err(if u.password_set_at.is_some() {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "Vesper is already set up: sign in with your username and password",
            )
        } else {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                SIGN_IN_MESSAGE,
            )
        });
    };
    let cookie = if signed_in {
        None
    } else {
        Some(start_session(&s, &headers).await?)
    };
    Ok(auth_status(&updated, true, cookie))
}

/// Trades the owner's username and password for a session.
pub(crate) async fn login(
    State(s): State<AppState>,
    method: Method,
    headers: HeaderMap,
    user: Option<axum::Extension<User>>,
    body: Body,
) -> Handled {
    if cross_origin_write(&method, &headers) {
        return Err(cross_origin_refused());
    }
    let u = acting_user(user)?;
    let creds = decode_credentials(body).await.ok_or_else(bad_body)?;
    let wait = s.logins.wait(Instant::now()).await;
    if !wait.is_zero() {
        let mut err = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::Unauthenticated,
            "Too many failed sign-ins. Wait a few minutes, or change the password in the Vesper app (Settings → Sign-in).",
        )
        .into_response();
        err.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from(wait.as_secs().saturating_add(1)),
        );
        return Ok(err);
    }
    let ok = s
        .logins
        .check(&u, normalize_login(&creds.login), creds.password)
        .await
        .map_err(|e| ApiError::internal("check password", e))?;
    if !ok {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "That username and password don't match.",
        ));
    }
    let cookie = start_session(&s, &headers).await?;
    Ok(auth_status(&u, true, Some(cookie)))
}

/// Trades the owner's username and password for a revocable `vcd_` device
/// token (`POST /api/v1/auth/device-token`).
pub(crate) async fn device_token(
    State(s): State<AppState>,
    method: Method,
    headers: HeaderMap,
    user: Option<axum::Extension<User>>,
    body: Body,
) -> Handled {
    if cross_origin_write(&method, &headers) {
        return Err(cross_origin_refused());
    }
    let u = acting_user(user)?;
    let req = decode_device_token_request(body)
        .await
        .ok_or_else(bad_body)?;
    let wait = s.logins.wait(Instant::now()).await;
    if !wait.is_zero() {
        let mut err = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::Unauthenticated,
            "Too many failed sign-ins. Wait a few minutes, or change the password in the Vesper app (Settings → Sign-in).",
        )
        .into_response();
        err.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from(wait.as_secs().saturating_add(1)),
        );
        return Ok(err);
    }
    let ok = s
        .logins
        .check(&u, normalize_login(&req.login), req.password)
        .await
        .map_err(|e| ApiError::internal("check password", e))?;
    if !ok {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "That username and password don't match.",
        ));
    }

    let platform = match req.platform.trim().to_ascii_lowercase().as_str() {
        "desktop-owner" => "desktop-owner",
        "cli" => "cli",
        "tui" => "tui",
        _ => "macos-owner",
    };
    let trimmed_name = req.device_name.trim();
    let device_name = if trimmed_name.is_empty() {
        if matches!(platform, "cli" | "tui") {
            "vesper-tui"
        } else {
            "Vesper Mac"
        }
    } else {
        trimmed_name
    };

    let (dev, token) = mint_device_token(&s.pool, u.id, device_name, platform)
        .await
        .map_err(|e| ApiError::internal("mint owner device token", e))?;
    let out = AuthDeviceTokenResponse {
        device_id: dev.id.to_string(),
        device_name: dev.name,
        platform: dev.platform,
        device_token: token,
        login: u.login.unwrap_or_default(),
    };
    let encoded = go_encode(&out).map_err(|e| ApiError::internal("encode device token", e))?;
    Ok((
        StatusCode::CREATED,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        encoded,
    )
        .into_response())
}

/// Changes the owner's username and password. It sits behind the session
/// check, so the caller is signed in; every other browser session is signed
/// out with the old password, and the caller's own keeps working.
pub(crate) async fn change_password(
    State(s): State<AppState>,
    headers: HeaderMap,
    user: Option<axum::Extension<User>>,
    body: Body,
) -> Handled {
    let u = acting_user(user)?;
    let creds = read_credentials(body).await?;
    let hash = hash_off_thread(creds.password).await?;
    let keep = session_token(&headers);
    let failed = |e: sqlx::Error| ApiError::internal("change owner password", e);
    let mut tx = s.pool.begin().await.map_err(failed)?;
    let updated = identity::change_owner_password(&mut *tx, u.id, Some(&creds.login), &hash)
        .await
        .map_err(failed)?;
    let Some(updated) = updated else {
        // Dropping the transaction rolls it back.
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "No owner password is set yet: set one first.",
        ));
    };
    identity::delete_browser_sessions_except(&mut *tx, &hash_secret(&keep))
        .await
        .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(auth_status(&updated, true, None))
}

/// Whether the request comes from a signed-in browser.
async fn has_session(s: &AppState, headers: &HeaderMap) -> Result<bool, sqlx::Error> {
    if s.anonymous_api {
        return Ok(true);
    }
    valid_session(&s.pool, &session_token(headers)).await
}

/// Whether the request carries an active owner-scoped `Bearer vcd_…` token.
async fn has_owner_device_token(s: &AppState, headers: &HeaderMap) -> Result<bool, sqlx::Error> {
    let Some(token) = companion_bearer_token(headers) else {
        return Ok(false);
    };
    let dev = authenticate_device_token(&s.pool, &token).await?;
    Ok(dev.is_some_and(|d| is_owner_device_platform(&d.platform)))
}

async fn start_session(s: &AppState, headers: &HeaderMap) -> Result<HeaderValue, ApiError> {
    let token = new_session(&s.pool)
        .await
        .map_err(|e| ApiError::internal("start session", e))?;
    session_cookie(&token, headers).ok_or_else(|| ApiError::internal("start session", "cookie"))
}

/// argon2id takes tens of milliseconds of CPU; keep it off the async workers.
async fn hash_off_thread(password: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| ApiError::internal("hash password", e))?
        .map_err(|e| ApiError::internal("hash password", e))
}

/// Go's `writeAuthStatus`, with the session cookie when one was started.
fn auth_status(u: &User, signed_in: bool, cookie: Option<HeaderValue>) -> Response {
    let st = AuthStatus {
        claimed: u.claimed_at.is_some(),
        password_set: u.password_set_at.is_some(),
        signed_in,
        login: if signed_in {
            u.login.clone().unwrap_or_default()
        } else {
            String::new()
        },
    };
    let body = match go_encode(&st) {
        Ok(body) => body,
        Err(e) => return ApiError::internal("encode auth status", e).into_response(),
    };
    let mut resp = (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        body,
    )
        .into_response();
    if let Some(cookie) = cookie {
        resp.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    resp
}

fn normalize_login(s: &str) -> String {
    s.trim().to_lowercase()
}

fn bad_body() -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, BAD_BODY)
}

/// Decodes and validates a new username and password, naming the offending
/// field on failure.
async fn read_credentials(body: Body) -> Result<AuthCredentials, ApiError> {
    let mut c = decode_credentials(body).await.ok_or_else(bad_body)?;
    c.login = normalize_login(&c.login);
    let login_ok = (1..=64).contains(&c.login.len())
        && c.login
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._@-".contains(&b));
    if !login_ok {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "use 1 to 64 letters, digits, or . _ @ -",
            FIELD_LOGIN,
        ));
    }
    if !(MIN_PASSWORD_LEN..=MAX_PASSWORD_LEN).contains(&c.password.chars().count()) {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("use {MIN_PASSWORD_LEN} to {MAX_PASSWORD_LEN} characters"),
            FIELD_PASSWORD,
        ));
    }
    Ok(c)
}

async fn read_bounded_json_value(body: Body) -> Option<Value> {
    let mut buf = Vec::new();
    let mut stream = body.into_data_stream();
    while buf.len() < MAX_AUTH_BODY {
        match stream.next().await {
            Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
            Some(Err(_)) => return None,
            None => break,
        }
    }
    buf.truncate(MAX_AUTH_BODY);
    serde_json::Deserializer::from_slice(&buf)
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// Decodes credentials the way Go's `json.NewDecoder(MaxBytesReader(body,
/// 4 KiB)).Decode` does: the first JSON value in the first 4 KiB (anything
/// after it is ignored), `null` as empty credentials, keys matched
/// case-insensitively and null fields left empty. `None` when Go's decode
/// would fail.
async fn decode_credentials(body: Body) -> Option<AuthCredentials> {
    let value = read_bounded_json_value(body).await?;
    let mut creds = AuthCredentials::default();
    match value {
        Value::Null => {}
        Value::Object(fields) => {
            for (key, v) in fields {
                let slot = if key.eq_ignore_ascii_case("login") {
                    &mut creds.login
                } else if key.eq_ignore_ascii_case("password") {
                    &mut creds.password
                } else {
                    continue;
                };
                match v {
                    Value::String(s) => *slot = s,
                    Value::Null => {}
                    _ => return None,
                }
            }
        }
        _ => return None,
    }
    Some(creds)
}

async fn decode_device_token_request(body: Body) -> Option<AuthDeviceTokenRequest> {
    let value = read_bounded_json_value(body).await?;
    let mut req = AuthDeviceTokenRequest::default();
    match value {
        Value::Null => {}
        Value::Object(fields) => {
            for (key, v) in fields {
                let slot = if key.eq_ignore_ascii_case("login") {
                    &mut req.login
                } else if key.eq_ignore_ascii_case("password") {
                    &mut req.password
                } else if key.eq_ignore_ascii_case("device_name") {
                    &mut req.device_name
                } else if key.eq_ignore_ascii_case("platform") {
                    &mut req.platform
                } else {
                    continue;
                };
                match v {
                    Value::String(s) => *slot = s,
                    Value::Null => {}
                    _ => return None,
                }
            }
        }
        _ => return None,
    }
    Some(req)
}

/// Throttles password guesses. Requests arrive through the web proxy, so
/// the client address isn't the browser's: the limit is global, which suits
/// one owner. Checks run one at a time so parallel guesses can't multiply
/// argon2's memory or slip past the count.
#[derive(Default)]
pub(crate) struct LoginLimiter {
    failures: Mutex<Vec<Instant>>,
}

impl LoginLimiter {
    /// How long until another attempt is allowed; zero means now.
    async fn wait(&self, now: Instant) -> Duration {
        let mut failures = self.failures.lock().await;
        prune(&mut failures, now);
        if failures.len() < MAX_LOGIN_FAILURES {
            return Duration::ZERO;
        }
        failures.first().map_or(Duration::ZERO, |f| {
            (*f + LOGIN_FAILURE_WINDOW).saturating_duration_since(now)
        })
    }

    /// Verifies the owner's credentials and records a failure. It always
    /// hashes, so a wrong username takes as long as a wrong password.
    async fn check(&self, u: &User, login: String, password: String) -> Result<bool, String> {
        let mut failures = self.failures.lock().await;
        let hash = u.password_hash.clone();
        let password_ok = tokio::task::spawn_blocking(move || check_password(&hash, &password))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let login_ok = u
            .login
            .as_deref()
            .is_some_and(|l| constant_time_eq(l.as_bytes(), login.as_bytes()));
        if u.password_set_at.is_some() && login_ok && password_ok {
            failures.clear();
            return Ok(true);
        }
        failures.push(Instant::now());
        Ok(false)
    }
}

fn prune(failures: &mut Vec<Instant>, now: Instant) {
    let expired = failures
        .iter()
        .take_while(|f| now.saturating_duration_since(**f) >= LOGIN_FAILURE_WINDOW)
        .count();
    failures.drain(..expired);
}

/// Go's `subtle.ConstantTimeCompare`: lengths may leak, contents don't.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn decode(body: &str) -> Option<AuthCredentials> {
        decode_credentials(Body::from(body.to_owned())).await
    }

    #[tokio::test]
    async fn decodes_like_go() {
        let c = decode(r#" {"LOGIN":"a","Password":"b","x":1} trailing junk"#)
            .await
            .unwrap();
        assert_eq!((c.login.as_str(), c.password.as_str()), ("a", "b"));
        let c = decode("null").await.unwrap();
        assert_eq!(c, AuthCredentials::default());
        let c = decode(r#"{"login":null}"#).await.unwrap();
        assert_eq!(c.login, "");
        for bad in ["", "{", "[]", r#"{"login":5}"#, r#""str""#] {
            assert!(decode(bad).await.is_none(), "{bad:?}");
        }
        // The value has to fit in the first 4 KiB.
        let long = format!(r#"{{"login":"{}"}}"#, "a".repeat(MAX_AUTH_BODY));
        assert!(decode(&long).await.is_none());
        let padded = format!(r#"{{"login":"a"}}{}"#, " ".repeat(2 * MAX_AUTH_BODY));
        assert_eq!(decode(&padded).await.unwrap().login, "a");
    }

    #[tokio::test]
    async fn limiter_window() {
        let l = LoginLimiter::default();
        let now = Instant::now();
        assert!(l.wait(now).await.is_zero());
        {
            let mut f = l.failures.lock().await;
            f.extend(std::iter::repeat_n(now, MAX_LOGIN_FAILURES));
        }
        let w = l.wait(now).await;
        assert_eq!(w, LOGIN_FAILURE_WINDOW);
        assert!(l.wait(now + LOGIN_FAILURE_WINDOW).await.is_zero());
    }

    #[test]
    fn constant_time() {
        assert!(constant_time_eq(b"liam", b"liam"));
        assert!(!constant_time_eq(b"liam", b"lian"));
        assert!(!constant_time_eq(b"liam", b"lia"));
    }

    #[tokio::test]
    async fn decodes_device_token_request() {
        let req = decode_device_token_request(Body::from(
            r#"{"login":"liam","password":"secret","device_name":"Studio Mac","platform":"desktop-owner"}"#,
        ))
        .await
        .unwrap();
        assert_eq!(req.login, "liam");
        assert_eq!(req.password, "secret");
        assert_eq!(req.device_name, "Studio Mac");
        assert_eq!(req.platform, "desktop-owner");

        assert!(
            decode_device_token_request(Body::from("not json"))
                .await
                .is_none()
        );
        assert!(
            decode_device_token_request(Body::from(r#"{"device_name":123}"#))
                .await
                .is_none()
        );
    }
}
