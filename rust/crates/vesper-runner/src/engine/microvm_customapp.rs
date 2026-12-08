//! Custom App microVMs: one isolated Linux VM per app, with read-only host
//! mounts, idle pause, idle stop and LRU eviction.
//!
//! Ported from `server/internal/runner/microvm_customapp.go`. The
//! `customapps` package is not ported, so [`VmAppSpec`], [`VmExecRequest`],
//! [`VmFileWrite`], [`VmStatus`], [`VmProcess`] and the [`VmBackend`] trait
//! stand in for `customapps.VMAppSpec`, `VMExecRequest`, `VMFileWrite`,
//! `VMStatus`, `VMProcess` and `VMBackend`; the real types replace them when
//! that package lands. Go's `customAppVM.slug` is only ever written, so it is
//! not kept.
//!
//! Go ports of timers (`time.AfterFunc`) are spawned tasks aborted through
//! [`stop_timer`]. A timer that fires clears its own slot before it acts, so
//! the stop it triggers never aborts itself.
//!
//! Security invariant (unchanged): a Custom App VM never attaches `home.ext4`,
//! so `/home/node` stays an empty tmpfs overlay isolated from harness OAuth
//! credentials, and its egress never gets the API, git or Mac handlers.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, DuplexStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_guest_proto::{ExecReq, FileWrite};

use super::backend::{ProcessReader, ProcessWriter};
use super::microvm_backend::{
    MicroVm, WS_DISK_LABEL, cache_drives, elapsed_since_pause, guest_err, or_cancelled, path_clean,
    stdin_writer, stop_timer, within,
};
use super::microvm_spare::PausedAt;
use super::microvm_trust::apply_trust_env;
use super::sandbox_shared::{HOME_PATH, WORKSPACE_PATH};
use crate::microvm::driver::{BoxFuture, ByteStream, DriveSpec, VirtioFsSpec, VmConfig};
use crate::microvm::{Egress, EgressConfig, Vm};

const DEFAULT_CUSTOM_APP_CPUS: i64 = 2;
const DEFAULT_CUSTOM_APP_MEMORY_MB: i64 = 1024;
const DEFAULT_CUSTOM_APP_MAX_VMS: usize = 4;
const DEFAULT_CUSTOM_APP_IDLE_PAUSE_DELAY: Duration = Duration::from_secs(45);
const DEFAULT_CUSTOM_APP_IDLE_STOP_TTL: Duration = Duration::from_secs(10 * 60);
const DEFAULT_CUSTOM_APP_WINDOW_CLOSE_LAG: Duration = Duration::from_secs(2);
/// A 16 GiB sparse ext4 image.
const CUSTOM_APP_WORK_TEMPLATE_SIZE: i64 = 16 << 30;

/// Host directories an app may read, by name (`customapps.Mounts`).
pub type Mounts = BTreeMap<String, String>;

/// `customapps.VMState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VmState {
    #[default]
    Stopped,
    Running,
    Paused,
}

/// `customapps.VMStatus`: the state and basic telemetry of an app's VM.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VmStatus {
    pub available: bool,
    pub state: VmState,
    pub active_calls: usize,
    pub mount_count: usize,
    pub allow_public: bool,
    pub booted_at: Option<SystemTime>,
    pub last_used_at: Option<SystemTime>,
    pub paused_at: Option<SystemTime>,
}

/// `customapps.VMAppSpec`: an app's isolation policy and host mounts.
#[derive(Debug, Clone, Default)]
pub struct VmAppSpec {
    pub app_id: Uuid,
    pub slug: String,
    pub mounts: Mounts,
    pub allow_public: bool,
    pub allow_cache_upstream: bool,
}

/// `customapps.VMFileWrite`: a file written into the VM before exec.
#[derive(Debug, Clone, Default)]
pub struct VmFileWrite {
    pub path: String,
    pub data: Vec<u8>,
    pub mode: u32,
}

/// `customapps.VMExecRequest`: a process to start in an app's VM.
#[derive(Debug, Clone, Default)]
pub struct VmExecRequest {
    pub app: VmAppSpec,
    pub argv: Vec<String>,
    pub env: HashMap<String, String>,
    pub dir: String,
    pub files: Vec<VmFileWrite>,
}

/// `customapps.VMProcess`: a process in an app's VM. It holds the VM's active
/// lease until [`VmProcess::close`].
pub trait VmProcess: Send + Sync {
    fn take_stdin(&self) -> Option<ProcessWriter>;
    fn take_stdout(&self) -> Option<ProcessReader>;
    fn take_stderr(&self) -> Option<ProcessReader>;
    fn kill(&self, grace: Duration) -> BoxFuture<'_, io::Result<()>>;
    /// The exit code, with an error when the process ended abnormally (as in
    /// Go, the code is reported alongside it).
    fn wait(&self) -> BoxFuture<'_, (i32, io::Result<()>)>;
    /// Releases the VM lease; calling it again does nothing.
    fn close(&self) -> BoxFuture<'_, io::Result<()>>;
}

/// `customapps.VMBackend`: runs Custom App workloads in per-app microVMs.
pub trait VmBackend: Send + Sync {
    /// Ensures the app's VM is running (resuming it if paused, restarting it
    /// if its approved mounts changed) and starts a process in it.
    fn start_app_vm_process<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        req: VmExecRequest,
    ) -> BoxFuture<'a, io::Result<Box<dyn VmProcess>>>;
    /// Reads a file from inside the app's VM (up to `limit` bytes).
    fn read_app_vm_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
        guest_path: &'a str,
        limit: i64,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>>;
    fn unlink_app_vm_paths<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
        paths: &'a [String],
        recursive: bool,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// Applies dynamic policy (public egress) to a running or paused VM at
    /// once, and restarts an idle one whose mounts changed.
    fn sync_app_vm_policy<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
    ) -> BoxFuture<'a, io::Result<()>>;
    fn app_vm_status(&self, app_id: Uuid) -> BoxFuture<'_, VmStatus>;
    /// Stops the app's VM, keeping its workspace disk.
    fn stop_app_vm<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app_id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>>;
    fn restart_app_vm<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// Stops the app's VM and removes its on-disk state.
    fn delete_app_vm<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app_id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// Hints that the app's window closed, so an idle VM pauses sooner.
    fn notify_app_window_closed(&self, app_id: Uuid) -> BoxFuture<'_, ()>;
}

/// One app's VM entry. It outlives the VM it holds.
pub(crate) struct CustomAppVm {
    app_id: Uuid,
    allow_public: Arc<AtomicBool>,
    allow_cache_upstream: Arc<AtomicBool>,
    st: tokio::sync::Mutex<AppVmState>,
}

#[derive(Default)]
struct AppVmState {
    vm: Option<Arc<dyn Vm>>,
    egress: Option<Arc<Egress>>,
    /// Go's `vmGen`: a timer acts only on the VM that armed it.
    generation: u64,
    active_calls: usize,
    mount_hash: String,
    mount_count: usize,
    booted_at: Option<PausedAt>,
    last_used_at: Option<PausedAt>,
    paused_at: Option<PausedAt>,
    idle_pause_timer: Option<JoinHandle<()>>,
    pause_settle_timer: Option<JoinHandle<()>>,
    idle_stop_timer: Option<JoinHandle<()>>,
}

type Detached = (Option<Arc<dyn Vm>>, Option<Arc<Egress>>);

impl AppVmState {
    fn cancel_timers(&mut self) {
        stop_timer(&mut self.idle_pause_timer);
        stop_timer(&mut self.pause_settle_timer);
        stop_timer(&mut self.idle_stop_timer);
    }

    /// Takes the VM and its egress out, for the caller to stop.
    fn detach(&mut self) -> Detached {
        self.cancel_timers();
        let out = (self.vm.take(), self.egress.take());
        self.generation += 1;
        self.paused_at = None;
        self.booted_at = None;
        self.mount_hash.clear();
        self.mount_count = 0;
        out
    }

    /// Whether the timer armed at `generation` still has an idle VM to act on.
    fn idle_at(&self, generation: u64) -> bool {
        self.active_calls == 0 && self.vm.is_some() && self.generation == generation
    }
}

fn nonzero(v: i64, default: i64) -> i64 {
    if v > 0 { v } else { default }
}

fn nonzero_dur(v: Duration, default: Duration) -> Duration {
    if v.is_zero() { default } else { v }
}

/// The host directory for each mount: `~/` expanded, made absolute, links
/// resolved, and required to be a directory.
fn host_home() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

fn abs_path(p: &str) -> io::Result<String> {
    if p.starts_with('/') {
        return Ok(path_clean(p));
    }
    let cwd = std::env::current_dir()?;
    Ok(path_clean(&format!("{}/{p}", cwd.to_string_lossy())))
}

/// Expands `~/` paths, validates each directory exists, and returns sorted
/// read-only virtio-fs shares plus a deterministic fingerprint.
fn resolve_custom_app_mounts(mounts: &Mounts) -> io::Result<(Vec<VirtioFsSpec>, String)> {
    if mounts.is_empty() {
        return Ok((Vec::new(), String::new()));
    }
    let home = host_home();
    let mut h = Sha256::new();
    let mut shares = Vec::with_capacity(mounts.len());
    // A BTreeMap iterates in the sorted order Go sorts the names into.
    for (name, raw) in mounts {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let expanded = if raw == "~" || raw.starts_with("~/") {
            let Some(home) = &home else {
                return Err(io::Error::other(format!(
                    "custom app mount {name:?}: cannot resolve home directory"
                )));
            };
            path_clean(&format!("{home}/{}", raw.strip_prefix("~/").unwrap_or("")))
        } else {
            raw.to_string()
        };
        let mut abs = abs_path(&expanded)
            .map_err(|e| io::Error::other(format!("custom app mount {name:?}: {e}")))?;
        if let Ok(eval) = std::fs::canonicalize(&abs) {
            abs = eval.to_string_lossy().into_owned();
        }
        let info = std::fs::metadata(&abs)
            .map_err(|e| io::Error::other(format!("custom app mount {name:?} ({abs}): {e}")))?;
        if !info.is_dir() {
            return Err(io::Error::other(format!(
                "custom app mount {name:?} ({abs}): not a directory"
            )));
        }
        h.update(format!("{name}={abs}\n"));
        shares.push(VirtioFsSpec {
            tag: format!("mount-{name}"),
            host_dir: PathBuf::from(abs),
            read_only: true,
        });
    }
    Ok((shares, hex::encode(h.finalize())))
}

/// Mounts the shares read-only under `/mounts` in the guest.
async fn mount_custom_app_virtio_shares(
    ctx: &CancellationToken,
    vm: &Arc<dyn Vm>,
    shares: &[VirtioFsSpec],
) -> io::Result<()> {
    let mut script = String::from("set -e\nmkdir -p /mounts\n");
    for s in shares {
        let name = s.tag.strip_prefix("mount-").unwrap_or(&s.tag);
        if name.is_empty() || name.contains(['/', '\'', '"', '\\', ' ', '\t', '\n']) {
            return Err(io::Error::other(format!("invalid mount tag {:?}", s.tag)));
        }
        script.push_str(&format!(
            "mkdir -p /mounts/{name} && mount -t virtiofs -o ro,nosuid,nodev {} /mounts/{name}\n",
            s.tag
        ));
    }
    let client = vm.client();
    let mut rp = or_cancelled(ctx, async {
        client
            .start_exec(&ExecReq {
                argv: vec!["/bin/sh".into(), "-c".into(), script],
                uid: 0,
                gid: 0,
                ..ExecReq::default()
            })
            .await
            .map_err(guest_err)
    })
    .await?;
    if let Some(mut out) = rp.take_stdout() {
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut out, &mut tokio::io::sink()).await;
        });
    }
    let mut stderr = Vec::new();
    if let Some(err) = rp.take_stderr() {
        let _ = err.take(4096).read_to_end(&mut stderr).await;
    }
    let exit = rp.wait().await;
    rp.close();
    let exit = exit.map_err(guest_err)?;
    if exit.code != 0 {
        return Err(io::Error::other(format!(
            "mount exited {}: {}",
            exit.code,
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    Ok(())
}

/// Stops a detached VM (10 s at most) and drops its egress.
async fn stop_custom_app_resources(
    ctx: &CancellationToken,
    vm: Option<Arc<dyn Vm>>,
    eg: Option<Arc<Egress>>,
) {
    if let Some(vm) = vm {
        let _ = or_cancelled(ctx, within(Duration::from_secs(10), vm.stop())).await;
    }
    drop(eg);
}

impl MicroVm {
    fn custom_app_cpus(&self) -> i64 {
        nonzero(self.cfg.custom_app_cpus, DEFAULT_CUSTOM_APP_CPUS)
    }

    fn custom_app_memory_mb(&self) -> i64 {
        nonzero(self.cfg.custom_app_memory_mb, DEFAULT_CUSTOM_APP_MEMORY_MB)
    }

    fn custom_app_max_vms(&self) -> usize {
        if self.cfg.custom_app_max_vms > 0 {
            self.cfg.custom_app_max_vms
        } else {
            DEFAULT_CUSTOM_APP_MAX_VMS
        }
    }

    fn custom_app_idle_pause_delay(&self) -> Duration {
        nonzero_dur(
            self.cfg.custom_app_idle_pause_delay,
            DEFAULT_CUSTOM_APP_IDLE_PAUSE_DELAY,
        )
    }

    fn custom_app_idle_stop_ttl(&self) -> Duration {
        nonzero_dur(
            self.cfg.custom_app_idle_stop_ttl,
            DEFAULT_CUSTOM_APP_IDLE_STOP_TTL,
        )
    }

    pub(crate) fn custom_app_dir(&self, app_id: Uuid) -> io::Result<PathBuf> {
        if self.cfg.state_dir.as_os_str().is_empty() {
            return Err(io::Error::other("microvm: StateDir is required"));
        }
        Ok(self
            .cfg
            .state_dir
            .join("custom-apps")
            .join(app_id.to_string()))
    }

    fn custom_apps(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<CustomAppVm>>> {
        self.st
            .custom_apps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn get_or_create_custom_app_entry(&self, app_id: Uuid) -> Arc<CustomAppVm> {
        self.custom_apps()
            .entry(app_id)
            .or_insert_with(|| {
                Arc::new(CustomAppVm {
                    app_id,
                    allow_public: Arc::new(AtomicBool::new(false)),
                    allow_cache_upstream: Arc::new(AtomicBool::new(false)),
                    st: tokio::sync::Mutex::new(AppVmState::default()),
                })
            })
            .clone()
    }

    fn lookup_custom_app_entry(&self, app_id: Uuid) -> Option<Arc<CustomAppVm>> {
        self.custom_apps().get(&app_id).cloned()
    }

    /// Ensures the app's VM is booted and resumed, holding an active lease
    /// until [`MicroVm::release_custom_app_vm`].
    pub(crate) async fn acquire_custom_app_vm(
        &self,
        ctx: &CancellationToken,
        spec: &VmAppSpec,
    ) -> io::Result<(Arc<CustomAppVm>, Arc<dyn Vm>)> {
        let driver = self
            .cfg
            .driver
            .clone()
            .ok_or_else(|| io::Error::other("microvm: driver is not configured"))?;
        let background = CancellationToken::new();
        loop {
            let (shares, mount_hash) = resolve_custom_app_mounts(&spec.mounts)?;
            let avm = self.get_or_create_custom_app_entry(spec.app_id);
            avm.allow_public.store(spec.allow_public, Ordering::Release);
            avm.allow_cache_upstream
                .store(spec.allow_cache_upstream, Ordering::Release);

            let mut st = avm.st.lock().await;
            st.cancel_timers();

            // Already running or paused with matching mounts: resume if needed
            // and take a lease.
            if let Some(vm) = st.vm.clone() {
                if st.mount_hash == mount_hash {
                    let paused_at = st.paused_at.take();
                    st.active_calls += 1;
                    st.last_used_at = Some(PausedAt::now());
                    if let Some(paused_at) = paused_at {
                        if vm.can_pause()
                            && let Err(e) = or_cancelled(ctx, vm.resume()).await
                        {
                            tracing::debug!(app = %avm.app_id, err = %e, "microvm: resume custom app vm failed; rebooting");
                            st.active_calls -= 1;
                            drop(st);
                            // Fall through to a cold reboot on a broken resume.
                            self.stop_custom_app_vm(&background, &avm).await;
                            continue;
                        }
                        let _ = vm
                            .set_memory_target(
                                u64::try_from(self.custom_app_memory_mb()).unwrap_or(0) << 20,
                            )
                            .await;
                        if elapsed_since_pause(paused_at, PausedAt::now())
                            >= self.clock_sync_after()
                        {
                            let (b, vm) = (self.clone(), vm.clone());
                            tokio::spawn(async move {
                                b.sync_guest_clock(&CancellationToken::new(), &vm).await;
                            });
                        }
                    }
                    drop(st);
                    return Ok((avm, vm));
                }

                // Mounts changed: if idle, stop and reboot with the new
                // shares; if busy, fail clearly.
                if st.active_calls > 0 {
                    return Err(io::Error::other(
                        "custom app mounts changed while another call is in flight; retry once idle or restart the app VM",
                    ));
                }
                let (old_vm, old_eg) = st.detach();
                drop(st);
                stop_custom_app_resources(&background, old_vm, old_eg).await;
            } else {
                drop(st);
            }

            // Enforce the VM cap by evicting the least-recently-used idle VM.
            self.evict_custom_app_vm_if_needed(ctx, spec.app_id).await?;

            let (vm, eg) = self.boot_custom_app_vm(ctx, &driver, &avm, &shares).await?;

            let mut st = avm.st.lock().await;
            // Guard against a concurrent caller booting the same app VM.
            if let Some(existing) = st.vm.clone() {
                st.active_calls += 1;
                st.last_used_at = Some(PausedAt::now());
                drop(st);
                stop_custom_app_resources(&background, Some(vm), Some(eg)).await;
                return Ok((avm, existing));
            }
            let now = PausedAt::now();
            st.vm = Some(vm.clone());
            st.egress = Some(eg);
            st.generation += 1;
            st.mount_hash = mount_hash;
            st.mount_count = shares.len();
            st.booted_at = Some(now);
            st.last_used_at = Some(now);
            st.paused_at = None;
            st.active_calls = 1;
            drop(st);
            return Ok((avm, vm));
        }
    }

    pub(crate) async fn release_custom_app_vm(&self, avm: &Arc<CustomAppVm>) {
        let mut st = avm.st.lock().await;
        if st.active_calls > 0 {
            st.active_calls -= 1;
        }
        st.last_used_at = Some(PausedAt::now());
        if st.active_calls == 0 && st.vm.is_some() {
            self.schedule_custom_app_idle_pause(avm, &mut st, self.custom_app_idle_pause_delay());
        }
    }

    async fn evict_custom_app_vm_if_needed(
        &self,
        ctx: &CancellationToken,
        exclude_app_id: Uuid,
    ) -> io::Result<()> {
        let max_vms = self.custom_app_max_vms();
        let candidates: Vec<Arc<CustomAppVm>> = self
            .custom_apps()
            .iter()
            .filter(|(id, _)| **id != exclude_app_id)
            .map(|(_, avm)| avm.clone())
            .collect();

        let mut running = 0usize;
        let mut lru: Option<(Arc<CustomAppVm>, std::time::Instant)> = None;
        for avm in candidates {
            let st = avm.st.lock().await;
            if st.vm.is_some() {
                running += 1;
                let used = st
                    .last_used_at
                    .map_or_else(std::time::Instant::now, |t| t.mono);
                if st.active_calls == 0 && lru.as_ref().is_none_or(|(_, u)| used < *u) {
                    drop(st);
                    lru = Some((avm, used));
                }
            }
        }

        if running < max_vms {
            return Ok(());
        }
        let Some((lru, _)) = lru else {
            return Err(io::Error::other(format!(
                "custom app VM limit reached ({max_vms} active apps); wait for an active call to finish or stop an app VM"
            )));
        };
        self.stop_custom_app_vm(ctx, &lru).await;
        Ok(())
    }

    async fn boot_custom_app_vm(
        &self,
        ctx: &CancellationToken,
        driver: &Arc<dyn crate::microvm::Driver>,
        avm: &Arc<CustomAppVm>,
        shares: &[VirtioFsSpec],
    ) -> io::Result<(Arc<dyn Vm>, Arc<Egress>)> {
        let dir = self.custom_app_dir(avm.app_id)?;
        std::fs::create_dir_all(&dir)?;

        let work_path = dir.join("work.ext4");
        if !work_path.exists() {
            let size = nonzero(
                self.cfg.test_custom_app_work_bytes,
                CUSTOM_APP_WORK_TEMPLATE_SIZE,
            );
            let tmpl = self
                .ensure_ext4_template(ctx, "customapp-ws.ext4", WS_DISK_LABEL, size)
                .await
                .map_err(|e| io::Error::other(format!("prepare custom app work template: {e}")))?;
            let dst = work_path.clone();
            tokio::task::spawn_blocking(move || super::disk::clone_file(&tmpl, &dst))
                .await
                .map_err(io::Error::other)?
                .map_err(|e| io::Error::other(format!("clone custom app work disk: {e}")))?;
        }

        // Security invariant: never attach home.ext4, and never give the
        // guest egress proxy the API, git or Mac handlers.
        let mut drives = vec![
            DriveSpec {
                path: self.cfg.rootfs_path.clone(),
                read_only: true,
            },
            DriveSpec {
                path: work_path,
                read_only: false,
            },
        ];
        if let Some(cs) = &self.cfg.cache_store {
            drives.extend(cache_drives(cs));
        }

        let gate = |flag: &Arc<AtomicBool>| -> crate::microvm::egress::GateFn {
            let flag = flag.clone();
            Arc::new(move || flag.load(Ordering::Acquire))
        };
        let eg = Arc::new(Egress::new(EgressConfig {
            cache_handler: self.cache_handler(),
            app_rpc_handler: self.custom_app_rpc_handler(),
            resolver: self.cfg.resolver.clone(),
            test_upstreams: self.cfg.test_upstreams.clone(),
            allow_public: Some(gate(&avm.allow_public)),
            allow_cache_upstream: Some(gate(&avm.allow_cache_upstream)),
            ..EgressConfig::default()
        }));

        let vm = or_cancelled(
            ctx,
            driver.start(VmConfig {
                kernel_path: self.cfg.kernel_path.clone(),
                cpus: u32::try_from(self.custom_app_cpus()).unwrap_or(2),
                memory_bytes: u64::try_from(self.custom_app_memory_mb()).unwrap_or(0) << 20,
                drives,
                shares: shares.to_vec(),
                listeners: eg.listeners(),
                ..VmConfig::default()
            }),
        )
        .await
        .map_err(|e| io::Error::other(format!("boot custom app VM: {e}")))?;

        let client = vm.client();
        self.trust_new_vm(&client).await;
        let nix_files: Vec<FileWrite> = self
            .nix_conf_file_write()
            .into_iter()
            .chain(self.nix_registry_file_write())
            .collect();
        if !nix_files.is_empty() {
            let _ = or_cancelled(ctx, async {
                client.write_files(nix_files).await.map_err(guest_err)
            })
            .await;
        }
        if !shares.is_empty()
            && let Err(e) = mount_custom_app_virtio_shares(ctx, &vm, shares).await
        {
            stop_custom_app_resources(&CancellationToken::new(), Some(vm), Some(eg)).await;
            return Err(io::Error::other(format!(
                "mount custom app host shares: {e}"
            )));
        }
        let _ = or_cancelled(ctx, async {
            client.start_nix_daemon().await.map_err(guest_err)
        })
        .await;
        Ok((vm, eg))
    }

    async fn stop_custom_app_vm(&self, ctx: &CancellationToken, avm: &Arc<CustomAppVm>) {
        let (vm, eg) = avm.st.lock().await.detach();
        stop_custom_app_resources(ctx, vm, eg).await;
    }

    fn schedule_custom_app_idle_pause(
        &self,
        avm: &Arc<CustomAppVm>,
        st: &mut AppVmState,
        delay: Duration,
    ) {
        st.cancel_timers();
        let generation = st.generation;
        let (b, avm) = (self.clone(), avm.clone());
        st.idle_pause_timer = Some(tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            b.balloon_and_pause_custom_app_vm(&avm, generation).await;
        }));
    }

    async fn balloon_and_pause_custom_app_vm(&self, avm: &Arc<CustomAppVm>, generation: u64) {
        let vm = {
            let mut st = avm.st.lock().await;
            if !st.idle_at(generation) {
                return;
            }
            st.idle_pause_timer = None;
            st.vm.clone()
        };
        let Some(vm) = vm else { return };

        let client = vm.client();
        let _ = within(Duration::from_secs(2), async {
            client.sync_and_drop_caches().await.map_err(guest_err)
        })
        .await;

        let idle_mb = self.idle_memory_mb();
        let mem_mb = self.custom_app_memory_mb();

        let mut st = avm.st.lock().await;
        if !st.idle_at(generation) {
            return;
        }
        if idle_mb < mem_mb {
            let _ = vm
                .set_memory_target(u64::try_from(idle_mb).unwrap_or(0) << 20)
                .await;
        }
        let can_pause = vm.can_pause();
        if can_pause && !self.cfg.pause_settle_delay.is_zero() {
            let (b, avm2, delay) = (self.clone(), avm.clone(), self.cfg.pause_settle_delay);
            st.pause_settle_timer = Some(tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                b.pause_custom_app_vm(&avm2, generation).await;
            }));
            return;
        }
        if can_pause {
            drop(st);
            self.pause_custom_app_vm(avm, generation).await;
        } else {
            let (b, avm2, ttl) = (self.clone(), avm.clone(), self.custom_app_idle_stop_ttl());
            st.idle_stop_timer = Some(tokio::spawn(async move {
                tokio::time::sleep(ttl).await;
                b.stop_custom_app_vm_if_idle(&avm2, generation).await;
            }));
        }
    }

    async fn pause_custom_app_vm(&self, avm: &Arc<CustomAppVm>, generation: u64) {
        let mut st = avm.st.lock().await;
        if !st.idle_at(generation) {
            return;
        }
        st.pause_settle_timer = None;
        let Some(vm) = st.vm.clone() else { return };
        if !vm.can_pause() {
            return;
        }
        if let Err(e) = within(Duration::from_secs(2), vm.pause()).await {
            tracing::warn!(app = %avm.app_id, err = %e, "microvm: pause idle custom app vm");
            return;
        }
        st.paused_at = Some(PausedAt::now());
        let (b, avm2, ttl) = (self.clone(), avm.clone(), self.custom_app_idle_stop_ttl());
        st.idle_stop_timer = Some(tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            b.stop_custom_app_vm_if_idle(&avm2, generation).await;
        }));
    }

    async fn stop_custom_app_vm_if_idle(&self, avm: &Arc<CustomAppVm>, generation: u64) {
        let (vm, eg) = {
            let mut st = avm.st.lock().await;
            if !st.idle_at(generation) {
                return;
            }
            // This is the timer that fired: leave it out of the abort.
            st.idle_stop_timer = None;
            st.detach()
        };
        stop_custom_app_resources(&CancellationToken::new(), vm, eg).await;
    }

    /// Starts a process in the app's VM, which stays leased until the process
    /// is closed.
    pub async fn start_app_vm_process(
        &self,
        ctx: &CancellationToken,
        req: VmExecRequest,
    ) -> io::Result<Box<dyn VmProcess>> {
        let (avm, vm) = self.acquire_custom_app_vm(ctx, &req.app).await?;

        let mut env: HashMap<String, String> = [
            ("HOME", HOME_PATH.to_string()),
            ("USER", "node".to_string()),
            ("LOGNAME", "node".to_string()),
            ("TMPDIR", "/tmp".to_string()),
            (
                "PATH",
                format!(
                    "{HOME_PATH}/.nix-profile/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
                ),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        self.apply_cache_env(&mut env);
        apply_trust_env(&self.cfg.extra_ca_certs, &mut env);
        env.extend(req.env);

        let files = req
            .files
            .into_iter()
            .map(|f| FileWrite {
                path: f.path,
                data: f.data,
                mode: if f.mode == 0 { 0o600 } else { f.mode },
                uid: 1000,
                gid: 1000,
            })
            .collect();

        let client = vm.client();
        let started = or_cancelled(ctx, async {
            client
                .start_exec(&ExecReq {
                    argv: req.argv,
                    env: env.into_iter().collect(),
                    dir: if req.dir.is_empty() {
                        WORKSPACE_PATH.to_string()
                    } else {
                        req.dir
                    },
                    uid: 1000,
                    gid: 1000,
                    files,
                    pids_limit: self.cfg.pids_limit,
                    ..ExecReq::default()
                })
                .await
                .map_err(guest_err)
        })
        .await;
        let mut rp = match started {
            Ok(rp) => rp,
            Err(e) => {
                self.release_custom_app_vm(&avm).await;
                return Err(e);
            }
        };
        let stdout = rp.take_stdout();
        let stderr = rp.take_stderr();
        let stdin = rp.stdin();
        Ok(Box::new(CustomAppVmProcess {
            b: self.clone(),
            avm,
            rp: Arc::new(rp),
            stdin: StdMutex::new(Some(stdin)),
            stdout: StdMutex::new(stdout),
            stderr: StdMutex::new(stderr),
            closed: AtomicBool::new(false),
        }))
    }

    /// Reads a file from the app's VM.
    pub async fn read_app_vm_file(
        &self,
        ctx: &CancellationToken,
        app: &VmAppSpec,
        guest_path: &str,
        limit: i64,
    ) -> io::Result<Vec<u8>> {
        let (avm, vm) = self.acquire_custom_app_vm(ctx, app).await?;
        let client = vm.client();
        let res = or_cancelled(ctx, async {
            client.read_file(guest_path, limit).await.map_err(guest_err)
        })
        .await;
        self.release_custom_app_vm(&avm).await;
        res
    }

    /// Removes paths inside the app's VM, when it has one.
    pub async fn unlink_app_vm_paths(
        &self,
        ctx: &CancellationToken,
        app: &VmAppSpec,
        paths: &[String],
        recursive: bool,
    ) -> io::Result<()> {
        let Some(avm) = self.lookup_custom_app_entry(app.app_id) else {
            return Ok(());
        };
        if avm.st.lock().await.vm.is_none() {
            return Ok(());
        }
        let (avm, vm) = self.acquire_custom_app_vm(ctx, app).await?;
        let client = vm.client();
        let res = or_cancelled(ctx, async {
            client
                .unlink_paths(paths.to_vec(), recursive)
                .await
                .map_err(guest_err)
        })
        .await;
        self.release_custom_app_vm(&avm).await;
        res
    }

    /// Applies the app's egress policy at once and stops an idle VM whose
    /// mounts changed (it reboots with the new ones on its next call).
    pub async fn sync_app_vm_policy(
        &self,
        ctx: &CancellationToken,
        app: &VmAppSpec,
    ) -> io::Result<()> {
        let Some(avm) = self.lookup_custom_app_entry(app.app_id) else {
            return Ok(());
        };
        avm.allow_public.store(app.allow_public, Ordering::Release);
        avm.allow_cache_upstream
            .store(app.allow_cache_upstream, Ordering::Release);

        let (_, mount_hash) = resolve_custom_app_mounts(&app.mounts)?;
        let old = {
            let mut st = avm.st.lock().await;
            let needs_restart =
                st.vm.is_some() && st.mount_hash != mount_hash && st.active_calls == 0;
            needs_restart.then(|| st.detach())
        };
        if let Some((vm, eg)) = old {
            stop_custom_app_resources(ctx, vm, eg).await;
        }
        Ok(())
    }

    /// The state and telemetry of the app's VM.
    pub async fn app_vm_status(&self, app_id: Uuid) -> VmStatus {
        let mut out = VmStatus {
            available: self.cfg.driver.is_some(),
            state: VmState::Stopped,
            ..VmStatus::default()
        };
        let Some(avm) = self.lookup_custom_app_entry(app_id) else {
            return out;
        };
        let st = avm.st.lock().await;
        out.active_calls = st.active_calls;
        out.mount_count = st.mount_count;
        out.allow_public = avm.allow_public.load(Ordering::Acquire);
        if st.vm.is_none() {
            return out;
        }
        match st.paused_at {
            Some(p) => {
                out.state = VmState::Paused;
                out.paused_at = Some(p.wall);
            }
            None => out.state = VmState::Running,
        }
        out.booted_at = st.booted_at.map(|t| t.wall);
        out.last_used_at = st.last_used_at.map(|t| t.wall);
        out
    }

    /// Stops the app's VM, keeping its workspace disk.
    pub async fn stop_app_vm(&self, ctx: &CancellationToken, app_id: Uuid) -> io::Result<()> {
        if let Some(avm) = self.lookup_custom_app_entry(app_id) {
            self.stop_custom_app_vm(ctx, &avm).await;
        }
        Ok(())
    }

    /// Stops any VM the app has and boots a fresh one.
    pub async fn restart_app_vm(&self, ctx: &CancellationToken, app: &VmAppSpec) -> io::Result<()> {
        self.stop_app_vm(ctx, app.app_id).await?;
        let (avm, _) = self.acquire_custom_app_vm(ctx, app).await?;
        self.release_custom_app_vm(&avm).await;
        Ok(())
    }

    /// Stops the app's VM and removes its on-disk state.
    pub async fn delete_app_vm(&self, ctx: &CancellationToken, app_id: Uuid) -> io::Result<()> {
        let avm = self.custom_apps().remove(&app_id);
        if let Some(avm) = avm {
            self.stop_custom_app_vm(ctx, &avm).await;
        }
        if let Ok(dir) = self.custom_app_dir(app_id) {
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }

    /// An idle, running app VM pauses soon after its window closes.
    pub async fn notify_app_window_closed(&self, app_id: Uuid) {
        let Some(avm) = self.lookup_custom_app_entry(app_id) else {
            return;
        };
        let mut st = avm.st.lock().await;
        if st.vm.is_none() || st.active_calls != 0 || st.paused_at.is_some() {
            return;
        }
        let delay = DEFAULT_CUSTOM_APP_WINDOW_CLOSE_LAG.min(self.custom_app_idle_pause_delay());
        self.schedule_custom_app_idle_pause(&avm, &mut st, delay);
    }

    /// Attaches the host-side HTTP RPC broker served to Custom App VMs at
    /// `http://app-rpc.vesper.internal/rpc`, including to running ones.
    pub async fn set_app_rpc_handler(&self, h: Option<Router>) {
        *self
            .st
            .custom_app_rpc
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = h.clone();
        let vms: Vec<Arc<CustomAppVm>> = self.custom_apps().values().cloned().collect();
        for avm in vms {
            let eg = avm.st.lock().await.egress.clone();
            if let Some(eg) = eg {
                eg.set_app_rpc_handler(h.clone());
            }
        }
    }

    fn custom_app_rpc_handler(&self) -> Option<Router> {
        self.st
            .custom_app_rpc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Stops every app VM and forgets the entries.
    pub(crate) async fn cleanup_custom_apps(&self, ctx: &CancellationToken) {
        let list: Vec<Arc<CustomAppVm>> = self.custom_apps().drain().map(|(_, v)| v).collect();
        for avm in list {
            self.stop_custom_app_vm(ctx, &avm).await;
        }
    }
}

struct CustomAppVmProcess {
    b: MicroVm,
    avm: Arc<CustomAppVm>,
    rp: Arc<vesper_guest_proto::RemoteProcess<Box<dyn ByteStream>>>,
    stdin: StdMutex<Option<vesper_guest_proto::RemoteStdin<Box<dyn ByteStream>>>>,
    stdout: StdMutex<Option<DuplexStream>>,
    stderr: StdMutex<Option<DuplexStream>>,
    closed: AtomicBool,
}

fn take_slot<T>(m: &StdMutex<Option<T>>) -> Option<T> {
    m.lock().unwrap_or_else(|e| e.into_inner()).take()
}

impl VmProcess for CustomAppVmProcess {
    fn take_stdin(&self) -> Option<ProcessWriter> {
        take_slot(&self.stdin).map(stdin_writer)
    }

    fn take_stdout(&self) -> Option<ProcessReader> {
        take_slot(&self.stdout).map(|s| Box::new(s) as ProcessReader)
    }

    fn take_stderr(&self) -> Option<ProcessReader> {
        take_slot(&self.stderr).map(|s| Box::new(s) as ProcessReader)
    }

    fn kill(&self, grace: Duration) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move { self.rp.kill(grace).await.map_err(guest_err) })
    }

    fn wait(&self) -> BoxFuture<'_, (i32, io::Result<()>)> {
        Box::pin(async move {
            let exit = match self.rp.wait().await {
                Ok(e) => e,
                Err(e) => return (0, Err(guest_err(e))),
            };
            let code = i32::try_from(exit.code).unwrap_or(-1);
            if exit.oom_killed {
                return (
                    code,
                    Err(io::Error::other("process killed by out-of-memory limit")),
                );
            }
            if !exit.error.is_empty() {
                return (code, Err(io::Error::other(exit.error)));
            }
            (code, Ok(()))
        })
    }

    fn close(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            if !self.closed.swap(true, Ordering::AcqRel) {
                self.rp.close();
                self.b.release_custom_app_vm(&self.avm).await;
            }
            Ok(())
        })
    }
}

impl VmBackend for MicroVm {
    fn start_app_vm_process<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        req: VmExecRequest,
    ) -> BoxFuture<'a, io::Result<Box<dyn VmProcess>>> {
        Box::pin(MicroVm::start_app_vm_process(self, ctx, req))
    }

    fn read_app_vm_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
        guest_path: &'a str,
        limit: i64,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(MicroVm::read_app_vm_file(self, ctx, app, guest_path, limit))
    }

    fn unlink_app_vm_paths<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
        paths: &'a [String],
        recursive: bool,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::unlink_app_vm_paths(
            self, ctx, app, paths, recursive,
        ))
    }

    fn sync_app_vm_policy<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::sync_app_vm_policy(self, ctx, app))
    }

    fn app_vm_status(&self, app_id: Uuid) -> BoxFuture<'_, VmStatus> {
        Box::pin(MicroVm::app_vm_status(self, app_id))
    }

    fn stop_app_vm<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app_id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::stop_app_vm(self, ctx, app_id))
    }

    fn restart_app_vm<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app: &'a VmAppSpec,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::restart_app_vm(self, ctx, app))
    }

    fn delete_app_vm<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        app_id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::delete_app_vm(self, ctx, app_id))
    }

    fn notify_app_window_closed(&self, app_id: Uuid) -> BoxFuture<'_, ()> {
        Box::pin(MicroVm::notify_app_window_closed(self, app_id))
    }
}

#[cfg(test)]
#[path = "microvm_customapp_tests.rs"]
mod tests;
