//! The runner's configuration, poll loop, slots and claiming, run context
//! loading, run events and endings. Port of
//! `server/internal/runner/runner_lifecycle.go`.
//!
//! Notes on differences from Go:
//! - Go's interface assertions on `Runner.Backend` (`HostFolders`,
//!   `SpareWarmer`, `ModelLister`, `UsageProber`, `CacheBackend`,
//!   `RunDependencyBackend`, `BatchPrewarmBackend`, `CacheLRUBackend`,
//!   `PlaygroundBackend`, `DevWorkspaceBackend`, `RunPTYBackend`) are the
//!   explicit [`BackendCaps`] the runner is built with.
//! - Collaborators of unported external packages sit behind narrow stand-in
//!   traits on [`Runner`] (documented on each field). Go's nil `Pool` (unit
//!   tests only) has no Rust equivalent.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::Resolved;
use vesper_harness::core::PriceTable;
use vesper_harness::session::{PolicyDecision, PolicyFn};

use super::autorag::TurnRecall;
use super::backend::{Backend, HostFolders};
use super::chat::{DesignDraftPublisher, ReplyVoicer};
use super::chat_images::ImageMedia;
use super::codegraph_worker::{CodeGraphCache, CodeGraphEngine};
use super::execution::{Ctx, EXECUTION_TTL, cancellable, control, db, one};
use super::mail_triage::MailMover;
use super::microvm_docker::ServiceBackend;
use super::microvm_spare::SpareWarmer;
use super::microvm_vmdeps::{BatchPrewarmBackend, CacheLruBackend, RunDependencyBackend};
use super::model_listings::ModelLister;
use super::playgrounds::{PlaygroundAuth, PlaygroundConfig, PlaygroundHost};
use super::pr_gates::{DraftPrBackup, PrGateCodeGraph, PrGateCommandCache, PrGateTier2Cache};
use super::prepare::ChatContextSources;
use super::process::CONTROL_TIMEOUT;
use super::push_staging::{HostGitPusher, PushGitHub};
use super::repomap::RepoMapCache;
use super::sandbox_shared::{PlaygroundBackend, ProxyBackend, RunPtyBackend};
use super::services::TurnEnvironment;
use super::signin::{LoginStarter, SecretStorer};
use super::skill_telemetry::{SkillReadTracker, SkillUsageRecorder};
use super::storage::RunnerStorageBackend;
use super::stream::{ChatDeltaStreamer, EventPublisher};
use super::terminal_shared::{TerminalAuth, TerminalPorts};
use super::turn_checkpoint::PreTurnCheckpoints;
use super::turngate::TurnGateBackend;
use super::usage_checks::UsageProber;
use super::warm_session::WarmSessionPool;
use crate::agents::store::Agent;
use crate::chatmodels::SecretReader;
use crate::policy::tool::ToolCheck;
use crate::runs::learning_advance::advance_learning_courses;
use crate::runs::research::advance_research_jobs;
use crate::runs::workflow::WorkflowEngine;
use crate::runs::{self, Caller, PURPOSE_CHAT, is_chat_purpose};
use crate::store::models::Run;
use crate::store::{chat as qc, research as qres, runner as qr, runs as qs, workflows as qw};
use crate::vmdeps::ChannelResolver;

/// The env var that carries a turn's agent token.
pub const TOKEN_ENV: &str = "VESPER_TOKEN";

/// Research runs (Go `runs.PurposeResearch`).
pub const PURPOSE_RESEARCH: &str = "research";
/// Course runs (Go `runs.PurposeLearning`).
pub const PURPOSE_LEARNING: &str = "learning";
/// Workflow step runs (Go `runs.PurposeWorkflow`).
pub const PURPOSE_WORKFLOW: &str = "workflow";

const DEFAULT_ACTIVE_POLL: Duration = Duration::from_secs(1);
const DEFAULT_IDLE_POLL: Duration = Duration::from_secs(30);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);
const FAST_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const GC_SWEEP_INTERVAL: Duration = Duration::from_secs(10 * 60);
const SCHEDULE_INTERVAL: Duration = Duration::from_secs(60);
const DEFAULT_TOOL_APPROVAL_WAIT: Duration = Duration::from_secs(90);

/// How long an idle chat segment keeps its workspace.
pub const DEFAULT_CHAT_IDLE_TTL: Duration = Duration::from_secs(4 * 3600);

const RUN_EVENT_BATCH_MAX_EVENTS: usize = 64;
const RUN_EVENT_BATCH_MAX_BYTES: usize = 512 << 10;
const RUN_EVENT_BATCH_FLUSH_WAIT: Duration = Duration::from_millis(50);

/// Text that says a run was stranded by a runner shutdown.
pub const STRANDED_RESUME_MESSAGE: &str = "Vesper's runner restarted while your last turn was running, so it was cut short. Continue where you left off, in the same checkout.";

/// Tunes a runner (Go `Config`). Zero durations mean "the default", as in Go.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Unique per runner process.
    pub id: String,
    /// Processes at once (RUNNER_MAX_CONCURRENT).
    pub max_concurrent: usize,
    /// Vesper's /mcp as turns reach it.
    pub mcp_url: String,
    /// Active/fallback queue poll interval (default 1s).
    pub poll: Duration,
    /// Fallback poll while LISTEN is connected and nothing is in flight
    /// (default 30s when `poll` is unset; `poll` when only that is set).
    pub idle_poll: Duration,
    /// After SIGINT, before SIGKILL (pause).
    pub grace: Duration,
    /// Raw harness logs (run-logs).
    pub log_bucket: String,
    /// Chat attachments (the artifact bucket).
    pub attachment_bucket: String,
    pub version: String,
    /// Refuse to start a run without the harness's API key secret. MicroVM
    /// runs need it; local runs can use the host's login.
    pub require_harness_key: bool,
    pub model_prices: PriceTable,
    /// Ends a chat segment idle this long; zero is [`DEFAULT_CHAT_IDLE_TTL`].
    pub chat_idle_ttl: Duration,
    /// Bounds a run held at a provider limit (`hold.rs`); zero is each default.
    pub max_hold: Duration,
    pub max_hold_attempts: i32,
    pub hold_backoff: Duration,
    /// How long a `requires_approval` tool call blocks waiting for a person:
    /// `None` is the 90s default, `Some(ZERO)` disables blocking (Go's
    /// negative `ToolApprovalWait`).
    pub tool_approval_wait: Option<Duration>,
    /// Overrides `runs::Service`'s approval poll interval.
    pub tool_approval_poll: Option<Duration>,
    /// Bounds one chat image step; zero is
    /// [`DEFAULT_CHAT_IMAGE_TIMEOUT`](super::chat_images::DEFAULT_CHAT_IMAGE_TIMEOUT).
    pub chat_image_timeout: Duration,
    /// Delivers a generated map of a ticket run's repository at its base
    /// commit (RUNNER_REPO_MAP, `repomap.rs`).
    pub repo_map: bool,
    /// Keeps a chat's initialized stdio harness process alive between turns
    /// to avoid CLI/MCP cold-start latency; zero disables warm reuse (Go
    /// `WarmSessionTTL`; Vesper's commands set
    /// [`DEFAULT_WARM_SESSION_TTL`](super::warm_session::DEFAULT_WARM_SESSION_TTL)).
    pub warm_session_ttl: Duration,
    /// Vesper's /mcp as the runner host reaches it, for in-process local
    /// model turns (Go `HostMCPURL`); empty falls back to `mcp_url` unless
    /// that only resolves inside a microVM.
    pub host_mcp_url: String,
    /// Serves chats' playgrounds on gateway ports (`RUNNER_PLAYGROUND_PORTS`, `playgrounds.rs`).
    pub playgrounds: PlaygroundConfig,
    /// How long failed/cancelled non-chat run workspaces stay on disk before
    /// automatic cleanup (`RUNNER_FAILED_WORKSPACE_TTL_H`; `None` uses the 72h
    /// default, `Some(ZERO)` disables).
    pub failed_workspace_ttl: Option<Duration>,
    /// How long a run with stuck checkpoint errors retries before abandoning
    /// its checkpoint so the workspace can be reclaimed (`RUNNER_CHECKPOINT_RETRY_TTL_H`;
    /// `None` uses the 24h default, `Some(ZERO)` disables).
    pub checkpoint_retry_ttl: Option<Duration>,
    /// Physical disk budget cap for `StateDir/runs/` in bytes
    /// (`RUNNER_MAX_RUNS_DISK_GB`; `None` uses 100 GiB, `Some(0)` is unlimited).
    pub max_runs_disk_bytes: Option<u64>,
    /// Cap on the `crates.io` pull-through cache in bytes (`RUNNER_CRATES_CACHE_MAX_GB`).
    pub crates_cache_max_bytes: Option<u64>,
    /// Cap on the per-repo Rust build cache in bytes (`RUNNER_BUILD_CACHE_MAX_GB`).
    pub build_cache_max_bytes: Option<u64>,
    /// Max age for unreferenced Rust build cache objects (`RUNNER_BUILD_CACHE_MAX_AGE_DAYS`).
    pub build_cache_max_age: Option<Duration>,
    /// Cap on the host bare git mirror cache in bytes (`RUNNER_GIT_CACHE_MAX_GB`).
    pub git_cache_max_bytes: Option<u64>,
    /// Max age for unreferenced bare git mirrors (`RUNNER_GIT_CACHE_MAX_AGE_DAYS`).
    pub git_cache_max_age: Option<Duration>,
}

impl Config {
    fn tool_approval_wait(&self) -> Duration {
        self.tool_approval_wait
            .unwrap_or(DEFAULT_TOOL_APPROVAL_WAIT)
    }
}

/// Stores raw logs and generated chat images (Go `Blobs`, a `blob.Store`).
pub trait Blobs: Send + Sync {
    fn put<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        body: Vec<u8>,
        content_type: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Deletes stale chat attachments (Go `AttachmentStore`, a `blob.Store`;
/// reading them comes with `chat_attachments.go`).
pub trait AttachmentStore: Send + Sync {
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>>;
    /// Reads at most `limit` bytes of an object; a missing one is
    /// [`AppError::NotFound`] (Go `blob.ErrNotFound`).
    fn get<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, AppError>>;
}

/// What the backend offers beyond [`Backend`]: Go asserts each of these on
/// `Runner.Backend`.
#[derive(Clone, Default)]
pub struct BackendCaps {
    pub host_folders: Option<Arc<dyn HostFolders>>,
    pub spares: Option<Arc<dyn SpareWarmer>>,
    pub model_lister: Option<Arc<dyn ModelLister>>,
    pub usage_prober: Option<Arc<dyn UsageProber>>,
    /// Starts the throwaway containers sign-ins run in; only the microVM
    /// backend can.
    pub login_starter: Option<Arc<dyn LoginStarter>>,
    /// The backend's shared dependency cache as turns see it (Go
    /// `CacheBackend.DependencyCacheDir`); "" when it has none.
    pub dependency_cache_dir: String,
    /// Starts a turn's service containers (Go `ServiceBackend`); `None`
    /// skips them, as the fake backend does.
    pub services: Option<Arc<dyn ServiceBackend>>,
    /// Serves a turn its own Docker API (Go `ProxyBackend`).
    pub docker_proxy: Option<Arc<dyn ProxyBackend>>,
    /// Gates a chat turn's shell commands on its environment (Go
    /// `TurnGateBackend`).
    pub turn_gate: Option<Arc<dyn TurnGateBackend>>,
    /// Installs approved Nix packages into a run's VM and keeps the host
    /// pull-through caches (Go `RunDependencyBackend`); `None` records
    /// approved packages without installing anything, as the fake backend
    /// does.
    pub run_deps: Option<Arc<dyn RunDependencyBackend>>,
    /// Pre-warms several packages in one VM boot (Go `BatchPrewarmBackend`).
    pub batch_prewarm: Option<Arc<dyn BatchPrewarmBackend>>,
    /// Evicts stale host cache entries (Go `CacheLRUBackend`).
    pub cache_lru: Option<Arc<dyn CacheLruBackend>>,
    /// Starts and serves chat playgrounds (Go `PlaygroundBackend`).
    pub playground: Option<Arc<dyn PlaygroundBackend>>,
    /// Interactive PTY and git inspection inside a chat run's microVM (Go `RunPTYBackend`).
    pub run_pty: Option<Arc<dyn RunPtyBackend>>,
    /// Host disk accounting, orphan reaping, and on-demand storage pruning.
    pub storage: Option<Arc<dyn RunnerStorageBackend>>,
}

/// A counter that waits for in-flight work (Go's `sync.WaitGroup`).
#[derive(Default)]
pub struct WaitGroup {
    n: AtomicUsize,
    zero: Notify,
}

impl WaitGroup {
    pub fn add(&self) {
        self.n.fetch_add(1, Ordering::SeqCst);
    }

    pub fn done(&self) {
        if self.n.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.zero.notify_waiters();
        }
    }

    pub async fn wait(&self) {
        loop {
            let zero = self.zero.notified();
            tokio::pin!(zero);
            zero.as_mut().enable();
            if self.n.load(Ordering::SeqCst) == 0 {
                return;
            }
            zero.await;
        }
    }
}

#[derive(Default)]
struct Slots {
    active: usize,
    /// A temporary cap below `max_concurrent` (0: none), read from the
    /// runner's registration on each heartbeat (PUT /runner/slot-limit).
    slot_limit: usize,
}

/// The job runner (Go `Runner`). Build it with [`Runner::new`], set the
/// optional collaborators, and share it as an `Arc`.
pub struct Runner {
    pub cfg: Config,
    pub pool: PgPool,
    pub backend: Arc<dyn Backend>,
    pub caps: BackendCaps,
    pub secrets: Option<Arc<dyn SecretReader>>,
    /// Saves a sign-in's login as the provider's secret (Go `StoreSecret`);
    /// `None` leaves sign-ins unanswered.
    pub store_secret: Option<Arc<dyn SecretStorer>>,
    /// The prompt parts of domains not ported yet (memory, learned skills,
    /// PR gates); `None` leaves those out of a chat turn's instructions.
    pub chat_sources: Option<Arc<dyn ChatContextSources>>,
    /// `None`: raw logs aren't kept.
    pub blobs: Option<Arc<dyn Blobs>>,
    /// `None`: stale uploads aren't swept.
    pub attachments: Option<Arc<dyn AttachmentStore>>,
    /// Moves workflow runs on when a step ends; `None` leaves that to the API.
    pub workflows: Option<Arc<WorkflowEngine>>,
    /// Captures pre-turn snapshots for chat turns; `None` captures nothing.
    pub checkpoints: Option<Arc<dyn PreTurnCheckpoints>>,
    /// Starts and settles scheduled tasks; `None` leaves them idle.
    pub scheduled: Option<runs::Service>,
    /// Resolves a chat message's canvas context refs when a turn is prepared;
    /// the default has no canvas domain (Go reads it directly).
    pub chat_refs: runs::chatrefs::ChatRefs,
    /// Streams ephemeral chat deltas and run events over /events.
    pub events: Option<Arc<dyn EventPublisher>>,
    /// Records which skill playbooks turns read; `None` records nothing.
    pub skill_usage: Option<Arc<dyn SkillUsageRecorder>>,
    /// Publishes a chat turn's settled design drafts (a stand-in for Go's
    /// designs service); `None` leaves them to be published when opened.
    pub design_drafts: Option<Arc<dyn DesignDraftPublisher>>,
    /// Starts voicing a spoken turn's reply (a stand-in for Go's
    /// `preSynthesizeReply`); `None` voices replies only when asked.
    pub reply_voicer: Option<Arc<dyn ReplyVoicer>>,
    /// Makes images in-process with the Gemini API (a stand-in for Go's
    /// `media.Service`); `None` fails Gemini image jobs and workflow steps
    /// as not configured, as Go does without one.
    pub media: Option<Arc<dyn ImageMedia>>,
    /// Recalls context for a chat turn (a stand-in for Go's `Semantic`
    /// and the memory index); `None` leaves Auto-RAG off, as in Go.
    pub recall: Option<Arc<dyn TurnRecall>>,
    /// GitHub for push staging and chat checkpoints (a stand-in for Go's
    /// `pushreq`, see `push_staging.rs`); `None`: nothing auto-ships, draft
    /// pull requests aren't promoted and checkpoints aren't checked against
    /// pull requests.
    pub push_github: Option<Arc<dyn PushGitHub>>,
    /// Optional override for host-side git staging and checkpoints on the
    /// microVM backend (`microvm_git.rs`); `None` uses
    /// `Runner::stage_on_host` and `Runner::push_checkpoint_on_host` directly.
    pub host_git: Option<Arc<dyn HostGitPusher>>,
    /// Opens local model providers' stored API keys for in-process local
    /// turns (Go reads it off `Secrets.(*secrets.Service).Box`); `None`
    /// can't resolve a provider that stores one.
    pub secret_box: Option<Arc<vesper_core::secrets::SecretBox>>,
    /// The code-graph index PR gates read (a stand-in for Go's
    /// `resolveCodeGraphIndex` and `prgates.CheckUnwiredExports`); `None`
    /// skips `no_unwired_exports` and finds no affected tests.
    pub pr_gate_code_graph: Option<Arc<dyn PrGateCodeGraph>>,
    /// The code-graph index and query engine the in-turn worker calls
    /// (a stand-in for the unported `codegraph` package); `None` fails
    /// symbol/index queries as unconfigured while grep still runs without
    /// symbol enrichment.
    pub code_graph: Option<Arc<dyn CodeGraphEngine>>,
    /// Backs committed work up as a draft PR before slow PR gates (a
    /// stand-in for Go's `pushreq` and the draft bundle push); `None` backs
    /// nothing up.
    pub draft_pr_backup: Option<Arc<dyn DraftPrBackup>>,
    /// Checks browser session cookies for the playground gateway (Go `auth.ValidSession`).
    pub playground_auth: Option<Arc<dyn PlaygroundAuth>>,
    /// Optional override for the gateway port pool used by dev-workspace and
    /// Step Into Run terminal handlers; `None` falls back to `playground_host()`.
    pub terminal_ports: Option<Arc<dyn TerminalPorts>>,
    /// Session cookie validator for terminal WebSocket upgrades.
    pub terminal_auth: Option<Arc<dyn TerminalAuth>>,
    /// Executes IMAP folder moves for triaged mail (a stand-in for Go's
    /// `mail.Service` / `mail.Client.MoveByUID`); `None` leaves moves to the
    /// mail poller.
    pub mail_mover: Option<Arc<dyn MailMover>>,
    /// Runs after a heartbeat succeeds.
    pub on_heartbeat: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Resolves a nixpkgs channel to its latest Hydra-built commit for
    /// workspaces with auto-update on (Go `NixpkgsResolver`); `None` never
    /// advances a pin.
    pub nixpkgs_resolver: Option<Arc<dyn ChannelResolver>>,
    /// The clock nixpkgs refreshes and cache sweeps read (Go `NixpkgsNow`);
    /// `None` is the system clock.
    pub nixpkgs_now: Option<Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>>,
    /// How old a host Nix cache entry may get before the hourly sweep evicts
    /// it: `None` is `DEFAULT_NIX_CACHE_MAX_AGE`, `Some(ZERO)` turns the age
    /// limit off (Go's zero and negative `NixCacheMaxAge`).
    pub nix_cache_max_age: Option<Duration>,
    /// The host Nix cache's size budget: `None` is
    /// `DEFAULT_NIX_CACHE_MAX_BYTES`, `Some(0)` turns it off.
    pub nix_cache_max_bytes: Option<u64>,
    /// Coordinates exclusive per-chat leases held by attached local runners
    /// (`vesper-tui --local`); `None` disables local-lease skip checks.
    pub local_leases: Option<Arc<vesper_realtime::local_lease::LocalLeaseCoordinator>>,

    slots: Mutex<Slots>,
    /// Model listings in flight (capped by `tick_model_listings`).
    pub(crate) listings: AtomicI32,
    /// Usage checks in flight (capped by `tick_usage_checks`).
    pub(crate) usage_checks: AtomicI32,
    /// War Room deliberations in flight (capped by `tick_war_rooms`).
    pub(crate) war_rooms: AtomicI32,
    /// Ended runs whose workspace is on the other backend, so they don't
    /// crowd this runner's sweeps. Only a sweep touches it (one at a time).
    pub(crate) other_backend: Mutex<Vec<Uuid>>,
    pub(crate) wg: WaitGroup,
    /// Keeps `run` to one fast sweep in flight.
    sweeping: AtomicBool,
    /// Keeps `run` to one GC sweep in flight.
    gc_sweeping: AtomicBool,
    /// Keeps `run` to one scheduled tick in flight off the poll loop.
    scheduling: AtomicBool,
    /// Whether the Postgres LISTEN connection is up, so `run` can back off
    /// to the idle poll.
    listener_up: AtomicBool,
    /// Serialises worktree creation, merges and removal per workspace within
    /// this process (`wt_lock`).
    wt_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Generated repo maps by repository and commit (`repomap.rs`).
    pub(crate) repo_maps: RepoMapCache,
    /// Parked warm harness sessions (`warm_session.rs`).
    pub(crate) warm_sessions: Arc<WarmSessionPool>,
    /// Passing per-command Tier 2 PR gate results across turns (Go
    /// `prGateHist`).
    pub(crate) pr_gate_hist: PrGateCommandCache,
    /// Commit-keyed LRU cache of base code-graph indexes (`codegraph_worker.rs`).
    pub(crate) code_graph_cache: CodeGraphCache,
    /// Active playground gateway and port pool (`playgrounds.rs`).
    pub(crate) playgrounds: Mutex<Option<Arc<PlaygroundHost>>>,
    /// Keeps runner cache jobs to one drain at a time (`vm_deps.rs`).
    pub(crate) cache_job_busy: AtomicBool,
    /// Keeps nixpkgs pin refreshes to one at a time (`vm_deps.rs`).
    pub(crate) nixpkgs_refreshing: AtomicBool,
    /// When the last host Nix cache LRU sweep ran, in Unix nanoseconds (0:
    /// never).
    pub(crate) last_nix_lru_at: AtomicI64,
    /// Keeps Step Into Run actions/polls to one in flight (`step_into_run.rs`).
    pub(crate) chat_dev_busy: AtomicBool,
    /// Last Unix second attached chat dev sessions were refreshed (`step_into_run.rs`).
    pub(crate) chat_dev_poll_at: AtomicI64,
}

/// What a run's work needs to know about it (Go `runCtx`). The fields of
/// unported files (`isolateGit`) come with them.
#[derive(Clone)]
pub struct RunCtx {
    pub run: Run,
    pub label: String,
    pub title: String,
    pub repo_url: Option<String>,
    pub default_branch: String,
    pub agent: Agent,
    pub spec: Resolved,
    pub chat_repo_at_start: Option<String>,
    /// Set once a chat turn knows its chat (nil otherwise).
    pub chat_id: Uuid,
    pub streamer: Option<ChatDeltaStreamer>,
    pub skill_reads: Option<Arc<SkillReadTracker>>,
    /// The turn's services and Docker API once the turn has started them
    /// (Go `runCtx.turnEnv`).
    pub turn_env: Option<Arc<TurnEnvironment>>,
    /// Passing Tier 2 results of this turn's run_pr_gates, for its push
    /// staging (Go `runCtx.prGateCache`).
    pub pr_gate_cache: Option<Arc<PrGateTier2Cache>>,
    /// How many consecutive pr_gate_remediation turns end at this one (Go
    /// `runCtx.remediationAttempt`).
    pub remediation_attempt: i32,
}

impl RunCtx {
    pub fn caller(&self) -> Caller {
        Caller {
            agent: self.agent.clone(),
            token_id: Uuid::nil(),
            kind: "run".into(),
            run_id: Some(self.run.id),
        }
    }
}

/// One encoded run event waiting for a batch write.
#[derive(Clone, Debug)]
pub struct PendingRunEvent {
    pub typ: String,
    pub payload: Vec<u8>,
}

/// Wakes the run loop without blocking (Go `signalNonBlocking`).
fn signal(tx: &mpsc::Sender<()>) {
    let _ = tx.try_send(());
}

/// Which loops a notification wakes: (tick, schedule, slot limit).
pub fn classify_runner_notify(channel: &str, payload: &str) -> (bool, bool, bool) {
    if channel == "vesper_work" {
        return match payload {
            "sign_in" | "model_listing" | "usage_check" | "war_room" | "skill_mining" => {
                (true, false, false)
            }
            "scheduled_task" => (false, true, false),
            "slot_limit" => (false, false, true),
            _ => (false, false, false),
        };
    }
    #[derive(serde::Deserialize)]
    struct P {
        #[serde(default, rename = "type")]
        typ: String,
    }
    let Ok(p) = serde_json::from_str::<P>(payload) else {
        return (false, false, false);
    };
    match p.typ.as_str() {
        "run.updated" => (true, true, false),
        "chat.updated" | "playground.updated" => (true, false, false),
        _ => (false, false, false),
    }
}

/// Whether a `vesper_changes` payload wakes the runner's tick.
pub fn should_wake_runner(payload: &str) -> bool {
    classify_runner_notify("vesper_changes", payload).0
}

/// Removes secret values from text shown to people.
pub fn redact(s: &str, env: &HashMap<String, String>) -> String {
    let mut s = s.to_string();
    for v in env.values() {
        if v.len() >= 6 {
            s = s.replace(v.as_str(), "[redacted]");
        }
    }
    s
}

/// The first 8 characters of a UUID, as Go's `id.String()[:8]`.
pub fn short_id(id: Uuid) -> String {
    let mut s = id.to_string();
    s.truncate(8);
    s
}

/// A ticker that skips the immediate first tick and delays after a stall,
/// like Go's `time.Ticker`.
fn ticker(period: Duration) -> tokio::time::Interval {
    let mut t = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    t
}

impl Runner {
    pub fn new(cfg: Config, pool: PgPool, backend: Arc<dyn Backend>) -> Runner {
        Runner {
            cfg,
            pool,
            backend,
            caps: BackendCaps::default(),
            secrets: None,
            store_secret: None,
            chat_sources: None,
            blobs: None,
            attachments: None,
            workflows: None,
            checkpoints: None,
            scheduled: None,
            chat_refs: runs::chatrefs::ChatRefs::default(),
            events: None,
            skill_usage: None,
            design_drafts: None,
            reply_voicer: None,
            media: None,
            recall: None,
            push_github: None,
            host_git: None,
            secret_box: None,
            pr_gate_code_graph: None,
            code_graph: None,
            draft_pr_backup: None,
            playground_auth: None,
            terminal_ports: None,
            terminal_auth: None,
            mail_mover: None,
            on_heartbeat: None,
            nixpkgs_resolver: None,
            nixpkgs_now: None,
            nix_cache_max_age: None,
            nix_cache_max_bytes: None,
            local_leases: None,
            slots: Mutex::new(Slots::default()),
            listings: AtomicI32::new(0),
            usage_checks: AtomicI32::new(0),
            war_rooms: AtomicI32::new(0),
            other_backend: Mutex::new(Vec::new()),
            wg: WaitGroup::default(),
            sweeping: AtomicBool::new(false),
            gc_sweeping: AtomicBool::new(false),
            scheduling: AtomicBool::new(false),
            listener_up: AtomicBool::new(false),
            wt_locks: Mutex::new(HashMap::new()),
            repo_maps: RepoMapCache::default(),
            warm_sessions: Arc::default(),
            pr_gate_hist: PrGateCommandCache::default(),
            code_graph_cache: CodeGraphCache::default(),
            playgrounds: Mutex::new(None),
            cache_job_busy: AtomicBool::new(false),
            nixpkgs_refreshing: AtomicBool::new(false),
            last_nix_lru_at: AtomicI64::new(0),
            chat_dev_busy: AtomicBool::new(false),
            chat_dev_poll_at: AtomicI64::new(0),
        }
    }

    /// Attaches the shared [`vesper_realtime::local_lease::LocalLeaseCoordinator`]
    /// so the microVM runner skips chat turns currently leased by a local runner.
    pub fn with_local_leases(
        mut self,
        local_leases: Arc<vesper_realtime::local_lease::LocalLeaseCoordinator>,
    ) -> Self {
        self.local_leases = Some(local_leases);
        self
    }

    /// Configures scheduled-task execution on this runner (primarily for
    /// standalone runner tests; `AppWorkers` owns control-plane scheduling in
    /// `vesper serve` and `vesper app`).
    pub fn with_scheduled(mut self, scheduled: runs::Service) -> Self {
        self.scheduled = Some(scheduled);
        self
    }

    /// Configures workflow advancement on this runner (primarily for standalone
    /// runner tests; `AppWorkers` owns control-plane orchestration in `vesper serve`
    /// and `vesper app`).
    pub fn with_workflows(mut self, workflows: Arc<WorkflowEngine>) -> Self {
        self.workflows = Some(workflows);
        self
    }

    /// Returns `true` when an attached local runner (`vesper-tui --local`)
    /// currently holds an active lease for `chat_id`.
    pub fn is_locally_leased(&self, chat_id: Uuid) -> bool {
        self.local_leases
            .as_ref()
            .is_some_and(|leases| leases.has_active_lease(chat_id))
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs and turns this runner is executing.
    pub fn active(&self) -> usize {
        self.slots().active
    }

    /// The run lifecycle service tools are checked against.
    pub fn runs_service(&self) -> runs::Service {
        if let Some(s) = &self.scheduled {
            return s.clone();
        }
        let mut s = runs::Service::new(self.pool.clone());
        s.secrets = self.secrets.clone();
        s.require_harness_key = self.cfg.require_harness_key;
        if self.cfg.require_harness_key {
            s.plan_models = Some(
                Arc::new(crate::chatmodels::QueuedListings::new(self.pool.clone()))
                    .plan_models_fn(),
            );
        }
        s.poll = self.cfg.tool_approval_poll;
        s.chat_refs = self.chat_refs.clone();
        s
    }

    /// The (active, idle) poll intervals.
    pub fn poll_intervals(&self) -> (Duration, Duration) {
        let mut active = self.cfg.poll;
        let mut idle = self.cfg.idle_poll;
        if active.is_zero() {
            active = DEFAULT_ACTIVE_POLL;
            if idle.is_zero() {
                idle = DEFAULT_IDLE_POLL;
            }
        } else if idle.is_zero() {
            idle = active;
        }
        (active, idle)
    }

    /// Polls fast while LISTEN is down or anything is in flight.
    pub fn next_poll_interval(&self, active: Duration, idle: Duration) -> Duration {
        if !self.listener_up.load(Ordering::SeqCst) {
            return active;
        }
        let busy = self.active() > 0;
        if busy
            || self.listings.load(Ordering::SeqCst) > 0
            || self.usage_checks.load(Ordering::SeqCst) > 0
            || self.war_rooms_in_flight()
        {
            return active;
        }
        idle
    }

    #[cfg(test)]
    pub(crate) fn set_listener_up(&self, up: bool) {
        self.listener_up.store(up, Ordering::SeqCst);
    }

    /// Polls until `cancel` fires. In-flight processes are killed on exit;
    /// their turns run again when a runner starts (the harness resumes).
    pub async fn run(self: &Arc<Self>, cancel: CancellationToken) -> Result<(), AppError> {
        let ctx = Ctx::new(cancel);
        let (active_poll, idle_poll) = self.poll_intervals();
        self.recover(&ctx).await?;
        // Hydrate the nixpkgs pin before booting spares, then kick off the
        // async bootstrap.
        self.sync_nixpkgs_rev_from_db(&ctx).await;
        if let Some(w) = &self.caps.spares {
            w.warm_spares(); // after recover, which clears spares a previous runner left
        }
        self.refresh_nixpkgs_async(&ctx);
        self.expire_model_listings(&ctx).await;
        self.serve_playgrounds(&ctx).await;
        self.init_chat_dev_sessions(&ctx).await;
        let mut beat = ticker(HEARTBEAT_INTERVAL);
        let mut sweep = ticker(FAST_SWEEP_INTERVAL);
        let mut gc_sweep = ticker(GC_SWEEP_INTERVAL);
        let mut schedule = ticker(SCHEDULE_INTERVAL);
        let (wake_tx, mut wake) = mpsc::channel::<()>(1);
        let (schedule_wake_tx, mut schedule_wake) = mpsc::channel::<()>(1);
        let (slot_limit_wake_tx, mut slot_limit_wake) = mpsc::channel::<()>(1);
        {
            self.wg.add();
            let r = Arc::clone(self);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                r.listen_for_work(&ctx, wake_tx, schedule_wake_tx, slot_limit_wake_tx)
                    .await;
                r.wg.done();
            });
        }
        self.heartbeat(&ctx).await;
        // Before waiting on the ticker: anything missed while Vesper was off
        // runs once now.
        self.schedule_tick_async(&ctx);
        let poll = tokio::time::sleep(self.next_poll_interval(active_poll, idle_poll));
        tokio::pin!(poll);
        loop {
            tokio::select! {
                () = ctx.cancel.cancelled() => {
                    self.warm_sessions.close_all().await;
                    self.wg.wait().await;
                    let _ = tokio::time::timeout(
                        CONTROL_TIMEOUT,
                        qr::delete_runner(&self.pool, &self.cfg.id),
                    )
                    .await;
                    return Ok(());
                }
                _ = beat.tick() => self.heartbeat(&ctx).await,
                Some(()) = slot_limit_wake.recv() => self.refresh_slot_limit(&ctx).await,
                _ = sweep.tick() => {
                    // Off this loop: a sweep runs checkpoint pushes, and while
                    // one is slow nothing would be claimed and no heartbeat
                    // sent. One at a time.
                    if self.sweeping.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        self.wg.add();
                        let r = Arc::clone(self);
                        let ctx = ctx.clone();
                        tokio::spawn(async move {
                            r.sweep_fast(&ctx).await;
                            r.sweeping.store(false, Ordering::SeqCst);
                            r.wg.done();
                        });
                    }
                }
                _ = gc_sweep.tick() => {
                    if self.gc_sweeping.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        self.wg.add();
                        let r = Arc::clone(self);
                        let ctx = ctx.clone();
                        tokio::spawn(async move {
                            r.sweep_gc(&ctx).await;
                            r.gc_sweeping.store(false, Ordering::SeqCst);
                            r.wg.done();
                        });
                    }
                }
                () = &mut poll => {
                    self.tick(&ctx).await;
                    poll.as_mut().reset(tokio::time::Instant::now() + self.next_poll_interval(active_poll, idle_poll));
                }
                Some(()) = wake.recv() => {
                    self.tick(&ctx).await;
                    poll.as_mut().reset(tokio::time::Instant::now() + self.next_poll_interval(active_poll, idle_poll));
                }
                _ = schedule.tick() => self.schedule_tick_async(&ctx),
                Some(()) = schedule_wake.recv() => self.schedule_tick_async(&ctx),
            }
        }
    }

    /// Wakes `run` as soon as Postgres notifies a run, chat or background
    /// work change, letting the fallback poll back off while idle.
    async fn listen_for_work(
        &self,
        ctx: &Ctx,
        wake: mpsc::Sender<()>,
        schedule_wake: mpsc::Sender<()>,
        slot_limit_wake: mpsc::Sender<()>,
    ) {
        while !ctx.is_cancelled() {
            self.listen_once(ctx, &wake, &schedule_wake, &slot_limit_wake)
                .await;
            self.listener_up.store(false, Ordering::SeqCst);
            tokio::select! {
                () = ctx.cancel.cancelled() => return,
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    async fn listen_once(
        &self,
        ctx: &Ctx,
        wake: &mpsc::Sender<()>,
        schedule_wake: &mpsc::Sender<()>,
        slot_limit_wake: &mpsc::Sender<()>,
    ) {
        // PgListener holds its own connection, never one of the general
        // pool's, and closes it when dropped.
        let connected = tokio::select! {
            l = async {
                let mut l = PgListener::connect_with(&self.pool).await?;
                l.listen_all(["vesper_changes", "vesper_work"]).await?;
                Ok::<_, sqlx::Error>(l)
            } => l,
            () = ctx.cancel.cancelled() => return,
        };
        let Ok(mut listener) = connected else { return };
        self.listener_up.store(true, Ordering::SeqCst);
        // Recover any work queued before LISTEN took effect.
        signal(wake);
        loop {
            let n = tokio::select! {
                n = listener.try_recv() => n,
                () = ctx.cancel.cancelled() => break,
            };
            // `None` is a lost connection: reconnect from scratch, which
            // wakes the loop to catch up on what was missed.
            let Ok(Some(n)) = n else { break };
            let (tick, sched, slot_limit) = classify_runner_notify(n.channel(), n.payload());
            if tick {
                signal(wake);
            }
            if sched {
                signal(schedule_wake);
            }
            if slot_limit {
                signal(slot_limit_wake);
            }
        }
        self.listener_up.store(false, Ordering::SeqCst);
    }

    /// Requeues work a dead runner left half-done.
    pub async fn recover(&self, ctx: &Ctx) -> Result<(), AppError> {
        if let Err(err) = self.backend.cleanup(&ctx.cancel).await {
            tracing::warn!(%err, "runner cleanup");
        }
        self.recover_war_room_sessions(ctx).await;
        self.recover_skill_mining_jobs(ctx).await;
        self.reconcile(ctx).await
    }

    /// Gives a run left running with no turn (`stranded_runs`) a turn that
    /// continues its session; otherwise it would hold its agent's slot
    /// forever and every later run of that agent would stay queued.
    pub(crate) async fn resume_stranded(&self) -> Result<(), AppError> {
        let ids = qr::stranded_runs(&self.pool, Some(&self.cfg.id))
            .await
            .map_err(db)?;
        for id in ids {
            let resumed = async {
                let mut tx = self.pool.begin().await.map_err(db)?;
                let run = one(qs::lock_run(&mut *tx, id).await)?;
                if run.state == "running"
                    && !qr::has_pending_turn(&mut *tx, id).await.map_err(db)?
                {
                    one(
                        qs::start_turn(&mut *tx, id, "resume", STRANDED_RESUME_MESSAGE, None).await,
                    )?;
                    qs::add_run_event(
                        &mut *tx,
                        id,
                        "lifecycle",
                        &json!({"state": "stranded_resumed", "runner": self.cfg.id}),
                    )
                    .await
                    .map_err(db)?;
                }
                tx.commit().await.map_err(db)
            };
            if let Err(err) = resumed.await {
                return Err(AppError::internal(format!(
                    "resume stranded run {id}: {err}"
                )));
            }
        }
        Ok(())
    }

    /// Starts `tick_scheduled` off the main loop so a long-running custom
    /// app tool sync never stalls heartbeats or polling.
    fn schedule_tick_async(self: &Arc<Self>, ctx: &Ctx) {
        if self.scheduled.is_none()
            || self
                .scheduling
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        self.wg.add();
        let r = Arc::clone(self);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            r.tick_scheduled(&ctx).await;
            r.scheduling.store(false, Ordering::SeqCst);
            r.wg.done();
        });
    }

    /// Starts scheduled tasks that are due and records runs that have ended.
    pub async fn tick_scheduled(&self, ctx: &Ctx) {
        let Some(s) = &self.scheduled else { return };
        if let Err(err) = s.run_due_scheduled(&ctx.cancel).await
            && !ctx.is_cancelled()
        {
            tracing::error!(%err, "start scheduled tasks");
        }
        if let Err(err) = cancellable(ctx, s.settle_scheduled()).await
            && !ctx.is_cancelled()
        {
            tracing::error!(%err, "settle scheduled tasks");
        }
    }

    /// Registers this runner (or refreshes its row), then reads its slot
    /// limit.
    pub async fn heartbeat(&self, ctx: &Ctx) {
        let n = self.active();
        let host_dir = self
            .caps
            .host_folders
            .as_ref()
            .map(|hf| hf.host_workspaces_dir())
            .unwrap_or_default();
        let max_runs_bytes = self.max_runs_disk_bytes();
        let mut cache_stats_val = self
            .caps
            .run_deps
            .as_ref()
            .and_then(|d| serde_json::to_value(d.cache_stats()).ok());
        if let Some(storage) = self.caps.storage.clone() {
            let report =
                tokio::task::spawn_blocking(move || storage.storage_breakdown(max_runs_bytes))
                    .await
                    .ok();
            if let Some(report) = report
                && let Ok(storage_val) = serde_json::to_value(&report)
            {
                let mut obj = match cache_stats_val {
                    Some(Value::Object(map)) => map,
                    _ => serde_json::Map::new(),
                };
                obj.insert("storage".to_string(), storage_val);
                cache_stats_val = Some(Value::Object(obj));
            }
        }
        let p = qr::HeartbeatParams {
            id: self.cfg.id.clone(),
            backend: self.backend.name().to_string(),
            max_concurrent: i32::try_from(self.cfg.max_concurrent).unwrap_or(i32::MAX),
            running: i32::try_from(n).unwrap_or(i32::MAX),
            version: self.cfg.version.clone(),
            host_workspaces_dir: host_dir,
            cache_stats: cache_stats_val,
        };
        if let Err(err) = control(ctx, qr::heartbeat(&self.pool, &p)).await {
            if !ctx.is_cancelled() {
                tracing::warn!(%err, "heartbeat");
            }
            return;
        }
        if let Some(f) = &self.on_heartbeat {
            f();
        }
        self.refresh_slot_limit(ctx).await;
    }

    /// Reads the runner's slot limit; a failed read keeps the last known cap
    /// (it must not lift a thermal cap).
    pub async fn refresh_slot_limit(&self, ctx: &Ctx) {
        let limit = match control(ctx, qr::runner_slot_limit(&self.pool, &self.cfg.id)).await {
            Ok(Some(limit)) => limit,
            Ok(None) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(err = "no rows in result set", "read slot limit");
                }
                return;
            }
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(%err, "read slot limit");
                }
                return;
            }
        };
        self.slots().slot_limit = limit.map_or(0, |l| usize::try_from(l).unwrap_or(0));
    }

    /// How many runs this runner takes at once right now: its
    /// `max_concurrent`, or a lower slot limit while one is set. Work already
    /// running over a new cap finishes; nothing more is claimed until below.
    pub fn capacity(&self) -> usize {
        Self::capacity_of(&self.slots(), self.cfg.max_concurrent)
    }

    fn capacity_of(s: &Slots, max: usize) -> usize {
        if s.slot_limit > 0 && s.slot_limit < max {
            s.slot_limit
        } else {
            max
        }
    }

    pub(crate) fn slot(&self) -> bool {
        let mut s = self.slots();
        if s.active >= Self::capacity_of(&s, self.cfg.max_concurrent) {
            return false;
        }
        s.active += 1;
        true
    }

    fn unslot(&self) {
        self.slots().active -= 1;
    }

    pub(crate) fn release(&self) {
        self.unslot();
        self.wg.done();
    }

    /// Starts what it can: queued runs first (workspace setup), then pending
    /// turns of running runs. Work runs in tasks; [`Runner::wait`] waits.
    pub async fn tick(self: &Arc<Self>, ctx: &Ctx) {
        if let Err(err) = self.reconcile(ctx).await {
            if !ctx.is_cancelled() {
                tracing::warn!(%err, "reconcile runner work");
            }
            return;
        }
        Box::pin(self.tick_sign_ins(ctx)).await;
        Box::pin(self.tick_model_listings(ctx)).await;
        Box::pin(self.tick_usage_checks(ctx)).await;
        Box::pin(self.resume_held(ctx)).await;
        Box::pin(self.tick_playgrounds(ctx)).await;
        Box::pin(self.tick_chat_dev_session(ctx)).await;
        Box::pin(self.tick_vm_dependencies(ctx)).await;
        Box::pin(self.tick_runner_cache_jobs(ctx)).await;
        Box::pin(self.tick_war_rooms(ctx)).await;
        while self.slot() {
            let token = Uuid::new_v4();
            let expires = Utc::now() + chrono::Duration::seconds(EXECUTION_TTL.as_secs() as i64);
            let claimed = control(
                ctx,
                qr::claim_queued_run(&self.pool, Some(&self.cfg.id), Some(token), Some(expires)),
            )
            .await;
            let run = match claimed {
                Ok(Some(run)) => run,
                Ok(None) => {
                    self.unslot();
                    break;
                }
                Err(err) => {
                    self.unslot();
                    if !ctx.is_cancelled() {
                        tracing::error!(%err, "claim run");
                    }
                    break;
                }
            };
            self.wg.add();
            let r = Arc::clone(self);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                let (id, token, expires) = (run.id, run.execution_token, run.execution_expires_at);
                let w = Arc::clone(&r);
                Box::pin(r.execute(&ctx, id, false, token, expires, |ctx| {
                    Box::pin(async move {
                        w.start(&ctx, run).await;
                    })
                }))
                .await;
                r.release();
            });
        }
        while self.slot() {
            let token = Uuid::new_v4();
            let expires = Utc::now() + chrono::Duration::seconds(EXECUTION_TTL.as_secs() as i64);
            let claimed = control(
                ctx,
                qr::claim_pending_turn(&self.pool, Some(&self.cfg.id), Some(token), Some(expires)),
            )
            .await;
            let turn = match claimed {
                Ok(Some(turn)) => turn,
                Ok(None) => {
                    self.unslot();
                    break;
                }
                Err(err) => {
                    self.unslot();
                    if !ctx.is_cancelled() {
                        tracing::error!(%err, "claim turn");
                    }
                    break;
                }
            };
            self.wg.add();
            let r = Arc::clone(self);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                let (id, token, expires) =
                    (turn.id, turn.execution_token, turn.execution_expires_at);
                let w = Arc::clone(&r);
                Box::pin(r.execute(&ctx, id, true, token, expires, |ctx| {
                    Box::pin(async move {
                        w.turn(&ctx, turn).await;
                    })
                }))
                .await;
                r.release();
            });
        }
        // Run ready skill-mining jobs only after live runs and turns have
        // claimed slots.
        Box::pin(self.process_skill_mining(ctx)).await;
    }

    /// Waits until in-flight work finishes.
    pub async fn wait(&self) {
        self.wg.wait().await;
    }

    /// Locks the run (NOWAIT) and loads what its work needs.
    pub async fn load(&self, run_id: Uuid) -> Result<RunCtx, AppError> {
        let run = one(qr::lock_run_no_wait(&self.pool, run_id).await)?;
        let mut chat_repo_at_start = None;
        let mut chat_id = Uuid::nil();
        let (label, title) = if is_chat_purpose(&run.purpose) {
            let chat = one(qc::chat_session_for_run(&self.pool, Some(run.id)).await)?;
            chat_id = chat.id;
            let selected = if run.purpose == PURPOSE_CHAT {
                chat.repo_url.clone().unwrap_or_default()
            } else {
                String::new()
            };
            chat_repo_at_start = Some(selected);
            (format!("CHAT-{}", short_id(chat.id)), chat.title)
        } else if run.purpose == PURPOSE_RESEARCH {
            let job = one(qres::research_job_for_run(&self.pool, run.id).await)?;
            (format!("RES-{}", short_id(job.id)), job.title)
        } else if run.purpose == PURPOSE_LEARNING {
            let course = one(qr::learning_course_for_run(&self.pool, run.id).await)?;
            (format!("LRN-{}", short_id(course.id)), course.topic)
        } else if run.purpose == PURPOSE_WORKFLOW {
            let wf = one(qw::workflow_run_for_agent_run(&self.pool, Some(run.id)).await)?;
            (format!("WF-{}", short_id(wf.id)), wf.name)
        } else {
            (format!("RUN-{}", short_id(run.id)), String::new())
        };
        let agent = one(qr::get_agent(&self.pool, run.agent_id, run.workspace_id).await)?;
        let spec = runs::spec(&run).map_err(AppError::internal)?;
        let (repo_url, default_branch) = match &spec.repository {
            Some(r) => (r.url.clone(), r.default_branch.clone()),
            None => (None, String::new()),
        };
        Ok(RunCtx {
            run,
            label,
            title,
            repo_url,
            default_branch,
            agent,
            spec,
            chat_repo_at_start,
            chat_id,
            streamer: None,
            skill_reads: None,
            turn_env: None,
            pr_gate_cache: None,
            remediation_attempt: 0,
        })
    }

    /// Checks a turn's tool calls against the run's frozen definition.
    pub fn policy_check(&self, c: &RunCtx) -> PolicyFn {
        self.policy_check_for(c, None)
    }

    /// [`Runner::policy_check`] against `spec` instead (in-turn subagents).
    pub fn policy_check_with_spec(&self, c: &RunCtx, spec: Resolved) -> PolicyFn {
        self.policy_check_for(c, Some(spec))
    }

    fn policy_check_for(&self, c: &RunCtx, spec: Option<Resolved>) -> PolicyFn {
        let svc = Arc::new(self.runs_service());
        let caller = Arc::new(c.caller());
        let spec = spec.map(Arc::new);
        let wait = self.cfg.tool_approval_wait();
        Arc::new(move |tool, input| {
            let svc = Arc::clone(&svc);
            let caller = Arc::clone(&caller);
            let spec = spec.clone();
            Box::pin(async move {
                let check = ToolCheck { tool, input, wait };
                let d = match &spec {
                    Some(spec) => svc.check_tool_with_spec(&caller, spec, &check).await,
                    None => svc.check_tool(&caller, &check).await,
                };
                match d {
                    Ok(d) if d.decision == "allow" => PolicyDecision::Allow,
                    Ok(d) => PolicyDecision::Deny(d.reason),
                    Err(_) => PolicyDecision::Deny("Vesper tool policy check failed".into()),
                }
            })
        })
    }

    /// Adds to a run's cumulative phase timings. Best-effort, with its own
    /// deadline so a shutting-down runner still records the phase.
    pub async fn add_timing(&self, run_id: Uuid, setup: Duration, harness: Duration) {
        let r = tokio::time::timeout(
            CONTROL_TIMEOUT,
            qs::add_run_timing(
                &self.pool,
                run_id,
                i64::try_from(setup.as_millis()).unwrap_or(i64::MAX),
                i64::try_from(harness.as_millis()).unwrap_or(i64::MAX),
            ),
        )
        .await;
        match r {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(run = %run_id, %err, "record timing"),
            Err(_) => {
                tracing::warn!(run = %run_id, err = "context deadline exceeded", "record timing")
            }
        }
    }

    /// Records a run event.
    pub async fn event(&self, ctx: &Ctx, run_id: Uuid, typ: &str, payload: Value) {
        let b = serde_json::to_vec(&payload).unwrap_or_default();
        self.event_json(ctx, run_id, typ, &b).await;
    }

    /// Records an event whose payload is already encoded.
    pub async fn event_json(&self, ctx: &Ctx, run_id: Uuid, typ: &str, b: &[u8]) {
        let payload: Value = serde_json::from_slice(b).unwrap_or(Value::Null);
        let r = cancellable(ctx, async {
            qs::add_run_event(&self.pool, run_id, typ, &payload)
                .await
                .map_err(db)
        })
        .await;
        if let Err(err) = r
            && !ctx.is_cancelled()
        {
            tracing::warn!(run = %run_id, %err, "run event");
        }
    }

    /// Records a batch of encoded events in order.
    pub async fn events_json(&self, ctx: &Ctx, run_id: Uuid, evs: &[PendingRunEvent]) {
        match evs {
            [] => {}
            [ev] => self.event_json(ctx, run_id, &ev.typ, &ev.payload).await,
            _ => {
                let types: Vec<String> = evs.iter().map(|e| e.typ.clone()).collect();
                let payloads: Vec<String> = evs
                    .iter()
                    .map(|e| {
                        if e.payload.is_empty() {
                            "{}".to_string()
                        } else {
                            String::from_utf8_lossy(&e.payload).into_owned()
                        }
                    })
                    .collect();
                if let Err(err) = control(
                    ctx,
                    qs::add_run_events(&self.pool, run_id, &types, &payloads),
                )
                .await
                    && !ctx.is_cancelled()
                {
                    tracing::warn!(run = %run_id, count = evs.len(), %err, "run events");
                }
            }
        }
    }

    /// Writes streamed events in batches: at most 64 events or 512 KiB at a
    /// time, or whatever arrived within 50ms. Closing `rx` flushes the rest,
    /// even once `ctx` is cancelled.
    pub async fn flush_run_events(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        mut rx: mpsc::UnboundedReceiver<PendingRunEvent>,
    ) {
        let mut buf: Vec<PendingRunEvent> = Vec::new();
        let mut buffered = 0usize;
        let mut timer: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
        loop {
            let due = async {
                match timer.as_mut() {
                    Some(t) => t.as_mut().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                ev = rx.recv() => match ev {
                    None => {
                        self.flush_batch(&ctx.without_cancel(), run_id, &mut buf).await;
                        return;
                    }
                    Some(ev) => {
                        buffered += ev.payload.len();
                        buf.push(ev);
                        if buf.len() >= RUN_EVENT_BATCH_MAX_EVENTS || buffered >= RUN_EVENT_BATCH_MAX_BYTES {
                            timer = None;
                            self.flush_batch(ctx, run_id, &mut buf).await;
                            buffered = 0;
                        } else if timer.is_none() {
                            timer = Some(Box::pin(tokio::time::sleep(RUN_EVENT_BATCH_FLUSH_WAIT)));
                        }
                    }
                },
                () = due => {
                    timer = None;
                    self.flush_batch(ctx, run_id, &mut buf).await;
                    buffered = 0;
                }
            }
        }
    }

    async fn flush_batch(&self, ctx: &Ctx, run_id: Uuid, buf: &mut Vec<PendingRunEvent>) {
        if buf.is_empty() {
            return;
        }
        self.events_json(ctx, run_id, buf).await;
        buf.clear();
    }

    /// Finishes a run the runner had to stop (a failure or a guard), with a
    /// timeline entry and, when its work is safe, the workspace removed.
    pub async fn end(&self, ctx: &Ctx, c: &RunCtx, state: &str, outcome: &str, _verb: &str) {
        if is_chat_purpose(&c.run.purpose) {
            self.fail_chat(ctx, c, outcome).await;
            return;
        }
        let ended = cancellable(ctx, async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let run = one(qs::lock_run(&mut *tx, c.run.id).await)?;
            if !runs::TERMINAL.contains(&run.state.as_str()) {
                one(qs::set_run_state(&mut *tx, run.id, state, None, Some(outcome)).await)?;
                qr::drop_pending_turns(&mut *tx, run.id).await.map_err(db)?;
                qs::expire_run_approvals(&mut *tx, run.id)
                    .await
                    .map_err(db)?;
                qs::add_run_event(
                    &mut *tx,
                    run.id,
                    "lifecycle",
                    &json!({"state": state, "reason": outcome}),
                )
                .await
                .map_err(db)?;
                runs::recompute_agent_status(&mut tx, run.agent_id)
                    .await
                    .map_err(db)?;
            }
            tx.commit().await.map_err(db)
        })
        .await;
        if let Err(err) = ended {
            tracing::error!(run = %c.run.id, %err, "end run");
        }
        // Only a successful run's workspace goes: a failed or cancelled one
        // keeps its checkout (unpushed commits included) for a retry or a
        // person.
        let purpose = c.run.purpose.as_str();
        let background = Ctx::default();
        if state == "completed"
            || matches!(
                purpose,
                PURPOSE_RESEARCH | PURPOSE_WORKFLOW | PURPOSE_LEARNING
            )
        {
            self.cleanup(&background, c.run.id).await;
        }
        if self.workflows.is_some() || self.scheduled.is_some() {
            if purpose == PURPOSE_RESEARCH {
                self.advance_research(&background).await;
            }
            if matches!(purpose, PURPOSE_RESEARCH | PURPOSE_LEARNING) {
                self.advance_learning(&background).await;
            }
            if purpose == PURPOSE_WORKFLOW {
                self.advance_workflows(&background).await;
            }
        }
    }

    pub async fn advance_workflows(&self, ctx: &Ctx) {
        let Some(w) = &self.workflows else { return };
        if let Err(err) = cancellable(ctx, w.advance_all()).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "advance workflows");
        }
    }

    pub async fn advance_learning(&self, ctx: &Ctx) {
        if let Err(err) = cancellable(ctx, advance_learning_courses(&self.pool)).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "advance learning");
        }
    }

    pub async fn advance_research(&self, ctx: &Ctx) {
        if let Err(err) = cancellable(ctx, advance_research_jobs(&self.pool)).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "advance research");
        }
    }

    /// Configured physical disk budget for `StateDir/runs/` in bytes (0 = unlimited).
    pub fn max_runs_disk_bytes(&self) -> u64 {
        self.cfg
            .max_runs_disk_bytes
            .unwrap_or(super::storage::DEFAULT_MAX_RUNS_DISK_BYTES)
    }

    /// Discards a run's workspace once its work is safe. A failed checkpoint
    /// keeps the workspace; the sweep tries again until `checkpoint_retry_ttl`
    /// expires.
    pub async fn cleanup(&self, ctx: &Ctx, run_id: Uuid) {
        self.cleanup_with_policy(ctx, run_id, false).await;
    }

    /// Like [`Runner::cleanup`], but when `abandon_checkpoint` is true, records
    /// a `checkpoint_abandoned` lifecycle event and proceeds with workspace
    /// removal instead of pinning the workspace on a broken checkpoint forever.
    pub async fn cleanup_with_policy(&self, ctx: &Ctx, run_id: Uuid, abandon_checkpoint: bool) {
        if let Err(err) = self.checkpoint(ctx, run_id).await {
            if !abandon_checkpoint {
                tracing::warn!(run = %run_id, %err, "checkpoint before discarding workspace");
                return;
            }
            tracing::warn!(
                run = %run_id,
                %err,
                "checkpoint retry cap reached; abandoning checkpoint to reclaim workspace"
            );
            self.event(
                ctx,
                run_id,
                "lifecycle",
                json!({
                    "state": "checkpoint_abandoned",
                    "reason": err.to_string(),
                }),
            )
            .await;
        }
        self.stop_run_playgrounds(ctx, run_id).await;
        if let Err(err) = self
            .backend
            .remove_workspace(&ctx.cancel, &run_id.to_string())
            .await
        {
            tracing::warn!(run = %run_id, %err, "remove workspace");
            return;
        }
        let _ = cancellable(ctx, async {
            qr::set_run_workspace(&self.pool, run_id, None)
                .await
                .map_err(db)
        })
        .await;
    }

    /// Runs a script in a directory of the workspace, returning its output
    /// (stdout then stderr), exit code and any error (Go `execIn`).
    pub async fn exec_in(
        &self,
        ctx: &Ctx,
        ws: &str,
        dir: &str,
        name: &str,
        script: &str,
        env: HashMap<String, String>,
    ) -> (String, i32, Option<String>) {
        let spec = super::backend::ExecSpec {
            name: name.to_string(),
            argv: vec!["sh".into(), "-c".into(), script.to_string()],
            env,
            dir: dir.to_string(),
            ..Default::default()
        };
        match self.backend.start(&ctx.cancel, ws, spec).await {
            Ok(proc) => super::process::capture_process(ctx, proc.as_ref()).await,
            Err(err) => (String::new(), -1, Some(err.to_string())),
        }
    }

    /// Serialises git work within a workspace in this runner process; the
    /// guard releases it.
    pub async fn wt_lock(&self, ws: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.wt_locks.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(locks.entry(ws.to_string()).or_default())
        };
        lock.lock_owned().await
    }
}

#[cfg(test)]
#[path = "runner_lifecycle_tests.rs"]
mod tests;
