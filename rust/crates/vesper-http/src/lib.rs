//! vesper-http: the axum HTTP surface of the Rust server, ported from
//! `server/internal/httpapi`.
//!
//! # Phase 0 + Phase 3a routes
//!
//! Phase 0 landed health, browser sign-in, owner setup/login/password, SSE
//! `/events`, and Go's middleware stack (`requestLog(signedIn(localUser(mux)))`).
//! Phase 3a mounts:
//! - `/mcp` and `/api/v1/agent/*` from `vesper-mcp`
//! - `GET /api/v1/chats/{id}/local-runner` (WebSocket local-runner handshake)
//! - All Phase 0/1 domain routes (`chats_runs`, `personas_workflows`,
//!   `companion_auth`, `dev_infra`, `library_spaces`)
//! - [`router_with_domains`] so Phase 3b domain crates plug in cleanly.

pub mod chat_ports;
pub mod error;
mod events;
mod health;
mod mcp_extensions;
mod middleware;
mod owner;
pub mod routes;
pub mod runs_seams;
pub mod session;
mod signin;
pub mod store;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::{get, post};
use sqlx::PgPool;
use vesper_core::blob;
use vesper_db::identity::User;
use vesper_proto::auth::{AUTH_LOGIN_PATH, AUTH_PASSWORD_PATH, AUTH_SETUP_PATH, AUTH_STATUS_PATH};
use vesper_proto::error::ErrorCode;
use vesper_proto::events::EVENTS_PATH;
use vesper_proto::health::HEALTH_PATH;
use vesper_realtime::hub::Hub;
use vesper_realtime::local_lease::LocalLeaseCoordinator;
use vesper_runner::runs::Service as RunsService;

pub use error::ApiError;
pub use health::Pinger;
pub use middleware::CompanionAuth;
pub use signin::{SIGN_IN_PAGE, SIGN_IN_PATH};

/// Everything the handlers share. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub hub: Hub,
    pub blobs: Arc<blob::Store>,
    pub runs: Arc<RunsService>,
    pub local_leases: Arc<LocalLeaseCoordinator>,
    pub mcp_deps: vesper_mcp::Deps,
    pub cli_auth: Arc<routes::companion_auth::CliAuthStore>,
    pub version: Arc<str>,
    pub public_url: Arc<str>,
    pub web_url: Arc<str>,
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
    /// The design worker's `(url, token)` when the app supervisor started it
    /// (Go `Server.DesignWorker`); `None` reads `DESIGN_WORKER_URL`/`_TOKEN`.
    pub design_worker: Option<(Arc<str>, Arc<str>)>,
    logins: Arc<owner::LoginLimiter>,
}

/// The runs service the API, MCP and a runner share: canvas refs and the
/// ported domains' seams are set, then `configure` adjusts it (e.g. to hand
/// it the workspace secrets). Without an [`AppState`], so a standalone runner
/// builds the same service (Go's `runs.Service` literal in `app.go`/`main.go`).
pub fn runs_service(
    pool: PgPool,
    blobs: Arc<blob::Store>,
    configure: impl FnOnce(&mut RunsService),
) -> RunsService {
    let mut runs = RunsService::new(pool.clone());
    // Go resolves canvas refs through the canvas package directly.
    runs.chat_refs = chat_ports::canvas_chat_refs();
    runs_seams::install_runs_seams(&mut runs, pool, blobs);
    configure(&mut runs);
    runs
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
        Self::with_runs(pool, hub, blobs, version, |_| {})
    }

    /// [`AppState::new`] with the runs service adjusted before the API and
    /// MCP share it, e.g. to hand it the workspace secrets and plan-login
    /// listings its chat model catalog needs (Go sets them on `runs.Service`).
    pub fn with_runs(
        pool: PgPool,
        hub: Hub,
        blobs: Arc<blob::Store>,
        version: impl Into<Arc<str>>,
        configure: impl FnOnce(&mut RunsService),
    ) -> Self {
        let version: Arc<str> = version.into();
        let runs = Arc::new(runs_service(pool.clone(), Arc::clone(&blobs), configure));
        let mcp_deps = vesper_mcp::Deps::new(pool.clone(), Arc::clone(&runs), hub.clone())
            .with_blobs(Arc::clone(&blobs))
            .with_version(Arc::clone(&version));
        let checks: Vec<(String, Arc<dyn Pinger>)> = vec![
            ("postgres".to_owned(), Arc::new(pool.clone())),
            ("s3".to_owned(), Arc::clone(&blobs) as Arc<dyn Pinger>),
        ];
        Self {
            pool,
            hub,
            blobs,
            runs,
            local_leases: Arc::new(LocalLeaseCoordinator::default()),
            mcp_deps,
            cli_auth: Arc::new(routes::companion_auth::CliAuthStore::default()),
            version,
            public_url: Arc::from("http://localhost:8000"),
            web_url: Arc::from("http://localhost:8000"),
            checks: checks.into(),
            anonymous_api: false,
            companion_enabled: false,
            design_worker: None,
            logins: Arc::default(),
        }
    }

    #[must_use]
    pub fn with_urls(
        mut self,
        public_url: impl Into<Arc<str>>,
        web_url: impl Into<Arc<str>>,
    ) -> Self {
        self.public_url = public_url.into();
        self.web_url = web_url.into();
        self
    }

    /// Hands the API the design worker `vesper app` supervises.
    #[must_use]
    pub fn with_design_worker(
        mut self,
        url: impl Into<Arc<str>>,
        token: impl Into<Arc<str>>,
    ) -> Self {
        self.design_worker = Some((url.into(), token.into()));
        self
    }

    #[must_use]
    pub fn with_mcp_deps(mut self, mcp_deps: vesper_mcp::Deps) -> Self {
        self.mcp_deps = mcp_deps;
        self
    }

    #[must_use]
    pub fn with_local_leases(mut self, local_leases: Arc<LocalLeaseCoordinator>) -> Self {
        self.local_leases = local_leases;
        self
    }
}

/// Extracts the workspace's acting user injected by `local_user` middleware.
#[allow(dead_code)]
pub(crate) fn acting_user(ext: &axum::http::Extensions) -> Result<&User, ApiError> {
    ext.get::<User>().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::NoUser,
            "no workspace user yet: restart the API to seed one",
        )
    })
}

/// The root handler (Go's `Server.Handler`).
pub fn router(state: AppState) -> Router {
    router_with_domains(state, Vec::new())
}

/// Root handler plus optional Phase 3b domain routers merged before the
/// middleware stack wraps the mux.
pub fn router_with_domains(state: AppState, extra_domains: Vec<Router>) -> Router {
    // Registered here, not in `AppState` setup, so builder settings such as
    // `with_design_worker` are already applied.
    let mcp = vesper_mcp::router(mcp_extensions::install_mcp_extensions(
        &state,
        state.mcp_deps.clone(),
    ));
    let mut app = Router::new()
        .route(HEALTH_PATH, get(health::health))
        .route(SIGN_IN_PATH, get(signin::sign_in))
        .route(SIGN_IN_PAGE, get(signin::sign_in_page))
        .route(AUTH_STATUS_PATH, get(owner::status))
        .route(AUTH_SETUP_PATH, post(owner::setup))
        .route(AUTH_LOGIN_PATH, post(owner::login))
        .route(AUTH_PASSWORD_PATH, post(owner::change_password))
        .route(EVENTS_PATH, get(events::events))
        .merge(routes::router())
        .with_state(state.clone())
        .merge(mcp);

    for domain in extra_domains {
        app = app.merge(domain);
    }

    app.fallback(error::not_found)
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
}

/// OpenAPI-relative `(method, path)` entries mounted by Phase 0 + Phase 3a,
/// verified against `api/openapi.yaml` by `tests/openapi_contract.rs`.
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = vec![
        ("GET", "/health"),
        ("GET", "/auth/status"),
        ("POST", "/auth/setup"),
        ("POST", "/auth/login"),
        ("POST", "/auth/password"),
    ];
    out.extend(routes::registered_openapi_routes());
    out
}
