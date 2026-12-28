//! The microVM sandbox backend: each Vesper run gets an isolated NIC-less Linux
//! microVM driven through [`Driver`].
//!
//! The settings are [`MicroVmConfig`]; the run, spare and VM tables are private state behind
//! [`MicroVm`], which is cheap to clone (timers and spare boots hold a clone).
//!
//! The Rust trait shapes force these choices:
//! - [`Process::interrupt`] and [`Process::kill`] are synchronous, so they hand
//!   the signal to a task and report success; a failed send is logged.
//! - Memory-driver and pausing checks are `Driver::is_memory` and `Vm::can_pause`.
//! - The git upload proxy (`microvm_git.rs`, [`super::microvm_git::GitUploadProxy`])
//!   is wired by default; [`GitProxy`] remains as an override hook for tests.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, SystemTime};

use axum::Router;
use serde_json::json;
use tokio::io::{AsyncReadExt, DuplexStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{DirEntry, ExecReq, FileWrite};

use super::auth_sync::{
    AuthCoordinator, AuthHarness, AuthHooks, DEFAULT_AUTH_SYNC_INTERVAL, RefreshAuthFn,
};
use super::backend::{
    ANTIGRAVITY_AUTH_ENV, ANTIGRAVITY_AUTH_SCOPE_ENV, Backend, CLAUDE_AUTH_ENV,
    CLAUDE_AUTH_SCOPE_ENV, CODEX_AUTH_ENV, CODEX_AUTH_SCOPE_ENV, ExecSpec, HostFolders, Process,
    ProcessReader, ProcessWriter,
};
use super::mac_backend::{MACOS_ENV, MacBackend};
use super::microvm_hostfolders::{
    ensure_host_workspace, ensure_safe_host_git_config, host_workspace_path, run_dir,
};

/// Host-only env carrying the attached repository URL/key for per-repo caches
/// (macOS sandbox cache and Rust build cache). Never forwarded into guest VMs.
pub const HOST_REPO_KEY_ENV: &str = "VESPER_HOST_REPO_KEY";
/// Host-only per-turn Git LFS activation policy (`"auto"`, `"enabled"`, or
/// `"disabled"`), stripped by [`host_only_env`] before entering the guest VM.
pub const HOST_LFS_MODE_ENV: &str = "VESPER_HOST_LFS_MODE";

/// Host-only env controlling whether host `sandbox-exec` macOS builds are
/// permitted for the current run's repository (`"0"` = untrusted, refuse `mac`;
/// `"1"`/unset = trusted). Never forwarded into guest VMs.
pub const HOST_ALLOW_MAC_SANDBOX_ENV: &str = "VESPER_HOST_ALLOW_MAC_SANDBOX";
use super::microvm_spare::{
    PausedAt, SPARE_BOOT_TIMEOUT, SpareVm, SpareWarmer, discard_spare, idle_memory_mb, spares_dir,
    take_spare,
};
use super::microvm_trust::{GUEST_CA_BUNDLE_PATH, apply_trust_env, install_extra_ca_certs};
use super::outbox::{
    OutboxFile, OutboxLimits, read_outbox_exec, read_outbox_exec_with_limits, remove_outbox_exec,
};
use super::sandbox_shared::{CLAUDE_AUTH_PATH, CODEX_AUTH_PATH, HOME_PATH, WORKSPACE_PATH};
use super::terminal_shared::{DEV_PROFILE_PATH, DEV_TERMINAL_LANG};
use super::videofiles::{
    VideoFile, VideoFilesRequest, open_workspace_file_exec, read_video_files_exec,
};
use crate::microvm::driver::{BoxFuture, ByteStream, GuestClient};
use crate::microvm::{
    CacheStore, DriveSpec, Driver, Egress, EgressConfig, INTERNAL_CACHE_HOST, VirtioFsSpec, Vm,
    VmConfig,
};
use crate::vmdeps::nix_registry_json;

/// Size of a workspace disk template (64 GiB sparse).
pub const WS_TEMPLATE_SIZE: i64 = 64 << 30;
/// Size of a home disk template (16 GiB sparse).
pub const HOME_TEMPLATE_SIZE: i64 = 16 << 30;
/// Size of a Docker disk template (32 GiB sparse).
pub const DKR_TEMPLATE_SIZE: i64 = 32 << 30;
/// Size of a Nix disk template (32 GiB sparse; dev workspaces).
pub const NIX_TEMPLATE_SIZE: i64 = 32 << 30;

pub const WS_DISK_LABEL: &str = "vesper-ws";
pub const HOME_DISK_LABEL: &str = "vesper-home";
pub const DKR_DISK_LABEL: &str = "vesper-dkr";
pub const NIX_DISK_LABEL: &str = "vesper-nix";

/// Bounds a login file read back from a guest.
pub const MAX_AUTH_READ_BYTES: usize = 16 << 10;
/// Bounds the Nix profile manifest read back from a guest.
pub const MAX_NIX_MANIFEST_BYTES: i64 = 4 << 20;

/// Keeps guest page cache and full RAM hot across back-to-back conversational
/// turns before reclaiming memory via ballooning.
pub const DEFAULT_CACHE_DROP_DELAY: Duration = Duration::from_secs(60);
/// Gives the guest balloon driver time to return pages before vCPUs pause.
pub const DEFAULT_PAUSE_SETTLE_DELAY: Duration = Duration::from_secs(2);
const DEFAULT_CLOCK_SYNC_AFTER: Duration = Duration::from_secs(30);

/// Env var that holds the SSH deploy key for a run.
pub const SSH_KEY_ENV: &str = "VESPER_SSH_KEY";

/// Antigravity's home, which holds its login and its conversations.
pub const AGY_HOME: &str = "/home/node/.gemini";

/// Entries under [`AGY_HOME`] that `agy --conversation ID` resumes a
/// conversation from (agy 1.5.9). The run's home persists between turns, as
/// Claude Code's `~/.claude/projects` and Codex's `~/.codex/sessions` do.
const AGY_CONVERSATION_STATE: [&str; 7] = [
    "antigravity-cli/conversations",
    "antigravity-cli/brain",
    "antigravity-cli/implicit",
    "antigravity-cli/annotations",
    "antigravity-cli/conversation_summaries.db",
    "antigravity-cli/conversation_summaries.db-wal",
    "antigravity-cli/conversation_summaries.db-shm",
];

/// Persists a refreshed login: `(scope, auth)`.
pub type SaveAuthFn =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, io::Result<()>> + Send + Sync>;
/// Validates a refreshed login before it's persisted.
pub type VerifyAuthFn = Arc<dyn Fn(String) -> BoxFuture<'static, io::Result<()>> + Send + Sync>;

/// Override hook for the git upload proxy of `microvm_git.rs`: the
/// host-side fetch proxy a VM's git traffic goes through, so a deploy key or
/// token never enters the VM. Without an implementation git credentials are
/// not wired into VMs.
pub trait GitProxy: Send + Sync {
    /// `newGitUploadProxy(upstreamBase, pat)`.
    fn upload_proxy(&self, upstream_base: &str, pat: &str) -> Router;
    /// `rewriteGitInsteadOfEnv(env, from)`: points git's URL rewriting at the
    /// proxy.
    fn rewrite_instead_of_env(&self, env: &mut HashMap<String, String>, from: &str);
}

/// The settings of a [`MicroVm`] (the exported fields of the VM backend).
#[derive(Default)]
pub struct MicroVmConfig {
    pub driver: Option<Arc<dyn Driver>>,
    pub state_dir: PathBuf,
    pub kernel_path: PathBuf,
    pub rootfs_path: PathBuf,
    pub host_workspaces: String,
    pub cpus: i64,
    pub memory_mb: i64,
    /// Balloon target between turns (default 192 MiB).
    pub idle_memory_mb: i64,
    pub pids_limit: i64,
    pub warm_ttl: Duration,
    /// Defers cache drop and balloon deflation after a turn ends so rapid
    /// follow-up turns reuse warm guest page cache. Zero drops immediately.
    pub cache_drop_delay: Duration,
    /// Waits after balloon deflation before pausing vCPUs. Zero pauses
    /// immediately.
    pub pause_settle_delay: Duration,
    /// Resyncs guest wall-clock time on resume when a VM sat paused at least
    /// this long (zero uses 30 s).
    pub clock_sync_after: Duration,
    /// VMs kept booted for new runs to claim (0 = none).
    pub spare_vms: usize,
    pub mcp_url: String,
    pub api_handler: Option<Router>,
    /// `http(s)://host:port` used when `api_handler` is unset.
    pub api_upstream: String,
    pub cache_store: Option<Arc<CacheStore>>,
    pub git_mirror: Option<Arc<super::microvm_git::GitMirrorStore>>,
    pub lfs_cache: Option<Arc<super::lfs_cache::LfsCacheStore>>,
    pub cache_handler: Option<Router>,
    pub git_handler: Option<Router>,
    /// Defaults to `https://github.com`.
    pub git_upstream_base: String,
    /// Defaults to `https://github.com/`.
    pub git_rewrite_from: String,
    pub git_proxy: Option<Arc<dyn GitProxy>>,
    pub resolver: Option<crate::microvm::egress::ResolverFn>,
    pub test_upstreams: HashMap<String, String>,
    /// PEM roots every VM trusts on top of its image's, for a TLS-inspecting
    /// corporate proxy.
    pub extra_ca_certs: Vec<u8>,
    /// Pins the `nixpkgs` flake identifier in every VM's registry.
    pub nixpkgs_rev: String,
    pub save_claude_auth: Option<SaveAuthFn>,
    pub save_codex_auth: Option<SaveAuthFn>,
    pub save_antigravity_auth: Option<SaveAuthFn>,
    pub verify_claude_auth: Option<VerifyAuthFn>,
    pub verify_codex_auth: Option<VerifyAuthFn>,
    pub verify_antigravity_auth: Option<VerifyAuthFn>,
    /// Optional host-side single-flight OAuth refreshers per harness. When set,
    /// expiring credentials are refreshed on the host before VM start and
    /// periodically during long runs, then pushed to every active VM holding
    /// that `(scope, harness)`.
    pub refresh_claude_auth: Option<RefreshAuthFn>,
    pub refresh_codex_auth: Option<RefreshAuthFn>,
    pub refresh_antigravity_auth: Option<RefreshAuthFn>,
    /// How often a running turn checks for proactive host refresh and live
    /// guest credential rotation (zero uses [`DEFAULT_AUTH_SYNC_INTERVAL`]).
    pub auth_sync_interval: Duration,
    /// How far before access-token expiry proactive host refresh triggers (zero
    /// uses [`super::auth_sync::DEFAULT_AUTH_REFRESH_EARLY`]).
    pub auth_refresh_early: Duration,
    pub models_timeout: Duration,
    pub usage_timeout: Duration,
    /// Disk template sizes (default 64G/16G/32G sparse ext4 images).
    pub test_workspace_bytes: i64,
    pub test_home_bytes: i64,
    pub test_docker_bytes: i64,
    pub test_nix_bytes: i64,
    pub test_custom_app_work_bytes: i64,
    /// Custom App microVM tuning (defaults: 2 vCPU, 1024 MiB RAM, max 4 VMs,
    /// 45 s idle pause, 10 min idle stop).
    pub custom_app_cpus: i64,
    pub custom_app_memory_mb: i64,
    pub custom_app_max_vms: usize,
    pub custom_app_idle_pause_delay: Duration,
    pub custom_app_idle_stop_ttl: Duration,
    /// Gives `mac` the host `sandbox-exec` macOS backend in each run's
    /// processes; `None` leaves it off.
    pub macos: Option<Arc<dyn MacBackend>>,
}

/// A run's VM and the timers that wind it down.
pub(crate) struct RunVm {
    pub(crate) run_id: String,
    pub(crate) st: tokio::sync::Mutex<RunVmState>,
    /// Orders credential writes and sweeps in this VM (a process's post-exit
    /// sweep must not delete a login another process just wrote), and counts
    /// running processes per home credential path they wrote.
    pub(crate) creds: tokio::sync::Mutex<HashMap<String, usize>>,
}

#[derive(Default)]
pub(crate) struct RunVmState {
    pub(crate) vm: Option<Arc<dyn Vm>>,
    pub(crate) egress: Option<Arc<Egress>>,
    pub(crate) vm_gen: u64,
    pub(crate) active_turns: u32,
    idle_timer: Option<JoinHandle<()>>,
    cache_drop_timer: Option<JoinHandle<()>>,
    pause_timer: Option<JoinHandle<()>>,
    pub(crate) paused_at: Option<PausedAt>,
}

/// How long an idle VM may spend discarding free disk blocks. ext4 skips
/// block groups it already trimmed since mount, so later trims are quick.
const TRIM_TIMEOUT: Duration = Duration::from_secs(30);

/// Trims the guest's writable disks (`FITRIM`, what `fstrim` does) so blocks
/// the agent freed (deleted `target/`, `node_modules`, caches) are discarded
/// and a sparse host image can shrink. Best effort: an older guest agent, a
/// disk without discard support or a timeout only skips it.
pub(crate) async fn trim_guest_disks(client: GuestClient) {
    match tokio::time::timeout(TRIM_TIMEOUT, client.trim_filesystems()).await {
        Ok(Ok(bytes)) => tracing::debug!(bytes, "microvm: trimmed idle guest disks"),
        Ok(Err(e)) => tracing::debug!(err = %e, "microvm: guest disk trim skipped"),
        Err(_) => tracing::debug!("microvm: guest disk trim timed out"),
    }
}

pub(crate) fn stop_timer(t: &mut Option<JoinHandle<()>>) {
    if let Some(h) = t.take() {
        h.abort();
    }
}

impl RunVmState {
    fn stop_timers(&mut self) {
        stop_timer(&mut self.idle_timer);
        stop_timer(&mut self.cache_drop_timer);
        stop_timer(&mut self.pause_timer);
    }
}

#[derive(Default)]
struct Runs {
    locks: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    vms: HashMap<String, Arc<RunVm>>,
}

#[derive(Default)]
struct SparePool {
    spares: Vec<SpareVm>,
    booting: usize,
    closed: bool,
    cancel: Option<CancellationToken>,
    tasks: Vec<JoinHandle<()>>,
}

pub(crate) struct State {
    tmpl: tokio::sync::Mutex<()>,
    nix_rev: RwLock<String>,
    runs: StdMutex<Runs>,
    spare: StdMutex<SparePool>,
    /// Caps the throwaway utility VMs listing models at once.
    pub(crate) list_sem: tokio::sync::Semaphore,
    /// Caps the throwaway utility VMs checking usage at once.
    pub(crate) usage_sem: tokio::sync::Semaphore,
    pub(crate) desktop_manager: StdMutex<Option<Arc<crate::engine::desktop_vm::DesktopVmManager>>>,
    pub(crate) custom_apps:
        StdMutex<HashMap<uuid::Uuid, Arc<crate::engine::microvm_customapp::CustomAppVm>>>,
    pub(crate) custom_app_rpc: StdMutex<Option<Router>>,
    pub(crate) playgrounds:
        StdMutex<HashMap<uuid::Uuid, Arc<crate::engine::microvm_playground::ActivePlaygroundVm>>>,
    /// Coordinates single-flight OAuth refresh and live cross-VM credential
    /// distribution per `(scope, harness)`.
    pub(crate) auth_sync: AuthCoordinator,
    /// Shared host bare git mirror backing `http://git.vesper.internal`.
    pub(crate) git_mirror: Option<Arc<super::microvm_git::GitMirrorStore>>,
    /// Shared host pull-through Git LFS object cache backing
    /// `http://git.vesper.internal/lfs-cache/`.
    pub(crate) lfs_cache: Option<Arc<super::lfs_cache::LfsCacheStore>>,
}

/// Runs each Vesper run in an isolated NIC-less Linux microVM.
#[derive(Clone)]
pub struct MicroVm {
    pub(crate) cfg: Arc<MicroVmConfig>,
    pub(crate) st: Arc<State>,
}

impl MicroVm {
    /// Builds (or returns the shared) [`crate::engine::desktop_vm::DesktopVmManager`]
    /// reusing this backend's driver, kernel, state directory, hardened vsock
    /// `Egress`, pull-through `CacheStore`, `git.vesper.internal`, and Nix config.
    pub fn desktop_vm_manager(&self) -> Option<Arc<crate::engine::desktop_vm::DesktopVmManager>> {
        let mut slot = lock(&self.st.desktop_manager);
        if let Some(existing) = slot.as_ref() {
            return Some(Arc::clone(existing));
        }
        let driver = self.cfg.driver.as_ref()?.clone();
        let desktop_rootfs_path =
            crate::engine::desktop_vm::resolve_desktop_rootfs_path(&self.cfg.rootfs_path);
        let runtime = self.vm_runtime_services();
        let mgr = Arc::new(crate::engine::desktop_vm::DesktopVmManager::new(
            crate::engine::desktop_vm::DesktopVmManagerConfig {
                driver,
                state_dir: self.cfg.state_dir.clone(),
                kernel_path: self.cfg.kernel_path.clone(),
                desktop_rootfs_path,
                runtime: Some(runtime),
                default_overlay_bytes:
                    vesper_core::space_resources::server_default_desktop_overlay_gb()
                        .saturating_mul(1 << 30),
            },
        ));
        *slot = Some(Arc::clone(&mgr));
        Some(mgr)
    }

    /// Extracts shared host runtime services (`Egress`, `CacheStore` drives,
    /// `nix.conf` / `registry.json` / `.cargo/config.toml`, CA certs, and dev
    /// shell env) for reuse by unified Desktop/Workspace VMs.
    pub(crate) fn vm_runtime_services(&self) -> super::vm_runtime::VmRuntimeServices {
        let api_handler = self.api_handler();
        let cache_handler = self.cache_handler();
        let git_handler = self.cfg.git_handler.clone();
        let resolver = self.cfg.resolver.clone();
        let test_upstreams = self.cfg.test_upstreams.clone();
        let egress_factory: Arc<dyn Fn() -> Arc<Egress> + Send + Sync> = Arc::new(move || {
            Arc::new(Egress::new(EgressConfig {
                api_handler: api_handler.clone(),
                cache_handler: cache_handler.clone(),
                git_handler: git_handler.clone(),
                resolver: resolver.clone(),
                test_upstreams: test_upstreams.clone(),
                ..EgressConfig::default()
            }))
        });
        let cache_drives = self
            .cfg
            .cache_store
            .as_ref()
            .map(|cs| cache_drives(cs))
            .unwrap_or_default();
        let mut bootstrap_files: Vec<FileWrite> = self
            .nix_conf_file_write()
            .into_iter()
            .chain(self.nix_registry_file_write())
            .chain(self.cargo_config_file_write())
            .collect();
        if let Some(ca_write) = self.ca_bundle_file_write() {
            bootstrap_files.push(ca_write);
        }
        super::vm_runtime::VmRuntimeServices {
            egress_factory,
            cache_drives,
            bootstrap_files,
            shell_env: self.dev_shell_env(),
            extra_ca_certs: self.cfg.extra_ca_certs.clone(),
            start_nix_daemon: true,
        }
    }

    /// Default interactive shell environment for Desktop/Workspace VMs.
    pub(crate) fn dev_shell_env(&self) -> HashMap<String, String> {
        let mut env: HashMap<String, String> = [
            ("HOME", HOME_PATH.to_string()),
            ("USER", "node".to_string()),
            ("LOGNAME", "node".to_string()),
            ("TMPDIR", "/tmp".to_string()),
            ("LANG", DEV_TERMINAL_LANG.to_string()),
            ("NIX_REMOTE", "daemon".to_string()),
            (
                "PATH",
                format!(
                    "{DEV_PROFILE_PATH}/bin:{HOME_PATH}/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
                ),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        self.apply_cache_env(&mut env);
        apply_trust_env(&self.cfg.extra_ca_certs, &mut env);
        env
    }

    fn ca_bundle_file_write(&self) -> Option<FileWrite> {
        if self.cfg.extra_ca_certs.is_empty() {
            return None;
        }
        Some(FileWrite {
            path: GUEST_CA_BUNDLE_PATH.to_string(),
            data: self.cfg.extra_ca_certs.clone(),
            mode: 0o644,
            uid: 0,
            gid: 0,
        })
    }
}

fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "context canceled")
}

/// Runs `f`, giving up with a cancellation error when `ctx` ends first.
pub(crate) async fn or_cancelled<T>(
    ctx: &CancellationToken,
    f: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    tokio::select! {
        biased;
        () = ctx.cancelled() => Err(cancelled()),
        r = f => r,
    }
}

/// Bounds `f` by `d`.
pub(crate) async fn within<T>(
    d: Duration,
    f: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    match tokio::time::timeout(d, f).await {
        Ok(r) => r,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "context deadline exceeded",
        )),
    }
}

pub(crate) fn guest_err(e: vesper_guest_proto::Error) -> io::Error {
    io::Error::other(e.to_string())
}

/// Resolves a workspace-relative directory to its path in the guest.
pub fn resolve_workspace_dir(rel: &str) -> io::Result<String> {
    if rel.is_empty() {
        return Ok(WORKSPACE_PATH.to_string());
    }
    let invalid = || io::Error::other(format!("microvm: invalid workspace dir {rel:?}"));
    if rel.starts_with('/') {
        return Err(invalid());
    }
    let cleaned = path_clean(rel);
    if cleaned == "." {
        return Ok(WORKSPACE_PATH.to_string());
    }
    if cleaned == ".." || cleaned.starts_with("../") {
        return Err(invalid());
    }
    Ok(format!("{WORKSPACE_PATH}/{cleaned}"))
}

/// Resolves a file path relative to `base_dir`, refusing absolute and
/// escaping ones.
pub fn resolve_workspace_file(base_dir: &str, rel: &str) -> io::Result<String> {
    let invalid = || io::Error::other(format!("microvm: invalid workspace file path {rel:?}"));
    if rel.is_empty() || rel.starts_with('/') {
        return Err(invalid());
    }
    let cleaned = path_clean(rel);
    if cleaned == "." || cleaned == ".." || cleaned.starts_with("../") {
        return Err(invalid());
    }
    Ok(path_join(base_dir, &cleaned))
}

/// Lexically cleans a slash-separated path.
pub fn path_clean(p: &str) -> String {
    if p.is_empty() {
        return ".".to_string();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_string(),
        (false, false) => joined,
    }
}

/// Joins slash-separated path elements and cleans the result.
pub fn path_join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return if b.is_empty() {
            String::new()
        } else {
            path_clean(b)
        };
    }
    path_clean(&format!("{a}/{b}"))
}

/// The greater of the monotonic and wall-clock time since `paused`. A monotonic
/// clock can freeze while a laptop sleeps, so the wall-clock delta makes guest
/// clocks resync after host sleep/wake.
pub fn elapsed_since_pause(paused: PausedAt, now: PausedAt) -> Duration {
    let mono = now.mono.saturating_duration_since(paused.mono);
    let wall = now
        .wall
        .duration_since(paused.wall)
        .unwrap_or(Duration::ZERO);
    mono.max(wall)
}

/// Whether an env var holds a credential that stays on the host: logins are
/// written as files the run holds, and git credentials are used by the host's
/// fetch proxy and pushes.
pub fn host_only_env(k: &str) -> bool {
    matches!(
        k,
        CLAUDE_AUTH_ENV
            | CLAUDE_AUTH_SCOPE_ENV
            | CODEX_AUTH_ENV
            | CODEX_AUTH_SCOPE_ENV
            | ANTIGRAVITY_AUTH_ENV
            | ANTIGRAVITY_AUTH_SCOPE_ENV
            | "GH_TOKEN"
            | "GITHUB_TOKEN"
            | "GIT_PAT"
            | SSH_KEY_ENV
            | HOST_REPO_KEY_ENV
            | HOST_LFS_MODE_ENV
            | HOST_ALLOW_MAC_SANDBOX_ENV
    )
}

pub(crate) fn format_mem_limit(mb: i64) -> String {
    format!("{mb} MiB")
}

/// Narrows the sweep of [`AGY_HOME`] to everything but its conversation state:
/// without it, the next turn's `--conversation` silently starts a fresh
/// conversation. Removing every other entry, rather than a list of known login
/// files, keeps a login file Vesper doesn't know of from outliving the turn.
/// `entries` is [`AGY_HOME`] walked two deep; with no state among them (none
/// listed, or it isn't a directory) the whole of it goes.
pub fn agy_sweep_paths(entries: &[DirEntry]) -> Vec<String> {
    let mut sweep = Vec::new();
    let mut kept = false;
    for e in entries {
        let (top, rest, nested) = match e.rel.split_once('/') {
            Some((t, r)) => (t, r, true),
            None => (e.rel.as_str(), "", false),
        };
        if AGY_CONVERSATION_STATE.contains(&e.rel.as_str()) {
            kept = true;
        } else if !nested && top == "antigravity-cli" && e.is_dir {
            // Its entries are swept one by one below.
        } else if !nested || (top == "antigravity-cli" && !rest.contains('/')) {
            sweep.push(path_join(AGY_HOME, &e.rel));
        }
    }
    if !kept {
        return vec![AGY_HOME.to_string()];
    }
    sweep
}

impl RunVm {
    fn new(run_id: &str) -> Arc<RunVm> {
        Arc::new(RunVm {
            run_id: run_id.to_string(),
            st: tokio::sync::Mutex::new(RunVmState::default()),
            creds: tokio::sync::Mutex::new(HashMap::new()),
        })
    }
}

/// Records that a starting process writes `paths`.
pub(crate) fn hold_credentials(holds: &mut HashMap<String, usize>, paths: &[String]) {
    for p in paths {
        *holds.entry(p.clone()).or_insert(0) += 1;
    }
}

fn credential_held(holds: &HashMap<String, usize>, p: &str) -> bool {
    holds
        .keys()
        .any(|h| h == p || h.starts_with(&format!("{p}/")))
}

/// Drops one hold per path in `held` and returns the `sweep` paths nothing
/// holds any more. A swept directory is kept while a held file lies under it.
pub(crate) fn release_holds(
    holds: &mut HashMap<String, usize>,
    held: &[String],
    sweep: &[String],
) -> Vec<String> {
    for p in held {
        match holds.get(p).copied().unwrap_or(0) {
            0 | 1 => {
                holds.remove(p);
            }
            n => {
                holds.insert(p.clone(), n - 1);
            }
        }
    }
    sweep
        .iter()
        .filter(|p| !credential_held(holds, p))
        .cloned()
        .collect()
}

impl MicroVm {
    pub fn new(cfg: MicroVmConfig) -> MicroVm {
        let rev = cfg.nixpkgs_rev.trim().to_string();
        let git_mirror = cfg.git_mirror.clone().or_else(|| {
            cfg.cache_store
                .as_ref()
                .map(|c| super::microvm_git::GitMirrorStore::new(c.dir().join("git")))
        });
        let lfs_cache = cfg.lfs_cache.clone().or_else(|| {
            cfg.cache_store
                .as_ref()
                .map(|c| super::lfs_cache::LfsCacheStore::new(c.dir().join("lfs")))
        });
        MicroVm {
            cfg: Arc::new(cfg),
            st: Arc::new(State {
                tmpl: tokio::sync::Mutex::new(()),
                nix_rev: RwLock::new(rev),
                runs: StdMutex::new(Runs::default()),
                spare: StdMutex::new(SparePool::default()),
                list_sem: tokio::sync::Semaphore::new(
                    crate::engine::microvm_utility::MAX_CONCURRENT_LISTINGS,
                ),
                desktop_manager: StdMutex::new(None),
                custom_apps: StdMutex::new(HashMap::new()),
                custom_app_rpc: StdMutex::new(None),
                playgrounds: StdMutex::new(HashMap::new()),
                usage_sem: tokio::sync::Semaphore::new(
                    crate::engine::microvm_utility::MAX_CONCURRENT_USAGE_CHECKS,
                ),
                auth_sync: AuthCoordinator::new(),
                git_mirror,
                lfs_cache,
            }),
        }
    }

    pub(crate) fn auth_hooks(&self, harness: AuthHarness) -> AuthHooks {
        match harness {
            AuthHarness::Claude => AuthHooks {
                save: self.cfg.save_claude_auth.clone(),
                verify: self.cfg.verify_claude_auth.clone(),
                refresh: self.cfg.refresh_claude_auth.clone(),
                refresh_early: self.cfg.auth_refresh_early,
            },
            AuthHarness::Codex => AuthHooks {
                save: self.cfg.save_codex_auth.clone(),
                verify: self.cfg.verify_codex_auth.clone(),
                refresh: self.cfg.refresh_codex_auth.clone(),
                refresh_early: self.cfg.auth_refresh_early,
            },
            AuthHarness::Antigravity => AuthHooks {
                save: self.cfg.save_antigravity_auth.clone(),
                verify: self.cfg.verify_antigravity_auth.clone(),
                refresh: self.cfg.refresh_antigravity_auth.clone(),
                refresh_early: self.cfg.auth_refresh_early,
            },
        }
    }

    pub(crate) fn auth_sync_interval(&self) -> Duration {
        if self.cfg.auth_sync_interval.is_zero() {
            DEFAULT_AUTH_SYNC_INTERVAL
        } else {
            self.cfg.auth_sync_interval
        }
    }

    pub fn config(&self) -> &MicroVmConfig {
        &self.cfg
    }

    pub fn dependency_cache_dir(&self) -> &'static str {
        "/cache"
    }

    fn run_lock(&self, run_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut r = lock(&self.st.runs);
        r.locks.entry(run_id.to_string()).or_default().clone()
    }

    pub(crate) fn run_dir(&self, run_id: &str) -> io::Result<PathBuf> {
        run_dir(&self.cfg.state_dir, run_id)
    }

    pub fn host_workspace_path(&self, run_id: &str) -> Option<PathBuf> {
        host_workspace_path(&self.cfg.state_dir, run_id)
    }

    fn mem_mb(&self) -> i64 {
        if self.cfg.memory_mb <= 0 {
            2048
        } else {
            self.cfg.memory_mb
        }
    }

    pub(crate) fn driver(&self) -> io::Result<&Arc<dyn Driver>> {
        self.cfg
            .driver
            .as_ref()
            .ok_or_else(|| io::Error::other("microvm: Driver is required"))
    }

    pub(crate) fn driver_is_memory(&self) -> bool {
        self.cfg.driver.as_ref().is_some_and(|d| d.is_memory())
    }

    pub async fn ensure_workspace(&self, ctx: &CancellationToken, run_id: &str) -> io::Result<()> {
        let dir = self.run_dir(run_id)?;
        let mu = self.run_lock(run_id);
        let _g = mu.lock().await;

        if !dir.exists() {
            // A new run: take a booted spare's disks and VM when there is one.
            // Host-folder runs already have their dir (ensure_host_workspace).
            self.claim_spare(run_id, &dir).await;
            self.warm_spares();
        }
        self.create_disks(ctx, &dir).await?;
        let meta_path = dir.join("meta.json");
        if !meta_path.exists() {
            let meta = json!({"run_id": run_id, "created_at": chrono::Utc::now()});
            std::fs::write(&meta_path, meta.to_string())?;
        }
        Ok(())
    }

    /// Gives `dir` the disks a run's VM boots on, cloned from the formatted
    /// templates, keeping any it already has.
    pub(crate) async fn create_disks(&self, ctx: &CancellationToken, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let size = |v: i64, default: i64| if v <= 0 { default } else { v };
        let ws = size(self.cfg.test_workspace_bytes, WS_TEMPLATE_SIZE);
        let home = size(self.cfg.test_home_bytes, HOME_TEMPLATE_SIZE);
        let dkr = size(self.cfg.test_docker_bytes, DKR_TEMPLATE_SIZE);
        let nix = if self.cfg.test_nix_bytes > 0 {
            self.cfg.test_nix_bytes
        } else if self.driver_is_memory() && self.cfg.test_docker_bytes > 0 {
            self.cfg.test_docker_bytes
        } else {
            NIX_TEMPLATE_SIZE
        };
        let specs = [
            ("workspace.ext4", "ws.ext4", WS_DISK_LABEL, ws),
            ("home.ext4", "home.ext4", HOME_DISK_LABEL, home),
            ("docker.ext4", "dkr.ext4", DKR_DISK_LABEL, dkr),
            ("nix.ext4", "nix.ext4", NIX_DISK_LABEL, nix),
        ];
        for (file, tmpl, label, size) in specs {
            let dst = dir.join(file);
            if dst.exists() {
                continue;
            }
            let tmpl = self
                .ensure_ext4_template(ctx, tmpl, label, size)
                .await
                .map_err(|e| io::Error::other(format!("template {file}: {e}")))?;
            let dst2 = dst.clone();
            tokio::task::spawn_blocking(move || super::disk::clone_file(&tmpl, &dst2))
                .await
                .map_err(io::Error::other)?
                .map_err(|e| io::Error::other(format!("clone {file}: {e}")))?;
        }
        Ok(())
    }

    pub async fn has_workspace(&self, run_id: &str) -> io::Result<bool> {
        let dir = self.run_dir(run_id)?;
        match std::fs::metadata(dir.join("workspace.ext4")) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub async fn remove_workspace(&self, ctx: &CancellationToken, run_id: &str) -> io::Result<()> {
        let dir = self.run_dir(run_id)?;
        let mu = self.run_lock(run_id);
        let _g = mu.lock().await;

        self.stop_run_vm(ctx, run_id).await;
        if let Some(m) = &self.cfg.macos {
            m.remove_run(run_id).await;
        }
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    pub(crate) async fn ensure_ext4_template(
        &self,
        ctx: &CancellationToken,
        name: &str,
        label: &str,
        size: i64,
    ) -> io::Result<PathBuf> {
        let _g = self.st.tmpl.lock().await;

        let tmpl_dir = self.cfg.state_dir.join("templates");
        std::fs::create_dir_all(&tmpl_dir)?;
        let dst = tmpl_dir.join(format!("{name}-{label}-{size}"));
        if has_ext4_magic(&dst) {
            return Ok(dst);
        }

        let mut tmp = dst.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let _ = std::fs::remove_file(&tmp);
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&tmp)?;
        if let Err(e) = f.set_len(u64::try_from(size).unwrap_or(0)) {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        drop(f);

        if let Err(e) = self.format_ext4(ctx, &tmp, label).await {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, &dst) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(dst)
    }

    async fn format_ext4(
        &self,
        ctx: &CancellationToken,
        img_path: &Path,
        label: &str,
    ) -> io::Result<()> {
        if let Some(mke2fs) = find_mke2fs() {
            let child = tokio::process::Command::new(&mke2fs)
                .args(["-t", "ext4", "-L", label, "-F", "-q"])
                .arg(img_path)
                .kill_on_drop(true)
                .output();
            let out = or_cancelled(ctx, child).await?;
            if !out.status.success() {
                return Err(io::Error::other(format!(
                    "{}: {} ({}{})",
                    mke2fs.display(),
                    out.status,
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                )));
            }
            return Ok(());
        }
        // If host lacks mke2fs (e.g., packaged macOS app), format the sparse
        // image inside an ephemeral microVM using the bundled mkfs.ext4 in
        // agent-base.erofs.
        let Some(driver) = &self.cfg.driver else {
            return Err(io::Error::other(
                "microvm: no mke2fs tool and no VM driver to format ext4 template",
            ));
        };
        if driver.is_memory() {
            // MemDriver tests without host mke2fs write an ext4 superblock magic stub.
            use std::os::unix::fs::FileExt;
            let f = std::fs::OpenOptions::new().write(true).open(img_path)?;
            return f.write_all_at(&[0x53, 0xEF], 1024 + 0x38);
        }
        let vm = or_cancelled(
            ctx,
            driver.start(VmConfig {
                kernel_path: self.cfg.kernel_path.clone(),
                cpus: 1,
                memory_bytes: 512 << 20,
                drives: vec![
                    DriveSpec {
                        path: self.cfg.rootfs_path.clone(),
                        read_only: true,
                    },
                    DriveSpec {
                        path: img_path.to_path_buf(),
                        read_only: false,
                    },
                ],
                ..VmConfig::default()
            }),
        )
        .await
        .map_err(|e| io::Error::other(format!("boot formatter VM: {e}")))?;
        let res = self.guest_mkfs(ctx, &vm, label).await;
        let _ = vm.stop().await;
        res
    }

    async fn guest_mkfs(
        &self,
        ctx: &CancellationToken,
        vm: &Arc<dyn Vm>,
        label: &str,
    ) -> io::Result<()> {
        let client = vm.client();
        let mut proc = or_cancelled(ctx, async {
            client
                .start_exec(&ExecReq {
                    argv: ["/sbin/mkfs.ext4", "-L", label, "-F", "-q", "/dev/vdb"]
                        .map(String::from)
                        .to_vec(),
                    ..ExecReq::default()
                })
                .await
                .map_err(guest_err)
        })
        .await?;
        if let Some(mut out) = proc.take_stdout() {
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut out, &mut tokio::io::sink()).await;
            });
        }
        let mut err_buf = Vec::new();
        if let Some(e) = proc.take_stderr() {
            let _ = e.take(64 << 10).read_to_end(&mut err_buf).await;
        }
        let ex = proc.wait().await.map_err(guest_err)?;
        if ex.code != 0 {
            return Err(io::Error::other(format!(
                "guest mkfs.ext4 exit {}: {}",
                ex.code,
                String::from_utf8_lossy(&err_buf)
            )));
        }
        Ok(())
    }

    pub(crate) fn api_handler(&self) -> Option<Router> {
        if let Some(h) = &self.cfg.api_handler {
            return Some(h.clone());
        }
        if !self.cfg.api_upstream.is_empty()
            && let Ok(u) = url::Url::parse(&self.cfg.api_upstream)
            && u.host_str().is_some()
        {
            return Some(reverse_proxy(u));
        }
        None
    }

    pub(crate) fn cache_handler(&self) -> Option<Router> {
        if let Some(h) = &self.cfg.cache_handler {
            return Some(h.clone());
        }
        self.cfg
            .cache_store
            .as_ref()
            .map(|c| Arc::clone(c).router())
    }

    fn run_vm(&self, run_id: &str) -> Arc<RunVm> {
        let mut r = lock(&self.st.runs);
        r.vms
            .entry(run_id.to_string())
            .or_insert_with(|| RunVm::new(run_id))
            .clone()
    }

    /// Persistent processes do not exit at turn boundaries. Sample the
    /// same manifest for the per-turn control service without booting a VM.
    pub async fn chat_nix_manifest(&self, run_id: &str) -> Option<Vec<u8>> {
        let rvm = lock(&self.st.runs).vms.get(run_id)?.clone();
        let client = rvm.st.lock().await.vm.as_ref()?.client();
        tokio::time::timeout(
            Duration::from_secs(5),
            client.read_file(
                &path_join(HOME_PATH, ".nix-profile/manifest.json"),
                MAX_NIX_MANIFEST_BYTES,
            ),
        )
        .await
        .ok()?
        .ok()
    }

    pub(crate) async fn acquire_vm(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
    ) -> io::Result<Arc<RunVm>> {
        self.ensure_workspace(ctx, run_id).await?;
        let rvm = self.run_vm(run_id);

        let mut st = rvm.st.lock().await;
        stop_timer(&mut st.idle_timer);
        stop_timer(&mut st.cache_drop_timer);
        stop_timer(&mut st.pause_timer);
        let mem_mb = self.mem_mb();
        if let Some(vm) = st.vm.clone() {
            let mut paused_dur = Duration::ZERO;
            let mut resumed: Option<Arc<dyn Vm>> = None;
            if vm.can_pause() {
                let resumed_ok = if ctx.is_cancelled() {
                    Err(cancelled())
                } else {
                    or_cancelled(ctx, vm.resume()).await
                };
                match resumed_ok {
                    Err(e) if ctx.is_cancelled() => {
                        // The caller gave up, not the VM: leave it paused for the
                        // next turn and restore the idle stop this call cancelled.
                        if st.active_turns == 0 {
                            let generation = st.vm_gen;
                            self.arm_idle_timer(&rvm, &mut st, generation);
                        }
                        return Err(e);
                    }
                    Err(e) => {
                        tracing::warn!(run = run_id, err = %e, "microvm: resume paused vm failed; rebooting");
                        let dead_vm = st.vm.take();
                        st.egress = None;
                        st.paused_at = None;
                        drop(st);
                        if let Some(v) = dead_vm {
                            let _ = v.stop().await;
                        }
                        st = rvm.st.lock().await;
                    }
                    Ok(()) => {
                        if let Some(p) = st.paused_at.take() {
                            paused_dur = elapsed_since_pause(p, PausedAt::now());
                            resumed = Some(vm.clone());
                        }
                    }
                }
            }
            if let Some(vm) = st.vm.clone() {
                let _ = vm
                    .set_memory_target(u64::try_from(mem_mb).unwrap_or(0) << 20)
                    .await;
                st.active_turns += 1;
                drop(st);
                if let Some(v) = resumed
                    && paused_dur >= self.clock_sync_after()
                {
                    self.sync_guest_clock(ctx, &v).await;
                }
                return Ok(rvm);
            }
        }

        let dir = self.run_dir(run_id)?;
        let host_dir = self.host_workspace_path(run_id);
        let (vm, eg, _) = self.boot_vm(ctx, &dir, host_dir.as_deref()).await?;
        st.egress = Some(eg);
        st.vm = Some(vm);
        st.paused_at = None;
        st.vm_gen += 1;
        st.active_turns += 1;
        drop(st);
        Ok(rvm)
    }

    /// Boots a VM on the disks in `dir`, with `host_dir` (when set) shared as
    /// its workspace instead of `dir`'s workspace disk, and the cache drives
    /// that are current now, which it returns.
    pub(crate) async fn boot_vm(
        &self,
        ctx: &CancellationToken,
        dir: &Path,
        host_dir: Option<&Path>,
    ) -> io::Result<(Arc<dyn Vm>, Arc<Egress>, Vec<DriveSpec>)> {
        let driver = self.driver()?;
        let mem_mb = self.mem_mb();
        let cpus = if self.cfg.cpus <= 0 { 2 } else { self.cfg.cpus };

        let eg = Arc::new(Egress::new(EgressConfig {
            api_handler: self.api_handler(),
            cache_handler: self.cache_handler(),
            git_handler: self.cfg.git_handler.clone(),
            resolver: self.cfg.resolver.clone(),
            test_upstreams: self.cfg.test_upstreams.clone(),
            ..EgressConfig::default()
        }));
        let mut drives = vec![DriveSpec {
            path: self.cfg.rootfs_path.clone(),
            read_only: true,
        }];
        let mut shares = Vec::new();
        match host_dir {
            Some(h) => shares.push(VirtioFsSpec {
                tag: "workspace".to_string(),
                host_dir: h.to_path_buf(),
                read_only: false,
            }),
            None => drives.push(DriveSpec {
                path: dir.join("workspace.ext4"),
                read_only: false,
            }),
        }
        for f in ["home.ext4", "docker.ext4", "nix.ext4"] {
            drives.push(DriveSpec {
                path: dir.join(f),
                read_only: false,
            });
        }
        let mut cache = Vec::new();
        if let Some(cs) = &self.cfg.cache_store {
            cache = cache_drives(cs);
            drives.extend(cache.iter().cloned());
        }
        let vm = or_cancelled(
            ctx,
            driver.start(VmConfig {
                kernel_path: self.cfg.kernel_path.clone(),
                cpus: u32::try_from(cpus).unwrap_or(2),
                memory_bytes: u64::try_from(mem_mb).unwrap_or(0) << 20,
                drives,
                shares,
                listeners: eg.listeners(),
                ..VmConfig::default()
            }),
        )
        .await?;
        let client = vm.client();
        self.trust_new_vm(&client).await;
        let mut nix_files = Vec::new();
        nix_files.extend(self.nix_conf_file_write());
        nix_files.extend(self.nix_registry_file_write());
        nix_files.extend(self.cargo_config_file_write());
        if !nix_files.is_empty() {
            let _ = client.write_files(nix_files).await;
        }
        // Start nix-daemon after writing nix.conf/registry.json so unprivileged
        // turns (uid 1000) can install into their persistent nix.ext4 store.
        if let Err(e) = client.start_nix_daemon().await
            && !self.driver_is_memory()
        {
            tracing::warn!(err = %e, "microvm: start nix-daemon");
        }
        Ok((vm, eg, cache))
    }

    /// Logs rather than returns a failure to install the extra CA roots: the VM
    /// still works for every host the proxy doesn't inspect, and a turn that
    /// hits an inspected one reports the TLS error itself.
    pub(crate) async fn trust_new_vm(&self, client: &GuestClient) {
        if let Err(e) = install_extra_ca_certs(Some(client), &self.cfg.extra_ca_certs).await {
            tracing::warn!(err = %e, "microvm: extra CA certificates not installed");
        }
    }

    pub(crate) async fn release_vm(&self, rvm: &Arc<RunVm>) {
        let mut st = rvm.st.lock().await;
        if st.active_turns > 0 {
            st.active_turns -= 1;
        }
        let idle_now = st.active_turns == 0 && st.vm.is_some();
        let generation = st.vm_gen;
        if idle_now {
            self.arm_idle_timer(rvm, &mut st, generation);
            if !self.cfg.cache_drop_delay.is_zero() {
                stop_timer(&mut st.cache_drop_timer);
                let (b, rvm2, delay) = (self.clone(), rvm.clone(), self.cfg.cache_drop_delay);
                st.cache_drop_timer = Some(tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    b.deflate_vm(&rvm2, generation).await;
                }));
                return;
            }
        }
        drop(st);
        if !idle_now {
            return;
        }
        self.deflate_vm(rvm, generation).await;
    }

    /// Frees guest page cache, trims the guest's writable disks and deflates
    /// guest memory toward `idle_memory_mb` via the balloon once the VM has
    /// stayed idle.
    async fn deflate_vm(&self, rvm: &Arc<RunVm>, generation: u64) {
        let vm = {
            let st = rvm.st.lock().await;
            if st.active_turns != 0 || st.vm_gen != generation {
                return;
            }
            match &st.vm {
                Some(v) => v.clone(),
                None => return,
            }
        };
        let _ =
            tokio::time::timeout(Duration::from_secs(2), vm.client().sync_and_drop_caches()).await;
        trim_guest_disks(vm.client()).await;

        let idle_mb = self.idle_memory_mb();
        let mem_mb = self.mem_mb();

        let mut st = rvm.st.lock().await;
        if st.active_turns != 0 || st.vm_gen != generation {
            return;
        }
        let Some(vm) = st.vm.clone() else { return };
        st.cache_drop_timer = None;
        if idle_mb < mem_mb {
            let _ = vm
                .set_memory_target(u64::try_from(idle_mb).unwrap_or(0) << 20)
                .await;
        }
        let can_pause = vm.can_pause();
        if can_pause && !self.cfg.pause_settle_delay.is_zero() {
            stop_timer(&mut st.pause_timer);
            let (b, rvm2, delay) = (self.clone(), rvm.clone(), self.cfg.pause_settle_delay);
            st.pause_timer = Some(tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                b.pause_vm(&rvm2, generation).await;
            }));
            return;
        }
        drop(st);
        if can_pause {
            self.pause_vm(rvm, generation).await;
        }
    }

    /// Pauses guest vCPUs once ballooning has settled so an idle warm VM
    /// generates zero timer interrupts until the next turn resumes it.
    async fn pause_vm(&self, rvm: &Arc<RunVm>, generation: u64) {
        let mut st = rvm.st.lock().await;
        if st.active_turns != 0 || st.vm_gen != generation {
            return;
        }
        let Some(vm) = st.vm.clone() else { return };
        st.pause_timer = None;
        if !vm.can_pause() {
            return;
        }
        match within(Duration::from_secs(2), vm.pause()).await {
            Err(e) => {
                tracing::warn!(run = %rvm.run_id, err = %e, "microvm: pause idle vm");
            }
            Ok(()) => st.paused_at = Some(PausedAt::now()),
        }
    }

    pub(crate) fn clock_sync_after(&self) -> Duration {
        if self.cfg.clock_sync_after.is_zero() {
            DEFAULT_CLOCK_SYNC_AFTER
        } else {
            self.cfg.clock_sync_after
        }
    }

    /// Best-effort updates guest wall-clock time after a long pause so TLS
    /// certificate and OAuth expiry checks inside the guest do not see stale
    /// time. It gives up (hanging up the exec) after a second or when `ctx`
    /// ends.
    pub(crate) async fn sync_guest_clock(&self, ctx: &CancellationToken, vm: &Arc<dyn Vm>) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let client = vm.client();
        let req = ExecReq {
            argv: vec![
                "/bin/date".into(),
                "-u".into(),
                "-s".into(),
                format!("@{secs}"),
            ],
            ..ExecReq::default()
        };
        let started = or_cancelled(
            ctx,
            within(deadline - tokio::time::Instant::now(), async {
                client.start_exec(&req).await.map_err(guest_err)
            }),
        )
        .await;
        let Ok(mut rp) = started else { return };
        for r in [rp.take_stdout(), rp.take_stderr()].into_iter().flatten() {
            let mut r = r;
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut r, &mut tokio::io::sink()).await;
            });
        }
        tokio::select! {
            _ = rp.wait() => {}
            () = ctx.cancelled() => rp.close(),
            () = tokio::time::sleep_until(deadline) => rp.close(),
        }
    }

    /// Stops `rvm`'s VM (generation `generation`) once it has sat idle for the warm
    /// TTL. Call it with `rvm`'s lock held (`st`).
    fn arm_idle_timer(&self, rvm: &Arc<RunVm>, st: &mut RunVmState, generation: u64) {
        if self.cfg.warm_ttl.is_zero() {
            return;
        }
        stop_timer(&mut st.idle_timer);
        let (rvm2, ttl) = (rvm.clone(), self.cfg.warm_ttl);
        let macos = self.cfg.macos.clone();
        let state_dir = self.cfg.state_dir.clone();
        st.idle_timer = Some(tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            let mut st = rvm2.st.lock().await;
            if st.active_turns != 0 || st.vm_gen != generation {
                return;
            }
            let Some(vm) = st.vm.take() else { return };
            stop_timer(&mut st.cache_drop_timer);
            stop_timer(&mut st.pause_timer);
            let _ = within(Duration::from_secs(5), vm.stop()).await;
            st.egress = None;
            st.paused_at = None;
            st.idle_timer = None;
            drop(st);
            // Reclaim any legacy per-run macOS guest disk immediately on idle
            // eviction rather than waiting for full workspace teardown.
            if let Some(m) = macos {
                m.stop(&rvm2.run_id).await;
            }
            if let Ok(run_dir) = run_dir(&state_dir, &rvm2.run_id) {
                let macos_dir = run_dir.join("macos");
                if macos_dir.exists() {
                    let _ = std::fs::remove_dir_all(&macos_dir);
                }
            }
        }));
    }

    /// Whether `run_id`'s VM is booted (running or paused), checked without
    /// booting, resuming or acquiring it: an aside runs in its parent's VM
    /// only while that VM is up.
    pub async fn has_live_vm(&self, run_id: &str) -> bool {
        let rvm = lock(&self.st.runs).vms.get(run_id).cloned();
        match rvm {
            Some(rvm) => rvm.st.lock().await.vm.is_some(),
            None => false,
        }
    }

    /// How many microVMs currently have a booted hypervisor instance, spares
    /// included.
    pub async fn active_vm_count(&self) -> usize {
        let list: Vec<Arc<RunVm>> = lock(&self.st.runs).vms.values().cloned().collect();
        let mut n = 0;
        for rvm in list {
            if rvm.st.lock().await.vm.is_some() {
                n += 1;
            }
        }
        n + self.spare_count()
    }

    async fn stop_run_vm(&self, ctx: &CancellationToken, run_id: &str) {
        let Some(rvm) = lock(&self.st.runs).vms.remove(run_id) else {
            return;
        };
        let vm = {
            let mut st = rvm.st.lock().await;
            st.stop_timers();
            st.egress = None;
            st.paused_at = None;
            st.vm.take()
        };
        if let Some(vm) = vm {
            let _ = or_cancelled(ctx, vm.stop()).await;
        }
    }

    /// Starts `spec` in the run's VM.
    pub async fn start_process(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        spec: ExecSpec,
    ) -> io::Result<Box<dyn Process>> {
        self.start_process_inner(ctx, run_id, spec, false).await
    }

    /// Same workspace, network policy, resource limits and cleanup as dev
    /// processes, with a guest PTY instead of redirected pipes.
    pub async fn start_terminal(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        spec: ExecSpec,
    ) -> io::Result<Box<dyn Process>> {
        self.start_process_inner(ctx, run_id, spec, true).await
    }

    async fn start_process_inner(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        spec: ExecSpec,
        tty: bool,
    ) -> io::Result<Box<dyn Process>> {
        let dir = resolve_workspace_dir(&spec.dir)?;

        let mut writes = Vec::new();
        for (rel, data) in &spec.files {
            let path = resolve_workspace_file(&dir, rel)?;
            writes.push(FileWrite {
                path,
                data: data.clone(),
                mode: 0o644,
                uid: 1000,
                gid: 1000,
            });
        }

        // A live terminal must never boot a replacement VM. Pin the existing
        // guest under the same lock that guards the active process count.
        let rvm = if tty {
            lock(&self.st.runs)
                .vms
                .get(run_id)
                .cloned()
                .ok_or_else(|| io::Error::other("microvm: no live run"))?
        } else {
            self.acquire_vm(ctx, run_id).await?
        };
        let (mut guard, vm, eg) = if tty {
            let mut st = rvm.st.lock().await;
            if st.vm.is_none()
                || st.active_turns == 0
                || st.paused_at.is_some()
                || ctx.is_cancelled()
            {
                return Err(io::Error::other("microvm: run is no longer active"));
            }
            st.active_turns += 1;
            (
                ReleaseOnDrop::new(self.clone(), rvm.clone()),
                st.vm.clone(),
                st.egress.clone(),
            )
        } else {
            let guard = ReleaseOnDrop::new(self.clone(), rvm.clone());
            let st = rvm.st.lock().await;
            (guard, st.vm.clone(), st.egress.clone())
        };
        let Some(vm) = vm else {
            return Err(io::Error::other("microvm: VM stopped"));
        };

        // held_paths are the credentials this process holds; sweep_paths are
        // removed after it exits unless a process still running holds them.
        // Credential writes are collected separately so already-held paths in
        // this RunVm aren't overwritten with a stale snapshot when a subagent
        // or sibling exec starts beside a long-running parent turn.
        let mut cred_writes = Vec::new();
        let mut held_paths = Vec::new();
        let env_of = |k: &str| spec.env.get(k).cloned().unwrap_or_default();
        let claude_scope = env_of(CLAUDE_AUTH_SCOPE_ENV);
        let codex_scope = env_of(CODEX_AUTH_SCOPE_ENV);
        let agy_scope = env_of(ANTIGRAVITY_AUTH_SCOPE_ENV);
        let mut claude_auth = env_of(CLAUDE_AUTH_ENV);
        let mut codex_auth = env_of(CODEX_AUTH_ENV);
        let mut agy_auth = env_of(ANTIGRAVITY_AUTH_ENV);

        if !claude_auth.is_empty() {
            claude_auth = self
                .st
                .auth_sync
                .prepare_auth(
                    &claude_scope,
                    AuthHarness::Claude,
                    claude_auth,
                    &self.auth_hooks(AuthHarness::Claude),
                )
                .await;
            let fw = AuthHarness::Claude.file_writes(&claude_auth)?;
            held_paths.extend(fw.iter().map(|w| w.path.clone()));
            cred_writes.extend(fw);
        }
        if !codex_auth.is_empty() {
            codex_auth = self
                .st
                .auth_sync
                .prepare_auth(
                    &codex_scope,
                    AuthHarness::Codex,
                    codex_auth,
                    &self.auth_hooks(AuthHarness::Codex),
                )
                .await;
            let fw = AuthHarness::Codex.file_writes(&codex_auth)?;
            held_paths.extend(fw.iter().map(|w| w.path.clone()));
            cred_writes.extend(fw);
        }
        if !agy_auth.is_empty() {
            agy_auth = self
                .st
                .auth_sync
                .prepare_auth(
                    &agy_scope,
                    AuthHarness::Antigravity,
                    agy_auth,
                    &self.auth_hooks(AuthHarness::Antigravity),
                )
                .await;
            // Decode both `files` and `files_b64` (binary tokens).
            let fw = AuthHarness::Antigravity.file_writes(&agy_auth)?;
            held_paths.extend(fw.iter().map(|w| w.path.clone()));
            cred_writes.extend(fw);
        }
        // Sweep the standard secret paths after every process too, except what
        // a process still running in this VM holds (see release_credentials).
        let mut sweep_paths = held_paths.clone();
        sweep_paths.extend([
            path_join(HOME_PATH, CLAUDE_AUTH_PATH),
            path_join(HOME_PATH, CODEX_AUTH_PATH),
            path_join(HOME_PATH, ".config/antigravity"),
            AGY_HOME.to_string(), // all but its conversation state: agy_sweep_paths
            path_join(HOME_PATH, ".ssh"),
        ]);

        writes.extend(self.nix_conf_file_write());
        writes.extend(self.nix_registry_file_write());
        writes.extend(self.cargo_config_file_write());

        let mut env: HashMap<String, String> = HashMap::new();
        for (k, v) in [
            ("HOME", HOME_PATH.to_string()),
            ("USER", "node".to_string()),
            ("LOGNAME", "node".to_string()),
            ("TMPDIR", "/tmp".to_string()),
            ("GOCACHE", format!("{HOME_PATH}/.cache/go-build")),
            ("NIX_REMOTE", "daemon".to_string()),
            (
                "PATH",
                format!(
                    "{HOME_PATH}/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
                ),
            ),
        ] {
            env.insert(k.to_string(), v);
        }
        self.apply_cache_env(&mut env);
        apply_trust_env(&self.cfg.extra_ca_certs, &mut env);

        let mut git_pat = String::new();
        for k in ["GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"] {
            if let Some(v) = spec.env.get(k)
                && !v.is_empty()
                && git_pat.is_empty()
            {
                git_pat = v.clone();
            }
        }
        let mut git_proxy_set = false;
        for (k, v) in &spec.env {
            if host_only_env(k) {
                continue;
            }
            env.insert(k.clone(), v.clone());
        }
        let explicit_repo_key = spec.env.get(HOST_REPO_KEY_ENV);
        let repo_key = explicit_repo_key
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let lfs_mode = spec
            .env
            .get(HOST_LFS_MODE_ENV)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("auto");
        // An SSH-URL checkout fetches through the same host proxy as an HTTPS
        // one (rewrite_instead_of_env), so the deploy key never enters the VM.
        if !git_pat.is_empty()
            || !env_of(SSH_KEY_ENV).is_empty()
            || !self.cfg.git_upstream_base.is_empty()
        {
            let default_proxy = super::microvm_git::GitUploadProxy::with_stores(
                self.st.git_mirror.clone(),
                self.st.lfs_cache.clone(),
            );
            let gp: &dyn GitProxy = self.cfg.git_proxy.as_deref().unwrap_or(&default_proxy);
            if let Some(eg) = &eg {
                eg.set_git_handler(Some(gp.upload_proxy(&self.cfg.git_upstream_base, &git_pat)));
                git_proxy_set = true;
            }
            gp.rewrite_instead_of_env(&mut env, &self.cfg.git_rewrite_from);
            super::microvm_git::inject_microvm_lfs_git_config_env(&mut env, lfs_mode, repo_key);
        }
        let pg_proxy_set = self.attach_playground_proxy(&spec, &mut env, eg.as_ref());
        // Scope per-repo Rust build cache (sccache WebDAV) strictly on the host
        // via http::Extensions so guest VMs can never cross repo boundaries.
        // Only clear an existing VM scope when HOST_REPO_KEY_ENV is explicitly
        // passed empty (or caching is off): internal helper execs (git status,
        // PR gate scans, etc.) omit HOST_REPO_KEY_ENV and must not clobber the
        // active turn's sccache scope while cargo/clippy runs in the same VM.
        if let Some(eg) = &eg {
            if self.cache_handler().is_some()
                && let Some(rk) = repo_key
            {
                eg.set_build_cache_scope(Some(crate::microvm::BuildCacheScope {
                    repo_key: crate::microvm::build_cache_repo_hash(rk),
                }));
                env.entry("RUSTC_WRAPPER".to_string())
                    .or_insert_with(|| "/usr/local/bin/sccache".to_string());
                env.entry("SCCACHE_WEBDAV_ENDPOINT".to_string())
                    .or_insert_with(|| format!("http://{INTERNAL_CACHE_HOST}/build/rust/"));
                env.entry("SCCACHE_IDLE_TIMEOUT".to_string())
                    .or_insert_with(|| "0".to_string());
                // sccache can't cache incremental rustc builds, and PR gates
                // run cargo with CARGO_INCREMENTAL=0: matching it keeps
                // rust/target fingerprints valid between in-turn cargo runs
                // and run_pr_gates instead of rebuilding everything.
                env.entry("CARGO_INCREMENTAL".to_string())
                    .or_insert_with(|| "0".to_string());
            } else if self.cache_handler().is_none() || explicit_repo_key.is_some() {
                eg.set_build_cache_scope(None);
            }
        }
        let explicit_allow_mac_sandbox = spec.env.get(HOST_ALLOW_MAC_SANDBOX_ENV);
        let explicit_macos_env = spec.env.get(MACOS_ENV);
        let explicit_mac_policy = explicit_repo_key.is_some()
            || explicit_allow_mac_sandbox.is_some()
            || explicit_macos_env.is_some();
        let allow_host_mac_sandbox = explicit_allow_mac_sandbox
            .map(|s| s.trim() != "0" && !s.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        if explicit_macos_env.is_some_and(|v| v == "0") {
            // A caller that opts out (a persona without `mac`) gets neither
            // the variable nor the handler.
            env.remove(MACOS_ENV);
            if let Some(eg) = &eg {
                eg.set_mac_handler(None);
            }
        } else if let (Some(m), Some(eg)) = (&self.cfg.macos, &eg) {
            match eg.mac_handler_state() {
                // Preserve an already-configured VM macOS handler (its repo
                // cache key, host-sandbox trust policy, or MACOS_ENV=0 opt-out)
                // across unscoped internal helper execs (git status, PR gate
                // scans, etc.) that omit host-only policy env vars.
                Some(false) if !explicit_mac_policy => {
                    env.remove(MACOS_ENV);
                }
                Some(true) if !explicit_mac_policy => {
                    env.insert(MACOS_ENV.to_string(), "1".to_string());
                }
                _ => {
                    eg.set_mac_handler(Some(m.handler(run_id, repo_key, allow_host_mac_sandbox)));
                    env.insert(MACOS_ENV.to_string(), "1".to_string());
                }
            }
        } else {
            // Never leak VESPER_MACOS=1 from persona capabilities into a guest
            // VM when the host runner has no macOS backend configured.
            env.remove(MACOS_ENV);
        }

        // Hold the logins before writing them: a process exiting meanwhile
        // either finished its sweep before the hold (it sweeps under the
        // credentials lock) or skips them. Keeping the lock across `start_exec`
        // also ensures a concurrent sibling process in the same RunVm sees the
        // first process's hold only after its credential files are on disk, and
        // never overwrites an already-held credential file with a stale copy.
        let client = vm.client();
        let started = if !held_paths.is_empty() {
            let mut holds = rvm.creds.lock().await;
            for fw in cred_writes {
                if holds.get(&fw.path).copied().unwrap_or(0) == 0 {
                    writes.push(fw);
                }
            }
            hold_credentials(&mut holds, &held_paths);
            let req = ExecReq {
                argv: spec.argv.clone(),
                env: env.into_iter().collect(),
                dir,
                uid: 1000,
                gid: 1000,
                files: writes,
                memory_limit_bytes: self.cfg.memory_mb << 20,
                pids_limit: self.cfg.pids_limit,
                cgroup_name: spec.name.clone(),
                tty,
                rows: if tty { 24 } else { 0 },
                cols: if tty { 80 } else { 0 },
            };
            or_cancelled(ctx, async {
                client.start_exec(&req).await.map_err(guest_err)
            })
            .await
        } else {
            let req = ExecReq {
                argv: spec.argv.clone(),
                env: env.into_iter().collect(),
                dir,
                uid: 1000,
                gid: 1000,
                files: writes,
                memory_limit_bytes: self.cfg.memory_mb << 20,
                pids_limit: self.cfg.pids_limit,
                cgroup_name: spec.name.clone(),
                tty,
                rows: if tty { 24 } else { 0 },
                cols: if tty { 80 } else { 0 },
            };
            or_cancelled(ctx, async {
                client.start_exec(&req).await.map_err(guest_err)
            })
            .await
        };
        let mut rp = match started {
            Ok(rp) => rp,
            Err(e) => {
                // The files may have been written before the exec failed.
                self.release_credentials(&rvm, &held_paths, &sweep_paths)
                    .await;
                if git_proxy_set && let Some(eg) = &eg {
                    eg.set_git_handler(self.cfg.git_handler.clone());
                }
                if pg_proxy_set && let Some(eg) = &eg {
                    eg.set_playground_handler(None);
                }
                return Err(e);
            }
        };
        guard.disarm();

        let mut registered_auth: Vec<(AuthHarness, String, String)> = Vec::new();
        for (harness, scope, auth) in [
            (AuthHarness::Claude, &claude_scope, &claude_auth),
            (AuthHarness::Codex, &codex_scope, &codex_auth),
            (AuthHarness::Antigravity, &agy_scope, &agy_auth),
        ] {
            if !auth.is_empty() && !scope.is_empty() {
                self.st
                    .auth_sync
                    .register_active_vm(scope, harness, &rvm.run_id, rvm.clone(), vm.clone())
                    .await;
                registered_auth.push((harness, scope.clone(), auth.clone()));
            }
        }
        let sync_cancel = CancellationToken::new();
        let needs_sync_loop = registered_auth.iter().any(|(h, _, _)| {
            let hooks = self.auth_hooks(*h);
            hooks.save.is_some() || hooks.refresh.is_some()
        });
        let sync_task = if needs_sync_loop {
            let b = self.clone();
            let vm_sync = vm.clone();
            let run_id_sync = rvm.run_id.clone();
            let items = registered_auth.clone();
            let cancel = sync_cancel.clone();
            let interval = self.auth_sync_interval();
            Some(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = cancel.cancelled() => break,
                        () = tokio::time::sleep(interval) => {}
                    }
                    if cancel.is_cancelled() {
                        break;
                    }
                    let client = vm_sync.client();
                    for (harness, scope, baseline) in &items {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let hooks = b.auth_hooks(*harness);
                        let _ =
                            b.st.auth_sync
                                .maybe_proactive_refresh(scope, *harness, &hooks)
                                .await;
                        let _ =
                            b.st.auth_sync
                                .sync_from_guest(
                                    scope,
                                    *harness,
                                    &client,
                                    baseline,
                                    Some(&run_id_sync),
                                    &hooks,
                                )
                                .await;
                    }
                }
            }))
        } else {
            None
        };

        let stdout = rp.take_stdout();
        let stderr = rp.take_stderr();
        let stdin = rp.stdin();
        Ok(Box::new(MicroVmProc {
            b: self.clone(),
            rvm,
            vm,
            eg,
            rp: Arc::new(rp),
            stdout: StdMutex::new(stdout),
            stderr: StdMutex::new(stderr),
            stdin: StdMutex::new(Some(stdin)),
            claude_auth,
            claude_scope,
            codex_auth,
            codex_scope,
            agy_auth,
            agy_scope,
            registered_auth,
            unregistered: AtomicBool::new(false),
            sync_cancel,
            sync_task: StdMutex::new(sync_task),
            held_paths,
            sweep_paths,
            nix_manifest: StdMutex::new(None),
            git_proxy_set,
            pg_proxy_set,
        }))
    }

    /// Drops a finished process's holds on `held` and unlinks the `sweep`
    /// paths no running process in `rvm` still holds.
    pub(crate) async fn release_credentials(
        &self,
        rvm: &Arc<RunVm>,
        held: &[String],
        sweep: &[String],
    ) {
        let mut holds = rvm.creds.lock().await;
        let mut unlink = release_holds(&mut holds, held, sweep);
        let vm = rvm.st.lock().await.vm.clone();
        let Some(vm) = vm else { return };
        if unlink.is_empty() {
            return;
        }
        // A fresh budget: the caller's may be spent on refresh saves or the lock.
        let client = vm.client();
        let budget = Duration::from_secs(5);
        let work = async {
            if let Some(i) = unlink.iter().position(|p| p == AGY_HOME) {
                match client.walk_dir(AGY_HOME, 2).await {
                    Err(e) => {
                        tracing::warn!(run = %rvm.run_id, err = %e, "microvm: list agy home; removing all of it");
                    }
                    Ok(entries) => {
                        let mut v: Vec<String> = unlink[..i].to_vec();
                        v.extend(agy_sweep_paths(&entries));
                        v.extend_from_slice(&unlink[i + 1..]);
                        unlink = v;
                    }
                }
            }
            if let Err(e) = client.unlink_paths(unlink, true).await {
                tracing::warn!(run = %rvm.run_id, err = %e, "microvm: remove credentials");
            }
        };
        let _ = tokio::time::timeout(budget, work).await;
    }

    pub async fn read_outbox(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
    ) -> io::Result<(Vec<OutboxFile>, Vec<String>)> {
        read_outbox_exec(ctx, self, run_id).await
    }

    pub async fn read_outbox_with_limits(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        limits: OutboxLimits,
    ) -> io::Result<(Vec<OutboxFile>, Vec<String>)> {
        read_outbox_exec_with_limits(ctx, self, run_id, limits).await
    }

    pub async fn remove_outbox(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        names: &[String],
    ) -> io::Result<()> {
        remove_outbox_exec(ctx, self, run_id, names).await
    }

    /// Stops every VM this backend holds.
    pub async fn cleanup(&self, ctx: &CancellationToken) -> io::Result<()> {
        let ids: Vec<String> = lock(&self.st.runs).vms.keys().cloned().collect();
        for id in ids {
            self.stop_run_vm(ctx, &id).await;
        }
        self.cleanup_playgrounds(ctx).await;
        self.cleanup_custom_apps(ctx).await;
        self.stop_spares().await;
        if let Some(m) = &self.cfg.macos {
            m.stop_all().await;
        }
        Ok(())
    }

    /// Reads back and saves the plan logins of every VM still running a
    /// harness, before a shutdown stops them (and with them any rotation the
    /// periodic sync hasn't seen yet).
    pub async fn collect_active_logins(&self) {
        self.st
            .auth_sync
            .sync_all_active(|harness| self.auth_hooks(harness))
            .await;
    }

    /// Stops warming spares for good, then cleans up.
    pub async fn close(&self) -> io::Result<()> {
        self.close_spares().await;
        if let Some(m) = &self.cfg.macos {
            m.close().await;
        }
        let desktop_mgr = lock(&self.st.desktop_manager).take();
        if let Some(mgr) = desktop_mgr {
            mgr.stop_all().await;
        }
        self.cleanup(&CancellationToken::new()).await
    }

    pub(crate) fn nix_conf_file_write(&self) -> Option<FileWrite> {
        if self.cfg.cache_store.is_none() && self.cfg.extra_ca_certs.is_empty() {
            return None;
        }
        let mut buf = String::from(
            "build-users-group = nixbld\nexperimental-features = nix-command flakes\nsandbox = false\nauto-optimise-store = true\n",
        );
        if let Some(cs) = &self.cfg.cache_store {
            buf.push_str(&format!(
                "extra-substituters = http://{INTERNAL_CACHE_HOST}/nix\nextra-trusted-public-keys = {}\n",
                cs.nix_public_key()
            ));
        }
        if !self.cfg.extra_ca_certs.is_empty() {
            buf.push_str(&format!("ssl-cert-file = {GUEST_CA_BUNDLE_PATH}\n"));
        }
        Some(FileWrite {
            path: "/etc/nix/nix.conf".to_string(),
            data: buf.into_bytes(),
            mode: 0o644,
            uid: 0,
            gid: 0,
        })
    }

    /// Updates the pinned nixpkgs commit written to `/etc/nix/registry.json`
    /// for newly started turns and VMs.
    pub fn set_nixpkgs_rev(&self, rev: &str) {
        *self.st.nix_rev.write().unwrap_or_else(|e| e.into_inner()) = rev.trim().to_string();
    }

    pub(crate) fn nixpkgs_rev(&self) -> String {
        self.st
            .nix_rev
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .trim()
            .to_string()
    }

    pub(crate) fn nix_registry_file_write(&self) -> Option<FileWrite> {
        let rev = self.nixpkgs_rev();
        if rev.is_empty() {
            return None;
        }
        let data = nix_registry_json(&rev).ok()?;
        Some(FileWrite {
            path: "/etc/nix/registry.json".to_string(),
            data,
            mode: 0o644,
            uid: 0,
            gid: 0,
        })
    }

    pub(crate) fn cargo_config_file_write(&self) -> Option<FileWrite> {
        let _ = self.cache_handler()?;
        let body = format!(
            "[source.crates-io]\nreplace-with = \"vesper\"\n\n[source.vesper]\nregistry = \"sparse+http://{INTERNAL_CACHE_HOST}/crates/index/\"\n"
        );
        Some(FileWrite {
            path: format!("{HOME_PATH}/.cargo/config.toml"),
            data: body.into_bytes(),
            mode: 0o644,
            uid: 1000,
            gid: 1000,
        })
    }

    pub(crate) fn apply_cache_env(&self, env: &mut HashMap<String, String>) {
        if self.cache_handler().is_some() {
            env.insert(
                "GOPROXY".to_string(),
                format!("http://{INTERNAL_CACHE_HOST}/goproxy,direct"),
            );
            env.insert(
                "npm_config_registry".to_string(),
                format!("http://{INTERNAL_CACHE_HOST}/npm"),
            );
            env.insert(
                "CARGO_REGISTRIES_CRATES_IO_PROTOCOL".to_string(),
                "sparse".to_string(),
            );
        }
    }

    /// The balloon target of a VM nothing is running in.
    pub(crate) fn idle_memory_mb(&self) -> i64 {
        idle_memory_mb(self.cfg.idle_memory_mb, self.cfg.memory_mb)
    }

    // ---- spare VMs ----

    /// Starts booting spares up to `spare_vms` without waiting for them.
    pub fn warm_spares(&self) {
        let mut pool = lock(&self.st.spare);
        if pool.closed || self.cfg.driver.is_none() || self.cfg.state_dir.as_os_str().is_empty() {
            return;
        }
        let cancel = pool
            .cancel
            .get_or_insert_with(CancellationToken::new)
            .clone();
        let mut n = pool.spares.len() + pool.booting;
        while n < self.cfg.spare_vms {
            pool.booting += 1;
            let b = self.clone();
            let c = cancel.clone();
            pool.tasks
                .push(tokio::spawn(async move { b.boot_spare(c).await }));
            n += 1;
        }
    }

    async fn boot_spare(&self, cancel: CancellationToken) {
        let ctx = cancel.child_token();
        let res = tokio::time::timeout(SPARE_BOOT_TIMEOUT, self.new_spare(&ctx))
            .await
            .unwrap_or_else(|_| {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "context deadline exceeded",
                ))
            });

        let (closed, discard) = {
            let mut pool = lock(&self.st.spare);
            pool.booting -= 1;
            let closed = pool.closed;
            match res {
                Ok(sp) if !closed => {
                    pool.spares.push(sp);
                    (closed, None)
                }
                Ok(sp) => (closed, Some(sp)),
                Err(e) => {
                    // Not retried here: the next new run tries again (ensure_workspace).
                    if !closed {
                        tracing::warn!(err = %e, "boot spare VM");
                    }
                    (closed, None)
                }
            }
        };
        let _ = closed;
        if let Some(sp) = discard {
            discard_spare(sp).await;
        }
    }

    async fn new_spare(&self, ctx: &CancellationToken) -> io::Result<SpareVm> {
        let dir = spares_dir(&self.cfg.state_dir).join(uuid::Uuid::new_v4().to_string());
        if let Err(e) = self.create_disks(ctx, &dir).await {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        let (vm, eg, cache) = match self.boot_vm(ctx, &dir, None).await {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let _ =
            tokio::time::timeout(Duration::from_secs(2), vm.client().sync_and_drop_caches()).await;
        let _ = vm
            .set_memory_target(u64::try_from(self.idle_memory_mb()).unwrap_or(0) << 20)
            .await;
        let mut paused_at = None;
        if vm.can_pause() {
            if !self.cfg.pause_settle_delay.is_zero() {
                tokio::select! {
                    () = ctx.cancelled() => {
                        let _ = vm.stop().await;
                        drop(eg);
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(cancelled());
                    }
                    () = tokio::time::sleep(self.cfg.pause_settle_delay) => {}
                }
            }
            match or_cancelled(ctx, vm.pause()).await {
                Err(e) => tracing::warn!(err = %e, "pause spare VM"),
                Ok(()) => paused_at = Some(PausedAt::now()),
            }
        }
        Ok(SpareVm {
            dir,
            vm,
            egress: Some(eg),
            cache,
            paused_at,
        })
    }

    /// Makes a ready spare `run_id`'s VM, its disks moved into `dir` (which
    /// must not exist yet), and reports whether there was one. Without one the
    /// run boots its own VM on first use.
    async fn claim_spare(&self, run_id: &str, dir: &Path) -> bool {
        let current = self
            .cfg
            .cache_store
            .as_ref()
            .map(|c| cache_drives(c))
            .unwrap_or_default();
        let (taken, stale) = take_spare(&mut lock(&self.st.spare).spares, &current);
        for sp in stale {
            tokio::spawn(discard_spare(sp));
        }
        let Some(mut sp) = taken else { return false };
        if let Some(parent) = dir.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            tracing::warn!(run = run_id, err = %e, "claim spare VM");
            discard_spare(sp).await;
            return false;
        }
        // The VM keeps its open disk files across the rename.
        if let Err(e) = std::fs::rename(&sp.dir, dir) {
            tracing::warn!(run = run_id, err = %e, "claim spare VM");
            discard_spare(sp).await;
            return false;
        }
        sp.dir = dir.to_path_buf();

        let rvm = self.run_vm(run_id);
        let mut st = rvm.st.lock().await;
        if st.vm.is_some() {
            // A new run can't have a VM yet; keep the disks, not a second VM.
            sp.dir = PathBuf::new();
            drop(st);
            discard_spare(sp).await;
            return true;
        }
        st.vm = Some(sp.vm);
        st.egress = sp.egress;
        st.paused_at = sp.paused_at;
        st.vm_gen += 1;
        // Idle until the run's first process, like a VM after a turn.
        let generation = st.vm_gen;
        self.arm_idle_timer(&rvm, &mut st, generation);
        true
    }

    /// Stops the ready spares and, with no boot in flight, removes spare disks
    /// a previous runner left behind. Boots in flight still join the pool:
    /// `cleanup` also runs when a runner starts.
    async fn stop_spares(&self) {
        let (list, booting) = {
            let mut pool = lock(&self.st.spare);
            (std::mem::take(&mut pool.spares), pool.booting)
        };
        for sp in list {
            discard_spare(sp).await;
        }
        if booting == 0
            && !self.cfg.state_dir.as_os_str().is_empty()
            && let Err(e) = std::fs::remove_dir_all(spares_dir(&self.cfg.state_dir))
            && e.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(err = %e, "remove spare VM disks");
        }
    }

    /// Stops warming spares for good, abandoning boots in flight.
    async fn close_spares(&self) {
        let (cancel, tasks) = {
            let mut pool = lock(&self.st.spare);
            pool.closed = true;
            (pool.cancel.clone(), std::mem::take(&mut pool.tasks))
        };
        if let Some(c) = cancel {
            c.cancel();
        }
        for t in tasks {
            let _ = t.await;
        }
        self.stop_spares().await;
    }

    pub(crate) fn spare_count(&self) -> usize {
        lock(&self.st.spare).spares.len()
    }
}

/// Releases a run's VM turn when a start fails before a process owns it.
struct ReleaseOnDrop {
    b: MicroVm,
    rvm: Arc<RunVm>,
    armed: bool,
}

impl ReleaseOnDrop {
    fn new(b: MicroVm, rvm: Arc<RunVm>) -> Self {
        ReleaseOnDrop {
            b,
            rvm,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if self.armed {
            let (b, rvm) = (self.b.clone(), self.rvm.clone());
            tokio::spawn(async move { b.release_vm(&rvm).await });
        }
    }
}

/// The cache store's current read-only drives as VM drive specs.
pub(crate) fn cache_drives(cs: &CacheStore) -> Vec<DriveSpec> {
    cs.latest_erofs_drives()
        .into_iter()
        .map(|d| DriveSpec {
            path: PathBuf::from(d.path),
            read_only: d.read_only,
        })
        .collect()
}

fn has_ext4_magic(path: &Path) -> bool {
    use std::os::unix::fs::FileExt;
    let Ok(f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 2];
    f.read_exact_at(&mut buf, 1024 + 0x38).is_ok() && buf == [0x53, 0xEF]
}

fn find_mke2fs() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for tool in ["mkfs.ext4", "mke2fs"] {
        for d in std::env::split_paths(&path) {
            let p = d.join(tool);
            if is_executable(&p) {
                return Some(p);
            }
        }
    }
    let home = std::env::var_os("HOME")?;
    let p = PathBuf::from(home).join("Library/Android/sdk/platform-tools/mke2fs");
    p.exists().then_some(p)
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// A client for [`proxy_request`]. It never
/// follows a redirect (the caller gets the 3xx), and `use_env_proxy` says
/// whether `HTTP_PROXY` and friends apply.
pub(crate) fn proxy_client(use_env_proxy: bool) -> reqwest::Client {
    let b = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    let b = if use_env_proxy { b } else { b.no_proxy() };
    b.build().unwrap_or_default()
}

/// Forwards `req` to `upstream`.
pub(crate) async fn proxy_request(
    client: &reqwest::Client,
    upstream: &url::Url,
    req: axum::extract::Request,
) -> axum::response::Response {
    use axum::body::Body;
    use axum::response::{IntoResponse, Response};
    let (parts, body) = req.into_parts();
    let mut target = upstream.clone();
    let base = target.path().trim_end_matches('/').to_string();
    target.set_path(&format!("{base}{}", parts.uri.path()));
    target.set_query(parts.uri.query());
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return http::StatusCode::BAD_GATEWAY.into_response();
    };
    let mut rb = client.request(parts.method, target).body(bytes);
    for (k, v) in &parts.headers {
        if k != http::header::HOST {
            rb = rb.header(k, v);
        }
    }
    match rb.send().await {
        Ok(resp) => {
            let mut out = Response::builder().status(resp.status());
            for (k, v) in resp.headers() {
                out = out.header(k, v);
            }
            out.body(Body::from_stream(resp.bytes_stream()))
                .unwrap_or_else(|_| http::StatusCode::BAD_GATEWAY.into_response())
        }
        Err(_) => http::StatusCode::BAD_GATEWAY.into_response(),
    }
}

/// A reverse proxy to `upstream`.
fn reverse_proxy(upstream: url::Url) -> Router {
    use axum::extract::Request;
    let client = proxy_client(true);
    let upstream = Arc::new(upstream);
    Router::new().fallback(move |req: Request| {
        let (client, upstream) = (client.clone(), upstream.clone());
        async move { proxy_request(&client, &upstream, req).await }
    })
}

/// A process in a run's microVM.
struct MicroVmProc {
    b: MicroVm,
    rvm: Arc<RunVm>,
    vm: Arc<dyn Vm>,
    eg: Option<Arc<Egress>>,
    rp: Arc<vesper_guest_proto::RemoteProcess<Box<dyn ByteStream>>>,
    stdout: StdMutex<Option<DuplexStream>>,
    stderr: StdMutex<Option<DuplexStream>>,
    stdin: StdMutex<Option<vesper_guest_proto::RemoteStdin<Box<dyn ByteStream>>>>,
    claude_auth: String,
    claude_scope: String,
    codex_auth: String,
    codex_scope: String,
    agy_auth: String,
    agy_scope: String,
    registered_auth: Vec<(AuthHarness, String, String)>,
    unregistered: AtomicBool,
    sync_cancel: CancellationToken,
    sync_task: StdMutex<Option<JoinHandle<()>>>,
    held_paths: Vec<String>,
    sweep_paths: Vec<String>,
    nix_manifest: StdMutex<Option<Vec<u8>>>,
    git_proxy_set: bool,
    pg_proxy_set: bool,
}

impl Drop for MicroVmProc {
    fn drop(&mut self) {
        self.sync_cancel.cancel();
        if let Some(t) = lock(&self.sync_task).take() {
            t.abort();
        }
        if !self.unregistered.swap(true, Ordering::SeqCst) && !self.registered_auth.is_empty() {
            let b = self.b.clone();
            let run_id = self.rvm.run_id.clone();
            let items: Vec<(AuthHarness, String)> = self
                .registered_auth
                .iter()
                .map(|(h, s, _)| (*h, s.clone()))
                .collect();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    for (h, scope) in items {
                        b.st.auth_sync
                            .unregister_active_vm(&scope, h, &run_id)
                            .await;
                    }
                });
            }
        }
    }
}

/// An `AsyncWrite` that forwards to a guest process's stdin, closing it when
/// shut down or dropped.
pub(crate) fn stdin_writer(
    stdin: vesper_guest_proto::RemoteStdin<Box<dyn ByteStream>>,
) -> ProcessWriter {
    stdin_writer_closable(stdin, CancellationToken::new())
}

/// As [`stdin_writer`], and cancelling `close` also closes the guest's stdin.
pub(crate) fn stdin_writer_closable(
    stdin: vesper_guest_proto::RemoteStdin<Box<dyn ByteStream>>,
    close: CancellationToken,
) -> ProcessWriter {
    Box::new(stdin_pipe_closable(stdin, close))
}

/// The pipe behind [`stdin_writer_closable`], unboxed.
pub(crate) fn stdin_pipe_closable(
    mut stdin: vesper_guest_proto::RemoteStdin<Box<dyn ByteStream>>,
    close: CancellationToken,
) -> DuplexStream {
    let (w, mut r) = tokio::io::duplex(64 << 10);
    tokio::spawn(async move {
        let mut buf = vec![0u8; 32 << 10];
        loop {
            let n = tokio::select! {
                () = close.cancelled() => break,
                n = r.read(&mut buf) => n,
            };
            match n {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if stdin.write_all(&buf[..n]).await.is_err() {
                        return;
                    }
                }
            }
        }
        let _ = stdin.close().await;
    });
    w
}

impl Process for MicroVmProc {
    fn resize_pty(&self, cols: u16, rows: u16) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move { self.rp.resize(rows, cols).await.map_err(guest_err) })
    }
    fn take_stdin(&self) -> Option<ProcessWriter> {
        lock(&self.stdin).take().map(stdin_writer)
    }

    fn take_stdout(&self) -> Option<ProcessReader> {
        lock(&self.stdout)
            .take()
            .map(|s| Box::new(s) as ProcessReader)
    }

    fn take_stderr(&self) -> Option<ProcessReader> {
        lock(&self.stderr)
            .take()
            .map(|s| Box::new(s) as ProcessReader)
    }

    fn interrupt(&self) -> io::Result<()> {
        let rp = self.rp.clone();
        tokio::spawn(async move {
            if let Err(e) = rp.signal(2).await {
                tracing::warn!(err = %e, "microvm: interrupt process");
            }
        });
        Ok(())
    }

    fn kill(&self) -> io::Result<()> {
        let rp = self.rp.clone();
        tokio::spawn(async move {
            if let Err(e) = rp.kill(vesper_guest_proto::KILL_GRACE).await {
                tracing::warn!(err = %e, "microvm: kill process");
            }
        });
        Ok(())
    }

    fn nix_manifest(&self) -> Option<Vec<u8>> {
        lock(&self.nix_manifest).clone()
    }

    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async move {
            let res = self.wait_inner().await;
            // The process's side effects on the VM end with it.
            if self.git_proxy_set
                && let Some(eg) = &self.eg
            {
                eg.set_git_handler(self.b.cfg.git_handler.clone());
            }
            if self.pg_proxy_set
                && let Some(eg) = &self.eg
            {
                eg.set_playground_handler(None);
            }
            if let Some(host_dir) = self.b.host_workspace_path(&self.rvm.run_id) {
                let _ = tokio::task::spawn_blocking(move || ensure_safe_host_git_config(&host_dir))
                    .await;
            }
            self.b.release_vm(&self.rvm).await;
            res
        })
    }
}

impl MicroVmProc {
    async fn unregister_auth(&self) {
        if self.unregistered.swap(true, Ordering::SeqCst) {
            return;
        }
        for (h, scope, _) in &self.registered_auth {
            self.b
                .st
                .auth_sync
                .unregister_active_vm(scope, *h, &self.rvm.run_id)
                .await;
        }
    }

    async fn wait_inner(&self) -> io::Result<i32> {
        let exit = self.rp.wait().await;
        self.sync_cancel.cancel();
        let sync_task = lock(&self.sync_task).take();
        if let Some(t) = sync_task {
            let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
        }
        let client = self.vm.client();
        let budget = Duration::from_secs(5);
        let _ = tokio::time::timeout(budget, async {
            if let Ok(b) = client
                .read_file(
                    &path_join(HOME_PATH, ".nix-profile/manifest.json"),
                    MAX_NIX_MANIFEST_BYTES,
                )
                .await
            {
                *lock(&self.nix_manifest) = Some(b);
            }
            // Read refreshed credentials back for Claude, Codex, AND
            // Antigravity before `release_credentials` unlinks them (including
            // `agy_sweep_paths`), and fan out updates to any other active VMs.
            for (harness, scope, baseline) in [
                (AuthHarness::Claude, &self.claude_scope, &self.claude_auth),
                (AuthHarness::Codex, &self.codex_scope, &self.codex_auth),
                (AuthHarness::Antigravity, &self.agy_scope, &self.agy_auth),
            ] {
                if !baseline.is_empty() {
                    let hooks = self.b.auth_hooks(harness);
                    let _ = self
                        .b
                        .st
                        .auth_sync
                        .sync_from_guest(
                            scope,
                            harness,
                            &client,
                            baseline,
                            Some(&self.rvm.run_id),
                            &hooks,
                        )
                        .await;
                }
            }
        })
        .await;

        self.unregister_auth().await;

        // Unlink credentials from /home/node even on error/kill, unless
        // another running process in this VM still holds them.
        self.b
            .release_credentials(&self.rvm, &self.held_paths, &self.sweep_paths)
            .await;

        let ex = exit.map_err(guest_err)?;
        let code = i32::try_from(ex.code).unwrap_or(-1);
        if ex.oom_killed {
            let code = if ex.code <= 0 { 137 } else { code };
            let limit = self.b.mem_mb();
            return Err(io::Error::other(format!(
                "out of memory: killed at the {} memory limit (exit {code})",
                format_mem_limit(limit)
            )));
        }
        if !ex.error.is_empty() && ex.code == 0 {
            return Err(io::Error::other(ex.error));
        }
        Ok(code)
    }
}

impl Backend for MicroVm {
    fn name(&self) -> &'static str {
        "microvm"
    }

    fn isolates(&self) -> bool {
        true
    }

    fn workspace_dir(&self, _run_id: &str) -> String {
        WORKSPACE_PATH.to_string()
    }

    fn ensure_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::ensure_workspace(self, ctx, run_id))
    }

    fn has_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(MicroVm::has_workspace(self, run_id))
    }

    fn remove_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::remove_workspace(self, ctx, run_id))
    }

    fn start<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        spec: ExecSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn Process>>> {
        Box::pin(self.start_process(ctx, run_id, spec))
    }

    fn read_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        Box::pin(MicroVm::read_outbox(self, ctx, run_id))
    }

    fn read_outbox_with_limits<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        limits: OutboxLimits,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        Box::pin(MicroVm::read_outbox_with_limits(self, ctx, run_id, limits))
    }

    fn remove_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::remove_outbox(self, ctx, run_id, names))
    }

    fn read_video_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        req: &'a VideoFilesRequest,
    ) -> BoxFuture<'a, io::Result<Vec<VideoFile>>> {
        Box::pin(read_video_files_exec(ctx, self, run_id, req))
    }

    fn open_workspace_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        rel: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, io::Result<(ProcessReader, u64)>> {
        Box::pin(open_workspace_file_exec(ctx, self, run_id, rel, limit))
    }

    fn cleanup<'a>(&'a self, ctx: &'a CancellationToken) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::cleanup(self, ctx))
    }
}

impl HostFolders for MicroVm {
    fn host_workspaces_dir(&self) -> String {
        self.cfg.host_workspaces.clone()
    }

    fn ensure_host_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<String>> {
        Box::pin(async move {
            ensure_host_workspace(&self.cfg.host_workspaces, &self.cfg.state_dir, run_id)
        })
    }
}

impl SpareWarmer for MicroVm {
    fn warm_spares(&self) {
        MicroVm::warm_spares(self);
    }
}

impl MicroVm {
    fn is_run_active_sync(&self, run_id: &str) -> bool {
        let Some(rvm) = lock(&self.st.runs).vms.get(run_id).cloned() else {
            return false;
        };
        match rvm.st.try_lock() {
            Ok(st) => st.active_turns > 0 || st.vm.is_some(),
            // Contended lock means a turn or lifecycle op is currently active.
            Err(_) => true,
        }
    }

    fn remove_legacy_macos_golden_dirs(&self) -> io::Result<(u64, usize)> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if !self.cfg.state_dir.as_os_str().is_empty() {
            candidates.push(self.cfg.state_dir.join("macos-golden"));
        }
        if let Some(vm_dir) = self
            .cfg
            .rootfs_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            let golden = vm_dir.join("macos-golden");
            if !candidates.contains(&golden) {
                candidates.push(golden);
            }
        }
        let mut freed = 0u64;
        let mut removed = 0usize;
        for dir in candidates {
            let Ok(meta) = std::fs::symlink_metadata(&dir) else {
                continue;
            };
            if !meta.file_type().is_dir() {
                continue;
            }
            let bytes = super::disk::allocated_bytes(&dir).unwrap_or(0);
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {
                    freed = freed.saturating_add(bytes);
                    removed += 1;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok((freed, removed))
    }
}

impl super::storage::RunnerStorageBackend for MicroVm {
    fn list_run_dirs(&self) -> io::Result<Vec<super::storage::RunDirEntry>> {
        super::storage::scan_run_dirs(&self.cfg.state_dir, |id| self.is_run_active_sync(id))
    }

    fn remove_orphan_run_dir(&self, name: &str) -> io::Result<u64> {
        if self.is_run_active_sync(name) {
            return Ok(0);
        }
        let dir = run_dir(&self.cfg.state_dir, name)?;
        let freed = super::disk::allocated_bytes(&dir).unwrap_or(0);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(freed),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn remove_legacy_macos_dir(&self, run_id: &str) -> io::Result<u64> {
        if self.is_run_active_sync(run_id) {
            return Ok(0);
        }
        let dir = run_dir(&self.cfg.state_dir, run_id)?.join("macos");
        let freed = super::disk::allocated_bytes(&dir).unwrap_or(0);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(freed),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn list_mac_sandbox_run_dirs(&self) -> io::Result<Vec<super::storage::MacSandboxRunDirEntry>> {
        super::storage::scan_mac_sandbox_run_dirs(&self.cfg.state_dir, |id| {
            self.is_run_active_sync(id)
        })
    }

    fn remove_mac_sandbox_run_dir(&self, name: &str) -> io::Result<u64> {
        if self.is_run_active_sync(name) {
            return Ok(0);
        }
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid mac-sandbox run directory name",
            ));
        }
        let dir = self
            .cfg
            .state_dir
            .join("mac-sandbox")
            .join("runs")
            .join(name);
        let freed = super::disk::allocated_bytes(&dir).unwrap_or(0);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(freed),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn reap_stale_spares(&self, grace: Duration) -> io::Result<(u64, usize)> {
        let dir = spares_dir(&self.cfg.state_dir);
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
            Err(e) => return Err(e),
        };
        let owned: std::collections::HashSet<PathBuf> = {
            let pool = lock(&self.st.spare);
            if pool.booting > 0 {
                // Skip reaping while a spare is mid-boot to avoid racing on its
                // newly created directory.
                return Ok((0, 0));
            }
            pool.spares.iter().map(|s| s.dir.clone()).collect()
        };
        let now = std::time::SystemTime::now();
        let mut freed = 0u64;
        let mut removed = 0usize;
        for entry in rd.flatten() {
            let path = entry.path();
            if owned.contains(&path) {
                continue;
            }
            let modified = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
            if age < grace {
                continue;
            }
            let bytes = super::disk::allocated_bytes(&path).unwrap_or(0);
            if std::fs::remove_dir_all(&path).is_ok() {
                freed = freed.saturating_add(bytes);
                removed += 1;
            }
        }
        Ok((freed, removed))
    }

    fn reap_stale_desktop_artifacts(&self, grace: Duration) -> io::Result<(u64, usize)> {
        super::vm_runtime::reap_desktop_temp_artifacts(&self.cfg.state_dir, grace)
    }

    fn list_desktop_playground_dirs(
        &self,
    ) -> io::Result<Vec<super::storage::DesktopPlaygroundDirEntry>> {
        super::storage::scan_desktop_playground_dirs(&self.cfg.state_dir, |_| false)
    }

    fn remove_desktop_playground_dir(&self, name: &str) -> io::Result<u64> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid desktop playground dir name",
            ));
        }
        let path = self.cfg.state_dir.join("desktop-playgrounds").join(name);
        if !path.exists() {
            return Ok(0);
        }
        let bytes = super::disk::allocated_bytes(&path).unwrap_or(0);
        std::fs::remove_dir_all(&path)?;
        Ok(bytes)
    }

    fn storage_breakdown(&self, runs_budget_bytes: u64) -> super::storage::RunnerStorageReport {
        let cache_dir = self.cfg.cache_store.as_ref().map(|c| c.dir().to_path_buf());
        let vm_dir = self.cfg.rootfs_path.parent().map(Path::to_path_buf);
        let blob_dir = std::env::var("BLOB_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        super::storage::inspect_state_dir_storage_with_blobs(
            &self.cfg.state_dir,
            cache_dir.as_deref(),
            vm_dir.as_deref(),
            blob_dir.as_deref(),
            runs_budget_bytes,
        )
    }

    fn prune_storage(&self, target: &str) -> io::Result<super::storage::StoragePruneResult> {
        let mut freed_bytes = 0u64;
        let mut removed_items = 0usize;
        match target {
            "legacy_macos" => {
                for entry in self.list_run_dirs()? {
                    if !entry.active && entry.has_legacy_macos_dir {
                        let f = self.remove_legacy_macos_dir(&entry.name)?;
                        freed_bytes = freed_bytes.saturating_add(f);
                        removed_items += 1;
                    }
                }
                let (gf, gr) = self.remove_legacy_macos_golden_dirs()?;
                freed_bytes = freed_bytes.saturating_add(gf);
                removed_items += gr;
            }
            "mac_sandbox" => {
                for entry in self.list_mac_sandbox_run_dirs()? {
                    if !entry.active {
                        let f = self.remove_mac_sandbox_run_dir(&entry.name)?;
                        freed_bytes = freed_bytes.saturating_add(f);
                        removed_items += 1;
                    }
                }
            }
            "desktop_overlays" => {
                for entry in self.list_desktop_playground_dirs()? {
                    if !entry.active {
                        let f = self.remove_desktop_playground_dir(&entry.name)?;
                        freed_bytes = freed_bytes.saturating_add(f);
                        removed_items += 1;
                    }
                }
            }
            "idle_vm_disks" | "orphans" | "all" => {
                for entry in self.list_run_dirs()? {
                    if !entry.active && entry.has_legacy_macos_dir {
                        let f = self.remove_legacy_macos_dir(&entry.name)?;
                        freed_bytes = freed_bytes.saturating_add(f);
                        removed_items += 1;
                    }
                }
                let (gf, gr) = self.remove_legacy_macos_golden_dirs()?;
                freed_bytes = freed_bytes.saturating_add(gf);
                removed_items += gr;
                for entry in self.list_mac_sandbox_run_dirs()? {
                    if !entry.active {
                        let f = self.remove_mac_sandbox_run_dir(&entry.name)?;
                        freed_bytes = freed_bytes.saturating_add(f);
                        removed_items += 1;
                    }
                }
                for entry in self.list_desktop_playground_dirs()? {
                    if !entry.active {
                        let f = self.remove_desktop_playground_dir(&entry.name)?;
                        freed_bytes = freed_bytes.saturating_add(f);
                        removed_items += 1;
                    }
                }
                if let Ok((sf, sr)) = self.reap_stale_spares(Duration::ZERO) {
                    freed_bytes = freed_bytes.saturating_add(sf);
                    removed_items += sr;
                }
                if let Ok((df, dr)) = self.reap_stale_desktop_artifacts(Duration::ZERO) {
                    freed_bytes = freed_bytes.saturating_add(df);
                    removed_items += dr;
                }
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown storage prune target {other:?}"),
                ));
            }
        }
        Ok(super::storage::StoragePruneResult {
            target: target.to_string(),
            freed_bytes,
            removed_items,
        })
    }
}

#[cfg(test)]
#[path = "microvm_backend_tests.rs"]
pub(crate) mod tests;
