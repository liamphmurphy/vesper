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
use serde::Deserialize;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::secrets::SecretBox;
use vesper_dev::githubpr::{self, ApprovalSyncer, GitHubPrError, Revealer};
use vesper_runner::engine::runner_sweep::{
    STALE_CHAT_ATTACHMENT_AGE, STALE_LINK_PREVIEW_AGE, TEMPORARY_CHAT_TTL,
};
use vesper_runner::runs::learning_advance::advance_learning_courses;
use vesper_runner::runs::workflow::WorkflowEngine;
use vesper_runner::store::{chat as qc, runner as qr};

const WORKER_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const MAIL_POLL_INTERVAL: Duration = Duration::from_secs(15);
const SCHEDULE_POLL_INTERVAL: Duration = Duration::from_secs(60);
const ORCHESTRATOR_POLL_INTERVAL: Duration = Duration::from_secs(10);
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
                tasks.push((
                    "control-plane-listener",
                    tokio::spawn(async move {
                        run_control_plane_listener(pool, sched_tx, orch_tx, cancel).await;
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
        }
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

async fn run_control_plane_listener(
    pool: PgPool,
    schedule_wake: mpsc::Sender<()>,
    orchestrator_wake: mpsc::Sender<()>,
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
}
