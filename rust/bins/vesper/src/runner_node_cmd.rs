//! CLI entrypoints for zero-DB `vesper runner` (`enroll`, `drain`, and outbound Node Link `connect`)
//! plus the in-process loopback `NodeLinkClient` helpers (`provision_local_loopback_node`,
//! `spawn_local_loopback_node`) shared by `vesper app` and `vesper serve`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use clap::{Args, Subcommand};
use reqwest::Url;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use vesper_node::{
    EnrollNodeRequest, EnrolledNodeCredentials, NODE_KEY_FILENAME, NodeCasBlobClient,
    NodeCasBlobConfig, NodeError, NodeLinkClient, NodeLinkConfig, NodeSandboxMode,
    ProcessTurnExecutor, ProcessTurnExecutorConfig, TurnExecutor, detect_hostname,
};
use vesper_node_proto::{ISOLATION_HOST, ISOLATION_MICROVM};

use crate::commands::Shutdown;

const DEFAULT_RUNNER_DATA_DIR: &str = "/var/lib/vesper-runner";

/// The file in a runner's data dir that `vesper runner connect` holds an
/// exclusive lock on while it runs, with its pid inside.
const RUNNER_LOCK_FILENAME: &str = "runner.lock";

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerCliArgs {
    #[command(subcommand)]
    pub action: Option<RunnerSubcommand>,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum RunnerSubcommand {
    /// Redeem a one-time `vre_…` enrollment code (from `RUNNER_ENROLL_TOKEN` or
    /// `RUNNER_ENROLL_TOKEN_FILE`) into `<data_dir>/node.key`.
    Enroll(RunnerEnrollArgs),
    /// Cordon/drain this enrolled runner node over the control-plane API.
    Drain(RunnerDrainArgs),
    /// Run zero-DB compute node over outbound WebSocket Node Link.
    Connect(RunnerConnectArgs),
}

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerEnrollArgs {
    #[arg(
        long = "server-url",
        visible_alias = "server",
        env = "RUNNER_SERVER_URL"
    )]
    pub server_url: String,
    #[arg(
        long = "data-dir",
        env = "RUNNER_DATA_DIR",
        default_value = DEFAULT_RUNNER_DATA_DIR
    )]
    pub data_dir: PathBuf,
    #[arg(long = "node-id", env = "RUNNER_NODE_ID")]
    pub node_id: Option<String>,
    #[arg(long = "name", env = "RUNNER_NODE_NAME")]
    pub name: Option<String>,
    #[arg(long = "slots", env = "RUNNER_MAX_CONCURRENT", default_value_t = 4)]
    pub slots: u32,
    #[arg(long = "ac-only", env = "RUNNER_AC_ONLY", default_value_t = false)]
    pub ac_only: bool,
}

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerDrainArgs {
    #[arg(
        long = "server-url",
        visible_alias = "server",
        env = "RUNNER_SERVER_URL",
        default_value = ""
    )]
    pub server_url: String,
    #[arg(
        long = "data-dir",
        env = "RUNNER_DATA_DIR",
        default_value = DEFAULT_RUNNER_DATA_DIR
    )]
    pub data_dir: PathBuf,
    #[arg(long = "node-id", env = "RUNNER_NODE_ID")]
    pub node_id: Option<String>,
    #[arg(long = "timeout-secs", default_value_t = 30)]
    pub timeout_secs: u64,
}

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerConnectArgs {
    #[arg(
        long = "server-url",
        visible_alias = "server",
        env = "RUNNER_SERVER_URL",
        default_value = ""
    )]
    pub server_url: String,
    #[arg(
        long = "data-dir",
        env = "RUNNER_DATA_DIR",
        default_value = DEFAULT_RUNNER_DATA_DIR
    )]
    pub data_dir: PathBuf,
    #[arg(long = "node-id", env = "RUNNER_NODE_ID")]
    pub node_id: Option<String>,
    #[arg(long = "name", env = "RUNNER_NODE_NAME")]
    pub name: Option<String>,
    #[arg(long = "slots", env = "RUNNER_MAX_CONCURRENT")]
    pub slots: Option<u32>,
    #[arg(long = "ac-only", env = "RUNNER_AC_ONLY", default_value_t = false)]
    pub ac_only: bool,
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Enforces the execution plane's Zero-DB / Zero-Secret runtime invariant:
/// `vesper runner` never sees the control plane's database or secrets key.
pub fn enforce_zero_db_env_with<F>(mut lookup: F) -> anyhow::Result<()>
where
    F: FnMut(&str) -> Option<String>,
{
    if lookup("SECRETS_KEY").is_some_and(|v| !v.trim().is_empty()) {
        bail!(
            "vesper runner refuses to start with SECRETS_KEY in the environment \
             (Zero-Secret execution plane invariant); unset SECRETS_KEY"
        );
    }
    if lookup("DATABASE_URL").is_some_and(|v| !v.trim().is_empty()) {
        bail!(
            "vesper runner refuses to start with DATABASE_URL in the environment \
             (Zero-DB execution plane invariant); unset DATABASE_URL. To run turns on \
             the same box as the API, set RUNNER_BACKEND on `vesper serve` instead"
        );
    }
    Ok(())
}

fn enforce_zero_db_env() -> anyhow::Result<()> {
    enforce_zero_db_env_with(|k| std::env::var(k).ok())
}

fn shutdown_to_token(shutdown: Shutdown) -> CancellationToken {
    let cancel = CancellationToken::new();
    let child = cancel.clone();
    tokio::spawn(async move {
        shutdown.wait().await;
        child.cancel();
    });
    cancel
}

fn read_enroll_token_from_env() -> anyhow::Result<String> {
    if let Some(tok) = non_empty_env("RUNNER_ENROLL_TOKEN") {
        return Ok(tok);
    }
    if let Some(file_path) = non_empty_env("RUNNER_ENROLL_TOKEN_FILE") {
        let raw = std::fs::read_to_string(&file_path).with_context(|| {
            format!("RUNNER_ENROLL_TOKEN_FILE ({file_path}) does not exist or is not readable")
        })?;
        let cleaned: String = raw.chars().filter(|&c| c != '\r' && c != '\n').collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            bail!("RUNNER_ENROLL_TOKEN_FILE ({file_path}) is empty");
        }
        return Ok(trimmed.to_string());
    }
    bail!(
        "missing runner enrollment token: set RUNNER_ENROLL_TOKEN or RUNNER_ENROLL_TOKEN_FILE \
         (enrollment tokens are never passed on CLI argv)"
    )
}

async fn resolve_enrolled_credentials(
    data_dir: &Path,
    server_url_override: &str,
    node_id_override: Option<&str>,
) -> anyhow::Result<EnrolledNodeCredentials> {
    let disk_creds = match vesper_node::enroll::load_node_credentials(data_dir).await {
        Ok(c) => Some(c),
        Err(NodeError::NotFound(_)) => None,
        Err(err) => return Err(anyhow!(err)).context("load runner node credentials"),
    };

    let node_token = if let Some(env_tok) = non_empty_env("RUNNER_NODE_TOKEN") {
        vesper_node::validate_node_token(&env_tok).context("validate RUNNER_NODE_TOKEN")?
    } else if let Some(c) = &disk_creds {
        c.node_token.clone()
    } else {
        bail!(
            "runner node is not enrolled: neither RUNNER_NODE_TOKEN nor {} exists",
            data_dir.join(NODE_KEY_FILENAME).display()
        );
    };

    let server_url = if !server_url_override.trim().is_empty() {
        server_url_override.trim().trim_end_matches('/').to_string()
    } else if let Some(env_url) = non_empty_env("RUNNER_SERVER_URL") {
        env_url.trim_end_matches('/').to_string()
    } else if let Some(c) = &disk_creds
        && !c.server_url.trim().is_empty()
    {
        c.server_url.trim().trim_end_matches('/').to_string()
    } else {
        bail!("missing control-plane server URL: pass --server-url or set RUNNER_SERVER_URL");
    };

    let node_id = if let Some(id) = node_id_override.map(str::trim).filter(|s| !s.is_empty()) {
        id.to_string()
    } else if let Some(env_id) = non_empty_env("RUNNER_NODE_ID") {
        env_id
    } else if let Some(c) = &disk_creds
        && !c.node_id.trim().is_empty()
    {
        c.node_id.trim().to_string()
    } else {
        format!("node-{}", detect_hostname())
    };

    let workspace_id = disk_creds.map(|c| c.workspace_id).unwrap_or_default();

    Ok(EnrolledNodeCredentials {
        node_id,
        workspace_id,
        server_url,
        node_token,
    })
}

/// What runs a standalone `vesper runner`'s turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerExecutorKind {
    /// Harness processes on this machine: `Bwrap` wraps them, `Process` runs
    /// them directly.
    Process(NodeSandboxMode),
    /// Each run in its own microVM (macOS Virtualization.framework).
    MicroVm,
}

/// How a standalone `vesper runner` executes turns, resolved from `RUNNER_BACKEND`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerConnectMode {
    pub executor: RunnerExecutorKind,
    /// Isolation the node serves (`ISOLATION_MICROVM` or `ISOLATION_HOST`).
    pub isolation: &'static str,
    /// Driver advertised in `backends` and as `backend:<driver>` in capabilities.
    pub driver: &'static str,
}

impl RunnerConnectMode {
    /// `(backends, capabilities)` advertised to the control plane.
    #[must_use]
    pub fn profile(&self) -> (Vec<String>, Vec<String>) {
        if self.executor == RunnerExecutorKind::MicroVm {
            // The same profile `vesper app`'s microVM node advertises.
            return loopback_app_node_profile("microvm");
        }
        let mut backends = vesper_node::default_node_backends();
        if !backends.iter().any(|b| b.eq_ignore_ascii_case(self.driver)) {
            backends.push(self.driver.to_string());
        }
        let capabilities = vec![self.driver.to_string(), format!("backend:{}", self.driver)];
        (backends, capabilities)
    }
}

/// Maps `RUNNER_BACKEND` to the mode a standalone `vesper runner` runs in.
///
/// `bwrap_on_path` says whether `bwrap` can be found; `fake_bins_set` whether both
/// `RUNNER_CLAUDE_BIN` and `RUNNER_CODEX_BIN` are set (required for `fake`);
/// `microvm_supported` whether this machine runs microVMs (macOS). `microvm`
/// must be asked for: unset is refused, so a server box never boots VMs by
/// accident.
pub fn resolve_runner_connect_mode(
    backend_env: &str,
    bwrap_on_path: bool,
    fake_bins_set: bool,
    microvm_supported: bool,
) -> anyhow::Result<RunnerConnectMode> {
    let norm = backend_env.trim().to_ascii_lowercase();
    let microvm_hint = if microvm_supported {
        "RUNNER_BACKEND=microvm (a microVM per run)"
    } else {
        "RUNNER_BACKEND=microvm on a Mac"
    };
    match norm.as_str() {
        "bwrap" => Ok(RunnerConnectMode {
            executor: RunnerExecutorKind::Process(NodeSandboxMode::Bwrap),
            isolation: ISOLATION_MICROVM,
            driver: "bwrap",
        }),
        "auto" if bwrap_on_path => Ok(RunnerConnectMode {
            executor: RunnerExecutorKind::Process(NodeSandboxMode::Bwrap),
            isolation: ISOLATION_MICROVM,
            driver: "bwrap",
        }),
        "auto" => bail!(
            "RUNNER_BACKEND=auto found no `bwrap` on PATH. Install bubblewrap, set \
             RUNNER_BACKEND=host to run turns directly on this machine, or use {microvm_hint}"
        ),
        "microvm" if microvm_supported => Ok(RunnerConnectMode {
            executor: RunnerExecutorKind::MicroVm,
            isolation: ISOLATION_MICROVM,
            driver: "microvm",
        }),
        "microvm" => bail!(
            "a standalone `vesper runner` runs microVMs only on macOS. Set RUNNER_BACKEND=bwrap \
             (Linux sandbox) or RUNNER_BACKEND=host (run turns directly on this machine)"
        ),
        "host" => Ok(RunnerConnectMode {
            executor: RunnerExecutorKind::Process(NodeSandboxMode::Process),
            isolation: ISOLATION_HOST,
            driver: "host",
        }),
        "fake" => {
            if !fake_bins_set {
                bail!(
                    "RUNNER_BACKEND=fake needs RUNNER_CLAUDE_BIN and RUNNER_CODEX_BIN set to fake \
                     harness binaries"
                );
            }
            Ok(RunnerConnectMode {
                executor: RunnerExecutorKind::Process(NodeSandboxMode::Process),
                isolation: ISOLATION_MICROVM,
                driver: "fake",
            })
        }
        "" => bail!(
            "RUNNER_BACKEND is unset: choose how `vesper runner` runs turns. Set \
             RUNNER_BACKEND=bwrap (Linux sandbox), RUNNER_BACKEND=host (run turns directly on \
             this machine) or {microvm_hint}"
        ),
        other => bail!(
            "unsupported RUNNER_BACKEND {other:?} for `vesper runner`; use bwrap, auto, host, \
             microvm or fake"
        ),
    }
}

pub use vesper_node::executor::find_executable_on_path;

fn resolve_runner_connect_mode_from_env() -> anyhow::Result<RunnerConnectMode> {
    let path = std::env::var("PATH").unwrap_or_default();
    let bwrap_on_path = non_empty_env("VESPER_BWRAP_BIN").is_some()
        || find_executable_on_path("bwrap", &path).is_some();
    let fake_bins_set =
        non_empty_env("RUNNER_CLAUDE_BIN").is_some() && non_empty_env("RUNNER_CODEX_BIN").is_some();
    resolve_runner_connect_mode(
        &non_empty_env("RUNNER_BACKEND").unwrap_or_default(),
        bwrap_on_path,
        fake_bins_set,
        cfg!(target_os = "macos"),
    )
}

pub async fn run_runner_cli(args: RunnerCliArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    enforce_zero_db_env()?;

    match args.action {
        Some(RunnerSubcommand::Enroll(enroll_args)) => run_enroll(enroll_args).await,
        Some(RunnerSubcommand::Drain(drain_args)) => run_drain(drain_args, shutdown).await,
        Some(RunnerSubcommand::Connect(connect_args)) => run_connect(connect_args, shutdown).await,
        None => {
            let default_connect = RunnerConnectArgs {
                server_url: non_empty_env("RUNNER_SERVER_URL").unwrap_or_default(),
                data_dir: non_empty_env("RUNNER_DATA_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(DEFAULT_RUNNER_DATA_DIR)),
                node_id: non_empty_env("RUNNER_NODE_ID"),
                name: non_empty_env("RUNNER_NODE_NAME"),
                slots: non_empty_env("RUNNER_MAX_CONCURRENT").and_then(|v| v.parse::<u32>().ok()),
                ac_only: non_empty_env("RUNNER_AC_ONLY")
                    .and_then(|v| v.parse::<bool>().ok())
                    .unwrap_or(false),
            };
            run_connect(default_connect, shutdown).await
        }
    }
}

async fn run_enroll(args: RunnerEnrollArgs) -> anyhow::Result<()> {
    let mut enroll_token = read_enroll_token_from_env()?;
    let mut req = EnrollNodeRequest::detect(&args.data_dir);
    if let Some(node_id) = args
        .node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.node_id = node_id.to_string();
        req.name = node_id.to_string();
    }
    if let Some(name) = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.name = name.to_string();
    }
    req.slot_limit = args.slots.max(1);
    req.ac_only = args.ac_only;
    let mode = resolve_runner_connect_mode_from_env()?;
    let (backends, capabilities) = mode.profile();
    req.backends = backends;
    req.capabilities.extend(capabilities);

    let enroll_res = vesper_node::enroll::enroll_node(&args.server_url, &enroll_token, &req).await;
    vesper_node::zeroize_string(&mut enroll_token);
    let creds = enroll_res.context("enroll runner node")?;

    tracing::info!(
        node_id = %creds.node_id,
        workspace_id = %creds.workspace_id,
        server_url = %creds.server_url,
        key_path = %args.data_dir.join(NODE_KEY_FILENAME).display(),
        "enrolled zero-DB runner node"
    );
    Ok(())
}

async fn run_drain(args: RunnerDrainArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let creds =
        resolve_enrolled_credentials(&args.data_dir, &args.server_url, args.node_id.as_deref())
            .await?;

    let timeout = Duration::from_secs(args.timeout_secs);
    let drain_fut = vesper_node::enroll::wait_for_node_drained(
        &creds.server_url,
        &creds.node_token,
        &creds.node_id,
        timeout,
    );

    let status = tokio::select! {
        res = drain_fut => res.context("drain runner node")?,
        () = shutdown.wait() => bail!("drain interrupted by shutdown signal"),
    };

    if status.active_slots > 0 {
        bail!(
            "runner node {} still has {} active slot(s) after {}s drain timeout",
            status.node_id,
            status.active_slots,
            args.timeout_secs
        );
    }

    tracing::info!(
        node_id = %status.node_id,
        admin_state = %status.admin_state,
        "runner node drained cleanly (active_slots=0)"
    );
    Ok(())
}

/// Takes the exclusive lock on `data_dir` that `vesper runner connect` holds
/// for its whole life, or fails naming the process that holds it.
///
/// Two runners on one data dir share its VM disks (the second can't attach a
/// disk the first one's VM holds, so its turns fail), its `vesper-vz` socket
/// and its node credential (the server hands the node's session to whichever
/// connected last, cutting the other's turns every few seconds). The lock is
/// released when the returned file closes, so a killed runner leaves none.
fn lock_runner_data_dir(data_dir: &Path) -> anyhow::Result<std::fs::File> {
    use std::io::Write as _;

    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("create runner data dir {}", data_dir.display()))?;
    let path = data_dir.join(RUNNER_LOCK_FILENAME);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            let holder = std::fs::read_to_string(&path)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map_or_else(|| "another process".to_owned(), |pid| format!("pid {pid}"));
            bail!(
                "another `vesper runner` ({holder}) is already running on data dir {}; \
                 stop it first (two runners on one data dir fight over its VM disks and \
                 its node's session)",
                data_dir.display()
            );
        }
        Err(std::fs::TryLockError::Error(err)) if lock_unsupported(&err) => {
            // Some network and FUSE filesystems have no `flock`: run as before
            // rather than refuse to start.
            tracing::warn!(
                path = %path.display(),
                %err,
                "can't lock the runner data dir on this filesystem; not guarding against a second runner"
            );
            return Ok(file);
        }
        Err(std::fs::TryLockError::Error(err)) => {
            return Err(err).with_context(|| format!("lock {}", path.display()));
        }
    }
    // Only for the message above: the lock, not this pid, is what counts.
    file.set_len(0)
        .and_then(|()| writeln!(file, "{}", std::process::id()))
        .with_context(|| format!("write {}", path.display()))?;
    Ok(file)
}

/// Whether a lock error means the filesystem can't lock at all
/// (`ENOTSUP`/`EOPNOTSUPP`, or `ENOLCK` from NFS without a lock manager).
fn lock_unsupported(err: &std::io::Error) -> bool {
    #[cfg(target_os = "linux")]
    const ENOLCK: i32 = 37;
    #[cfg(target_os = "macos")]
    const ENOLCK: i32 = 77;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    const ENOLCK: i32 = i32::MIN;
    err.kind() == std::io::ErrorKind::Unsupported || err.raw_os_error() == Some(ENOLCK)
}

async fn run_connect(args: RunnerConnectArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let _data_dir_lock = lock_runner_data_dir(&args.data_dir)?;
    let slot_limit = args
        .slots
        .or_else(|| non_empty_env("RUNNER_MAX_CONCURRENT").and_then(|v| v.parse::<u32>().ok()))
        .unwrap_or(4)
        .max(1);
    let ac_only = args.ac_only
        || non_empty_env("RUNNER_AC_ONLY")
            .and_then(|v| v.parse::<bool>().ok())
            .unwrap_or(false);

    let mode = resolve_runner_connect_mode_from_env()?;

    let has_enrolled_key = non_empty_env("RUNNER_NODE_TOKEN").is_some()
        || args.data_dir.join(NODE_KEY_FILENAME).is_file();
    if !has_enrolled_key && let Ok(mut enroll_token) = read_enroll_token_from_env() {
        let enroll_server_url = if !args.server_url.trim().is_empty() {
            args.server_url.trim().trim_end_matches('/').to_string()
        } else if let Some(env_url) = non_empty_env("RUNNER_SERVER_URL") {
            env_url.trim_end_matches('/').to_string()
        } else {
            vesper_node::zeroize_string(&mut enroll_token);
            bail!(
                "missing control-plane server URL for auto-enrollment: pass --server-url or set RUNNER_SERVER_URL"
            );
        };
        let enroll_args = RunnerEnrollArgs {
            server_url: enroll_server_url,
            data_dir: args.data_dir.clone(),
            node_id: args.node_id.clone(),
            name: args.name.clone(),
            slots: slot_limit,
            ac_only,
        };
        vesper_node::zeroize_string(&mut enroll_token);
        run_enroll(enroll_args)
            .await
            .context("auto-enroll runner node before connect")?;
    }

    let creds =
        resolve_enrolled_credentials(&args.data_dir, &args.server_url, args.node_id.as_deref())
            .await?;

    let blob_client = Arc::new(
        NodeCasBlobClient::new(NodeCasBlobConfig::new(
            &args.data_dir,
            &creds.server_url,
            &creds.node_token,
        ))
        .context("initialize CAS blob client")?,
    );
    let cancel = shutdown_to_token(shutdown);
    let mut registry = vesper_node::NodeJobRegistry::new();
    let mut workload_handler = None;
    let mut config_handler = None;
    let mut microvm = None;
    // A process node lists the harnesses it can run; a microVM node's image
    // carries them all, so it lists none (any harness).
    let mut harness_caps = Vec::new();
    let executor: Arc<dyn TurnExecutor> = match mode.executor {
        RunnerExecutorKind::MicroVm => {
            let node = crate::subcommands::build_remote_microvm_node(
                &args.data_dir,
                &creds.server_url,
                blob_client,
                cancel.clone(),
            )
            .await
            .context("start the microVM backend")?;
            let mut node = node;
            registry = std::mem::take(&mut node.job_registry);
            workload_handler = Some(Arc::clone(&node.workload_handler));
            config_handler = Some(Arc::clone(&node.config_handler));
            let executor = Arc::clone(&node.executor);
            microvm = Some(node);
            executor
        }
        RunnerExecutorKind::Process(sandbox) => {
            let mut exec_cfg =
                ProcessTurnExecutorConfig::from_env(&args.data_dir).with_sandbox_mode(sandbox);
            if mode.isolation == ISOLATION_HOST && cfg!(target_os = "macos") {
                // Host turns on a Mac get the person's login-shell PATH, as
                // `vesper app`'s host node does: a runner the Mac app starts
                // inherits launchd's minimal PATH, with no `claude` or `codex`.
                let path = resolve_login_shell_path().await;
                let (extra_env, overrides) =
                    host_node_exec_settings(&path, &exec_cfg.binary_overrides);
                exec_cfg = exec_cfg.with_extra_env(extra_env);
                exec_cfg.binary_overrides = overrides;
            }
            registry.register(
                vesper_node_proto::NodeJobKind::ReadWorkspaceFile,
                Arc::new(vesper_node::ProcessReadWorkspaceFileHandler::new(
                    args.data_dir.join("workspaces"),
                )),
            );
            if mode.isolation == ISOLATION_HOST
                || non_empty_env(vesper_node::RUNNER_KUBECTL_BIN_ENV).is_some()
            {
                let k8s_path = exec_cfg
                    .extra_env
                    .get("PATH")
                    .cloned()
                    .or_else(|| std::env::var("PATH").ok())
                    .unwrap_or_default();
                maybe_register_k8s_snapshot(&mut registry, &k8s_path);
                if mode.isolation == ISOLATION_HOST {
                    maybe_register_runner_deploy(&mut registry, &k8s_path, &args.data_dir);
                    vesper_node::helm::register_control_upgrade(
                        &mut registry,
                        &k8s_path,
                        &args.data_dir,
                        &creds.server_url,
                    );
                }
            }
            harness_caps = exec_cfg.harness_capabilities();
            if cfg!(target_os = "linux") {
                // Plan-login model listings and usage checks, which otherwise
                // only a microVM node answers. Not on a Mac host node: there
                // Claude Code reads its login from the person's Keychain.
                Arc::new(crate::node_jobs::process_utility::ProcessUtilityCli::new(
                    &args.data_dir,
                    &exec_cfg,
                ))
                .register(&mut registry);
            }
            let proc_exec = Arc::new(ProcessTurnExecutor::new(exec_cfg, Some(blob_client)));
            registry.register(
                vesper_node_proto::NodeJobKind::WorkspaceCleanup,
                Arc::new(vesper_node::ProcessWorkspaceCleanupHandler::new(
                    Arc::clone(&proc_exec),
                )),
            );
            registry.register(
                vesper_node_proto::NodeJobKind::StoragePrune,
                Arc::new(vesper_node::ProcessStoragePruneHandler::new(Arc::clone(
                    &proc_exec,
                ))),
            );
            proc_exec as Arc<dyn TurnExecutor>
        }
    };

    let mut link_cfg = NodeLinkConfig::new(&creds.server_url, &creds.node_token, &creds.node_id)
        .with_slot_limit(slot_limit);
    link_cfg.ac_only = ac_only;
    if let Some(name) = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| non_empty_env("RUNNER_NODE_NAME"))
    {
        link_cfg.name = name;
    }
    let (backends, capabilities) = mode.profile();
    link_cfg.backends = backends;
    link_cfg.capabilities.extend(capabilities);
    link_cfg.capabilities.extend(harness_caps);
    if workload_handler.is_some() {
        link_cfg
            .capabilities
            .push(vesper_node_proto::TURN_PTY_V1.to_owned());
    }
    link_cfg.isolation = mode.isolation.to_string();
    link_cfg.sandbox_kind =
        vesper_node::detect_node_sandbox_kind(mode.driver == "microvm", mode.driver == "bwrap");
    link_cfg.resources = vesper_node::collect_host_resources();
    link_cfg.auto_refresh_resources = true;

    mesh::configure(&mut link_cfg, &mut registry)?;
    let mut client = NodeLinkClient::new(link_cfg, executor)
        .context("build NodeLinkClient")?
        .with_job_registry(registry);
    if let Some(wh) = workload_handler {
        client = client.with_workload_handler(wh);
    }
    if let Some(ch) = config_handler {
        client = client.with_config_handler(ch);
    }
    tracing::info!(
        node_id = %creds.node_id,
        ws_url = %client.ws_url(),
        slot_limit,
        backend = mode.driver,
        "starting zero-DB runner Node Link client"
    );

    let res = client
        .run_until_shutdown(cancel)
        .await
        .context("zero-DB Node Link session terminated with error");
    if let Some(node) = microvm {
        node.close().await;
    }
    res
}

/// Handle to an in-process loopback [`NodeLinkClient`] spawned via
/// [`spawn_local_loopback_node`] or [`spawn_loopback_node_link_with_executor`].
#[allow(dead_code)]
pub struct LoopbackNodeLinkHandle {
    node_id: String,
    ws_url: Url,
    cancel: CancellationToken,
    active_slots_rx: watch::Receiver<u32>,
    drained_rx: watch::Receiver<bool>,
    join_handle: JoinHandle<Result<(), NodeError>>,
}

#[allow(dead_code)]
impl LoopbackNodeLinkHandle {
    #[must_use]
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    #[must_use]
    pub fn ws_url(&self) -> &Url {
        &self.ws_url
    }

    #[must_use]
    pub fn subscribe_active_slots(&self) -> watch::Receiver<u32> {
        self.active_slots_rx.clone()
    }

    #[must_use]
    pub fn subscribe_drained(&self) -> watch::Receiver<bool> {
        self.drained_rx.clone()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.cancel.cancel();
        let res = self
            .join_handle
            .await
            .context("join loopback NodeLinkClient task")?;
        res.context("loopback NodeLinkClient returned error")
    }
}

pub const LOOPBACK_APP_NODE_ID: &str = "local-app-runner";
pub const LOOPBACK_APP_NODE_NAME: &str = "This Mac (Loopback)";
/// Node id of the in-process host node that runs `host`-isolation turns directly on
/// this machine (`vesper app`).
pub const LOOPBACK_HOST_NODE_ID: &str = "local-app-host";

/// Display name of the loopback host node.
#[must_use]
pub fn loopback_host_node_name() -> &'static str {
    if std::env::consts::OS.eq_ignore_ascii_case("macos") {
        "This Mac"
    } else {
        "This machine"
    }
}

/// Computes the canonical `(backends, capabilities)` advertised by the internal
/// loopback `NodeLinkClient` (`vesper app`, or `vesper serve` with `RUNNER_BACKEND`)
/// for `backend_norm` (`"fake"`, `"bwrap"`, `"host"`, or microVM).
#[must_use]
pub fn loopback_app_node_profile(backend_norm: &str) -> (Vec<String>, Vec<String>) {
    let mut backends = vesper_node::default_node_backends();
    let norm = backend_norm.trim().to_ascii_lowercase();
    let driver = match norm.as_str() {
        "fake" => "fake",
        "bwrap" => "bwrap",
        "host" => "host",
        _ => "microvm",
    };
    if !backends.iter().any(|b| b.eq_ignore_ascii_case(driver)) {
        backends.push(driver.to_string());
    }

    let mut capabilities = Vec::new();
    match driver {
        "fake" => {
            capabilities.push("fake".to_string());
            capabilities.push("backend:fake".to_string());
        }
        "bwrap" => {
            capabilities.push("bwrap".to_string());
            capabilities.push("backend:bwrap".to_string());
        }
        "host" => {
            capabilities.push("host".to_string());
            capabilities.push("backend:host".to_string());
        }
        _ => {
            if std::env::consts::OS.eq_ignore_ascii_case("macos") {
                capabilities.push("vm:mac".to_string());
                capabilities.push("apple_hv".to_string());
            } else {
                capabilities.push("vm:kvm".to_string());
            }
            capabilities.push("backend:microvm".to_string());
        }
    }

    (backends, capabilities)
}

#[path = "node_jobs/mesh.rs"]
mod mesh;

fn validate_loopback_server_url(server_url: &str) -> anyhow::Result<String> {
    let trimmed = server_url.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed)
        .with_context(|| format!("invalid loopback server_url {server_url:?}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("loopback server_url missing host: {server_url:?}"))?;
    if !vesper_node::is_loopback_target_host(host) {
        bail!(
            "spawn_loopback_node_link requires a loopback host (127.0.0.1, localhost, or ::1), got {host:?}"
        );
    }
    Ok(trimmed.to_string())
}

/// Attaches an in-process loopback [`NodeLinkClient`] over `127.0.0.1` / `localhost`
/// with a caller-supplied [`TurnExecutor`] (used by Golden Spine integration tests).
#[cfg(test)]
pub async fn spawn_loopback_node_link_with_executor(
    server_url: &str,
    node_token: &str,
    node_id: &str,
    slot_limit: u32,
    executor: Arc<dyn TurnExecutor>,
) -> anyhow::Result<LoopbackNodeLinkHandle> {
    spawn_loopback_node_link_full(
        server_url,
        node_token,
        node_id,
        slot_limit,
        executor,
        vesper_node::NodeJobRegistry::new(),
        None,
        None,
        Vec::new(),
    )
    .await
}

/// Attaches an in-process loopback [`NodeLinkClient`] over `127.0.0.1` / `localhost`
/// with a caller-supplied [`TurnExecutor`], host job handlers, managed workload
/// handlers, and runtime config callbacks.
#[allow(clippy::too_many_arguments)]
pub async fn spawn_loopback_node_link_full(
    server_url: &str,
    node_token: &str,
    node_id: &str,
    slot_limit: u32,
    executor: Arc<dyn TurnExecutor>,
    job_registry: vesper_node::NodeJobRegistry,
    workload_handler: Option<Arc<dyn vesper_node::WorkloadHandler>>,
    config_handler: Option<vesper_node::NodeConfigHandler>,
    extra_capabilities: Vec<String>,
) -> anyhow::Result<LoopbackNodeLinkHandle> {
    let base_url = validate_loopback_server_url(server_url)?;
    let mut cfg = NodeLinkConfig::new(&base_url, node_token, node_id)
        .with_slot_limit(slot_limit.max(1))
        .with_reconnect_delay(Duration::from_millis(50), Duration::from_secs(1));
    cfg.power_state = vesper_node::detect_host_power_state();
    if node_id == LOOPBACK_APP_NODE_ID {
        cfg.name = LOOPBACK_APP_NODE_NAME.to_string();
        let backend_env = std::env::var("RUNNER_BACKEND").unwrap_or_default();
        let (backends, capabilities) = loopback_app_node_profile(&backend_env);
        cfg.backends = backends;
        cfg.capabilities = capabilities;
    } else if node_id == LOOPBACK_HOST_NODE_ID {
        cfg.name = loopback_host_node_name().to_string();
        let (backends, capabilities) = loopback_app_node_profile("host");
        cfg.backends = backends;
        cfg.capabilities = capabilities;
        cfg.isolation = ISOLATION_HOST.to_string();
    }
    cfg.capabilities.extend(extra_capabilities);
    if workload_handler.is_some() {
        cfg.capabilities
            .push(vesper_node_proto::TURN_PTY_V1.to_owned());
    }
    cfg.sandbox_kind = if node_id == LOOPBACK_HOST_NODE_ID {
        vesper_node_proto::NodeSandboxKind::None
    } else {
        let backend_env = std::env::var("RUNNER_BACKEND").unwrap_or_default();
        let norm = backend_env.trim().to_ascii_lowercase();
        vesper_node::detect_node_sandbox_kind(
            norm == "microvm" || norm.is_empty() && cfg!(target_os = "macos"),
            norm == "bwrap",
        )
    };
    cfg.resources = vesper_node::collect_host_resources();
    cfg.auto_refresh_resources = true;
    let mut job_registry = job_registry;
    mesh::configure(&mut cfg, &mut job_registry)?;
    let mut client = NodeLinkClient::new(cfg, executor)
        .context("build loopback NodeLinkClient")?
        .with_job_registry(job_registry);
    if let Some(wh) = workload_handler {
        client = client.with_workload_handler(wh);
    }
    if let Some(ch) = config_handler {
        client = client.with_config_handler(ch);
    }
    let ws_url = client.ws_url().clone();
    let active_slots_rx = client.subscribe_active_slots();
    let drained_rx = client.subscribe_drained();
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let join_handle = tokio::spawn(async move { client.run_until_shutdown(task_cancel).await });

    Ok(LoopbackNodeLinkHandle {
        node_id: node_id.to_string(),
        ws_url,
        cancel,
        active_slots_rx,
        drained_rx,
        join_handle,
    })
}

/// Provisions (or rotates on restart) the internal loopback `runner_nodes` credential
/// (`node_id = "local-app-runner"`) for the seeded local user's workspace and returns
/// its `vrn_…` node token, so `vesper app` and `vesper serve` (with `RUNNER_BACKEND`)
/// run turns over the real Node Link on `127.0.0.1`.
pub async fn provision_local_loopback_node(
    pool: &sqlx::PgPool,
    backend_norm: &str,
    slot_limit: u32,
    version: &str,
) -> anyhow::Result<String> {
    provision_loopback_node(
        pool,
        LOOPBACK_APP_NODE_ID,
        LOOPBACK_APP_NODE_NAME,
        backend_norm,
        slot_limit,
        version,
    )
    .await
}

/// Provisions (or rotates) the loopback host node credential (`LOOPBACK_HOST_NODE_ID`)
/// advertising the `host` backend, and returns its `vrn_…` node token.
pub async fn provision_local_host_node(
    pool: &sqlx::PgPool,
    slot_limit: u32,
    version: &str,
) -> anyhow::Result<String> {
    provision_loopback_node(
        pool,
        LOOPBACK_HOST_NODE_ID,
        loopback_host_node_name(),
        "host",
        slot_limit,
        version,
    )
    .await
}

async fn provision_loopback_node(
    pool: &sqlx::PgPool,
    node_id: &str,
    node_name: &str,
    backend_norm: &str,
    slot_limit: u32,
    version: &str,
) -> anyhow::Result<String> {
    let local_user = vesper_db::identity::get_local_user(pool)
        .await
        .context("load seeded local user for loopback node")?
        .ok_or_else(|| anyhow!("seeded local user missing for loopback node"))?;
    let mut minted = vesper_db::runner_nodes::mint_enrollment_token(
        pool,
        &vesper_db::runner_nodes::MintEnrollmentTokenParams {
            workspace_id: local_user.workspace_id,
            created_by_user_id: Some(local_user.id),
            label: "vesper-app-loopback".to_string(),
            ttl: Some(Duration::from_secs(300)),
        },
    )
    .await
    .context("mint loopback runner enrollment token")?;

    let (backends, capabilities) = loopback_app_node_profile(backend_norm);
    let redeem_res = vesper_db::runner_nodes::redeem_enrollment_token(
        pool,
        &minted.plaintext_token,
        &vesper_db::runner_nodes::RedeemEnrollmentParams {
            node_id: node_id.to_string(),
            name: node_name.to_string(),
            hostname: detect_hostname(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            backends,
            capabilities,
            slot_limit: i32::try_from(slot_limit.max(1)).unwrap_or(4),
            power_state: vesper_node::detect_host_power_state().as_str().to_string(),
            ac_only: false,
            tailscale_addrs: Vec::new(),
            disk_stats: serde_json::json!({}),
            sandbox_kind: {
                let norm = backend_norm.trim().to_ascii_lowercase();
                vesper_node::detect_node_sandbox_kind(
                    norm == "microvm" || norm.is_empty() && cfg!(target_os = "macos"),
                    norm == "bwrap",
                )
                .as_str()
                .to_string()
            },
            resource_stats: serde_json::to_value(vesper_node::collect_host_resources())
                .unwrap_or_else(|_| serde_json::json!({})),
            version: version.to_string(),
        },
    )
    .await;
    vesper_node::zeroize_string(&mut minted.plaintext_token);
    let redeemed = redeem_res.context("redeem loopback runner node credential")?;
    Ok(redeemed.node_token)
}

/// Spawns the in-process loopback node (`LOOPBACK_APP_NODE_ID`) running turns with
/// the built-in [`ProcessTurnExecutor`] in `sandbox_mode` (host process or Linux bwrap),
/// with workspaces and the CAS blob cache under `data_dir`.
pub async fn spawn_local_loopback_node(
    server_url: &str,
    node_token: &str,
    data_dir: PathBuf,
    slot_limit: u32,
    sandbox_mode: vesper_node::NodeSandboxMode,
) -> anyhow::Result<LoopbackNodeLinkHandle> {
    let base_url = validate_loopback_server_url(server_url)?;
    tokio::fs::create_dir_all(&data_dir)
        .await
        .with_context(|| format!("create loopback runner data_dir {}", data_dir.display()))?;
    let blob_client = Arc::new(
        NodeCasBlobClient::new(NodeCasBlobConfig::new(&data_dir, &base_url, node_token))
            .context("create loopback NodeCasBlobClient")?,
    );
    let exec_cfg = ProcessTurnExecutorConfig::from_env(&data_dir).with_sandbox_mode(sandbox_mode);
    let harness_caps = exec_cfg.harness_capabilities();
    let proc_exec = Arc::new(ProcessTurnExecutor::new(exec_cfg, Some(blob_client)));
    let mut job_registry = vesper_node::NodeJobRegistry::new();
    job_registry.register(
        vesper_node_proto::NodeJobKind::ReadWorkspaceFile,
        Arc::new(vesper_node::ProcessReadWorkspaceFileHandler::new(
            data_dir.join("workspaces"),
        )),
    );
    job_registry.register(
        vesper_node_proto::NodeJobKind::WorkspaceCleanup,
        Arc::new(vesper_node::ProcessWorkspaceCleanupHandler::new(
            Arc::clone(&proc_exec),
        )),
    );
    job_registry.register(
        vesper_node_proto::NodeJobKind::StoragePrune,
        Arc::new(vesper_node::ProcessStoragePruneHandler::new(Arc::clone(
            &proc_exec,
        ))),
    );
    let executor: Arc<dyn TurnExecutor> = proc_exec;
    if sandbox_mode == vesper_node::NodeSandboxMode::Process {
        let current_path = std::env::var("PATH").unwrap_or_default();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let k8s_path = fallback_host_path(&current_path, home.as_deref());
        maybe_register_k8s_snapshot(&mut job_registry, &k8s_path);
    }
    spawn_loopback_node_link_full(
        &base_url,
        node_token,
        LOOPBACK_APP_NODE_ID,
        slot_limit,
        executor,
        job_registry,
        None,
        None,
        harness_caps,
    )
    .await
}

/// Directories searched when the login shell cannot report a `PATH` (an app launched
/// from Finder has a minimal one).
#[must_use]
pub fn fallback_host_path(current: &str, home: Option<&Path>) -> String {
    let mut dirs: Vec<String> = current
        .split(':')
        .filter(|d| !d.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let mut extra = vec![
        "/opt/homebrew/bin".to_string(),
        "/usr/local/bin".to_string(),
        "/nix/var/nix/profiles/default/bin".to_string(),
        "/run/current-system/sw/bin".to_string(),
    ];
    if let Some(home) = home {
        for rel in [
            ".nix-profile/bin",
            ".local/bin",
            ".npm-global/bin",
            ".bun/bin",
        ] {
            extra.push(home.join(rel).to_string_lossy().into_owned());
        }
    }
    for d in extra {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.join(":")
}

/// Asks the user's login shell for its `PATH` (`$SHELL -l -c 'printf %s "$PATH"'`,
/// 5s timeout), falling back to [`fallback_host_path`]. Cached per process so
/// repeated host-node startups never spawn redundant login shells.
pub async fn resolve_login_shell_path() -> String {
    static CACHED: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    CACHED
        .get_or_init(resolve_login_shell_path_uncached)
        .await
        .clone()
}

async fn resolve_login_shell_path_uncached() -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let fallback = || fallback_host_path(&current, home.as_deref());
    let Some(shell) = non_empty_env("SHELL") else {
        return fallback();
    };
    let mut cmd = tokio::process::Command::new(shell);
    cmd.args(["-l", "-c", "printf %s \"$PATH\""])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            // Rc files may print banners: the PATH is the last line.
            match path.lines().last().map(str::trim) {
                Some(p) if p.contains('/') => p.to_string(),
                _ => fallback(),
            }
        }
        _ => fallback(),
    }
}

/// Builds the host node's executor settings from a resolved `path`: the `PATH` extra env
/// and absolute `claude`/`codex`/`agy` binaries found on it. Entries already in
/// `existing` (from `RUNNER_*_BIN`) win.
///
/// Cargo builds without incremental output unless the app's environment says
/// otherwise, as in a microVM turn: PR gates build with `CARGO_INCREMENTAL=0`,
/// so an incremental turn build left a second set of artifacts, often as big
/// as the first, in the checkout's `target/`.
#[must_use]
pub fn host_node_exec_settings(
    path: &str,
    existing: &std::collections::BTreeMap<String, PathBuf>,
) -> (
    std::collections::BTreeMap<String, String>,
    std::collections::BTreeMap<String, PathBuf>,
) {
    let mut env = std::collections::BTreeMap::new();
    env.insert("PATH".to_string(), path.to_string());
    if std::env::var_os("CARGO_INCREMENTAL").is_none() {
        env.insert("CARGO_INCREMENTAL".to_string(), "0".to_string());
    }
    let mut overrides = existing.clone();
    for name in ["claude", "codex", "agy"] {
        if !overrides.contains_key(name)
            && let Some(found) = find_executable_on_path(name, path)
        {
            overrides.insert(name.to_string(), found);
        }
    }
    (env, overrides)
}

/// Spawns the in-process host node (`LOOPBACK_HOST_NODE_ID`): turns the person asked to
/// run on this machine execute directly (no sandbox) under `data_dir`.
///
/// `wrap` turns the node's [`ProcessTurnExecutor`] into the executor the node
/// runs, given the `extra_env` (login-shell `PATH`) the node's children get.
pub async fn spawn_local_host_node(
    server_url: &str,
    node_token: &str,
    data_dir: PathBuf,
    slot_limit: u32,
    wrap: impl FnOnce(
        Arc<ProcessTurnExecutor>,
        std::collections::BTreeMap<String, String>,
    ) -> Arc<dyn TurnExecutor>,
) -> anyhow::Result<LoopbackNodeLinkHandle> {
    let base_url = validate_loopback_server_url(server_url)?;
    tokio::fs::create_dir_all(&data_dir)
        .await
        .with_context(|| format!("create host node data_dir {}", data_dir.display()))?;
    let blob_client = Arc::new(
        NodeCasBlobClient::new(NodeCasBlobConfig::new(&data_dir, &base_url, node_token))
            .context("create host node NodeCasBlobClient")?,
    );
    let base =
        ProcessTurnExecutorConfig::from_env(&data_dir).with_sandbox_mode(NodeSandboxMode::Process);
    let path = resolve_login_shell_path().await;
    let (extra_env, overrides) = host_node_exec_settings(&path, &base.binary_overrides);
    let mut exec_cfg = base.with_extra_env(extra_env.clone());
    exec_cfg.binary_overrides = overrides;
    let harness_caps = exec_cfg.harness_capabilities();
    let proc_exec = Arc::new(ProcessTurnExecutor::new(exec_cfg, Some(blob_client)));
    let mut job_registry = vesper_node::NodeJobRegistry::new();
    job_registry.register(
        vesper_node_proto::NodeJobKind::ReadWorkspaceFile,
        Arc::new(vesper_node::ProcessReadWorkspaceFileHandler::new(
            data_dir.join("workspaces"),
        )),
    );
    job_registry.register(
        vesper_node_proto::NodeJobKind::WorkspaceCleanup,
        Arc::new(vesper_node::ProcessWorkspaceCleanupHandler::new(
            Arc::clone(&proc_exec),
        )),
    );
    job_registry.register(
        vesper_node_proto::NodeJobKind::StoragePrune,
        Arc::new(vesper_node::ProcessStoragePruneHandler::new(Arc::clone(
            &proc_exec,
        ))),
    );
    let executor = wrap(proc_exec, extra_env);
    maybe_register_k8s_snapshot(&mut job_registry, &path);
    maybe_register_runner_deploy(&mut job_registry, &path, &data_dir);
    spawn_loopback_node_link_full(
        &base_url,
        node_token,
        LOOPBACK_HOST_NODE_ID,
        slot_limit,
        executor,
        job_registry,
        None,
        None,
        harness_caps,
    )
    .await
}

fn maybe_register_runner_deploy(
    registry: &mut vesper_node::NodeJobRegistry,
    path: &str,
    data_dir: &Path,
) {
    if let Some(handler) = vesper_node::helm::RunnerDeployHandler::discover(path, data_dir) {
        registry.register(
            vesper_node_proto::NodeJobKind::RunnerDeploy,
            Arc::new(handler),
        );
    }
}

fn maybe_register_k8s_snapshot(registry: &mut vesper_node::NodeJobRegistry, path_env: &str) {
    if let Some(handler) = vesper_node::helm::HelmReviewHandler::discover(path_env) {
        registry.register(
            vesper_node_proto::NodeJobKind::HelmReview,
            Arc::new(handler),
        );
    }
    if let Some(handler) = vesper_node::KubectlSnapshotHandler::discover(path_env) {
        registry.register(
            vesper_node_proto::NodeJobKind::K8sSnapshot,
            Arc::new(handler),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use clap::Parser;

    use super::*;

    #[derive(Parser, Debug)]
    struct TestRunnerCli {
        #[command(flatten)]
        runner: RunnerCliArgs,
    }

    #[test]
    fn data_dir_lock_refuses_a_second_runner_until_the_first_exits() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("microvm");

        let first = lock_runner_data_dir(&data_dir).expect("first runner takes the lock");
        let pid = std::fs::read_to_string(data_dir.join(RUNNER_LOCK_FILENAME)).unwrap();
        assert_eq!(pid.trim(), std::process::id().to_string());

        let err = lock_runner_data_dir(&data_dir).expect_err("second runner is refused");
        let msg = format!("{err:#}");
        assert!(msg.contains("already running on data dir"), "{msg}");
        assert!(
            msg.contains(&format!("pid {}", std::process::id())),
            "{msg}"
        );

        drop(first);
        lock_runner_data_dir(&data_dir).expect("lock is free once the first runner exits");
    }

    #[test]
    fn only_filesystems_without_locks_skip_the_data_dir_lock() {
        use std::io::{Error, ErrorKind};
        assert!(lock_unsupported(&Error::from(ErrorKind::Unsupported)));
        #[cfg(target_os = "linux")]
        assert!(lock_unsupported(&Error::from_raw_os_error(37)));
        #[cfg(target_os = "macos")]
        assert!(lock_unsupported(&Error::from_raw_os_error(77)));
        assert!(!lock_unsupported(&Error::from(ErrorKind::PermissionDenied)));
    }

    #[test]
    fn enroll_cli_matches_entrypoint_contract_and_forbids_token_flag() {
        let parsed = TestRunnerCli::try_parse_from([
            "vesper-runner",
            "enroll",
            "--server-url",
            "https://vesper.example.com",
            "--data-dir",
            "/var/lib/vesper-runner",
        ])
        .expect("parse enroll matching vesper-runner-entrypoint.sh");

        match parsed.runner.action {
            Some(RunnerSubcommand::Enroll(args)) => {
                let expected_slots = std::env::var("RUNNER_MAX_CONCURRENT")
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(4);
                assert_eq!(args.server_url, "https://vesper.example.com");
                assert_eq!(args.data_dir, PathBuf::from("/var/lib/vesper-runner"));
                assert_eq!(args.slots, expected_slots);
                assert!(!args.ac_only);
            }
            other => panic!("expected Enroll, got {other:?}"),
        }

        let explicit_slots = TestRunnerCli::try_parse_from([
            "vesper-runner",
            "enroll",
            "--server-url",
            "https://vesper.example.com",
            "--slots",
            "6",
            "--ac-only",
        ])
        .expect("parse explicit --slots and --ac-only");
        match explicit_slots.runner.action {
            Some(RunnerSubcommand::Enroll(args)) => {
                assert_eq!(args.slots, 6);
                assert!(args.ac_only);
            }
            other => panic!("expected Enroll, got {other:?}"),
        }

        // Passing --token on CLI argv must be rejected so enrollment tokens never leak in /proc/<pid>/cmdline.
        let bad = TestRunnerCli::try_parse_from([
            "vesper-runner",
            "enroll",
            "--server-url",
            "https://vesper.example.com",
            "--token",
            "vre_leaked",
        ]);
        assert!(bad.is_err(), "--token flag must not exist on CLI argv");

        // ContributedRunnerSupervisor / CLI parity: `connect` accepts `--server-url` (and `--server` alias),
        // `--data-dir`, `--name`, `--slots`, and `--ac-only`.
        for server_flag in ["--server-url", "--server"] {
            let connect_parsed = TestRunnerCli::try_parse_from([
                "vesper-runner",
                "connect",
                server_flag,
                "https://vesper.tailnet.ts.net",
                "--data-dir",
                "/tmp/contributed-runner",
                "--name",
                "Studio-Mac",
                "--ac-only",
            ])
            .expect("parse contributed runner connect args");
            match connect_parsed.runner.action {
                Some(RunnerSubcommand::Connect(c)) => {
                    assert_eq!(c.server_url, "https://vesper.tailnet.ts.net");
                    assert_eq!(c.data_dir, PathBuf::from("/tmp/contributed-runner"));
                    assert_eq!(c.name.as_deref(), Some("Studio-Mac"));
                    assert!(c.ac_only);
                }
                other => panic!("expected Connect, got {other:?}"),
            }
        }
    }

    #[test]
    fn zero_db_env_guard_refuses_database_url_and_secrets_key() {
        let clean: HashMap<&str, &str> = HashMap::new();
        enforce_zero_db_env_with(|k| clean.get(k).map(|v| (*v).to_string()))
            .expect("clean env allowed");

        let mut with_db = HashMap::new();
        with_db.insert("DATABASE_URL", "postgres://vesper@db/vesper");
        let err_db = enforce_zero_db_env_with(|k| with_db.get(k).map(|v| (*v).to_string()))
            .expect_err("DATABASE_URL must be rejected");
        assert!(err_db.to_string().contains("DATABASE_URL"));

        let mut with_secret = HashMap::new();
        with_secret.insert("SECRETS_KEY", "base64-secret");
        let err_sec = enforce_zero_db_env_with(|k| with_secret.get(k).map(|v| (*v).to_string()))
            .expect_err("SECRETS_KEY must be rejected");
        assert!(err_sec.to_string().contains("SECRETS_KEY"));

        // The retired legacy escape hatch no longer has any effect.
        with_db.insert("VESPER_ALLOW_LEGACY_DB_RUNNER", "1");
        enforce_zero_db_env_with(|k| with_db.get(k).map(|v| (*v).to_string()))
            .expect_err("DATABASE_URL is refused even with the old override set");
    }

    #[tokio::test]
    async fn spawn_loopback_node_link_rejects_non_loopback_urls() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let res = spawn_local_loopback_node(
            "https://vesper.production.example.com",
            "vrn_test_token_123",
            tmp.path().to_path_buf(),
            2,
            vesper_node::NodeSandboxMode::Process,
        )
        .await;
        let Err(err) = res else {
            panic!("non-loopback URL must be rejected");
        };
        assert!(err.to_string().contains("loopback"));
    }

    #[test]
    fn loopback_app_node_profile_advertises_expected_backends_and_capabilities() {
        let (fake_b, fake_caps) = loopback_app_node_profile("fake");
        assert!(fake_b.iter().any(|b| b == "fake"));
        assert!(
            vesper_node::default_node_backends()
                .iter()
                .all(|d| fake_b.contains(d))
        );
        assert!(fake_caps.iter().any(|c| c == "fake"));

        let (bwrap_b, bwrap_caps) = loopback_app_node_profile("bwrap");
        assert!(bwrap_b.iter().any(|b| b == "bwrap"));
        assert!(bwrap_caps.iter().any(|c| c == "bwrap"));

        let (mv_b, mv_caps) = loopback_app_node_profile("microvm");
        assert!(mv_b.iter().any(|b| b == "microvm"));
        assert!(mv_caps.iter().any(|c| c == "vm:mac" || c == "vm:kvm"));
    }

    #[tokio::test]
    async fn spawn_loopback_node_link_registers_against_live_http_router() {
        use tokio::net::TcpListener;
        use vesper_core::auth::hash_password;
        use vesper_core::blob;
        use vesper_core::config::BlobConfig;
        use vesper_db::testdb;
        use vesper_http::{AppState, router};
        use vesper_realtime::hub::Hub;

        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("{err}"),
        };
        vesper_db::seed::run(
            &db.pool,
            &vesper_db::seed::Options::default(),
            hash_password,
        )
        .await
        .expect("seed db");

        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::new(&BlobConfig {
            dir: dir.path().join("blobs"),
            buckets: vec!["artifacts".into(), "run-logs".into()],
            artifact_bucket: "artifacts".into(),
        }));
        blobs.ensure_buckets().await.expect("ensure buckets");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let base_url = format!("http://{addr}");

        let state = AppState::with_runs(
            db.pool.clone(),
            Hub::new(),
            Arc::clone(&blobs),
            "0.2.0-test",
            |_| {},
        )
        .with_urls(base_url.as_str(), base_url.as_str());
        let node_leases = Arc::clone(&state.node_leases);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router(state)).await;
        });

        let node_token = provision_local_loopback_node(&db.pool, "fake", 2, "0.2.0-test")
            .await
            .expect("provision loopback node");
        // Provisioning again (a restart) rotates the credential instead of failing.
        let node_token_2 = provision_local_loopback_node(&db.pool, "fake", 2, "0.2.0-test")
            .await
            .expect("re-provision loopback node");
        assert_ne!(
            node_token, node_token_2,
            "restart rotates the loopback token"
        );

        let handle = spawn_local_loopback_node(
            &base_url,
            &node_token_2,
            dir.path().join("loopback-node"),
            2,
            vesper_node::NodeSandboxMode::Process,
        )
        .await
        .expect("spawn loopback link");

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(snap) = node_leases.connected_node(LOOPBACK_APP_NODE_ID) {
                    assert_eq!(snap.name, LOOPBACK_APP_NODE_NAME);
                    assert_eq!(snap.slot_limit, 2);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("loopback NodeLinkClient must connect and register in NodeLeaseCoordinator");

        handle.shutdown().await.expect("clean loopback shutdown");
        srv.abort();
        db.close().await;
    }

    #[test]
    fn runner_connect_mode_resolution() {
        use RunnerExecutorKind::{MicroVm, Process};

        let bwrap = resolve_runner_connect_mode("bwrap", false, false, false).unwrap();
        assert_eq!(bwrap.executor, Process(NodeSandboxMode::Bwrap));
        assert_eq!(bwrap.isolation, ISOLATION_MICROVM);
        assert_eq!(bwrap.driver, "bwrap");

        let auto = resolve_runner_connect_mode("auto", true, false, false).unwrap();
        assert_eq!(auto.executor, Process(NodeSandboxMode::Bwrap));
        assert!(resolve_runner_connect_mode("auto", false, false, false).is_err());

        let host = resolve_runner_connect_mode(" Host ", false, false, false).unwrap();
        assert_eq!(host.executor, Process(NodeSandboxMode::Process));
        assert_eq!(host.isolation, ISOLATION_HOST);
        let (backends, caps) = host.profile();
        assert!(backends.iter().any(|b| b == "host"));
        // A host node advertises its harnesses alongside the isolation class.
        assert!(backends.len() > 1, "{backends:?}");
        assert_eq!(caps, vec!["host", "backend:host"]);

        let fake = resolve_runner_connect_mode("fake", false, true, false).unwrap();
        assert_eq!(fake.isolation, ISOLATION_MICROVM);
        assert_eq!(fake.driver, "fake");
        assert!(resolve_runner_connect_mode("fake", false, false, false).is_err());

        // microVM runs where the machine supports it (macOS), and advertises
        // what `vesper app`'s microVM node does, so it is microVM-class.
        let mv = resolve_runner_connect_mode(" MicroVM ", false, false, true).unwrap();
        assert_eq!(mv.executor, MicroVm);
        assert_eq!(mv.isolation, ISOLATION_MICROVM);
        let (backends, caps) = mv.profile();
        assert_eq!(
            (backends.clone(), caps.clone()),
            loopback_app_node_profile("microvm")
        );
        assert!(!backends.iter().any(|b| b == "host"), "{backends:?}");
        assert!(caps.iter().any(|c| c == "backend:microvm"), "{caps:?}");
        let err = resolve_runner_connect_mode("microvm", true, true, false).unwrap_err();
        assert!(err.to_string().contains("only on macOS"), "{err}");

        // Unset is refused everywhere: a server never boots VMs by accident.
        for supported in [false, true] {
            let err = resolve_runner_connect_mode("", true, true, supported).unwrap_err();
            assert!(err.to_string().contains("RUNNER_BACKEND is unset"), "{err}");
        }
        assert!(resolve_runner_connect_mode("nonsense", true, true, true).is_err());
    }

    #[test]
    fn host_loopback_profile_advertises_host() {
        let (backends, caps) = loopback_app_node_profile("host");
        assert!(backends.iter().any(|b| b == "host"));
        assert!(!backends.iter().any(|b| b == "microvm"));
        assert_eq!(caps, vec!["host", "backend:host"]);
        let (vm_backends, _) = loopback_app_node_profile("");
        assert!(!vm_backends.iter().any(|b| b == "host"));
    }

    #[test]
    fn host_node_settings_find_binaries_and_respect_overrides() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        for name in ["claude", "codex"] {
            let p = dir.path().join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("/nonexistent:{}", dir.path().display());
        let mut existing = std::collections::BTreeMap::new();
        existing.insert("codex".to_string(), PathBuf::from("/custom/codex"));
        let (env, overrides) = host_node_exec_settings(&path, &existing);
        assert_eq!(env.get("PATH"), Some(&path));
        // Matches PR gates' cargo builds, unless the app's own env sets it.
        assert_eq!(
            env.get("CARGO_INCREMENTAL").map(String::as_str),
            std::env::var_os("CARGO_INCREMENTAL")
                .is_none()
                .then_some("0")
        );
        assert_eq!(overrides.get("claude"), Some(&dir.path().join("claude")));
        assert_eq!(
            overrides.get("codex"),
            Some(&PathBuf::from("/custom/codex"))
        );
        assert!(!overrides.contains_key("agy"));
    }

    #[test]
    fn fallback_host_path_appends_common_dirs_once() {
        let p = fallback_host_path("/usr/bin:/usr/local/bin", Some(Path::new("/Users/x")));
        let parts: Vec<&str> = p.split(':').collect();
        assert_eq!(parts[0], "/usr/bin");
        assert_eq!(parts.iter().filter(|d| **d == "/usr/local/bin").count(), 1);
        assert!(parts.contains(&"/opt/homebrew/bin"));
        assert!(parts.contains(&"/nix/var/nix/profiles/default/bin"));
        assert!(parts.contains(&"/Users/x/.nix-profile/bin"));
        assert!(parts.contains(&"/Users/x/.bun/bin"));
        assert!(parts.contains(&"/Users/x/.npm-global/bin"));
        assert!(parts.contains(&"/Users/x/.local/bin"));
    }

    #[test]
    fn k8s_snapshot_capability_is_advertised_only_when_kubectl_is_found() {
        use std::os::unix::fs::PermissionsExt as _;
        if std::env::var_os(vesper_node::RUNNER_KUBECTL_BIN_ENV).is_some() {
            return;
        }
        let empty_dir = tempfile::tempdir().unwrap();
        let mut reg = vesper_node::NodeJobRegistry::new();
        maybe_register_k8s_snapshot(&mut reg, &empty_dir.path().display().to_string());
        assert!(!reg.capabilities().contains(&"job:k8s_snapshot".to_string()));

        let bin_dir = tempfile::tempdir().unwrap();
        let kubectl = bin_dir.path().join("kubectl");
        std::fs::write(&kubectl, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
        maybe_register_k8s_snapshot(&mut reg, &bin_dir.path().display().to_string());
        assert!(reg.capabilities().contains(&"job:k8s_snapshot".to_string()));
        assert!(!reg.capabilities().contains(&"job:helm_review".to_string()));
        std::fs::copy(&kubectl, bin_dir.path().join("helm")).unwrap();
        let mut reg = vesper_node::NodeJobRegistry::new();
        maybe_register_k8s_snapshot(&mut reg, &bin_dir.path().display().to_string());
        assert!(reg.capabilities().contains(&"job:helm_review".to_string()));
    }
}
