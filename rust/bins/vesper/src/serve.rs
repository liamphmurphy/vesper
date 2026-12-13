//! `vesper serve`, ported from `serve` in `server/cmd/vesper/main.go`:
//! migrate, ensure blob buckets, seed the first workspace, start the realtime
//! hub and background workers, and serve `vesper-http`'s router.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, anyhow};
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
use crate::wiring;
use crate::workers::{AppWorkers, WorkerDeps};

/// Go's `hs.Shutdown` budget once a signal arrives.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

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

    let enable_local_disk_folder_sync =
        std::env::var("VESPER_SERVER_FOLDER_SYNC").ok().as_deref() == Some("1");
    let workers = AppWorkers::start(WorkerDeps {
        pool: pool.clone(),
        blobs: Arc::clone(&blobs),
        artifact_bucket: cfg.blob.artifact_bucket.clone(),
        data_dir: PathBuf::new(),
        secret_box: secret_box.clone(),
        runs: Arc::clone(&state.runs),
        pr_sync_interval_secs: cfg.pr_sync_interval_secs,
        memory_consolidate_interval_secs: cfg.memory_consolidate_interval_secs,
        enable_local_disk_folder_sync,
        cancel: bg_cancel.clone(),
    })
    .await
    .with_local_leases(Arc::clone(&state.local_leases))
    .with_node_leases(Arc::clone(&state.node_leases), cfg.public_url.clone());
    state.anonymous_api = cfg.no_sign_in;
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

    let listener = bind(&cfg.addr).await?;
    tracing::info!(addr = %cfg.addr, version = %cfg.version, "listening");
    log_first_sign_in_link(cfg, &pool).await?;

    let result = serve_router(listener, router(state), hub.clone(), shutdown).await;
    bg_cancel.cancel();
    workers.stop().await;
    speech_broker.close();
    hub.close();
    hub_task.abort();
    result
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

/// Binds Go's address forms: ":8000" listens on every interface (IPv6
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
