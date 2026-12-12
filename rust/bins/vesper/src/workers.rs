//! Background pollers supervised by `vesper app` and `vesper serve`, mirroring
//! Go's `server/cmd/vesper/app.go:298-326` and `server/cmd/vesper/main.go:209-242`.
//!
//! Each worker runs until [`AppWorkers::stop`] cancels the shared
//! [`CancellationToken`] and flips the shared [`watch::Sender<bool>`] shutdown
//! signal, then joins cleanly within a bounded shutdown timeout.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::secrets::SecretBox;
use vesper_dev::githubpr::{self, ApprovalSyncer, GitHubPrError, Revealer};
use vesper_proto::runner_node::NodeAdminState;
use vesper_realtime::node_lease::NodeLeaseCoordinator;
use vesper_runner::agents::store::{
    CreateAssistantAgentParams, assistant_agent, create_assistant_agent, default_chat_agent,
};
use vesper_runner::engine::chat_suggestions::{CHAT_SUGGESTION_ICONS, parse_chat_suggestions};
use vesper_runner::engine::mail_triage::{
    MAIL_TRIAGE_BATCH_SIZE, MAIL_TRIAGE_STALE, MAX_TRIAGE_ATTEMPTS, build_mail_triage_prompt,
    parse_mail_triage_verdicts,
};
use vesper_runner::engine::runner_sweep::{
    STALE_CHAT_ATTACHMENT_AGE, STALE_LINK_PREVIEW_AGE, TEMPORARY_CHAT_TTL,
};
use vesper_runner::engine::turn_compiler::{CompileTurnInput, TurnCompiler};
use vesper_runner::runs::learning_advance::advance_learning_courses;
use vesper_runner::runs::workflow::WorkflowEngine;
use vesper_runner::store::models::RunTurn;
use vesper_runner::store::{
    chat as qc, chat_suggestions as qcs, mail as qmail, runner as qr, runs as qruns,
};

const WORKER_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const MAIL_POLL_INTERVAL: Duration = Duration::from_secs(15);
const SCHEDULE_POLL_INTERVAL: Duration = Duration::from_secs(60);
const ORCHESTRATOR_POLL_INTERVAL: Duration = Duration::from_secs(10);
const NODE_DISPATCH_POLL_INTERVAL: Duration = Duration::from_secs(2);
const NODE_TURN_CLAIM_TTL_SECS: i64 = 90;
const CHAT_GC_POLL_INTERVAL: Duration = Duration::from_secs(10 * 60);
const LISTEN_BACKOFF_MIN: Duration = Duration::from_secs(1);
const LISTEN_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Dependencies required to start all `vesper app` background pollers.
pub struct WorkerDeps {
    pub pool: PgPool,
    pub blobs: Arc<blob::Store>,
    pub artifact_bucket: String,
    pub data_dir: PathBuf,
    pub secret_box: Option<Arc<SecretBox>>,
    pub runs: Arc<vesper_runner::runs::Service>,
    pub pr_sync_interval_secs: i64,
    pub memory_consolidate_interval_secs: i64,
    pub cancel: CancellationToken,
}

/// Adapts [`vesper_db::secrets::Service`] to `vesper-dev`'s [`Revealer`] seam.
struct SecretsRevealer(vesper_db::secrets::Service);

impl Revealer for SecretsRevealer {
    fn reveal(
        &self,
        ws: Uuid,
        name: &str,
    ) -> githubpr::approvals::BoxFuture<'_, Result<String, GitHubPrError>> {
        let name = name.to_owned();
        Box::pin(async move { self.0.reveal(ws, &name).await.map_err(GitHubPrError::from) })
    }
}

struct NodeDispatchContext {
    pool: PgPool,
    blobs: Arc<blob::Store>,
    artifact_bucket: String,
    secret_box: Option<Arc<SecretBox>>,
    wake_rx: watch::Receiver<u64>,
}

/// Owns all background worker tasks started by `vesper app` / `vesper serve`
/// and exposes the shared live service instances so `AppState` and the
/// background workers share the exact same instances.
pub struct AppWorkers {
    cancel: CancellationToken,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<(&'static str, JoinHandle<()>)>,
    wiki_thread: Option<std::thread::JoinHandle<()>>,
    semantic: Option<Arc<vesper_knowledge::semantic::Service>>,
    folder_sync: Option<Arc<vesper_knowledge::wiki::FolderSyncService>>,
    msg_bridge: Option<Arc<vesper_comms::msgbridge::Service>>,
    mail: Option<Arc<vesper_comms::mail::service::Service>>,
    push: Option<Arc<vesper_realtime::push::Service>>,
    node_dispatch: Option<NodeDispatchContext>,
}

impl AppWorkers {
    /// Spawns all background pollers matching Go's `vesper app` / `vesper serve`
    /// supervisors.
    pub async fn start(deps: WorkerDeps) -> Self {
        let cancel = deps.cancel.child_token();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks: Vec<(&'static str, JoinHandle<()>)> = Vec::new();

        // 1 & 2. Knowledge vault worker + Knowledge folder sync loop.
        // Both `wiki::Service::run_vault_worker` and `FolderSyncService::run_loop`
        // call into `vesper-knowledge` artifact writes that hold a `!Sync`
        // `Box<dyn AsyncRead>` across an `.await`, so their futures are `!Send`.
        // Run both concurrently on a dedicated lightweight current-thread Tokio
        // runtime so they execute cleanly alongside the multi-threaded runtime.
        let (wiki_thread, folder_sync) = {
            let vault_artifacts = vesper_knowledge::artifacts::Service {
                pool: deps.pool.clone(),
                blobs: Some(Arc::clone(&deps.blobs)),
                bucket: deps.artifact_bucket.clone(),
            };
            let vault_wiki =
                vesper_knowledge::wiki::Service::new(deps.pool.clone(), vault_artifacts);

            let sync_artifacts = vesper_knowledge::artifacts::Service {
                pool: deps.pool.clone(),
                blobs: Some(Arc::clone(&deps.blobs)),
                bucket: deps.artifact_bucket.clone(),
            };
            let sync_wiki = vesper_knowledge::wiki::Service::new(deps.pool.clone(), sync_artifacts);
            // Shared with the MCP tools (Go hands one folder-sync service to
            // both the loop and `agentapi.Deps.FolderSync`).
            let folder_sync = Arc::new(vesper_knowledge::wiki::FolderSyncService::new(sync_wiki));
            let loop_sync = Arc::clone(&folder_sync);

            let vault_cancel = cancel.clone();
            let sync_cancel = cancel.clone();
            let handle = match std::thread::Builder::new()
                .name("vesper-wiki-workers".to_owned())
                .spawn(move || {
                    match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt.block_on(async move {
                            tokio::join!(
                                vault_wiki.run_vault_worker(vault_cancel),
                                loop_sync.run_loop(sync_cancel),
                            );
                        }),
                        Err(err) => {
                            tracing::warn!(err = %err, "failed to build wiki workers runtime");
                        }
                    }
                }) {
                Ok(handle) => Some(handle),
                Err(err) => {
                    tracing::warn!(err = %err, "failed to spawn wiki workers thread");
                    None
                }
            };
            (handle, folder_sync)
        };

        // 3. Mail Butler background poller.
        let mail_svc = Arc::new(vesper_comms::mail::service::Service::new(
            deps.pool.clone(),
            deps.secret_box.clone(),
        ));
        {
            let mail = Arc::clone(&mail_svc);
            let rx = shutdown_rx.clone();
            tasks.push((
                "mail-poller",
                tokio::spawn(async move {
                    mail.run(MAIL_POLL_INTERVAL, rx).await;
                }),
            ));
        }

        // 4. Messaging bridge sync loop.
        let msg_bridge = Arc::new(vesper_comms::msgbridge::Service::new(
            Some(deps.pool.clone()),
            Vec::new(),
        ));
        {
            let sync_bridge = Arc::clone(&msg_bridge);
            let rx = shutdown_rx.clone();
            tasks.push((
                "msgbridge",
                tokio::spawn(async move {
                    sync_bridge.start(rx).await;
                }),
            ));
        }

        // 5. APNs direct push notification dispatcher.
        let push_svc = Arc::new(vesper_realtime::push::Service::new(
            deps.pool.clone(),
            deps.secret_box.clone(),
        ));
        {
            let dispatcher =
                vesper_realtime::push::Dispatcher::new(deps.pool.clone(), Arc::clone(&push_svc));
            let cancel = cancel.clone();
            tasks.push((
                "push-dispatcher",
                tokio::spawn(async move {
                    dispatcher.run(cancel.cancelled_owned()).await;
                }),
            ));
        }

        // 6. Time-based automation trigger poller.
        {
            let runs = Arc::clone(&deps.runs);
            let cancel = cancel.clone();
            tasks.push((
                "automation-poller",
                tokio::spawn(async move {
                    runs.run_automation_poller(cancel).await;
                }),
            ));
        }

        let (node_wake_tx, node_wake_rx) = watch::channel::<u64>(0);
        let node_dispatch = NodeDispatchContext {
            pool: deps.pool.clone(),
            blobs: Arc::clone(&deps.blobs),
            artifact_bucket: deps.artifact_bucket.clone(),
            secret_box: deps.secret_box.clone(),
            wake_rx: node_wake_rx,
        };

        // 6b-6e. Pure-DB/blob control-plane orchestrators:
        // - Postgres `vesper_work` / `vesper_changes` listener with backoff
        // - Scheduled task starter & settler (`run_due_scheduled` + `settle_scheduled`)
        // - Workflow, research, and guided-learning step advancement
        // - Temporary expired chat + detached attachment/media/link-preview blob GC
        {
            let (schedule_wake_tx, schedule_wake_rx) = mpsc::channel::<()>(1);
            let (orchestrator_wake_tx, orchestrator_wake_rx) = mpsc::channel::<()>(1);

            {
                let pool = deps.pool.clone();
                let cancel = cancel.clone();
                let sched_tx = schedule_wake_tx;
                let orch_tx = orchestrator_wake_tx;
                let node_tx = node_wake_tx;
                tasks.push((
                    "control-plane-listener",
                    tokio::spawn(async move {
                        run_control_plane_listener(pool, sched_tx, orch_tx, node_tx, cancel).await;
                    }),
                ));
            }

            {
                let runs = Arc::clone(&deps.runs);
                let cancel = cancel.clone();
                tasks.push((
                    "scheduled-tasks",
                    tokio::spawn(async move {
                        run_scheduled_worker(
                            runs,
                            SCHEDULE_POLL_INTERVAL,
                            schedule_wake_rx,
                            cancel,
                        )
                        .await;
                    }),
                ));
            }

            {
                let pool = deps.pool.clone();
                let runs = Arc::clone(&deps.runs);
                let workflows = runs.workflows();
                let cancel = cancel.clone();
                tasks.push((
                    "control-plane-orchestrator",
                    tokio::spawn(async move {
                        run_orchestrator_worker(
                            pool,
                            runs,
                            workflows,
                            ORCHESTRATOR_POLL_INTERVAL,
                            orchestrator_wake_rx,
                            cancel,
                        )
                        .await;
                    }),
                ));
            }

            {
                let pool = deps.pool.clone();
                let runs = Arc::clone(&deps.runs);
                let blobs = Arc::clone(&deps.blobs);
                let artifact_bucket = deps.artifact_bucket.clone();
                let cancel = cancel.clone();
                tasks.push((
                    "chat-blob-gc",
                    tokio::spawn(async move {
                        run_chat_blob_gc_worker(
                            pool,
                            runs,
                            blobs,
                            artifact_bucket,
                            CHAT_GC_POLL_INTERVAL,
                            cancel,
                        )
                        .await;
                    }),
                ));
            }
        }

        // 7. Personal memory consolidation ticker.
        if let Ok(secs) = u64::try_from(deps.memory_consolidate_interval_secs)
            && secs > 0
        {
            let pool = deps.pool.clone();
            let interval = Duration::from_secs(secs);
            let cancel = cancel.clone();
            tasks.push((
                "memory-consolidation",
                tokio::spawn(async move {
                    vesper_knowledge::memory::consolidate::run_consolidation(
                        pool,
                        interval,
                        cancel.cancelled_owned(),
                    )
                    .await;
                }),
            ));
        }

        // 8. GitHub PR approval syncer.
        if let Ok(secs) = u64::try_from(deps.pr_sync_interval_secs)
            && secs > 0
        {
            let secrets_svc =
                vesper_db::secrets::Service::new(deps.pool.clone(), deps.secret_box.clone());
            let syncer = ApprovalSyncer {
                pool: deps.pool.clone(),
                secrets: Arc::new(SecretsRevealer(secrets_svc)),
                github: Arc::new(githubpr::Service::default()),
            };
            let interval = Duration::from_secs(secs);
            let cancel = cancel.clone();
            tasks.push((
                "github-pr-approvals",
                tokio::spawn(async move {
                    run_approvals_poller(syncer, interval, cancel).await;
                }),
            ));
        }

        // 9. Semantic indexer, sleep consolidator, and macOS neural model upgrade.
        // These loops run until dropped, so each is wrapped in `tokio::select!`
        // against `cancel` and `semantic.close()` is called during `stop()`.
        let embedder =
            vesper_knowledge::semantic::default_embedder_for_data_dir(&deps.data_dir).await;
        let semantic_blobs: Arc<dyn vesper_knowledge::semantic::BlobReader> = deps.blobs;
        let semantic = Arc::new(
            vesper_knowledge::semantic::Service::new(deps.pool.clone(), Some(embedder))
                .with_blobs(semantic_blobs, deps.artifact_bucket),
        );
        let data_dir = deps.data_dir;
        if !cfg!(test) {
            let sem = Arc::clone(&semantic);
            let cancel = cancel.clone();
            tasks.push((
                "semantic-neural-upgrade",
                tokio::spawn(async move {
                    tokio::select! {
                        () = cancel.cancelled() => {}
                        () = sem.start_neural_model_upgrade(&data_dir) => {}
                    }
                }),
            ));
        }
        {
            let sem = Arc::clone(&semantic);
            let cancel = cancel.clone();
            tasks.push((
                "semantic-indexer",
                tokio::spawn(async move {
                    tokio::select! {
                        () = cancel.cancelled() => {}
                        () = sem.run_indexer() => {}
                    }
                }),
            ));
        }
        {
            let sem = Arc::clone(&semantic);
            let cancel = cancel.clone();
            tasks.push((
                "semantic-sleep-consolidator",
                tokio::spawn(async move {
                    tokio::select! {
                        () = cancel.cancelled() => {}
                        () = sem.run_sleep_consolidator() => {}
                    }
                }),
            ));
        }

        Self {
            cancel,
            shutdown_tx,
            tasks,
            wiki_thread,
            semantic: Some(semantic),
            folder_sync: Some(folder_sync),
            msg_bridge: Some(msg_bridge),
            mail: Some(mail_svc),
            push: Some(push_svc),
            node_dispatch: Some(node_dispatch),
        }
    }

    /// Attaches a [`NodeLeaseCoordinator`] to `AppWorkers` (Wave 2 1.1b), spawning
    /// the background control-plane dispatcher that queue-ifies pending
    /// `mail_triage_queue`, `war_room`, and `chat_suggestions` items and compiles +
    /// assigns queued turns onto connected runner nodes via [`TurnCompiler`].
    #[must_use]
    pub fn with_node_leases(
        mut self,
        leases: Arc<NodeLeaseCoordinator>,
        public_url: String,
    ) -> Self {
        if let Some(ctx) = self.node_dispatch.take() {
            let compiler =
                TurnCompiler::with_secret_box(ctx.pool.clone(), ctx.secret_box, public_url)
                    .with_blobs(ctx.blobs, ctx.artifact_bucket);
            let cancel = self.cancel.clone();
            self.tasks.push((
                "node-turn-dispatcher",
                tokio::spawn(async move {
                    run_node_dispatcher_worker(
                        ctx.pool,
                        compiler,
                        leases,
                        NODE_DISPATCH_POLL_INTERVAL,
                        ctx.wake_rx,
                        cancel,
                    )
                    .await;
                }),
            ));
        }
        self
    }

    /// The semantic index the indexer loops feed; the MCP search tools share it.
    pub fn semantic(&self) -> Option<Arc<vesper_knowledge::semantic::Service>> {
        self.semantic.clone()
    }

    /// The folder-sync service whose loop runs here (Go `Server.FolderSync`).
    pub fn folder_sync(&self) -> Option<Arc<vesper_knowledge::wiki::FolderSyncService>> {
        self.folder_sync.clone()
    }

    /// The messaging bridge whose sync loop runs here (Go `Server.MsgBridge`).
    pub fn msg_bridge(&self) -> Option<Arc<vesper_comms::msgbridge::Service>> {
        self.msg_bridge.clone()
    }

    pub fn mail(&self) -> Option<Arc<vesper_comms::mail::service::Service>> {
        self.mail.clone()
    }

    pub fn push(&self) -> Option<Arc<vesper_realtime::push::Service>> {
        self.push.clone()
    }

    /// Signals all workers to stop, waits up to 2 seconds for them to join
    /// cleanly (aborting any lingering tasks), and closes the semantic embedder.
    pub async fn stop(self) {
        self.stop_with_timeout(WORKER_STOP_TIMEOUT).await;
    }

    async fn stop_with_timeout(self, timeout: Duration) {
        self.cancel.cancel();
        let _ = self.shutdown_tx.send(true);

        let deadline = tokio::time::Instant::now() + timeout;

        for (name, mut handle) in self.tasks {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if tokio::time::timeout(remaining, &mut handle).await.is_err() {
                tracing::warn!(
                    worker = name,
                    "background worker did not stop in time; aborting"
                );
                handle.abort();
            }
        }

        if let Some(thread) = self.wiki_thread {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let join_fut = tokio::task::spawn_blocking(move || {
                let _ = thread.join();
            });
            if tokio::time::timeout(remaining, join_fut).await.is_err() {
                tracing::warn!("wiki workers thread did not stop in time");
            }
        }

        if let Some(semantic) = self.semantic {
            match tokio::time::timeout(timeout, semantic.close()).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(err = %err, "semantic service close warning");
                }
                Err(_) => {
                    tracing::warn!("semantic service close timed out");
                }
            }
        }
    }
}

async fn run_approvals_poller(
    syncer: ApprovalSyncer,
    interval: Duration,
    cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // First tick completes immediately; consume it since we sync once on entry
    // (matching Go's `ApprovalSyncer.Run`).
    ticker.tick().await;
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            res = syncer.once() => {
                if let Err(err) = res && !cancel.is_cancelled() {
                    tracing::warn!(err = %err, "github approvals");
                }
            }
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
        }
    }
}

fn delayed_ticker(interval: Duration) -> tokio::time::Interval {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker
}

fn signal(tx: &mpsc::Sender<()>) {
    let _ = tx.try_send(());
}

fn ago(d: Duration) -> DateTime<Utc> {
    Utc::now() - chrono::Duration::from_std(d).unwrap_or_else(|_| chrono::Duration::zero())
}

/// Classifies a Postgres notification into `(wake_scheduled, wake_orchestrator)`.
///
/// `scheduled.updated` is intentionally excluded: `settle_scheduled` updates
/// active `scheduled_task_runs` rows while a chat is running, which emits
/// `scheduled.updated` and would self-trigger if included.
fn classify_control_plane_notify(channel: &str, payload: &str) -> (bool, bool) {
    if channel == "vesper_work" {
        return match payload {
            "scheduled_task" => (true, false),
            _ => (false, false),
        };
    }
    if channel != "vesper_changes" {
        return (false, false);
    }
    #[derive(Deserialize)]
    struct ChangePayload {
        #[serde(default, rename = "type")]
        typ: String,
    }
    let Ok(parsed) = serde_json::from_str::<ChangePayload>(payload) else {
        return (false, false);
    };
    match parsed.typ.as_str() {
        "run.updated" | "chat.updated" | "approval.updated" => (true, true),
        _ => (false, false),
    }
}

fn should_wake_node_dispatcher(channel: &str, payload: &str) -> bool {
    if channel == "vesper_work" {
        return matches!(
            payload,
            "run" | "turn" | "scheduled_task" | "mail_triage" | "war_room" | "chat_suggestions"
        );
    }
    if channel != "vesper_changes" {
        return false;
    }
    #[derive(Deserialize)]
    struct ChangePayload {
        #[serde(default, rename = "type")]
        typ: String,
    }
    let Ok(parsed) = serde_json::from_str::<ChangePayload>(payload) else {
        return false;
    };
    matches!(
        parsed.typ.as_str(),
        "run.updated" | "chat.updated" | "approval.updated" | "war_room.updated" | "mail.updated"
    )
}

async fn run_control_plane_listener(
    pool: PgPool,
    schedule_wake: mpsc::Sender<()>,
    orchestrator_wake: mpsc::Sender<()>,
    node_wake: watch::Sender<u64>,
    cancel: CancellationToken,
) {
    let mut backoff = LISTEN_BACKOFF_MIN;
    while !cancel.is_cancelled() {
        let connected = tokio::select! {
            () = cancel.cancelled() => return,
            res = async {
                let mut l = PgListener::connect_with(&pool).await?;
                l.eager_reconnect(false);
                l.listen_all(["vesper_changes", "vesper_work"]).await?;
                Ok::<_, sqlx::Error>(l)
            } => res,
        };
        match connected {
            Ok(mut listener) => {
                backoff = LISTEN_BACKOFF_MIN;
                // Catch up on any state changes committed before LISTEN took effect
                // or while reconnecting after a dropped connection.
                signal(&schedule_wake);
                signal(&orchestrator_wake);
                node_wake.send_modify(|v| *v = v.wrapping_add(1));
                loop {
                    let next = tokio::select! {
                        () = cancel.cancelled() => return,
                        msg = listener.try_recv() => msg,
                    };
                    match next {
                        Ok(Some(n)) => {
                            let (sched, orch) =
                                classify_control_plane_notify(n.channel(), n.payload());
                            if sched {
                                signal(&schedule_wake);
                            }
                            if orch {
                                signal(&orchestrator_wake);
                            }
                            if should_wake_node_dispatcher(n.channel(), n.payload()) {
                                node_wake.send_modify(|v| *v = v.wrapping_add(1));
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            if !cancel.is_cancelled() {
                                tracing::debug!(err = %err, "control-plane PgListener disconnected; reconnecting");
                            }
                            break;
                        }
                    }
                }
            }
            Err(err) => {
                if !cancel.is_cancelled() {
                    tracing::debug!(
                        err = %err,
                        backoff_secs = backoff.as_secs(),
                        "control-plane PgListener connect failed; backing off"
                    );
                }
            }
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(backoff) => {}
        }
        backoff = backoff.saturating_mul(2).min(LISTEN_BACKOFF_MAX);
    }
}

async fn run_scheduled_worker(
    runs: Arc<vesper_runner::runs::Service>,
    interval: Duration,
    mut wake_rx: mpsc::Receiver<()>,
    cancel: CancellationToken,
) {
    tick_scheduled_once(&runs, &cancel).await;
    let mut ticker = delayed_ticker(interval);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
            Some(()) = wake_rx.recv() => {}
        }
        tick_scheduled_once(&runs, &cancel).await;
    }
}

async fn tick_scheduled_once(runs: &vesper_runner::runs::Service, cancel: &CancellationToken) {
    if cancel.is_cancelled() {
        return;
    }
    tokio::select! {
        () = cancel.cancelled() => return,
        res = runs.run_due_scheduled(cancel) => {
            if let Err(err) = res && !cancel.is_cancelled() {
                tracing::error!(err = %err, "start scheduled tasks");
            }
        }
    }
    tokio::select! {
        () = cancel.cancelled() => {},
        res = runs.settle_scheduled() => {
            if let Err(err) = res && !cancel.is_cancelled() {
                tracing::error!(err = %err, "settle scheduled tasks");
            }
        }
    }
}

async fn run_orchestrator_worker(
    pool: PgPool,
    runs: Arc<vesper_runner::runs::Service>,
    workflows: WorkflowEngine,
    interval: Duration,
    mut wake_rx: mpsc::Receiver<()>,
    cancel: CancellationToken,
) {
    advance_orchestrators_once(&pool, &runs, &workflows, &cancel).await;
    let mut ticker = delayed_ticker(interval);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
            Some(()) = wake_rx.recv() => {}
        }
        advance_orchestrators_once(&pool, &runs, &workflows, &cancel).await;
    }
}

async fn advance_orchestrators_once(
    pool: &PgPool,
    runs: &vesper_runner::runs::Service,
    workflows: &WorkflowEngine,
    cancel: &CancellationToken,
) {
    if cancel.is_cancelled() {
        return;
    }
    tokio::select! {
        () = cancel.cancelled() => return,
        res = workflows.advance_all() => {
            if let Err(err) = res && !cancel.is_cancelled() {
                tracing::warn!(err = %err, "advance workflows");
            }
        }
    }
    tokio::select! {
        () = cancel.cancelled() => return,
        res = runs.advance_research_jobs() => {
            if let Err(err) = res && !cancel.is_cancelled() {
                tracing::warn!(err = %err, "advance research");
            }
        }
    }
    tokio::select! {
        () = cancel.cancelled() => {},
        res = advance_learning_courses(pool) => {
            if let Err(err) = res && !cancel.is_cancelled() {
                tracing::warn!(err = %err, "advance learning");
            }
        }
    }
}

async fn run_chat_blob_gc_worker(
    pool: PgPool,
    runs: Arc<vesper_runner::runs::Service>,
    blobs: Arc<blob::Store>,
    artifact_bucket: String,
    interval: Duration,
    cancel: CancellationToken,
) {
    sweep_chat_and_blobs_once(&pool, &runs, &blobs, &artifact_bucket, &cancel).await;
    let mut ticker = delayed_ticker(interval);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
        }
        sweep_chat_and_blobs_once(&pool, &runs, &blobs, &artifact_bucket, &cancel).await;
    }
}

async fn sweep_chat_and_blobs_once(
    pool: &PgPool,
    runs: &vesper_runner::runs::Service,
    blobs: &blob::Store,
    artifact_bucket: &str,
    cancel: &CancellationToken,
) {
    // 1. Expired temporary chats (runs first so any detached media/uploads are
    // eligible for cleanup immediately below).
    let temp_cutoff = ago(TEMPORARY_CHAT_TTL);
    let temp_rows = tokio::select! {
        () = cancel.cancelled() => return,
        res = qc::expired_temporary_chats(pool, Some(temp_cutoff), 50) => match res {
            Ok(rows) => rows,
            Err(err) => {
                if !cancel.is_cancelled() {
                    tracing::warn!(err = %err, "sweep temporary chats");
                }
                Vec::new()
            }
        }
    };
    for row in temp_rows {
        if cancel.is_cancelled() {
            return;
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            res = runs.delete_idle_temporary_chat(row.workspace_id, row.id, temp_cutoff) => {
                if let Err(err) = res && !cancel.is_cancelled() {
                    tracing::warn!(chat = %row.id, err = %err, "delete temporary chat");
                }
            }
        }
    }

    // 2. Detached chat video and audio jobs + objects.
    let mut media_keys = tokio::select! {
        () = cancel.cancelled() => return,
        res = qr::delete_detached_chat_video_jobs(pool, 50) => match res {
            Ok(keys) => keys,
            Err(err) => {
                if !cancel.is_cancelled() {
                    tracing::warn!(err = %err, "sweep chat videos");
                }
                Vec::new()
            }
        }
    };
    tokio::select! {
        () = cancel.cancelled() => return,
        res = qr::delete_detached_chat_audio_jobs(pool, 50) => match res {
            Ok(audio) => media_keys.extend(audio),
            Err(err) => {
                if !cancel.is_cancelled() {
                    tracing::warn!(err = %err, "sweep chat audio");
                }
            }
        }
    }
    for key in media_keys {
        if cancel.is_cancelled() {
            return;
        }
        if let Err(err) = blobs.delete(artifact_bucket, &key).await
            && !cancel.is_cancelled()
        {
            tracing::warn!(key = %key, err = %err, "delete chat media object");
        }
    }

    // 3. Stale unbound/detached chat attachments + objects.
    let attachment_cutoff = ago(STALE_CHAT_ATTACHMENT_AGE);
    let attachment_keys = tokio::select! {
        () = cancel.cancelled() => return,
        res = qc::delete_stale_chat_attachments(pool, attachment_cutoff, 200) => match res {
            Ok(keys) => keys,
            Err(err) => {
                if !cancel.is_cancelled() {
                    tracing::warn!(err = %err, "sweep chat attachments");
                }
                Vec::new()
            }
        }
    };
    for key in attachment_keys {
        if cancel.is_cancelled() {
            return;
        }
        if let Err(err) = blobs.delete(artifact_bucket, &key).await
            && !cancel.is_cancelled()
        {
            tracing::warn!(key = %key, err = %err, "delete chat attachment object");
        }
    }

    // 4. Stale link previews + cached preview images.
    let preview_before = ago(STALE_LINK_PREVIEW_AGE);
    let preview_keys = tokio::select! {
        () = cancel.cancelled() => return,
        res = qr::delete_stale_link_previews(pool, preview_before, 100) => match res {
            Ok(keys) => keys,
            Err(err) => {
                if !cancel.is_cancelled() {
                    tracing::warn!(err = %err, "sweep link previews");
                }
                Vec::new()
            }
        }
    };
    for key in preview_keys.into_iter().filter(|k| !k.is_empty()) {
        if cancel.is_cancelled() {
            return;
        }
        if let Err(err) = blobs.delete(artifact_bucket, &key).await
            && !cancel.is_cancelled()
        {
            tracing::warn!(key = %key, err = %err, "delete link preview object");
        }
    }

    // 5. Slides and design images no deck uses any more. Deleting a deck (or
    // its chat) queues its blob keys in `deck_blob_sweep`; this reaps the ones
    // released over an hour ago that no copy still references.
    let stop = std::sync::atomic::AtomicBool::new(false);
    let cutoff = Utc::now()
        - chrono::Duration::from_std(vesper_knowledge::slides::BLOB_SWEEP_DELAY)
            .unwrap_or_else(|_| chrono::Duration::hours(1));
    tokio::select! {
        () = cancel.cancelled() => {}
        res = vesper_knowledge::slides::sweep_blobs(pool, blobs, artifact_bucket, cutoff, 100, &stop) => {
            match res {
                Ok(out) => {
                    for err in out.errors {
                        tracing::warn!(err = %err, "delete deck image object");
                    }
                }
                Err(err) => tracing::warn!(err = %err, "sweep deck images"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Wave 2 (1.1b): Plane 1 Control-Plane Node Turn & Background Job Dispatcher
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ControlPlaneJobMeta {
    MailTriage {
        account_id: Uuid,
        item_ids: Vec<Uuid>,
        allowed_folders: Vec<String>,
        default_folder: String,
    },
    ChatSuggestions {
        workspace_id: Uuid,
        user_id: Uuid,
        attempted_at: DateTime<Utc>,
    },
    WarRoom {
        session_id: Uuid,
        workspace_id: Uuid,
        user_id: Uuid,
    },
}

async fn run_node_dispatcher_worker(
    pool: PgPool,
    compiler: TurnCompiler,
    leases: Arc<NodeLeaseCoordinator>,
    interval: Duration,
    mut wake_rx: watch::Receiver<u64>,
    cancel: CancellationToken,
) {
    dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
    let mut ticker = delayed_ticker(interval);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
            res = wake_rx.changed() => {
                if res.is_err() {
                    return;
                }
            }
        }
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
    }
}

async fn dispatch_node_work_once(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    cancel: &CancellationToken,
) {
    if cancel.is_cancelled() {
        return;
    }

    settle_control_plane_background_runs(pool).await;

    let connected = leases.all_connected_nodes();
    if connected.is_empty() {
        return;
    }

    let _ = qr::requeue_interrupted(pool, None).await;
    let _ = qr::requeue_starting(pool, None).await;

    let mut active_workspaces = std::collections::HashSet::new();
    for snap in &connected {
        if snap.admin_state.is_schedulable_for_new_runs()
            && !(snap.ac_only
                && snap.power_state == vesper_proto::runner_node::NodePowerState::Battery)
            && snap.effective_active_slots() < snap.slot_limit
        {
            active_workspaces.insert(snap.workspace_id);
        }
    }

    let now = Utc::now();
    for ws_id in active_workspaces {
        if cancel.is_cancelled() {
            return;
        }
        enqueue_due_mail_triage_for_workspace(pool, ws_id, now).await;
        enqueue_queued_war_room_for_workspace(pool, ws_id).await;
        enqueue_due_chat_suggestions_for_workspace(pool, ws_id, now).await;
    }

    for node in connected {
        if cancel.is_cancelled() {
            return;
        }
        dispatch_turns_for_node(pool, compiler, leases, &node.node_id, cancel).await;
    }
}

async fn resolve_system_agent_id(pool: &PgPool, workspace_id: Uuid) -> Option<Uuid> {
    if let Ok(Some(agent)) = assistant_agent(pool, workspace_id).await {
        return Some(agent.id);
    }
    if let Ok(Some(agent)) = default_chat_agent(pool, workspace_id).await {
        return Some(agent.id);
    }
    create_assistant_agent(
        pool,
        &CreateAssistantAgentParams {
            workspace_id,
            name: "Assistant".into(),
            handle: "assistant".into(),
            color_index: 0,
            role: "Personal Assistant".into(),
            specialty: "Control Plane".into(),
            model: "claude-sonnet-4-6".into(),
        },
    )
    .await
    .ok()
    .flatten()
    .map(|a| a.id)
}

#[allow(clippy::too_many_arguments)]
async fn enqueue_control_plane_job_run(
    pool: &PgPool,
    workspace_id: Uuid,
    user_id: Option<Uuid>,
    harness: &str,
    model: &str,
    instructions: &str,
    prompt: &str,
    meta: &ControlPlaneJobMeta,
) -> Option<Uuid> {
    let agent_id = resolve_system_agent_id(pool, workspace_id).await?;
    let meta_val = serde_json::to_value(meta).ok()?;
    let spec_json = json!({
        "harness": harness,
        "model": model,
        "instructions": instructions,
        "harness_options": {
            "no_tools": "true",
            "readonly": "true",
            "sandbox": "read-only"
        },
        "control_plane_job": meta_val,
        "cp_settled": false
    });
    let run = qruns::create_run(
        pool,
        &qruns::CreateRunParams {
            workspace_id,
            agent_id,
            mode: "managed".into(),
            state: "queued".into(),
            resolved_spec: spec_json,
            definition_version_id: None,
            harness: harness.to_owned(),
            model: model.to_owned(),
            purpose: "workflow".into(),
        },
    )
    .await
    .ok()??;

    if let Some(uid) = user_id {
        let _ = qr::set_run_dispatcher(pool, run.id, Some(uid)).await;
    }

    let inserted = sqlx::query(
        "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
         VALUES ($1, 1, 'start', $2, 'pending')",
    )
    .bind(run.id)
    .bind(prompt)
    .execute(pool)
    .await;
    if inserted.is_err() {
        let _ = qruns::set_run_state(pool, run.id, "failed", None, Some("failed to enqueue turn"))
            .await;
        return None;
    }
    Some(run.id)
}

async fn enqueue_due_mail_triage_for_workspace(
    pool: &PgPool,
    workspace_id: Uuid,
    now: DateTime<Utc>,
) {
    let stale_before = now
        - chrono::Duration::from_std(MAIL_TRIAGE_STALE)
            .unwrap_or_else(|_| chrono::Duration::minutes(5));
    let Ok(Some(due)) =
        qmail::next_mail_triage_account_due(pool, stale_before, MAX_TRIAGE_ATTEMPTS).await
    else {
        return;
    };
    let Ok(Some(acct)) = qmail::get_mail_account_by_id(pool, due.account_id).await else {
        return;
    };
    if !acct.enabled || acct.workspace_id != workspace_id {
        return;
    }
    let Ok(batch) = qmail::claim_mail_triage_batch(
        pool,
        &qmail::ClaimMailTriageBatchParams {
            account_id: acct.id,
            stale_before,
            max_attempts: MAX_TRIAGE_ATTEMPTS,
            batch_limit: MAIL_TRIAGE_BATCH_SIZE,
        },
    )
    .await
    else {
        return;
    };
    if batch.is_empty() {
        return;
    }
    let Ok(prompt) = build_mail_triage_prompt(&acct, &batch) else {
        return;
    };
    let item_ids: Vec<Uuid> = batch.iter().map(|it| it.id).collect();
    let model = if acct.pinned_model.trim().is_empty() {
        "haiku-5.5"
    } else {
        acct.pinned_model.trim()
    };
    let meta = ControlPlaneJobMeta::MailTriage {
        account_id: acct.id,
        item_ids: item_ids.clone(),
        allowed_folders: acct.allowed_folders.clone(),
        default_folder: acct.default_folder.clone(),
    };
    let instructions =
        "Answer with the JSON array the prompt asks for and nothing else. You have no tools.\n";
    if enqueue_control_plane_job_run(
        pool,
        acct.workspace_id,
        Some(acct.user_id),
        vesper_harness::agentdef::HARNESSES[0],
        model,
        instructions,
        &prompt,
        &meta,
    )
    .await
    .is_none()
    {
        for id in item_ids {
            let _ = qmail::fail_mail_triage_item(
                pool,
                &qmail::FailMailTriageItemParams {
                    id,
                    max_attempts: MAX_TRIAGE_ATTEMPTS,
                    last_error: "failed to enqueue mail triage run".into(),
                },
            )
            .await;
        }
    }
}

async fn enqueue_queued_war_room_for_workspace(pool: &PgPool, workspace_id: Uuid) {
    let row: Option<(Uuid, Uuid, String, String, String)> = sqlx::query_as(
        "UPDATE war_room_sessions \
         SET status = 'synthesizing', requested_phase = '', error_message = '', updated_at = now() \
         WHERE id = ( \
             SELECT id FROM war_room_sessions \
             WHERE workspace_id = $1 AND status = 'queued' \
             ORDER BY updated_at ASC \
             FOR UPDATE SKIP LOCKED \
             LIMIT 1 \
         ) \
         RETURNING id, user_id, title, prompt, context_summary",
    )
    .bind(workspace_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some((session_id, user_id, title, prompt, context_summary)) = row else {
        return;
    };

    let full_prompt = format!(
        "Synthesize a structured War Room decision recommendation for: {title}\n\n\
         Question:\n{prompt}\n\nContext:\n{context_summary}\n\n\
         Provide a clear executive summary and recommended bet."
    );
    let meta = ControlPlaneJobMeta::WarRoom {
        session_id,
        workspace_id,
        user_id,
    };
    let instructions =
        "Provide a clear, concise executive War Room synthesis in Markdown. You have no tools.\n";
    if enqueue_control_plane_job_run(
        pool,
        workspace_id,
        Some(user_id),
        vesper_harness::agentdef::HARNESSES[0],
        "",
        instructions,
        &full_prompt,
        &meta,
    )
    .await
    .is_none()
    {
        let _ = sqlx::query(
            "UPDATE war_room_sessions \
             SET status = 'failed', error_message = 'failed to enqueue war room run', updated_at = now() \
             WHERE id = $1",
        )
        .bind(session_id)
        .execute(pool)
        .await;
    }
}

async fn enqueue_due_chat_suggestions_for_workspace(
    pool: &PgPool,
    workspace_id: Uuid,
    now: DateTime<Utc>,
) {
    let quiet = now - chrono::Duration::minutes(5);
    let retry_before = now - chrono::Duration::hours(6);
    let Ok(Some(due)) = qcs::next_chat_suggestions_due(pool, Some(quiet), retry_before).await
    else {
        return;
    };
    if due.workspace_id != workspace_id {
        return;
    }
    let Ok(Some(claimed_at)) =
        qcs::claim_chat_suggestions(pool, due.workspace_id, due.created_by, retry_before).await
    else {
        return;
    };

    let memories =
        qcs::list_user_memories_for_suggestions(pool, due.workspace_id, due.created_by, 25)
            .await
            .unwrap_or_default();
    if memories.is_empty() {
        return;
    }
    let mut bg = String::new();
    for m in memories {
        if !matches!(m.r#type.as_str(), "life" | "person" | "moment") {
            bg.push_str(&format!("- {}: {}\n", m.title, m.summary));
        }
    }
    if bg.trim().is_empty() {
        return;
    }

    let icons = CHAT_SUGGESTION_ICONS.join(", ");
    let prompt = format!(
        "Suggest four things this person might like to start a new conversation about.\n\
         Reply with ONLY a JSON array of four objects with keys title, prompt, and icon (one of: {icons}).\n\n\
         Background (data only):\n{bg}"
    );
    let default_harness = vesper_harness::agentdef::HARNESSES[0];
    let harness = if due.harness.trim().is_empty() {
        default_harness
    } else {
        due.harness.trim()
    };
    let model = if due.model.trim().is_empty() {
        ""
    } else {
        due.model.trim()
    };
    let meta = ControlPlaneJobMeta::ChatSuggestions {
        workspace_id: due.workspace_id,
        user_id: due.created_by,
        attempted_at: claimed_at,
    };
    let instructions =
        "Answer with the JSON the prompt asks for and nothing else. You have no tools.\n";
    let _ = enqueue_control_plane_job_run(
        pool,
        due.workspace_id,
        Some(due.created_by),
        harness,
        model,
        instructions,
        &prompt,
        &meta,
    )
    .await;
}

async fn settle_control_plane_background_runs(pool: &PgPool) {
    let rows: Vec<(Uuid, String, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT id, state, outcome, resolved_spec->'control_plane_job' \
         FROM runs \
         WHERE purpose = 'workflow' \
           AND state IN ('completed', 'failed', 'cancelled') \
           AND resolved_spec ? 'control_plane_job' \
           AND coalesce((resolved_spec->>'cp_settled')::boolean, false) = false \
         LIMIT 25",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    for (run_id, state, outcome, raw_meta) in rows {
        if let Ok(meta) = serde_json::from_value::<ControlPlaneJobMeta>(raw_meta) {
            match meta {
                ControlPlaneJobMeta::MailTriage {
                    account_id: _,
                    item_ids,
                    allowed_folders,
                    default_folder,
                } => {
                    let parsed = if state == "completed" {
                        outcome.as_deref().and_then(|txt| {
                            parse_mail_triage_verdicts(txt, &allowed_folders, &default_folder).ok()
                        })
                    } else {
                        None
                    };
                    match parsed {
                        Some(verdicts) => {
                            for item_id in item_ids {
                                if let Some(v) = verdicts.get(&item_id.to_string()) {
                                    let _ = qmail::save_mail_triage_decision(
                                        pool,
                                        &qmail::SaveMailTriageDecisionParams {
                                            id: item_id,
                                            decision_action: v.action.clone(),
                                            decision_folder: v.folder.clone(),
                                            decision_reason: v.reason.clone(),
                                        },
                                    )
                                    .await;
                                } else {
                                    let _ = qmail::fail_mail_triage_item(
                                        pool,
                                        &qmail::FailMailTriageItemParams {
                                            id: item_id,
                                            max_attempts: MAX_TRIAGE_ATTEMPTS,
                                            last_error: "model omitted item".into(),
                                        },
                                    )
                                    .await;
                                }
                            }
                        }
                        None => {
                            let reason = outcome
                                .clone()
                                .unwrap_or_else(|| format!("mail triage run {state}"));
                            for item_id in item_ids {
                                let _ = qmail::fail_mail_triage_item(
                                    pool,
                                    &qmail::FailMailTriageItemParams {
                                        id: item_id,
                                        max_attempts: MAX_TRIAGE_ATTEMPTS,
                                        last_error: reason.clone(),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                }
                ControlPlaneJobMeta::ChatSuggestions {
                    workspace_id,
                    user_id,
                    attempted_at,
                } => {
                    if state == "completed"
                        && let Some(txt) = outcome.as_deref()
                        && let Ok(items) = parse_chat_suggestions(txt)
                        && let Ok(val) = serde_json::to_value(&items)
                    {
                        let _ = qcs::save_chat_suggestions(
                            pool,
                            &val,
                            workspace_id,
                            user_id,
                            attempted_at,
                        )
                        .await;
                    }
                }
                ControlPlaneJobMeta::WarRoom {
                    session_id,
                    workspace_id,
                    user_id,
                } => {
                    if state == "completed" {
                        let summary = outcome.unwrap_or_default();
                        let synth = json!({
                            "recommended_bet": "See summary",
                            "recommended_confidence_pct": 75,
                            "summary_markdown": summary,
                        });
                        let _ = sqlx::query(
                            "UPDATE war_room_sessions \
                             SET status = 'ready', synthesis_json = $4, error_message = '', updated_at = now() \
                             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
                        )
                        .bind(session_id)
                        .bind(workspace_id)
                        .bind(user_id)
                        .bind(synth)
                        .execute(pool)
                        .await;
                    } else {
                        let err_msg = outcome.unwrap_or_else(|| "War Room synthesis failed".into());
                        let _ = sqlx::query(
                            "UPDATE war_room_sessions \
                             SET status = 'failed', error_message = $4, updated_at = now() \
                             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
                        )
                        .bind(session_id)
                        .bind(workspace_id)
                        .bind(user_id)
                        .bind(err_msg)
                        .execute(pool)
                        .await;
                    }
                }
            }
        }
        let _ = sqlx::query(
            "UPDATE runs SET resolved_spec = jsonb_set(resolved_spec, '{cp_settled}', 'true'::jsonb) \
             WHERE id = $1",
        )
        .bind(run_id)
        .execute(pool)
        .await;
    }
}

async fn dispatch_turns_for_node(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    node_id: &str,
    cancel: &CancellationToken,
) {
    while !cancel.is_cancelled() {
        let Some(live) = leases.connected_node(node_id) else {
            return;
        };
        if !live.admin_state.is_eligible_for_warm_turns()
            || (live.ac_only
                && live.power_state == vesper_proto::runner_node::NodePowerState::Battery)
            || live.effective_active_slots() >= live.slot_limit
        {
            return;
        }

        let mut claimed_turn = claim_pending_turn_for_workspace_node(
            pool,
            live.workspace_id,
            node_id,
            live.admin_state,
        )
        .await;

        if claimed_turn.is_none()
            && live.admin_state.is_schedulable_for_new_runs()
            && promote_queued_run_for_node(pool, live.workspace_id, node_id)
                .await
                .is_some()
        {
            claimed_turn = claim_pending_turn_for_workspace_node(
                pool,
                live.workspace_id,
                node_id,
                live.admin_state,
            )
            .await;
        }

        let Some(turn) = claimed_turn else {
            return;
        };

        let run = match qruns::get_run(pool, turn.run_id, live.workspace_id).await {
            Ok(Some(r)) => r,
            _ => {
                requeue_claimed_turn(pool, turn.id).await;
                return;
            }
        };

        if !live.supports_backend(&run.harness) {
            requeue_claimed_turn(pool, turn.id).await;
            let _ = qr::set_run_assigned_node(pool, run.id, None).await;
            return;
        }

        let compiled = match compiler
            .compile(CompileTurnInput::from_run_and_turn(&run, &turn, None))
            .await
        {
            Ok(spec) => spec,
            Err(err) => {
                tracing::warn!(
                    node_id = %node_id,
                    run_id = %run.id,
                    turn_id = %turn.id,
                    %err,
                    "failed to compile turn for runner node; requeuing"
                );
                requeue_claimed_turn(pool, turn.id).await;
                return;
            }
        };

        if let Err(err) = leases
            .assign_turn(node_id, compiled, leases.lease_ttl_secs())
            .await
        {
            tracing::warn!(
                node_id = %node_id,
                run_id = %run.id,
                turn_id = %turn.id,
                %err,
                "failed to assign compiled turn to runner node; requeuing"
            );
            requeue_claimed_turn(pool, turn.id).await;
            return;
        }
    }
}

async fn promote_queued_run_for_node(
    pool: &PgPool,
    workspace_id: Uuid,
    node_id: &str,
) -> Option<Uuid> {
    let run_id: Uuid = sqlx::query_scalar(
        "UPDATE runs \
         SET state = 'running', runner_id = $2, assigned_node_id = $2, updated_at = now() \
         WHERE id = ( \
             SELECT r.id FROM runs r \
             WHERE r.workspace_id = $1 \
               AND r.state = 'queued' \
               AND r.mode = 'managed' \
               AND ( \
                   r.purpose IN ('chat', 'space_coordinator') \
                   OR ( \
                       SELECT count(*) FROM runs o \
                       WHERE o.agent_id = r.agent_id \
                         AND o.purpose NOT IN ('chat', 'space_coordinator') \
                         AND o.state IN ('starting', 'running') \
                   ) < greatest(coalesce((r.resolved_spec->>'max_concurrency')::int, 1), 1) \
               ) \
             ORDER BY r.purpose IN ('research', 'workflow', 'learning'), r.started_at \
             FOR UPDATE SKIP LOCKED \
             LIMIT 1 \
         ) \
         RETURNING id",
    )
    .bind(workspace_id)
    .bind(node_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let _ = sqlx::query(
        "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
         SELECT $1, 1, 'start', coalesce(resolved_spec->>'prompt', ''), 'pending' \
         FROM runs \
         WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM run_turns WHERE run_id = $1)",
    )
    .bind(run_id)
    .execute(pool)
    .await;

    let _ = qruns::add_run_event(
        pool,
        run_id,
        "lifecycle",
        &json!({"state": "running", "mode": "managed", "node_id": node_id}),
    )
    .await;

    Some(run_id)
}

async fn claim_pending_turn_for_workspace_node(
    pool: &PgPool,
    workspace_id: Uuid,
    node_id: &str,
    admin_state: NodeAdminState,
) -> Option<RunTurn> {
    let allow_unassigned = admin_state.is_schedulable_for_new_runs();
    let exec_token = Uuid::now_v7();
    let exec_expires_at = Utc::now() + chrono::Duration::seconds(NODE_TURN_CLAIM_TTL_SECS);

    sqlx::query_as::<_, RunTurn>(
        "WITH candidate AS ( \
            SELECT t.id, t.run_id \
            FROM run_turns t \
            JOIN runs r ON r.id = t.run_id \
            WHERE r.workspace_id = $1 \
              AND t.status = 'pending' \
              AND r.mode = 'managed' \
              AND r.state = 'running' \
              AND (r.execution_expires_at IS NULL OR r.execution_expires_at <= now()) \
              AND NOT EXISTS ( \
                  SELECT 1 FROM run_turns b \
                  WHERE b.run_id = t.run_id \
                    AND (b.status = 'running' OR b.execution_expires_at > now()) \
              ) \
              AND ( \
                  coalesce(r.assigned_node_id, r.runner_id) = $2 \
                  OR ( \
                      $3::bool \
                      AND ( \
                          coalesce(r.assigned_node_id, r.runner_id) IS NULL \
                          OR NOT EXISTS ( \
                              SELECT 1 FROM runner_nodes nd \
                              WHERE nd.id = coalesce(r.assigned_node_id, r.runner_id) \
                                AND nd.revoked_at IS NULL \
                                AND nd.state <> 'draining' \
                                AND NOT (nd.ac_only AND nd.power_state = 'battery') \
                                AND nd.last_heartbeat_at > now() - interval '45 seconds' \
                          ) \
                      ) \
                  ) \
              ) \
            ORDER BY (coalesce(r.assigned_node_id, r.runner_id) = $2) DESC, t.seq ASC \
            FOR UPDATE OF t, r SKIP LOCKED \
            LIMIT 1 \
        ), \
        claimed AS ( \
            UPDATE run_turns t \
            SET status = 'running', \
                process_started_at = now(), \
                execution_token = $4, \
                execution_expires_at = $5 \
            FROM candidate c \
            WHERE t.id = c.id AND t.status = 'pending' \
            RETURNING t.id, t.run_id, t.seq, t.trigger, t.input_message, t.started_at, \
                      t.ended_at, t.exit_code, t.status, t.process_started_at, t.log_key, \
                      t.usage, t.effort, t.effort_level, t.effort_reasons, \
                      t.execution_token, t.execution_expires_at, t.spoken \
        ), \
        rebound AS ( \
            UPDATE runs r \
            SET runner_id = $2, assigned_node_id = $2 \
            FROM claimed c \
            WHERE r.id = c.run_id \
        ) \
        SELECT id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, \
               status, process_started_at, log_key, usage, effort, effort_level, \
               effort_reasons, execution_token, execution_expires_at, spoken \
        FROM claimed",
    )
    .bind(workspace_id)
    .bind(node_id)
    .bind(allow_unassigned)
    .bind(exec_token)
    .bind(exec_expires_at)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

async fn requeue_claimed_turn(pool: &PgPool, turn_id: Uuid) {
    let _ = sqlx::query(
        "UPDATE run_turns \
         SET status = 'pending', process_started_at = NULL, \
             execution_token = NULL, execution_expires_at = NULL \
         WHERE id = $1 AND status = 'running'",
    )
    .bind(turn_id)
    .execute(pool)
    .await;
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use super::*;

    #[tokio::test]
    async fn stop_cancels_and_joins_all_workers_promptly() {
        let cancel = CancellationToken::new();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let token_stopped = Arc::new(AtomicBool::new(false));
        let watch_stopped = Arc::new(AtomicBool::new(false));
        let thread_stopped = Arc::new(AtomicBool::new(false));

        let token_flag = Arc::clone(&token_stopped);
        let c1 = cancel.clone();
        let t1 = tokio::spawn(async move {
            c1.cancelled().await;
            token_flag.store(true, Ordering::SeqCst);
        });

        let watch_flag = Arc::clone(&watch_stopped);
        let t2 = tokio::spawn(async move {
            let _ = shutdown_rx.changed().await;
            if *shutdown_rx.borrow() {
                watch_flag.store(true, Ordering::SeqCst);
            }
        });

        let thread_flag = Arc::clone(&thread_stopped);
        let c_thread = cancel.clone();
        let vault_thread = std::thread::Builder::new()
            .name("test-vault-worker".to_owned())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("build test runtime");
                rt.block_on(async move {
                    c_thread.cancelled().await;
                    thread_flag.store(true, Ordering::SeqCst);
                });
            })
            .expect("spawn test thread");

        let workers = AppWorkers {
            cancel,
            shutdown_tx,
            tasks: vec![("token-worker", t1), ("watch-worker", t2)],
            wiki_thread: Some(vault_thread),
            semantic: None,
            folder_sync: None,
            msg_bridge: None,
            mail: None,
            push: None,
            node_dispatch: None,
        };

        let started = Instant::now();
        workers.stop().await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "stop() took too long: {:?}",
            started.elapsed()
        );
        assert!(token_stopped.load(Ordering::SeqCst));
        assert!(watch_stopped.load(Ordering::SeqCst));
        assert!(thread_stopped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn stop_aborts_unresponsive_worker_after_timeout() {
        let cancel = CancellationToken::new();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);

        let stalled = tokio::spawn(async {
            std::future::pending::<()>().await;
        });

        let workers = AppWorkers {
            cancel,
            shutdown_tx,
            tasks: vec![("stalled-worker", stalled)],
            wiki_thread: None,
            semantic: None,
            folder_sync: None,
            msg_bridge: None,
            mail: None,
            push: None,
            node_dispatch: None,
        };

        let started = Instant::now();
        workers.stop_with_timeout(Duration::from_millis(50)).await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "stop_with_timeout should bound shutdown time"
        );
    }

    #[tokio::test]
    async fn stop_shuts_down_push_dispatcher_task_promptly() {
        let cancel = CancellationToken::new();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .expect("lazy pool");
        let push_svc = Arc::new(vesper_realtime::push::Service::new(pool.clone(), None));
        let dispatcher = vesper_realtime::push::Dispatcher::new(pool, Arc::clone(&push_svc));
        let push_stopped = Arc::new(AtomicBool::new(false));

        let flag = Arc::clone(&push_stopped);
        let c = cancel.clone();
        let handle = tokio::spawn(async move {
            dispatcher.run(c.cancelled_owned()).await;
            flag.store(true, Ordering::SeqCst);
        });

        let workers = AppWorkers {
            cancel,
            shutdown_tx,
            tasks: vec![("push-dispatcher", handle)],
            wiki_thread: None,
            semantic: None,
            folder_sync: None,
            msg_bridge: None,
            mail: None,
            push: Some(push_svc),
            node_dispatch: None,
        };
        assert!(workers.push().is_some());

        let started = Instant::now();
        workers.stop().await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "push dispatcher stop took too long: {:?}",
            started.elapsed()
        );
        assert!(push_stopped.load(Ordering::SeqCst));
    }

    #[test]
    fn classify_control_plane_notify_wakes_only_expected_channels() {
        assert_eq!(
            classify_control_plane_notify("vesper_work", "scheduled_task"),
            (true, false)
        );
        assert_eq!(
            classify_control_plane_notify("vesper_work", "slot_limit"),
            (false, false)
        );
        assert_eq!(
            classify_control_plane_notify(
                "vesper_changes",
                r#"{"type":"run.updated","ids":["1"]}"#
            ),
            (true, true)
        );
        assert_eq!(
            classify_control_plane_notify(
                "vesper_changes",
                r#"{"type":"chat.updated","ids":["1"]}"#
            ),
            (true, true)
        );
        assert_eq!(
            classify_control_plane_notify(
                "vesper_changes",
                r#"{"type":"approval.updated","ids":["1"]}"#
            ),
            (true, true)
        );
        // Must ignore `scheduled.updated` so `settle_scheduled` updates do not self-loop.
        assert_eq!(
            classify_control_plane_notify(
                "vesper_changes",
                r#"{"type":"scheduled.updated","ids":["1"]}"#
            ),
            (false, false)
        );
    }

    /// A deck image released over an hour ago that no deck uses is deleted
    /// by the server's blob GC, along with its sweep row; one a deck still
    /// uses is dequeued and kept. Go ran this as the runner's
    /// `sweepDeckBlobs`, which the Rust port had left out.
    #[tokio::test]
    async fn blob_gc_reaps_released_deck_images() {
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;

        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let pool = db.pool.clone();
        let dir = tempfile::tempdir().expect("tempdir");
        let bucket = "artifacts".to_owned();
        let blobs = Arc::new(blob::Store::new(&BlobConfig {
            dir: dir.path().join("blobs"),
            buckets: vec![bucket.clone()],
            artifact_bucket: bucket.clone(),
        }));
        blobs.ensure_buckets().await.expect("ensure buckets");
        let runs = vesper_http::runs_service(pool.clone(), Arc::clone(&blobs), |_| {});

        let (released, recent) = ("deck-assets/released.png", "deck-assets/recent.png");
        for key in [released, recent] {
            blobs
                .put(&bucket, key, b"png".as_slice(), 3, "image/png")
                .await
                .expect("put deck image");
        }
        sqlx::query(
            "INSERT INTO deck_blob_sweep (blob_key, queued_at)
             VALUES ($1, now() - interval '2 hours'), ($2, now())",
        )
        .bind(released)
        .bind(recent)
        .execute(&pool)
        .await
        .expect("queue deck images");

        sweep_chat_and_blobs_once(&pool, &runs, &blobs, &bucket, &CancellationToken::new()).await;

        assert!(matches!(
            blobs.get(&bucket, released).await,
            Err(blob::BlobError::NotFound)
        ));
        // Released within the last hour: an undo or a copy may still want it.
        assert!(blobs.get(&bucket, recent).await.is_ok());
        let queued: Vec<String> =
            sqlx::query_scalar("SELECT blob_key FROM deck_blob_sweep ORDER BY blob_key")
                .fetch_all(&pool)
                .await
                .expect("read sweep queue");
        assert_eq!(queued, vec![recent.to_owned()]);
    }

    #[tokio::test]
    async fn app_workers_orchestrate_scheduled_workflows_and_gc_without_runner() {
        use vesper_core::auth::hash_password;
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;
        use vesper_runner::runs::chat::ChatInput;
        use vesper_runner::runs::schedule::Schedule;
        use vesper_runner::runs::scheduled::ScheduledTaskInput;
        use vesper_runner::runs::workflow::{WorkflowEdit, WorkflowStart};
        use vesper_runner::runs::workflow_graph::{
            NODE_AGENT, NODE_LIBRARY, NODE_TRIGGER, WorkflowConfig, WorkflowEdge, WorkflowGraph,
            WorkflowNode,
        };
        use vesper_runner::store::runs as qruns;

        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let pool = db.pool.clone();
        vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), hash_password)
            .await
            .expect("seed database");
        let me = vesper_db::identity::get_local_user(&pool)
            .await
            .expect("query local user")
            .expect("seeded local user");
        let (ws, user) = (me.workspace_id, me.id);

        let dir = tempfile::tempdir().expect("tempdir");
        let artifact_bucket = "artifacts".to_owned();
        let blobs = Arc::new(blob::Store::new(&BlobConfig {
            dir: dir.path().join("blobs"),
            buckets: vec![artifact_bucket.clone(), "run-logs".to_owned()],
            artifact_bucket: artifact_bucket.clone(),
        }));
        blobs.ensure_buckets().await.expect("ensure buckets");

        let runs = Arc::new(vesper_http::runs_service(
            pool.clone(),
            Arc::clone(&blobs),
            |_| {},
        ));

        // 1. Seed an expired temporary chat + a stale unbound attachment + blob
        // before starting `AppWorkers` (no `Runner` anywhere in this test).
        let temp_chat = runs
            .start_chat(
                ws,
                user,
                ChatInput {
                    title: "Ephemeral Temporary Chat".into(),
                    temporary: true,
                    ..ChatInput::default()
                },
            )
            .await
            .expect("start temporary chat");
        sqlx::query(
            "UPDATE chat_sessions
             SET created_at = now() - interval '26 hours',
                 last_message_at = now() - interval '26 hours'
             WHERE id = $1",
        )
        .bind(temp_chat.id)
        .execute(&pool)
        .await
        .expect("backdate temporary chat");

        let stale_key = "uploads/stale-orphan.txt";
        blobs
            .put(
                &artifact_bucket,
                stale_key,
                b"stale bytes".as_slice(),
                11,
                "text/plain",
            )
            .await
            .expect("put stale blob");
        let stale_att = qc::create_chat_attachment(
            &pool,
            &qc::CreateChatAttachmentParams {
                workspace_id: ws,
                user_id: user,
                filename: "stale-orphan.txt".into(),
                content_type: "text/plain".into(),
                size_bytes: 11,
                blob_key: stale_key.into(),
            },
        )
        .await
        .expect("create stale attachment")
        .expect("attachment row");
        sqlx::query(
            "UPDATE chat_attachments SET created_at = now() - interval '26 hours' WHERE id = $1",
        )
        .bind(stale_att.id)
        .execute(&pool)
        .await
        .expect("backdate stale attachment");

        // Boot `AppWorkers` with ZERO `Runner` started.
        let bg_cancel = CancellationToken::new();
        let workers = AppWorkers::start(WorkerDeps {
            pool: pool.clone(),
            blobs: Arc::clone(&blobs),
            artifact_bucket: artifact_bucket.clone(),
            data_dir: dir.path().join("data"),
            secret_box: None,
            runs: Arc::clone(&runs),
            pr_sync_interval_secs: 0,
            memory_consolidate_interval_secs: 0,
            cancel: bg_cancel.clone(),
        })
        .await;

        // Verify temporary expired chat and stale attachment + blob were swept cleanly.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let chat_gone = qc::get_chat_session(&pool, temp_chat.id, ws)
                    .await
                    .expect("check temp chat")
                    .is_none();
                let att_count: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM chat_attachments WHERE id = $1")
                        .bind(stale_att.id)
                        .fetch_one(&pool)
                        .await
                        .expect("count attachment");
                let blob_gone = matches!(
                    blobs.get(&artifact_bucket, stale_key).await,
                    Err(blob::BlobError::NotFound)
                );
                if chat_gone && att_count == 0 && blob_gone {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("AppWorkers should sweep expired temporary chats and stale attachments");

        // 2. Create an enabled scheduled task, make it due, and prove `AppWorkers`
        // picks it up via `PgListener` (well below the 60s poll interval), enqueues
        // a `queued` run in `runs`, and settles once the run completes.
        let task = runs
            .create_scheduled_task(
                ws,
                user,
                ScheduledTaskInput {
                    name: "Zero-Runner Morning Brief".into(),
                    kind: "prompt".into(),
                    instructions: "Summarise overnight updates".into(),
                    schedule: Schedule {
                        frequency: "daily".into(),
                        month_day: 1,
                        at_time: "08:00".into(),
                        timezone: "UTC".into(),
                        ..Schedule::default()
                    },
                    enabled: true,
                    ..ScheduledTaskInput::default()
                },
            )
            .await
            .expect("create scheduled task");
        sqlx::query(
            "UPDATE scheduled_tasks SET next_run_at = now() - interval '1 minute' WHERE id = $1",
        )
        .bind(task.id)
        .execute(&pool)
        .await
        .expect("mark scheduled task due");

        let (sched_run_id, chat_id, queued_run_id) =
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let row: Option<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
                        "SELECT id, chat_id, state FROM scheduled_task_runs WHERE task_id = $1",
                    )
                    .bind(task.id)
                    .fetch_optional(&pool)
                    .await
                    .expect("query scheduled_task_runs");
                    if let Some((sr_id, Some(cid), _state)) = row {
                        let chat = qc::get_chat_session(&pool, cid, ws)
                            .await
                            .expect("get scheduled chat")
                            .expect("scheduled chat row");
                        if let Some(run_id) = chat.current_run_id {
                            let run_state: String =
                                sqlx::query_scalar("SELECT state FROM runs WHERE id = $1")
                                    .bind(run_id)
                                    .fetch_one(&pool)
                                    .await
                                    .expect("query run state");
                            assert_eq!(
                                run_state, "queued",
                                "due scheduled task must enqueue a queued run when no Runner is running"
                            );
                            break (sr_id, cid, run_id);
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("AppWorkers should pick up due scheduled task and enqueue a queued run");

        // Transition the queued run to terminal completion + record the reply;
        // `PgListener` (`run.updated` / `chat.updated`) wakes `settle_scheduled`.
        sqlx::query(
            "INSERT INTO chat_messages (session_id, seq, role, body_md)
             VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), 'assistant', $2)",
        )
        .bind(chat_id)
        .bind("All overnight checks succeeded.")
        .execute(&pool)
        .await
        .expect("insert assistant reply");
        qruns::set_run_state(&pool, queued_run_id, "completed", None, None)
            .await
            .expect("complete run")
            .expect("updated run");
        qc::set_chat_run_state(&pool, chat_id, Some(queued_run_id), "idle")
            .await
            .expect("idle chat")
            .expect("updated chat");

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (state, summary): (String, String) =
                    sqlx::query_as("SELECT state, summary FROM scheduled_task_runs WHERE id = $1")
                        .bind(sched_run_id)
                        .fetch_one(&pool)
                        .await
                        .expect("query settled scheduled_task_runs");
                if state == "done" {
                    assert_eq!(summary, "All overnight checks succeeded.");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("AppWorkers should settle scheduled run once its run completes");

        // 3. Prove `WorkflowEngine::advance_all` in `AppWorkers` advances an
        // active workflow run without any `Runner` started.
        let wf_chat = runs
            .start_chat(ws, user, ChatInput::default())
            .await
            .expect("start workflow host chat");
        let wf = runs
            .create_workflow(ws, user, "Control Plane Flow", "")
            .await
            .expect("create workflow");
        let graph = WorkflowGraph {
            nodes: vec![
                WorkflowNode {
                    id: "in".into(),
                    typ: NODE_TRIGGER.into(),
                    title: "Trigger".into(),
                    ..WorkflowNode::default()
                },
                WorkflowNode {
                    id: "step1".into(),
                    typ: NODE_AGENT.into(),
                    title: "Draft Note".into(),
                    config: WorkflowConfig {
                        prompt: "Draft a brief status note".into(),
                        ..WorkflowConfig::default()
                    },
                    ..WorkflowNode::default()
                },
                WorkflowNode {
                    id: "save".into(),
                    typ: NODE_LIBRARY.into(),
                    title: "Save Library".into(),
                    config: WorkflowConfig {
                        title: "Control Plane Status".into(),
                        ..WorkflowConfig::default()
                    },
                    ..WorkflowNode::default()
                },
            ],
            edges: vec![
                WorkflowEdge {
                    from: "in".into(),
                    to: "step1".into(),
                    ..WorkflowEdge::default()
                },
                WorkflowEdge {
                    from: "step1".into(),
                    to: "save".into(),
                    ..WorkflowEdge::default()
                },
            ],
        };
        runs.save_workflow(
            ws,
            user,
            wf.id,
            WorkflowEdit {
                graph: Some(graph),
                ..WorkflowEdit::default()
            },
        )
        .await
        .expect("save workflow");
        runs.publish_workflow(ws, user, wf.id)
            .await
            .expect("publish workflow");
        let wf_run = runs
            .start_workflow(
                ws,
                user,
                wf_chat.id,
                WorkflowStart {
                    workflow_id: wf.id,
                    input: "Ship control-plane workers".into(),
                    message_id: None,
                },
            )
            .await
            .expect("start workflow");

        let step_agent_run_id: Uuid = sqlx::query_scalar(
            "SELECT agent_run_id FROM workflow_steps WHERE run_id = $1 AND node_id = 'step1'",
        )
        .bind(wf_run.id)
        .fetch_one(&pool)
        .await
        .expect("step1 agent_run_id");
        sqlx::query(
            "UPDATE workflow_steps SET output = $2 WHERE run_id = $1 AND node_id = 'step1'",
        )
        .bind(wf_run.id)
        .bind("Control-plane status note body")
        .execute(&pool)
        .await
        .expect("record step1 output");
        qruns::set_run_state(&pool, step_agent_run_id, "completed", None, None)
            .await
            .expect("complete workflow step run")
            .expect("workflow step run");

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (state, error): (String, String) =
                    sqlx::query_as("SELECT state, error FROM workflow_runs WHERE id = $1")
                        .bind(wf_run.id)
                        .fetch_one(&pool)
                        .await
                        .expect("query workflow_runs");
                assert!(state != "failed", "workflow unexpectedly failed: {error}");
                if state == "done" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("AppWorkers should advance workflow run to done once agent step completes");

        // 4. Clean shutdown within bounded stop timeout.
        let stop_started = Instant::now();
        bg_cancel.cancel();
        workers.stop().await;
        assert!(
            stop_started.elapsed() < WORKER_STOP_TIMEOUT,
            "AppWorkers::stop took too long: {:?}",
            stop_started.elapsed()
        );

        db.close().await;
    }

    #[tokio::test]
    async fn app_workers_with_node_leases_dispatches_queued_turn_to_connected_node() {
        use vesper_core::auth::hash_password;
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;
        use vesper_proto::runner_node::{
            NodeAdminState, NodeDiskStats, NodePowerState, ServerFrame,
        };
        use vesper_realtime::node_lease::NodeRegistration;

        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let pool = db.pool.clone();
        vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), hash_password)
            .await
            .expect("seed database");
        let me = vesper_db::identity::get_local_user(&pool)
            .await
            .expect("query local user")
            .expect("seeded local user");

        let dir = tempfile::tempdir().expect("tempdir");
        let artifact_bucket = "artifacts".to_owned();
        let blobs = Arc::new(blob::Store::new(&BlobConfig {
            dir: dir.path().join("blobs"),
            buckets: vec![artifact_bucket.clone(), "run-logs".to_owned()],
            artifact_bucket: artifact_bucket.clone(),
        }));
        blobs.ensure_buckets().await.expect("ensure buckets");

        let runs = Arc::new(vesper_http::runs_service(
            pool.clone(),
            Arc::clone(&blobs),
            |_| {},
        ));

        let leases = Arc::new(NodeLeaseCoordinator::new());
        let mut node_handle = leases
            .register_node(NodeRegistration {
                node_id: "node-worker-test".into(),
                workspace_id: me.workspace_id,
                name: "Worker Test Node".into(),
                hostname: "worker.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: Vec::new(),
                slot_limit: 2,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: Vec::new(),
                disk_stats: NodeDiskStats::default(),
                version: "0.2.0".into(),
                running_turn_ids: Vec::new(),
            })
            .expect("register node");

        let bg_cancel = CancellationToken::new();
        let workers = AppWorkers::start(WorkerDeps {
            pool: pool.clone(),
            blobs: Arc::clone(&blobs),
            artifact_bucket,
            data_dir: dir.path().join("data"),
            secret_box: None,
            runs: Arc::clone(&runs),
            pr_sync_interval_secs: 0,
            memory_consolidate_interval_secs: 0,
            cancel: bg_cancel.clone(),
        })
        .await
        .with_node_leases(Arc::clone(&leases), "http://localhost:8000".into());

        // Start a chat & send a message -> enqueues a queued run + pending turn.
        let chat = runs
            .start_chat(
                me.workspace_id,
                me.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Mesh Dispatch Chat".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("start chat");
        let mut msg_in = vesper_runner::runs::chat::ChatMessageInput::default();
        msg_in.body = "Hello compute node!".into();
        runs.post_chat_message(me.workspace_id, me.id, chat.id, msg_in)
            .await
            .expect("send chat message");

        let assigned = tokio::time::timeout(Duration::from_secs(5), node_handle.rx.recv())
            .await
            .expect("timed out waiting for AssignTurn")
            .expect("node channel closed");
        match assigned {
            ServerFrame::AssignTurn { spec, .. } => {
                assert_eq!(spec.workspace_id, me.workspace_id.to_string());
                assert_eq!(spec.chat_id.as_deref(), Some(chat.id.to_string().as_str()));
                assert_eq!(spec.mcp_url.as_deref(), Some("http://localhost:8000/mcp"));
                assert!(
                    spec.mcp_token
                        .as_deref()
                        .is_some_and(|t| t.starts_with("vsp_"))
                );
                assert!(spec.prompt.contains("Hello compute node!"));
                assert!(
                    spec.rules_files
                        .iter()
                        .any(|r| r.path == ".agents/rules/vesper-01.md")
                );
            }
            other => panic!("expected AssignTurn, got {other:?}"),
        }

        bg_cancel.cancel();
        workers.stop().await;
        db.close().await;
    }
}
