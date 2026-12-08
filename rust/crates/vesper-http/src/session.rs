//! Browser sign-in codes and sessions, ported from `server/internal/auth`
//! (`browser.go`) plus the cookie handling in `httpapi/signin.go`. Codes and
//! tokens are stored as SHA-256 hashes ([`vesper_core::auth::hash_secret`]),
//! so a session minted by either server works on the other.

use std::fmt;

use axum::http::{HeaderMap, HeaderValue, header};
use chrono::{TimeDelta, Utc};
use sqlx::PgPool;
use vesper_core::auth::{
    AuthError, SESSION_COOKIE, SESSION_TTL, SIGN_IN_CODE_TTL, hash_secret, random_secret,
};
use vesper_db::identity;

/// Why a code or session couldn't be minted or checked.
#[derive(Debug)]
pub enum SessionError {
    /// The code is unknown, spent or expired (Go's `ErrBadSignInCode`).
    BadSignInCode,
    Random(AuthError),
    Db(sqlx::Error),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadSignInCode => f.write_str("auth: invalid or expired sign-in code"),
            Self::Random(e) => e.fmt(f),
            Self::Db(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<sqlx::Error> for SessionError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e)
    }
}

impl From<AuthError> for SessionError {
    fn from(e: AuthError) -> Self {
        Self::Random(e)
    }
}

fn expires_in(ttl: std::time::Duration) -> chrono::DateTime<Utc> {
    Utc::now() + TimeDelta::from_std(ttl).unwrap_or(TimeDelta::MAX)
}

/// Mints a one-time code for a sign-in link, first clearing expired ones.
/// The plaintext is returned once; only its hash is stored.
pub async fn new_sign_in_code(pool: &PgPool) -> Result<String, SessionError> {
    identity::delete_expired_browser_sign_in_codes(pool).await?;
    let code = random_secret()?;
    identity::create_browser_sign_in_code(pool, &hash_secret(&code), expires_in(SIGN_IN_CODE_TTL))
        .await?;
    Ok(code)
}

/// Spends a sign-in code on a new session and returns its token.
pub async fn redeem_sign_in_code(pool: &PgPool, code: &str) -> Result<String, SessionError> {
    if code.is_empty() {
        return Err(SessionError::BadSignInCode);
    }
    if identity::redeem_browser_sign_in_code(pool, &hash_secret(code))
        .await?
        .is_none()
    {
        return Err(SessionError::BadSignInCode);
    }
    new_session(pool).await
}

/// Starts a browser session and returns the token for its cookie. Callers
/// must already have proved the browser is the person.
pub async fn new_session(pool: &PgPool) -> Result<String, SessionError> {
    let token = random_secret()?;
    identity::create_browser_session(pool, &hash_secret(&token), expires_in(SESSION_TTL)).await?;
    Ok(token)
}

/// Whether `token` belongs to an unexpired session. Recording use is
/// best-effort and throttled to once a minute, as in Go.
pub async fn valid_session(pool: &PgPool, token: &str) -> Result<bool, sqlx::Error> {
    if token.is_empty() {
        return Ok(false);
    }
    let Some(row) = identity::get_browser_session(pool, &hash_secret(token)).await? else {
        return Ok(false);
    };
    if Utc::now() - row.last_used_at > TimeDelta::minutes(1) {
        let _ = identity::touch_browser_session(pool, &row.token_hash).await;
    }
    Ok(true)
}

/// The session cookie's value, or "" (Go's `r.Cookie(auth.SessionCookie)`:
/// the first well-formed `vesper_session` across every Cookie header).
pub fn session_token(headers: &HeaderMap) -> String {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name.trim() == SESSION_COOKIE).then_some(value)
        })
        .find_map(cookie_value)
        .unwrap_or_default()
}

/// Go's `parseCookieValue(raw, true)`: strips one pair of double quotes and
/// refuses bytes a cookie value can't hold.
fn cookie_value(raw: &str) -> Option<String> {
    let v = raw
        .strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .unwrap_or(raw);
    v.bytes()
        .all(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b';' && b != b'\\')
        .then(|| v.to_owned())
}

/// The `Set-Cookie` header Go's `setSessionCookie` writes. SameSite=Strict:
/// every API call is a same-origin fetch, and no other site should be able
/// to make the browser send it. Secure only behind an HTTPS proxy: this
/// server doesn't terminate TLS itself in Phase 0.
pub fn session_cookie(token: &str, headers: &HeaderMap) -> Option<HeaderValue> {
    let expires = expires_in(SESSION_TTL).format("%a, %d %b %Y %H:%M:%S GMT");
    let secure = headers
        .get("X-Forwarded-Proto")
        .is_some_and(|v| v.as_bytes() == b"https");
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={token}; Path=/; Expires={expires}; HttpOnly{secure}; SameSite=Strict"
    ))
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(cookies: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for c in cookies {
            h.append(header::COOKIE, HeaderValue::from_str(c).unwrap());
        }
        h
    }

    #[test]
    fn reads_the_first_valid_session_cookie() {
        assert_eq!(session_token(&headers(&[])), "");
        assert_eq!(
            session_token(&headers(&["a=1; vesper_session=tok; vesper_session=other"])),
            "tok"
        );
        assert_eq!(
            session_token(&headers(&["a=1", "vesper_session=\"quoted\""])),
            "quoted"
        );
        assert_eq!(
            session_token(&headers(&["vesper_session=bad\\value; vesper_session=ok"])),
            "ok"
        );
    }

    #[test]
    fn cookie_attributes_match_go() {
        let plain = session_cookie("tok", &HeaderMap::new()).unwrap();
        let s = plain.to_str().unwrap();
        assert!(s.starts_with("vesper_session=tok; Path=/; Expires="), "{s}");
        assert!(s.ends_with(" GMT; HttpOnly; SameSite=Strict"), "{s}");
        let mut h = HeaderMap::new();
        h.insert("X-Forwarded-Proto", HeaderValue::from_static("https"));
        let s = session_cookie("tok", &h).unwrap();
        assert!(
            s.to_str()
                .unwrap()
                .ends_with("; HttpOnly; Secure; SameSite=Strict")
        );
    }
}
