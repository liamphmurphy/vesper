//! Turn execution trait (`TurnExecutor`), Linux `bwrap` sandbox profile
//! (`NodeSandboxMode`), mid-turn `TurnJobRequest` handlers, and built-in
//! `ProcessTurnExecutor` for Zero-DB Plane 2 compute nodes.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::fs;
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vesper_harness::agentdef::{HarnessKind, Mode, Resolved, ResolvedScope, Source};
use vesper_harness::core::{
    Event, EventBody, ImageAttachment, Turn as HarnessTurn, Workspace as HarnessWorkspace,
};
use vesper_harness::registry;
use vesper_node_proto::gate_caps;
use vesper_node_proto::{
    ISOLATION_CONTAINED, ISOLATION_HOST, PreparedCredentialBundle, PreparedTurnSpec, RulesFileSpec,
    TurnJobKind, TurnJobRequest, TurnJobResult, normalize_isolation,
};
use vesper_node_proto::{RunnerTurnEvent, RunnerTurnUsage};

use crate::blobs::NodeCasBlobClient;
use crate::credentials::{
    ZeroizingCredentialGuard, sweep_stale_turn_scratch, validate_safe_relative_path, zeroize_bundle,
};
use crate::error::NodeError;
use crate::git::{
    capture_and_push_shadow_checkpoint, check_git_clean_worktree,
    cleanup_isolated_subagent_worktree, ensure_local_exclude_patterns, host_ssh_configured,
    prepare_isolated_subagent_worktree, prepare_repo_checkouts, refresh_origin_for_plan,
    resolve_and_push_branch, resolve_host_repo_checkouts, resolve_repo_target_dir,
    synthesize_and_cleanup_subagent_worktree,
};
use crate::redact::{redactor_for_env, redactor_for_tokens};
use crate::safe_fs;
use crate::sandbox::{
    BoundedLine, BoundedLineReader, DEFAULT_MAX_RUNTIME, PIPE_DRAIN_TIMEOUT, SandboxBinds,
    build_bwrap_argv, capture_head_tail, collect_stderr_summary, configure_agent_command,
    host_path, join_bounded, kill_group_remnants, terminate_process_group,
};
use crate::timing::TurnTimer;
use crate::turn_common::{
    GitAuthor, HarnessOutputPump, TurnRedactor, harness_usage, settled_session_id, steered_event,
    upload_transcript,
};

/// Maximum combined stdout/stderr bytes retained per PR gate check receipt.
pub const MAX_GATE_CHECK_OUTPUT_BYTES: usize = 64 * 1024;

/// Longest single harness stdout line parsed; longer ones are dropped.
const MAX_STDOUT_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Largest prompt also passed inline as `VESPER_TURN_PROMPT` (the kernel
/// rejects any single env string over 128 KiB with `E2BIG`).
const MAX_INLINE_PROMPT_ENV_BYTES: usize = 64 * 1024;

/// File in the turn's credential scratch dir holding the prompt
/// (`VESPER_TURN_PROMPT_FILE`).
const PROMPT_FILE_NAME: &str = "prompt.txt";

/// Boxed async turn execution future (`#[async_trait]`-free).
pub type BoxTurnFuture<'a> =
    Pin<Box<dyn Future<Output = Result<TurnSettlement, NodeError>> + Send + 'a>>;

/// Sandbox isolation profile used by [`ProcessTurnExecutor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeSandboxMode {
    #[default]
    Process,
    Bwrap,
    /// Host toolchains under a kernel-enforced nono policy with a per-turn
    /// egress proxy (spike; see [`crate::contained`]).
    Contained,
}

impl NodeSandboxMode {
    #[must_use]
    pub fn from_env() -> Self {
        for var in ["RUNNER_BACKEND", "VESPER_RUNNER_PROFILE"] {
            if let Ok(raw) = std::env::var(var) {
                if raw.trim().eq_ignore_ascii_case("bwrap") {
                    return Self::Bwrap;
                }
                if raw.trim().eq_ignore_ascii_case("contained") {
                    return Self::Contained;
                }
            }
        }
        Self::Process
    }
}

use crate::contained::ContainedNet;

/// The person's `$HOME` (canonical), on a host node.
fn person_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|h| std::fs::canonicalize(h).ok())
}

/// Refuses a contained process on a machine that can't enforce the policy
/// (see [`crate::contained::preflight`]).
async fn contained_preflight() -> Result<(), NodeError> {
    #[cfg(test)]
    if crate::contained::TEST_SKIP_SUPPORT_CHECK.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    crate::contained::preflight()
        .await
        .map_err(|e| NodeError::InvalidInput(format!("contained sandbox unavailable: {e}")))
}

/// Per-turn runtime handles passed into [`TurnExecutor::execute_turn`].
pub struct TurnExecutionContext {
    pub lease_id: String,
    pub spec: PreparedTurnSpec,
    pub cancel: CancellationToken,
    pub steer_rx: mpsc::UnboundedReceiver<String>,
    pub event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
}

/// Terminal settlement summary returned by a [`TurnExecutor`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnSettlement {
    pub session_id: Option<String>,
    pub exit_code: Option<i32>,
    pub usage: RunnerTurnUsage,
    pub final_text: String,
    pub checkpoint_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub checkpoint_error: Option<String>,
    pub error: Option<String>,
    /// Plan logins the turn's VM rotated, for the control plane to save.
    pub refreshed_logins: Vec<vesper_node_proto::RefreshedLogin>,
}

/// Internal result of [`ProcessTurnExecutor::run_harness_process`]: carries
/// the turn's settlement, raw transcript bytes, and the paths/directories
/// needed to collect generated images for `ImageDelivery::Collected` harnesses.
#[derive(Default)]
struct HarnessRunOutcome {
    settlement: TurnSettlement,
    transcript: Vec<u8>,
    reported_images: Vec<String>,
    harness_home: Option<PathBuf>,
    extra_tmp_dirs: Vec<PathBuf>,
}

/// Effective `$HOME` and per-turn temp directories that a harness process saw.
fn harness_collection_dirs(
    launch_env: &BTreeMap<String, String>,
) -> (Option<PathBuf>, Vec<PathBuf>) {
    let home = launch_env
        .get("HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(person_home);
    let mut tmps = Vec::new();
    for key in ["TMPDIR", "TEMP", "TMP"] {
        if let Some(dir) = launch_env.get(key).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(dir);
            if !tmps.contains(&p) {
                tmps.push(p);
            }
        }
    }
    (home, tmps)
}

/// Pluggable turn execution engine driven by [`crate::link::NodeLinkClient`].
pub trait TurnExecutor: Send + Sync + 'static {
    /// Host filesystem path of the run's checkout directory on this node, when
    /// the executor keeps workspaces directly on the host filesystem.
    fn workspace_host_path(&self, _run_id: &str) -> Option<String> {
        None
    }

    /// Drop idle processes on disconnect. Active turns still follow Node
    /// Link's existing lease recovery and event replay protocol.
    fn clear_idle_sessions(&self) {}

    /// Plan logins this node's VMs rotated in workspace `workspace_id` that
    /// the control plane hasn't been sent yet. Each is handed out once. The
    /// link sends them every heartbeat when the server saves them
    /// ([`vesper_node_proto::NODE_FEATURE_REFRESHED_LOGINS`]); otherwise they
    /// ride the next settled turn.
    fn take_refreshed_logins(&self, _workspace_id: &str) -> Vec<vesper_node_proto::RefreshedLogin> {
        Vec::new()
    }

    /// Hands back logins [`Self::take_refreshed_logins`] gave out that never
    /// reached the server. One rotated since is newer and is kept instead.
    fn return_refreshed_logins(&self, _logins: Vec<vesper_node_proto::RefreshedLogin>) {}

    /// Reads back the logins of every VM still running, so a rotation since
    /// the last periodic sync is waiting in [`Self::take_refreshed_logins`]
    /// before the link closes. The link calls it once on shutdown, ahead of
    /// its last send: VMs are stopped after the link is gone, and a login
    /// read back then has no way left to reach the server.
    fn collect_logins_before_shutdown(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }

    fn prepare_chat<'a>(&'a self, _ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
        Box::pin(async { Ok(TurnSettlement::default()) })
    }

    /// Whether this executor supports sidecar tool safety classification
    /// ([`vesper_node_proto::NODE_FEATURE_TOOL_CLASSIFIER`]).
    fn supports_tool_classifier(&self) -> bool {
        false
    }

    /// The isolations whose Plan mode turns this executor runs with their
    /// writes held by the OS, advertised as
    /// [`vesper_node_proto::plan_write_guard_capability`]. None by default:
    /// those turns then keep their read-only tools and no shell.
    fn plan_write_guard_isolations(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// Runs a tool-less sidecar classification request independent of turn `slot_limit`.
    fn classify_tool<'a>(
        &'a self,
        req: vesper_node_proto::ClassifyToolRequest,
        _cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = vesper_node_proto::ClassifyToolResult> + Send + 'a>> {
        Box::pin(async move {
            vesper_node_proto::ClassifyToolResult {
                request_id: req.request_id,
                ok: false,
                response_text: String::new(),
                model_used: req.model,
                error: Some("tool classifier not supported by this executor".to_string()),
            }
        })
    }

    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a>;

    fn execute_turn_job<'a>(
        &'a self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> Pin<Box<dyn Future<Output = TurnJobResult> + Send + 'a>> {
        let _ = (cancel, event_tx);
        Box::pin(async move {
            TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: req.kind,
                ok: false,
                result: serde_json::Value::Null,
                error: Some("turn job handler not configured".to_string()),
            }
        })
    }
}

/// Finds `name` in the `:`-separated `path` (first executable regular file wins).
#[must_use]
pub fn find_executable_on_path(name: &str, path: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    path.split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Configuration for [`ProcessTurnExecutor`].
#[derive(Debug, Clone)]
pub struct ProcessTurnExecutorConfig {
    pub data_dir: PathBuf,
    /// Optional binary overrides keyed by CLI binary name (`"claude"`, `"codex"`, `"agy"`).
    pub binary_overrides: BTreeMap<String, PathBuf>,
    /// Optional explicit command argv used when `spec.backend` is `"command"` / `"fake"`
    /// or when overriding process execution in tests.
    pub custom_command: Option<Vec<String>>,
    /// Host sandbox mode (`Process` or Linux `Bwrap`).
    pub sandbox_mode: NodeSandboxMode,
    /// Extra environment for every harness/command child, applied after the
    /// inherited env and before spec/adapter env (e.g. a login-shell `PATH`).
    pub extra_env: BTreeMap<String, String>,
}

impl ProcessTurnExecutorConfig {
    /// The `harness:*` capabilities this node advertises: each registered
    /// harness whose CLI its turns would find (a binary override, else the
    /// turn's `PATH`), and any harness that runs in `vesper` itself.
    #[must_use]
    pub fn harness_capabilities(&self) -> Vec<String> {
        let path = self
            .extra_env
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        vesper_harness::agentdef::HARNESSES
            .iter()
            .filter(|name| {
                let Ok(adapter) = registry::for_name(name) else {
                    return false;
                };
                match adapter.capabilities().cli {
                    None => true,
                    Some(cli) => match self.binary_overrides.get(cli) {
                        Some(bin) => bin.is_file(),
                        None => find_executable_on_path(cli, &path).is_some(),
                    },
                }
            })
            .map(|name| vesper_node_proto::harness_caps::harness_capability(name))
            .collect()
    }

    /// Builds a config rooted at `data_dir`, reading `RUNNER_CLAUDE_BIN`,
    /// `RUNNER_CODEX_BIN`, `RUNNER_ANTIGRAVITY_BIN`, `RUNNER_BACKEND`, and
    /// `VESPER_RUNNER_PROFILE` from the environment.
    #[must_use]
    pub fn from_env(data_dir: impl Into<PathBuf>) -> Self {
        let mut binary_overrides = BTreeMap::new();
        for (cli_name, env_var) in [
            ("claude", "RUNNER_CLAUDE_BIN"),
            ("codex", "RUNNER_CODEX_BIN"),
            ("agy", "RUNNER_ANTIGRAVITY_BIN"),
        ] {
            if let Ok(val) = std::env::var(env_var) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    binary_overrides.insert(cli_name.to_string(), PathBuf::from(trimmed));
                }
            }
        }
        Self {
            data_dir: data_dir.into(),
            binary_overrides,
            custom_command: None,
            sandbox_mode: NodeSandboxMode::from_env(),
            extra_env: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_extra_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.extra_env = env;
        self
    }

    #[must_use]
    pub fn with_binary_override(
        mut self,
        cli_name: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Self {
        self.binary_overrides.insert(cli_name.into(), path.into());
        self
    }

    #[must_use]
    pub fn with_custom_command(mut self, argv: Vec<String>) -> Self {
        self.custom_command = Some(argv);
        self
    }

    #[must_use]
    pub fn with_sandbox_mode(mut self, mode: NodeSandboxMode) -> Self {
        self.sandbox_mode = mode;
        self
    }
}

/// Built-in [`TurnExecutor`] that materializes git checkouts, checkpoint hydration,
/// `RulesFileSpec`s, `ZeroizingCredentialGuard`, and `NodeCasBlobClient` attachments
/// under `<data_dir>/workspaces/<run_id>` and runs the configured harness CLI (optionally
/// wrapped in Linux `bwrap`) while streaming [`RunnerTurnEvent`]s.
#[derive(Debug, Clone)]
pub struct ProcessTurnExecutor {
    sessions: crate::instant::SessionPool,
    classifier: crate::classifier::ClassifierSessionPool,
    /// Each chat's git SSH key while a turn or its warm CLI uses it.
    session_ssh: crate::credentials::SessionSshRegistry,
    cfg: ProcessTurnExecutorConfig,
    blobs: Option<Arc<NodeCasBlobClient>>,
    /// Runs with a live `contained` turn on this node (count of turns): its
    /// subagent and gate jobs run contained too.
    contained_runs: Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
    /// Keeps `WorkspaceCleanup` off the workspaces turns are using.
    run_locks: crate::workspace_cleanup::RunWorkspaceLocks,
}

/// A warm session's process, and the SSH key folder its `GIT_SSH_COMMAND`
/// names, dropped after the process is ended (fields drop in order).
struct ChatChild {
    child: tokio::process::Child,
    _ssh: Option<Arc<crate::credentials::SessionSshFiles>>,
}

impl crate::instant::SessionGuard for ChatChild {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for ChatChild {
    fn drop(&mut self) {
        kill_group_remnants(self.child.id());
    }
}

/// Marks a run contained while its turn executes.
pub(crate) struct ContainedRunGuard {
    runs: Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
    run_id: String,
}

impl Drop for ContainedRunGuard {
    fn drop(&mut self) {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(n) = runs.get_mut(&self.run_id) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                runs.remove(&self.run_id);
            }
        }
    }
}

struct HarnessProcessInput<'a> {
    prepare_only: bool,
    workspace_dir: &'a Path,
    /// More directories the sandbox mounts read-write (an isolated
    /// subagent's parent checkout, whose `.git` its worktree writes to).
    extra_rw_dirs: Vec<PathBuf>,
    /// The parent checkout an aside's turn reads (see [`AsidePlacement`]):
    /// mounted read-only, with its own `.vesper-run` hidden under bwrap.
    parent_workspace: Option<&'a Path>,
    /// This turn's private `0700` credential scratch dir (prompt file, and
    /// the SSH key unless `session_ssh` has it); mounted read-only into the
    /// sandbox.
    turn_scratch: &'a Path,
    /// The chat's SSH key folder for a turn whose CLI may stay warm
    /// (instead of the key in `turn_scratch`); the warm process holds it.
    session_ssh: Option<&'a Arc<crate::credentials::SessionSshFiles>>,
    /// Credential file contents to redact from output.
    secret_files: &'a [String],
    spec: &'a PreparedTurnSpec,
    launch_env_base: &'a BTreeMap<String, String>,
    image_attachments: Vec<ImageAttachment>,
    custom_command_override: Option<&'a [String]>,
    cancel: &'a CancellationToken,
    /// Set for a subagent job: its own spec, its policy-only token and id.
    subagent: Option<SubagentHarness<'a>>,
    /// Stage timing, for a main turn's `turn_timing` event.
    timer: Option<&'a mut TurnTimer>,
}

/// An aside's turn placed in its parent's checkout: it runs in `scratch`
/// (`<parent>/.vesper-run/asides/<run_id>`, where every file the executor
/// writes lands) and reads `parent`, mounted read-only. Dropping it removes
/// the scratch folder.
#[derive(Debug)]
pub(crate) struct AsidePlacement {
    pub(crate) parent: PathBuf,
    pub(crate) scratch: PathBuf,
}

impl AsidePlacement {
    /// Creates the scratch folder; `None` (the turn falls back to its own
    /// workspace) when it can't be made safely inside `parent`.
    pub(crate) async fn create(parent: &Path, run_id: &str) -> Option<Self> {
        let rel = crate::turn_common::aside_scratch_rel(run_id);
        let scratch = parent.join(&rel);
        // A leftover from a crashed turn is this aside's own; start clean.
        let placement = Self {
            parent: parent.to_path_buf(),
            scratch,
        };
        placement.remove();
        if let Err(err) = fs::create_dir_all(&placement.scratch).await {
            tracing::warn!(%err, scratch = %placement.scratch.display(), "aside scratch folder; using the aside's own workspace");
            return None;
        }
        placement.is_contained().then_some(placement)
    }

    /// Whether `scratch` resolves to a folder right under the parent's
    /// `.vesper-run/asides`, with no link on the way out of it.
    fn is_contained(&self) -> bool {
        let root = self.parent.join(crate::turn_common::ASIDE_SCRATCH_ROOT);
        let (Ok(parent), Ok(root), Ok(scratch)) = (
            std::fs::canonicalize(&self.parent),
            std::fs::canonicalize(&root),
            std::fs::canonicalize(&self.scratch),
        ) else {
            return false;
        };
        root.strip_prefix(&parent)
            .is_ok_and(|r| r == Path::new(crate::turn_common::ASIDE_SCRATCH_ROOT))
            && scratch.parent() == Some(root.as_path())
    }

    /// Removes the scratch folder, best effort, only when it is where it
    /// should be.
    fn remove(&self) {
        if std::fs::symlink_metadata(&self.scratch).is_err() || !self.is_contained() {
            return;
        }
        if let Err(err) = std::fs::remove_dir_all(&self.scratch) {
            tracing::warn!(%err, scratch = %self.scratch.display(), "could not remove an aside's scratch folder");
        }
    }
}

impl Drop for AsidePlacement {
    fn drop(&mut self) {
        self.remove();
    }
}

/// How a subagent job's harness differs from a main turn's.
struct SubagentHarness<'a> {
    job_id: &'a str,
    resolved: Option<&'a Resolved>,
    policy_token: Option<&'a str>,
}

impl ProcessTurnExecutor {
    #[must_use]
    pub fn new(cfg: ProcessTurnExecutorConfig, blobs: Option<Arc<NodeCasBlobClient>>) -> Self {
        let exec = Self {
            cfg,
            blobs,
            contained_runs: Arc::default(),
            run_locks: Default::default(),
            sessions: Default::default(),
            classifier: Default::default(),
            session_ssh: Default::default(),
        };
        crate::sandbox::make_process_undumpable();
        exec.sweep_stale_turn_scratch();
        exec
    }

    /// Zeroes and removes credential scratch dirs a crashed node left in
    /// `<data_dir>/scratch` (run once at startup, from [`Self::new`]).
    pub fn sweep_stale_turn_scratch(&self) -> usize {
        let removed = sweep_stale_turn_scratch(&self.scratch_root());
        if removed > 0 {
            tracing::warn!(removed, "removed stale turn credential scratch dirs");
        }
        removed
    }

    /// Resolves the per-run workspace path `<data_dir>/workspaces/<run_id>`.
    pub fn workspace_dir_for_run(&self, run_id: &str) -> Result<PathBuf, NodeError> {
        let rel = validate_safe_relative_path(run_id)?;
        if rel.components().count() != 1 {
            return Err(NodeError::InvalidInput(format!(
                "run_id must be a single safe path segment: {run_id:?}"
            )));
        }
        Ok(self.cfg.data_dir.join("workspaces").join(rel))
    }

    fn cache_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("cache")
    }

    /// The parent's checkout an aside's turn may read: the workspace of
    /// `spec.parent_workspace_run_id` when it is a real directory on this
    /// node. `None` runs the turn in its own workspace, as before.
    fn aside_parent_dir(&self, spec: &PreparedTurnSpec) -> Option<PathBuf> {
        let parent = crate::turn_common::aside_parent_run(spec)?;
        let dir = self.workspace_dir_for_run(parent).ok()?;
        // Never through a link: the workspace dirs are the node's own.
        std::fs::symlink_metadata(&dir)
            .is_ok_and(|m| m.is_dir())
            .then_some(dir)
    }

    /// Root `<data_dir>/workspaces` directory holding per-run checkouts.
    pub(crate) fn workspaces_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("workspaces")
    }

    /// Root `<data_dir>/cache/runs` directory holding per-run sandbox caches.
    pub(crate) fn runs_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("runs")
    }

    /// `run_id`'s own dependency cache, `<data_dir>/cache/runs/<run_id>`
    /// (bwrap and contained turns only; see [`Self::agent_cache_dir`]).
    /// `run_id` must already be a validated single path segment.
    pub(crate) fn run_cache_dir(&self, run_id: &str) -> PathBuf {
        self.cache_dir().join("runs").join(run_id)
    }

    pub(crate) fn run_locks(&self) -> &crate::workspace_cleanup::RunWorkspaceLocks {
        &self.run_locks
    }

    /// Drops `run_id`'s idle warm harness session, if any.
    pub(crate) fn invalidate_session(&self, run_id: &str) {
        self.sessions.invalidate(run_id);
    }

    fn scratch_root(&self) -> PathBuf {
        self.cfg.data_dir.join("scratch")
    }

    /// The dependency cache an agent process may write. Host-process mode
    /// keeps the node-wide `<data_dir>/cache` (nothing is isolated there
    /// anyway). Under bwrap each run gets `<data_dir>/cache/runs/<run_id>`:
    /// a shared writable cache would let one run plant a poisoned package
    /// that another run then executes, and a read-only one breaks every tool
    /// that fills its cache, so the cache is kept across a run's turns only.
    fn agent_cache_dir(&self, mode: NodeSandboxMode, run_id: &str) -> Result<PathBuf, NodeError> {
        match mode {
            NodeSandboxMode::Process => Ok(self.cache_dir()),
            NodeSandboxMode::Bwrap | NodeSandboxMode::Contained => {
                let rel = validate_safe_relative_path(run_id)?;
                Ok(self.cache_dir().join("runs").join(rel))
            }
        }
    }

    /// The sandbox for `run_id`'s processes: [`NodeSandboxMode::Contained`]
    /// while one of its `contained` turns runs here, else the node's own.
    pub(crate) fn mode_for_run(&self, run_id: &str) -> NodeSandboxMode {
        let contained = self
            .contained_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(run_id);
        if contained {
            NodeSandboxMode::Contained
        } else {
            self.cfg.sandbox_mode
        }
    }

    /// The sandbox for a process whose turn or job says `isolation`:
    /// contained when it says so, or while a contained turn of `run_id` runs
    /// here (a job from a server that doesn't stamp isolation yet).
    pub(crate) fn mode_for(&self, isolation: &str, run_id: &str) -> NodeSandboxMode {
        if normalize_isolation(isolation) == ISOLATION_CONTAINED {
            NodeSandboxMode::Contained
        } else {
            self.mode_for_run(run_id)
        }
    }

    /// Registers a `contained` turn of `run_id` (until the guard drops).
    pub(crate) fn enter_contained_run(&self, run_id: &str) -> ContainedRunGuard {
        *self
            .contained_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(run_id.to_owned())
            .or_default() += 1;
        ContainedRunGuard {
            runs: Arc::clone(&self.contained_runs),
            run_id: run_id.to_owned(),
        }
    }

    /// Node secrets outside `data_dir` an agent process must not see (the
    /// enrollment token file `vesper runner` may be pointed at).
    fn extra_masked_files() -> Vec<PathBuf> {
        std::env::var("RUNNER_ENROLL_TOKEN_FILE")
            .ok()
            .map(|raw| PathBuf::from(raw.trim()))
            .filter(|p| p.is_absolute() && p.is_file())
            .into_iter()
            .collect()
    }

    /// Wraps `argv` in the configured sandbox. Under bwrap the host root is
    /// mounted read-only, then the whole node data dir (every run's
    /// workspace and `.vesper-run/mcp.json`, all credential scratch dirs,
    /// caches, `node.key` / `node.json`) is hidden behind a tmpfs, and only
    /// `binds` (this run's workspace, its cache, this turn's credential
    /// scratch dir) are mounted back. Later mounts shadow earlier ones, so
    /// the order below matters. PID and IPC namespaces are private; the
    /// network stays shared.
    ///
    /// Contained mode grants `binds` plus the host toolchain roots through
    /// [`crate::contained`] instead; `net` says which loopback ports it may
    /// reach (none: the network is blocked).
    fn wrap_command_argv(
        &self,
        mode: NodeSandboxMode,
        binds: &SandboxBinds,
        argv: Vec<String>,
        net: &ContainedNet,
        home_dir: Option<&Path>,
    ) -> Result<Vec<String>, NodeError> {
        if argv.is_empty() {
            return Err(NodeError::InvalidInput(
                "command argv must not be empty".into(),
            ));
        }
        match mode {
            NodeSandboxMode::Process if binds.hold_writes => crate::plan_guard::seatbelt_argv(
                &binds.rw,
                &binds.ro,
                home_dir
                    .map(Path::to_path_buf)
                    .or_else(person_home)
                    .as_deref(),
                argv,
            ),
            NodeSandboxMode::Process => Ok(argv),
            NodeSandboxMode::Contained => {
                let launch = self.contained_launch(binds, &argv[0], net, home_dir)?;
                crate::contained::wrap_argv(&launch, argv)
            }
            NodeSandboxMode::Bwrap => {
                let bwrap_bin = match std::env::var("VESPER_BWRAP_BIN") {
                    Ok(raw) => {
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            return Err(NodeError::InvalidInput(
                                "VESPER_BWRAP_BIN must not be empty when set".into(),
                            ));
                        }
                        trimmed.to_string()
                    }
                    Err(_) => "bwrap".to_string(),
                };
                let mut masked = Self::extra_masked_files();
                masked.extend(crate::sandbox::host_sandbox_masks());
                Ok(build_bwrap_argv(
                    bwrap_bin,
                    &host_path(&self.cfg.data_dir),
                    &masked,
                    binds,
                    argv,
                ))
            }
        }
    }

    /// What a contained process may touch: the host toolchains (read-only),
    /// `binds`, the harness's own state and git config under `$HOME`.
    fn contained_launch(
        &self,
        binds: &SandboxBinds,
        program: &str,
        net: &ContainedNet,
        home_dir: Option<&Path>,
    ) -> Result<crate::contained::ContainedLaunch, NodeError> {
        use crate::contained::{self, ReadRoot};
        let home = person_home();
        let path_env = self
            .cfg
            .extra_env
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok());
        let mut roots = contained::host_read_roots(path_env.as_deref(), home.as_deref());
        // The harness binary's own directory (it may live anywhere, often
        // behind a link such as ~/.local/bin/claude).
        if let Ok(bin) = std::fs::canonicalize(program)
            && let Some(dir) = bin.parent()
            && !roots.iter().any(|r| dir.starts_with(&r.path))
            && Some(dir) != home.as_deref()
            && dir != Path::new("/")
        {
            roots.push(ReadRoot {
                path: dir.to_path_buf(),
                alias: None,
            });
        }
        let mut ro: Vec<PathBuf> = binds.ro.iter().map(|p| host_path(p)).collect();
        ro.extend(contained::home_read_paths(home.as_deref()));
        let rw: Vec<PathBuf> = binds.rw.iter().map(|p| host_path(p)).collect();
        // Landlock and Seatbelt only grant: nothing inside a granted tree can
        // be hidden again, so a grant covering a path bwrap mode masks (node
        // secrets, operator credentials, runtime sockets) or the node data
        // dir as a whole is refused outright.
        let mut masked = Self::extra_masked_files();
        masked.extend(crate::sandbox::host_sandbox_masks());
        masked.extend(contained::extra_secret_paths(home.as_deref()));
        let data_dir = host_path(&self.cfg.data_dir);
        let granted = roots.iter().map(|r| &r.path).chain(&ro).chain(&rw);
        for root in granted {
            if data_dir.starts_with(root) {
                return Err(NodeError::InvalidInput(format!(
                    "contained policy would expose the node data dir via {}",
                    root.display()
                )));
            }
            if let Some(m) = masked.iter().find(|m| m.starts_with(root)) {
                return Err(NodeError::InvalidInput(format!(
                    "contained policy would expose {} via {}",
                    m.display(),
                    root.display()
                )));
            }
        }
        Ok(contained::ContainedLaunch {
            roots,
            ro,
            rw,
            net: net.clone(),
            home,
            home_dir: home_dir.map(host_path),
            chdir: host_path(&binds.chdir),
        })
    }

    async fn run_harness_process(
        &self,
        input: HarnessProcessInput<'_>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        event_tx: &mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> Result<HarnessRunOutcome, NodeError> {
        let HarnessProcessInput {
            prepare_only,
            workspace_dir,
            extra_rw_dirs,
            parent_workspace,
            turn_scratch,
            session_ssh,
            secret_files,
            spec,
            launch_env_base,
            image_attachments,
            custom_command_override,
            cancel,
            subagent,
            mut timer,
        } = input;
        let mode = self.mode_for(&spec.isolation, &spec.run_id);
        let cache_dir = self.agent_cache_dir(mode, &spec.run_id)?;
        fs::create_dir_all(workspace_dir).await?;
        fs::create_dir_all(&cache_dir).await?;

        // Every secret the agent could echo: env values, tokens, credential
        // file contents, each also in its JSON-escaped form. Applied once to
        // each stdout line, so streamed events, stored events, the final
        // text and the uploaded transcript all carry the redacted form.
        let mut redactor = TurnRedactor::builder()
            .env(launch_env_base)
            .token(spec.mcp_token.as_deref())
            .token(subagent.as_ref().and_then(|s| s.policy_token));
        for c in secret_files {
            redactor = redactor.file_content(c);
        }

        // Node-level extras (e.g. a host node's login-shell PATH) sit under
        // the credentials, spec and adapter env, which override them.
        let mut launch_env = self.cfg.extra_env.clone();
        launch_env.extend(launch_env_base.clone());
        let lfs_mode = spec.effective_lfs_mode();
        if lfs_mode != "disabled"
            && let Some(git_lfs_bin) = crate::git::detect_verified_git_lfs_binary()
        {
            let activate = lfs_mode == "enabled"
                || spec.repo_checkouts.iter().any(|repo| {
                    resolve_repo_target_dir(workspace_dir, &repo.target_dir)
                        .ok()
                        .is_some_and(|dir| crate::git::repo_uses_lfs_attributes(&dir))
                });
            if activate {
                crate::git::inject_trusted_lfs_git_config_btree(
                    &mut launch_env,
                    &git_lfs_bin,
                    None,
                );
            }
        }
        launch_env.insert("VESPER_TURN_ID".to_string(), spec.turn_id.clone());
        launch_env.insert("VESPER_RUN_ID".to_string(), spec.run_id.clone());
        // The prompt always goes in a 0600 file in this turn's private
        // scratch dir; the env copy stays only while it is far below the
        // kernel's per-string limit (128 KiB, else `E2BIG` at spawn).
        let prompt_rel = Path::new(PROMPT_FILE_NAME);
        safe_fs::write_file_in_root(turn_scratch, prompt_rel, spec.prompt.as_bytes(), 0o600)?;
        launch_env.insert(
            "VESPER_TURN_PROMPT_FILE".to_string(),
            turn_scratch.join(prompt_rel).to_string_lossy().into_owned(),
        );
        if spec.prompt.len() <= MAX_INLINE_PROMPT_ENV_BYTES {
            launch_env.insert("VESPER_TURN_PROMPT".to_string(), spec.prompt.clone());
        }
        if let Some(mcp_url) = &spec.mcp_url {
            launch_env.insert("VESPER_MCP_URL".to_string(), mcp_url.clone());
        }
        if let Some(sub) = &subagent {
            // The policy endpoint judges a subagent's tools against its own
            // spec only when the hook sends this id.
            launch_env.insert("VESPER_SUBAGENT_JOB_ID".to_string(), sub.job_id.to_string());
        } else if let Some(mcp_token) = &spec.mcp_token {
            launch_env.insert("VESPER_TOKEN".to_string(), mcp_token.clone());
        }

        let effective_custom = custom_command_override.or(self.cfg.custom_command.as_deref());
        // Contained: a per-turn egress proxy in this (unsandboxed) process;
        // the child may reach only it and Vesper's MCP endpoint.
        let mut contained_env = BTreeMap::new();
        let mut net = ContainedNet::default();
        let mut session = None;
        let mut harness_home = None;
        let login_keychain = crate::contained::LoginKeychain::system();
        let harness_kind = effective_custom
            .is_none()
            .then(|| resolve_harness_kind(&spec.backend))
            .flatten();
        if mode == NodeSandboxMode::Contained {
            contained_preflight().await?;
            let mcp = spec
                .mcp_url
                .as_deref()
                .unwrap_or("http://127.0.0.1:8000/mcp");
            let s = crate::contained::ContainedSession::start(Some(mcp)).await?;
            redactor = redactor.token(Some(s.token()));
            contained_env.extend(s.env());
            // The run's own $HOME, with the person's harness logins copied in
            // (written back after the turn); their harness config stays
            // out of reach.
            let person_home = person_home();
            let mut hh = crate::contained::HarnessHome::prepare(
                cache_dir.join("home"),
                person_home.as_deref(),
            )?;
            // macOS logins live in the Keychain, which the sandbox can't
            // reach: this turn's harness gets a copy of its own as a file.
            if let (Some(keychain), Some(kind)) = (&login_keychain, harness_kind) {
                hh.seed_from_keychain(keychain, kind).await?;
                for c in hh.keychain_contents() {
                    redactor = redactor.file_content(&c);
                }
            }
            if let Some(kind) = harness_kind
                && let Some(why) = crate::contained::missing_login(
                    kind,
                    &hh.dir,
                    &crate::sandbox::sandbox_child_env(&launch_env),
                    cfg!(target_os = "macos"),
                )
            {
                return Err(NodeError::Auth(why));
            }
            contained_env.extend(crate::contained::home_env(person_home.as_deref(), &hh.dir));
            harness_home = Some(hh);
            // A private tmp inside the run's cache (macOS shares /tmp).
            let tmp = cache_dir.join("tmp");
            fs::create_dir_all(&tmp).await?;
            // Canonical, like the grant that covers it (macOS `/var` is a
            // symlink to `/private/var`).
            let tmp = fs::canonicalize(&tmp).await?;
            let tmp = tmp.to_string_lossy().into_owned();
            for var in vesper_harness::core::TEMP_DIR_ENV_VARS {
                contained_env.insert((*var).to_string(), tmp.clone());
            }
            launch_env.extend(contained_env.clone());
            net = s.net.clone();
            session = Some(s);
        }

        // Plan mode: a main turn the node can guard keeps its checkout
        // read-only at the OS level and gets its shell back; anything else
        // stays on read-only tools ([`crate::plan_guard`]). Subagents keep
        // their own read-only launch.
        let hold_writes = subagent.is_none()
            && crate::turn_common::plan_mode(spec)
            && crate::plan_guard::guards(mode);
        let mut rw = Vec::new();
        let mut ro = vec![turn_scratch.to_path_buf()];
        // The checkout a guarded turn may only read (it outlives the turn,
        // so a warm session holds it too).
        let mut held = Vec::new();
        if hold_writes {
            held.push(workspace_dir.to_path_buf());
            held.extend(extra_rw_dirs.iter().cloned());
            ro.extend(held.iter().cloned());
            // Builds and temp files land in the run's cache, not the checkout
            // (a contained turn has a private tmp there already).
            let scratch = cache_dir.join("plan");
            if mode == NodeSandboxMode::Process {
                let tmp = scratch.join("tmp");
                fs::create_dir_all(&tmp).await?;
                let tmp = fs::canonicalize(&tmp).await?.to_string_lossy().into_owned();
                for var in vesper_harness::core::TEMP_DIR_ENV_VARS {
                    launch_env.insert((*var).to_string(), tmp.clone());
                }
            }
            if !launch_env.contains_key("CARGO_TARGET_DIR")
                && std::env::var_os("CARGO_TARGET_DIR").is_none()
            {
                let target = scratch
                    .join("target")
                    .join(validate_safe_relative_path(&spec.run_id)?);
                fs::create_dir_all(&target).await?;
                let target = fs::canonicalize(&target).await?;
                launch_env.insert(
                    "CARGO_TARGET_DIR".to_string(),
                    target.to_string_lossy().into_owned(),
                );
            }
        } else {
            rw.push(workspace_dir.to_path_buf());
            rw.extend(extra_rw_dirs.iter().cloned());
        }
        rw.push(cache_dir.clone());
        ro.extend(session_ssh.map(|ssh| ssh.dir().to_path_buf()));
        let mut hidden = Vec::new();
        if let Some(parent) = parent_workspace {
            // The scratch (`workspace_dir`) sits inside, writable over it.
            ro.push(parent.to_path_buf());
            hidden.push(parent.join(".vesper-run"));
        }
        let binds = SandboxBinds {
            chdir: workspace_dir.to_path_buf(),
            rw,
            ro,
            hidden,
            hold_writes,
        };
        // The harness's own `$HOME` in process mode, whose state the write
        // guard keeps writable (contained turns have a home of their own).
        let guard_home = (hold_writes && mode == NodeSandboxMode::Process)
            .then(|| {
                launch_env
                    .get("HOME")
                    .map(PathBuf::from)
                    .or_else(person_home)
            })
            .flatten();
        let finish_contained = || async {
            if let Some(hh) = &harness_home {
                let synced = hh.sync_back();
                if !synced.is_empty() {
                    tracing::info!(run_id = %spec.run_id, ?synced, "contained turn: refreshed harness logins written back");
                }
                if let Some(keychain) = &login_keychain {
                    let synced = hh.sync_back_keychain(keychain).await;
                    if !synced.is_empty() {
                        tracing::info!(run_id = %spec.run_id, ?synced, "contained turn: refreshed Keychain logins written back");
                    }
                }
            }
            // Refused hosts are logged for now (follow-up: surface them to the
            // agent and offer an approval card).
            if let Some(s) = &session {
                let denied = s.drain_denials();
                if !denied.is_empty() {
                    tracing::info!(run_id = %spec.run_id, ?denied, "contained turn: egress refused");
                }
            }
        };
        let (raw_argv, mut parser_opt) = if let Some(custom) = effective_custom {
            if custom.is_empty() {
                return Err(NodeError::InvalidInput(
                    "ProcessTurnExecutor custom_command must not be empty".into(),
                ));
            }
            (custom.to_vec(), None)
        } else {
            let kind = resolve_harness_kind(&spec.backend).ok_or_else(|| {
                NodeError::InvalidInput(format!("unsupported turn backend {:?}", spec.backend))
            })?;
            let adapter = registry::for_name(kind.as_str())
                .map_err(|e| NodeError::InvalidInput(e.to_string()))?;

            let ws = HarnessWorkspace {
                dependency_cache_dir: cache_dir.to_string_lossy().into_owned(),
                dir: workspace_dir.to_string_lossy().into_owned(),
                mcp_url: spec
                    .mcp_url
                    .clone()
                    .unwrap_or_else(|| "http://127.0.0.1:8000/mcp".to_string()),
                // Subagents get no Vesper MCP tools, only a policy token.
                token: if subagent.is_some() {
                    String::new()
                } else {
                    spec.mcp_token.clone().unwrap_or_default()
                },
                token_env: "VESPER_TOKEN".to_string(),
                policy_token: subagent
                    .as_ref()
                    .and_then(|s| s.policy_token)
                    .unwrap_or_default()
                    .to_string(),
                read_dirs: parent_workspace
                    .map(|p| p.to_string_lossy().into_owned())
                    .into_iter()
                    .collect(),
                container_sandbox: true,
                policy_hook_command: Vec::new(),
                policy_wait_secs: spec.approval_wait_secs,
            };

            let resolved_scopes = spec
                .scopes
                .iter()
                .map(|s| ResolvedScope {
                    scope: s.clone(),
                    mode: Mode::Allowed,
                    source: Source::Agent,
                })
                .collect();
            let model_str = spec.model.clone().unwrap_or_default();
            let mut harness_options = crate::turn_common::harness_options(spec);
            if hold_writes {
                harness_options.insert(
                    vesper_harness::agentdef::OPTION_PLAN_SHELL.to_owned(),
                    "true".to_owned(),
                );
            }
            let resolved = match subagent.as_ref().and_then(|s| s.resolved) {
                Some(sub_spec) => Resolved {
                    harness: kind.as_str().to_string(),
                    ..sub_spec.clone()
                },
                None => Resolved {
                    harness: kind.as_str().to_string(),
                    model: model_str.clone(),
                    scopes: resolved_scopes,
                    harness_options,
                    mcp_servers: crate::turn_common::harness_mcp_servers(spec),
                    ..Resolved::default()
                },
            };
            let model_str = resolved.model.clone();
            // Keep `config_tag` empty on main turns (seq > 0) so harnesses like
            // Antigravity write into the persistent `$HOME` and can resume
            // conversations on follow-up turns; isolate subagents (seq == 0)
            // sharing the workspace concurrently.
            let config_tag = if spec.seq == 0 && !spec.turn_id.trim().is_empty() {
                format!("subagent-{}", spec.turn_id.trim())
            } else {
                String::new()
            };
            let mut system_append = spec.system_append.clone().unwrap_or_else(|| {
                if subagent.is_some() {
                    return String::new();
                }
                spec.rules_files
                    .iter()
                    .find(|file| file.path == vesper_harness::instructions::AGENTS_SECTION_PATH)
                    .map(|file| adapter.process_rules(&file.content).to_owned())
                    .unwrap_or_default()
            });
            if let Some(parent) = parent_workspace {
                system_append = crate::turn_common::with_aside_workspace_note(
                    &system_append,
                    &parent.to_string_lossy(),
                );
            }
            let turn = HarnessTurn {
                spec: resolved,
                prompt: spec.prompt.clone(),
                session_id: spec.resume_session_id.clone().unwrap_or_default(),
                images: image_attachments,
                system_append,
                config_tag,
            };

            if spec.instant_chat
                && subagent.is_none()
                && let Some(timer) = timer.as_deref_mut()
            {
                let reusable = mode != NodeSandboxMode::Contained
                    && !launch_env_base
                        .values()
                        .any(|v| v.contains(turn_scratch.to_string_lossy().as_ref()));
                let input = crate::instant::SessionTurn {
                    spec,
                    reusable,
                    prepare_only,
                    adapter: adapter.as_ref(),
                    ws: &ws,
                    turn: &turn,
                    redactor: redactor.clone(),
                    env: launch_env.clone(),
                    cancel,
                    timer,
                    tx: event_tx,
                    steer: steer_rx,
                };
                let session_binds = SandboxBinds {
                    chdir: binds.chdir.clone(),
                    rw: binds.rw.clone(),
                    // A process that may outlive this turn sees only what
                    // outlives it too.
                    ro: if reusable {
                        session_ssh
                            .map(|ssh| ssh.dir().to_path_buf())
                            .into_iter()
                            .chain(held.iter().cloned())
                            .collect()
                    } else {
                        binds.ro.clone()
                    },
                    hidden: binds.hidden.clone(),
                    hold_writes: binds.hold_writes,
                };
                let session_net = &net;
                let protected = &contained_env;
                let home_dir = harness_home
                    .as_ref()
                    .map(|h| h.dir.as_path())
                    .or(guard_home.as_deref());
                let session = self
                    .sessions
                    .run(input, |inv, mut env| async move {
                        env.extend(protected.clone());
                        for (path, content) in inv.files {
                            let rel = validate_safe_relative_path(&path)?;
                            safe_fs::write_file_in_root(workspace_dir, &rel, &content, 0o600)?;
                        }
                        let mut argv = inv.argv;
                        if let Some(program) = argv.first_mut()
                            && let Some(name) =
                                Path::new(program).file_name().and_then(|s| s.to_str())
                            && let Some(bin) = self.cfg.binary_overrides.get(name)
                        {
                            *program = bin.to_string_lossy().into_owned();
                        }
                        let argv = self.wrap_command_argv(
                            mode,
                            &session_binds,
                            argv,
                            session_net,
                            home_dir,
                        )?;
                        let mut cmd = Command::new(&argv[0]);
                        cmd.args(&argv[1..])
                            .current_dir(workspace_dir)
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::null());
                        configure_agent_command(&mut cmd, &env);
                        let mut child = ChatChild {
                            child: cmd.spawn()?,
                            _ssh: session_ssh.cloned(),
                        };
                        let io = vesper_harness::session::SessionIo {
                            stdin: Box::new(child.child.stdin.take().ok_or_else(|| {
                                NodeError::Protocol("missing session stdin".into())
                            })?),
                            stdout: Box::new(child.child.stdout.take().ok_or_else(|| {
                                NodeError::Protocol("missing session stdout".into())
                            })?),
                        };
                        Ok((io, Box::new(child) as Box<dyn crate::instant::SessionGuard>))
                    })
                    .await?;
                if let Some(crate::instant::SessionResult {
                    result,
                    pump,
                    timed_out,
                }) = session
                {
                    let (effective_home, extra_tmp_dirs) = harness_collection_dirs(&launch_env);
                    finish_contained().await;
                    return Ok(HarnessRunOutcome {
                        settlement: TurnSettlement {
                            session_id: settled_session_id(
                                &result,
                                spec.resume_session_id.as_ref(),
                            ),
                            exit_code: Some(if timed_out {
                                124
                            } else {
                                i32::from(result.is_error)
                            }),
                            usage: harness_usage(&result, true),
                            final_text: result.final_text,
                            error: result.is_error.then_some(result.error),
                            ..Default::default()
                        },
                        transcript: pump.into_transcript(),
                        reported_images: result.images,
                        harness_home: effective_home,
                        extra_tmp_dirs,
                    });
                }
            }

            if prepare_only {
                // A declined or failed handshake must never fall through to exec.
                return Ok(HarnessRunOutcome::default());
            }
            let inv = adapter
                .invocation(&ws, &turn)
                .map_err(|e| NodeError::Protocol(e.to_string()))?;
            if inv.argv.is_empty() {
                return Err(NodeError::Protocol(
                    "harness invocation returned empty argv".into(),
                ));
            }
            // Harness config (`.vesper-run/mcp.json` carries the MCP bearer
            // token): 0600 files in 0700 dirs, never through a link.
            for (rel_raw, content) in inv.files {
                let rel = validate_safe_relative_path(&rel_raw)?;
                safe_fs::write_file_in_root(workspace_dir, &rel, &content, 0o600)?;
            }
            for (k, v) in inv.env {
                redactor.add_env(&k, &v);
                launch_env.insert(k, v);
            }

            let mut argv = inv.argv;
            if let Some(bin_name) = Path::new(&argv[0]).file_name().and_then(|s| s.to_str())
                && let Some(override_bin) = self.cfg.binary_overrides.get(bin_name)
            {
                argv[0] = override_bin.to_string_lossy().into_owned();
            }
            let parser = adapter.new_parser(&model_str);
            (argv, Some(parser))
        };

        // Sandbox home, temp and egress settings take priority over adapter env.
        launch_env.extend(contained_env);
        // Finished only now: the harness invocation adds env of its own
        // (e.g. a local model API key).
        let redactor = redactor.build();

        let argv = self.wrap_command_argv(
            mode,
            &binds,
            raw_argv,
            &net,
            harness_home
                .as_ref()
                .map(|h| h.dir.as_path())
                .or(guard_home.as_deref()),
        )?;

        let mut cmd = Command::new(&argv[0]);
        if argv.len() > 1 {
            cmd.args(&argv[1..]);
        }
        configure_agent_command(&mut cmd, &launch_env);
        // One-shot `adapter.invocation()` turns (`codex exec`, `claude -p`,
        // `agy -p`, `vesper local-harness --prompt-file`) pass the prompt via
        // argv/file and do not read steer lines from stdin. Leaving a pipe open
        // deadlocks `codex exec`, which drains piped stdin to EOF even when a
        // positional prompt is provided.
        let one_shot_harness = parser_opt.is_some();
        cmd.current_dir(workspace_dir)
            .stdin(if one_shot_harness {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(t) = timer.as_deref_mut() {
            t.spawn_started();
        }
        let mut child = cmd.spawn()?;
        if let Some(t) = timer.as_deref_mut() {
            t.harness_started();
        }
        let pgid = child.id();
        let mut child_stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| NodeError::Protocol("child stdout pipe unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| NodeError::Protocol("child stderr pipe unavailable".into()))?;

        let stderr_task = tokio::spawn(collect_stderr_summary(stderr));

        let mut stdout_lines =
            BoundedLineReader::new(BufReader::new(stdout), MAX_STDOUT_LINE_BYTES);
        let mut raw_final_text = String::new();
        let mut custom_usage = RunnerTurnUsage::default();
        // Only a main turn's context is the chat's; a subagent's is its own.
        let record_context = subagent.is_none();
        let mut pump = HarnessOutputPump::new(redactor, record_context);
        let mut timed_out = false;
        let mut cancelled = false;
        let mut exit_status: Option<std::process::ExitStatus> = None;

        let timeout_dur = spec
            .timeout_secs
            .filter(|&s| s > 0)
            .map_or(DEFAULT_MAX_RUNTIME, Duration::from_secs);
        let mut timeout_fut: Pin<Box<tokio::time::Sleep>> =
            Box::pin(tokio::time::sleep(timeout_dur));
        // Armed when the harness exits: an orphan still holding stdout gets
        // `PIPE_DRAIN_TIMEOUT` before its group is killed.
        let mut drain_fut: Pin<Box<tokio::time::Sleep>> =
            Box::pin(tokio::time::sleep(DEFAULT_MAX_RUNTIME));

        loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    cancelled = true;
                    terminate_process_group(&mut child, pgid).await;
                    break;
                }
                () = &mut timeout_fut => {
                    timed_out = true;
                    terminate_process_group(&mut child, pgid).await;
                    break;
                }
                status = child.wait(), if exit_status.is_none() => {
                    match status {
                        Ok(s) => {
                            exit_status = Some(s);
                            drain_fut
                                .as_mut()
                                .reset(tokio::time::Instant::now() + PIPE_DRAIN_TIMEOUT);
                        }
                        Err(err) => {
                            terminate_process_group(&mut child, pgid).await;
                            return Err(NodeError::Io(err));
                        }
                    }
                }
                () = &mut drain_fut, if exit_status.is_some() => {
                    kill_group_remnants(pgid);
                    break;
                }
                maybe_steer = steer_rx.recv() => {
                    if let Some(msg) = maybe_steer {
                        let _ = event_tx.send(steered_event(&msg));
                        if let Some(stdin) = &mut child_stdin {
                            let mut line = msg.into_bytes();
                            line.push(b'\n');
                            let _ = stdin.write_all(&line).await;
                            let _ = stdin.flush().await;
                        }
                    }
                }
                line_res = stdout_lines.next_line() => {
                    let line = match line_res {
                        Ok(Some(BoundedLine::Line(line))) => pump.ingest(&line),
                        Ok(Some(BoundedLine::Overlong(n))) => {
                            tracing::warn!(
                                run_id = %spec.run_id,
                                bytes = n,
                                "dropped overlong harness output line"
                            );
                            pump.dropped_line(n);
                            continue;
                        }
                        Ok(None) => break,
                        Err(err) => {
                            terminate_process_group(&mut child, pgid).await;
                            return Err(NodeError::Io(err));
                        }
                    };
                    if let Some(parser) = &mut parser_opt {
                        if pump.parse(parser.as_mut(), &line, event_tx)
                            && let Some(t) = timer.as_deref_mut()
                        {
                            t.first_text();
                        }
                    } else if let Ok(ev) = serde_json::from_str::<RunnerTurnEvent>(&line) {
                        match &ev {
                            RunnerTurnEvent::TextDelta { delta } => {
                                if let Some(t) = timer.as_deref_mut() {
                                    t.first_text();
                                }
                                raw_final_text.push_str(delta);
                            }
                            RunnerTurnEvent::Usage { usage } => {
                                custom_usage = usage.clone();
                            }
                            _ => {}
                        }
                        let _ = event_tx.send(ev);
                    } else {
                        if !raw_final_text.is_empty() {
                            raw_final_text.push('\n');
                        }
                        raw_final_text.push_str(&line);
                        if let Some(t) = timer.as_deref_mut() {
                            t.first_text();
                        }
                        let _ = event_tx.send(RunnerTurnEvent::TextDelta { delta: line });
                    }
                }
            }
        }

        drop(child_stdin);
        // Stdout hit EOF while the harness still runs: wait for it, still
        // honouring cancel and the turn deadline.
        if exit_status.is_none() && !cancelled && !timed_out {
            tokio::select! {
                status = child.wait() => match status {
                    Ok(s) => exit_status = Some(s),
                    Err(err) => {
                        terminate_process_group(&mut child, pgid).await;
                        return Err(NodeError::Io(err));
                    }
                },
                () = cancel.cancelled() => {
                    cancelled = true;
                    terminate_process_group(&mut child, pgid).await;
                }
                () = &mut timeout_fut => {
                    timed_out = true;
                    terminate_process_group(&mut child, pgid).await;
                }
            }
        }
        if exit_status.is_none() {
            exit_status = child.try_wait().ok().flatten();
        }
        let stderr_summary = pump.redact(&join_bounded(stderr_task).await);

        if cancelled {
            return Err(NodeError::Cancelled);
        }

        let exit_code = exit_status.and_then(|s| s.code());
        let status_text = exit_status.map_or_else(|| "unknown".to_string(), |s| s.to_string());
        let exited_ok = exit_status.is_some_and(|s| s.success());

        if timed_out {
            let final_text = if let Some(parser) = parser_opt {
                let res = parser.result();
                if res.final_text.is_empty() {
                    raw_final_text
                } else {
                    res.final_text
                }
            } else {
                raw_final_text
            };
            return Ok(HarnessRunOutcome {
                settlement: TurnSettlement {
                    session_id: spec.resume_session_id.clone(),
                    exit_code: exit_code.or(Some(124)),
                    usage: RunnerTurnUsage {
                        context_tokens: pump.context_tokens(),
                        ..custom_usage
                    },
                    final_text,
                    checkpoint_branch: spec.checkpoint_branch.clone(),
                    commit_sha: None,
                    checkpoint_error: None,
                    error: Some("turn execution timed out".to_string()),
                    refreshed_logins: Vec::new(),
                },
                transcript: pump.into_transcript(),
                reported_images: Vec::new(),
                harness_home: None,
                extra_tmp_dirs: Vec::new(),
            });
        }

        let (settlement, reported_images) = if let Some(parser) = parser_opt {
            let res = parser.result();
            let usage = harness_usage(&res, record_context);
            let error = if res.is_error && !res.error.is_empty() {
                Some(pump.redact(&res.error))
            } else if !exited_ok {
                let detail = if stderr_summary.trim().is_empty() {
                    format!("harness exited with status {status_text}")
                } else {
                    format!("harness exited with status {status_text}: {stderr_summary}")
                };
                Some(detail)
            } else {
                None
            };
            (
                TurnSettlement {
                    session_id: settled_session_id(&res, spec.resume_session_id.as_ref()),
                    exit_code,
                    usage,
                    final_text: res.final_text,
                    checkpoint_branch: spec.checkpoint_branch.clone(),
                    commit_sha: None,
                    checkpoint_error: None,
                    error,
                    refreshed_logins: Vec::new(),
                },
                res.images,
            )
        } else {
            let error = if exited_ok {
                None
            } else if stderr_summary.trim().is_empty() {
                Some(format!("command exited with status {status_text}"))
            } else {
                Some(format!(
                    "command exited with status {status_text}: {stderr_summary}"
                ))
            };
            (
                TurnSettlement {
                    session_id: spec.resume_session_id.clone(),
                    exit_code,
                    usage: custom_usage,
                    final_text: raw_final_text,
                    checkpoint_branch: spec.checkpoint_branch.clone(),
                    commit_sha: None,
                    checkpoint_error: None,
                    error,
                    refreshed_logins: Vec::new(),
                },
                Vec::new(),
            )
        };

        let (effective_home, extra_tmp_dirs) = harness_collection_dirs(&launch_env);
        finish_contained().await;
        Ok(HarnessRunOutcome {
            settlement,
            transcript: pump.into_transcript(),
            reported_images,
            harness_home: effective_home,
            extra_tmp_dirs,
        })
    }

    async fn execute_subagent_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> TurnJobResult {
        let mut payload: SubagentJobPayload = match serde_json::from_value(req.payload) {
            Ok(p) => p,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(format!("invalid subagent job payload: {err}")),
                };
            }
        };

        let workspace_dir = match self.workspace_dir_for_run(&req.run_id) {
            Ok(dir) => dir,
            Err(err) => {
                zeroize_bundle(&mut payload.credentials);
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        if let Err(err) = fs::create_dir_all(&workspace_dir).await {
            zeroize_bundle(&mut payload.credentials);
            return TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::Subagent,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(err.to_string()),
            };
        }

        let scratch_root = self.scratch_root();
        let cred_bundle = std::mem::take(&mut payload.credentials);
        let isolated_wt = if payload.isolated {
            match prepare_isolated_subagent_worktree(
                &workspace_dir,
                &scratch_root,
                &req.job_id,
                &payload.env,
                &cancel,
            )
            .await
            {
                Ok(wt) => wt,
                Err(err) => {
                    let mut scrub = cred_bundle;
                    zeroize_bundle(&mut scrub);
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::Subagent,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            }
        } else {
            None
        };

        let exec_dir = isolated_wt
            .as_ref()
            .map_or_else(|| workspace_dir.clone(), |wt| wt.worktree_dir.clone());

        // An isolated subagent owns its worktree; otherwise it shares the
        // live parent turn's workspace and must neither overwrite nor (on
        // drop) delete the parent's login files there.
        let materialized = if isolated_wt.is_some() {
            ZeroizingCredentialGuard::materialize_for_workspace(
                &scratch_root,
                Some(&exec_dir),
                &payload.env,
                cred_bundle,
            )
        } else {
            ZeroizingCredentialGuard::materialize_for_shared_workspace(
                &scratch_root,
                Some(&exec_dir),
                &payload.env,
                cred_bundle,
            )
        };
        let cred_guard = match materialized {
            Ok(g) => g,
            Err(err) => {
                if let Some(ref wt) = isolated_wt {
                    cleanup_isolated_subagent_worktree(
                        &wt.parent_dir,
                        &wt.worktree_dir,
                        &payload.env,
                    )
                    .await;
                }
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let backend = if payload.backend.trim().is_empty() {
            if payload.custom_command.is_some() || self.cfg.custom_command.is_some() {
                "command".to_string()
            } else {
                "claude-code".to_string()
            }
        } else {
            payload.backend.clone()
        };

        let policy_token = payload.hook_token().map(str::to_string);
        let resolved_spec = payload.resolved_spec.take();
        let sub_spec = PreparedTurnSpec {
            turn_id: format!("subagent-{}", req.job_id),
            run_id: req.run_id.clone(),
            backend,
            model: payload.model,
            effort: payload.effort,
            prompt: payload.prompt,
            system_append: payload.system_append,
            mcp_url: payload.mcp_url,
            mcp_token: None,
            scopes: payload.scopes,
            timeout_secs: payload.timeout_secs,
            isolation: req.isolation.clone(),
            ..PreparedTurnSpec::default()
        };

        let (_steer_tx, mut steer_rx) = mpsc::unbounded_channel();
        let (raw_event_tx, mut raw_event_rx) = mpsc::unbounded_channel::<RunnerTurnEvent>();
        let forwarder = tokio::spawn(async move {
            let mut tool_calls: i64 = 0;
            while let Some(ev) = raw_event_rx.recv().await {
                match ev {
                    RunnerTurnEvent::ToolCall { .. } => {
                        tool_calls += 1;
                        let _ = event_tx.send(ev);
                    }
                    RunnerTurnEvent::ToolResult { .. } => {
                        let _ = event_tx.send(ev);
                    }
                    _ => {}
                }
            }
            tool_calls
        });

        let run_res = self
            .run_harness_process(
                HarnessProcessInput {
                    prepare_only: false,
                    workspace_dir: &exec_dir,
                    extra_rw_dirs: if isolated_wt.is_some() {
                        vec![workspace_dir.clone()]
                    } else {
                        Vec::new()
                    },
                    parent_workspace: None,
                    turn_scratch: cred_guard.scratch_dir(),
                    session_ssh: None,
                    secret_files: cred_guard.secret_file_contents(),
                    spec: &sub_spec,
                    launch_env_base: cred_guard.env(),
                    image_attachments: Vec::new(),
                    custom_command_override: payload.custom_command.as_deref(),
                    cancel: &cancel,
                    subagent: Some(SubagentHarness {
                        job_id: &req.job_id,
                        resolved: resolved_spec.as_ref(),
                        policy_token: policy_token.as_deref(),
                    }),
                    timer: None,
                },
                &mut steer_rx,
                &raw_event_tx,
            )
            .await;
        drop(raw_event_tx);
        let observed_tool_calls = forwarder.await.unwrap_or(0);

        let merge_outcome = if let Some(ref wt) = isolated_wt {
            match run_res {
                Ok(_) => {
                    synthesize_and_cleanup_subagent_worktree(
                        wt,
                        &scratch_root,
                        cred_guard.env(),
                        cred_guard.materialized_files(),
                    )
                    .await
                }
                Err(_) => {
                    cleanup_isolated_subagent_worktree(
                        &wt.parent_dir,
                        &wt.worktree_dir,
                        cred_guard.env(),
                    )
                    .await;
                    Ok(Default::default())
                }
            }
        } else {
            Ok(Default::default())
        };

        drop(cred_guard);

        let settlement = match run_res {
            Ok(outcome) => outcome.settlement,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let merge = match merge_outcome {
            Ok(m) => m,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let mut result_obj = serde_json::json!({
            "result_text": settlement.final_text,
            "input_tokens": settlement.usage.input_tokens,
            "output_tokens": settlement.usage.output_tokens,
            "cached_tokens": settlement.usage.cache_read_tokens,
            "cost_usd": settlement.usage.cost_usd,
            "tool_calls": observed_tool_calls,
        });
        if isolated_wt.is_some()
            && let Some(map) = result_obj.as_object_mut()
        {
            map.insert(
                "merge_status".to_string(),
                serde_json::Value::String(merge.merge_status),
            );
            map.insert(
                "conflict_files".to_string(),
                serde_json::json!(merge.conflict_files),
            );
        }

        let ok = settlement.error.is_none();
        TurnJobResult {
            job_id: req.job_id,
            run_id: req.run_id,
            kind: TurnJobKind::Subagent,
            ok,
            result: result_obj,
            error: settlement.error,
        }
    }

    async fn execute_pr_gate_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
    ) -> TurnJobResult {
        let payload: PrGateJobPayload = match serde_json::from_value(req.payload) {
            Ok(p) => p,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PrGate,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(format!("invalid pr_gate job payload: {err}")),
                };
            }
        };

        let workspace_dir = match self.workspace_dir_for_run(&req.run_id) {
            Ok(dir) => dir,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PrGate,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        if !fs::metadata(&workspace_dir).await.is_ok_and(|m| m.is_dir()) {
            return TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PrGate,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(format!(
                    "workspace directory does not exist: {}",
                    workspace_dir.display()
                )),
            };
        }

        let repo_dir = match payload
            .directory
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != ".")
        {
            Some(dir) => match resolve_repo_target_dir(&workspace_dir, dir) {
                Ok(d) => d,
                Err(err) => {
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            },
            None => workspace_dir.clone(),
        };

        // Inference runs on the control plane; the node only supplies the files.
        if payload.op.as_deref() == Some("infer") {
            let dir = repo_dir.clone();
            let result =
                tokio::task::spawn_blocking(move || crate::infer_scan::infer_job_result(&dir))
                    .await
                    .unwrap_or(serde_json::Value::Null);
            return TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PrGate,
                ok: !result.is_null(),
                error: result.is_null().then(|| "infer scan failed".to_string()),
                result,
            };
        }

        let checks = if payload.checks.is_empty() {
            load_checks_from_gates_yaml(&repo_dir, &payload.disabled_gates).await
        } else {
            payload.checks
        };

        let mode = self.mode_for(&req.isolation, &req.run_id);
        let cache_dir = match self.agent_cache_dir(mode, &req.run_id) {
            Ok(d) => d,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PrGate,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };
        let _ = fs::create_dir_all(&cache_dir).await;
        // Contained checks reach the network through their own proxy (the
        // registries a build fetches from), nothing else.
        let mut gate_env = payload.env.clone();
        let mut net = ContainedNet::default();
        let mut _session = None;
        let mut gate_home = None;
        if mode == NodeSandboxMode::Contained {
            let started = match contained_preflight().await {
                Ok(()) => match crate::contained::ContainedSession::start(None).await {
                    // No logins: checks need none.
                    Ok(s) => crate::contained::HarnessHome::prepare(cache_dir.join("home"), None)
                        .map(|h| (s, h)),
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            };
            match started {
                Ok((s, h)) => {
                    gate_env.extend(s.env());
                    gate_env.extend(crate::contained::home_env(person_home().as_deref(), &h.dir));
                    net = s.net.clone();
                    _session = Some(s);
                    gate_home = Some(h.dir);
                }
                Err(err) => {
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            }
        }
        // Gate env (e.g. a test database URL, the proxy token) stays out of
        // the receipts.
        let redactor = redactor_for_env(&gate_env);

        let mut receipts = Vec::new();
        let mut failed_names = Vec::new();
        let mut probed = HashMap::new();

        if payload.clean_worktree {
            let started = Instant::now();
            match check_git_clean_worktree(&repo_dir, &payload.env, &cancel).await {
                Ok((passed, exit_code, output)) => {
                    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                    if !passed {
                        failed_names.push("clean_worktree".to_string());
                    }
                    receipts.push(serde_json::json!({
                        "name": "clean_worktree",
                        "passed": passed,
                        "exit_code": exit_code,
                        "duration_ms": duration_ms,
                        "output": output,
                    }));
                }
                Err(err) => {
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            }
        }

        for check in checks {
            if cancel.is_cancelled() {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PrGate,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some("cancelled".to_string()),
                };
            }

            let raw_argv = vec!["sh".to_string(), "-lc".to_string(), check.command.clone()];
            // Checks run where the gates file came from: the repo checkout.
            let binds = SandboxBinds {
                chdir: repo_dir.clone(),
                rw: vec![workspace_dir.clone(), cache_dir.clone()],
                ro: Vec::new(),
                hidden: Vec::new(),
                hold_writes: false,
            };
            let mut check_env = self.cfg.extra_env.clone();
            check_env.extend(gate_env.clone());

            let deferral = gate_check_deferral(&check, &mut probed, |script| {
                let argv = self.wrap_command_argv(
                    mode,
                    &binds,
                    vec!["sh".to_string(), "-lc".to_string(), script.to_string()],
                    &net,
                    gate_home.as_deref(),
                );
                let env = check_env.clone();
                let dir = repo_dir.clone();
                async move { run_gate_probe(argv.ok(), &env, &dir).await }
            })
            .await;
            if let Some(reason) = deferral {
                receipts.push(deferred_gate_receipt(&check, &reason));
                continue;
            }
            let argv =
                match self.wrap_command_argv(mode, &binds, raw_argv, &net, gate_home.as_deref()) {
                    Ok(a) => a,
                    Err(err) => {
                        return TurnJobResult {
                            job_id: req.job_id,
                            run_id: req.run_id,
                            kind: TurnJobKind::PrGate,
                            ok: false,
                            result: serde_json::Value::Null,
                            error: Some(err.to_string()),
                        };
                    }
                };

            let started = Instant::now();
            let mut cmd = Command::new(&argv[0]);
            if argv.len() > 1 {
                cmd.args(&argv[1..]);
            }
            configure_agent_command(&mut cmd, &check_env);
            cmd.current_dir(&repo_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    failed_names.push(check.name.clone());
                    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": false,
                        "exit_code": serde_json::Value::Null,
                        "duration_ms": duration_ms,
                        "output": err.to_string(),
                    }));
                    continue;
                }
            };

            let pgid = child.id();
            // Read both pipes as they fill, keeping head and tail within the
            // receipt budget instead of buffering everything.
            let half = MAX_GATE_CHECK_OUTPUT_BYTES / 2;
            let stdout_task = child
                .stdout
                .take()
                .map(|out| tokio::spawn(capture_head_tail(out, half)));
            let stderr_task = child
                .stderr
                .take()
                .map(|err| tokio::spawn(capture_head_tail(err, half)));

            let timeout_dur = check
                .timeout_secs
                .or(payload.timeout_secs)
                .filter(|&s| s > 0)
                .map_or(DEFAULT_MAX_RUNTIME, Duration::from_secs);

            enum GateWaitOutcome {
                Completed(std::io::Result<std::process::ExitStatus>),
                TimedOut,
                Cancelled,
            }

            let wait_outcome = tokio::select! {
                () = cancel.cancelled() => GateWaitOutcome::Cancelled,
                () = tokio::time::sleep(timeout_dur) => GateWaitOutcome::TimedOut,
                res = child.wait() => GateWaitOutcome::Completed(res),
            };
            match &wait_outcome {
                // Whatever the check left running in the background.
                GateWaitOutcome::Completed(_) => kill_group_remnants(pgid),
                GateWaitOutcome::TimedOut | GateWaitOutcome::Cancelled => {
                    terminate_process_group(&mut child, pgid).await;
                }
            }
            let stdout_cap = match stdout_task {
                Some(t) => join_bounded(t).await,
                None => Default::default(),
            };
            let stderr_cap = match stderr_task {
                Some(t) => join_bounded(t).await,
                None => Default::default(),
            };

            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
            match wait_outcome {
                GateWaitOutcome::Cancelled => {
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some("cancelled".to_string()),
                    };
                }
                GateWaitOutcome::TimedOut => {
                    failed_names.push(check.name.clone());
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": false,
                        "exit_code": 124,
                        "duration_ms": duration_ms,
                        "output": "check timed out",
                    }));
                }
                GateWaitOutcome::Completed(Ok(status)) => {
                    let passed = status.success();
                    if !passed {
                        failed_names.push(check.name.clone());
                    }
                    let mut combined = stdout_cap.render();
                    let stderr_s = stderr_cap.render();
                    if !stderr_s.trim().is_empty() {
                        if !combined.is_empty() && !combined.ends_with('\n') {
                            combined.push('\n');
                        }
                        combined.push_str(&stderr_s);
                    }
                    let mut combined = redactor.redact(&combined);
                    if combined.len() > MAX_GATE_CHECK_OUTPUT_BYTES {
                        combined
                            .truncate(combined.floor_char_boundary(MAX_GATE_CHECK_OUTPUT_BYTES));
                    }
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": passed,
                        "exit_code": status.code(),
                        "duration_ms": duration_ms,
                        "output": combined.trim(),
                    }));
                }
                GateWaitOutcome::Completed(Err(err)) => {
                    failed_names.push(check.name.clone());
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": false,
                        "exit_code": serde_json::Value::Null,
                        "duration_ms": duration_ms,
                        "output": err.to_string(),
                    }));
                }
            }
        }

        let all_passed = failed_names.is_empty();
        let fail_summary = if all_passed {
            None
        } else {
            Some(format!("PR gates failed: {}", failed_names.join(", ")))
        };

        TurnJobResult {
            job_id: req.job_id,
            run_id: req.run_id,
            kind: TurnJobKind::PrGate,
            ok: all_passed,
            result: serde_json::json!({
                "passed": all_passed,
                "checks": receipts,
            }),
            error: fail_summary,
        }
    }

    async fn execute_push_stage_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
    ) -> TurnJobResult {
        let mut payload: PushStageJobPayload = match serde_json::from_value(req.payload) {
            Ok(p) => p,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PushStage,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(format!("invalid push_stage job payload: {err}")),
                };
            }
        };

        let branch = payload.branch.trim().to_string();
        if branch.is_empty() {
            zeroize_bundle(&mut payload.credentials);
            return TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PushStage,
                ok: false,
                result: serde_json::Value::Null,
                error: Some("push_stage branch must not be empty".to_string()),
            };
        }

        let remote = payload
            .remote
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("origin")
            .to_string();

        let workspace_dir = match self.workspace_dir_for_run(&req.run_id) {
            Ok(dir) => dir,
            Err(err) => {
                zeroize_bundle(&mut payload.credentials);
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PushStage,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let repo_dir = match payload.target_dir.as_deref() {
            Some(td) => match resolve_repo_target_dir(&workspace_dir, td) {
                Ok(d) => d,
                Err(err) => {
                    zeroize_bundle(&mut payload.credentials);
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PushStage,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            },
            None => workspace_dir,
        };

        let scratch_root = self.scratch_root();
        let cred_bundle = std::mem::take(&mut payload.credentials);
        // A push needs git credentials only: harness login files stay in
        // this job's scratch dir and never touch the (possibly live) checkout.
        let cred_guard = match ZeroizingCredentialGuard::materialize_for_shared_workspace(
            &scratch_root,
            None,
            &payload.env,
            cred_bundle,
        ) {
            Ok(g) => g,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PushStage,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let push_res = resolve_and_push_branch(
            &repo_dir,
            &remote,
            &branch,
            payload.staging_ref.as_deref(),
            payload.force,
            cred_guard.env(),
            &cancel,
        )
        .await;
        let result = match push_res {
            Ok(sha) => {
                let review = if payload.staging_ref.is_some() {
                    crate::git::staged_review(&repo_dir, &sha, cred_guard.env(), &cancel).await
                } else {
                    Ok(serde_json::Value::Null)
                };
                review.map(
                    |review| serde_json::json!({"branch":branch,"head_sha":sha,"review":review}),
                )
            }
            Err(err) => Err(err),
        };
        drop(cred_guard);

        match result {
            Ok(result) => TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PushStage,
                ok: true,
                result,
                error: None,
            },
            Err(err) => TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PushStage,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(err.to_string()),
            },
        }
    }
}

/// A `TurnJobKind::Subagent` request's payload, as the control plane's
/// dispatcher builds it. Shared by the process and microVM executors.
#[derive(Debug, Default, Deserialize)]
pub struct SubagentJobPayload {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub backend: String,
    /// `explorer` or `helper`.
    #[serde(default)]
    pub agent_type: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Run in an ephemeral git worktree merged back on success (helpers only).
    #[serde(default)]
    pub isolated: bool,
    #[serde(default)]
    pub mcp_url: Option<String>,
    /// Legacy dispatchers sent the parent run's MCP token. Ignored when a
    /// `policy_token` is present: subagents get no Vesper MCP tools.
    #[serde(default)]
    pub mcp_token: Option<String>,
    /// A policy-only token for the tool hook, sent with the job id header.
    #[serde(default)]
    pub policy_token: Option<String>,
    #[serde(default)]
    pub system_append: Option<String>,
    #[serde(default)]
    pub custom_command: Option<Vec<String>>,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The subagent's full harness spec (no MCP, no nested subagents,
    /// read-only for explorers, scope modes). Preferred over `scopes`.
    #[serde(default)]
    pub resolved_spec: Option<Resolved>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub credentials: PreparedCredentialBundle,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

impl SubagentJobPayload {
    /// The token the subagent's harness workspace carries: the policy-only
    /// one when sent, else whatever a legacy dispatcher passed.
    pub fn hook_token(&self) -> Option<&str> {
        self.policy_token
            .as_deref()
            .or(self.mcp_token.as_deref())
            .filter(|t| !t.trim().is_empty())
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct PrGateCheckSpec {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Capabilities the check needs (`needs:` in `.vesper/gates.yaml`).
    #[serde(default)]
    pub needs: Vec<String>,
    /// The CI job that also runs the check, if any.
    #[serde(default)]
    pub ci_job: String,
    /// `ci` for a check only CI runs.
    #[serde(default, rename = "where")]
    pub run_where: String,
    /// Globs (path sets expanded): the check doesn't apply when every changed
    /// path matches one (`skip_if_only:` in `.vesper/gates.yaml`).
    #[serde(default)]
    pub skip_if_only: Vec<String>,
    /// Globs: when set, the check applies only if a changed path matches one.
    #[serde(default)]
    pub when_changed: Vec<String>,
}

/// Why `check` is left to CI instead of run here, if it is: it is `where:
/// ci`, or CI runs it (`ci_job`) and this environment lacks something it
/// needs. `probe` runs a capability's availability script the way the check
/// would run and returns its exit code and stdout; `probed` keeps what each
/// probe found for the rest of the job.
pub async fn gate_check_deferral<F, Fut>(
    check: &PrGateCheckSpec,
    probed: &mut HashMap<String, Option<String>>,
    mut probe: F,
) -> Option<String>
where
    F: FnMut(&'static str) -> Fut,
    Fut: Future<Output = (Option<i32>, String)>,
{
    if check.run_where.trim().eq_ignore_ascii_case("ci") {
        return Some(gate_caps::ci_only_deferral(&check.ci_job));
    }
    if check.ci_job.trim().is_empty() {
        return None;
    }
    for need in &check.needs {
        let cap = need.trim().to_ascii_lowercase();
        let Some(script) = gate_caps::availability_script(&cap) else {
            continue;
        };
        let why = match probed.get(&cap) {
            Some(why) => why.clone(),
            None => {
                let (code, out) = probe(script).await;
                let why = gate_caps::unavailable_reason(&cap, code, &out);
                probed.insert(cap, why.clone());
                why
            }
        };
        if let Some(why) = why {
            return gate_caps::ci_deferral(&check.ci_job, &why);
        }
    }
    None
}

/// A deferred check's receipt: it counts as passed, and says why it didn't
/// run. `status`/`outcome` match the v2 engine's (`skipped`/`deferred`).
pub fn deferred_gate_receipt(check: &PrGateCheckSpec, reason: &str) -> serde_json::Value {
    serde_json::json!({
        "name": check.name,
        "command": check.command,
        "passed": true,
        "deferred": true,
        "status": "skipped",
        "outcome": "deferred",
        "exit_code": serde_json::Value::Null,
        "duration_ms": 0,
        "output": format!("deferred to CI: {reason}"),
    })
}

/// The receipt for a check the change doesn't touch (its `skip_if_only` or
/// `when_changed` paths), which passes without running.
pub fn not_applicable_gate_receipt(check: &PrGateCheckSpec, reason: &str) -> serde_json::Value {
    serde_json::json!({
        "name": check.name,
        "command": check.command,
        "passed": true,
        "status": "skipped",
        "outcome": "not_applicable",
        "exit_code": serde_json::Value::Null,
        "duration_ms": 0,
        "output": format!("skipped: {reason}"),
    })
}

#[derive(Debug, Default, Deserialize)]
pub struct PrGateJobPayload {
    #[serde(default)]
    pub op: Option<String>,
    #[serde(default)]
    pub directory: Option<String>,
    #[serde(default)]
    pub clean_worktree: bool,
    #[serde(default)]
    pub checks: Vec<PrGateCheckSpec>,
    #[serde(default)]
    pub disabled_gates: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PushStageJobPayload {
    /// The push request's repository, as the control plane stored it. A
    /// microVM node pushes from the host to this URL, never to the guest's
    /// `origin`, which the agent can rewrite.
    #[serde(default)]
    pub repo_url: Option<String>,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub staging_ref: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub target_dir: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub credentials: PreparedCredentialBundle,
}

/// How long a capability availability probe may take before it counts as
/// inconclusive (and the check runs).
const GATE_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Runs a capability probe `argv` (already sandbox-wrapped like the check)
/// with the check's environment, returning its exit code and stdout. A probe
/// that can't start or times out reports no exit code, so nothing is
/// deferred on its account.
async fn run_gate_probe(
    argv: Option<Vec<String>>,
    env: &BTreeMap<String, String>,
    dir: &Path,
) -> (Option<i32>, String) {
    let Some((program, args)) = argv.as_deref().and_then(<[String]>::split_first) else {
        return (None, String::new());
    };
    let mut cmd = Command::new(program);
    cmd.args(args);
    configure_agent_command(&mut cmd, env);
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    match tokio::time::timeout(GATE_PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ),
        _ => (None, String::new()),
    }
}

fn parse_simple_timeout_secs(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<u64>() {
        return (n > 0).then_some(n);
    }
    if let Some(m) = s.strip_suffix('m').and_then(|v| v.parse::<u64>().ok()) {
        return (m > 0).then_some(m.saturating_mul(60));
    }
    if let Some(sec) = s.strip_suffix('s').and_then(|v| v.parse::<u64>().ok()) {
        return (sec > 0).then_some(sec);
    }
    if let Some(h) = s.strip_suffix('h').and_then(|v| v.parse::<u64>().ok()) {
        return (h > 0).then_some(h.saturating_mul(3600));
    }
    None
}

fn normalize_gate_category(raw: &str) -> &str {
    match raw.trim() {
        "codegen_sync" | "codegen" => "codegen",
        "test" | "tests" => "tests",
        "build" => "build",
        "lint" => "lint",
        other => other,
    }
}

fn is_gate_category_disabled(category: &str, disabled_gates: &[String]) -> bool {
    let want = normalize_gate_category(category);
    disabled_gates
        .iter()
        .any(|d| normalize_gate_category(d).eq_ignore_ascii_case(want))
}

async fn load_checks_from_gates_yaml(
    repo_dir: &Path,
    disabled_gates: &[String],
) -> Vec<PrGateCheckSpec> {
    let path = repo_dir.join(".vesper/gates.yaml");
    let raw = match fs::read_to_string(&path).await {
        Ok(s) => s,
        Err(_) => match fs::read_to_string(repo_dir.join(".vesper/gates.yml")).await {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        },
    };
    parse_checks_from_gates_yaml_filtered(&raw, disabled_gates)
}

pub fn parse_checks_from_gates_yaml(raw: &str) -> Vec<PrGateCheckSpec> {
    parse_checks_from_gates_yaml_filtered(raw, &[])
}

pub fn parse_checks_from_gates_yaml_filtered(
    raw: &str,
    disabled_gates: &[String],
) -> Vec<PrGateCheckSpec> {
    if ["build", "lint", "tests", "codegen"]
        .iter()
        .all(|g| is_gate_category_disabled(g, disabled_gates))
    {
        return Vec::new();
    }
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Schema v2: top-level `checks: [{ id, name, gate, run, dir, timeout }]`
    if let Some(checks) = doc.get("checks").and_then(serde_yaml::Value::as_sequence) {
        let mut saw_any = false;
        for (idx, item) in checks.iter().enumerate() {
            let run_cmd = item
                .get("run")
                .and_then(serde_yaml::Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if run_cmd.is_empty() {
                continue;
            }
            saw_any = true;
            if let Some(gate) = item
                .get("gate")
                .or_else(|| item.get("category"))
                .and_then(serde_yaml::Value::as_str)
                && is_gate_category_disabled(gate, disabled_gates)
            {
                continue;
            }
            let name = item
                .get("name")
                .or_else(|| item.get("id"))
                .and_then(serde_yaml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("check-{}", idx + 1));
            let dir = item
                .get("dir")
                .and_then(serde_yaml::Value::as_str)
                .map(str::trim)
                .filter(|d| !d.is_empty() && *d != ".");
            let command = match dir {
                Some(d) => format!("cd {d} && {run_cmd}"),
                None => run_cmd.to_owned(),
            };
            let timeout_secs = item
                .get("timeout_seconds")
                .and_then(serde_yaml::Value::as_u64)
                .filter(|&s| s > 0)
                .or_else(|| {
                    item.get("timeout")
                        .and_then(serde_yaml::Value::as_str)
                        .and_then(parse_simple_timeout_secs)
                });
            let text = |key: &str| {
                item.get(key)
                    .and_then(serde_yaml::Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default()
            };
            let needs = item
                .get("needs")
                .and_then(serde_yaml::Value::as_sequence)
                .map(|seq| {
                    seq.iter()
                        .filter_map(serde_yaml::Value::as_str)
                        .map(|n| n.trim().to_owned())
                        .collect()
                })
                .unwrap_or_default();
            out.push(PrGateCheckSpec {
                name,
                command,
                timeout_secs,
                needs,
                ci_job: text("ci_job"),
                run_where: text("where"),
                ..PrGateCheckSpec::default()
            });
        }
        if saw_any {
            return out;
        }
    }
    // Schema v1: `commands: { build, lint, tests, codegen }`
    if let Some(commands) = doc.get("commands").and_then(serde_yaml::Value::as_mapping) {
        for group in ["build", "lint", "tests", "codegen"] {
            if is_gate_category_disabled(group, disabled_gates) {
                continue;
            }
            let Some(seq) = commands
                .get(serde_yaml::Value::String(group.to_string()))
                .and_then(serde_yaml::Value::as_sequence)
            else {
                continue;
            };
            for (idx, item) in seq.iter().enumerate() {
                let run_cmd = item
                    .get("run")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if run_cmd.is_empty() {
                    continue;
                }
                let name = item
                    .get("name")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("{group}-{}", idx + 1));
                let dir = item
                    .get("dir")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|d| !d.is_empty() && *d != ".");
                let command = match dir {
                    Some(d) => format!("cd {d} && {run_cmd}"),
                    None => run_cmd.to_owned(),
                };
                let timeout_secs = item
                    .get("timeout_seconds")
                    .and_then(serde_yaml::Value::as_u64)
                    .filter(|&s| s > 0);
                out.push(PrGateCheckSpec {
                    name,
                    command,
                    timeout_secs,
                    ..PrGateCheckSpec::default()
                });
            }
        }
    }
    out
}

/// Follows a turn's context size as its parser reads lines, for the chat's
/// context meter (the legacy runner's `on_context_tokens` callback).
#[derive(Debug, Default)]
pub struct ContextTracker {
    last: i64,
}

impl ContextTracker {
    /// A context-only [`RunnerTurnEvent::Usage`] when the parser's context
    /// size grew or shrank since the last call, so the control plane can
    /// update the meter mid-turn.
    pub fn observe(&mut self, n: i64) -> Option<RunnerTurnEvent> {
        if n <= 0 || n == self.last {
            return None;
        }
        self.last = n;
        Some(RunnerTurnEvent::Usage {
            usage: RunnerTurnUsage {
                context_tokens: n,
                ..RunnerTurnUsage::default()
            },
        })
    }

    /// The last context size seen, 0 when none was.
    pub fn last(&self) -> i64 {
        self.last
    }
}

/// The [`RunnerTurnEvent::RunEvent`] storing harness event `ev` in the
/// run's `run_events` with `sensitive` values redacted: every canonical
/// event the legacy runner's session stored, so not streaming text deltas.
pub fn stored_run_event(ev: &Event, sensitive: &[String]) -> Option<RunnerTurnEvent> {
    if let Some(EventBody::AssistantMessage {
        streaming: true, ..
    }) = ev.as_body()
    {
        return None;
    }
    let mut payload = serde_json::Value::Object(ev.payload.clone());
    let redactor = redactor_for_tokens(sensitive);
    if !redactor.is_empty() {
        let text = payload.to_string();
        let redacted = redactor.redact(&text);
        if redacted != text {
            payload = serde_json::from_str(&redacted).unwrap_or_else(|_| serde_json::json!({}));
        }
    }
    Some(RunnerTurnEvent::RunEvent {
        event_type: ev.kind.as_str().to_string(),
        payload,
    })
}

async fn materialize_rules_files(
    workspace_dir: &Path,
    rules_files: &[RulesFileSpec],
) -> Result<(), NodeError> {
    for rule in rules_files {
        let rel = validate_safe_relative_path(&rule.path)?;
        let mode = if rule.executable { 0o755 } else { 0o644 };
        safe_fs::write_file_in_root(workspace_dir, &rel, rule.content.as_bytes(), mode)?;
    }
    Ok(())
}

fn resolve_harness_kind(backend: &str) -> Option<HarnessKind> {
    if let Some(kind) = HarnessKind::from_alias(backend) {
        return Some(kind);
    }
    // When backend is an execution driver name ("microvm", "bwrap", "fake"),
    // default to Claude Code unless overridden by custom_command.
    match backend.trim().to_ascii_lowercase().as_str() {
        "microvm" | "bwrap" | "fake" => Some(HarnessKind::ClaudeCode),
        _ => None,
    }
}

impl ProcessTurnExecutor {
    fn run_main<'a>(
        &'a self,
        mut ctx: TurnExecutionContext,
        prepare_only: bool,
    ) -> BoxTurnFuture<'a> {
        Box::pin(async move {
            if prepare_only
                && (self.cfg.custom_command.is_some()
                    || self.sessions.has_idle(&ctx.spec.run_id)
                    || self.mode_for(&ctx.spec.isolation, &ctx.spec.run_id)
                        == NodeSandboxMode::Contained)
            {
                return Ok(TurnSettlement::default());
            }
            // An aside reading its parent's checkout keeps no warm session:
            // the session would outlive the scratch folder it runs in.
            let parent_dir = self.aside_parent_dir(&ctx.spec);
            if parent_dir.is_some() {
                if prepare_only {
                    return Ok(TurnSettlement::default());
                }
                ctx.spec.instant_chat = false;
            }
            if !ctx.spec.instant_chat || ctx.cancel.is_cancelled() {
                self.sessions.invalidate(&ctx.spec.run_id);
            }
            if ctx.cancel.is_cancelled() {
                return Err(NodeError::Cancelled);
            }
            let _workspace_use = self.run_locks.enter(&ctx.spec.run_id).await;
            // The parent's workspace stays put while the aside reads it.
            let _parent_use = match crate::turn_common::aside_parent_run(&ctx.spec) {
                Some(parent) if parent_dir.is_some() => Some(self.run_locks.enter(parent).await),
                _ => None,
            };

            let mut timer = TurnTimer::start();
            // A contained turn's processes (and its subagent and gate jobs)
            // run sandboxed; refuse early where that can't be enforced.
            let _contained = if normalize_isolation(&ctx.spec.isolation) == ISOLATION_CONTAINED {
                contained_preflight().await?;
                Some(self.enter_contained_run(&ctx.spec.run_id))
            } else {
                None
            };
            // An aside works in a scratch folder inside its parent's
            // checkout (removed when the turn ends); any other turn in its
            // own `<data_dir>/workspaces/<run_id>`.
            let aside = match &parent_dir {
                // Checked again now that the parent's lock is held: a release
                // may have removed it in between, and creating the scratch
                // folder would bring an empty checkout back.
                Some(parent) if self.aside_parent_dir(&ctx.spec).is_some() => {
                    AsidePlacement::create(parent, &ctx.spec.run_id).await
                }
                _ => None,
            };
            let workspace_dir = match &aside {
                Some(a) => a.scratch.clone(),
                None => self.workspace_dir_for_run(&ctx.spec.run_id)?,
            };
            fs::create_dir_all(&workspace_dir).await?;

            let scratch_root = self.scratch_root();
            let cred_bundle = std::mem::take(&mut ctx.spec.credentials);
            let GitAuthor {
                name: git_author_name,
                email: git_author_email,
            } = GitAuthor::from_bundle(&cred_bundle);

            // A CLI that may stay warm for the next turn keeps the env it
            // starts with, so its SSH key must outlive this turn.
            let may_stay_warm = ctx.spec.instant_chat
                && self.cfg.custom_command.is_none()
                && self.mode_for(&ctx.spec.isolation, &ctx.spec.run_id)
                    != NodeSandboxMode::Contained;
            let cred_guard = if may_stay_warm {
                ZeroizingCredentialGuard::materialize_for_warm_session(
                    &scratch_root,
                    Some(&workspace_dir),
                    &ctx.spec.env,
                    cred_bundle,
                    &self.session_ssh,
                    &ctx.spec.run_id,
                )?
            } else {
                ZeroizingCredentialGuard::materialize_for_workspace(
                    &scratch_root,
                    Some(&workspace_dir),
                    &ctx.spec.env,
                    cred_bundle,
                )?
            };

            let use_host_ssh = should_use_host_ssh(
                &ctx.spec.isolation,
                self.mode_for(&ctx.spec.isolation, &ctx.spec.run_id),
                cred_guard.env(),
                person_home().as_deref(),
                std::env::var_os("SSH_AUTH_SOCK").as_deref(),
            );

            if !ctx.spec.repo_checkouts.is_empty() {
                let checkout_repos =
                    resolve_host_repo_checkouts(&ctx.spec.repo_checkouts, use_host_ssh);
                prepare_repo_checkouts(
                    &workspace_dir,
                    &checkout_repos,
                    ctx.spec.hydrate_from_checkpoint,
                    ctx.spec.checkpoint_branch.as_deref(),
                    cred_guard.env(),
                    &git_author_name,
                    &git_author_email,
                    &ctx.cancel,
                )
                .await?;
                // A Plan turn can't fetch (its checkout is read-only to it),
                // so it reads origin as the node just fetched it.
                if !prepare_only && crate::turn_common::plan_mode(&ctx.spec) {
                    let notes = refresh_origin_for_plan(
                        &workspace_dir,
                        &checkout_repos,
                        cred_guard.env(),
                        &ctx.cancel,
                    )
                    .await;
                    if !notes.is_empty() {
                        ctx.spec.prompt =
                            format!("[Vesper: {}.]\n\n{}", notes.join("; "), ctx.spec.prompt);
                    }
                }
            }

            crate::turn_code::record_bases(&workspace_dir, &ctx.spec.repo_checkouts).await;

            materialize_rules_files(&workspace_dir, &ctx.spec.rules_files).await?;

            // The checkout the turn works in (and checkpoints). Keep the login files
            // just materialized out of the agent's own `git add -A`.
            let primary_dir = match ctx.spec.repo_checkouts.first() {
                Some(primary_repo) => {
                    resolve_repo_target_dir(&workspace_dir, &primary_repo.target_dir)?
                }
                None => workspace_dir.clone(),
            };
            if fs::metadata(primary_dir.join(".git")).await.is_ok() {
                ensure_local_exclude_patterns(&primary_dir, cred_guard.env()).await;
            }

            let mut image_attachments = Vec::new();
            if !ctx.spec.attachment_digests.is_empty() {
                let Some(blobs) = &self.blobs else {
                    return Err(NodeError::InvalidInput(
                        "turn requires attachment_digests but NodeCasBlobClient is not configured"
                            .into(),
                    ));
                };
                for att in &ctx.spec.attachment_digests {
                    let path = blobs.materialize_attachment(&workspace_dir, att).await?;
                    if att.content_type.starts_with("image/") {
                        image_attachments
                            .push(ImageAttachment::path(path.to_string_lossy().into_owned()));
                    }
                }
            }

            let _ = ctx.event_tx.send(RunnerTurnEvent::Lifecycle {
                state: "workspace_ready".to_string(),
                detail: Some(workspace_dir.to_string_lossy().into_owned()),
            });
            timer.workspace_ready();

            let run_res = self
                .run_harness_process(
                    HarnessProcessInput {
                        prepare_only,
                        workspace_dir: &workspace_dir,
                        extra_rw_dirs: Vec::new(),
                        parent_workspace: aside.as_ref().map(|a| a.parent.as_path()),
                        turn_scratch: cred_guard.scratch_dir(),
                        session_ssh: cred_guard.session_ssh(),
                        secret_files: cred_guard.secret_file_contents(),
                        spec: &ctx.spec,
                        launch_env_base: cred_guard.env(),
                        image_attachments,
                        custom_command_override: None,
                        cancel: &ctx.cancel,
                        subagent: None,
                        timer: Some(&mut timer),
                    },
                    &mut ctx.steer_rx,
                    &ctx.event_tx,
                )
                .await;
            if prepare_only {
                return run_res.map(|_| TurnSettlement::default());
            }
            if run_res.is_ok() {
                let _ = ctx.event_tx.send(timer.run_event(&ctx.spec));
            }

            let HarnessRunOutcome {
                mut settlement,
                transcript: mut transcript_bytes,
                reported_images,
                harness_home,
                extra_tmp_dirs,
            } = match run_res {
                Ok(outcome) => outcome,
                Err(NodeError::Cancelled) => HarnessRunOutcome {
                    settlement: TurnSettlement {
                        session_id: None,
                        exit_code: Some(130),
                        usage: RunnerTurnUsage::default(),
                        final_text: String::new(),
                        checkpoint_branch: None,
                        commit_sha: None,
                        checkpoint_error: None,
                        error: Some("cancelled".to_string()),
                        refreshed_logins: Vec::new(),
                    },
                    ..Default::default()
                },
                Err(err) => {
                    drop(cred_guard);
                    return Err(err);
                }
            };

            let effective_checkpoint_branch = ctx
                .spec
                .checkpoint_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    ctx.spec
                        .repo_checkouts
                        .first()
                        .and_then(|r| r.checkpoint_branch.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .map(ToOwned::to_owned);

            settlement.checkpoint_branch = effective_checkpoint_branch.clone();

            // Post-turn non-destructive shadow-index checkpoint capture & push
            // (including on timeout), executed BEFORE dropping `cred_guard`!
            if let Some(ref cp_branch) = effective_checkpoint_branch
                && fs::metadata(primary_dir.join(".git")).await.is_ok()
            {
                let cp_outcome = capture_and_push_shadow_checkpoint(
                    &primary_dir,
                    &scratch_root,
                    &ctx.spec.turn_id,
                    cp_branch,
                    cred_guard.env(),
                    cred_guard.materialized_files(),
                )
                .await;
                settlement.commit_sha = cp_outcome.commit_sha;
                settlement.checkpoint_error = cp_outcome.checkpoint_error;
            }

            // The turn's code changes and pushed work branches, for the
            // control plane's changes card and branch records.
            if !ctx.spec.repo_checkouts.is_empty() {
                let mut redactor = TurnRedactor::builder()
                    .env(cred_guard.env())
                    .token(ctx.spec.mcp_token.as_deref());
                for content in cred_guard.secret_file_contents() {
                    redactor = redactor.file_content(content);
                }
                let turn_ok = settlement.error.is_none() && settlement.exit_code == Some(0);
                let code = crate::turn_code::collect(
                    &workspace_dir,
                    &ctx.spec.repo_checkouts,
                    turn_ok,
                    &redactor.build(),
                )
                .await;
                for event in code.events() {
                    let _ = ctx.event_tx.send(event);
                }
            }

            // Scrub & unlink ephemeral turn credentials immediately after git push.
            drop(cred_guard);

            if crate::images::enabled(&ctx.spec) {
                let max_files = ctx.spec.effective_outbox_max_files();
                let max_bytes = ctx.spec.effective_outbox_max_file_bytes();
                let mut files =
                    safe_fs::drain_images_with_limits(&workspace_dir, max_files, max_bytes)
                        .unwrap_or_else(|| {
                            let _ = ctx.event_tx.send(crate::images::outbox_warning());
                            Vec::new()
                        });
                if settlement.error.is_none() && settlement.exit_code == Some(0) {
                    if files.is_empty()
                        && let Some(kind) = resolve_harness_kind(&ctx.spec.backend)
                        && vesper_harness::agentdef::caps_of(kind.as_str())
                            .workflow_image_delivery()
                            == vesper_harness::agentdef::ImageDelivery::Collected
                        && let Some(home) = harness_home.as_deref()
                    {
                        files = vesper_harness::registry::collect_generated_images(
                            kind.as_str(),
                            home,
                            &extra_tmp_dirs,
                            settlement.session_id.as_deref().unwrap_or(""),
                            &reported_images,
                            max_files,
                            max_bytes,
                        );
                    }
                    if let Some(blobs) = &self.blobs {
                        crate::images::stage(blobs, &ctx.spec, files).await;
                    }
                }
            }
            // Best-effort non-fatal turn transcript upload to CAS blob store.
            if let Some(blobs) = &self.blobs {
                if transcript_bytes.is_empty() && !settlement.final_text.is_empty() {
                    transcript_bytes.extend_from_slice(settlement.final_text.as_bytes());
                }
                upload_transcript(
                    blobs,
                    &ctx.spec.run_id,
                    &ctx.spec.turn_id,
                    ctx.spec.seq,
                    transcript_bytes,
                )
                .await;
            }

            Ok(settlement)
        })
    }
}

impl TurnExecutor for ProcessTurnExecutor {
    fn workspace_host_path(&self, run_id: &str) -> Option<String> {
        let dir = self.workspace_dir_for_run(run_id).ok()?;
        let rel = dir.file_name()?;
        let root = host_path(&self.cfg.data_dir);
        Some(
            root.join("workspaces")
                .join(rel)
                .to_string_lossy()
                .into_owned(),
        )
    }

    fn clear_idle_sessions(&self) {
        self.sessions.clear();
        self.classifier.clear();
    }

    fn supports_tool_classifier(&self) -> bool {
        true
    }

    fn plan_write_guard_isolations(&self) -> Vec<&'static str> {
        crate::plan_guard::guarded_isolations(self.cfg.sandbox_mode)
    }

    fn classify_tool<'a>(
        &'a self,
        req: vesper_node_proto::ClassifyToolRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = vesper_node_proto::ClassifyToolResult> + Send + 'a>> {
        Box::pin(async move { self.classifier.classify(&self.cfg, req, cancel).await })
    }

    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
        self.run_main(ctx, false)
    }

    fn prepare_chat<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
        self.run_main(ctx, true)
    }
    fn execute_turn_job<'a>(
        &'a self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> Pin<Box<dyn Future<Output = TurnJobResult> + Send + 'a>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: req.kind,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some("cancelled".to_string()),
                };
            }
            let _workspace_use = self.run_locks.enter(&req.run_id).await;
            match req.kind {
                TurnJobKind::Subagent => self.execute_subagent_job(req, cancel, event_tx).await,
                TurnJobKind::PrGate => self.execute_pr_gate_job(req, cancel).await,
                TurnJobKind::PushStage => self.execute_push_stage_job(req, cancel).await,
            }
        })
    }
}

fn should_use_host_ssh(
    isolation: &str,
    mode: NodeSandboxMode,
    cred_env: &BTreeMap<String, String>,
    home: Option<&Path>,
    ssh_auth_sock: Option<&std::ffi::OsStr>,
) -> bool {
    normalize_isolation(isolation) == ISOLATION_HOST
        && mode == NodeSandboxMode::Process
        && host_ssh_configured(cred_env, home, ssh_auth_sock)
}

#[cfg(test)]
mod host_ssh_tests {
    use super::*;
    use vesper_node_proto::ISOLATION_MICROVM;

    #[test]
    fn host_ssh_only_enables_for_unsandboxed_host_isolation() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join(".ssh")).expect("mkdir .ssh");
        std::fs::write(tmp.path().join(".ssh/id_ed25519"), "fake").expect("write key");
        let empty = BTreeMap::new();

        assert!(should_use_host_ssh(
            ISOLATION_HOST,
            NodeSandboxMode::Process,
            &empty,
            Some(tmp.path()),
            None,
        ));
        assert!(!should_use_host_ssh(
            ISOLATION_CONTAINED,
            NodeSandboxMode::Contained,
            &empty,
            Some(tmp.path()),
            None,
        ));
        assert!(!should_use_host_ssh(
            ISOLATION_CONTAINED,
            NodeSandboxMode::Process,
            &empty,
            Some(tmp.path()),
            None,
        ));
        assert!(!should_use_host_ssh(
            ISOLATION_HOST,
            NodeSandboxMode::Bwrap,
            &empty,
            Some(tmp.path()),
            None,
        ));
        assert!(!should_use_host_ssh(
            ISOLATION_MICROVM,
            NodeSandboxMode::Process,
            &empty,
            Some(tmp.path()),
            None,
        ));
        assert!(!should_use_host_ssh(
            "",
            NodeSandboxMode::Process,
            &empty,
            Some(tmp.path()),
            None,
        ));
    }

    #[test]
    fn process_executor_reports_canonical_workspace_host_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let exec = ProcessTurnExecutor::new(ProcessTurnExecutorConfig::from_env(tmp.path()), None);
        let expected = host_path(tmp.path())
            .join("workspaces")
            .join("run-123")
            .to_string_lossy()
            .into_owned();
        assert_eq!(exec.workspace_host_path("run-123"), Some(expected));
        assert_eq!(exec.workspace_host_path("../escape"), None);
        assert_eq!(exec.workspace_host_path(""), None);
    }

    #[test]
    fn harness_collection_dirs_reads_home_and_deduped_tmp_dirs() {
        let env = BTreeMap::from([
            ("HOME".to_owned(), "/tmp/node-home".to_owned()),
            ("TMPDIR".to_owned(), "/tmp/turn-tmp".to_owned()),
            ("TEMP".to_owned(), "/tmp/turn-tmp".to_owned()),
            ("TMP".to_owned(), "/tmp/turn-tmp-2".to_owned()),
        ]);
        let (home, tmps) = harness_collection_dirs(&env);
        assert_eq!(home, Some(PathBuf::from("/tmp/node-home")));
        assert_eq!(
            tmps,
            vec![
                PathBuf::from("/tmp/turn-tmp"),
                PathBuf::from("/tmp/turn-tmp-2"),
            ]
        );
    }
}
