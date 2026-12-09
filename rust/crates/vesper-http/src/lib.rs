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

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::{get, post};
use sqlx::PgPool;
use vesper_core::blob;
use vesper_core::secrets::SecretBox;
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

/// Runtime status of the desktop app's mobile companion TLS listener (Go's
/// `httpapi.CompanionRuntimeInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompanionRuntimeInfo {
    pub enabled: bool,
    pub port: u16,
    pub cert_fingerprint: String,
}

/// Callback invoked when the workspace's pinned nixpkgs revision changes.
pub type NixpkgsRevHook = Arc<dyn Fn(String) + Send + Sync>;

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
    /// Harness provider usage readings & background probe/queue service.
    pub usage: Option<Arc<vesper_runner::usage::Service>>,
    /// Host-side CodeGraph Explorer (watched repos + commit-cached index).
    pub codegraph: Option<Arc<vesper_runner::codegraph::Explorer>>,
    /// Workspace secret encryption box (`SECRETS_KEY`).
    pub secret_box: Option<Arc<SecretBox>>,
    /// Pre-synthesized and streaming speech broker.
    pub speech_broker: Arc<vesper_comms::speech::Broker>,
    /// Node design renderer client (`DESIGN_WORKER_URL`).
    pub design_worker: Option<Arc<vesper_knowledge::designs::Worker>>,
    /// Optional bundled fonts directory for native PDF rendering.
    pub pdf_fonts_dir: Option<PathBuf>,
    /// True while the desktop app's embedded runner is still booting.
    pub runner_starting: Arc<AtomicBool>,
    /// Upstream nixpkgs channel resolver (defaults to Hydra when `None`).
    pub nixpkgs_resolver: Option<Arc<dyn vesper_runner::vmdeps::ChannelResolver>>,
    /// Optional scratch directory for custom-app Nix tool runs.
    pub custom_app_nix_scratch_dir: Option<PathBuf>,
    /// Live microVM backend for custom apps (hot-swapped when runner boots).
    pub custom_app_vm:
        Arc<tokio::sync::RwLock<Option<Arc<dyn vesper_customapps::customapps::VmBackend>>>>,
    /// Optional hook fired whenever the workspace nixpkgs rev is updated.
    pub nixpkgs_rev_hook: Arc<std::sync::RwLock<Option<NixpkgsRevHook>>>,
    /// Semantic search & embedding service.
    pub semantic: Option<Arc<vesper_knowledge::semantic::Service>>,
    /// Knowledge folder-sync service.
    pub folder_sync: Option<Arc<vesper_knowledge::wiki::FolderSyncService>>,
    /// Messaging bridge service (Telegram, Discord, Slack, etc.).
    pub msg_bridge: Option<Arc<vesper_comms::msgbridge::Service>>,
    /// IMAP/SMTP mail service.
    pub mail: Option<Arc<vesper_comms::mail::service::Service>>,
    /// APNs direct push notification service.
    pub push: Option<Arc<vesper_realtime::push::Service>>,
    /// Active companion TLS listener metadata (desktop app only).
    pub companion_info: Arc<std::sync::RwLock<Option<CompanionRuntimeInfo>>>,
    /// Blob bucket for artifacts, speech clips, and recordings.
    pub artifact_bucket: Arc<str>,
    /// Optional GitHub API base URL override (for tests or GHES).
    pub github_api_url: Option<Arc<str>>,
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
        let mcp_deps = vesper_mcp::Deps::new(pool.clone(), Arc::clone(&runs), hub.clone())
            .with_blobs(Arc::clone(&blobs))
            .with_version(Arc::clone(&version));
        let checks: Vec<(String, Arc<dyn Pinger>)> = vec![
            ("postgres".to_owned(), Arc::new(pool.clone())),
            ("s3".to_owned(), Arc::clone(&blobs) as Arc<dyn Pinger>),
        ];
        let mut state = Self {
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
            usage: None,
            codegraph: None,
            secret_box: None,
            speech_broker: Arc::new(vesper_comms::speech::Broker::default()),
            design_worker: None,
            pdf_fonts_dir: None,
            runner_starting: Arc::new(AtomicBool::new(false)),
            nixpkgs_resolver: None,
            custom_app_nix_scratch_dir: None,
            custom_app_vm: Arc::new(tokio::sync::RwLock::new(None)),
            nixpkgs_rev_hook: Arc::new(std::sync::RwLock::new(None)),
            semantic: None,
            folder_sync: None,
            msg_bridge: None,
            mail: None,
            push: None,
            companion_info: Arc::new(std::sync::RwLock::new(None)),
            artifact_bucket: Arc::from("artifacts"),
            github_api_url: None,
            logins: Arc::default(),
        };
        state.sync_mcp_deps();
        state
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

    #[must_use]
    pub fn with_runs(mut self, runs: Arc<RunsService>) -> Self {
        self.runs = runs;
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_usage(mut self, usage: Arc<vesper_runner::usage::Service>) -> Self {
        self.usage = Some(usage);
        self
    }

    #[must_use]
    pub fn with_codegraph(mut self, codegraph: Arc<vesper_runner::codegraph::Explorer>) -> Self {
        self.codegraph = Some(codegraph);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_secret_box(mut self, secret_box: Arc<SecretBox>) -> Self {
        self.secret_box = Some(secret_box);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_speech_broker(mut self, speech_broker: Arc<vesper_comms::speech::Broker>) -> Self {
        self.speech_broker = speech_broker;
        self
    }

    #[must_use]
    pub fn with_design_worker(mut self, worker: Arc<vesper_knowledge::designs::Worker>) -> Self {
        self.design_worker = Some(worker);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_pdf_fonts_dir(mut self, dir: PathBuf) -> Self {
        self.pdf_fonts_dir = Some(dir);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_nixpkgs_resolver(
        mut self,
        resolver: Arc<dyn vesper_runner::vmdeps::ChannelResolver>,
    ) -> Self {
        self.nixpkgs_resolver = Some(resolver);
        self
    }

    #[must_use]
    pub fn with_custom_app_nix_scratch_dir(mut self, dir: PathBuf) -> Self {
        self.custom_app_nix_scratch_dir = Some(dir);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_custom_app_vm(
        mut self,
        vm: Arc<dyn vesper_customapps::customapps::VmBackend>,
    ) -> Self {
        self.custom_app_vm = Arc::new(tokio::sync::RwLock::new(Some(vm)));
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_nixpkgs_rev_hook(mut self, hook: NixpkgsRevHook) -> Self {
        self.nixpkgs_rev_hook = Arc::new(std::sync::RwLock::new(Some(hook)));
        self
    }

    #[must_use]
    pub fn with_semantic(mut self, semantic: Arc<vesper_knowledge::semantic::Service>) -> Self {
        self.semantic = Some(semantic);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_folder_sync(
        mut self,
        folder_sync: Arc<vesper_knowledge::wiki::FolderSyncService>,
    ) -> Self {
        self.folder_sync = Some(folder_sync);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_msg_bridge(mut self, msg_bridge: Arc<vesper_comms::msgbridge::Service>) -> Self {
        self.msg_bridge = Some(msg_bridge);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_mail(mut self, mail: Arc<vesper_comms::mail::service::Service>) -> Self {
        self.mail = Some(mail);
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_push(mut self, push: Arc<vesper_realtime::push::Service>) -> Self {
        self.push = Some(push);
        self
    }

    #[must_use]
    pub fn with_companion_info(mut self, info: CompanionRuntimeInfo) -> Self {
        self.companion_enabled = info.enabled;
        self.companion_info = Arc::new(std::sync::RwLock::new(Some(info)));
        self
    }

    #[must_use]
    pub fn with_artifact_bucket(mut self, bucket: impl Into<Arc<str>>) -> Self {
        self.artifact_bucket = bucket.into();
        self.sync_mcp_deps();
        self
    }

    #[must_use]
    pub fn with_github_api_url(mut self, url: impl Into<Arc<str>>) -> Self {
        self.github_api_url = Some(url.into());
        self
    }

    /// Returns the configured [`vesper_runner::codegraph::Explorer`], or
    /// lazily constructs one backed by `self.pool`.
    pub fn codegraph_explorer(&self) -> Arc<vesper_runner::codegraph::Explorer> {
        if let Some(exp) = &self.codegraph {
            return Arc::clone(exp);
        }
        Arc::new(vesper_runner::codegraph::Explorer::new(
            Some(self.pool.clone()),
            None,
        ))
    }

    /// Synchronizes `self.mcp_deps` with every wired domain service so all
    /// `vesper-mcp` tools see live services instead of falling back to stubs.
    pub fn sync_mcp_deps(&mut self) {
        let mut deps = self.mcp_deps.clone();
        deps.runs = Arc::clone(&self.runs);
        deps.blobs = Some(Arc::clone(&self.blobs));
        deps.version = Arc::clone(&self.version);

        // Local models (with secret_box if configured).
        let mut local_models = vesper_runner::localmodel::Service::new(self.pool.clone());
        local_models.secret_box = self.secret_box.clone();
        deps = deps.with_local_models(Arc::new(local_models));

        // Secrets service.
        let secrets_svc =
            vesper_db::secrets::Service::new(self.pool.clone(), self.secret_box.clone());
        deps = deps.with_extension(Arc::new(secrets_svc.clone()));

        // Mail.
        if let Some(mail) = &self.mail {
            deps = deps.with_extension(Arc::clone(mail));
        }

        // Calendar.
        let calendar = vesper_comms::calendar::Service::new(self.pool.clone(), secrets_svc.clone());
        deps = deps.with_extension(Arc::new(calendar));

        // Recordings.
        let mut recordings = vesper_comms::recordings::Service::new(self.pool.clone());
        recordings.blobs = Some(Arc::clone(&self.blobs));
        recordings.bucket = self.artifact_bucket.to_string();
        deps = deps.with_extension(Arc::new(recordings));

        // Media / MusicRunner.
        let media_svc =
            vesper_comms::media::Service::new(self.pool.clone(), Some(secrets_svc), None);
        let music_runner = vesper_comms::media::MusicRunner::new(
            media_svc,
            self.pool.clone(),
            Some(Arc::clone(&self.blobs)),
            self.artifact_bucket.as_ref(),
        );
        deps = deps.with_extension(Arc::new(music_runner));

        // Native PDF renderer.
        let mut pdf = vesper_comms::pdfrender::Native::new();
        if let Some(dir) = &self.pdf_fonts_dir {
            pdf.fonts_dir = dir.to_string_lossy().into_owned();
        }
        deps = deps.with_extension(Arc::new(pdf));

        // Messaging bridge.
        if let Some(msg_bridge) = &self.msg_bridge {
            deps = deps.with_extension(Arc::clone(msg_bridge));
        }

        // Custom Apps & DB Studio.
        let mut custom_apps = vesper_customapps::customapps::Service::new(self.pool.clone());
        custom_apps.media = Some(vesper_customapps::customapps::Media::new(
            self.pool.clone(),
            Arc::clone(&self.blobs) as Arc<dyn vesper_customapps::customapps::MediaBlobs>,
            self.artifact_bucket.as_ref(),
        ));
        custom_apps.hls_relay = Some(vesper_customapps::customapps::HlsRelay::new());
        let mut nix = vesper_customapps::customapps::Nix::new(self.pool.clone());
        nix.scratch_dir = self.custom_app_nix_scratch_dir.clone();
        custom_apps.nix = Some(nix);
        if let Ok(vm_guard) = self.custom_app_vm.try_read()
            && let Some(vm) = vm_guard.as_ref()
        {
            custom_apps.set_vm(Some(Arc::clone(vm)));
        }
        deps = deps.with_extension(Arc::new(custom_apps));
        deps = deps.with_extension(Arc::new(vesper_customapps::dbstudio::Service::new(
            self.pool.clone(),
            self.secret_box.clone(),
        )));

        // Knowledge: designs, semantic, folder_sync.
        let mut designs = vesper_knowledge::designs::Service::new(self.pool.clone(), None);
        designs.worker = self.design_worker.clone();
        designs.blobs = Some(Arc::clone(&self.blobs));
        designs.bucket = self.artifact_bucket.to_string();
        deps = deps.with_extension(Arc::new(designs));

        if let Some(semantic) = &self.semantic {
            deps = deps.with_extension(Arc::clone(semantic));
        }
        if let Some(folder_sync) = &self.folder_sync {
            deps = deps.with_extension(Arc::clone(folder_sync));
        }

        // CodeGraph MCP provider backed by `vesper_runner::codegraph::Explorer`.
        deps = deps.with_codegraph_provider(Arc::new(ExplorerMcpAdapter {
            explorer: self.codegraph_explorer(),
        }));

        self.mcp_deps = deps;
    }
}

struct ExplorerMcpAdapter {
    explorer: Arc<vesper_runner::codegraph::Explorer>,
}

impl vesper_mcp::CodeGraphMcpProvider for ExplorerMcpAdapter {
    fn blast_radius<'a>(
        &'a self,
        workspace_id: uuid::Uuid,
        user_id: uuid::Uuid,
        req: vesper_mcp::CodeGraphBlastRadiusRequest,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<serde_json::Value, vesper_mcp::error::McpError>> + Send + 'a,
        >,
    > {
        let explorer = Arc::clone(&self.explorer);
        Box::pin(async move {
            let max_depth = usize::try_from(req.max_depth).unwrap_or(0);
            let (repo, blast) = explorer
                .blast_radius(
                    workspace_id,
                    user_id,
                    vesper_runner::codegraph::ExplorerBlastRadiusRequest {
                        repo: req.repo,
                        changed_files: req.changed_files,
                        symbol: req.symbol,
                        container: req.container,
                        git_base: req.git_base,
                        max_depth,
                    },
                )
                .await?;
            Ok(serde_json::json!({
                "repo": repo,
                "blast_radius": blast,
                "url": "/codegraph",
            }))
        })
    }

    fn package_deps<'a>(
        &'a self,
        workspace_id: uuid::Uuid,
        user_id: uuid::Uuid,
        req: vesper_mcp::CodeGraphPackageDepsRequest,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<serde_json::Value, vesper_mcp::error::McpError>> + Send + 'a,
        >,
    > {
        let explorer = Arc::clone(&self.explorer);
        Box::pin(async move {
            let (repo, graph) = explorer
                .package_deps(workspace_id, user_id, &req.repo, &req.path_prefix)
                .await?;
            Ok(serde_json::json!({
                "repo": repo,
                "graph": graph,
                "url": "/codegraph",
            }))
        })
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
