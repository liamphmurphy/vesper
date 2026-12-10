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

pub mod error;
mod events;
mod health;
mod middleware;
mod owner;
pub mod routes;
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
pub use vesper_mcp::{ApplicationServices, ApplicationServicesConfig};

/// Everything the handlers share. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub hub: Hub,
    pub blobs: Arc<blob::Store>,
    pub runs: Arc<RunsService>,
    pub local_leases: Arc<LocalLeaseCoordinator>,
    pub services: Arc<ApplicationServices>,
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
        let version: Arc<str> = version.into();
        let runs = Arc::new(RunsService::new(pool.clone()));
        let services = Arc::new(ApplicationServices::new(
            ApplicationServicesConfig::new(pool.clone()).with_blobs(Some(Arc::clone(&blobs))),
        ));
        let mcp_deps = vesper_mcp::Deps::new_with_services(
            pool.clone(),
            Arc::clone(&runs),
            hub.clone(),
            Arc::clone(&services),
        )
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
            services,
            mcp_deps,
            cli_auth: Arc::new(routes::companion_auth::CliAuthStore::default()),
            version,
            public_url: Arc::from("http://localhost:8000"),
            web_url: Arc::from("http://localhost:8000"),
            checks: checks.into(),
            anonymous_api: false,
            companion_enabled: false,
            logins: Arc::default(),
        }
    }

    #[must_use]
    pub fn with_urls(
        mut self,
        public_url: impl Into<Arc<str>>,
        web_url: impl Into<Arc<str>>,
    ) -> Self {
        let public_url: Arc<str> = public_url.into();
        let web_url: Arc<str> = web_url.into();
        let updated = Arc::new(
            (*self.services)
                .clone()
                .with_public_url(self.pool.clone(), public_url.as_ref()),
        );
        self.services = Arc::clone(&updated);
        self.mcp_deps.services = updated;
        self.public_url = public_url;
        self.web_url = web_url;
        self
    }

    #[must_use]
    pub fn with_services(mut self, services: Arc<ApplicationServices>) -> Self {
        self.services = Arc::clone(&services);
        self.mcp_deps.services = services;
        self
    }

    #[must_use]
    pub fn with_config(mut self, cfg: ApplicationServicesConfig) -> Self {
        let public_url = Arc::clone(&cfg.public_url);
        let services = Arc::new(ApplicationServices::new(cfg));
        self.public_url = public_url;
        self.with_services(services)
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
    let mcp = vesper_mcp::router(state.mcp_deps.clone());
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

#[cfg(test)]
mod services_di_tests {
    use std::sync::Arc;

    use sqlx::postgres::PgPoolOptions;

    use super::*;

    #[tokio::test]
    async fn app_state_and_mcp_deps_share_single_application_services() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .expect("lazy pool");
        let tmp = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(tmp.path(), Vec::new()));
        let hub = Hub::new();

        let state = AppState::new(pool.clone(), hub, blobs, "0.1.0-test");
        assert!(Arc::ptr_eq(&state.services, &state.mcp_deps.services));
        assert!(state.services.connectors.is_some());

        let updated = state.with_urls("https://vesper.example.com", "https://vesper.example.com");
        assert!(Arc::ptr_eq(&updated.services, &updated.mcp_deps.services));
        assert!(updated.services.connectors.is_some());

        let custom_cfg =
            ApplicationServicesConfig::new(pool).with_public_url("https://custom.example.com");
        let reconfigured = updated.with_config(custom_cfg);
        assert!(Arc::ptr_eq(
            &reconfigured.services,
            &reconfigured.mcp_deps.services
        ));
        assert_eq!(
            reconfigured.public_url.as_ref(),
            "https://custom.example.com"
        );
    }

    #[tokio::test]
    async fn artifacts_and_wiki_futures_are_send_without_run_local() {
        fn assert_send<T: Send>(_: &T) {}

        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .expect("lazy pool");
        let services = ApplicationServices::new(ApplicationServicesConfig::new(pool));
        let actor = vesper_knowledge::artifacts::Actor {
            kind: "user".to_owned(),
            id: uuid::Uuid::nil(),
        };
        let input = vesper_knowledge::artifacts::NewArtifact::default();
        let fut = services.artifacts.create(uuid::Uuid::nil(), &actor, input);
        assert_send(&fut);
    }
}
