//! Browser ceremonies for the single remote owner. Only the opaque cookie
//! leaves the server alongside the WebAuthn public options. Restarting the
//! single control plane discards outstanding ceremonies.
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Extension, Json, Router,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, Method, StatusCode, header},
    response::IntoResponse,
    routing::post,
};
use sqlx::types::Json as DbJson;
use tokio::sync::Mutex;
use vesper_core::auth::{hash_secret, random_secret};
use vesper_db::identity::User;
use vesper_proto::error::ErrorCode;
use webauthn_rs::prelude::*;

use super::{Handled, auth_status, start_session};
use crate::{
    AppState,
    error::ApiError,
    middleware::{cross_origin_refused, cross_origin_write},
    session::{session_token, valid_session},
};

#[cfg(test)]
mod tests;

pub(crate) const LOGIN_START: &str = "/api/v1/auth/passkeys/login/start";
pub(crate) const LOGIN_FINISH: &str = "/api/v1/auth/passkeys/login/finish";
const SECURE_COOKIE: &str = "__Host-vesper_passkey=";
// Safari rejects Secure cookies on plain-http localhost, so the loopback
// development origin gets an unprefixed name instead.
const LOOPBACK_COOKIE: &str = "vesper_passkey=";
const TTL: Duration = Duration::from_secs(120);

enum Ceremony {
    Enroll(PasskeyRegistration),
    Login(PasskeyAuthentication, Vec<Passkey>),
}

struct Pending {
    token: String,
    owner: Uuid,
    session: Option<[u8; 32]>,
    expires: Instant,
    ceremony: Ceremony,
}

type Challenges = Arc<Mutex<VecDeque<Pending>>>;

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/passkeys/enroll/start", post(start::<true>))
        .route("/api/v1/auth/passkeys/enroll/finish", post(finish::<true>))
        .route(LOGIN_START, post(start::<false>))
        .route(LOGIN_FINISH, post(finish::<false>))
        .layer(Extension(Challenges::default()))
}

fn denied() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthenticated,
        "Passkey verification failed. Start again.",
    )
}

fn storage(err: sqlx::Error) -> ApiError {
    ApiError::internal("owner passkey", err)
}

struct Context {
    webauthn: Webauthn,
    rp: String,
    session: Option<[u8; 32]>,
    /// False only for the `http://localhost` development origin.
    secure: bool,
}

impl Context {
    fn cookie_prefix(&self) -> &'static str {
        if self.secure {
            SECURE_COOKIE
        } else {
            LOOPBACK_COOKIE
        }
    }
}

/// WebAuthn needs a secure context; browsers treat `localhost` as one, so it
/// is the only plain-http host accepted (an IP literal can't be an rp id).
fn is_secure_origin(url: &Url) -> Option<bool> {
    match (url.scheme(), url.domain()) {
        ("https", Some(_)) => Some(true),
        ("http", Some("localhost")) => Some(false),
        _ => None,
    }
}

async fn context(s: &AppState, headers: &HeaderMap, enroll: bool) -> Result<Context, ApiError> {
    let url = Url::parse(&s.public_url).map_err(|_| cross_origin_refused())?;
    let rp = url.domain().ok_or_else(cross_origin_refused)?;
    let secure = is_secure_origin(&url).ok_or_else(cross_origin_refused)?;
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if s.anonymous_api
        || cross_origin_write(&Method::POST, headers)
        || origins.next().map(|v| v.as_bytes())
            != Some(url.origin().ascii_serialization().as_bytes())
        || origins.next().is_some()
    {
        return Err(cross_origin_refused());
    }
    let webauthn = WebauthnBuilder::new(rp, &url)
        .and_then(|b| b.rp_name("Vesper").timeout(TTL).build())
        .map_err(|_| cross_origin_refused())?;
    let session = if enroll {
        let token = session_token(headers);
        if !valid_session(&s.pool, &token).await.map_err(storage)? {
            return Err(denied());
        }
        Some(hash_secret(&token))
    } else {
        None
    };
    Ok(Context {
        webauthn,
        rp: rp.to_owned(),
        session,
        secure,
    })
}

async fn start<const ENROLL: bool>(
    State(s): State<AppState>,
    Extension(user): Extension<User>,
    Extension(all): Extension<Challenges>,
    headers: HeaderMap,
) -> Handled {
    let cx = context(&s, &headers, ENROLL).await?;
    let keys: Vec<Passkey> = sqlx::query_scalar::<_, DbJson<Passkey>>(
        "SELECT passkey FROM owner_passkeys WHERE user_id=$1 AND rp_id=$2",
    )
    .bind(user.id)
    .bind(&cx.rp)
    .fetch_all(&s.pool)
    .await
    .map_err(storage)?
    .into_iter()
    .map(|k| k.0)
    .collect();
    let (mut response, ceremony) = if ENROLL {
        let exclude = keys.iter().map(|k| k.cred_id().clone()).collect();
        let (options, state) = cx
            .webauthn
            .start_passkey_registration(
                user.id,
                user.login.as_deref().unwrap_or(&user.name),
                &user.name,
                Some(exclude),
            )
            .map_err(|_| denied())?;
        (Json(options).into_response(), Ceremony::Enroll(state))
    } else {
        if keys.is_empty() {
            return Err(denied());
        }
        let (options, state) = cx
            .webauthn
            .start_passkey_authentication(&keys)
            .map_err(|_| denied())?;
        (Json(options).into_response(), Ceremony::Login(state, keys))
    };
    let token = random_secret().map_err(|e| ApiError::internal("passkey nonce", e))?;
    let cookie = format!(
        "{}{token}; Max-Age={}; Path=/;{} HttpOnly; SameSite=Strict",
        cx.cookie_prefix(),
        TTL.as_secs(),
        if cx.secure { " Secure;" } else { "" }
    );
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie
            .parse()
            .map_err(|e| ApiError::internal("passkey cookie", e))?,
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    let mut queue = all.lock().await;
    let now = Instant::now();
    queue.retain(|p| p.expires > now);
    if queue.len() >= 256 {
        queue.pop_front();
    }
    queue.push_back(Pending {
        token,
        owner: user.id,
        session: cx.session,
        expires: now + TTL,
        ceremony,
    });
    Ok(response)
}

async fn finish<const ENROLL: bool>(
    State(s): State<AppState>,
    Extension(user): Extension<User>,
    Extension(all): Extension<Challenges>,
    mut headers: HeaderMap,
    body: Body,
) -> Handled {
    let cx = context(&s, &headers, ENROLL).await?;
    let token = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|v| v.trim().strip_prefix(cx.cookie_prefix()))
        .ok_or_else(denied)?;
    // Consume atomically before decoding or verifying, including failed attempts.
    let ceremony = {
        let mut queue = all.lock().await;
        let now = Instant::now();
        let i = queue
            .iter()
            .position(|p| {
                p.owner == user.id && p.session == cx.session && p.token == token && p.expires > now
            })
            .ok_or_else(denied)?;
        queue.remove(i).ok_or_else(denied)?.ceremony
    };
    let bytes = to_bytes(body, 128 * 1024).await.map_err(|_| denied())?;
    let changed = match ceremony {
        Ceremony::Enroll(state) => {
            let reg = serde_json::from_slice(&bytes).map_err(|_| denied())?;
            let key = cx
                .webauthn
                .finish_passkey_registration(&reg, &state)
                .map_err(|_| denied())?;
            sqlx::query(
                "INSERT INTO owner_passkeys (credential_id, user_id, rp_id, passkey)
                 VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            )
            .bind(key.cred_id())
            .bind(user.id)
            .bind(&cx.rp)
            .bind(DbJson(&key))
            .execute(&s.pool)
            .await
        }
        Ceremony::Login(state, keys) => {
            let assertion: PublicKeyCredential =
                serde_json::from_slice(&bytes).map_err(|_| denied())?;
            if assertion
                .get_user_unique_id()
                .is_some_and(|id| id != user.id.as_bytes())
            {
                return Err(denied());
            }
            let result = cx
                .webauthn
                .finish_passkey_authentication(&assertion, &state)
                .map_err(|_| denied())?;
            let original = keys
                .iter()
                .find(|k| k.cred_id() == result.cred_id())
                .ok_or_else(denied)?;
            let mut key = original.clone();
            key.update_credential(&result).ok_or_else(denied)?;
            // Reject revoked credentials and stale concurrent counter updates.
            sqlx::query(
                "UPDATE owner_passkeys SET passkey = $1, last_used_at = now()
                 WHERE credential_id = $2 AND user_id = $3 AND rp_id = $4 AND passkey = $5",
            )
            .bind(DbJson(&key))
            .bind(key.cred_id())
            .bind(user.id)
            .bind(&cx.rp)
            .bind(DbJson(original))
            .execute(&s.pool)
            .await
        }
    };
    let changed = changed.map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Err(denied());
    }
    if ENROLL {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    // The configured HTTPS origin requires Secure even without a proxy hint.
    if cx.secure {
        headers.insert(
            "x-forwarded-proto",
            header::HeaderValue::from_static("https"),
        );
    }
    Ok(auth_status(
        &user,
        true,
        Some(start_session(&s, &headers).await?),
    ))
}
