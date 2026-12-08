//! vesper-http: the axum HTTP surface of the Rust server, ported from
//! `server/internal/httpapi`.
//!
//! # Phase 0 routes
//!
//! | Route                       | Go handler                                   |
//! |-----------------------------|----------------------------------------------|
//! | `GET  /api/v1/health`       | `Server.GetHealth` (`server.go`)             |
//! | `GET  /api/v1/sign-in`      | `Server.signIn` (`signin.go`)                |
//! | `GET  /sign-in`             | `Server.signInPage` (`signin.go`)            |
//! | `GET  /api/v1/auth/status`  | `Server.authStatus` (`owner_signin.go`)      |
//! | `POST /api/v1/auth/setup`   | `Server.authSetup`                           |
//! | `POST /api/v1/auth/login`   | `Server.authLogin` (with its login limiter)  |
//! | `POST /api/v1/auth/password`| `Server.authPassword`                        |
//! | `GET  /events`              | `realtime.Hub.ServeHTTP`                     |
//!
//! Every request passes Go's middleware in Go's order,
//! `requestLog(signedIn(localUser(mux)))`, so the sign-in check (browser
//! session, companion bearer token, cross-origin write refusal) answers
//! person-facing paths before routing: a signed-out request for an unported
//! `/api/v1/...` route gets the same 401 the Go server gives. Signed in, the
//! rest of the REST API, `/mcp`, the agent API and the custom-app routes
//! answer Go's mux 404 until they arrive in Phase 3.

mod error;
mod events;
mod health;
mod middleware;
mod owner;
pub mod session;
mod signin;

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post};
use sqlx::PgPool;
use vesper_core::blob;
use vesper_proto::auth::{AUTH_LOGIN_PATH, AUTH_PASSWORD_PATH, AUTH_SETUP_PATH, AUTH_STATUS_PATH};
use vesper_proto::events::EVENTS_PATH;
use vesper_proto::health::HEALTH_PATH;
use vesper_realtime::hub::Hub;

pub use error::ApiError;
pub use health::Pinger;
pub use middleware::CompanionAuth;
pub use signin::{SIGN_IN_PAGE, SIGN_IN_PATH};

/// Everything the handlers share. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub hub: Hub,
    pub version: Arc<str>,
    /// The health endpoint's probes by name (Go's `Server.Checks`).
    pub checks: Arc<[(String, Arc<dyn Pinger>)]>,
    /// Serves the person-facing API without a browser session
    /// (`VESPER_NO_SIGNIN`; Go's `Server.AnonymousAPI`).
    pub anonymous_api: bool,
    /// Whether paired mobile companions may use their bearer tokens (Go's
    /// `companionEnabled()`). `vesper serve` never enables it: only the
    /// desktop app runs the companion listener. CLI/TUI device tokens work
    /// either way.
    pub companion_enabled: bool,
    logins: Arc<owner::LoginLimiter>,
}

impl AppState {
    /// State as `vesper serve` builds it: health checks `postgres` (the pool)
    /// and `s3` (the blob store), named as in Go.
    pub fn new(
        pool: PgPool,
        hub: Hub,
        blobs: Arc<blob::Store>,
        version: impl Into<Arc<str>>,
    ) -> Self {
        let checks: Vec<(String, Arc<dyn Pinger>)> = vec![
            ("postgres".to_owned(), Arc::new(pool.clone())),
            ("s3".to_owned(), blobs),
        ];
        Self {
            pool,
            hub,
            version: version.into(),
            checks: checks.into(),
            anonymous_api: false,
            companion_enabled: false,
            logins: Arc::default(),
        }
    }
}

/// The root handler (Go's `Server.Handler`).
pub fn router(state: AppState) -> Router {
    Router::new()
        .route(HEALTH_PATH, get(health::health))
        .route(SIGN_IN_PATH, get(signin::sign_in))
        .route(SIGN_IN_PAGE, get(signin::sign_in_page))
        .route(AUTH_STATUS_PATH, get(owner::status))
        .route(AUTH_SETUP_PATH, post(owner::setup))
        .route(AUTH_LOGIN_PATH, post(owner::login))
        .route(AUTH_PASSWORD_PATH, post(owner::change_password))
        .route(EVENTS_PATH, get(events::events))
        .fallback(error::not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        // Layers wrap outward, so the last one added runs first.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::local_user,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::signed_in,
        ))
        .layer(axum::middleware::from_fn(middleware::request_log))
        .with_state(state)
}
