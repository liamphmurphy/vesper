//! `vesper serve`:
//! migrate, ensure blob buckets, seed the first workspace, start the realtime
//! hub and background workers, and serve `vesper-http`'s router.
//!
//! With `RUNNER_BACKEND` set to `fake` or `bwrap`, serve also
//! enrolls and attaches the in-process loopback Node Link runner `vesper app`
//! uses (bound to the seeded local user's workspace), so a single headless
//! process runs turns (CI, playgrounds, single-box installs). With it unset,
//! serve is a pure control plane for enrolled `vesper runner` nodes.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use vesper_core::auth::{SIGN_IN_CODE_TTL, hash_password};
use vesper_core::blob;
use vesper_core::config::{Config, isolates_backend};
use vesper_core::secrets::SecretBox;
use vesper_db::identity;
use vesper_http::{AppState, ApplicationServices, ApplicationServicesConfig, router, session};
use vesper_realtime::hub::Hub;

use crate::commands::{Shutdown, connect, go_duration, sign_in_link};
use crate::harness_creds::{WorkspaceSecrets, configure_runs};
use crate::runner_node_cmd::{
    LoopbackNodeLinkHandle, provision_local_loopback_node, spawn_local_loopback_node,
};
use crate::wiring;
use crate::workers::{AppWorkers, WorkerDeps};

/// Shutdown budget once a signal arrives.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// How long serve waits for its loopback runner to finish its in-flight turns
/// and disconnect on shutdown.
const LOOPBACK_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// What `vesper serve` does about running turns itself, from the raw
/// `RUNNER_BACKEND` (the config's default of `microvm` must not count as set).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServeRunnerMode {
    /// Unset: pure control plane; turns go to enrolled `vesper runner` nodes.
    ControlPlaneOnly,
    /// `fake`: in-process loopback node, stand-in harnesses as host processes.
    LoopbackProcess,
    /// `bwrap`: in-process loopback node, harnesses inside bubblewrap.
    LoopbackBwrap,
    /// `microvm` / `auto`: needs `vesper app` or an enrolled `vesper runner`.
    Unsupported,
}

impl ServeRunnerMode {
    pub(crate) fn from_backend(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" => Self::ControlPlaneOnly,
            "fake" => Self::LoopbackProcess,
            "bwrap" => Self::LoopbackBwrap,
            _ => Self::Unsupported,
        }
    }

    fn sandbox_mode(self) -> Option<vesper_node::NodeSandboxMode> {
        match self {
            Self::LoopbackProcess => Some(vesper_node::NodeSandboxMode::Process),
            Self::LoopbackBwrap => Some(vesper_node::NodeSandboxMode::Bwrap),
            Self::ControlPlaneOnly | Self::Unsupported => None,
        }
    }
}

/// The loopback base URL serve's own runner dials: the bound port on
/// 127.0.0.1 (or the bound loopback address itself). A specific non-loopback
/// bind address is refused, since nothing would answer on loopback.
pub(crate) fn loopback_base_url(bound: SocketAddr) -> anyhow::Result<String> {
    let ip = bound.ip();
    if ip.is_unspecified() {
        return Ok(format!("http://127.0.0.1:{}", bound.port()));
    }
    if ip.is_loopback() {
        return Ok(format!("http://{bound}"));
    }
    bail!(
        "RUNNER_BACKEND makes vesper serve run turns on an in-process loopback runner, \
         which needs API_ADDR on a loopback or wildcard address (got {bound})"
    )
}

pub async fn serve(shutdown: Shutdown) -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let pool = connect(&cfg, shutdown.clone()).await?;
    tracing::info!("migrations applied");
    if let Err(err) = vesper_search::configure(&pool, cfg.search_index_dir.clone()).await {
        tracing::warn!(err = %err, "search index directory not configured; using memory");
    }
    let result = run(&cfg, pool.clone(), shutdown).await;
    pool.close().await;
    result
}

/// Fails push requests a previous process left in `pushing` (it crashed or
/// restarted mid-ship), so their cards offer a retry instead of spinning
/// forever. Best effort: a failure here must not stop the server.
pub(crate) async fn recover_interrupted_pushes(pool: &PgPool) {
    match vesper_dev::pushreq::fail_interrupted(pool).await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(count = n, "failed push requests interrupted by a restart"),
        Err(err) => tracing::warn!(err = %err, "recover interrupted push requests"),
    }
}

async fn run(cfg: &Config, pool: PgPool, shutdown: Shutdown) -> anyhow::Result<()> {
    let blobs = Arc::new(blob::Store::new(&cfg.blob));
    tokio::time::timeout(Duration::from_secs(60), blobs.ensure_buckets())
        .await
        .map_err(|_| anyhow!("context deadline exceeded"))??;

    let opts = vesper_db::seed::Options {
        demo: cfg.seed,
        user_name: cfg.local_user_name.clone(),
        user_email: cfg.local_user_email.clone(),
    };
    let created = vesper_db::seed::run(&pool, &opts, hash_password)
        .await
        .context("seed")?;
    if created {
        tracing::info!(demo = cfg.seed, "seeded first workspace");
    }
    recover_interrupted_pushes(&pool).await;

    let secret_box = SecretBox::new(&cfg.secrets_key)?.map(Arc::new);
    if secret_box.is_none() {
        tracing::warn!("SECRETS_KEY is not set: storing secrets is disabled");
    }
    let harness_secrets = WorkspaceSecrets::new(pool.clone(), secret_box.clone());

    let hub = Hub::new();
    let hub_task = tokio::spawn({
        let (hub, pool, stop) = (hub.clone(), pool.clone(), shutdown.clone());
        async move { hub.run(pool, stop.wait()).await }
    });
    if cfg.no_sign_in {
        tracing::warn!(
            "VESPER_NO_SIGNIN is on: the API serves anyone who reaches it as the local user, without signing in"
        );
    }
    let bg_cancel = CancellationToken::new();
    {
        let cancel = bg_cancel.clone();
        let stop = shutdown.clone();
        tokio::spawn(async move {
            stop.wait().await;
            cancel.cancel();
        });
    }

    let isolated = isolates_backend(&cfg.runner.backend);
    let services_cfg = ApplicationServicesConfig::new(pool.clone())
        .with_blobs(Some(Arc::clone(&blobs)))
        .with_secrets_key(secret_box.clone())
        .with_public_url(cfg.public_url.as_str())
        .with_artifact_bucket(cfg.blob.artifact_bucket.clone());
    let services = Arc::new(ApplicationServices::try_new(services_cfg)?);
    let secrets_svc = vesper_db::secrets::Service::new(pool.clone(), secret_box.clone());
    let media_svc = wiring::build_media_service(pool.clone(), secrets_svc);
    let speech_broker = Arc::new(vesper_comms::speech::Broker::new(Duration::from_secs(120)));
    let usage = wiring::build_usage_service(pool.clone(), isolated);
    let codegraph = Arc::new(vesper_runner::codegraph::Explorer::new(
        Some(pool.clone()),
        None,
    ));
    let nixpkgs_resolver: Arc<dyn vesper_runner::vmdeps::ChannelResolver> =
        Arc::new(vesper_runner::vmdeps::HydraChannelResolver::new());

    let mut state = AppState::with_runs(
        pool.clone(),
        hub.clone(),
        Arc::clone(&blobs),
        cfg.version.as_str(),
        |runs| {
            configure_runs(runs, &harness_secrets, &pool, isolated);
            runs.rollover_context_tokens = cfg.rollover_context_tokens;
            runs.gemini_image_status = Some(wiring::gemini_image_status_fn(Arc::clone(&media_svc)));
        },
    )
    .with_urls(cfg.public_url.as_str(), cfg.web_url.as_str())
    .with_services(services)
    .with_usage(usage)
    .with_codegraph(codegraph)
    .with_speech_broker(Arc::clone(&speech_broker))
    .with_nixpkgs_resolver(nixpkgs_resolver)
    .with_artifact_bucket(cfg.blob.artifact_bucket.as_str());

    let runner_mode =
        ServeRunnerMode::from_backend(&std::env::var("RUNNER_BACKEND").unwrap_or_default());
    if runner_mode == ServeRunnerMode::LoopbackBwrap
        && !vesper_runner::engine::bwrap::BwrapBackend::is_available()
    {
        bail!("RUNNER_BACKEND=bwrap requested, but `bwrap` was not found on PATH");
    }
    if runner_mode == ServeRunnerMode::Unsupported {
        tracing::warn!(
            backend = %cfg.runner.backend,
            "vesper serve does not run microVM turns itself: use `vesper app`, or enroll a \
             `vesper runner` node; serving as a pure control plane"
        );
    }

    // Bind before starting the node dispatcher: serve's own loopback runner
    // dials the bound port, and turns it runs reach this API through it.
    let listener = bind(&cfg.addr).await?;
    let bound_addr = listener.local_addr().context("local addr")?;
    let loopback_url = runner_mode
        .sandbox_mode()
        .map(|_| loopback_base_url(bound_addr))
        .transpose()?;
    // Where Node Link runners reach the control plane (MCP, CAS blobs). With
    // the loopback runner, that is RUNNER_MCP_URL when set, else the bound
    // loopback address (PUBLIC_URL may be a proxy this box can't loop through).
    let node_public_url = match &loopback_url {
        Some(url) => std::env::var("RUNNER_MCP_URL")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty())
            .map(|v| v.strip_suffix("/mcp").map(str::to_string).unwrap_or(v))
            .unwrap_or_else(|| url.clone()),
        None => cfg.public_url.clone(),
    };

    crate::wiring::start_workloads(&state, bg_cancel.clone(), cfg.runner.playground_idle_ttl);
    let workers = AppWorkers::start(WorkerDeps {
        pool: pool.clone(),
        blobs: Arc::clone(&blobs),
        artifact_bucket: cfg.blob.artifact_bucket.clone(),
        data_dir: PathBuf::new(),
        secret_box: secret_box.clone(),
        runs: Arc::clone(&state.runs),
        pr_sync_interval_secs: cfg.pr_sync_interval_secs,
        memory_consolidate_interval_secs: cfg.memory_consolidate_interval_secs,
        cancel: bg_cancel.clone(),
    })
    .await
    .with_node_leases(Arc::clone(&state.node_leases), node_public_url)
    .with_node_jobs(
        Arc::clone(&state.node_jobs),
        Arc::clone(&state.node_leases),
        state.nixpkgs_resolver.clone(),
    );
    state.anonymous_api = cfg.no_sign_in;
    // The phone reaches a standalone server at PUBLIC_URL; there is no
    // separate companion TLS listener here as there is in `vesper app`.
    state.companion_enabled = cfg.companion_enabled;
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    if let Some(fonts_dir) = crate::app_wiring::resolve_fonts_dir(exe_dir.as_deref()) {
        state = state.with_pdf_fonts_dir(fonts_dir);
    }
    if !cfg.design_worker_url.trim().is_empty() && !cfg.design_worker_token.trim().is_empty() {
        state = state.with_design_worker(
            cfg.design_worker_url.as_str(),
            cfg.design_worker_token.as_str(),
        );
    }
    if let Some(sb) = secret_box {
        state = state.with_secret_box(sb);
    }
    if let Some(sem) = workers.semantic() {
        state = state.with_semantic(sem);
    }
    if let Some(fs_svc) = workers.folder_sync() {
        state = state.with_folder_sync(fs_svc);
    }
    if let Some(bridge) = workers.msg_bridge() {
        state = state.with_msg_bridge(bridge);
    }
    if let Some(mail) = workers.mail() {
        state = state.with_mail(mail);
    }
    if let Some(push) = workers.push() {
        state = state.with_push(push);
    }

    tracing::info!(addr = %cfg.addr, version = %cfg.version, "listening");
    log_first_sign_in_link(cfg, &pool).await?;

    let loopback_node = match (runner_mode.sandbox_mode(), &loopback_url) {
        (Some(sandbox_mode), Some(url)) => {
            Some(start_loopback_runner(cfg, &pool, url, sandbox_mode).await?)
        }
        _ => None,
    };

    let result = serve_router(listener, router(state), hub.clone(), shutdown).await;
    bg_cancel.cancel();
    if let Some(handle) = loopback_node {
        match tokio::time::timeout(LOOPBACK_SHUTDOWN_TIMEOUT, handle.shutdown()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(err = %format!("{err:#}"), "loopback runner shutdown"),
            Err(_) => tracing::warn!("loopback runner did not stop in time"),
        }
    }
    workers.stop().await;
    speech_broker.close();
    hub.close();
    hub_task.abort();
    result
}

/// Enrolls (or rotates) the loopback `runner_nodes` credential for the seeded
/// local user's workspace and attaches the in-process Node Link runner that
/// dials `loopback_url`, with workspaces under `RUNNER_DATA_DIR/loopback-node`.
async fn start_loopback_runner(
    cfg: &Config,
    pool: &PgPool,
    loopback_url: &str,
    sandbox_mode: vesper_node::NodeSandboxMode,
) -> anyhow::Result<LoopbackNodeLinkHandle> {
    let slot_limit = std::env::var("RUNNER_MAX_CONCURRENT")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or_else(|| u32::try_from(cfg.runner.max_concurrent).unwrap_or(0))
        .max(1);
    let backend = cfg.runner.backend.trim().to_ascii_lowercase();
    let mut node_token = provision_local_loopback_node(pool, &backend, slot_limit, &cfg.version)
        .await
        .context("enroll serve's loopback runner")?;
    let data_dir = PathBuf::from(&cfg.runner.data_dir).join("loopback-node");
    let res = spawn_local_loopback_node(
        loopback_url,
        &node_token,
        data_dir.clone(),
        slot_limit,
        sandbox_mode,
    )
    .await;
    vesper_node::zeroize_string(&mut node_token);
    let handle = res.context("attach serve's loopback runner")?;
    tracing::info!(
        node_id = handle.node_id(),
        backend = %backend,
        slot_limit,
        url = %loopback_url,
        data_dir = %data_dir.display(),
        "running turns on an in-process loopback Node Link runner"
    );
    Ok(handle)
}

/// Serves an axum router on `listener` until `shutdown` fires, closing the
/// realtime `hub` so open `/events` streams do not stall graceful shutdown.
pub(crate) async fn serve_router(
    listener: TcpListener,
    app: axum::Router,
    hub: Hub,
    shutdown: Shutdown,
) -> anyhow::Result<()> {
    let server = axum::serve(listener, app).with_graceful_shutdown({
        let (hub, stop) = (hub.clone(), shutdown.clone());
        async move {
            stop.wait().await;
            // Open /events streams would hold graceful shutdown to its deadline.
            hub.close();
        }
    });
    let mut server = std::pin::pin!(server.into_future());
    tokio::select! {
        r = &mut server => r.map_err(anyhow::Error::from),
        () = shutdown.wait() => match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut server).await {
            Ok(r) => r.map_err(anyhow::Error::from),
            Err(_) => Err(anyhow!("context deadline exceeded")),
        },
    }
}

/// Binds address forms: ":8000" listens on every interface (IPv6
/// dual-stack where available, else IPv4), "host:port" on that host.
pub(crate) async fn bind(addr: &str) -> anyhow::Result<TcpListener> {
    let Some(port) = addr.strip_prefix(':') else {
        return TcpListener::bind(addr)
            .await
            .with_context(|| format!("listen tcp {addr}"));
    };
    match TcpListener::bind(format!("[::]:{port}")).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind(format!("0.0.0.0:{port}"))
            .await
            .with_context(|| format!("listen tcp {addr}")),
    }
}

/// Tells a fresh install's owner where to start: an unclaimed install is
/// set up in the browser, and a claimed one with no password and no
/// signed-in browser can only be opened with a sign-in link. The link is
/// one-time and short-lived; `vesper sign-in-link` makes more.
async fn log_first_sign_in_link(cfg: &Config, pool: &PgPool) -> anyhow::Result<()> {
    if cfg.no_sign_in {
        return Ok(());
    }
    let Some(user) = identity::get_local_user(pool).await? else {
        return Ok(());
    };
    if user.claimed_at.is_none() {
        tracing::info!(
            url = %cfg.web_url,
            "Vesper isn't set up yet: open it in a browser to choose your username and password"
        );
        return Ok(());
    }
    if user.password_set_at.is_some() || identity::count_browser_sessions(pool).await? > 0 {
        return Ok(());
    }
    let code = session::new_sign_in_code(pool).await?;
    tracing::info!(
        url = %sign_in_link(cfg, &code),
        expires_in = %go_duration(SIGN_IN_CODE_TTL),
        "no browser is signed in yet: open this link to sign in"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serve_runner_mode_follows_raw_runner_backend() {
        assert_eq!(
            ServeRunnerMode::from_backend(""),
            ServeRunnerMode::ControlPlaneOnly
        );
        assert_eq!(
            ServeRunnerMode::from_backend("  "),
            ServeRunnerMode::ControlPlaneOnly
        );
        for b in ["fake", "FAKE"] {
            assert_eq!(
                ServeRunnerMode::from_backend(b),
                ServeRunnerMode::LoopbackProcess,
                "{b}"
            );
        }
        assert_eq!(
            ServeRunnerMode::from_backend("bwrap"),
            ServeRunnerMode::LoopbackBwrap
        );
        for b in ["microvm", "auto", "process"] {
            assert_eq!(
                ServeRunnerMode::from_backend(b),
                ServeRunnerMode::Unsupported,
                "{b}"
            );
        }
        assert_eq!(
            ServeRunnerMode::LoopbackBwrap.sandbox_mode(),
            Some(vesper_node::NodeSandboxMode::Bwrap)
        );
        assert_eq!(ServeRunnerMode::Unsupported.sandbox_mode(), None);
    }

    #[test]
    fn loopback_base_url_dials_the_bound_port_on_loopback() {
        let url = |s: &str| loopback_base_url(s.parse().expect("addr"));
        assert_eq!(url("0.0.0.0:8000").unwrap(), "http://127.0.0.1:8000");
        assert_eq!(url("[::]:8000").unwrap(), "http://127.0.0.1:8000");
        assert_eq!(url("127.0.0.1:9000").unwrap(), "http://127.0.0.1:9000");
        assert_eq!(url("[::1]:9000").unwrap(), "http://[::1]:9000");
        assert!(url("10.1.2.3:8000").is_err());
    }
}
