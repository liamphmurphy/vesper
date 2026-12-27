//! Background pollers supervised by `vesper app` and `vesper serve`.
//!
//! Each worker runs until [`AppWorkers::stop`] cancels the shared
//! [`CancellationToken`] and flips the shared [`watch::Sender<bool>`] shutdown
//! signal, then joins cleanly within a bounded shutdown timeout.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, RwLock as StdRwLock};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_dev::githubpr::{self, ApprovalSyncer, DbSecrets, PrSyncer, Revealer};
use vesper_harness::agentdef::{HARNESS_LOCAL, HARNESSES, Mode, Resolved};
use vesper_node_proto::{
    NodePowerState, RepoCheckoutSpec, RunnerPolicyMode, ServerFrame, TurnJobKind, TurnJobRequest,
};
use vesper_realtime::node_jobs::NodeJobDispatcher;
use vesper_realtime::node_lease::{ConnectedNodeSnapshot, NodeLeaseCoordinator, NodeLeaseError};
use vesper_runner::agents::store::{
    CreateAssistantAgentParams, assistant_agent, create_assistant_agent, default_chat_agent,
};
use vesper_runner::agents::tokens::{TOKEN_KIND_POLICY, issue_token};
use vesper_runner::engine::chat_image_worker::ChatImageWorker;
use vesper_runner::engine::chat_suggestions::{
    CHAT_SUGGESTION_INSTRUCTIONS, chat_suggestion_request, parse_chat_suggestions,
};
use vesper_runner::engine::mail_triage::{
    MAIL_TRIAGE_BATCH_SIZE, MAIL_TRIAGE_STALE, MAX_TRIAGE_ATTEMPTS, build_mail_triage_prompt,
    parse_mail_triage_verdicts,
};
use vesper_runner::engine::runner_sweep::{
    STALE_CHAT_ATTACHMENT_AGE, STALE_LINK_PREVIEW_AGE, TEMPORARY_CHAT_TTL,
};
use vesper_runner::engine::turn_compiler::{
    CompileTurnInput, TurnCompiler, format_mcp_url, normalize_backend,
};
use vesper_runner::prgates::config::parse_repo_config_json;
use vesper_runner::runs::learning_advance::advance_learning_courses;
use vesper_runner::runs::subagents::{
    DEFAULT_MAX_CONCURRENT_SUBAGENTS, clamp_concurrent_subagents, subagent_policy_token_label,
    subagent_runs_isolated, subagent_spec_for_job, subagent_system_append,
};
use vesper_runner::runs::workflow::WorkflowEngine;
use vesper_runner::store::code_review::get_repository_push_policy;
use vesper_runner::store::models::RunTurn;
use vesper_runner::store::node_scheduler::{
    NodeScheduleRequirements, claim_next_pinned_turn, claim_turn_for_eligible_node,
    peek_runner_node_for_turn, promote_queued_run_for_dispatch, promote_queued_run_to_node,
    release_node_turn_slot, select_runner_node_for_turn,
};
use vesper_runner::store::pr_gates::claim_next_pr_gate_job;
use vesper_runner::store::skill_mining::{
    MAX_PENDING_AUTO_MINED, ProposeRequest, SkillMiningStore, build_extraction_prompt,
    fingerprint_of, parse_extraction_response,
};
use vesper_runner::store::subagent_jobs::{
    FailSubagentJobParams, claim_next_subagent_job, count_running_subagent_jobs,
    end_subagent_jobs_for_finished_turn, fail_subagent_job, revoke_subagent_policy_token,
    subagent_lifecycle_payload,
};
use vesper_runner::store::{
    chat as qc, chat_suggestions as qcs, mail as qmail, repositories as qrepo, runner as qr,
    runs as qruns,
};

const WORKER_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const MAIL_POLL_INTERVAL: Duration = Duration::from_secs(15);
const SCHEDULE_POLL_INTERVAL: Duration = Duration::from_secs(60);
const ORCHESTRATOR_POLL_INTERVAL: Duration = Duration::from_secs(10);
#[cfg(not(test))]
const NODE_DISPATCH_POLL_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(test)]
const NODE_DISPATCH_POLL_INTERVAL: Duration = Duration::from_millis(250);
#[cfg(not(test))]
const GOAL_COUNTDOWN_POLL_INTERVAL: Duration = Duration::from_secs(1);
#[cfg(test)]
const GOAL_COUNTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(100);
const NODE_TURN_CLAIM_TTL_SECS: i64 = 90;

/// Claims expiring before this are renewed; later ones are left alone so a
/// renewal (which notifies `run.updated` and wakes the dispatcher) happens
/// about once per half TTL instead of on every dispatch tick.
fn renew_before(now: chrono::DateTime<Utc>) -> chrono::DateTime<Utc> {
    now + chrono::Duration::seconds(NODE_TURN_CLAIM_TTL_SECS / 2)
}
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

type SharedNodeJobs = Arc<StdRwLock<Option<Arc<NodeJobDispatcher>>>>;

struct SlotNodeChatImageRunner(SharedNodeJobs);

impl vesper_runner::engine::chat_image_worker::NodeChatImageRunner for SlotNodeChatImageRunner {
    fn generate_image<'a>(
        &'a self,
        engine: &'a str,
        job: &'a vesper_runner::store::models::ChatImageJob,
        timeout: Duration,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<vesper_runner::engine::chat_images::DirectChatImage, (String, String)>,
    > {
        Box::pin(async move {
            let dispatcher = self.0.read().ok().and_then(|g| g.clone());
            match dispatcher {
                Some(d) => {
                    let runner = crate::host_job_workers::NodeLinkChatImageRunner::new(d);
                    runner.generate_image(engine, job, timeout).await
                }
                None => Err((
                    vesper_runner::engine::chat_images::IMAGE_FAIL_ERROR.to_owned(),
                    vesper_runner::engine::chat_image_worker::engine_unavailable_reason(engine),
                )),
            }
        })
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
    /// Replaces the Gemini API for workflow image steps (tests).
    workflow_image_media: Option<Arc<dyn vesper_runner::engine::chat_images::ImageMedia>>,
    node_jobs_slot: SharedNodeJobs,
    pool_for_jobs: PgPool,
    secret_box_for_jobs: Option<Arc<SecretBox>>,
}

impl AppWorkers {
    /// Spawns all background pollers for `vesper app` / `vesper serve`.
    pub async fn start(deps: WorkerDeps) -> Self {
        let cancel = deps.cancel.child_token();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks: Vec<(&'static str, JoinHandle<()>)> = Vec::new();

        // The vault worker holds non-Send reads across awaits. Keep its dedicated runtime.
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
            let folder_sync = Arc::new(vesper_knowledge::wiki::FolderSyncService::new(sync_wiki));
            let vault_cancel = cancel.clone();
            let handle = match std::thread::Builder::new()
                .name("vesper-wiki-workers".to_owned())
                .spawn(move || {
                    match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt.block_on(vault_wiki.run_vault_worker(vault_cancel)),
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

        // 6b. Write-driven automation triggers (Knowledge saves, mail triage,
        //     finished recordings, PR approvals) from the trigger-fed outbox.
        {
            let runs = Arc::clone(&deps.runs);
            let cancel = cancel.clone();
            tasks.push((
                "automation-outbox",
                tokio::spawn(async move {
                    runs.run_automation_outbox(cancel).await;
                }),
            ));
        }

        let (node_wake_tx, node_wake_rx) = watch::channel::<u64>(0);
        // Host approval card explanations wake on their own `vesper_work`
        // payload, sent only when a card is queued. Not on `approval.updated`:
        // the explainer's own writes send that, so it would wake itself.
        let (explain_wake_tx, explain_wake_rx) = mpsc::channel::<()>(1);
        {
            let pool = deps.pool.clone();
            let secret_box = deps.secret_box.clone();
            let wake_rx = explain_wake_rx;
            let cancel = cancel.clone();
            tasks.push((
                "approval-explainer",
                tokio::spawn(async move {
                    crate::approval_explainer::run_approval_explainer(
                        pool, secret_box, wake_rx, cancel,
                    )
                    .await;
                }),
            ));
        }
        let node_jobs_slot: SharedNodeJobs = Arc::new(StdRwLock::new(None));
        let pool_for_jobs = deps.pool.clone();
        let secret_box_for_jobs = deps.secret_box.clone();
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
            let (chat_image_wake_tx, chat_image_wake_rx) = mpsc::channel::<()>(1);

            {
                let pool = deps.pool.clone();
                let cancel = cancel.clone();
                let sched_tx = schedule_wake_tx;
                let orch_tx = orchestrator_wake_tx;
                let node_tx = node_wake_tx;
                let image_tx = chat_image_wake_tx;
                let explain_tx = explain_wake_tx;
                tasks.push((
                    "control-plane-listener",
                    tokio::spawn(async move {
                        run_control_plane_listener(
                            pool, sched_tx, orch_tx, node_tx, image_tx, explain_tx, cancel,
                        )
                        .await;
                    }),
                ));
            }

            // Generate_image jobs of chat turns settled on the Node Link path
            // (Gemini API in-process; see `chat_image_worker.rs`).
            {
                let secrets =
                    vesper_db::secrets::Service::new(deps.pool.clone(), deps.secret_box.clone());
                let media = crate::app_wiring::build_media_service(deps.pool.clone(), secrets);
                let media: Arc<dyn vesper_runner::engine::chat_images::ImageMedia> =
                    Arc::new(crate::app_wiring::MediaAdapter(media));
                let worker = ChatImageWorker::with_blob_store(
                    deps.pool.clone(),
                    Some(media),
                    Arc::clone(&deps.blobs),
                    deps.artifact_bucket.clone(),
                )
                .with_node_image_runner(Arc::new(SlotNodeChatImageRunner(Arc::clone(
                    &node_jobs_slot,
                ))));
                let cancel = cancel.clone();
                tasks.push((
                    "chat-image-worker",
                    tokio::spawn(async move {
                        worker.run(chat_image_wake_rx, cancel).await;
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
            let secrets: Arc<dyn Revealer> = Arc::new(DbSecrets(secrets_svc));
            let github = Arc::new(githubpr::Service::default());
            let syncer = ApprovalSyncer {
                pool: deps.pool.clone(),
                secrets: Arc::clone(&secrets),
                github: Arc::clone(&github),
            };
            let interval = Duration::from_secs(secs);
            {
                let cancel = cancel.clone();
                tasks.push((
                    "github-pr-approvals",
                    tokio::spawn(async move {
                        run_approvals_poller(syncer, interval, cancel).await;
                    }),
                ));
            }

            // 8b. Pull request state, CI and review threads of pushed
            //     branches (`push_requests.pr_state`, `pr_feedback`). The
            //     automation outbox turns its transitions into pr_events.
            let pr_syncer = PrSyncer {
                pool: deps.pool.clone(),
                secrets,
                github,
                min_age_secs: i32::try_from(secs).unwrap_or(i32::MAX),
            };
            let cancel = cancel.clone();
            tasks.push((
                "github-pr-sync",
                tokio::spawn(async move {
                    run_pr_syncer(pr_syncer, interval, cancel).await;
                }),
            ));
        }

        // 9. Keyword search index: opens (rebuilding if needed) and applies
        //    the trigger-fed outbox as changes commit.
        {
            let pool = deps.pool.clone();
            let cancel = cancel.clone();
            tasks.push((
                "search-index",
                tokio::spawn(async move {
                    vesper_search::run_worker(pool, cancel).await;
                }),
            ));
        }

        // 10. Semantic indexer, sleep consolidator, and macOS neural model upgrade.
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
                        () = sem.run_change_indexer() => {}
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

        // 11. Goal mode sweeper: auto-continue countdowns and standing-goal wakes.
        {
            let runs = Arc::clone(&deps.runs);
            let cancel = cancel.clone();
            tasks.push((
                "goal-countdown-sweeper",
                tokio::spawn(async move {
                    let mut ticker = tokio::time::interval(GOAL_COUNTDOWN_POLL_INTERVAL);
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    loop {
                        tokio::select! {
                            () = cancel.cancelled() => return,
                            _ = ticker.tick() => {
                                if let Err(err) = runs.advance_due_goal_countdowns().await
                                    && !cancel.is_cancelled()
                                {
                                    tracing::warn!(err = %err, "goal countdown sweeper");
                                }
                                // Standing goals: due schedule/interval wakes
                                // and wakes queued while a goal was busy.
                                if let Err(err) = runs.advance_due_goal_wakes().await
                                    && !cancel.is_cancelled()
                                {
                                    tracing::warn!(err = %err, "goal wake sweeper");
                                }
                            }
                        }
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
            workflow_image_media: None,
            node_jobs_slot,
            pool_for_jobs,
            secret_box_for_jobs,
        }
    }

    /// Attaches [`NodeJobDispatcher`] so `AppWorkers` runs control-plane host
    /// job loops (held runs, nixpkgs pins, sign-ins, model listings, usage
    /// checks, VM deps, cache/storage jobs, workspace cleanup) and dispatches
    /// non-Gemini chat images to capable runner nodes.
    #[must_use]
    pub fn with_node_jobs(
        mut self,
        node_jobs: Arc<NodeJobDispatcher>,
        node_leases: Arc<NodeLeaseCoordinator>,
        nixpkgs_resolver: Option<Arc<dyn vesper_runner::vmdeps::ChannelResolver>>,
    ) -> Self {
        if let Ok(mut guard) = self.node_jobs_slot.write() {
            *guard = Some(Arc::clone(&node_jobs));
        }
        let handle = crate::host_job_workers::spawn_host_job_workers(
            crate::host_job_workers::HostJobWorkerDeps {
                pool: self.pool_for_jobs.clone(),
                node_leases,
                node_jobs,
                secret_box: self.secret_box_for_jobs.clone(),
                nixpkgs_resolver,
                cancel: self.cancel.clone(),
            },
        );
        self.tasks.push(("host-job-workers", handle));
        self
    }

    /// Attaches a [`NodeLeaseCoordinator`] to `AppWorkers` (Wave 2 1.1b / Track 2b),
    /// spawning the background control-plane dispatcher that queue-ifies pending
    /// `mail_triage_queue`, multi-phase `war_room`, `chat_suggestions`, and
    /// `skill_mining_jobs` items, dispatches chat-pinned TUI nodes and mid-turn
    /// `TurnJobRequest`s, and schedules turns onto connected runner nodes via
    /// [`vesper_runner::store::node_scheduler`] + [`TurnCompiler`].
    #[must_use]
    pub fn with_node_leases(self, leases: Arc<NodeLeaseCoordinator>, public_url: String) -> Self {
        self.with_node_leases_and_instant(
            leases,
            public_url,
            std::env::var_os("VESPER_INSTANT_CHAT").is_none_or(|v| v == "1"),
        )
    }

    pub(crate) fn with_node_leases_and_instant(
        mut self,
        leases: Arc<NodeLeaseCoordinator>,
        public_url: String,
        instant_chat: bool,
    ) -> Self {
        if let Some(ctx) = self.node_dispatch.take() {
            // Gemini-engine workflow image steps are drawn here, not on a node.
            let gemini_media: Arc<dyn vesper_runner::engine::chat_images::ImageMedia> =
                self.workflow_image_media.clone().unwrap_or_else(|| {
                    Arc::new(crate::app_wiring::MediaAdapter(
                        crate::app_wiring::build_media_service(
                            ctx.pool.clone(),
                            vesper_db::secrets::Service::new(
                                ctx.pool.clone(),
                                ctx.secret_box.clone(),
                            ),
                        ),
                    ))
                });
            let workflow_gemini =
                Arc::new(vesper_runner::engine::workflow_images::WorkflowGemini::new(
                    ctx.pool.clone(),
                    Some(gemini_media),
                    Arc::clone(&ctx.blobs),
                    ctx.artifact_bucket.clone(),
                ));
            let mut compiler =
                TurnCompiler::with_secret_box(ctx.pool.clone(), ctx.secret_box, public_url)
                    .with_instant_chat(instant_chat)
                    .with_workflow_gemini(workflow_gemini)
                    .with_blobs(ctx.blobs, ctx.artifact_bucket)
                    .with_chat_refs(vesper_http::chat_ports::canvas_chat_refs())
                    .with_chat_sources(Arc::new(crate::app_wiring::ChatSourcesAdapter {
                        pool: ctx.pool.clone(),
                    }));
            // Auto-RAG needs the semantic index; without one it stays off.
            if let Some(semantic) = self.semantic() {
                compiler = compiler.with_recall(Arc::new(crate::app_wiring::RecallAdapter {
                    pool: ctx.pool.clone(),
                    semantic,
                }));
            }
            if instant_chat {
                let mut requests = leases.listen_for_preparations();
                let cancel = self.cancel.clone();
                let leases = leases.clone();
                let compiler = compiler.clone();
                let pool = ctx.pool.clone();
                self.tasks.push((
                    "chat-preparation",
                    tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                () = cancel.cancelled() => break,
                                request = requests.recv() => {
                                    let Some((ws,id)) = request else {break};
                                    let _ = prepare_chat(&pool, &compiler, &leases, ws, id).await;
                                }
                            }
                        }
                    }),
                ));
            }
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

    /// Draws workflow image steps with `media` instead of the Gemini API.
    #[cfg(test)]
    #[must_use]
    pub fn with_workflow_image_media(
        mut self,
        media: Arc<dyn vesper_runner::engine::chat_images::ImageMedia>,
    ) -> Self {
        self.workflow_image_media = Some(media);
        self
    }

    /// The semantic index the indexer loops feed; the MCP search tools share it.
    pub fn semantic(&self) -> Option<Arc<vesper_knowledge::semantic::Service>> {
        self.semantic.clone()
    }

    /// The folder-sync service whose loop runs here.
    pub fn folder_sync(&self) -> Option<Arc<vesper_knowledge::wiki::FolderSyncService>> {
        self.folder_sync.clone()
    }

    /// The messaging bridge whose sync loop runs here.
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
    // First tick completes immediately; consume it since we sync once on entry.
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

async fn run_pr_syncer(syncer: PrSyncer, interval: Duration, cancel: CancellationToken) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            res = syncer.once() => {
                if let Err(err) = res && !cancel.is_cancelled() {
                    tracing::warn!(err = %err, "github pr sync");
                }
            }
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
            "run"
                | "turn"
                | "scheduled_task"
                | "mail_triage"
                | "war_room"
                | "chat_suggestions"
                | "skill_mining"
                | "subagent_job"
                | "pr_gate_job"
                | "push_request"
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
        "run.updated"
            | "chat.updated"
            | "approval.updated"
            | "war_room.updated"
            | "mail.updated"
            | "skill_mining.updated"
            | "push_request.updated"
    )
}

/// Whether a notification may mean a chat turn settled with image jobs to
/// run: a settlement always ends by updating its run (`run.updated`), and a
/// chat's state or messages change with it (`chat.updated`).
fn should_wake_chat_image_worker(channel: &str, payload: &str) -> bool {
    if channel != "vesper_changes" {
        return false;
    }
    #[derive(Deserialize)]
    struct ChangePayload {
        #[serde(default, rename = "type")]
        typ: String,
    }
    serde_json::from_str::<ChangePayload>(payload)
        .is_ok_and(|p| matches!(p.typ.as_str(), "run.updated" | "chat.updated"))
}

/// Whether a notification means a host approval card was queued for an
/// explanation. Only this wakes the explainer: its own claims and results
/// update `approval_requests` too, and waking on `approval.updated` made each
/// pass wake the next.
fn should_wake_approval_explainer(channel: &str, payload: &str) -> bool {
    channel == "vesper_work" && payload == "approval_explanation"
}

async fn run_control_plane_listener(
    pool: PgPool,
    schedule_wake: mpsc::Sender<()>,
    orchestrator_wake: mpsc::Sender<()>,
    node_wake: watch::Sender<u64>,
    chat_image_wake: mpsc::Sender<()>,
    explain_wake: mpsc::Sender<()>,
    cancel: CancellationToken,
) {
    // Use a dedicated 1-connection pool so `PgListener` never permanently consumes a
    // slot from the shared application `PgPool` on small vCPU hosts or test pools.
    let listener_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .max_lifetime(None)
        .idle_timeout(None)
        .connect_lazy_with((*pool.connect_options()).clone());

    async {
        let mut backoff = LISTEN_BACKOFF_MIN;
        while !cancel.is_cancelled() {
            let connected = tokio::select! {
                () = cancel.cancelled() => return,
                res = async {
                    let mut l = PgListener::connect_with(&listener_pool).await?;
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
                    signal(&chat_image_wake);
                    signal(&explain_wake);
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
                                if should_wake_chat_image_worker(n.channel(), n.payload()) {
                                    signal(&chat_image_wake);
                                }
                                if should_wake_approval_explainer(n.channel(), n.payload()) {
                                    signal(&explain_wake);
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
    .await;

    listener_pool.close().await;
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
    if let Err(err) = runs.sweep_prepared_chats().await {
        tracing::warn!(%err, "sweeping abandoned chat preparations");
    }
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

    // 5. Design images no design uses any more. Deleting a design (or its
    // chat) queues its blob keys in `deck_blob_sweep`; this reaps the ones
    // released over an hour ago that no copy still references.
    let stop = std::sync::atomic::AtomicBool::new(false);
    let cutoff = Utc::now()
        - chrono::Duration::from_std(vesper_knowledge::design_images::BLOB_SWEEP_DELAY)
            .unwrap_or_else(|_| chrono::Duration::hours(1));
    tokio::select! {
        () = cancel.cancelled() => {}
        res = vesper_knowledge::design_images::sweep_blobs(pool, blobs, artifact_bucket, cutoff, 100, &stop) => {
            match res {
                Ok(out) => {
                    for err in out.errors {
                        tracing::warn!(err = %err, "delete design image object");
                    }
                }
                Err(err) => tracing::warn!(err = %err, "sweep design images"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Wave 2 (1.1b): Plane 1 Control-Plane Node Turn & Background Job Dispatcher
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ControlPlaneJobMeta {
    WispDraft,
    MailTriage {
        account_id: Uuid,
        item_ids: Vec<Uuid>,
        allowed_folders: Vec<String>,
        default_folder: String,
    },
    ChatSuggestions {
        workspace_id: Uuid,
        space_id: Option<Uuid>,
        user_id: Uuid,
        attempted_at: DateTime<Utc>,
    },
    WarRoom {
        session_id: Uuid,
        workspace_id: Uuid,
        user_id: Uuid,
    },
    WarRoomEntry {
        session_id: Uuid,
        workspace_id: Uuid,
        user_id: Uuid,
        phase: String,
        pipeline_all: bool,
        persona_id: Option<Uuid>,
        persona_name: String,
        persona_color: String,
        persona_role: String,
        target_entry_id: Option<Uuid>,
        target_persona: String,
        model_used: String,
        batch_size: usize,
    },
    SkillMining {
        job_id: Uuid,
        workspace_id: Uuid,
        chat_id: Option<Uuid>,
        source_kind: String,
        space_id: Option<Uuid>,
        persona_id: Option<Uuid>,
        run_id: Option<Uuid>,
        turn_id: Option<Uuid>,
        source_event_id: String,
        trigger_summary: String,
        model_used: String,
    },
    /// The plain-language explanation of a host command approval card
    /// (see `approval_explainer`).
    ToolExplanation {
        approval_id: Uuid,
        workspace_id: Uuid,
        model_used: String,
    },
}

// No lease, turn, retry, or sticky-node migration for a best-effort hint.
async fn prepare_chat(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    ws: Uuid,
    id: Uuid,
) -> Option<()> {
    let chat = qc::get_chat_session(pool, id, ws).await.ok()??;
    let run_id = chat.current_run_id?;
    let run = qruns::get_run(pool, run_id, ws).await.ok()??;
    if chat.state != "idle"
        || chat.archived
        || chat.repo_url.is_some()
        || chat.compact_pending
        || run.state != "waiting"
        || run.purpose != "chat"
        || run.rollover_requested
        || run.dispatched_by_user_id != Some(chat.created_by)
        || vesper_runner::engine::turn_compiler::turn_execution(&run.resolved_spec).0
            != vesper_node_proto::ISOLATION_MICROVM
    {
        return None;
    }
    let ids: Vec<_> = leases
        .connected_nodes(ws)
        .into_iter()
        .filter(|n| {
            n.pinned_chat_id.is_none()
                && n.can_accept_turn("", false)
                && n.effective_active_slots() == 0
                && n.capabilities
                    .iter()
                    .any(|s| s == vesper_node_proto::NODE_FEATURE_PREPARE_CHAT)
                && run
                    .assigned_node_id
                    .as_ref()
                    .is_none_or(|id| id == &n.node_id)
        })
        .map(|n| n.node_id)
        .collect();
    if ids.is_empty() {
        return None;
    }
    let seq: i32 =
        sqlx::query_scalar("SELECT COALESCE(MAX(seq),0)+1 FROM run_turns WHERE run_id=$1")
            .bind(run_id)
            .fetch_one(pool)
            .await
            .ok()?;
    if seq > 1 && (run.assigned_node_id.is_none() || run.harness_session_id.is_none()) {
        return None;
    }
    let node = select_runner_node_for_turn(
        pool,
        run_id,
        &NodeScheduleRequirements::new().with_allowed_node_ids(ids),
    )
    .await
    .ok()??
    .node;
    let spec = compiler
        .prepare_chat(CompileTurnInput {
            workspace_id: ws,
            run_id,
            chat_id: Some(id),
            seq,
            effort: Some(if chat.effort.is_empty() {
                "low".into()
            } else {
                chat.effort
            }),
            ..Default::default()
        })
        .await
        .ok()?;
    if !spec.instant_chat
        || !spec.repo_checkouts.is_empty()
        || spec.hydrate_from_checkpoint
        || spec.isolation != vesper_node_proto::ISOLATION_MICROVM
        || spec.chat_id.as_deref() != Some(&id.to_string())
    {
        return None;
    }
    let current = qruns::get_run(pool, run_id, ws).await.ok()??;
    if current.state != "waiting"
        || current.assigned_node_id.as_ref() != Some(&node.id)
        || current.harness_session_id != run.harness_session_id
        || leases.node_holds_run(&node.id, &run_id.to_string())
    {
        return None;
    }
    leases
        .try_send_frame(
            &node.id,
            ServerFrame::PrepareChat {
                spec: Box::new(spec),
            },
        )
        .ok()
}

async fn run_node_dispatcher_worker(
    pool: PgPool,
    compiler: TurnCompiler,
    leases: Arc<NodeLeaseCoordinator>,
    interval: Duration,
    mut wake_rx: watch::Receiver<u64>,
    cancel: CancellationToken,
) {
    let mut backoff = CompileBackoff::default();
    dispatch_node_work_with_backoff(&pool, &compiler, &leases, &cancel, &mut backoff).await;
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
        dispatch_node_work_with_backoff(&pool, &compiler, &leases, &cancel, &mut backoff).await;
    }
}

/// How long the dispatcher keeps a run out of its claims after a compile
/// error: 1s, doubling per consecutive failure, up to this cap.
const COMPILE_BACKOFF_BASE: Duration = Duration::from_secs(1);
const COMPILE_BACKOFF_MAX: Duration = Duration::from_secs(5 * 60);
/// A backoff entry whose deadline passed this long ago is dropped, so the map
/// can't grow with runs that were never claimed again.
const COMPILE_BACKOFF_PRUNE_AFTER: Duration = Duration::from_secs(15 * 60);

/// Per-run backoff for turns the dispatcher failed to compile. A requeued turn
/// is claimed again on the next tick, so without this a compile error that
/// keeps happening would loop every few milliseconds. In memory only: the turn
/// itself stays pending, so a restart or a fix recovers it. Time is passed in
/// so tests need no sleeping.
#[derive(Debug, Default)]
struct CompileBackoff {
    /// Run id to (consecutive failures, earliest next attempt).
    entries: std::collections::HashMap<Uuid, (u32, std::time::Instant)>,
}

impl CompileBackoff {
    /// Records a failed compile. Returns the failure count and the delay
    /// before the run is claimed again.
    fn record_failure(&mut self, run_id: Uuid, now: std::time::Instant) -> (u32, Duration) {
        let failures = self
            .entries
            .get(&run_id)
            .map_or(1, |(n, _)| n.saturating_add(1));
        let shift = (failures - 1).min(20);
        let delay = COMPILE_BACKOFF_BASE
            .saturating_mul(1u32 << shift)
            .min(COMPILE_BACKOFF_MAX);
        self.entries.insert(run_id, (failures, now + delay));
        (failures, delay)
    }

    /// Forgets a run after a successful compile.
    fn clear(&mut self, run_id: Uuid) {
        self.entries.remove(&run_id);
    }

    /// Drops stale entries and returns the runs still backing off.
    fn excluded_run_ids(&mut self, now: std::time::Instant) -> Vec<Uuid> {
        self.entries
            .retain(|_, (_, until)| *until + COMPILE_BACKOFF_PRUNE_AFTER > now);
        self.entries
            .iter()
            .filter(|(_, (_, until))| *until > now)
            .map(|(id, _)| *id)
            .collect()
    }
}

/// One dispatch pass with a fresh backoff, for tests; the workers keep theirs across ticks.
#[cfg(test)]
async fn dispatch_node_work_once(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    cancel: &CancellationToken,
) {
    dispatch_node_work_with_backoff(
        pool,
        compiler,
        leases,
        cancel,
        &mut CompileBackoff::default(),
    )
    .await;
}

async fn dispatch_node_work_with_backoff(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    cancel: &CancellationToken,
    backoff: &mut CompileBackoff,
) {
    if cancel.is_cancelled() {
        return;
    }

    let excluded_run_ids =
        dispatch_pinned_chat_turns(pool, compiler, leases, cancel, backoff).await;
    let pinned_chat_ids = pinned_chat_ids(&leases.all_connected_nodes());

    if let Err(err) = vesper_runner::runs::wisp_drafts::expire(pool).await {
        tracing::warn!(%err, "expiring Wisp drafts");
    }
    settle_control_plane_background_runs(pool).await;

    let connected = leases.all_connected_nodes();
    if connected.is_empty() {
        return;
    }

    for snap in &connected {
        if leases.is_node_connected(&snap.node_id) {
            sync_connected_node_to_db(pool, snap).await;
        }
    }

    // Claims are otherwise renewed only by node heartbeats, which stop while the
    // host sleeps. Renew every turn the coordinator still holds so
    // `requeue_interrupted` does not flip a live turn back to pending.
    renew_leased_turn_claims(pool, leases).await;
    deliver_stops_to_leased_turns(pool, leases).await;
    deliver_steers_to_leased_turns(pool, leases).await;
    log_db_err(
        "requeue_interrupted",
        qr::requeue_interrupted(pool, None).await,
    );
    log_db_err("requeue_starting", qr::requeue_starting(pool, None).await);

    let mesh_nodes: Vec<ConnectedNodeSnapshot> = connected
        .iter()
        .filter(|s| s.pinned_chat_id.is_none())
        .cloned()
        .collect();
    let connected_ids: Vec<String> = mesh_nodes.iter().map(|s| s.node_id.clone()).collect();
    dispatch_mid_turn_jobs(pool, compiler, leases, &connected_ids, cancel).await;

    let mut active_workspaces = HashSet::new();
    for snap in &mesh_nodes {
        if snap.admin_state.is_schedulable_for_new_runs()
            && !(snap.ac_only && snap.power_state == NodePowerState::Battery)
            && snap.effective_active_slots() < snap.slot_limit
        {
            active_workspaces.insert(snap.workspace_id);
        }
    }

    let now = Utc::now();
    for &ws_id in &active_workspaces {
        if cancel.is_cancelled() {
            return;
        }
        enqueue_due_mail_triage_for_workspace(pool, ws_id, now).await;
        enqueue_queued_war_room_for_workspace(pool, ws_id).await;
        enqueue_due_chat_suggestions_for_workspace(pool, ws_id, now).await;
        enqueue_due_skill_mining_for_workspace(pool, ws_id).await;
    }

    for &ws_id in &active_workspaces {
        if cancel.is_cancelled() {
            return;
        }
        promote_queued_runs_via_scheduler(
            pool,
            ws_id,
            &mesh_nodes,
            &excluded_run_ids,
            leases,
            cancel,
        )
        .await;
    }

    dispatch_turns_via_scheduler(
        pool,
        compiler,
        leases,
        &connected_ids,
        &excluded_run_ids,
        &pinned_chat_ids,
        cancel,
        backoff,
    )
    .await;
}

/// Logs a failed best-effort DB write on the Node Link dispatch path.
fn log_db_err<T, E: std::fmt::Display>(what: &str, res: Result<T, E>) {
    if let Err(err) = res {
        tracing::warn!(%err, "node dispatch: {what} failed");
    }
}

/// Chat ids pinned to a connected `vesper-tui --local` node.
fn pinned_chat_ids(nodes: &[ConnectedNodeSnapshot]) -> Vec<Uuid> {
    nodes
        .iter()
        .filter_map(|n| n.pinned_chat_id.as_deref())
        .filter_map(|c| Uuid::parse_str(c.trim()).ok())
        .collect()
}

/// Dispatches pending turns for chats that have a connected `vesper-tui --local`
/// node pinned to them over the unified Node Link, returning their `run_id`s so
/// general mesh nodes never steal them.
async fn dispatch_pinned_chat_turns(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    cancel: &CancellationToken,
    backoff: &mut CompileBackoff,
) -> Vec<Uuid> {
    // Only chats pinned to a connected node matter, so ask for exactly those:
    // a window over all active chats could miss a pinned one and leak it to the
    // general mesh.
    let pinned = pinned_chat_ids(&leases.all_connected_nodes());
    if pinned.is_empty() {
        return Vec::new();
    }
    let active_chats: Vec<(Uuid, Uuid, Uuid)> = match sqlx::query_as(
        "SELECT c.id, r.id, r.workspace_id \
         FROM chat_sessions c \
         JOIN runs r ON r.id = c.current_run_id \
         WHERE c.id = ANY($1) \
           AND r.mode = 'managed' AND r.state IN ('queued', 'starting', 'running') \
         ORDER BY r.started_at, c.id",
    )
    .bind(&pinned)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, "node dispatch: pinned chat scan failed");
            Vec::new()
        }
    };

    let mut excluded_run_ids = Vec::new();
    let backing_off = backoff.excluded_run_ids(std::time::Instant::now());
    let renew_expires = Utc::now() + chrono::Duration::seconds(NODE_TURN_CLAIM_TTL_SECS);

    for (chat_id, run_id, workspace_id) in active_chats {
        if cancel.is_cancelled() {
            break;
        }
        let Some(snap) = leases.pinned_node_for_chat(workspace_id, &chat_id.to_string()) else {
            continue;
        };
        excluded_run_ids.push(run_id);
        // A run whose turn failed to compile waits out its backoff.
        if backing_off.contains(&run_id) {
            continue;
        }

        log_db_err(
            "promote pinned chat run",
            promote_queued_run_to_node(pool, run_id, &snap.node_id).await,
        );

        let exec_token = Uuid::now_v7();
        let claimed_turn: Option<RunTurn> =
            claim_next_pinned_turn(pool, &snap.node_id, run_id, exec_token, renew_expires)
                .await
                .inspect_err(
                    |err| tracing::warn!(%err, %run_id, "node dispatch: pinned turn claim failed"),
                )
                .ok()
                .flatten();

        let Some(turn) = claimed_turn else {
            continue;
        };

        let Some(run) = qruns::get_run(pool, run_id, workspace_id)
            .await
            .ok()
            .flatten()
        else {
            requeue_claimed_turn(pool, turn.id).await;
            continue;
        };

        let mut compile_in = CompileTurnInput::from_run_and_turn(&run, &turn, Some(chat_id));
        compile_in.policy_mode = RunnerPolicyMode::InteractivePrompt;
        // Hydrate a saved checkpoint on the run's initial turn, then suppress
        // hydration on subsequent turns so the pinned node's live local edits
        // are not overwritten.
        compile_in.hydrate_from_checkpoint_override = (turn.seq > 1).then_some(false);
        let result = compiler.compile_for_dispatch(compile_in, &run, &turn).await;
        let (compiled, versions) = match result {
            Ok(spec) => {
                backoff.clear(run_id);
                spec
            }
            Err(AppError::Conflict { message, .. }) => {
                backoff.clear(run_id);
                fail_non_retryable_turn(pool, &run, turn.id, &message).await;
                continue;
            }
            Err(err) => {
                let (attempts, retry_in) =
                    backoff.record_failure(run_id, std::time::Instant::now());
                tracing::warn!(
                    %chat_id,
                    %run_id,
                    turn_id = %turn.id,
                    %err,
                    attempts,
                    retry_in_secs = retry_in.as_secs(),
                    "failed to compile turn for pinned TUI node; requeuing"
                );
                requeue_claimed_turn(pool, turn.id).await;
                continue;
            }
        };

        let guard = match goal_dispatch_guard(pool, &turn, &run.resolved_spec).await {
            Ok(guard) => guard,
            Err(sqlx::Error::RowNotFound) => {
                fail_non_retryable_turn(pool, &run, turn.id, "Wisp permission expired.").await;
                continue;
            }
            Err(err) => {
                tracing::warn!(%err, "Could not check pinned goal permission");
                requeue_claimed_turn(pool, turn.id).await;
                continue;
            }
        };
        let assigned = leases.assign_turn(&snap.node_id, compiled, 0).await;
        drop(guard);
        match assigned {
            Ok(_) => record_context_reads(pool, &turn, run.agent_id, versions).await,
            Err(NodeLeaseError::TurnAlreadyAssigned(_)) => {}
            Err(err) => {
                tracing::warn!(
                    %chat_id,
                    %run_id,
                    turn_id = %turn.id,
                    %err,
                    "failed to assign compiled turn to pinned TUI node; requeuing"
                );
                requeue_claimed_turn(pool, turn.id).await;
            }
        }
    }

    excluded_run_ids
}

/// Supplied context predates the turn so it cannot become a lookup citation.
async fn record_context_reads(pool: &PgPool, turn: &RunTurn, agent: Uuid, versions: Vec<Uuid>) {
    if turn.seq != 1 && turn.trigger != "start" {
        return;
    }
    let at = turn.started_at - chrono::Duration::milliseconds(1);
    for version in versions {
        if let Err(err) = vesper_runner::store::artifacts::insert_artifact_read(
            pool,
            version,
            None,
            agent,
            Some(turn.run_id),
            Some(at),
        )
        .await
        {
            tracing::warn!(turn = %turn.id, %version, %err, "record delivered context");
        }
    }
}

async fn sync_connected_node_to_db(pool: &PgPool, snap: &ConnectedNodeSnapshot) {
    let os = if snap.os.trim().is_empty() {
        std::env::consts::OS
    } else {
        snap.os.trim()
    };
    let arch = if snap.arch.trim().is_empty() {
        std::env::consts::ARCH
    } else {
        snap.arch.trim()
    };
    let name = if snap.name.trim().is_empty() {
        snap.node_id.as_str()
    } else {
        snap.name.trim()
    };
    let slot_limit = i32::try_from(snap.slot_limit).unwrap_or(i32::MAX);
    let active_slots = i32::try_from(snap.effective_active_slots()).unwrap_or(i32::MAX);
    let disk_stats = serde_json::to_value(&snap.disk_stats).unwrap_or_else(|_| json!({}));
    let resource_stats = serde_json::to_value(&snap.resources).unwrap_or_else(|_| json!({}));
    let fallback_hash = vesper_core::auth::hash_secret(&format!(
        "ephemeral-node-lease:{}:{}",
        snap.workspace_id, snap.node_id
    ));

    let _ = sqlx::query(
        "INSERT INTO runner_nodes ( \
            id, workspace_id, name, hostname, os, arch, backends, capabilities, \
            slot_limit, active_slots, power_state, ac_only, state, tailscale_addrs, \
            disk_stats, sandbox_kind, resource_stats, version, token_hash, enrolled_at, last_heartbeat_at, revoked_at \
         ) VALUES ( \
            $1, $2, $3, $4, $5, $6, $7, $8, \
            $9, $10, $11, $12, $13, $14, \
            $15, $16, $17, $18, $19, now(), $20, NULL \
         ) \
         ON CONFLICT (id) DO UPDATE SET \
            backends = EXCLUDED.backends, \
            capabilities = EXCLUDED.capabilities, \
            slot_limit = EXCLUDED.slot_limit, \
            active_slots = EXCLUDED.active_slots, \
            power_state = EXCLUDED.power_state, \
            ac_only = EXCLUDED.ac_only, \
            tailscale_addrs = EXCLUDED.tailscale_addrs, \
            disk_stats = EXCLUDED.disk_stats, \
            sandbox_kind = EXCLUDED.sandbox_kind, \
            resource_stats = EXCLUDED.resource_stats, \
            version = EXCLUDED.version, \
            last_heartbeat_at = GREATEST( \
                COALESCE(runner_nodes.last_heartbeat_at, EXCLUDED.last_heartbeat_at), \
                EXCLUDED.last_heartbeat_at \
            ) \
         WHERE runner_nodes.workspace_id = EXCLUDED.workspace_id \
           AND runner_nodes.revoked_at IS NULL",
    )
    .bind(&snap.node_id)
    .bind(snap.workspace_id)
    .bind(name)
    .bind(snap.hostname.trim())
    .bind(os)
    .bind(arch)
    .bind(&snap.backends)
    .bind(&snap.capabilities)
    .bind(slot_limit)
    .bind(active_slots)
    .bind(snap.power_state.as_str())
    .bind(snap.ac_only)
    .bind(snap.admin_state.as_str())
    .bind(&snap.tailscale_addrs)
    .bind(disk_stats)
    .bind(snap.sandbox_kind.as_str())
    .bind(resource_stats)
    .bind(snap.version.trim())
    .bind(&fallback_hash[..])
    .bind(snap.last_heartbeat_at)
    .execute(pool)
    .await;
}

async fn dispatch_mid_turn_jobs(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    connected_ids: &[String],
    cancel: &CancellationToken,
) {
    if connected_ids.is_empty() || cancel.is_cancelled() {
        return;
    }

    // 1. Mid-turn `subagent_jobs WHERE status = 'queued'`
    let subagent_runs: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT r.id, r.workspace_id, coalesce(r.assigned_node_id, r.runner_id) \
         FROM subagent_jobs sj \
         JOIN runs r ON r.id = sj.run_id \
         WHERE sj.status = 'queued' \
           AND coalesce(r.assigned_node_id, r.runner_id) = ANY($1::text[]) \
         LIMIT 32",
    )
    .bind(connected_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    for (run_id, workspace_id, node_id) in subagent_runs {
        if cancel.is_cancelled() || !leases.is_node_connected(&node_id) {
            continue;
        }
        let Some(run) = qruns::get_run(pool, run_id, workspace_id)
            .await
            .ok()
            .flatten()
        else {
            continue;
        };
        let active_turn_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM run_turns WHERE run_id = $1 AND status = 'running' \
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();

        // Jobs only run beside a live parent turn. Once it has ended, what
        // it queued is cancelled, as the legacy runner's worker stop did.
        let Some(turn_id) = active_turn_id else {
            log_db_err(
                "end subagent jobs of finished turn",
                end_subagent_jobs_for_finished_turn(pool, run_id, "parent turn ended").await,
            );
            continue;
        };
        // Results are verified against the lease holder, so a job goes only to
        // the node that currently holds the parent turn's lease.
        if !leases
            .node_leased_turn_ids(&node_id)
            .iter()
            .any(|t| t == &turn_id.to_string())
        {
            tracing::debug!(%run_id, %turn_id, %node_id, "parent turn not leased to node; holding subagent jobs");
            continue;
        };
        let parent_spec =
            serde_json::from_value::<Resolved>(run.resolved_spec.clone()).unwrap_or_default();
        let limit = workspace_subagent_limit(pool, workspace_id).await;
        let mut running = count_running_subagent_jobs(pool, run_id).await.unwrap_or(0);

        while running < limit {
            let Ok(Some(job)) = claim_next_subagent_job(pool, run_id).await else {
                break;
            };
            running += 1;
            let sub_spec =
                match subagent_spec_for_job(&parent_spec, &job.agent_type, &job.model, &job.effort)
                {
                    Ok(spec) => spec,
                    Err(err) => {
                        fail_undispatched_subagent(pool, &job, &err).await;
                        running -= 1;
                        continue;
                    }
                };
            let Some(policy_token) = mint_subagent_policy_token(pool, &run, job.id).await else {
                fail_undispatched_subagent(pool, &job, "couldn't issue subagent policy token")
                    .await;
                running -= 1;
                continue;
            };
            let backend = normalize_backend(&run.harness);
            let model = (!sub_spec.model.trim().is_empty()).then(|| sub_spec.model.clone());
            let effort = sub_spec
                .harness_options
                .get("effort")
                .filter(|e| !e.trim().is_empty())
                .cloned();
            let mcp_url = format_mcp_url(compiler.public_url());
            let scopes: Vec<String> = sub_spec
                .scopes
                .iter()
                .filter(|s| !matches!(s.mode, Mode::Denied))
                .map(|s| s.scope.clone())
                .collect();
            // Re-read the workspace's harness credential rather than reusing
            // the parent's turn-start snapshot (OAuth may have rotated).
            let credentials = compiler
                .broker()
                .broker_for_turn(workspace_id, &backend, &[], None)
                .await
                .unwrap_or_default();
            let isolated = subagent_runs_isolated(&job.agent_type, job.isolated);

            // No `mcp_token`: subagents get no Vesper MCP tools, only a
            // policy-only token their tool hook sends with the job id.
            let req = TurnJobRequest {
                job_id: job.id.to_string(),
                run_id: run_id.to_string(),
                turn_id: Some(turn_id.to_string()),
                kind: TurnJobKind::Subagent,
                isolation: vesper_runner::execution::run_isolation(&run.resolved_spec).to_owned(),
                payload: json!({
                    "prompt": job.prompt,
                    "backend": backend,
                    "agent_type": job.agent_type,
                    "model": model.clone(),
                    "effort": effort,
                    "isolated": isolated,
                    "mcp_url": mcp_url,
                    "policy_token": policy_token,
                    "system_append": subagent_system_append(&job.agent_type, &job.role),
                    "scopes": scopes,
                    "resolved_spec": sub_spec,
                    "credentials": credentials,
                }),
            };
            if let Err(err) = leases
                .send_server_frame(&node_id, ServerFrame::TurnJobRequest(req))
                .await
            {
                tracing::warn!(job_id = %job.id, %node_id, %err, "failed to send subagent job to node");
                log_db_err(
                    "requeue subagent job",
                    sqlx::query(
                        "UPDATE subagent_jobs SET status = 'queued', started_at = NULL \
                         WHERE id = $1 AND status = 'running'",
                    )
                    .bind(job.id)
                    .execute(pool)
                    .await,
                );
                log_db_err(
                    "revoke subagent policy token",
                    revoke_subagent_policy_token(
                        pool,
                        run_id,
                        &subagent_policy_token_label(job.id),
                    )
                    .await,
                );
                break;
            }
            let started_at = job.started_at.unwrap_or_else(Utc::now);
            let queued_ms = (started_at - job.created_at).num_milliseconds().max(0);
            let mut pl = subagent_lifecycle_payload(&job, "subagent_started", model.as_deref());
            pl.insert("queued_ms".into(), json!(queued_ms));
            pl.insert(
                "started_at".into(),
                json!(started_at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
            );
            if isolated {
                pl.insert("isolated".into(), json!(true));
            } else {
                pl.remove("isolated");
            }
            log_db_err(
                "subagent_started event",
                qruns::add_run_event(pool, run_id, "lifecycle", &Value::Object(pl)).await,
            );
        }
    }

    // 2. Mid-turn `pr_gate_jobs WHERE status = 'queued'`
    let gate_runs: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT r.id, coalesce(r.assigned_node_id, r.runner_id) \
         FROM pr_gate_jobs pj \
         JOIN runs r ON r.id = pj.run_id \
         WHERE pj.status = 'queued' \
           AND coalesce(r.assigned_node_id, r.runner_id) = ANY($1::text[]) \
         LIMIT 32",
    )
    .bind(connected_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    for (run_id, node_id) in gate_runs {
        if cancel.is_cancelled() || !leases.is_node_connected(&node_id) {
            continue;
        }
        let active_turn_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM run_turns WHERE run_id = $1 AND status = 'running' \
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();

        // Gate results are verified against the parent turn's lease: without a
        // running turn leased to this node there is nowhere safe to send them.
        let Some(gate_turn_id) = active_turn_id.filter(|t| {
            leases
                .node_leased_turn_ids(&node_id)
                .iter()
                .any(|l| l == &t.to_string())
        }) else {
            continue;
        };
        // The node sandboxes a contained run's checks: without the run's
        // isolation, hold the jobs rather than risk sending them unmarked.
        let gate_isolation =
            match sqlx::query_scalar::<_, Value>("SELECT resolved_spec FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_one(pool)
                .await
            {
                Ok(spec) => vesper_runner::execution::run_isolation(&spec).to_owned(),
                Err(err) => {
                    tracing::warn!(%run_id, %err, "node dispatch: reading run isolation failed");
                    continue;
                }
            };

        loop {
            let job = match claim_next_pr_gate_job(pool, run_id).await {
                Ok(Some(job)) => job,
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(%run_id, %err, "node dispatch: claiming PR gate job failed");
                    break;
                }
            };
            let payload = build_pr_gate_job_payload(pool, &job.op, &job.params).await;
            let req = TurnJobRequest {
                job_id: job.id.to_string(),
                run_id: run_id.to_string(),
                turn_id: Some(gate_turn_id.to_string()),
                kind: TurnJobKind::PrGate,
                isolation: gate_isolation.clone(),
                payload,
            };
            if let Err(err) = leases
                .send_server_frame(&node_id, ServerFrame::TurnJobRequest(req))
                .await
            {
                tracing::warn!(job_id = %job.id, %node_id, %err, "failed to send PR gate job to node");
                log_db_err(
                    "requeue PR gate job",
                    sqlx::query(
                        "UPDATE pr_gate_jobs SET status = 'queued' WHERE id = $1 AND status = 'running'",
                    )
                    .bind(job.id)
                    .execute(pool)
                    .await,
                );
                break;
            }
        }
    }

    // 3. `push_requests` awaiting branch staging (`state = 'staging' AND staging_ref IS NULL`)
    #[derive(sqlx::FromRow)]
    struct StagingCandidateRow {
        pr_id: Uuid,
        workspace_id: Uuid,
        chat_id: Uuid,
        run_id: Uuid,
        turn_id: Option<Uuid>,
        repo_url: String,
        branch: String,
        node_id: String,
        parent_settled: bool,
        run_busy: bool,
    }

    let staging_candidates: Vec<StagingCandidateRow> = sqlx::query_as(
        "SELECT pr.id AS pr_id, pr.workspace_id, pr.chat_id, r.id AS run_id, pr.turn_id, \
                pr.repo_url, pr.branch, coalesce(r.assigned_node_id, r.runner_id) AS node_id, \
                coalesce(pt.status = 'done', true) AS parent_settled, \
                EXISTS (SELECT 1 FROM run_turns rt \
                        WHERE rt.run_id = r.id AND rt.status = 'running') AS run_busy \
         FROM push_requests pr \
         JOIN chat_sessions cs ON cs.id = pr.chat_id \
         JOIN runs r ON r.id = coalesce(pr.run_id, cs.current_run_id) \
         LEFT JOIN run_turns pt ON pt.id = pr.turn_id \
         WHERE pr.state = 'staging' \
           AND pr.staging_ref IS NULL \
           AND coalesce(r.assigned_node_id, r.runner_id) = ANY($1::text[]) \
         ORDER BY pr.created_at ASC \
         LIMIT 32",
    )
    .bind(connected_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    for StagingCandidateRow {
        pr_id,
        workspace_id,
        chat_id,
        run_id,
        turn_id,
        repo_url,
        branch,
        node_id,
        parent_settled,
        run_busy,
    } in staging_candidates
    {
        if cancel.is_cancelled() || !leases.is_node_connected(&node_id) {
            continue;
        }
        let holds_parent_turn = turn_id.is_some_and(|t| {
            leases
                .node_leased_turn_ids(&node_id)
                .iter()
                .any(|l| l == &t.to_string())
        });
        let holds_run = leases.node_holds_run(&node_id, &run_id.to_string());
        if !may_stage_push(holds_parent_turn, holds_run, parent_settled, run_busy) {
            continue;
        }
        let staging_ref = vesper_dev::pushreq::staging_branch(pr_id);
        let claimed: Option<Uuid> = sqlx::query_scalar(
            "UPDATE push_requests \
             SET staging_ref = $2 \
             WHERE id = $1 AND state = 'staging' AND staging_ref IS NULL \
             RETURNING id",
        )
        .bind(pr_id)
        .bind(&staging_ref)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if claimed.is_none() {
            continue;
        }

        let repos = qrepo::chat_repositories(pool, chat_id)
            .await
            .unwrap_or_default();
        let target_dir = repos
            .iter()
            .rfind(|r| r.repo_url == repo_url)
            .map(|r| r.directory.trim().to_owned())
            .filter(|d| !d.is_empty() && d != ".");

        let repo_spec = RepoCheckoutSpec {
            clone_url: repo_url.clone(),
            ..RepoCheckoutSpec::default()
        };
        let credentials = compiler
            .broker()
            .broker_for_turn(workspace_id, "local", &[repo_spec], None)
            .await
            .unwrap_or_default();

        let req = TurnJobRequest {
            job_id: pr_id.to_string(),
            run_id: run_id.to_string(),
            turn_id: turn_id.map(|t| t.to_string()),
            kind: TurnJobKind::PushStage,
            isolation: String::new(),
            payload: json!({
                "push_request_id": pr_id.to_string(),
                "repo_url": repo_url,
                "branch": branch,
                "remote": "origin",
                "force": false,
                "target_dir": target_dir,
                "staging_ref": staging_ref,
                "credentials": credentials,
            }),
        };
        if let Err(err) = leases
            .send_server_frame(&node_id, ServerFrame::TurnJobRequest(req))
            .await
        {
            tracing::warn!(%pr_id, %node_id, %err, "failed to send push staging job to node");
            log_db_err(
                "release push staging claim",
                sqlx::query(
                    "UPDATE push_requests SET staging_ref = NULL WHERE id = $1 AND state = 'staging'",
                )
                .bind(pr_id)
                .execute(pool)
                .await,
            );
        }
    }
}

/// Whether the run's node may stage a `push_requests` row now.
///
/// While the turn that asked is live, only the node holding its lease may
/// stage it. Once that turn has settled (or the request names no turn), the
/// run's node stages it: from the live environment if another turn of the
/// run is running there, else from a job-scoped one. Requiring the lease
/// after the turn ended left any push requested as a turn's last step stuck
/// in `staging` for good.
fn may_stage_push(
    holds_parent_turn: bool,
    holds_run: bool,
    parent_settled: bool,
    run_busy: bool,
) -> bool {
    if holds_parent_turn {
        return true;
    }
    if !parent_settled {
        return false;
    }
    !run_busy || holds_run
}

/// The workspace's `max_concurrent_subagents`, clamped like the legacy
/// runner's worker did (default 3, at most 16).
async fn workspace_subagent_limit(pool: &PgPool, workspace_id: Uuid) -> i64 {
    match qr::workspace_runner_settings(pool, workspace_id).await {
        Ok(Some(cfg)) => clamp_concurrent_subagents(i64::from(cfg.max_concurrent_subagents)),
        _ => DEFAULT_MAX_CONCURRENT_SUBAGENTS,
    }
}

/// A policy-only token for one subagent job: it authorizes the job's tool
/// hook (with the job id header) and nothing else, so a subagent can never
/// call the parent's MCP tools. Revoked when the job settles.
async fn mint_subagent_policy_token(
    pool: &PgPool,
    run: &vesper_runner::store::models::Run,
    job_id: Uuid,
) -> Option<String> {
    let mut conn = pool.acquire().await.ok()?;
    let expires = Utc::now() + chrono::Duration::hours(2);
    issue_token(
        &mut conn,
        run.agent_id,
        TOKEN_KIND_POLICY,
        &subagent_policy_token_label(job_id),
        Some(run.id),
        run.dispatched_by_user_id,
        Some(expires),
    )
    .await
    .ok()
    .map(|(tok, _)| tok)
}

/// Fails a claimed job that never reached a node, with its lifecycle event.
async fn fail_undispatched_subagent(
    pool: &PgPool,
    job: &vesper_runner::store::models::SubagentJob,
    msg: &str,
) {
    let _ = fail_subagent_job(
        pool,
        &FailSubagentJobParams {
            error: msg.to_string(),
            id: job.id,
            ..FailSubagentJobParams::default()
        },
    )
    .await;
    let mut pl = subagent_lifecycle_payload(job, "subagent_finished", None);
    pl.insert("status".into(), json!("failed"));
    pl.insert("error".into(), json!(msg));
    let _ = qruns::add_run_event(pool, job.run_id, "lifecycle", &Value::Object(pl)).await;
}

fn extract_pr_gate_policy_controls(op: &str, params: &Value) -> (bool, Vec<String>) {
    let policy_flag = |key: &str| -> Option<bool> {
        params
            .pointer(&format!("/policy/{key}"))
            .and_then(Value::as_bool)
    };
    let clean_worktree = params
        .get("clean_worktree")
        .and_then(Value::as_bool)
        .or_else(|| policy_flag("clean_worktree"))
        .unwrap_or(op != "infer");
    let mut disabled_gates = Vec::new();
    for (policy_key, group) in [
        ("build", "build"),
        ("lint", "lint"),
        ("tests", "tests"),
        ("codegen_sync", "codegen"),
    ] {
        if policy_flag(policy_key) == Some(false) {
            disabled_gates.push(group.to_owned());
        }
    }
    (clean_worktree, disabled_gates)
}

/// A repository's gate commands as Node Link `PrGateCheckSpec`s, in gate
/// order, leaving out `disabled_gates`. Each runs from its `dir`, else
/// `base_dir`. Shared with a zero-DB node's fallback read of the base
/// branch's `.vesper/gates.yaml`.
pub(crate) fn gate_checks_from_config(
    cfg: &vesper_runner::prgates::config::RepoConfig,
    disabled_gates: &[String],
    base_dir: Option<&str>,
) -> Vec<Value> {
    let mut checks = Vec::new();
    for (group, specs) in [
        ("build", &cfg.commands.build),
        ("lint", &cfg.commands.lint),
        ("tests", &cfg.commands.tests),
        ("codegen", &cfg.commands.codegen),
    ] {
        if disabled_gates.iter().any(|g| g == group) {
            continue;
        }
        for (idx, cmd) in specs.iter().enumerate() {
            let run_cmd = cmd.run.trim();
            if run_cmd.is_empty() {
                continue;
            }
            let name = if cmd.name.trim().is_empty() {
                format!("{group}-{}", idx + 1)
            } else {
                cmd.name.trim().to_owned()
            };
            let effective_dir = if !cmd.dir.trim().is_empty() && cmd.dir.trim() != "." {
                Some(cmd.dir.trim())
            } else {
                base_dir
            };
            let command = match effective_dir {
                Some(d) => format!("cd {d} && {run_cmd}"),
                None => run_cmd.to_owned(),
            };
            let timeout_secs = u64::try_from(cmd.timeout_seconds).ok().filter(|&s| s > 0);
            checks.push(json!({
                "name": name,
                "command": command,
                "timeout_secs": timeout_secs,
                "needs": cmd.needs,
                "ci_job": cmd.ci_job.trim(),
                "where": cmd.run_where.trim(),
                "skip_if_only": cmd.skip_if_only,
                "when_changed": cmd.when_changed,
            }));
        }
    }
    checks
}

async fn build_pr_gate_job_payload(pool: &PgPool, op: &str, params: &Value) -> Value {
    if let Some(checks) = params.get("checks").and_then(Value::as_array)
        && !checks.is_empty()
    {
        return params.clone();
    }
    let (clean_worktree, disabled_gates) = extract_pr_gate_policy_controls(op, params);
    let base_dir = params
        .get("directory")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|d| !d.is_empty() && *d != ".");
    let mut checks = Vec::new();

    if op != "infer"
        && let Some(repo) = params
            .get("repository")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && let Some(uid_str) = params.get("user_id").and_then(Value::as_str)
        && let Ok(uid) = Uuid::parse_str(uid_str.trim())
        && let Ok(Some(pol)) = get_repository_push_policy(pool, uid, repo).await
    {
        let cfg = parse_repo_config_json(&pol.gate_config);
        checks = gate_checks_from_config(&cfg, &disabled_gates, base_dir);
    }

    json!({
        "op": op,
        "params": params,
        "directory": base_dir,
        "clean_worktree": clean_worktree,
        "checks": checks,
        "disabled_gates": disabled_gates,
        "env": BTreeMap::<String, String>::new(),
    })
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
    enqueue_control_plane_job_run_with_options(
        pool,
        workspace_id,
        user_id,
        harness,
        model,
        instructions,
        prompt,
        meta,
        &[],
    )
    .await
}

/// [`enqueue_control_plane_job_run`] with extra harness options (such as
/// `effort`); the tool-less, read-only ones always win.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn enqueue_control_plane_job_run_with_options(
    pool: &PgPool,
    workspace_id: Uuid,
    user_id: Option<Uuid>,
    harness: &str,
    model: &str,
    instructions: &str,
    prompt: &str,
    meta: &ControlPlaneJobMeta,
    options: &[(&str, &str)],
) -> Option<Uuid> {
    let agent_id = resolve_system_agent_id(pool, workspace_id).await?;
    let meta_val = serde_json::to_value(meta).ok()?;
    let mut tx = pool.begin().await.ok()?;
    let id = vesper_runner::runs::control_plane::enqueue(
        &mut tx,
        workspace_id,
        agent_id,
        user_id,
        harness,
        model,
        instructions,
        prompt,
        meta_val,
        options,
    )
    .await
    .ok()?;
    tx.commit().await.ok()?;
    Some(id)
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

#[derive(Debug, Clone)]
struct WarRoomPanelist {
    persona_id: Option<Uuid>,
    name: String,
    color: String,
    role: String,
    model: String,
}

async fn load_war_room_panelists(
    pool: &PgPool,
    workspace_id: Uuid,
    persona_ids: &[Uuid],
    ephemeral_json: &Value,
    default_model: &str,
) -> Vec<WarRoomPanelist> {
    let mut out = Vec::new();
    if !persona_ids.is_empty() {
        let rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
            "SELECT id, name, color, tone, default_model \
             FROM personas WHERE workspace_id = $1 AND id = ANY($2::uuid[])",
        )
        .bind(workspace_id)
        .bind(persona_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for (id, name, color, tone, p_model) in rows {
            out.push(WarRoomPanelist {
                persona_id: Some(id),
                name,
                color: if color.trim().is_empty() {
                    "#6366f1".to_owned()
                } else {
                    color
                },
                role: tone,
                model: if !p_model.trim().is_empty() {
                    p_model
                } else {
                    default_model.to_owned()
                },
            });
        }
    }
    if let Some(arr) = ephemeral_json.as_array() {
        for item in arr {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(name) = name {
                let color = item
                    .get("color")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("#6366f1");
                let role = item
                    .get("role")
                    .or_else(|| item.get("tone"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let model = item
                    .get("model")
                    .or_else(|| item.get("default_model"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(default_model);
                out.push(WarRoomPanelist {
                    persona_id: None,
                    name: name.to_owned(),
                    color: color.to_owned(),
                    role: role.to_owned(),
                    model: model.to_owned(),
                });
            }
        }
    }
    out
}

async fn enqueue_queued_war_room_for_workspace(pool: &PgPool, workspace_id: Uuid) {
    type QueuedWarRoomRow = (
        Uuid,
        Uuid,
        String,
        String,
        String,
        String,
        Vec<Uuid>,
        Value,
        String,
    );
    let candidate: Option<QueuedWarRoomRow> = sqlx::query_as(
        "SELECT id, user_id, title, prompt, context_summary, requested_phase, \
                persona_ids, ephemeral_personas_json, default_model \
         FROM war_room_sessions \
         WHERE workspace_id = $1 AND status = 'queued' \
         ORDER BY updated_at ASC \
         LIMIT 1",
    )
    .bind(workspace_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some((
        session_id,
        user_id,
        title,
        prompt,
        context_summary,
        raw_phase,
        persona_ids,
        ephemeral_json,
        default_model,
    )) = candidate
    else {
        return;
    };

    let panelists = load_war_room_panelists(
        pool,
        workspace_id,
        &persona_ids,
        &ephemeral_json,
        default_model.trim(),
    )
    .await;

    let phase_norm = raw_phase.trim().to_ascii_lowercase();
    let (target_phase, pipeline_all) = match phase_norm.as_str() {
        "blind" => ("blind", false),
        "red_team" => ("red_team", false),
        "red_team_all" => ("red_team", true),
        "synthesize" => ("synthesize", false),
        _ if panelists.is_empty() => ("synthesize", false),
        _ => ("blind", true),
    };

    let next_status = match target_phase {
        "blind" => "blind_running",
        "red_team" => "red_team_running",
        _ => "synthesizing",
    };

    let claimed: Option<Uuid> = sqlx::query_scalar(
        "UPDATE war_room_sessions \
         SET status = $2, requested_phase = '', error_message = '', updated_at = now() \
         WHERE id = $1 AND status = 'queued' \
         RETURNING id",
    )
    .bind(session_id)
    .bind(next_status)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if claimed.is_none() {
        return;
    }

    match target_phase {
        "blind" => {
            if pipeline_all {
                let _ = sqlx::query("DELETE FROM war_room_entries WHERE session_id = $1")
                    .bind(session_id)
                    .execute(pool)
                    .await;
            } else {
                let _ = sqlx::query(
                    "DELETE FROM war_room_entries WHERE session_id = $1 AND phase = 'blind'",
                )
                .bind(session_id)
                .execute(pool)
                .await;
            }
            let batch_size = panelists.len();
            let mut enqueued_any = false;
            for p in panelists {
                let blind_prompt = format!(
                    "War Room Blind Position Paper for: {title}\n\
                     Panelist: {} ({})\n\n\
                     Question:\n{prompt}\n\nContext:\n{context_summary}\n\n\
                     Provide your independent position, key assumptions, and primary risks in Markdown.",
                    p.name, p.role
                );
                let meta = ControlPlaneJobMeta::WarRoomEntry {
                    session_id,
                    workspace_id,
                    user_id,
                    phase: "blind".to_owned(),
                    pipeline_all,
                    persona_id: p.persona_id,
                    persona_name: p.name,
                    persona_color: p.color,
                    persona_role: p.role,
                    target_entry_id: None,
                    target_persona: String::new(),
                    model_used: p.model.clone(),
                    batch_size,
                };
                if enqueue_control_plane_job_run(
                    pool,
                    workspace_id,
                    Some(user_id),
                    HARNESSES[0],
                    &p.model,
                    "Write an independent War Room blind position paper in Markdown. You have no tools.\n",
                    &blind_prompt,
                    &meta,
                )
                .await
                .is_some()
                {
                    enqueued_any = true;
                }
            }
            if !enqueued_any {
                let _ = sqlx::query(
                    "UPDATE war_room_sessions \
                     SET status = 'failed', error_message = 'failed to enqueue blind war room runs', updated_at = now() \
                     WHERE id = $1",
                )
                .bind(session_id)
                .execute(pool)
                .await;
            }
        }
        "red_team" => {
            let _ = sqlx::query(
                "DELETE FROM war_room_entries WHERE session_id = $1 AND phase = 'red_team'",
            )
            .bind(session_id)
            .execute(pool)
            .await;

            let blind_entries: Vec<(Uuid, String, String)> = sqlx::query_as(
                "SELECT id, persona_name, body_markdown FROM war_room_entries \
                 WHERE session_id = $1 AND phase = 'blind' ORDER BY created_at ASC",
            )
            .bind(session_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

            let active_panelists = if panelists.is_empty() {
                blind_entries
                    .iter()
                    .map(|(_, name, _)| WarRoomPanelist {
                        persona_id: None,
                        name: name.clone(),
                        color: "#6366f1".to_owned(),
                        role: String::new(),
                        model: default_model.trim().to_owned(),
                    })
                    .collect()
            } else {
                panelists
            };

            let batch_size = active_panelists.len();
            let mut enqueued_any = false;
            for (idx, p) in active_panelists.into_iter().enumerate() {
                let target = if blind_entries.is_empty() {
                    None
                } else {
                    Some(&blind_entries[(idx + 1) % blind_entries.len()])
                };
                let (target_id, target_name, target_body) = match target {
                    Some((tid, tname, tbody)) => (Some(*tid), tname.clone(), tbody.as_str()),
                    None => (None, String::new(), ""),
                };
                let rt_prompt = format!(
                    "War Room Red-Team Cross-Examination for: {title}\n\
                     Reviewer: {}\nTarget Position ({target_name}):\n{target_body}\n\n\
                     Question:\n{prompt}\n\n\
                     Stress-test the target position's assumptions, failure modes, and blind spots in Markdown.",
                    p.name
                );
                let meta = ControlPlaneJobMeta::WarRoomEntry {
                    session_id,
                    workspace_id,
                    user_id,
                    phase: "red_team".to_owned(),
                    pipeline_all,
                    persona_id: p.persona_id,
                    persona_name: p.name,
                    persona_color: p.color,
                    persona_role: p.role,
                    target_entry_id: target_id,
                    target_persona: target_name,
                    model_used: p.model.clone(),
                    batch_size,
                };
                if enqueue_control_plane_job_run(
                    pool,
                    workspace_id,
                    Some(user_id),
                    HARNESSES[0],
                    &p.model,
                    "Write an adversarial War Room red-team critique in Markdown. You have no tools.\n",
                    &rt_prompt,
                    &meta,
                )
                .await
                .is_some()
                {
                    enqueued_any = true;
                }
            }
            if !enqueued_any {
                let _ = sqlx::query(
                    "UPDATE war_room_sessions \
                     SET status = 'failed', error_message = 'failed to enqueue red-team war room runs', updated_at = now() \
                     WHERE id = $1",
                )
                .bind(session_id)
                .execute(pool)
                .await;
            }
        }
        _ => {
            let entries: Vec<(String, String, String)> = sqlx::query_as(
                "SELECT phase, persona_name, body_markdown FROM war_room_entries \
                 WHERE session_id = $1 ORDER BY created_at ASC",
            )
            .bind(session_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            let mut deliberation_notes = String::new();
            for (ephase, ename, ebody) in entries {
                deliberation_notes.push_str(&format!("\n### [{ephase}] {ename}\n{ebody}\n"));
            }

            let full_prompt = format!(
                "Synthesize a structured War Room decision recommendation for: {title}\n\n\
                 Question:\n{prompt}\n\nContext:\n{context_summary}\n\
                 Deliberation Entries:\n{deliberation_notes}\n\n\
                 Provide a clear executive summary and recommended bet."
            );
            let meta = ControlPlaneJobMeta::WarRoom {
                session_id,
                workspace_id,
                user_id,
            };
            let instructions = "Provide a clear, concise executive War Room synthesis in Markdown. You have no tools.\n";
            if enqueue_control_plane_job_run(
                pool,
                workspace_id,
                Some(user_id),
                HARNESSES[0],
                default_model.trim(),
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
    }
}

async fn enqueue_due_skill_mining_for_workspace(pool: &PgPool, workspace_id: Uuid) {
    let svc = SkillMiningStore::new(pool.clone());
    let _ = svc.recover_stuck_mining_jobs().await;
    let has_ws_job: bool = sqlx::query_scalar(
        "SELECT EXISTS ( \
            SELECT 1 FROM skill_mining_jobs \
            WHERE workspace_id = $1 AND status = 'queued' AND run_after <= now() \
         )",
    )
    .bind(workspace_id)
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if !has_ws_job {
        return;
    }

    let Ok(Some(job)) = svc.claim_next_mining_job().await else {
        return;
    };

    if job.source_kind != "manual" {
        match svc.count_pending_auto_mined(job.workspace_id).await {
            Ok(pending) if pending >= MAX_PENDING_AUTO_MINED => {
                let _ = svc
                    .finish_mining_job(
                        job.id,
                        job.chat_id,
                        "skipped",
                        "pending_cap_reached",
                        "",
                        None,
                    )
                    .await;
                return;
            }
            Ok(_) => {}
            Err(err) => {
                let _ = svc
                    .finish_mining_job(
                        job.id,
                        job.chat_id,
                        "failed",
                        "",
                        &format!("count pending proposals: {err}"),
                        None,
                    )
                    .await;
                return;
            }
        }
    }

    let active_skills = svc
        .list_active_skills(job.workspace_id, "", "")
        .await
        .unwrap_or_default();
    let rejected = svc
        .recent_rejected(job.workspace_id, 12)
        .await
        .unwrap_or_default();
    let (sys_prompt, user_prompt) =
        build_extraction_prompt(&job, &active_skills, &rejected, job.local_only);

    let harness = if job.local_only || job.harness == HARNESS_LOCAL {
        HARNESS_LOCAL
    } else if job.harness.trim().is_empty() {
        HARNESSES[0]
    } else {
        job.harness.trim()
    };
    let model = job.model.trim();
    let model_used = if model.is_empty() {
        harness.to_owned()
    } else {
        format!("{harness}:{model}")
    };

    let meta = ControlPlaneJobMeta::SkillMining {
        job_id: job.id,
        workspace_id: job.workspace_id,
        chat_id: job.chat_id,
        source_kind: job.source_kind.clone(),
        space_id: job.space_id,
        persona_id: job.persona_id,
        run_id: job.run_id,
        turn_id: job.turn_id,
        source_event_id: job.source_event_id.clone(),
        trigger_summary: job.payload.trigger_summary.clone(),
        model_used,
    };
    if enqueue_control_plane_job_run(
        pool,
        job.workspace_id,
        None,
        harness,
        model,
        &sys_prompt,
        &user_prompt,
        &meta,
    )
    .await
    .is_none()
    {
        let _ = svc
            .finish_mining_job(
                job.id,
                job.chat_id,
                "failed",
                "",
                "failed to enqueue skill mining run",
                None,
            )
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
    let Ok(Some(due)) =
        qcs::next_chat_suggestions_due(pool, Some(workspace_id), Some(quiet), retry_before).await
    else {
        return;
    };
    let Ok(Some(claimed_at)) = qcs::claim_chat_suggestions(
        pool,
        due.workspace_id,
        due.created_by,
        due.space_id,
        retry_before,
    )
    .await
    else {
        return;
    };

    let Ok(Some(prompt)) = chat_suggestion_request(pool, &due).await else {
        return;
    };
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
        space_id: due.space_id,
        attempted_at: claimed_at,
    };
    let _ = enqueue_control_plane_job_run(
        pool,
        due.workspace_id,
        Some(due.created_by),
        harness,
        model,
        CHAT_SUGGESTION_INSTRUCTIONS,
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
                ControlPlaneJobMeta::WispDraft => {
                    let reply = if state == "completed" {
                        outcome.as_deref()
                    } else {
                        None
                    };
                    if let Err(err) =
                        vesper_runner::runs::wisp_drafts::settle(pool, run_id, reply).await
                    {
                        tracing::warn!(%err, %run_id, "settling Wisp draft");
                        continue;
                    }
                }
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
                    space_id,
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
                            space_id,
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
                ControlPlaneJobMeta::WarRoomEntry {
                    session_id,
                    workspace_id,
                    user_id,
                    phase,
                    pipeline_all,
                    persona_id,
                    persona_name,
                    persona_color,
                    persona_role,
                    target_entry_id,
                    target_persona,
                    model_used,
                    batch_size,
                } => {
                    if state == "completed" {
                        let body = outcome.unwrap_or_default();
                        let summary: String = body
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(200)
                            .collect();
                        let _ = sqlx::query(
                            "INSERT INTO war_room_entries ( \
                                session_id, workspace_id, persona_id, persona_name, persona_color, \
                                persona_role, phase, target_entry_id, target_persona, stance, \
                                confidence_pct, summary, body_markdown, model_used \
                             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'analysis', 75, $10, $11, $12)",
                        )
                        .bind(session_id)
                        .bind(workspace_id)
                        .bind(persona_id)
                        .bind(&persona_name)
                        .bind(&persona_color)
                        .bind(&persona_role)
                        .bind(&phase)
                        .bind(target_entry_id)
                        .bind(&target_persona)
                        .bind(&summary)
                        .bind(&body)
                        .bind(&model_used)
                        .execute(pool)
                        .await;

                        let recorded: i64 = sqlx::query_scalar(
                            "SELECT count(*) FROM war_room_entries WHERE session_id = $1 AND phase = $2",
                        )
                        .bind(session_id)
                        .bind(&phase)
                        .fetch_one(pool)
                        .await
                        .unwrap_or(0);
                        let expected = i64::try_from(batch_size.max(1)).unwrap_or(1);
                        if recorded >= expected {
                            if pipeline_all {
                                let next_phase = if phase == "blind" {
                                    "red_team_all"
                                } else {
                                    "synthesize"
                                };
                                let _ = sqlx::query(
                                    "UPDATE war_room_sessions \
                                     SET status = 'queued', requested_phase = $4, updated_at = now() \
                                     WHERE id = $1 AND workspace_id = $2 AND user_id = $3 \
                                       AND status IN ('blind_running', 'red_team_running')",
                                )
                                .bind(session_id)
                                .bind(workspace_id)
                                .bind(user_id)
                                .bind(next_phase)
                                .execute(pool)
                                .await;
                            } else {
                                let _ = sqlx::query(
                                    "UPDATE war_room_sessions \
                                     SET status = 'draft', requested_phase = '', updated_at = now() \
                                     WHERE id = $1 AND workspace_id = $2 AND user_id = $3 \
                                       AND status IN ('blind_running', 'red_team_running')",
                                )
                                .bind(session_id)
                                .bind(workspace_id)
                                .bind(user_id)
                                .execute(pool)
                                .await;
                            }
                        }
                    } else {
                        let err_msg =
                            outcome.unwrap_or_else(|| format!("War Room {phase} phase failed"));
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
                ControlPlaneJobMeta::ToolExplanation {
                    approval_id,
                    workspace_id: _,
                    model_used,
                } => {
                    crate::approval_explainer::settle_tool_explanation(
                        pool,
                        approval_id,
                        &model_used,
                        &state,
                        outcome.as_deref(),
                    )
                    .await;
                }
                ControlPlaneJobMeta::SkillMining {
                    job_id,
                    workspace_id,
                    chat_id,
                    source_kind,
                    space_id,
                    persona_id,
                    run_id: source_run_id,
                    turn_id: source_turn_id,
                    source_event_id,
                    trigger_summary,
                    model_used,
                } => {
                    let svc = SkillMiningStore::new(pool.clone());
                    if state != "completed" {
                        let err_msg =
                            outcome.unwrap_or_else(|| format!("skill mining run {state}"));
                        let _ = svc
                            .finish_mining_job(job_id, chat_id, "failed", "", &err_msg, None)
                            .await;
                    } else if let Some(raw_txt) = outcome.as_deref() {
                        match parse_extraction_response(raw_txt) {
                            Ok(extracted) if extracted.action == "skip" => {
                                let _ = svc
                                    .finish_mining_job(
                                        job_id,
                                        chat_id,
                                        "skipped",
                                        &extracted.skip_reason,
                                        "",
                                        None,
                                    )
                                    .await;
                            }
                            Ok(extracted) => {
                                let (scope, target_id) = match extracted.scope.as_str() {
                                    "space" => match space_id {
                                        Some(sid) if !sid.is_nil() => {
                                            ("space".to_owned(), sid.to_string())
                                        }
                                        _ => ("workspace".to_owned(), String::new()),
                                    },
                                    "persona" => match persona_id {
                                        Some(pid) if !pid.is_nil() => {
                                            ("persona".to_owned(), pid.to_string())
                                        }
                                        _ => ("workspace".to_owned(), String::new()),
                                    },
                                    _ => ("workspace".to_owned(), String::new()),
                                };
                                let fp = fingerprint_of(&scope, &target_id, &extracted.name);
                                let rejected_before = if source_kind != "manual" {
                                    svc.has_rejected_fingerprint(workspace_id, &fp)
                                        .await
                                        .unwrap_or(false)
                                } else {
                                    false
                                };
                                if rejected_before {
                                    let _ = svc
                                        .finish_mining_job(
                                            job_id,
                                            chat_id,
                                            "skipped",
                                            "previously_rejected",
                                            "",
                                            None,
                                        )
                                        .await;
                                } else {
                                    let active_count = svc
                                        .list_active_skills(workspace_id, "", "")
                                        .await
                                        .map(|v| v.len())
                                        .unwrap_or(0);
                                    let evidence = if extracted.evidence_summary.is_empty() {
                                        trigger_summary
                                    } else {
                                        extracted.evidence_summary
                                    };
                                    match svc
                                        .propose(ProposeRequest {
                                            workspace_id,
                                            chat_id,
                                            kind: "auto_mined".into(),
                                            scope,
                                            target_id,
                                            name: extracted.name,
                                            description: extracted.description,
                                            body: extracted.body,
                                            rationale: extracted.rationale,
                                            replaces_skill: extracted.replaces_skill,
                                            resolved_skill_count: active_count,
                                            source_kind,
                                            source_run_id,
                                            source_turn_id,
                                            source_event_id,
                                            evidence_summary: evidence,
                                            fingerprint: fp,
                                            model_used,
                                        })
                                        .await
                                    {
                                        Ok(prop) => {
                                            let _ = svc
                                                .finish_mining_job(
                                                    job_id,
                                                    chat_id,
                                                    "proposed",
                                                    "",
                                                    "",
                                                    Some(prop.id),
                                                )
                                                .await;
                                        }
                                        Err(err) => {
                                            let _ = svc
                                                .finish_mining_job(
                                                    job_id,
                                                    chat_id,
                                                    "failed",
                                                    "",
                                                    &err.to_string(),
                                                    None,
                                                )
                                                .await;
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                let _ = svc
                                    .finish_mining_job(
                                        job_id,
                                        chat_id,
                                        "failed",
                                        "",
                                        &err.to_string(),
                                        None,
                                    )
                                    .await;
                            }
                        }
                    } else {
                        let _ = svc
                            .finish_mining_job(
                                job_id,
                                chat_id,
                                "failed",
                                "",
                                "empty skill mining output",
                                None,
                            )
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

async fn promote_queued_runs_via_scheduler(
    pool: &PgPool,
    workspace_id: Uuid,
    connected: &[ConnectedNodeSnapshot],
    excluded_run_ids: &[Uuid],
    leases: &NodeLeaseCoordinator,
    cancel: &CancellationToken,
) {
    // Every chat message queues its run again, so a page that stopped at the
    // oldest queued runs let 16 that no node can take (a host chat whose
    // machine is away, a harness nothing connected runs) hold back every
    // newer chat. Runs already looked at are skipped by the next page, as
    // `claim_turn_for_eligible_node` does for turns.
    let mut seen: Vec<Uuid> = excluded_run_ids.to_vec();
    for _ in 0..PROMOTE_MAX_PAGES {
        // The chat is read with the run: `excluded_run_ids` was built at the
        // start of the tick, before a chat message committed later in it may
        // have queued this run, so a leased chat's run must be caught here too.
        let candidates: Vec<(Uuid, String, Value, Option<Uuid>)> = sqlx::query_as(
            "SELECT r.id, r.harness, r.resolved_spec, \
                    (SELECT c.id FROM chat_sessions c WHERE c.current_run_id = r.id LIMIT 1) \
             FROM runs r \
             WHERE r.workspace_id = $1 \
               AND r.state = 'queued' \
               AND r.mode = 'managed' \
               AND NOT (r.id = ANY($2)) \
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
             LIMIT $3",
        )
        .bind(workspace_id)
        .bind(&seen)
        .bind(PROMOTE_PAGE_SIZE)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        let last_page = candidates.len() < PROMOTE_PAGE_SIZE as usize;
        seen.extend(candidates.iter().map(|(run_id, ..)| *run_id));
        promote_queued_candidates(pool, workspace_id, connected, candidates, leases, cancel).await;
        if last_page || cancel.is_cancelled() {
            return;
        }
    }
}

/// Queued runs one promotion page reads, and the pages one pass may read.
const PROMOTE_PAGE_SIZE: i64 = 16;
const PROMOTE_MAX_PAGES: usize = 8;

async fn promote_queued_candidates(
    pool: &PgPool,
    workspace_id: Uuid,
    connected: &[ConnectedNodeSnapshot],
    candidates: Vec<(Uuid, String, Value, Option<Uuid>)>,
    leases: &NodeLeaseCoordinator,
    cancel: &CancellationToken,
) {
    for (run_id, harness, resolved_spec, chat_id) in candidates {
        if cancel.is_cancelled() {
            return;
        }
        if let Some(chat_id) = chat_id
            && leases
                .pinned_node_for_chat(workspace_id, &chat_id.to_string())
                .is_some()
        {
            continue;
        }
        let allowed_for_harness: Vec<String> = connected
            .iter()
            .filter(|s| s.workspace_id == workspace_id && s.supports_backend(&harness))
            .map(|s| s.node_id.clone())
            .collect();
        if allowed_for_harness.is_empty() {
            continue;
        }

        let mut reqs = NodeScheduleRequirements::new()
            .with_allowed_node_ids(allowed_for_harness)
            .merged_with_resolved_spec(&resolved_spec);
        if harness.trim() == HARNESS_LOCAL
            && reqs.required_capabilities.is_empty()
            && let Some(cap) = resolved_spec
                .get("inference_capability")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            reqs.required_capabilities.push(cap.to_owned());
        }

        let Ok(Some(decision)) = peek_runner_node_for_turn(pool, run_id, &reqs).await else {
            continue;
        };

        let promoted = promote_queued_run_for_dispatch(pool, run_id)
            .await
            .unwrap_or(false);
        if !promoted {
            continue;
        }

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
            &json!({"state": "running", "mode": "managed", "node_id": decision.node.id}),
        )
        .await;
    }
}

async fn renew_leased_turn_claims(pool: &PgPool, leases: &NodeLeaseCoordinator) {
    let now = Utc::now();
    let expires_at = now + chrono::Duration::seconds(NODE_TURN_CLAIM_TTL_SECS);
    // Only a turn that is still `running` is renewed, and only for the node
    // that holds its lease, within that node's workspace. A turn that went
    // back to `pending` (or was ended) is never resurrected: the node's lease
    // is stale then and `deliver_stops_to_leased_turns` tells it to stop.
    // `leased_node_id IS NULL` covers a lease handed out but not yet accepted.
    //
    // A healthy claim is only renewed once past half its TTL. Every write to
    // `run_turns` notifies `run.updated`, which wakes this dispatcher, so
    // renewing on every tick kept it spinning while any node held a turn.
    for snap in leases.all_connected_nodes() {
        let uuids: Vec<Uuid> = leases
            .node_leased_turn_ids(&snap.node_id)
            .iter()
            .filter_map(|raw| Uuid::parse_str(raw.trim()).ok())
            .collect();
        if uuids.is_empty() {
            continue;
        }
        log_db_err(
            "renew leased turn claims",
            sqlx::query(
                "UPDATE run_turns t \
                 SET process_started_at = coalesce(t.process_started_at, now()), \
                     execution_token = coalesce(t.execution_token, uuid_v7()), \
                     execution_expires_at = $2 \
                 FROM runs r \
                 WHERE r.id = t.run_id \
                   AND t.id = ANY($1::uuid[]) \
                   AND r.workspace_id = $5 \
                   AND t.status = 'running' \
                   AND (t.leased_node_id = $4 OR t.leased_node_id IS NULL) \
                   AND (t.execution_token IS NULL \
                        OR t.process_started_at IS NULL \
                        OR t.execution_expires_at IS NULL \
                        OR t.execution_expires_at < $3)",
            )
            .bind(&uuids)
            .bind(expires_at)
            .bind(renew_before(now))
            .bind(&snap.node_id)
            .bind(snap.workspace_id)
            .execute(pool)
            .await,
        );
    }
}

/// How long to wait before re-sending a stop for the same turn.
const STOP_RESEND_INTERVAL: Duration = Duration::from_secs(10);

fn stop_throttle()
-> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static T: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    > = std::sync::OnceLock::new();
    T.get_or_init(Default::default)
}

/// The run states in which a leased turn must not keep running on its node:
/// `paused` is what a chat stop (and a run pause) leaves, the rest are ended.
const STOPPED_RUN_STATES: [&str; 4] = ["paused", "cancelled", "failed", "completed"];

/// Sends `CancelTurn` to the node holding the lease of every turn the user (or
/// anything else) has stopped: its run is paused or ended, the run is gone, or
/// the turn is no longer `running` in the database. The database is the
/// signal, so a stop issued on any control-plane process reaches the node.
async fn deliver_stops_to_leased_turns(pool: &PgPool, leases: &NodeLeaseCoordinator) {
    let leased: Vec<Uuid> = leases
        .leased_turn_ids()
        .iter()
        .filter_map(|raw| Uuid::parse_str(raw.trim()).ok())
        .collect();
    if leased.is_empty() {
        return;
    }
    let states: Vec<String> = STOPPED_RUN_STATES.iter().map(|s| (*s).to_owned()).collect();
    let stopped: Vec<(Uuid, Option<String>)> = match sqlx::query_as(
        "SELECT u.id, r.state \
         FROM unnest($1::uuid[]) AS u(id) \
         LEFT JOIN run_turns t ON t.id = u.id \
         LEFT JOIN runs r ON r.id = t.run_id \
         WHERE t.id IS NULL OR r.id IS NULL OR t.status <> 'running' OR r.state = ANY($2)",
    )
    .bind(&leased)
    .bind(&states)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, "node dispatch: stopped-turn scan failed");
            return;
        }
    };
    let now = std::time::Instant::now();
    for (turn_id, state) in stopped {
        let key = turn_id.to_string();
        {
            let mut seen = stop_throttle()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            seen.retain(|_, at| now.duration_since(*at) < STOP_RESEND_INTERVAL * 6);
            if seen
                .get(&key)
                .is_some_and(|at| now.duration_since(*at) < STOP_RESEND_INTERVAL)
            {
                continue;
            }
            seen.insert(key.clone(), now);
        }
        let reason = format!("run_{}", state.as_deref().unwrap_or("gone"));
        match leases.cancel_turn(&key, Some(reason)).await {
            Ok(()) | Err(NodeLeaseError::UnknownTurn(_)) => {}
            Err(err) => tracing::warn!(%turn_id, %err, "failed to deliver stop to node"),
        }
    }
}

/// Forwards pending mid-turn chat steers of leased runs to the node running
/// them. A steer the node can't be reached for goes back to `pending`.
async fn deliver_steers_to_leased_turns(pool: &PgPool, leases: &NodeLeaseCoordinator) {
    let leased: Vec<Uuid> = leases
        .leased_turn_ids()
        .iter()
        .filter_map(|raw| Uuid::parse_str(raw.trim()).ok())
        .collect();
    if leased.is_empty() {
        return;
    }
    let targets: Vec<(Uuid, Uuid)> = match sqlx::query_as(
        "SELECT DISTINCT ON (t.run_id) t.id, t.run_id \
         FROM run_turns t \
         JOIN runs r ON r.id = t.run_id AND r.state = 'running' \
         WHERE t.id = ANY($1::uuid[]) AND t.status = 'running' \
           AND EXISTS (SELECT 1 FROM chat_steers cs WHERE cs.run_id = t.run_id AND cs.state = 'pending') \
         ORDER BY t.run_id, t.seq DESC",
    )
    .bind(&leased)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, "node dispatch: pending steer scan failed");
            return;
        }
    };
    for (turn_id, run_id) in targets {
        loop {
            let steer = match qc::claim_next_chat_steer(pool, run_id).await {
                Ok(Some(steer)) => steer,
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(%run_id, %err, "node dispatch: steer claim failed");
                    break;
                }
            };
            let body = vesper_runner::runs::chat_steer::format_steer_delivery(&steer);
            if let Err(err) = leases.steer_turn(&turn_id.to_string(), body).await {
                tracing::warn!(%turn_id, %err, "failed to deliver steer to node; keeping it pending");
                log_db_err(
                    "re-pend chat steer",
                    qc::mark_chat_steer_state(pool, steer.id, "pending").await,
                );
                break;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_turns_via_scheduler(
    pool: &PgPool,
    compiler: &TurnCompiler,
    leases: &NodeLeaseCoordinator,
    connected_ids: &[String],
    excluded_run_ids: &[Uuid],
    pinned_chat_ids: &[Uuid],
    cancel: &CancellationToken,
    backoff: &mut CompileBackoff,
) {
    let mut local_exclusions = excluded_run_ids.to_vec();
    local_exclusions.extend(backoff.excluded_run_ids(std::time::Instant::now()));
    // Runs whose turn a node already holds are busy; never re-claim them.
    local_exclusions.extend(
        leases
            .leased_run_ids()
            .iter()
            .filter_map(|raw| Uuid::parse_str(raw.trim()).ok()),
    );

    // Nodes that refused a turn this tick (draining, on battery,
    // disconnected): later claims go to other nodes instead of ending the tick.
    let mut skipped_nodes: HashSet<String> = HashSet::new();
    // Nodes that refused a turn for lack of a slot. They stay connected
    // owners: their warm runs wait for them, only new runs go elsewhere.
    let mut full_nodes: HashSet<String> = HashSet::new();

    while !cancel.is_cancelled() {
        let exec_token = Uuid::now_v7();
        let exec_expires_at = Utc::now() + chrono::Duration::seconds(NODE_TURN_CLAIM_TTL_SECS);
        let reqs = NodeScheduleRequirements::new()
            .with_allowed_node_ids(
                connected_ids
                    .iter()
                    .filter(|id| !skipped_nodes.contains(*id))
                    .cloned(),
            )
            .with_excluded_run_ids(local_exclusions.iter().copied())
            .with_excluded_chat_ids(pinned_chat_ids.iter().copied())
            .with_full_node_ids(full_nodes.iter().cloned());

        // The claim stamps the turn's queue wait as it starts; what follows
        // (the claim itself, compiling, sending) is the turn's dispatch time.
        let dispatch_started = std::time::Instant::now();
        let claimed = match claim_turn_for_eligible_node(
            pool,
            &reqs,
            Some(exec_token),
            Some(exec_expires_at),
        )
        .await
        {
            Ok(Some(c)) => c,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(%err, "node dispatch: claiming a pending turn failed");
                return;
            }
        };

        let node_id = claimed.decision.node.id.clone();
        let Some(live) = leases.connected_node(&node_id) else {
            rollback_unassigned_claim(pool, &claimed, &node_id).await;
            skipped_nodes.insert(node_id);
            continue;
        };

        let run = match qruns::get_run(pool, claimed.turn.run_id, claimed.workspace_id).await {
            Ok(Some(r)) => r,
            other => {
                if let Err(err) = other {
                    tracing::warn!(%err, run_id = %claimed.turn.run_id, "node dispatch: loading run failed");
                }
                rollback_unassigned_claim(pool, &claimed, &node_id).await;
                local_exclusions.push(claimed.turn.run_id);
                continue;
            }
        };

        // A Gemini image step is an API call: the control plane draws it, so
        // the node's slot goes back and nothing is sent to it.
        if vesper_runner::engine::workflow_images::is_gemini_image_step(&run) {
            log_db_err(
                "release node turn slot",
                release_node_turn_slot(pool, &node_id).await,
            );
            local_exclusions.push(run.id);
            match compiler.workflow_gemini() {
                Some(gemini) => spawn_workflow_gemini_step(
                    pool,
                    Arc::clone(gemini),
                    run,
                    claimed.turn.clone(),
                    cancel,
                ),
                None => {
                    fail_non_retryable_turn(
                        pool,
                        &run,
                        claimed.turn.id,
                        "Gemini API isn't configured on this runner.",
                    )
                    .await;
                }
            }
            continue;
        }

        // The scheduler already applied this predicate to the node's stored
        // backends. A live session advertising fewer (it reconnected with a
        // narrower set) skips the run for this tick without forgetting which
        // node holds it. When the stored row can't run the harness either,
        // the scheduler relaxed the requirement because no node can, and the
        // turn goes ahead so the missing CLI fails it with its own error.
        if !live.supports_backend(&run.harness)
            && vesper_realtime::node_lease::backends_support_harness(
                &claimed.decision.node.backends,
                &run.harness,
            )
        {
            rollback_unassigned_claim(pool, &claimed, &node_id).await;
            local_exclusions.push(run.id);
            continue;
        }

        let mut compile_in = CompileTurnInput::from_run_and_turn(&run, &claimed.turn, None);
        // Only suppress checkpoint hydration on warm sticky follow-up turns
        // (`seq > 1`), where this node already holds the run's live checkout
        // on disk. On turn 1 of a fresh run (even after
        // `promote_queued_runs_via_scheduler` pre-assigned `assigned_node_id`)
        // or on cold failover to another node (`!warm_affinity`), let
        // `TurnCompiler` hydrate whenever a saved checkpoint ref exists.
        let warm_same_node = claimed.decision.warm_affinity && claimed.turn.seq > 1;
        compile_in.hydrate_from_checkpoint_override = warm_same_node.then_some(false);
        compile_in.node_changed = claimed.decision.failover_from_node_id.is_some();

        let (compiled, versions) = match compiler
            .compile_for_dispatch(compile_in, &run, &claimed.turn)
            .await
        {
            Ok(spec) => {
                backoff.clear(run.id);
                spec
            }
            Err(AppError::Conflict { message, .. }) => {
                backoff.clear(run.id);
                fail_non_retryable_turn(pool, &run, claimed.turn.id, &message).await;
                log_db_err(
                    "release node turn slot",
                    release_node_turn_slot(pool, &node_id).await,
                );
                continue;
            }
            Err(err) => {
                let (attempts, retry_in) =
                    backoff.record_failure(run.id, std::time::Instant::now());
                tracing::warn!(
                    node_id = %node_id,
                    run_id = %run.id,
                    turn_id = %claimed.turn.id,
                    %err,
                    attempts,
                    retry_in_secs = retry_in.as_secs(),
                    "failed to compile turn for runner node; requeuing"
                );
                rollback_unassigned_claim(pool, &claimed, &node_id).await;
                local_exclusions.push(run.id);
                continue;
            }
        };

        let guard = match goal_dispatch_guard(pool, &claimed.turn, &run.resolved_spec).await {
            Ok(guard) => guard,
            Err(sqlx::Error::RowNotFound) => {
                fail_non_retryable_turn(pool, &run, claimed.turn.id, "Wisp permission expired.")
                    .await;
                log_db_err(
                    "release node turn slot",
                    release_node_turn_slot(pool, &node_id).await,
                );
                continue;
            }
            Err(err) => {
                tracing::warn!(%err, "Could not check goal permission");
                rollback_unassigned_claim(pool, &claimed, &node_id).await;
                local_exclusions.push(run.id);
                continue;
            }
        };
        let assigned = leases
            .assign_turn(&node_id, compiled, leases.lease_ttl_secs())
            .await;
        drop(guard);
        if let Err(err) = assigned {
            match err {
                NodeLeaseError::TurnAlreadyAssigned(_) => {
                    // The node is already running this turn: keep the claim and
                    // give back the slot this claim reserved.
                    tracing::debug!(
                        node_id = %node_id,
                        run_id = %run.id,
                        turn_id = %claimed.turn.id,
                        "turn already leased to runner node; skipping"
                    );
                    log_db_err(
                        "release node turn slot",
                        release_node_turn_slot(pool, &node_id).await,
                    );
                    local_exclusions.push(run.id);
                    continue;
                }
                NodeLeaseError::NoCapacity(_) => {
                    tracing::debug!(
                        node_id = %node_id,
                        run_id = %run.id,
                        turn_id = %claimed.turn.id,
                        "runner node is full; requeuing until it frees a slot"
                    );
                    rollback_unassigned_claim(pool, &claimed, &node_id).await;
                    full_nodes.insert(node_id.clone());
                    continue;
                }
                NodeLeaseError::NodeNotConnected(_)
                | NodeLeaseError::ChannelClosed(_)
                | NodeLeaseError::NodeDraining(_)
                | NodeLeaseError::NodeOnBattery(_) => {
                    tracing::warn!(
                        node_id = %node_id,
                        run_id = %run.id,
                        turn_id = %claimed.turn.id,
                        %err,
                        "failed to assign compiled turn to runner node; requeuing"
                    );
                    rollback_unassigned_claim(pool, &claimed, &node_id).await;
                    skipped_nodes.insert(node_id.clone());
                    continue;
                }
                _ => {
                    tracing::warn!(
                        node_id = %node_id,
                        run_id = %run.id,
                        turn_id = %claimed.turn.id,
                        %err,
                        "failed to assign compiled turn to runner node; requeuing"
                    );
                    rollback_unassigned_claim(pool, &claimed, &node_id).await;
                    local_exclusions.push(run.id);
                    continue;
                }
            }
        }
        leases.record_dispatch_ms(
            &claimed.turn.id.to_string(),
            i64::try_from(dispatch_started.elapsed().as_millis()).unwrap_or(i64::MAX),
        );
        record_context_reads(pool, &claimed.turn, run.agent_id, versions).await;
    }
}

/// Only goal turns require a final authorization check. Drop the read-only
/// transaction immediately after sending the assignment.
async fn goal_dispatch_guard(
    pool: &PgPool,
    turn: &RunTurn,
    spec: &serde_json::Value,
) -> Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>, sqlx::Error> {
    use vesper_runner::runs::goals::{TRIGGER_GOAL_VERIFIER, TRIGGER_GOAL_WORKER};
    if spec["control_plane_job"]["kind"] == "wisp_draft" {
        let mut tx = pool.begin().await?;
        vesper_runner::runs::wisp_drafts::guard(&mut tx, turn.run_id).await?;
        return Ok(Some(tx));
    }
    if !matches!(
        turn.trigger.as_str(),
        TRIGGER_GOAL_WORKER | TRIGGER_GOAL_VERIFIER
    ) {
        return Ok(None);
    }
    let mut tx = pool.begin().await?;
    if !vesper_runner::store::goal_wakes::turn_permitted(&mut tx, turn.id).await? {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(Some(tx))
}

/// Requeues a claimed turn that never reached `leases.assign_turn` and
/// releases its reserved node slot. The claim never moved
/// `runs.assigned_node_id`, so there is nothing to restore.
async fn rollback_unassigned_claim(
    pool: &PgPool,
    claimed: &vesper_runner::store::node_scheduler::ClaimedNodeTurn,
    node_id: &str,
) {
    requeue_claimed_turn(pool, claimed.turn.id).await;
    log_db_err(
        "release node turn slot",
        release_node_turn_slot(pool, node_id).await,
    );
}

/// Draws a Gemini workflow image step in the background and settles its turn.
/// The claim is renewed while the API call runs, so the expiry sweep doesn't
/// hand the turn to a node.
fn spawn_workflow_gemini_step(
    pool: &PgPool,
    gemini: Arc<vesper_runner::engine::workflow_images::WorkflowGemini>,
    run: vesper_runner::store::models::Run,
    turn: vesper_runner::store::models::RunTurn,
    cancel: &CancellationToken,
) {
    let (pool, cancel) = (pool.clone(), cancel.clone());
    tokio::spawn(async move {
        let renew = async {
            loop {
                tokio::time::sleep(Duration::from_secs(NODE_TURN_CLAIM_TTL_SECS as u64 / 3)).await;
                log_db_err(
                    "renew gemini workflow claim",
                    sqlx::query(
                        "UPDATE run_turns SET execution_expires_at = $2 \
                         WHERE id = $1 AND status = 'running'",
                    )
                    .bind(turn.id)
                    .bind(Utc::now() + chrono::Duration::seconds(NODE_TURN_CLAIM_TTL_SECS))
                    .execute(&pool)
                    .await,
                );
            }
        };
        tokio::select! {
            () = gemini.run(&cancel, &run, &turn) => {}
            () = renew => {}
        }
    });
}

async fn fail_non_retryable_turn(
    pool: &PgPool,
    run: &vesper_runner::store::models::Run,
    turn_id: Uuid,
    reason: &str,
) {
    let _ = qr::finish_turn(pool, turn_id, Some(1), None, &json!({})).await;
    if let Ok(Some(chat)) = qruns::chat_session_of_run(pool, run.id).await {
        let _ = sqlx::query(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id, run_turn_id) \
             SELECT $1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), \
                    'system', $2, $3, $4",
        )
        .bind(chat.id)
        .bind(reason)
        .bind(run.id)
        .bind(turn_id)
        .execute(pool)
        .await;
        let _ = qruns::set_run_state(pool, run.id, "waiting", Some("human_reply"), None).await;
        let _ = qc::set_chat_run_state(pool, chat.id, Some(run.id), "failed").await;
        if let Some(parent_id) = chat.parent_chat_id {
            let _ = qc::bump_chat_revision(pool, parent_id).await;
        }
    } else {
        let _ = qruns::set_run_state(pool, run.id, "failed", None, Some(reason)).await;
    }
}

async fn requeue_claimed_turn(pool: &PgPool, turn_id: Uuid) {
    log_db_err(
        "requeue claimed turn",
        vesper_runner::store::node_scheduler::requeue_claimed_turn(pool, turn_id).await,
    );
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use super::*;

    /// The lease columns come from `00271_node_turn_leases.sql`; tolerate a
    /// database built before that migration reaches this branch.
    async fn ensure_node_lease_columns(pool: &PgPool) {
        for col in ["leased_node_id", "node_lease_id"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE run_turns ADD COLUMN IF NOT EXISTS {col} text"
            )))
            .execute(pool)
            .await
            .expect("add node lease column");
        }
    }

    #[test]
    fn pr_gate_policy_controls_respect_policy_clean_worktree_and_disabled_gates() {
        let fast = json!({
            "policy": {
                "clean_worktree": false,
                "build": false,
                "lint": false,
                "tests": false,
                "codegen_sync": false
            }
        });
        let (clean, disabled) = extract_pr_gate_policy_controls("run", &fast);
        assert!(!clean);
        assert_eq!(disabled, vec!["build", "lint", "tests", "codegen"]);

        let infer = json!({});
        let (infer_clean, infer_disabled) = extract_pr_gate_policy_controls("infer", &infer);
        assert!(!infer_clean);
        assert!(infer_disabled.is_empty());
    }

    #[test]
    fn push_staging_waits_only_while_its_turn_is_live_elsewhere() {
        // (holds_parent_turn, holds_run, parent_settled, run_busy) -> stage?
        let cases = [
            // The node holds the asking turn: stage from its live env.
            ((true, true, false, true), true),
            // The asking turn is still live but not leased here: wait.
            ((false, false, false, true), false),
            ((false, true, false, true), false),
            // The turn ended and the run is idle: the run's node stages it.
            ((false, false, true, false), true),
            // The turn ended and a later turn of the run is running: only
            // the node holding that turn may stage it.
            ((false, true, true, true), true),
            ((false, false, true, true), false),
        ];
        for ((parent, run, settled, busy), want) in cases {
            assert_eq!(
                may_stage_push(parent, run, settled, busy),
                want,
                "holds_parent_turn={parent} holds_run={run} parent_settled={settled} run_busy={busy}"
            );
        }
    }

    #[test]
    fn compile_backoff_doubles_caps_and_clears() {
        let mut b = CompileBackoff::default();
        let run = Uuid::now_v7();
        let t0 = std::time::Instant::now();
        let delays: Vec<u64> = (0..12)
            .map(|_| b.record_failure(run, t0).1.as_secs())
            .collect();
        assert_eq!(delays[..4], [1, 2, 4, 8]);
        assert_eq!(delays[8..], [256, 300, 300, 300]);
        assert_eq!(b.record_failure(run, t0).0, 13);
        b.clear(run);
        assert_eq!(b.record_failure(run, t0), (1, Duration::from_secs(1)));
    }

    #[test]
    fn compile_backoff_excludes_a_run_until_its_deadline() {
        let mut b = CompileBackoff::default();
        let (a, other) = (Uuid::now_v7(), Uuid::now_v7());
        let t0 = std::time::Instant::now();
        b.record_failure(a, t0);
        b.record_failure(a, t0); // 2s
        assert_eq!(
            b.excluded_run_ids(t0 + Duration::from_millis(1999)),
            vec![a]
        );
        assert!(b.excluded_run_ids(t0 + Duration::from_secs(2)).is_empty());
        assert!(!b.excluded_run_ids(t0).contains(&other));
    }

    #[test]
    fn compile_backoff_prunes_long_expired_entries() {
        let mut b = CompileBackoff::default();
        let t0 = std::time::Instant::now();
        b.record_failure(Uuid::now_v7(), t0);
        assert!(
            b.excluded_run_ids(t0 + COMPILE_BACKOFF_PRUNE_AFTER)
                .is_empty()
        );
        assert_eq!(b.entries.len(), 1, "kept until well past its deadline");
        let later = t0 + Duration::from_secs(1) + COMPILE_BACKOFF_PRUNE_AFTER;
        assert!(b.excluded_run_ids(later).is_empty());
        assert!(b.entries.is_empty());
    }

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
            workflow_image_media: None,
            node_jobs_slot: Arc::new(StdRwLock::new(None)),
            pool_for_jobs: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
                .expect("lazy pool"),
            secret_box_for_jobs: None,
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
            workflow_image_media: None,
            node_jobs_slot: Arc::new(StdRwLock::new(None)),
            pool_for_jobs: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
                .expect("lazy pool"),
            secret_box_for_jobs: None,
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
            workflow_image_media: None,
            node_jobs_slot: Arc::new(StdRwLock::new(None)),
            pool_for_jobs: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
                .expect("lazy pool"),
            secret_box_for_jobs: None,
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

    #[test]
    fn chat_image_worker_wakes_on_run_and_chat_changes_only() {
        for (channel, payload, want) in [
            (
                "vesper_changes",
                r#"{"type":"run.updated","ids":["1"]}"#,
                true,
            ),
            (
                "vesper_changes",
                r#"{"type":"chat.updated","ids":["1"]}"#,
                true,
            ),
            (
                "vesper_changes",
                r#"{"type":"mail.updated","ids":["1"]}"#,
                false,
            ),
            ("vesper_changes", "not json", false),
            ("vesper_work", "turn", false),
        ] {
            assert_eq!(
                should_wake_chat_image_worker(channel, payload),
                want,
                "{channel} {payload}"
            );
        }
    }

    #[test]
    fn approval_explainer_wakes_only_on_queued_explanations() {
        for (channel, payload, want) in [
            ("vesper_work", "approval_explanation", true),
            // Its own claims and results send this; waking on it looped.
            (
                "vesper_changes",
                r#"{"type":"approval.updated","ids":[]}"#,
                false,
            ),
            ("vesper_changes", "approval_explanation", false),
            ("vesper_work", "turn", false),
        ] {
            assert_eq!(
                should_wake_approval_explainer(channel, payload),
                want,
                "{channel} {payload}"
            );
        }
    }

    /// A design image released over an hour ago that no design uses is deleted
    /// by the server's blob GC, along with its sweep row; one released within
    /// the hour is kept queued.
    #[tokio::test]
    async fn blob_gc_reaps_released_design_images() {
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

        let (released, recent) = ("designs/released.png", "designs/recent.png");
        for key in [released, recent] {
            blobs
                .put(&bucket, key, b"png".as_slice(), 3, "image/png")
                .await
                .expect("put design image");
        }
        sqlx::query(
            "INSERT INTO deck_blob_sweep (blob_key, queued_at)
             VALUES ($1, now() - interval '2 hours'), ($2, now())",
        )
        .bind(released)
        .bind(recent)
        .execute(&pool)
        .await
        .expect("queue design images");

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
        use vesper_node_proto::{NodeAdminState, NodeDiskStats, NodePowerState, ServerFrame};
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
        ensure_node_lease_columns(&pool).await;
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
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.2.0".into(),
                running_turn_ids: Vec::new(),
                pinned_chat_id: None,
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

        let assigned = tokio::time::timeout(Duration::from_secs(15), node_handle.rx.recv())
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

    /// A message that interrupts a chat turn running on a node pauses its
    /// run; the next dispatch tick must tell the node to stop the turn, or
    /// the chat stays "Stopping" and the interrupting message waits until
    /// the old reply finishes on its own.
    #[tokio::test]
    async fn dispatch_tick_cancels_interrupted_node_chat_turn() {
        use vesper_core::auth::hash_password;
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;
        use vesper_node_proto::{NodeAdminState, NodeDiskStats};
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

        let leases = NodeLeaseCoordinator::new();
        let mut node_handle = leases
            .register_node(NodeRegistration {
                node_id: "node-interrupt-test".into(),
                workspace_id: me.workspace_id,
                name: "Interrupt Test Node".into(),
                hostname: "interrupt.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: Vec::new(),
                slot_limit: 4,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: Vec::new(),
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.2.0".into(),
                running_turn_ids: Vec::new(),
                pinned_chat_id: None,
            })
            .expect("register node");

        let compiler =
            TurnCompiler::with_secret_box(pool.clone(), None, "http://localhost:8000".to_owned())
                .with_blobs(Arc::clone(&blobs), artifact_bucket);
        let cancel = CancellationToken::new();

        let chat = runs
            .start_chat(
                me.workspace_id,
                me.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "interrupt".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("start chat");
        let mut first = vesper_runner::runs::chat::ChatMessageInput::default();
        first.body = "first".into();
        runs.post_chat_message(me.workspace_id, me.id, chat.id, first)
            .await
            .expect("send first message");

        // The turn is dispatched and leased to the node; while it runs, a
        // tick sends nothing more.
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        let turn_id = match node_handle.rx.try_recv().expect("AssignTurn") {
            ServerFrame::AssignTurn { spec, .. } => spec.turn_id,
            other => panic!("expected AssignTurn, got {other:?}"),
        };
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        assert!(node_handle.rx.try_recv().is_err());

        // A second message interrupts it: the run pauses and the message
        // waits on the chat for the stopped turn to exit.
        let mut second = vesper_runner::runs::chat::ChatMessageInput::default();
        second.body = "actually, something else".into();
        runs.post_chat_message(me.workspace_id, me.id, chat.id, second)
            .await
            .expect("send interrupting message");
        let (state, parked): (String, bool) = sqlx::query_as(
            "SELECT r.state, c.interrupt_message_id IS NOT NULL \
             FROM chat_sessions c JOIN runs r ON r.id = c.current_run_id WHERE c.id = $1",
        )
        .bind(chat.id)
        .fetch_one(&pool)
        .await
        .expect("chat state");
        assert_eq!((state.as_str(), parked), ("paused", true));

        // The next tick stops the turn on the node; until the lease ends it
        // is re-sent at most once per `STOP_RESEND_INTERVAL`, not every tick.
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        match node_handle.rx.try_recv().expect("CancelTurn") {
            ServerFrame::CancelTurn { turn_id: t, .. } => assert_eq!(t, turn_id),
            other => panic!("expected CancelTurn, got {other:?}"),
        }
        assert!(node_handle.rx.try_recv().is_err());
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        assert!(node_handle.rx.try_recv().is_err());

        db.close().await;
    }

    /// Sleep/wake regression: a turn the coordinator still holds must not be
    /// requeued and re-claimed in a loop that starves other pending turns.
    #[tokio::test]
    async fn dispatch_tick_keeps_leased_turn_running_and_dispatches_others() {
        use vesper_core::auth::hash_password;
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;
        use vesper_node_proto::{NodeAdminState, NodeDiskStats};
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
        ensure_node_lease_columns(&pool).await;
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

        let leases = NodeLeaseCoordinator::new();
        let mut node_handle = leases
            .register_node(NodeRegistration {
                node_id: "node-sleep-test".into(),
                workspace_id: me.workspace_id,
                name: "Sleep Test Node".into(),
                hostname: "sleep.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: Vec::new(),
                slot_limit: 4,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: Vec::new(),
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.2.0".into(),
                running_turn_ids: Vec::new(),
                pinned_chat_id: None,
            })
            .expect("register node");

        let compiler =
            TurnCompiler::with_secret_box(pool.clone(), None, "http://localhost:8000".to_owned())
                .with_blobs(Arc::clone(&blobs), artifact_bucket);
        let cancel = CancellationToken::new();

        async fn post(
            runs: &vesper_runner::runs::Service,
            me: &vesper_db::identity::User,
            t: &str,
        ) {
            let chat = runs
                .start_chat(
                    me.workspace_id,
                    me.id,
                    vesper_runner::runs::chat::ChatInput {
                        title: t.into(),
                        ..Default::default()
                    },
                )
                .await
                .expect("start chat");
            let mut msg_in = vesper_runner::runs::chat::ChatMessageInput::default();
            msg_in.body = t.into();
            runs.post_chat_message(me.workspace_id, me.id, chat.id, msg_in)
                .await
                .expect("send chat message");
        }
        async fn status(pool: &PgPool, id: Uuid) -> (String, bool) {
            sqlx::query_as(
                "SELECT status, coalesce(execution_expires_at > now(), false) \
                 FROM run_turns WHERE id = $1",
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("turn status")
        }

        // Turn A is dispatched and leased to the node.
        post(&runs, &me, "turn a").await;
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        let a_id = match node_handle.rx.try_recv().expect("AssignTurn for A") {
            ServerFrame::AssignTurn { spec, .. } => spec.turn_id,
            other => panic!("expected AssignTurn, got {other:?}"),
        };
        let a: Uuid = a_id.parse().expect("turn uuid");
        assert!(leases.is_turn_assigned(&a_id));

        // Turn B arrives later.
        post(&runs, &me, "turn b").await;

        // Case 1: post-sleep state, requeued to pending while still leased.
        // A pending turn is never resurrected: the stale lease is told to stop
        // and the turn stays queued for a fresh claim.
        sqlx::query(
            "UPDATE run_turns SET status = 'pending', execution_token = NULL, \
             execution_expires_at = NULL WHERE id = $1",
        )
        .bind(a)
        .execute(&pool)
        .await
        .expect("flip A to pending");
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        assert_eq!(status(&pool, a).await.0, "pending");
        match node_handle.rx.try_recv().expect("CancelTurn for stale A") {
            ServerFrame::CancelTurn { turn_id, .. } => assert_eq!(turn_id, a_id),
            other => panic!("expected CancelTurn, got {other:?}"),
        }
        let b_id = match node_handle.rx.try_recv().expect("AssignTurn for B") {
            ServerFrame::AssignTurn { spec, .. } => spec.turn_id,
            other => panic!("expected AssignTurn, got {other:?}"),
        };
        assert_ne!(b_id, a_id, "A must not be assigned twice");
        let b: Uuid = b_id.parse().expect("turn uuid");
        assert_eq!(status(&pool, b).await.0, "running");

        // A further tick leaves both alone and sends nothing (the stop is throttled).
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        assert_eq!(status(&pool, a).await.0, "pending");
        assert!(node_handle.rx.try_recv().is_err());

        // Case 2: claim expired but not yet requeued; a tick renews it in place
        // (same token and start time) rather than requeuing and re-claiming it.
        let before: (Option<Uuid>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
            "SELECT execution_token, process_started_at FROM run_turns WHERE id = $1",
        )
        .bind(b)
        .fetch_one(&pool)
        .await
        .expect("B claim before");
        assert!(before.0.is_some(), "claimed turn must carry a token");
        sqlx::query(
            "UPDATE run_turns SET execution_expires_at = now() - interval '5 minutes' \
             WHERE id = $1",
        )
        .bind(b)
        .execute(&pool)
        .await
        .expect("expire B claim");
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        assert_eq!(status(&pool, b).await, ("running".to_owned(), true));
        let after: (Option<Uuid>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
            "SELECT execution_token, process_started_at FROM run_turns WHERE id = $1",
        )
        .bind(b)
        .fetch_one(&pool)
        .await
        .expect("B claim after");
        assert_eq!(after, before, "renewal must not re-claim the turn");
        assert!(node_handle.rx.try_recv().is_err());

        // Case 3: the user stops B's chat (run paused): the node gets CancelTurn.
        sqlx::query("UPDATE runs SET state = 'paused' WHERE id = (SELECT run_id FROM run_turns WHERE id = $1)")
            .bind(b)
            .execute(&pool)
            .await
            .expect("pause B's run");
        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        match node_handle.rx.try_recv().expect("CancelTurn for stopped B") {
            ServerFrame::CancelTurn {
                turn_id, reason, ..
            } => {
                assert_eq!(turn_id, b_id);
                assert_eq!(reason.as_deref(), Some("run_paused"));
            }
            other => panic!("expected CancelTurn, got {other:?}"),
        }

        db.close().await;
    }

    /// Every chat message queues its run, so queued runs no node can take
    /// (here: host chats while only a microVM node is connected) must not
    /// fill the promotion page and hold back a newer chat.
    #[tokio::test]
    async fn queued_runs_no_node_can_take_do_not_starve_a_newer_chat() {
        use vesper_core::auth::hash_password;
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;
        use vesper_node_proto::{NodeAdminState, NodeDiskStats};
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
        ensure_node_lease_columns(&pool).await;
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

        let leases = NodeLeaseCoordinator::new();
        let mut node_handle = leases
            .register_node(NodeRegistration {
                node_id: "node-microvm".into(),
                workspace_id: me.workspace_id,
                name: "MicroVM Node".into(),
                hostname: "vm.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: Vec::new(),
                slot_limit: 4,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: Vec::new(),
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.2.0".into(),
                running_turn_ids: Vec::new(),
                pinned_chat_id: None,
            })
            .expect("register node");
        let compiler =
            TurnCompiler::with_secret_box(pool.clone(), None, "http://localhost:8000".to_owned())
                .with_blobs(Arc::clone(&blobs), artifact_bucket);
        let cancel = CancellationToken::new();

        async fn post(runs: &vesper_runner::runs::Service, me: &vesper_db::identity::User) -> Uuid {
            let chat = runs
                .start_chat(
                    me.workspace_id,
                    me.id,
                    vesper_runner::runs::chat::ChatInput {
                        title: "chat".into(),
                        ..Default::default()
                    },
                )
                .await
                .expect("start chat");
            let mut msg_in = vesper_runner::runs::chat::ChatMessageInput::default();
            msg_in.body = "hello".into();
            runs.post_chat_message(me.workspace_id, me.id, chat.id, msg_in)
                .await
                .expect("send chat message");
            chat.id
        }

        for _ in 0..PROMOTE_PAGE_SIZE {
            post(&runs, &me).await;
        }
        let stuck = sqlx::query(
            "UPDATE runs SET resolved_spec = jsonb_set(resolved_spec, '{harness_options}', \
                 coalesce(resolved_spec->'harness_options', '{}'::jsonb) || '{\"isolation\": \"host\"}') \
             WHERE workspace_id = $1 AND state = 'queued'",
        )
        .bind(me.workspace_id)
        .execute(&pool)
        .await
        .expect("make the older chats host-only")
        .rows_affected();
        assert_eq!(stuck, PROMOTE_PAGE_SIZE as u64);

        let fresh = post(&runs, &me).await;
        let fresh_turn: Uuid = sqlx::query_scalar(
            "SELECT t.id FROM run_turns t JOIN chat_sessions c ON c.current_run_id = t.run_id \
             WHERE c.id = $1",
        )
        .bind(fresh)
        .fetch_one(&pool)
        .await
        .expect("fresh chat's turn");

        dispatch_node_work_once(&pool, &compiler, &leases, &cancel).await;
        match node_handle
            .rx
            .try_recv()
            .expect("AssignTurn for the newer chat")
        {
            ServerFrame::AssignTurn { spec, .. } => {
                assert_eq!(spec.turn_id, fresh_turn.to_string());
            }
            other => panic!("expected AssignTurn, got {other:?}"),
        }
        let still_queued: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM runs WHERE workspace_id = $1 AND state = 'queued'",
        )
        .bind(me.workspace_id)
        .fetch_one(&pool)
        .await
        .expect("count queued runs");
        assert_eq!(
            still_queued, PROMOTE_PAGE_SIZE,
            "host chats wait for a host node"
        );

        db.close().await;
    }

    #[tokio::test]
    async fn app_workers_dispatches_local_leases_and_mid_turn_job_requests() {
        use vesper_core::auth::hash_password;
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;
        use vesper_node_proto::{
            NodeAdminState, NodeDiskStats, NodePowerState, ServerFrame, TurnJobKind,
        };
        use vesper_realtime::node_lease::NodeRegistration;
        use vesper_runner::store::subagent_jobs::{CreateSubagentJobParams, create_subagent_job};

        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let pool = db.pool.clone();
        vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), hash_password)
            .await
            .expect("seed database");
        ensure_node_lease_columns(&pool).await;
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

        let node_leases = Arc::new(NodeLeaseCoordinator::new());
        let mut node_handle = node_leases
            .register_node(NodeRegistration {
                node_id: "node-midturn-1".into(),
                workspace_id: me.workspace_id,
                name: "Midturn Test Node".into(),
                hostname: "midturn.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: Vec::new(),
                slot_limit: 4,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: Vec::new(),
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.2.0".into(),
                running_turn_ids: Vec::new(),
                pinned_chat_id: None,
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
        .with_node_leases(Arc::clone(&node_leases), "http://127.0.0.1:8000".into());

        // 1. Attach a chat-pinned `vesper-tui --local` node to `tui_chat`: its turn MUST be
        // assigned to the pinned node over Node Link (and NOT scheduled onto `node-midturn-1`).
        let tui_chat = runs
            .start_chat(
                me.workspace_id,
                me.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Local TUI Leased Chat".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("start tui chat");
        let mut tui_node = node_leases
            .register_node(NodeRegistration {
                node_id: "tui-local-1".into(),
                workspace_id: me.workspace_id,
                name: "Local TUI".into(),
                hostname: "laptop".into(),
                os: "macos".into(),
                arch: "aarch64".into(),
                backends: vec!["claude-code".into()],
                capabilities: vec!["local_tui".into()],
                slot_limit: 1,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: Vec::new(),
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.2.0".into(),
                running_turn_ids: Vec::new(),
                pinned_chat_id: Some(tui_chat.id.to_string()),
            })
            .expect("register pinned tui node");

        let mut tui_msg = vesper_runner::runs::chat::ChatMessageInput::default();
        tui_msg.body = "Hello local TUI!".into();
        runs.post_chat_message(me.workspace_id, me.id, tui_chat.id, tui_msg)
            .await
            .expect("post tui chat message");

        let local_offer = tokio::time::timeout(Duration::from_secs(15), tui_node.rx.recv())
            .await
            .expect("timed out waiting for pinned AssignTurn")
            .expect("pinned node rx closed");
        match local_offer {
            ServerFrame::AssignTurn { spec, .. } => {
                assert!(spec.prompt.contains("Hello local TUI!"));
                assert_eq!(spec.mcp_url.as_deref(), Some("http://127.0.0.1:8000/mcp"));
                assert!(
                    spec.mcp_token
                        .as_deref()
                        .is_some_and(|t| t.starts_with("vsp_"))
                );
            }
            other => panic!("expected ServerFrame::AssignTurn, got {other:?}"),
        }

        // 2. Start a mesh chat assigned to `node-midturn-1`, then enqueue a mid-turn `subagent_jobs`
        // row and verify `ServerFrame::TurnJobRequest(Subagent)` is dispatched to `node-midturn-1`.
        // Subagents run only in a Space (a chat outside one turns them off).
        let mesh_space: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Mesh') \
             RETURNING id",
        )
        .bind(me.workspace_id)
        .bind(me.id)
        .fetch_one(&pool)
        .await
        .expect("create mesh space");
        let mesh_chat = runs
            .start_chat(
                me.workspace_id,
                me.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Mesh Job Chat".into(),
                    space_id: Some(mesh_space),
                    ..Default::default()
                },
            )
            .await
            .expect("start mesh chat");
        let mut mesh_msg = vesper_runner::runs::chat::ChatMessageInput::default();
        mesh_msg.body = "Start parent turn".into();
        runs.post_chat_message(me.workspace_id, me.id, mesh_chat.id, mesh_msg)
            .await
            .expect("post mesh chat message");

        let first_mesh_frame = tokio::time::timeout(Duration::from_secs(15), node_handle.rx.recv())
            .await
            .expect("timed out waiting for mesh AssignTurn")
            .expect("mesh rx closed");
        let (parent_run_id, parent_turn_id, parent_lease_id) = match first_mesh_frame {
            ServerFrame::AssignTurn { spec, lease_id, .. } => {
                assert_eq!(
                    spec.chat_id.as_deref(),
                    Some(mesh_chat.id.to_string().as_str()),
                    "mesh node must receive mesh_chat and never steal tui_chat"
                );
                (
                    Uuid::parse_str(&spec.run_id).expect("parse run_id"),
                    Uuid::parse_str(&spec.turn_id).expect("parse turn_id"),
                    lease_id,
                )
            }
            other => panic!("expected AssignTurn, got {other:?}"),
        };

        // A real node accepts its lease before the harness starts, which is what
        // records the run's node; mid-turn jobs are only dispatched after that.
        let accepted = vesper_runner::store::node_scheduler::accept_node_lease(
            &pool,
            &vesper_runner::store::node_scheduler::AcceptedLease {
                turn_id: parent_turn_id,
                run_id: parent_run_id,
                workspace_id: me.workspace_id,
                node_id: "node-midturn-1",
                lease_id: &parent_lease_id,
                execution_expires_at: chrono::Utc::now() + chrono::Duration::minutes(5),
            },
        )
        .await
        .expect("accept mesh lease");
        assert!(accepted, "mesh lease must be accepted while its turn runs");

        let sub_job = create_subagent_job(
            &pool,
            &CreateSubagentJobParams {
                run_id: parent_run_id,
                agent_type: "explorer".into(),
                role: "Codebase Explorer".into(),
                prompt: "Inspect module layout".into(),
                tier: "fast".into(),
                model: "claude-haiku-4-5".into(),
                effort: "low".into(),
                requested_tier: "fast".into(),
                reason: "test".into(),
                batch_id: None,
                isolated: true,
            },
        )
        .await
        .expect("create subagent job")
        .expect("subagent job row");

        let job_frame = tokio::time::timeout(Duration::from_secs(15), node_handle.rx.recv())
            .await
            .expect("timed out waiting for TurnJobRequest")
            .expect("mesh rx closed");
        match job_frame {
            ServerFrame::TurnJobRequest(req) => {
                assert_eq!(req.job_id, sub_job.id.to_string());
                assert_eq!(req.run_id, parent_run_id.to_string());
                assert_eq!(req.kind, TurnJobKind::Subagent);
                assert_eq!(
                    req.payload.get("prompt").and_then(Value::as_str),
                    Some("Inspect module layout")
                );
                // Explorers never get a worktree, even when asked: only helpers write.
                assert_eq!(
                    req.payload.get("isolated").and_then(Value::as_bool),
                    Some(false)
                );
                // No parent MCP token: only a policy-only token for the tool hook.
                assert!(req.payload.get("mcp_token").is_none());
                assert!(
                    req.payload
                        .get("policy_token")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.starts_with("vsp_"))
                );
                assert_eq!(
                    req.turn_id.as_deref(),
                    Some(parent_turn_id.to_string().as_str())
                );
                assert_eq!(
                    req.payload.get("agent_type").and_then(Value::as_str),
                    Some("explorer")
                );
                assert!(
                    req.payload
                        .get("system_append")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.contains("isolated Vesper explorer subagent")
                            && s.contains("Role: Codebase Explorer"))
                );
                let spec: Resolved = serde_json::from_value(
                    req.payload
                        .get("resolved_spec")
                        .cloned()
                        .expect("resolved_spec"),
                )
                .expect("resolved_spec parses");
                assert_eq!(spec.model, "claude-haiku-4-5");
                assert_eq!(spec.option("readonly"), "true");
                assert_eq!(spec.option("no_mcp"), "true");
                assert_eq!(spec.option("subagents"), "false");
                let tok_kind: String = sqlx::query_scalar(
                    "SELECT kind FROM agent_tokens WHERE run_id = $1 AND label = $2",
                )
                .bind(parent_run_id)
                .bind(format!("subagent {}", sub_job.id))
                .fetch_one(&pool)
                .await
                .expect("policy token row");
                assert_eq!(tok_kind, "policy");
            }
            other => panic!("expected TurnJobRequest, got {other:?}"),
        }

        // Dispatching a subagent job onto a runner node must emit a `subagent_started`
        // lifecycle event so the chat UI transitions the lane out of `queued`. The
        // dispatcher records it just after the frame is sent, so wait for it.
        let started = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let events: Vec<(String, Value)> = sqlx::query_as(
                    "SELECT type, payload FROM run_events WHERE run_id = $1 ORDER BY seq ASC",
                )
                .bind(parent_run_id)
                .fetch_all(&pool)
                .await
                .expect("list run_events");
                if let Some(found) = events.into_iter().find(|(typ, pl)| {
                    typ == "lifecycle"
                        && pl.get("state").and_then(Value::as_str) == Some("subagent_started")
                        && pl.get("subagent_id").and_then(Value::as_str)
                            == Some(sub_job.id.to_string().as_str())
                }) {
                    return found;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("expected subagent_started lifecycle event in run_events");
        assert_eq!(
            started.1.get("subagent").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            started.1.get("subagent_role").and_then(Value::as_str),
            Some("Codebase Explorer")
        );
        assert_eq!(
            started.1.get("subagent_tier").and_then(Value::as_str),
            Some("fast")
        );
        assert_eq!(started.1.get("isolated"), None);

        bg_cancel.cancel();
        workers.stop().await;
        db.close().await;
    }

    #[tokio::test]
    async fn build_pr_gate_job_payload_preserves_op_params_and_directory() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let params = json!({
            "repository": "https://github.com/acme/repo.git",
            "directory": "services/api",
            "branch": "fix/gates",
            "title": "Fix gates",
            "body": "Details",
            "draft": false,
            "user_id": Uuid::new_v4().to_string(),
        });
        let payload = build_pr_gate_job_payload(&db.pool, "run", &params).await;
        assert_eq!(payload["op"], "run");
        assert_eq!(payload["directory"], "services/api");
        assert_eq!(payload["clean_worktree"], true);
        assert_eq!(payload["params"]["branch"], "fix/gates");
        assert_eq!(payload["params"]["title"], "Fix gates");
        db.close().await;
    }

    // A node decides on its own whether to defer a check to CI, so the checks
    // it gets from a stored policy must keep `needs`, `ci_job` and `where`.
    #[tokio::test]
    async fn build_pr_gate_job_payload_keeps_what_a_node_needs_to_defer_a_check() {
        use vesper_core::auth::hash_password;

        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        vesper_db::seed::run(
            &db.pool,
            &vesper_db::seed::Options::default(),
            hash_password,
        )
        .await
        .expect("seed database");
        let me = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("query local user")
            .expect("seeded local user");
        let repo = "https://github.com/acme/repo.git";
        let cfg = vesper_runner::prgates::config::parse_yaml(
            b"version: 2\nchecks:\n  - id: mac-build\n    gate: build\n    run: mac make build\n    needs: [mac]\n    ci_job: macos\n  - id: e2e\n    gate: tests\n    run: make e2e\n    where: ci\n    ci_job: macos-e2e\n",
        )
        .expect("parse gates");
        sqlx::query(
            "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, gate_config)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(me.workspace_id)
        .bind(me.id)
        .bind(repo)
        .bind(serde_json::to_value(&cfg).expect("config json"))
        .execute(&db.pool)
        .await
        .expect("store push policy");

        let params = json!({ "repository": repo, "user_id": me.id.to_string() });
        let payload = build_pr_gate_job_payload(&db.pool, "run", &params).await;
        let checks: Vec<vesper_node::PrGateCheckSpec> =
            serde_json::from_value(payload["checks"].clone()).expect("node check specs");
        assert_eq!(checks.len(), 2, "{payload}");
        assert_eq!(checks[0].needs, ["mac"]);
        assert_eq!(checks[0].ci_job, "macos");
        assert_eq!(checks[1].run_where, "ci");
        assert_eq!(checks[1].ci_job, "macos-e2e");
        db.close().await;
    }

    #[tokio::test]
    async fn sync_connected_node_to_db_preserves_db_admin_state() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('SyncTest', 'sync-state-test') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let snap = ConnectedNodeSnapshot {
            node_id: "vesper-runner-0".into(),
            workspace_id: ws_id,
            name: "vesper-runner-0".into(),
            hostname: "vesper-runner-0".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: vec!["host".into()],
            capabilities: vec![],
            slot_limit: 2,
            active_slots: 0,
            leased_turns: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            admin_state: vesper_node_proto::NodeAdminState::Active,
            tailscale_addrs: vec![],
            disk_stats: Default::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0.9.35".into(),
            last_heartbeat_at: Utc::now(),
            pinned_chat_id: None,
        };
        // Initial insert creates the row with state = 'active'.
        sync_connected_node_to_db(&db.pool, &snap).await;

        // Admin marks node draining in Postgres; the 2s sync loop must NOT
        // overwrite it back to 'active' from a stale in-memory snapshot.
        vesper_db::runner_nodes::set_node_admin_state(
            &db.pool,
            ws_id,
            "vesper-runner-0",
            "draining",
        )
        .await
        .unwrap();
        let mut updated_snap = snap.clone();
        updated_snap.active_slots = 1;
        sync_connected_node_to_db(&db.pool, &updated_snap).await;

        let (state, active_slots): (String, i32) = sqlx::query_as(
            "SELECT state, active_slots FROM runner_nodes WHERE id = 'vesper-runner-0'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(state, "draining");
        assert_eq!(active_slots, 1);

        db.close().await;
    }
}
