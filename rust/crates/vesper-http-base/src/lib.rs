//! vesper-http-base: the shared core of the axum HTTP surface.
//!
//! Holds [`AppState`], the error type, sessions, sign-in, owner auth, SSE
//! `/events`, the middleware stack (`requestLog(signedIn(localUser(mux)))`)
//! and [`assemble`], which wraps the route groups (`vesper-http-knowledge`,
//! `vesper-http-comms`, `vesper-http-runs`, `vesper-http-dev`,
//! `vesper-http-platform`) that `vesper-http` merges into the full router.

pub mod chat_ports;
pub mod cli_auth;
pub mod control_plane;
pub mod error;
pub mod events;
pub mod health;
pub mod middleware;
pub mod owner;
pub mod proxy_headers;
pub mod runs_seams;
pub mod session;
pub mod signin;
pub mod store;
pub mod workflow_effects;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::{get, post};
use sqlx::PgPool;
use vesper_core::blob;
use vesper_core::secrets::SecretBox;
use vesper_db::identity::User;
use vesper_proto::auth::{
    AUTH_DEVICE_TOKEN_PATH, AUTH_LOGIN_PATH, AUTH_PASSWORD_PATH, AUTH_SETUP_PATH, AUTH_STATUS_PATH,
};
use vesper_proto::error::ErrorCode;
use vesper_proto::events::EVENTS_PATH;
use vesper_proto::health::HEALTH_PATH;
use vesper_realtime::hub::Hub;
use vesper_runner::runs::Service as RunsService;

pub use control_plane::CONTROL_PLANE_PAGE;
pub use error::ApiError;
pub use health::Pinger;
pub use middleware::CompanionAuth;
pub use signin::{SIGN_IN_PAGE, SIGN_IN_PATH};
pub use vesper_mcp::{ApplicationServices, ApplicationServicesConfig};

/// Runtime status of the desktop app's mobile companion TLS listener.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompanionRuntimeInfo {
    pub enabled: bool,
    pub port: u16,
    pub cert_fingerprint: String,
}

/// RAII guard tracking an active instance migration `/commit` transaction.
/// Decrements the counter on drop (including early error returns or panics).
pub struct MigrationCommitGuard(Arc<AtomicUsize>);

impl Drop for MigrationCommitGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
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
    pub node_leases: Arc<vesper_realtime::node_lease::NodeLeaseCoordinator>,
    pub node_tunnels: Arc<vesper_realtime::node_tunnel::NodeTunnelRouter>,
    pub node_jobs: Arc<vesper_realtime::node_jobs::NodeJobDispatcher>,
    pub node_workloads: Arc<vesper_realtime::node_workloads::NodeWorkloadTracker>,
    pub services: Arc<ApplicationServices>,
    pub mcp_deps: vesper_mcp::Deps,
    pub cli_auth: Arc<cli_auth::CliAuthStore>,
    pub version: Arc<str>,
    pub public_url: Arc<str>,
    pub web_url: Arc<str>,
    /// The health endpoint's probes by name.
    pub checks: Arc<[(String, Arc<dyn Pinger>)]>,
    /// Serves the person-facing API without a browser session
    /// (`VESPER_NO_SIGNIN`).
    pub anonymous_api: bool,
    /// Whether paired mobile companions may use their bearer tokens.
    /// `vesper serve` never enables it: only the desktop app runs the
    /// companion listener. CLI/TUI device tokens work either way.
    pub companion_enabled: bool,
    /// Harness provider usage readings & background probe/queue service.
    pub usage: Option<Arc<vesper_runner::usage::Service>>,
    /// Host-side CodeGraph Explorer (watched repos + commit-cached index).
    pub codegraph: Option<Arc<vesper_runner::codegraph::Explorer>>,
    /// Workspace secret encryption box (`SECRETS_KEY`).
    pub secret_box: Option<Arc<SecretBox>>,
    /// Pre-synthesized and streaming speech broker.
    pub speech_broker: Arc<vesper_comms::speech::Broker>,
    /// The design worker's `(url, token)` when the app supervisor started it;
    /// `None` reads `DESIGN_WORKER_URL`/`_TOKEN`.
    pub design_worker: Option<(Arc<str>, Arc<str>)>,
    /// Optional bundled fonts directory for native PDF rendering.
    pub pdf_fonts_dir: Option<PathBuf>,
    /// True while the desktop app's embedded runner is still booting.
    pub runner_starting: Arc<AtomicBool>,
    /// Number of instance migration `/commit` transactions currently running.
    /// While non-zero, `COPY` holds `ACCESS EXCLUSIVE` locks that can saturate
    /// the shared Postgres pool via waiting background workers; `/api/v1/health`
    /// treats `postgres` as busy-ok so Kubernetes liveness probes do not kill
    /// the pod mid-commit.
    pub migration_commits_in_flight: Arc<AtomicUsize>,
    /// Upstream nixpkgs channel resolver (defaults to Hydra when `None`).
    pub nixpkgs_resolver: Option<Arc<dyn vesper_runner::vmdeps::ChannelResolver>>,
    /// Optional scratch directory for custom-app Nix tool runs.
    pub custom_app_nix_scratch_dir: Option<PathBuf>,
    /// Live microVM backend for custom apps (hot-swapped when runner boots).
    pub custom_app_vm:
        Arc<tokio::sync::RwLock<Option<Arc<dyn vesper_customapps::customapps::VmBackend>>>>,
    /// Live OS-agnostic graphical desktop VM backend (hot-swapped when runner boots).
    pub desktop_vm: Arc<
        tokio::sync::RwLock<Option<Arc<dyn vesper_runner::engine::desktop_vm::DesktopVmBackend>>>,
    >,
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
    /// The API route groups [`assemble`] mounted, for handlers that dispatch
    /// a request back into the API (custom apps calling Vesper's API).
    api_routes: Option<Router<AppState>>,
}

/// The runs service the API, MCP and a runner share: canvas refs and the
/// ported domains' seams are set, then `configure` adjusts it (e.g. to hand
/// it the workspace secrets). Without an [`AppState`], so a standalone runner
/// builds the same service.
pub fn runs_service(
    pool: PgPool,
    blobs: Arc<blob::Store>,
    configure: impl FnOnce(&mut RunsService),
) -> RunsService {
    let mut runs = RunsService::new(pool.clone());
    // Canvas refs resolve through the canvas package directly.
    runs.chat_refs = chat_ports::canvas_chat_refs();
    runs_seams::install_runs_seams(&mut runs, pool, blobs);
    configure(&mut runs);
    runs
}

impl AppState {
    /// State as `vesper serve` builds it: health checks `postgres` (the pool)
    /// and `s3` (the blob store).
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
    /// listings its chat model catalog needs.
    pub fn with_runs(
        pool: PgPool,
        hub: Hub,
        blobs: Arc<blob::Store>,
        version: impl Into<Arc<str>>,
        configure: impl FnOnce(&mut RunsService),
    ) -> Self {
        let version: Arc<str> = version.into();
        let runs = Arc::new(runs_service(pool.clone(), Arc::clone(&blobs), configure));
        let services = vesper_mcp::ensure_eval_executor(
            Arc::new(ApplicationServices::new(
                ApplicationServicesConfig::new(pool.clone()).with_blobs(Some(Arc::clone(&blobs))),
            )),
            &pool,
            &runs,
            &hub,
        );
        let desktop_vm = Arc::new(tokio::sync::RwLock::new(None));
        let mut mcp_deps = vesper_mcp::Deps::new_with_services(
            pool.clone(),
            Arc::clone(&runs),
            hub.clone(),
            Arc::clone(&services),
        )
        .with_blobs(Arc::clone(&blobs))
        .with_version(Arc::clone(&version))
        .with_desktop_vm(Arc::clone(&desktop_vm));
        if let Some(caller) = build_connector_caller(&services) {
            mcp_deps = mcp_deps.with_connector_caller(caller);
        }
        let checks: Vec<(String, Arc<dyn Pinger>)> = vec![
            ("postgres".to_owned(), Arc::new(pool.clone())),
            ("s3".to_owned(), Arc::clone(&blobs) as Arc<dyn Pinger>),
        ];
        let node_leases = Arc::new(vesper_realtime::node_lease::NodeLeaseCoordinator::default());
        let node_jobs = Arc::new(vesper_realtime::node_jobs::NodeJobDispatcher::new(
            Arc::clone(&node_leases),
        ));
        let node_workloads =
            Arc::new(vesper_realtime::node_workloads::NodeWorkloadTracker::default());
        Self {
            pool,
            hub,
            blobs,
            runs,
            node_leases,
            node_tunnels: Arc::new(vesper_realtime::node_tunnel::NodeTunnelRouter::default()),
            node_jobs,
            node_workloads,
            services,
            mcp_deps,
            cli_auth: Arc::new(cli_auth::CliAuthStore::default()),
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
            migration_commits_in_flight: Arc::new(AtomicUsize::new(0)),
            nixpkgs_resolver: None,
            custom_app_nix_scratch_dir: None,
            custom_app_vm: Arc::new(tokio::sync::RwLock::new(None)),
            desktop_vm,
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
            api_routes: None,
        }
    }

    /// Marks an instance migration `/commit` as active until the returned guard
    /// is dropped so `/api/v1/health` keeps Kubernetes liveness probes alive
    /// while table-locking `COPY` runs.
    #[must_use]
    pub fn enter_migration_commit(&self) -> MigrationCommitGuard {
        self.migration_commits_in_flight
            .fetch_add(1, Ordering::AcqRel);
        MigrationCommitGuard(Arc::clone(&self.migration_commits_in_flight))
    }

    /// True while at least one instance migration `/commit` is in progress.
    #[must_use]
    pub fn is_migration_commit_in_flight(&self) -> bool {
        self.migration_commits_in_flight.load(Ordering::Acquire) > 0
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
        self.mcp_deps.services = Arc::clone(&updated);
        self.mcp_deps.connector_caller = build_connector_caller(&updated);
        self.public_url = public_url;
        self.web_url = web_url;
        self
    }

    fn update_services(&mut self, f: impl FnOnce(&mut ApplicationServices)) {
        let mut next = (*self.services).clone();
        f(&mut next);
        let shared = Arc::new(next);
        self.services = Arc::clone(&shared);
        self.mcp_deps.services = Arc::clone(&shared);
        self.mcp_deps.connector_caller = build_connector_caller(&shared);
    }

    /// Hands the API the design worker `vesper app` supervises.
    #[must_use]
    pub fn with_design_worker(
        mut self,
        url: impl Into<Arc<str>>,
        token: impl Into<Arc<str>>,
    ) -> Self {
        let url: Arc<str> = url.into();
        let token: Arc<str> = token.into();
        self.design_worker = Some((Arc::clone(&url), Arc::clone(&token)));
        self.update_services(|s| {
            let mut pdf = (*s.pdf_renderer).clone();
            pdf.design_worker_url = url.to_string();
            pdf.design_worker_token = token.to_string();
            s.pdf_renderer = Arc::new(pdf);
        });
        self
    }

    #[must_use]
    pub fn with_services(mut self, services: Arc<ApplicationServices>) -> Self {
        let services =
            vesper_mcp::ensure_eval_executor(services, &self.pool, &self.runs, &self.hub);
        self.services = Arc::clone(&services);
        self.mcp_deps.services = Arc::clone(&services);
        self.mcp_deps.connector_caller = build_connector_caller(&services);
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
    pub fn with_usage(mut self, usage: Arc<vesper_runner::usage::Service>) -> Self {
        self.usage = Some(usage);
        self
    }

    #[must_use]
    pub fn with_codegraph(mut self, codegraph: Arc<vesper_runner::codegraph::Explorer>) -> Self {
        self.codegraph = Some(codegraph);
        self
    }

    #[must_use]
    pub fn with_secret_box(mut self, secret_box: Arc<SecretBox>) -> Self {
        self.secret_box = Some(Arc::clone(&secret_box));
        let pool = self.pool.clone();
        let public_url = Arc::clone(&self.public_url);
        let has_mail_override = self.mail.is_some();
        self.update_services(|s| {
            s.secrets_key = Some(Arc::clone(&secret_box));
            let secrets_val =
                vesper_db::secrets::Service::new(pool.clone(), Some(Arc::clone(&secret_box)));
            s.secrets = Arc::new(secrets_val.clone());
            if !has_mail_override {
                s.mail = Arc::new(vesper_comms::mail::service::Service::new(
                    pool.clone(),
                    Some(Arc::clone(&secret_box)),
                ));
            }
            s.calendar = Arc::new(vesper_comms::calendar::Service::new(
                pool.clone(),
                secrets_val,
            ));
            s.db_studio = Arc::new(vesper_customapps::dbstudio::Service::new(
                pool.clone(),
                Some(Arc::clone(&secret_box)),
            ));
            if let Ok(conn) = vesper_comms::connectors::Service::new(
                pool.clone(),
                Some(secret_box),
                public_url.as_ref(),
            ) {
                s.connectors = Some(Arc::new(conn));
            }
        });
        self
    }

    #[must_use]
    pub fn with_speech_broker(mut self, speech_broker: Arc<vesper_comms::speech::Broker>) -> Self {
        self.speech_broker = speech_broker;
        self
    }

    #[must_use]
    pub fn with_pdf_fonts_dir(mut self, dir: PathBuf) -> Self {
        let fonts_str = dir.to_string_lossy().into_owned();
        self.pdf_fonts_dir = Some(dir);
        self.update_services(|s| {
            let mut pdf = (*s.pdf_renderer).clone();
            pdf.fonts_dir = fonts_str;
            s.pdf_renderer = Arc::new(pdf);
        });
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
        self
    }

    #[must_use]
    pub fn with_custom_app_vm(
        mut self,
        vm: Arc<dyn vesper_customapps::customapps::VmBackend>,
    ) -> Self {
        self.custom_app_vm = Arc::new(tokio::sync::RwLock::new(Some(vm)));
        self
    }

    #[must_use]
    pub fn with_nixpkgs_rev_hook(mut self, hook: NixpkgsRevHook) -> Self {
        self.nixpkgs_rev_hook = Arc::new(std::sync::RwLock::new(Some(hook)));
        self
    }

    #[must_use]
    pub fn with_semantic(mut self, semantic: Arc<vesper_knowledge::semantic::Service>) -> Self {
        self.semantic = Some(Arc::clone(&semantic));
        self.update_services(|s| s.semantic = semantic);
        self
    }

    #[must_use]
    pub fn with_folder_sync(
        mut self,
        folder_sync: Arc<vesper_knowledge::wiki::FolderSyncService>,
    ) -> Self {
        self.folder_sync = Some(Arc::clone(&folder_sync));
        self.update_services(|s| s.folder_sync = folder_sync);
        self
    }

    #[must_use]
    pub fn with_msg_bridge(mut self, msg_bridge: Arc<vesper_comms::msgbridge::Service>) -> Self {
        self.msg_bridge = Some(Arc::clone(&msg_bridge));
        self.update_services(|s| s.msg_bridge = msg_bridge);
        self
    }

    #[must_use]
    pub fn with_mail(mut self, mail: Arc<vesper_comms::mail::service::Service>) -> Self {
        self.mail = Some(Arc::clone(&mail));
        self.update_services(|s| s.mail = mail);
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
        self
    }

    #[must_use]
    pub fn with_github_api_url(mut self, url: impl Into<Arc<str>>) -> Self {
        self.github_api_url = Some(url.into());
        self
    }

    /// The API route groups (without state) that [`assemble`] mounted, or
    /// `None` when this state wasn't handed to [`assemble`].
    pub fn api_routes(&self) -> Option<Router<AppState>> {
        self.api_routes.clone()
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
}

pub fn build_connector_caller(
    services: &ApplicationServices,
) -> Option<Arc<dyn vesper_mcp::ConnectorCallProvider>> {
    services.connectors.as_ref().map(|connectors| {
        Arc::new(ServiceConnectorCallProvider {
            connectors: Arc::clone(connectors),
            custom_apps: Arc::clone(&services.custom_apps),
        }) as Arc<dyn vesper_mcp::ConnectorCallProvider>
    })
}

struct ServiceConnectorCallProvider {
    connectors: Arc<vesper_comms::connectors::Service>,
    custom_apps: Arc<vesper_customapps::customapps::Service>,
}

fn runner_to_db_connector(
    c: &vesper_runner::store::models::Connector,
) -> vesper_db::models::Connector {
    vesper_db::models::Connector {
        id: c.id,
        workspace_id: c.workspace_id,
        user_id: c.user_id,
        name: c.name.clone(),
        slug: c.slug.clone(),
        url: c.url.clone(),
        auth_kind: c.auth_kind.clone(),
        status: c.status.clone(),
        last_error: c.last_error.clone(),
        last_checked_at: c.last_checked_at,
        tools: c.tools.clone(),
        cred_nonce: c.cred_nonce.clone(),
        cred_ciphertext: c.cred_ciphertext.clone(),
        oauth: c.oauth.clone(),
        oauth_state: c.oauth_state.clone(),
        revision: c.revision,
        created_at: c.created_at,
        updated_at: c.updated_at,
        kind: c.kind.clone(),
        source_type: c.source_type.clone(),
        launch_spec: c.launch_spec.clone(),
        space_ids: c.space_ids.clone(),
        custom_app_id: c.custom_app_id,
        bundle_version: c.bundle_version,
        bundle_sha256: c.bundle_sha256.clone(),
        host_device_id: c.host_device_id.clone(),
        host_name: c.host_name.clone(),
    }
}

impl vesper_mcp::ConnectorCallProvider for ServiceConnectorCallProvider {
    fn call_connector_tool<'a>(
        &'a self,
        connector: &'a vesper_runner::store::models::Connector,
        tool: &'a str,
        args: serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, String>> + Send + 'a>> {
        let connectors = Arc::clone(&self.connectors);
        let custom_apps = Arc::clone(&self.custom_apps);
        Box::pin(async move {
            if let Some(app_id) = connector.custom_app_id {
                let slug: String = sqlx::query_scalar(
                    "SELECT slug FROM custom_apps WHERE id = $1 AND workspace_id = $2",
                )
                .bind(app_id)
                .bind(connector.workspace_id)
                .fetch_optional(&custom_apps.pool)
                .await
                .map_err(|e| format!("lookup custom app: {e}"))?
                .ok_or_else(|| format!("custom app {app_id} not found"))?;
                let app = custom_apps
                    .get_mcp_server(connector.workspace_id, connector.user_id, &slug)
                    .await
                    .map_err(|e| e.to_string())?;
                let arg_map = match args {
                    serde_json::Value::Object(m) => m,
                    _ => serde_json::Map::new(),
                };
                let out = custom_apps
                    .call_mcp_tool(
                        &app,
                        tool,
                        arg_map,
                        vesper_customapps::customapps::McpCallContext::default(),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                if out.as_object().is_some_and(|m| m.contains_key("content")) {
                    return Ok(out);
                }
                let text = match out {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                return Ok(serde_json::json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false,
                }));
            }
            let db_conn = runner_to_db_connector(connector);
            let res = connectors
                .call(&db_conn, tool, args)
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        })
    }
}

pub struct ExplorerMcpAdapter {
    pub explorer: Arc<vesper_runner::codegraph::Explorer>,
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
pub fn acting_user(ext: &axum::http::Extensions) -> Result<&User, ApiError> {
    ext.get::<User>().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::NoUser,
            "no workspace user yet: restart the API to seed one",
        )
    })
}

/// Wraps the API route groups in the core routes, the fallbacks and the
/// middleware stack. `routes` (the merged route groups) gets the core routes
/// and `state`; each `extra` router (e.g. the MCP router) is merged after it,
/// in order, before the middleware stack wraps the mux.
pub fn assemble(mut state: AppState, routes: Router<AppState>, extra: Vec<Router>) -> Router {
    state.api_routes = Some(routes.clone());
    let mut app = Router::new()
        .route(CONTROL_PLANE_PAGE, get(control_plane::page))
        .route(HEALTH_PATH, get(health::health))
        .route(SIGN_IN_PATH, get(signin::sign_in))
        .route(SIGN_IN_PAGE, get(signin::sign_in_page))
        .route(AUTH_STATUS_PATH, get(owner::status))
        .route(AUTH_SETUP_PATH, post(owner::setup))
        .route(AUTH_LOGIN_PATH, post(owner::login))
        .merge(owner::passkeys::router())
        .route(AUTH_PASSWORD_PATH, post(owner::change_password))
        .route(AUTH_DEVICE_TOKEN_PATH, post(owner::device_token))
        .route(EVENTS_PATH, get(events::events))
        .merge(routes)
        .with_state(state.clone());

    for router in extra {
        app = app.merge(router);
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
        assert!(state.services.evals.executor.is_some());

        let updated = state.with_urls("https://vesper.example.com", "https://vesper.example.com");
        assert!(Arc::ptr_eq(&updated.services, &updated.mcp_deps.services));
        assert!(updated.services.connectors.is_some());
        assert!(updated.services.evals.executor.is_some());

        let custom_cfg =
            ApplicationServicesConfig::new(pool).with_public_url("https://custom.example.com");
        let reconfigured = updated.with_config(custom_cfg);
        assert!(Arc::ptr_eq(
            &reconfigured.services,
            &reconfigured.mcp_deps.services
        ));
        assert!(reconfigured.services.evals.executor.is_some());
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
