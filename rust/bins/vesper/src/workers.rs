//! Background pollers supervised by `vesper app` and `vesper serve`, mirroring
//! Go's `server/cmd/vesper/app.go:298-326` and `server/cmd/vesper/main.go:209-242`.
//!
//! Each worker runs until [`AppWorkers::stop`] cancels the shared
//! [`CancellationToken`] and flips the shared [`watch::Sender<bool>`] shutdown
//! signal, then joins cleanly within a bounded shutdown timeout.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::secrets::SecretBox;
use vesper_dev::githubpr::{self, ApprovalSyncer, GitHubPrError, Revealer};

const WORKER_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const MAIL_POLL_INTERVAL: Duration = Duration::from_secs(15);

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
        {
            let sem = Arc::clone(&semantic);
            let data_dir = deps.data_dir;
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
}
