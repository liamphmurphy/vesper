//! macOS guest VMs for `mac`: a run's Linux VM builds and tests in a macOS
//! guest that boots on the run's first `mac` call.
//!
//! Ported from `server/internal/runner/microvm_macos.go`, over
//! [`crate::microvm::Driver`] so it runs against any driver (the tests use
//! the in-memory one). The macOS guest gets no network, no harness and no
//! credentials: it only receives the run's files and the commands `mac` runs,
//! and every command but the one that readies a fresh guest runs as the build
//! user.
//!
//! Differences from Go, all forced by futures being droppable: a call's
//! guest-side work after a dropped request is closed by a [`Lease`] guard
//! rather than a `defer`; a boot runs in its own task so a call cut short
//! still leaves the VM warm; and a caller whose context ends while its boot
//! runs returns at once rather than after the boot.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use bytes::Bytes;
use futures_util::{Stream, TryStreamExt};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::io::{ReaderStream, StreamReader};
use tokio_util::sync::{CancellationToken, DropGuard};
use vesper_guest_proto::{
    ExecExit, ExecReq, FRAME_EXEC_EXIT, FRAME_STDERR, FRAME_STDOUT, Frame, MAC_AGENT_LOG_PATH,
    MAC_MAX_MANIFEST_BYTES, MAC_PANIC_REPORT_DIRS, MAC_PATH_AGENT_LOG, MAC_PATH_EXEC,
    MAC_PATH_PLAN, MAC_PATH_PULL, MAC_PATH_START, MAC_PATH_UPLOAD, MacExecReq, MacFile,
    MacManifest, MacPlanReq, MacPlanResp, MacPullReq, MacStatus, SyncWriter, clean_mac_path,
    read_mac_manifest, write_json_frame,
};

use super::microvm_backend::{cancelled, guest_err, or_cancelled, path_join, within};
use super::microvm_hostfolders::safe_vm_run_key;
use crate::microvm::{
    DriveSpec, Driver, MACOS_AUX_FILE, MACOS_DISK_FILE, MacOsBoot, MacOsImage, Vm, VmConfig,
};

/// Set to `1` in a run's processes when `mac` can reach a macOS guest, so
/// personas (and their instructions) know it's there.
pub const MACOS_ENV: &str = "VESPER_MACOS";

/// Apple's cap on macOS VMs running at once on one Mac
/// (`VZErrorVirtualMachineLimitExceeded` beyond it).
const MACOS_VM_LIMIT: usize = 2;

const DEFAULT_MAC_GUEST_WORKSPACE: &str = "/opt/vesper/workspace";
const DEFAULT_MAC_USER: &str = "admin";
const DEFAULT_MAC_IDLE_TTL: Duration = Duration::from_secs(10 * 60);
const DEFAULT_MAC_BOOT_TIMEOUT: Duration = Duration::from_secs(3 * 60);
const MAC_GUEST_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

const MAC_SYNCED_FILE: &str = "synced.json";
const MAC_MACHINE_ID_FILE: &str = "machine-id.bin";
const MAC_RM_BATCH: usize = 500;
const MAC_STDERR_KEEP: usize = 8 << 10;

/// Bounds the root command that readies a freshly booted guest. It takes a
/// second or two; a guest that accepts it and never answers would otherwise
/// hold the boot, and every call waiting on it, forever.
const DEFAULT_MAC_PREPARE_TIMEOUT: Duration = Duration::from_secs(60);

/// Bounds stopping a macOS VM. Virtualization.framework's stop can block
/// indefinitely; past this the stop is left to finish in the background so
/// callers and the slot count move on.
const DEFAULT_MAC_STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Bounds the liveness check before a call reuses a VM. A healthy agent
/// answers over vsock in milliseconds.
const MAC_PING_TIMEOUT: Duration = Duration::from_secs(5);

/// How much of the end of the guest agent's log `mac --agent-log` returns.
pub(crate) const MAC_AGENT_LOG_TAIL: i64 = 64 << 10;
/// How much of the agent's log a failed boot's error carries.
const MAC_BOOT_LOG_TAIL: i64 = 8 << 10;
const MAC_AGENT_LOG_TIMEOUT: Duration = Duration::from_secs(10);
/// How much of the start of a panic report to show: the panic string and
/// backtrace come first.
const MAC_PANIC_REPORT_HEAD: i64 = 16 << 10;

const MAC_CLOSED: &str = "mac: macOS guests are shutting down";

/// Configures [`MacOsGuests`].
#[derive(Default)]
pub struct MacOsGuestsConfig {
    pub driver: Option<Arc<dyn Driver>>,
    pub image: Option<MacOsImage>,
    /// The MicroVM backend's; a run's macOS disk lives in
    /// `state_dir/runs/<run>/macos` and goes with the run's workspace.
    pub state_dir: PathBuf,
    /// At most this many (never more than Apple's 2) run at once.
    pub max_vms: usize,
    pub idle_ttl: Duration,
    pub cpus: i64,
    pub memory_mb: i64,
    /// The image's account that commands run as (Tart's images use `admin`).
    pub user: String,
    pub boot_timeout: Duration,
    /// Where the synced files live in the guest.
    pub guest_workspace: String,
    /// Default [`DEFAULT_MAC_PREPARE_TIMEOUT`]; tests shorten it.
    pub prepare_timeout: Duration,
    /// Default [`DEFAULT_MAC_STOP_TIMEOUT`]; tests shorten it.
    pub stop_timeout: Duration,
}

/// Runs the macOS guest VMs that `mac` in a run's Linux VM builds and tests
/// in. Nothing boots until a run's first `mac` call: the VM then stays up for
/// that run's later calls and stops after the idle TTL without one. A call
/// that finds every slot busy waits, and one that finds an idle VM of another
/// run stops it to take its slot. A run's disk outlives its VM, so builds stay
/// incremental until the run's workspace is removed.
pub struct MacOsGuests {
    cfg: MacOsGuestsConfig,
    st: StdMutex<MacState>,
    /// Counts changes to the slots, waking calls waiting for one.
    changed: watch::Sender<u64>,
}

#[derive(Default)]
struct MacState {
    vms: HashMap<String, MacEntry>,
    stopping: usize,
    closed: bool,
}

/// What the lock guards about one run's VM.
struct MacEntry {
    vm: Arc<MacVm>,
    active: usize,
    last_used: Instant,
    idle: Option<JoinHandle<()>>,
}

#[derive(Clone)]
enum BootState {
    Booting,
    Ready,
    Failed(String),
}

struct Booted {
    vm: Arc<dyn Vm>,
    uid: i64,
    gid: i64,
}

/// A run's macOS VM, from the moment its boot starts.
pub(crate) struct MacVm {
    run_id: String,
    dir: PathBuf,
    /// Set once, when the boot succeeds (Go's `vm != nil`).
    booted: OnceLock<Booted>,
    ready: watch::Sender<BootState>,
    /// Orders uploads: each reads and rewrites the synced record.
    sync_lock: tokio::sync::Mutex<()>,
}

/// A call's use of a run's VM, released on drop.
pub(crate) struct Lease {
    g: Arc<MacOsGuests>,
    v: Arc<MacVm>,
}

impl Lease {
    fn booted(&self) -> Option<&Booted> {
        self.v.booted.get()
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.g.release_vm(&self.v);
    }
}

/// Hears about waiting for a slot and booting.
pub(crate) type StatusFn<'a> = &'a (dyn Fn(MacStatus) + Send + Sync);

fn or_default<T: PartialEq + Default>(v: T, d: T) -> T {
    if v == T::default() { d } else { v }
}

fn mac_err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

impl MacOsGuests {
    pub fn new(cfg: MacOsGuestsConfig) -> Arc<Self> {
        Arc::new(MacOsGuests {
            cfg,
            st: StdMutex::default(),
            changed: watch::channel(0).0,
        })
    }

    fn state(&self) -> MutexGuard<'_, MacState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn max_vms(&self) -> usize {
        if self.cfg.max_vms == 0 || self.cfg.max_vms > MACOS_VM_LIMIT {
            MACOS_VM_LIMIT
        } else {
            self.cfg.max_vms
        }
    }

    fn idle_ttl(&self) -> Duration {
        or_default(self.cfg.idle_ttl, DEFAULT_MAC_IDLE_TTL)
    }

    fn guest_workspace(&self) -> &str {
        if self.cfg.guest_workspace.is_empty() {
            DEFAULT_MAC_GUEST_WORKSPACE
        } else {
            &self.cfg.guest_workspace
        }
    }

    fn user(&self) -> &str {
        if self.cfg.user.is_empty() {
            DEFAULT_MAC_USER
        } else {
            &self.cfg.user
        }
    }

    fn run_dir(&self, run_id: &str) -> io::Result<PathBuf> {
        let key = safe_vm_run_key(run_id)?;
        if self.cfg.state_dir.as_os_str().is_empty() {
            return Err(mac_err("mac: StateDir is required"));
        }
        Ok(self.cfg.state_dir.join("runs").join(key).join("macos"))
    }

    /// Removes a run's `runs/<key>/macos` guest disk directory if present.
    pub fn remove_run_dir(&self, run_id: &str) {
        if let Ok(dir) = self.run_dir(run_id) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    fn notify(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    /// How many macOS VMs are booted, booting or stopping.
    pub fn running_vms(&self) -> usize {
        let st = self.state();
        st.vms.len() + st.stopping
    }

    /// The booted VM no call is using that was used longest ago.
    fn lru_idle(st: &MacState) -> Option<Arc<MacVm>> {
        st.vms
            .values()
            .filter(|e| e.vm.booted.get().is_some() && e.active == 0)
            .min_by_key(|e| e.last_used)
            .map(|e| e.vm.clone())
    }

    /// Takes `v` out of the registry, keeping its slot counted until
    /// [`stop_evicted`](Self::stop_evicted) has stopped it.
    fn evict_locked(st: &mut MacState, v: &Arc<MacVm>) {
        if st.vms.get(&v.run_id).is_some_and(|e| Arc::ptr_eq(&e.vm, v))
            && let Some(e) = st.vms.remove(&v.run_id)
            && let Some(idle) = e.idle
        {
            idle.abort();
        }
        st.stopping += 1;
    }

    async fn stop_evicted(&self, v: &Arc<MacVm>) {
        if let Some(b) = v.booted.get() {
            self.stop_vm(&b.vm, &v.run_id).await;
        }
        self.state().stopping -= 1;
        self.notify();
    }

    /// Stops `vm`, giving up after the stop timeout. A stop that's still
    /// blocked then finishes in the background; until it does, the VM may
    /// still count against Apple's limit, so a boot meanwhile can fail with a
    /// limit error rather than hang. `who` names the VM in the logs.
    async fn stop_vm(&self, vm: &Arc<dyn Vm>, who: &str) {
        let timeout = or_default(self.cfg.stop_timeout, DEFAULT_MAC_STOP_TIMEOUT);
        let vm = vm.clone();
        let mut stop = tokio::spawn(async move { vm.stop().await });
        match tokio::time::timeout(timeout, &mut stop).await {
            Ok(Ok(Err(e))) => tracing::warn!(vm = who, err = %e, "mac: stop macOS VM"),
            Ok(_) => {}
            Err(_) => tracing::warn!(
                vm = who,
                after = ?timeout,
                "mac: stopping a macOS VM is taking too long; leaving it to finish in the background"
            ),
        }
    }

    /// Returns `run_id`'s running macOS VM, booting it first when needed,
    /// counted as in use until the lease drops.
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        ctx: &CancellationToken,
        run_id: &str,
        status: StatusFn<'_>,
    ) -> io::Result<Lease> {
        enum Step {
            Closed,
            WaitBoot(Arc<MacVm>),
            Ping(Arc<MacVm>),
            Boot(Arc<MacVm>),
            Evicted(Arc<MacVm>),
            Wait(watch::Receiver<u64>),
        }
        let dir = self.run_dir(run_id)?;
        let mut waited = false;
        loop {
            let step = {
                let mut st = self.state();
                if st.closed {
                    Step::Closed
                } else if let Some(e) = st.vms.get_mut(run_id) {
                    if e.vm.booted.get().is_none() {
                        Step::WaitBoot(e.vm.clone())
                    } else {
                        e.active += 1;
                        if let Some(idle) = e.idle.take() {
                            idle.abort();
                        }
                        Step::Ping(e.vm.clone())
                    }
                } else if st.vms.len() + st.stopping < self.max_vms() {
                    let v = Arc::new(MacVm {
                        run_id: run_id.to_string(),
                        dir: dir.clone(),
                        booted: OnceLock::new(),
                        ready: watch::channel(BootState::Booting).0,
                        sync_lock: tokio::sync::Mutex::new(()),
                    });
                    st.vms.insert(
                        run_id.to_string(),
                        MacEntry {
                            vm: v.clone(),
                            active: 0,
                            last_used: Instant::now(),
                            idle: None,
                        },
                    );
                    Step::Boot(v)
                } else if let Some(victim) = Self::lru_idle(&st) {
                    tracing::info!(idle_run = %victim.run_id, run = run_id, "mac: stopping an idle macOS VM for another run");
                    Self::evict_locked(&mut st, &victim);
                    Step::Evicted(victim)
                } else {
                    Step::Wait(self.changed.subscribe())
                }
            };
            match step {
                Step::Closed => return Err(mac_err(MAC_CLOSED)),
                Step::WaitBoot(v) => {
                    let mut rx = v.ready.subscribe();
                    let state = tokio::select! {
                        biased;
                        () = ctx.cancelled() => return Err(cancelled()),
                        s = rx.wait_for(|s| !matches!(s, BootState::Booting)) => match s {
                            Ok(s) => s.clone(),
                            Err(_) => BootState::Failed(MAC_CLOSED.to_string()),
                        },
                    };
                    if let BootState::Failed(msg) = state {
                        return Err(mac_err(msg));
                    }
                }
                Step::Ping(v) => {
                    let Some(b) = v.booted.get() else { continue };
                    let ping_err = match self.ping(ctx, &b.vm).await {
                        Ok(()) => {
                            return Ok(Lease { g: self.clone(), v });
                        }
                        Err(e) => e,
                    };
                    if ctx.is_cancelled() {
                        self.release_vm(&v);
                        return Err(cancelled());
                    }
                    // The guest went away (shut down, crashed, or its agent
                    // stopped listening) after an earlier call. Replace it
                    // rather than fail every call until the idle timer reaps
                    // it.
                    let console = b.vm.console_output().await;
                    let replace = {
                        let mut st = self.state();
                        let busy = match st.vms.get_mut(run_id) {
                            Some(e) if Arc::ptr_eq(&e.vm, &v) && e.active <= 1 => {
                                e.active -= 1;
                                false
                            }
                            _ => true,
                        };
                        if !busy {
                            tracing::warn!(run = run_id, err = %ping_err, %console, "mac: macOS VM stopped answering; booting a new one");
                            Self::evict_locked(&mut st, &v);
                        }
                        !busy
                    };
                    if !replace {
                        // Another call is still using it (or already replaced
                        // it); don't stop a VM out from under that call.
                        self.release_vm(&v);
                        return Err(mac_err(format!(
                            "mac: this run's macOS VM stopped answering: {ping_err}"
                        )));
                    }
                    self.stop_evicted(&v).await;
                }
                Step::Boot(v) => return self.boot_into(ctx, v, status).await,
                Step::Evicted(victim) => self.stop_evicted(&victim).await,
                Step::Wait(mut rx) => {
                    if !waited {
                        waited = true;
                        status(MacStatus {
                            status: "waiting".into(),
                            message: format!(
                                "all {} macOS VMs are busy with other runs; waiting for one to free up",
                                self.max_vms()
                            ),
                        });
                    }
                    tokio::select! {
                        biased;
                        () = ctx.cancelled() => return Err(cancelled()),
                        _ = rx.changed() => {}
                    }
                }
            }
        }
    }

    /// Boots `v`, which [`acquire`](Self::acquire) put in the registry. The
    /// boot doesn't stop when the caller gives up, so a call cut short (a
    /// persona's Ctrl-C, a tool timeout) still leaves the VM warm for the
    /// next one.
    async fn boot_into(
        self: &Arc<Self>,
        ctx: &CancellationToken,
        v: Arc<MacVm>,
        status: StatusFn<'_>,
    ) -> io::Result<Lease> {
        status(MacStatus {
            status: "booting".into(),
            message: "starting this run's macOS VM".into(),
        });
        let (tx, rx) = oneshot::channel();
        let (g, ctx2) = (self.clone(), ctx.clone());
        tokio::spawn(async move {
            let start = Instant::now();
            let booted = g.boot(&v.dir).await;
            let res = g.finish_boot(&ctx2, &v, booted, start);
            // A caller that stopped waiting drops the lease here.
            let _ = tx.send(res);
        });
        tokio::select! {
            biased;
            () = ctx.cancelled() => Err(cancelled()),
            r = rx => r.unwrap_or_else(|_| Err(mac_err(MAC_CLOSED))),
        }
    }

    fn finish_boot(
        self: &Arc<Self>,
        ctx: &CancellationToken,
        v: &Arc<MacVm>,
        booted: io::Result<Booted>,
        start: Instant,
    ) -> io::Result<Lease> {
        let mut st = self.state();
        let booted = match booted {
            Ok(b) if st.closed => {
                let vm = b.vm;
                tokio::spawn(async move {
                    let _ = vm.stop().await;
                });
                Err(mac_err(MAC_CLOSED))
            }
            other => other,
        };
        let b = match booted {
            Ok(b) => b,
            Err(e) => {
                if st.vms.get(&v.run_id).is_some_and(|e| Arc::ptr_eq(&e.vm, v)) {
                    st.vms.remove(&v.run_id);
                }
                v.ready.send_replace(BootState::Failed(e.to_string()));
                self.notify();
                tracing::warn!(run = %v.run_id, err = %e, "mac: macOS VM boot failed");
                return Err(e);
            }
        };
        tracing::info!(run = %v.run_id, took = ?start.elapsed(), "mac: macOS VM booted");
        let _ = v.booted.set(b);
        v.ready.send_replace(BootState::Ready);
        self.notify();
        let Some(e) = st.vms.get_mut(&v.run_id) else {
            return Err(mac_err(MAC_CLOSED));
        };
        e.last_used = Instant::now();
        if ctx.is_cancelled() {
            self.arm_idle_locked(e);
            return Err(cancelled());
        }
        e.active = 1;
        Ok(Lease {
            g: self.clone(),
            v: v.clone(),
        })
    }

    /// Clones the golden image into `dir` (once per run), starts the VM and
    /// prepares the workspace, returning the build user's uid and gid.
    async fn boot(&self, dir: &Path) -> io::Result<Booted> {
        let (Some(driver), Some(image)) = (&self.cfg.driver, &self.cfg.image) else {
            return Err(mac_err("mac: macOS guests aren't configured"));
        };
        std::fs::create_dir_all(dir)?;
        let disk = dir.join(MACOS_DISK_FILE);
        let aux = dir.join(MACOS_AUX_FILE);
        for (src, dst) in [(&image.disk_path, &disk), (&image.aux_path, &aux)] {
            let (src, dst) = (src.clone(), dst.clone());
            tokio::task::spawn_blocking(move || clone_once(&src, &dst))
                .await
                .map_err(io::Error::other)?
                .map_err(|e| mac_err(format!("mac: copy golden image: {e}")))?;
        }
        let ctx = CancellationToken::new();
        let vm = driver
            .start(VmConfig {
                macos: Some(MacOsBoot {
                    hardware_model: image.hardware_model.clone(),
                    aux_storage_path: aux,
                    machine_id_path: dir.join(MAC_MACHINE_ID_FILE),
                }),
                cpus: if self.cfg.cpus <= 0 {
                    4
                } else {
                    u32::try_from(self.cfg.cpus).unwrap_or(4)
                },
                memory_bytes: u64::try_from(if self.cfg.memory_mb <= 0 {
                    8192
                } else {
                    self.cfg.memory_mb
                })
                .unwrap_or(0)
                    << 20,
                drives: vec![DriveSpec {
                    path: disk,
                    read_only: false,
                }],
                boot_timeout: or_default(self.cfg.boot_timeout, DEFAULT_MAC_BOOT_TIMEOUT),
                ..VmConfig::default()
            })
            .await
            .map_err(|e| mac_err(format!("mac: boot macOS VM: {e}")))?;
        // The log and newest panic report as the freshly booted agent sees
        // them, which still hold what earlier boots of this run's disk wrote:
        // if the first command takes the guest down, this copy is the only one
        // left.
        let log_at_boot = agent_log_tail(&ctx, &vm, MAC_BOOT_LOG_TAIL).await;
        let panic_at_boot = panic_report(&ctx, &vm).await;
        let prepare = or_default(self.cfg.prepare_timeout, DEFAULT_MAC_PREPARE_TIMEOUT);
        match self.prepare_workspace(&ctx, &vm, prepare).await {
            Ok((uid, gid)) => Ok(Booted { vm, uid, gid }),
            Err(e) => {
                // Read the guest's side of the failure before stopping takes
                // it away.
                let e =
                    with_agent_log(&ctx, &vm, &e.to_string(), log_at_boot, &panic_at_boot).await;
                self.stop_vm(&vm, &dir.to_string_lossy()).await;
                Err(e)
            }
        }
    }

    /// Checks that `vm`'s guest agent still answers. A booted VM can stop
    /// answering between calls, and the host isn't told when a guest shuts
    /// itself down or its agent stops listening.
    async fn ping(&self, ctx: &CancellationToken, vm: &Arc<dyn Vm>) -> io::Result<()> {
        let client = vm.client();
        or_cancelled(
            ctx,
            within(MAC_PING_TIMEOUT, async {
                client.ping().await.map(|_| ()).map_err(guest_err)
            }),
        )
        .await
    }

    /// Makes the guest workspace, owned by the build user, and looks that
    /// user's ids up in the guest. It runs as root: the only root command,
    /// with fixed arguments.
    async fn prepare_workspace(
        &self,
        ctx: &CancellationToken,
        vm: &Arc<dyn Vm>,
        timeout: Duration,
    ) -> io::Result<(i64, i64)> {
        let script = r#"set -e; if [ -L "$1" ]; then echo "workspace path is a symlink" >&2; exit 1; fi; mkdir -p "$1"; chown -h "$2" "$1"; id -u "$2"; id -g "$2""#;
        let run = within(
            timeout,
            run_guest(
                ctx,
                vm,
                ExecReq {
                    argv: [
                        "/bin/sh",
                        "-c",
                        script,
                        "sh",
                        self.guest_workspace(),
                        self.user(),
                    ]
                    .map(String::from)
                    .to_vec(),
                    env: [("PATH".to_string(), MAC_GUEST_PATH.to_string())].into(),
                    ..ExecReq::default()
                },
                None::<tokio::io::Empty>,
            ),
        )
        .await
        .map_err(|e| mac_err(format!("mac: prepare workspace: {e}")))?;
        if run.code != 0 {
            return Err(mac_err(format!(
                "mac: prepare workspace for user {:?}: exit {}: {}",
                self.user(),
                run.code,
                run.err_out.trim()
            )));
        }
        let fields: Vec<&str> = run.out.split_whitespace().collect();
        let [uid, gid] = fields[..] else {
            return Err(mac_err(format!("mac: unexpected id output {:?}", run.out)));
        };
        match (uid.parse::<i64>(), gid.parse::<i64>()) {
            (Ok(uid), Ok(gid)) if uid > 0 => Ok((uid, gid)),
            _ => Err(mac_err(format!(
                "mac: user {:?} has no usable uid ({:?})",
                self.user(),
                run.out
            ))),
        }
    }

    /// Ends one call's use of `v`; an idle VM is a slot a waiting call may
    /// take.
    fn release_vm(self: &Arc<Self>, v: &Arc<MacVm>) {
        let mut st = self.state();
        if let Some(e) = st.vms.get_mut(&v.run_id)
            && Arc::ptr_eq(&e.vm, v)
        {
            e.active = e.active.saturating_sub(1);
            e.last_used = Instant::now();
            if e.active == 0 {
                self.arm_idle_locked(e);
            }
        }
        drop(st);
        self.notify();
    }

    /// Stops the VM after the idle TTL unless a call uses it first.
    fn arm_idle_locked(self: &Arc<Self>, e: &mut MacEntry) {
        if let Some(idle) = e.idle.take() {
            idle.abort();
        }
        let (g, v, ttl) = (self.clone(), e.vm.clone(), self.idle_ttl());
        e.idle = Some(tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            {
                let mut st = g.state();
                let Some(e) = st.vms.get_mut(&v.run_id) else {
                    return;
                };
                if !Arc::ptr_eq(&e.vm, &v) || e.active > 0 || v.booted.get().is_none() {
                    return;
                }
                tracing::info!(run = %v.run_id, "mac: stopping idle macOS VM");
                // This is the timer that fired: leave it out of the abort.
                e.idle = None;
                Self::evict_locked(&mut st, &v);
            }
            g.stop_evicted(&v).await;
        }));
    }

    /// Stops `run_id`'s macOS VM, if it has one, waiting out a boot. Calls in
    /// flight fail. The run's disk stays until its workspace is removed.
    pub async fn stop(self: &Arc<Self>, run_id: &str) {
        loop {
            let (v, evict) = {
                let mut st = self.state();
                let Some(v) = st.vms.get(run_id).map(|e| e.vm.clone()) else {
                    return;
                };
                let booted = v.booted.get().is_some();
                if booted {
                    Self::evict_locked(&mut st, &v);
                }
                (v, booted)
            };
            if evict {
                self.stop_evicted(&v).await;
                return;
            }
            let mut rx = v.ready.subscribe();
            let _ = rx.wait_for(|s| !matches!(s, BootState::Booting)).await;
        }
    }

    /// Stops every macOS VM.
    pub async fn stop_all(self: &Arc<Self>) {
        let ids: Vec<String> = self.state().vms.keys().cloned().collect();
        for id in ids {
            self.stop(&id).await;
        }
    }

    /// Stops every macOS VM and refuses new calls.
    pub async fn close(self: &Arc<Self>) {
        self.state().closed = true;
        self.notify();
        self.stop_all().await;
    }

    /// Serves `run_id`'s mac API at `mac.vesper.internal`.
    pub fn handler(self: &Arc<Self>, run_id: &str) -> Router {
        let route = |h: fn(Arc<MacOsGuests>, String, Request) -> HandlerFuture| {
            let (g, run) = (self.clone(), run_id.to_string());
            post(move |req: Request| h(g.clone(), run.clone(), req))
        };
        Router::new()
            .route(
                MAC_PATH_START,
                route(|g, run, req| Box::pin(g.serve_start(run, req))),
            )
            .route(
                MAC_PATH_PLAN,
                route(|g, run, req| Box::pin(g.serve_plan(run, req))),
            )
            .route(
                MAC_PATH_UPLOAD,
                route(|g, run, req| Box::pin(g.serve_upload(run, req))),
            )
            .route(
                MAC_PATH_EXEC,
                route(|g, run, req| Box::pin(g.serve_exec(run, req))),
            )
            .route(
                MAC_PATH_PULL,
                route(|g, run, req| Box::pin(g.serve_pull(run, req))),
            )
            .route(
                MAC_PATH_AGENT_LOG,
                route(|g, run, req| Box::pin(g.serve_agent_log(run, req))),
            )
    }

    async fn serve_start(self: Arc<Self>, run_id: String, _req: Request) -> Response {
        let (tx, rx) = mpsc::unbounded_channel::<Result<Bytes, Infallible>>();
        let ctx = CancellationToken::new();
        let guard = ctx.clone().drop_guard();
        tokio::spawn(async move {
            let send = move |st: MacStatus| {
                let mut b = serde_json::to_vec(&st).unwrap_or_default();
                b.push(b'\n');
                let _ = tx.send(Ok(Bytes::from(b)));
            };
            match self.acquire(&ctx, &run_id, &send).await {
                Err(e) => send(MacStatus {
                    status: "error".into(),
                    message: e.to_string(),
                }),
                Ok(lease) => {
                    drop(lease);
                    send(MacStatus {
                        status: "ready".into(),
                        message: String::new(),
                    });
                }
            }
        });
        let body = GuardedStream {
            inner: tokio_stream_from(rx),
            _guard: guard,
        };
        let mut resp = Response::new(Body::from_stream(body));
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/x-ndjson"),
        );
        resp
    }

    /// Answers which files differ from what was last synced. It reads only the
    /// host's record, so it needs no VM.
    async fn serve_plan(self: Arc<Self>, run_id: String, req: Request) -> Response {
        let dir = match self.run_dir(&run_id) {
            Ok(d) => d,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e.to_string()),
        };
        let Ok(body) = axum::body::to_bytes(req.into_body(), MAC_MAX_MANIFEST_BYTES).await else {
            return http_error(
                http::StatusCode::BAD_REQUEST,
                "mac: bad plan: body too large",
            );
        };
        let plan: MacPlanReq = match decode_first(&body) {
            Ok(p) => p,
            Err(e) => {
                return http_error(
                    http::StatusCode::BAD_REQUEST,
                    &format!("mac: bad plan: {e}"),
                );
            }
        };
        let files = match clean_manifest(&plan) {
            Ok((_, files)) => files,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e),
        };
        let synced = match load_synced(&dir) {
            Ok(s) => s,
            Err(e) => return http_error(http::StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        let need: Vec<String> = files
            .iter()
            .filter(|f| synced.get(&f.path) != Some(*f))
            .map(|f| f.path.clone())
            .collect();
        json_response(&MacPlanResp { need })
    }

    /// Deletes the files the last sync had that this manifest drops, extracts
    /// the tar after the manifest, and records the manifest as synced.
    async fn serve_upload(self: Arc<Self>, run_id: String, req: Request) -> Response {
        let ctx = CancellationToken::new();
        let _cancel = ctx.clone().drop_guard();
        let stream = req.into_body().into_data_stream().map_err(io::Error::other);
        let mut body = BufReader::with_capacity(64 << 10, StreamReader::new(stream));
        let m = match read_mac_manifest(&mut body).await {
            Ok(m) => m,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e.to_string()),
        };
        let (root, files) = match clean_manifest(&m) {
            Ok(c) => c,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e),
        };
        let lease = match self.acquire(&ctx, &run_id, &|_| {}).await {
            Ok(l) => l,
            Err(e) => return http_error(http::StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
        };
        let Some(b) = lease.booted() else {
            return http_error(http::StatusCode::SERVICE_UNAVAILABLE, MAC_CLOSED);
        };
        let _sync = lease.v.sync_lock.lock().await;

        let ise = |e: String| http_error(http::StatusCode::INTERNAL_SERVER_ERROR, &e);
        let mut synced = match load_synced(&lease.v.dir) {
            Ok(s) => s,
            Err(e) => return ise(e.to_string()),
        };
        let next: HashMap<String, MacFile> =
            files.into_iter().map(|f| (f.path.clone(), f)).collect();
        let mut stale: Vec<String> = synced
            .keys()
            .filter(|p| !next.contains_key(*p) && under_mac_root(p, &root))
            .cloned()
            .collect();
        stale.sort();
        // Delete first: a path that turned from a file into a directory must
        // be gone before tar extracts under it.
        if let Err(e) = self.remove_guest_files(&ctx, b, &stale).await {
            return ise(e.to_string());
        }
        for p in &stale {
            synced.remove(p);
        }
        let extracted = run_guest(
            &ctx,
            &b.vm,
            self.user_exec(b, &["/usr/bin/tar", "-xpf", "-"].map(String::from), ""),
            Some(&mut body),
        )
        .await
        .and_then(|r| {
            if r.code == 0 {
                Ok(())
            } else {
                Err(mac_err(format!(
                    "tar exit {}: {}",
                    r.code,
                    r.err_out.trim()
                )))
            }
        });
        if let Err(e) = extracted {
            // Keep what's known: the deletions happened, the extraction may
            // have partly. The next plan sends every file not recorded.
            let _ = save_synced(&lease.v.dir, &synced);
            return ise(format!("mac: extract files in the macOS VM: {e}"));
        }
        synced.extend(next);
        if let Err(e) = save_synced(&lease.v.dir, &synced) {
            return ise(e.to_string());
        }
        http::StatusCode::NO_CONTENT.into_response()
    }

    /// Deletes `paths` (relative to the guest workspace) as the build user, so
    /// a symlink the build planted can't aim a root delete.
    async fn remove_guest_files(
        &self,
        ctx: &CancellationToken,
        b: &Booted,
        paths: &[String],
    ) -> io::Result<()> {
        for batch in paths.chunks(MAC_RM_BATCH) {
            let mut argv: Vec<String> = ["/bin/rm", "-f", "--"].map(String::from).to_vec();
            argv.extend(batch.iter().map(|p| format!("./{p}")));
            let res = run_guest(
                ctx,
                &b.vm,
                self.user_exec(b, &argv, ""),
                None::<tokio::io::Empty>,
            )
            .await
            .and_then(|r| {
                if r.code == 0 {
                    Ok(())
                } else {
                    Err(mac_err(format!("rm exit {}: {}", r.code, r.err_out.trim())))
                }
            });
            res.map_err(|e| mac_err(format!("mac: delete removed files in the macOS VM: {e}")))?;
        }
        Ok(())
    }

    async fn serve_exec(self: Arc<Self>, run_id: String, req: Request) -> Response {
        let bad = |m: &str| http_error(http::StatusCode::BAD_REQUEST, m);
        let Ok(body) = axum::body::to_bytes(req.into_body(), 1 << 20).await else {
            return bad("mac: bad exec request: body too large");
        };
        let req: MacExecReq = match decode_first(&body) {
            Ok(r) => r,
            Err(e) => return bad(&format!("mac: bad exec request: {e}")),
        };
        if req.argv.first().is_none_or(String::is_empty) {
            return bad("mac: no command");
        }
        let dir = match clean_mac_path(&req.dir, true) {
            Ok(d) => d,
            Err(e) => return bad(&e.to_string()),
        };
        for k in req.env.keys() {
            if k.is_empty() || k.contains(['=', '\0']) {
                return bad(&format!("mac: invalid env name {k:?}"));
            }
        }
        let ctx = CancellationToken::new();
        let guard = ctx.clone().drop_guard();
        let lease = match self.acquire(&ctx, &run_id, &|_| {}).await {
            Ok(l) => l,
            Err(e) => return http_error(http::StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
        };
        let Some(b) = lease.booted() else {
            return http_error(http::StatusCode::SERVICE_UNAVAILABLE, MAC_CLOSED);
        };
        let mut exec = self.user_exec(b, &req.argv, &dir);
        exec.env.extend(req.env);
        self.stream_guest(lease, exec, ctx, guard).await
    }

    /// Returns the end of the guest agent's log, booting the VM if it isn't
    /// running (a boot that fails carries the log in its error instead).
    async fn serve_agent_log(self: Arc<Self>, run_id: String, _req: Request) -> Response {
        let ctx = CancellationToken::new();
        let _cancel = ctx.clone().drop_guard();
        let lease = match self.acquire(&ctx, &run_id, &|_| {}).await {
            Ok(l) => l,
            Err(e) => return http_error(http::StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
        };
        let Some(b) = lease.booted() else {
            return http_error(http::StatusCode::SERVICE_UNAVAILABLE, MAC_CLOSED);
        };
        let tail = match agent_log_tail(&ctx, &b.vm, MAC_AGENT_LOG_TAIL).await {
            Ok(t) => t,
            Err(e) => {
                return http_error(
                    http::StatusCode::BAD_GATEWAY,
                    &format!("mac: read the guest agent's log: {e}"),
                );
            }
        };
        let text = format!(
            "{}\n{}\n",
            tail.trim_end_matches('\n'),
            panic_report(&ctx, &b.vm).await
        );
        let mut resp = Response::new(Body::from(text));
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        resp
    }

    async fn serve_pull(self: Arc<Self>, run_id: String, req: Request) -> Response {
        let bad = |m: &str| http_error(http::StatusCode::BAD_REQUEST, m);
        let Ok(body) = axum::body::to_bytes(req.into_body(), 1 << 20).await else {
            return bad("mac: bad pull request: body too large");
        };
        let req: MacPullReq = match decode_first(&body) {
            Ok(r) => r,
            Err(e) => return bad(&format!("mac: bad pull request: {e}")),
        };
        if req.paths.is_empty() {
            return bad("mac: nothing to pull");
        }
        let mut argv: Vec<String> = ["/usr/bin/tar", "-cf", "-"].map(String::from).to_vec();
        for p in &req.paths {
            match clean_mac_path(p, false) {
                Ok(c) => argv.push(format!("./{c}")),
                Err(e) => return bad(&e.to_string()),
            }
        }
        let ctx = CancellationToken::new();
        let guard = ctx.clone().drop_guard();
        let lease = match self.acquire(&ctx, &run_id, &|_| {}).await {
            Ok(l) => l,
            Err(e) => return http_error(http::StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
        };
        let Some(b) = lease.booted() else {
            return http_error(http::StatusCode::SERVICE_UNAVAILABLE, MAC_CLOSED);
        };
        let exec = self.user_exec(b, &argv, "");
        self.stream_guest(lease, exec, ctx, guard).await
    }

    /// Runs `argv` as the build user in `dir`, relative to the guest
    /// workspace.
    fn user_exec(&self, b: &Booted, argv: &[String], dir: &str) -> ExecReq {
        let user = self.user();
        ExecReq {
            argv: argv.to_vec(),
            dir: path_join(self.guest_workspace(), dir),
            uid: b.uid,
            gid: b.gid,
            env: [
                ("HOME", path_join("/Users", user)),
                ("USER", user.to_string()),
                ("LOGNAME", user.to_string()),
                ("PATH", MAC_GUEST_PATH.to_string()),
                ("LANG", "en_US.UTF-8".to_string()),
                ("TMPDIR", "/tmp".to_string()),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
            ..ExecReq::default()
        }
    }

    /// Runs `req` and streams its output to the caller as guest-protocol
    /// frames, ending with `FRAME_EXEC_EXIT`. A caller that hangs up kills the
    /// command: the guest agent kills its process group when the exec
    /// connection closes. The lease is held until the command ends.
    async fn stream_guest(
        &self,
        lease: Lease,
        req: ExecReq,
        ctx: CancellationToken,
        guard: DropGuard,
    ) -> Response {
        let Some(b) = lease.booted() else {
            return http_error(http::StatusCode::SERVICE_UNAVAILABLE, MAC_CLOSED);
        };
        let mut rp = match b.vm.client().start_exec(&req).await {
            Ok(rp) => rp,
            Err(e) => {
                return http_error(
                    http::StatusCode::BAD_GATEWAY,
                    &format!("mac: start in the macOS VM: {e}"),
                );
            }
        };
        let _ = rp.stdin().close().await;
        let (wr, rd) = tokio::io::duplex(64 << 10);
        let sw = Arc::new(SyncWriter::new(wr));
        let stdout = rp.take_stdout();
        let stderr = rp.take_stderr();
        let rp = Arc::new(rp);
        tokio::spawn(async move {
            let _lease = lease;
            let pump = |typ: u8, src: Option<tokio::io::DuplexStream>| {
                let (sw, rp) = (sw.clone(), rp.clone());
                async move {
                    let Some(mut src) = src else { return };
                    let mut buf = vec![0u8; 32 << 10];
                    loop {
                        match src.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                let f = Frame::new(typ, 0, Bytes::copy_from_slice(&buf[..n]));
                                if sw.write_frame(&f).await.is_err() {
                                    rp.close();
                                    let _ = tokio::io::copy(&mut src, &mut tokio::io::sink()).await;
                                    return;
                                }
                            }
                        }
                    }
                }
            };
            let pumps = async {
                tokio::join!(pump(FRAME_STDOUT, stdout), pump(FRAME_STDERR, stderr));
            };
            let waited = async {
                let r = rp.wait().await;
                pumps.await;
                r
            };
            let waited = tokio::select! {
                r = waited => r,
                () = ctx.cancelled() => {
                    rp.close();
                    rp.wait().await
                }
            };
            let ex = waited.unwrap_or_else(|e| ExecExit {
                code: -1,
                error: format!("mac: lost the macOS VM command: {e}"),
                ..ExecExit::default()
            });
            let _ = write_json_frame(&sw, FRAME_EXEC_EXIT, 0, &ex).await;
        });
        let mut resp = Response::new(Body::from_stream(GuardedStream {
            inner: ReaderStream::new(rd),
            _guard: guard,
        }));
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/octet-stream"),
        );
        resp
    }
}

type HandlerFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>;

/// A body stream that cancels its request when the client drops it.
struct GuardedStream<S> {
    inner: S,
    _guard: DropGuard,
}

impl<S: Stream + Unpin> Stream for GuardedStream<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.inner).poll_next(cx)
    }
}

fn tokio_stream_from(
    rx: mpsc::UnboundedReceiver<Result<Bytes, Infallible>>,
) -> std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, Infallible>> + Send>> {
    Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }))
}

fn http_error(status: http::StatusCode, msg: &str) -> Response {
    (
        status,
        [(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("{msg}\n"),
    )
        .into_response()
}

fn json_response<T: serde::Serialize>(v: &T) -> Response {
    match serde_json::to_vec(v) {
        Ok(mut b) => {
            b.push(b'\n');
            (
                [(http::header::CONTENT_TYPE, "application/json")],
                Bytes::from(b),
            )
                .into_response()
        }
        Err(e) => http_error(http::StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Decodes the first JSON value in `b`, ignoring what follows (as Go's
/// `json.Decoder` does).
fn decode_first<T: serde::de::DeserializeOwned>(b: &[u8]) -> Result<T, serde_json::Error> {
    serde_json::Deserializer::from_slice(b)
        .into_iter::<T>()
        .next()
        .unwrap_or_else(|| serde_json::from_slice(b))
}

/// What `run_guest` collected.
struct GuestRun {
    out: String,
    err_out: String,
    code: i32,
}

/// Runs `req` to the end, feeding it `stdin`, and returns its stdout, the last
/// of its stderr, and its exit code. Ending `ctx` hangs up on the command.
async fn run_guest<R: AsyncRead + Unpin>(
    ctx: &CancellationToken,
    vm: &Arc<dyn Vm>,
    req: ExecReq,
    stdin: Option<R>,
) -> io::Result<GuestRun> {
    let client = vm.client();
    let mut rp = or_cancelled(ctx, async {
        client.start_exec(&req).await.map_err(guest_err)
    })
    .await?;
    let stdout = rp.take_stdout();
    let stderr = rp.take_stderr();
    let mut sin = rp.stdin();
    let rp = Arc::new(rp);

    let out_task = async {
        let mut out = Vec::new();
        if let Some(mut r) = stdout {
            let _ = (&mut r).take(1 << 20).read_to_end(&mut out).await;
            let _ = tokio::io::copy(&mut r, &mut tokio::io::sink()).await;
        }
        out
    };
    let err_task = async {
        let mut tail: Vec<u8> = Vec::new();
        if let Some(mut r) = stderr {
            let mut buf = vec![0u8; 8 << 10];
            while let Ok(n) = r.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > MAC_STDERR_KEEP {
                    tail.drain(..tail.len() - MAC_STDERR_KEEP);
                }
            }
        }
        tail
    };
    let stdin_task = async {
        let mut res: io::Result<()> = Ok(());
        if let Some(mut input) = stdin {
            let mut buf = vec![0u8; 32 << 10];
            loop {
                match input.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Err(e) = sin.write_all(&buf[..n]).await {
                            res = Err(guest_err(e));
                            break;
                        }
                    }
                    Err(e) => {
                        res = Err(e);
                        break;
                    }
                }
            }
        }
        let closed = sin.close().await.map_err(guest_err);
        res.and(closed)
    };
    let rp2 = rp.clone();
    let wait = async move { rp2.wait().await };
    let work = async {
        let (out, err_out, stdin_res, exit) = tokio::join!(out_task, err_task, stdin_task, wait);
        (out, err_out, stdin_res, exit)
    };
    let (out, err_out, stdin_res, exit) = tokio::select! {
        r = work => r,
        () = ctx.cancelled() => {
            rp.close();
            return Err(cancelled());
        }
    };
    rp.close();
    let ex = exit.map_err(guest_err)?;
    if let Err(e) = stdin_res
        && ex.code == 0
    {
        return Err(mac_err(format!("send input: {e}")));
    }
    if !ex.error.is_empty() && ex.code == 0 {
        return Err(mac_err(ex.error));
    }
    Ok(GuestRun {
        out: String::from_utf8_lossy(&out).into_owned(),
        err_out: String::from_utf8_lossy(&err_out).into_owned(),
        code: i32::try_from(ex.code).unwrap_or(-1),
    })
}

/// Copies `src` to `dst` unless `dst` exists, never leaving half a copy.
fn clone_once(src: &Path, dst: &Path) -> io::Result<()> {
    if dst.exists() {
        return Ok(());
    }
    let mut tmp = dst.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if let Err(e) = super::disk::clone_file(src, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, dst)
}

/// Reads the last `limit` bytes of the guest agent's log through the agent's
/// own file reads, which can work when running commands doesn't. Only this one
/// fixed path is ever read.
async fn agent_log_tail(
    ctx: &CancellationToken,
    vm: &Arc<dyn Vm>,
    limit: i64,
) -> io::Result<String> {
    let client = vm.client();
    within(
        MAC_AGENT_LOG_TIMEOUT,
        or_cancelled(ctx, async {
            let st = client.stat(MAC_AGENT_LOG_PATH).await.map_err(guest_err)?;
            if !st.exists {
                return Err(mac_err(format!(
                    "{MAC_AGENT_LOG_PATH} doesn't exist in the guest"
                )));
            }
            read_guest_file(vm, MAC_AGENT_LOG_PATH, (st.size - limit).max(0), limit).await
        }),
    )
    .await
}

/// Reads up to `limit` bytes of a guest file from `off`.
async fn read_guest_file(vm: &Arc<dyn Vm>, p: &str, off: i64, limit: i64) -> io::Result<String> {
    let mut f = vm
        .client()
        .open_file(p, off, limit)
        .await
        .map_err(guest_err)?;
    let mut b = Vec::new();
    (&mut f)
        .take(u64::try_from(limit).unwrap_or(0))
        .read_to_end(&mut b)
        .await?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// A section of text on the guest's newest kernel panic report: where it is,
/// when it was written, and its start. Failures to read it become part of the
/// text, which is only ever read by a person.
async fn panic_report(ctx: &CancellationToken, vm: &Arc<dyn Vm>) -> String {
    let client = vm.client();
    let work = or_cancelled(ctx, async {
        let mut newest = String::new();
        let mut newest_ns = 0i64;
        let mut count = 0;
        for dir in MAC_PANIC_REPORT_DIRS {
            let entries = match client.walk_dir(dir, 1).await {
                Ok(e) => e,
                Err(e) => {
                    return Ok(format!(
                        "--- kernel panic reports in {dir} couldn't be listed: {e} ---"
                    ));
                }
            };
            for e in entries {
                if e.is_dir || !is_panic_report(&e.rel) {
                    continue;
                }
                count += 1;
                if newest.is_empty() || e.mod_time_unix_ns > newest_ns {
                    newest = path_join(dir, &e.rel);
                    newest_ns = e.mod_time_unix_ns;
                }
            }
        }
        if newest.is_empty() {
            return Ok(format!(
                "--- no kernel panic reports in {} ---",
                MAC_PANIC_REPORT_DIRS.join(" or ")
            ));
        }
        let when = chrono::DateTime::from_timestamp_nanos(newest_ns)
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let header = format!("--- newest of {count} kernel panic reports: {newest} ({when}) ---");
        Ok(
            match read_guest_file(vm, &newest, 0, MAC_PANIC_REPORT_HEAD).await {
                Ok(head) => format!("{header}\n{}", head.trim_end_matches('\n')),
                Err(e) => format!("{header}\n(it couldn't be read: {e})"),
            },
        )
    });
    match within(MAC_AGENT_LOG_TIMEOUT, work).await {
        Ok(s) => s,
        Err(e) => format!("--- kernel panic reports couldn't be read: {e} ---"),
    }
}

/// Matches macOS kernel panic reports: `panic-full-*.panic`, and `.ips`
/// reports with panic in their name.
fn is_panic_report(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    base.ends_with(".panic") || (base.ends_with(".ips") && base.contains("panic"))
}

/// Adds the end of the guest agent's log and the guest's newest panic report
/// to `err`, a failure inside the guest, so it says why from the guest's side.
/// When the agent is gone and can't be asked, it falls back to what was read
/// when the VM came up, which has what earlier boots of the same disk wrote.
async fn with_agent_log(
    ctx: &CancellationToken,
    vm: &Arc<dyn Vm>,
    err: &str,
    at_boot: io::Result<String>,
    panic_at_boot: &str,
) -> io::Error {
    match agent_log_tail(ctx, vm, MAC_BOOT_LOG_TAIL).await {
        Ok(tail) => mac_err(format!(
            "{}\n{}",
            append_agent_log(
                err,
                &format!("end of {MAC_AGENT_LOG_PATH} in the macOS guest"),
                &tail
            ),
            panic_report(ctx, vm).await
        )),
        Err(lerr) => match at_boot {
            Err(boot_err) => mac_err(format!(
                "{err} (the guest agent's log couldn't be read now: {lerr}, or at boot: {boot_err})\n{panic_at_boot}"
            )),
            Ok(boot_log) => mac_err(format!(
                "{}\n{panic_at_boot}",
                append_agent_log(
                    &format!("{err} (the guest agent stopped answering: {lerr})"),
                    &format!(
                        "end of {MAC_AGENT_LOG_PATH} as of this boot, from earlier boots of this run's disk"
                    ),
                    &boot_log,
                )
            )),
        },
    }
}

fn append_agent_log(err: &str, label: &str, tail: &str) -> String {
    let tail = tail.trim_end_matches('\n');
    if tail.is_empty() {
        return format!("{err} ({label}: empty)");
    }
    format!("{err}\n--- {label} ---\n{tail}")
}

/// Validates the root and every path, which must lie under it, and drops
/// duplicates.
fn clean_manifest(m: &MacManifest) -> Result<(String, Vec<MacFile>), String> {
    let root = clean_mac_path(&m.root, true).map_err(|e| e.to_string())?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(m.files.len());
    for f in &m.files {
        let p = clean_mac_path(&f.path, false).map_err(|e| e.to_string())?;
        if !under_mac_root(&p, &root) {
            return Err(format!(
                "mac: {p:?} is outside the synced directory {root:?}"
            ));
        }
        if !seen.insert(p.clone()) {
            continue;
        }
        out.push(MacFile {
            path: p,
            ..f.clone()
        });
    }
    Ok((root, out))
}

fn under_mac_root(p: &str, root: &str) -> bool {
    root.is_empty() || p == root || p.strip_prefix(root).is_some_and(|r| r.starts_with('/'))
}

/// The record of what was last synced, by path. A torn record only costs a
/// full resend.
fn load_synced(dir: &Path) -> io::Result<HashMap<String, MacFile>> {
    let raw = match std::fs::read(dir.join(MAC_SYNCED_FILE)) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(e) => return Err(e),
    };
    let files: Vec<MacFile> = serde_json::from_slice(&raw).unwrap_or_default();
    Ok(files.into_iter().map(|f| (f.path.clone(), f)).collect())
}

fn save_synced(dir: &Path, files: &HashMap<String, MacFile>) -> io::Result<()> {
    let mut list: Vec<&MacFile> = files.values().collect();
    list.sort_by(|a, b| a.path.cmp(&b.path));
    let raw = serde_json::to_vec(&list).map_err(io::Error::other)?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{MAC_SYNCED_FILE}.tmp"));
    std::fs::write(&tmp, raw)?;
    std::fs::rename(&tmp, dir.join(MAC_SYNCED_FILE))
}

#[cfg(test)]
#[path = "microvm_macos_tests.rs"]
mod tests;
