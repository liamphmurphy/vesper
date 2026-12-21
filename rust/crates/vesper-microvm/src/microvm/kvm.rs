//! Linux KVM microVM driver supporting Cloud Hypervisor and Firecracker.
//!
//! Speaks the hybrid Unix-socket vsock protocol shared by both VMMs:
//! - Outbound host-to-guest connections connect to `<vsock_sock>`, write
//!   `"CONNECT <port>\n"`, read `"OK <host_port>\n"`, and then use the raw
//!   stream directly.
//! - Inbound guest-to-host connections are accepted by binding Unix domain
//!   listeners at `<vsock_sock>_<port>` before launching the VMM.
//!
//! For `CloudHypervisor`, host directory shares (`VmConfig::shares`) are
//! served via `virtiofsd` sidecar processes and attached with `--fs`.

use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{Client, PORT_RPC};

use super::driver::{
    BoxFuture, ByteStream, Driver, GuestClient, VSockHandler, Vm, VmConfig, VmDialer,
};

/// Default boot timeout when [`VmConfig::boot_timeout`] is zero.
pub const DEFAULT_BOOT_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum serial console bytes retained per VM in memory for diagnostics.
const MAX_CONSOLE_BYTES: usize = 128 << 10;

/// Maximum length of the hybrid vsock `"OK ...\n"` response line.
const MAX_VSOCK_HANDSHAKE_LINE: usize = 256;

/// Default guest CID starting value (0=hypervisor, 1=loopback, 2=host).
pub const DEFAULT_BASE_CID: u32 = 3;

/// Supported Linux KVM microVM monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvmVmmKind {
    CloudHypervisor,
    Firecracker,
}

impl KvmVmmKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CloudHypervisor => "cloud-hypervisor",
            Self::Firecracker => "firecracker",
        }
    }

    pub fn default_bin_name(self) -> &'static str {
        self.as_str()
    }

    pub fn from_driver_name(name: &str) -> Option<Self> {
        match name {
            "cloud-hypervisor" => Some(Self::CloudHypervisor),
            "firecracker" => Some(Self::Firecracker),
            _ => None,
        }
    }
}

/// Configuration for [`KvmDriver`].
#[derive(Debug, Clone)]
pub struct KvmDriverConfig {
    pub vmm_kind: KvmVmmKind,
    pub vmm_bin: PathBuf,
    pub virtiofsd_bin: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub boot_timeout: Duration,
    /// Starting guest CID allocated monotonically per VM (clamped to `>= 3`).
    pub base_cid: u32,
    /// Path to the KVM character device (defaults to `/dev/kvm`).
    pub kvm_device: PathBuf,
}

impl KvmDriverConfig {
    pub fn new(
        vmm_kind: KvmVmmKind,
        vmm_bin: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            vmm_kind,
            vmm_bin: vmm_bin.into(),
            virtiofsd_bin: None,
            state_dir: state_dir.into(),
            boot_timeout: DEFAULT_BOOT_TIMEOUT,
            base_cid: DEFAULT_BASE_CID,
            kvm_device: PathBuf::from("/dev/kvm"),
        }
    }
}

/// Per-VM filesystem layout inside `KvmDriverConfig::state_dir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmRuntimeLayout {
    pub vm_dir: PathBuf,
    pub api_sock: PathBuf,
    pub vsock_sock: PathBuf,
    pub firecracker_config: PathBuf,
    pub cid: u32,
    /// `(tag, socket_path)` pairs matching `VmConfig::shares` order.
    pub virtiofs_sockets: Vec<(String, PathBuf)>,
}

impl VmRuntimeLayout {
    pub fn new(vm_dir: PathBuf, cid: u32, share_tags: &[String]) -> Self {
        let virtiofs_sockets = share_tags
            .iter()
            .enumerate()
            .map(|(i, tag)| (tag.clone(), vm_dir.join(format!("virtiofs-{i}.sock"))))
            .collect();
        Self {
            api_sock: vm_dir.join("api.sock"),
            vsock_sock: vm_dir.join("vsock.sock"),
            firecracker_config: vm_dir.join("firecracker-config.json"),
            vm_dir,
            cid,
            virtiofs_sockets,
        }
    }
}

/// Builds the CLI arguments for `cloud-hypervisor`.
pub fn build_cloud_hypervisor_args(cfg: &VmConfig, layout: &VmRuntimeLayout) -> Vec<String> {
    let cpus = cfg.cpus.max(1);
    let mem_mib = (cfg.memory_bytes.max(256 << 20)) >> 20;
    let mem_arg = if layout.virtiofs_sockets.is_empty() {
        format!("size={mem_mib}M")
    } else {
        // Cloud Hypervisor requires shared memory for vhost-user-fs (virtiofsd).
        format!("size={mem_mib}M,shared=on")
    };

    let mut args = vec![
        "--api-socket".to_owned(),
        layout.api_sock.to_string_lossy().into_owned(),
        "--kernel".to_owned(),
        cfg.kernel_path.to_string_lossy().into_owned(),
        "--cpus".to_owned(),
        format!("boot={cpus}"),
        "--memory".to_owned(),
        mem_arg,
    ];

    if !cfg.command_line.is_empty() {
        args.push("--cmdline".to_owned());
        args.push(cfg.command_line.clone());
    }

    if !cfg.drives.is_empty() {
        args.push("--disk".to_owned());
        for drive in &cfg.drives {
            let mut spec = format!("path={}", drive.path.to_string_lossy());
            if drive.read_only {
                spec.push_str(",readonly=on");
            }
            args.push(spec);
        }
    }

    if !layout.virtiofs_sockets.is_empty() {
        args.push("--fs".to_owned());
        for (tag, sock) in &layout.virtiofs_sockets {
            args.push(format!("tag={tag},socket={}", sock.to_string_lossy()));
        }
    }

    args.push("--vsock".to_owned());
    args.push(format!(
        "cid={},socket={}",
        layout.cid,
        layout.vsock_sock.to_string_lossy()
    ));
    args.push("--console".to_owned());
    args.push("off".to_owned());
    args.push("--serial".to_owned());
    args.push("tty".to_owned());

    args
}

/// Builds the JSON configuration document for `firecracker --config-file`.
pub fn build_firecracker_config(cfg: &VmConfig, layout: &VmRuntimeLayout) -> Value {
    let cpus = cfg.cpus.max(1);
    let mem_mib = (cfg.memory_bytes.max(256 << 20)) >> 20;
    let drives: Vec<Value> = cfg
        .drives
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            json!({
                "drive_id": format!("drive{idx}"),
                "path_on_host": d.path.to_string_lossy(),
                "is_root_device": idx == 0,
                "is_read_only": d.read_only,
            })
        })
        .collect();

    json!({
        "boot-source": {
            "kernel_image_path": cfg.kernel_path.to_string_lossy(),
            "boot_args": cfg.command_line,
        },
        "machine-config": {
            "vcpu_count": cpus,
            "mem_size_mib": mem_mib,
        },
        "drives": drives,
        "vsock": {
            "guest_cid": layout.cid,
            "uds_path": layout.vsock_sock.to_string_lossy(),
        },
    })
}

/// Builds the CLI arguments for `firecracker`.
pub fn build_firecracker_args(layout: &VmRuntimeLayout) -> Vec<String> {
    vec![
        "--api-sock".to_owned(),
        layout.api_sock.to_string_lossy().into_owned(),
        "--config-file".to_owned(),
        layout.firecracker_config.to_string_lossy().into_owned(),
    ]
}

/// Builds the CLI arguments for one `virtiofsd` sidecar instance.
pub fn build_virtiofsd_args(socket_path: &Path, host_dir: &Path) -> Vec<String> {
    vec![
        "--socket-path".to_owned(),
        socket_path.to_string_lossy().into_owned(),
        "--shared-dir".to_owned(),
        host_dir.to_string_lossy().into_owned(),
        "--sandbox".to_owned(),
        "none".to_owned(),
    ]
}

/// Connects to a guest vsock port through a Cloud Hypervisor / Firecracker
/// hybrid Unix domain socket (`"CONNECT <port>\n"` -> `"OK <id>\n"`).
pub async fn dial_hybrid_vsock(vsock_path: &Path, port: u32) -> io::Result<Box<dyn ByteStream>> {
    let mut stream = UnixStream::connect(vsock_path).await?;
    let cmd = format!("CONNECT {port}\n");
    stream.write_all(cmd.as_bytes()).await?;
    stream.flush().await?;

    // Read byte-by-byte up to '\n' so no post-handshake guest payload bytes
    // are consumed into a temporary read buffer.
    let mut line = Vec::with_capacity(32);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "microvm(kvm): vsock socket closed during CONNECT handshake",
            ));
        }
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() > MAX_VSOCK_HANDSHAKE_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "microvm(kvm): vsock handshake line too long",
            ));
        }
    }

    let resp = String::from_utf8_lossy(&line);
    let trimmed = resp.trim();
    if trimmed == "OK" || trimmed.starts_with("OK ") {
        Ok(Box::new(stream))
    } else {
        Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("microvm(kvm): vsock CONNECT {port} rejected: {trimmed}"),
        ))
    }
}

/// Computes the inbound Unix listener socket path (`<vsock_sock>_<port>`) used
/// by Cloud Hypervisor and Firecracker when the guest dials a host port.
pub fn inbound_vsock_socket_path(vsock_path: &Path, port: u32) -> PathBuf {
    let mut os = vsock_path.as_os_str().to_os_string();
    os.push(format!("_{port}"));
    PathBuf::from(os)
}

/// Binds `<vsock_sock>_<port>` Unix listeners for every entry in `listeners`
/// and spawns background accept loops cancelled by `cancel`.
pub async fn spawn_inbound_vsock_listeners(
    vsock_path: &Path,
    listeners: HashMap<u32, VSockHandler>,
    cancel: CancellationToken,
) -> io::Result<Vec<JoinHandle<()>>> {
    let mut bound: Vec<(PathBuf, UnixListener, VSockHandler)> = Vec::with_capacity(listeners.len());
    for (port, handler) in listeners {
        let sock_path = inbound_vsock_socket_path(vsock_path, port);
        if sock_path.exists() {
            let _ = std::fs::remove_file(&sock_path);
        }
        match UnixListener::bind(&sock_path) {
            Ok(listener) => bound.push((sock_path, listener, handler)),
            Err(err) => {
                // Clean up any sockets already bound before failing.
                for (p, _, _) in bound {
                    let _ = std::fs::remove_file(p);
                }
                return Err(err);
            }
        }
    }

    let mut handles = Vec::with_capacity(bound.len());
    for (sock_path, listener, handler) in bound {
        let cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    res = listener.accept() => {
                        match res {
                            Ok((stream, _addr)) => {
                                let h = Arc::clone(&handler);
                                tokio::spawn(async move {
                                    h(Box::new(stream));
                                });
                            }
                            Err(err) => {
                                tracing::debug!(
                                    path = %sock_path.display(),
                                    %err,
                                    "microvm(kvm): inbound vsock accept error"
                                );
                                break;
                            }
                        }
                    }
                }
            }
            let _ = std::fs::remove_file(&sock_path);
        });
        handles.push(handle);
    }

    Ok(handles)
}

/// Bounded ring buffer capturing guest serial console output.
#[derive(Default)]
struct ConsoleRingBuffer {
    buf: VecDeque<u8>,
}

impl ConsoleRingBuffer {
    fn push_slice(&mut self, data: &[u8]) {
        for &b in data {
            if self.buf.len() >= MAX_CONSOLE_BYTES {
                self.buf.pop_front();
            }
            self.buf.push_back(b);
        }
    }

    fn snapshot(&self) -> String {
        let (a, b) = self.buf.as_slices();
        let mut bytes = Vec::with_capacity(a.len() + b.len());
        bytes.extend_from_slice(a);
        bytes.extend_from_slice(b);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Checks whether a KVM device node (default `/dev/kvm`) is readable and writable.
pub fn check_kvm_device(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map(|_| ())
        .map_err(|err| {
            io::Error::new(
                err.kind(),
                format!(
                    "microvm(kvm): {} is not readable/writable: {err}",
                    path.display()
                ),
            )
        })
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn path_dirs_from_env() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default()
}

fn current_exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn find_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let cand = dir.join(name);
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    None
}

fn infer_vmm_kind(path: &Path) -> KvmVmmKind {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.to_ascii_lowercase().contains("firecracker"))
        .map_or(KvmVmmKind::CloudHypervisor, |_| KvmVmmKind::Firecracker)
}

/// Resolves the KVM VMM binary (`cloud-hypervisor` or `firecracker`) checking
/// an explicit path override, then `exe_dir` (for bundled Linux archives and
/// AppImages), then `path_dirs`.
pub fn resolve_vmm_bin(
    explicit: Option<&str>,
    exe_dir: Option<&Path>,
    path_dirs: &[PathBuf],
) -> Option<(KvmVmmKind, PathBuf)> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if is_executable(&p) {
                return Some((infer_vmm_kind(&p), p));
            }
        }
    }
    for kind in [KvmVmmKind::CloudHypervisor, KvmVmmKind::Firecracker] {
        if let Some(p) = resolve_preferred_vmm_bin(kind, exe_dir, path_dirs) {
            return Some((kind, p));
        }
    }
    None
}

/// Resolves a specific KVM VMM binary checking `exe_dir` before `path_dirs`.
pub fn resolve_preferred_vmm_bin(
    kind: KvmVmmKind,
    exe_dir: Option<&Path>,
    path_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let name = kind.default_bin_name();
    if let Some(dir) = exe_dir {
        let cand = dir.join(name);
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    find_in_dirs(name, path_dirs)
}

/// Resolves `virtiofsd` checking an explicit override, then `exe_dir`, then
/// `path_dirs`, then standard system libexec paths.
pub fn resolve_virtiofsd_bin(
    explicit: Option<&str>,
    exe_dir: Option<&Path>,
    path_dirs: &[PathBuf],
) -> Option<PathBuf> {
    resolve_virtiofsd_bin_with_fallbacks(
        explicit,
        exe_dir,
        path_dirs,
        &[
            "/usr/libexec/virtiofsd",
            "/usr/lib/virtiofsd",
            "/usr/lib/qemu/virtiofsd",
        ],
    )
}

fn resolve_virtiofsd_bin_with_fallbacks(
    explicit: Option<&str>,
    exe_dir: Option<&Path>,
    path_dirs: &[PathBuf],
    fallbacks: &[&str],
) -> Option<PathBuf> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if is_executable(&p) {
                return Some(p);
            }
        }
    }
    if let Some(dir) = exe_dir {
        let cand = dir.join("virtiofsd");
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    if let Some(p) = find_in_dirs("virtiofsd", path_dirs) {
        return Some(p);
    }
    for fallback in fallbacks {
        let p = PathBuf::from(fallback);
        if is_executable(&p) {
            return Some(p);
        }
    }
    None
}

fn resolve_vmm_bin_from_env(exe_dir: Option<&Path>) -> Option<(KvmVmmKind, PathBuf)> {
    let explicit = std::env::var("VESPER_KVM_BIN").ok();
    let path_dirs = path_dirs_from_env();
    resolve_vmm_bin(explicit.as_deref(), exe_dir, &path_dirs)
}

/// Resolves `virtiofsd` from `VESPER_VIRTIOFSD_BIN`, `exe_dir`, `PATH`, or
/// standard system paths.
pub fn resolve_virtiofsd_bin_from_env(exe_dir: Option<&Path>) -> Option<PathBuf> {
    let explicit = std::env::var("VESPER_VIRTIOFSD_BIN").ok();
    let path_dirs = path_dirs_from_env();
    resolve_virtiofsd_bin(explicit.as_deref(), exe_dir, &path_dirs)
}

/// Linux KVM [`Driver`] backed by Cloud Hypervisor or Firecracker.
pub struct KvmDriver {
    cfg: KvmDriverConfig,
    next_cid: AtomicU32,
}

impl KvmDriver {
    pub fn new(cfg: KvmDriverConfig) -> Self {
        let start_cid = cfg.base_cid.max(DEFAULT_BASE_CID);
        Self {
            cfg,
            next_cid: AtomicU32::new(start_cid),
        }
    }

    pub fn config(&self) -> &KvmDriverConfig {
        &self.cfg
    }

    /// Detects `/dev/kvm` availability and locates `cloud-hypervisor` or
    /// `firecracker` from `VESPER_KVM_BIN` or `PATH`.
    pub fn detect() -> io::Result<Self> {
        let state_dir = std::env::temp_dir().join("vesper-kvm");
        Self::detect_with_state_dir(state_dir)
    }

    /// Same as [`Self::detect`], with an explicit per-VM runtime state directory.
    pub fn detect_with_state_dir(state_dir: PathBuf) -> io::Result<Self> {
        let exe_dir = current_exe_dir();
        Self::detect_with_state_dir_and_exe_dir(state_dir, exe_dir.as_deref())
    }

    /// Same as [`Self::detect_with_state_dir`], checking `exe_dir` first for
    /// bundled `cloud-hypervisor`, `firecracker`, and `virtiofsd` binaries.
    pub fn detect_with_state_dir_and_exe_dir(
        state_dir: PathBuf,
        exe_dir: Option<&Path>,
    ) -> io::Result<Self> {
        check_kvm_device(Path::new("/dev/kvm"))?;
        let (vmm_kind, vmm_bin) = resolve_vmm_bin_from_env(exe_dir).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "microvm(kvm): neither cloud-hypervisor nor firecracker found (set VESPER_KVM_BIN, bundle beside vesper, or install on PATH)",
            )
        })?;
        let mut cfg = KvmDriverConfig::new(vmm_kind, vmm_bin, state_dir);
        cfg.virtiofsd_bin = resolve_virtiofsd_bin_from_env(exe_dir);
        Ok(Self::new(cfg))
    }

    fn allocate_cid(&self) -> u32 {
        self.next_cid.fetch_add(1, Ordering::Relaxed)
    }
}

impl Driver for KvmDriver {
    fn start(&self, cfg: VmConfig) -> BoxFuture<'_, io::Result<Arc<dyn Vm>>> {
        Box::pin(async move {
            if cfg.kernel_path.as_os_str().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "microvm(kvm): kernel_path is required",
                ));
            }
            if cfg.drives.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "microvm(kvm): at least one rootfs drive is required",
                ));
            }
            check_kvm_device(&self.cfg.kvm_device)?;
            if !is_executable(&self.cfg.vmm_bin) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "microvm(kvm): VMM binary {} not found or not executable",
                        self.cfg.vmm_bin.display()
                    ),
                ));
            }

            if !cfg.shares.is_empty() {
                match self.cfg.vmm_kind {
                    KvmVmmKind::Firecracker => {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "microvm(kvm): virtiofs shares require cloud-hypervisor (unsupported by firecracker)",
                        ));
                    }
                    KvmVmmKind::CloudHypervisor => {
                        let Some(ref bin) = self.cfg.virtiofsd_bin else {
                            return Err(io::Error::new(
                                io::ErrorKind::NotFound,
                                "microvm(kvm): virtiofs shares require virtiofsd (set VESPER_VIRTIOFSD_BIN)",
                            ));
                        };
                        if !is_executable(bin) {
                            return Err(io::Error::new(
                                io::ErrorKind::NotFound,
                                format!(
                                    "microvm(kvm): virtiofsd binary {} not found or not executable",
                                    bin.display()
                                ),
                            ));
                        }
                    }
                }
            }

            let vm_id = uuid::Uuid::now_v7();
            let vm_dir = self.cfg.state_dir.join(format!("vm-{vm_id}"));
            std::fs::create_dir_all(&vm_dir)?;

            let share_tags: Vec<String> = cfg.shares.iter().map(|s| s.tag.clone()).collect();
            let cid = self.allocate_cid();
            let layout = VmRuntimeLayout::new(vm_dir.clone(), cid, &share_tags);

            let cancel = CancellationToken::new();
            let listener_tasks = match spawn_inbound_vsock_listeners(
                &layout.vsock_sock,
                cfg.listeners.clone(),
                cancel.clone(),
            )
            .await
            {
                Ok(tasks) => tasks,
                Err(err) => {
                    let _ = std::fs::remove_dir_all(&vm_dir);
                    return Err(err);
                }
            };

            // Start virtiofsd sidecar processes when Cloud Hypervisor has shares.
            let mut sidecars: Vec<Child> = Vec::new();
            if self.cfg.vmm_kind == KvmVmmKind::CloudHypervisor
                && let Some(ref virtiofsd_bin) = self.cfg.virtiofsd_bin
            {
                for (share, (_, sock_path)) in cfg.shares.iter().zip(&layout.virtiofs_sockets) {
                    let args = build_virtiofsd_args(sock_path, &share.host_dir);
                    let spawn_res = Command::new(virtiofsd_bin)
                        .args(&args)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true)
                        .spawn();
                    match spawn_res {
                        Ok(child) => sidecars.push(child),
                        Err(err) => {
                            cancel.cancel();
                            for mut sc in sidecars {
                                let _ = sc.start_kill();
                            }
                            let _ = std::fs::remove_dir_all(&vm_dir);
                            return Err(err);
                        }
                    }
                }
            }

            let vmm_args = match self.cfg.vmm_kind {
                KvmVmmKind::CloudHypervisor => build_cloud_hypervisor_args(&cfg, &layout),
                KvmVmmKind::Firecracker => {
                    let fc_cfg = build_firecracker_config(&cfg, &layout);
                    let raw = serde_json::to_vec_pretty(&fc_cfg)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                    if let Err(err) = std::fs::write(&layout.firecracker_config, raw) {
                        cancel.cancel();
                        for mut sc in sidecars {
                            let _ = sc.start_kill();
                        }
                        let _ = std::fs::remove_dir_all(&vm_dir);
                        return Err(err);
                    }
                    build_firecracker_args(&layout)
                }
            };

            let mut cmd = Command::new(&self.cfg.vmm_bin);
            cmd.args(&vmm_args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut vmm_child = match cmd.spawn() {
                Ok(child) => child,
                Err(err) => {
                    cancel.cancel();
                    for mut sc in sidecars {
                        let _ = sc.start_kill();
                    }
                    let _ = std::fs::remove_dir_all(&vm_dir);
                    return Err(err);
                }
            };

            let console = Arc::new(StdMutex::new(ConsoleRingBuffer::default()));
            let mut console_tasks = Vec::new();
            if let Some(mut stdout) = vmm_child.stdout.take() {
                let console_ref = Arc::clone(&console);
                console_tasks.push(tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = stdout.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        console_ref
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_slice(&buf[..n]);
                    }
                }));
            }
            if let Some(mut stderr) = vmm_child.stderr.take() {
                let console_ref = Arc::clone(&console);
                console_tasks.push(tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = stderr.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        console_ref
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_slice(&buf[..n]);
                    }
                }));
            }

            let vm = Arc::new(KvmVm {
                inner: Arc::new(KvmVmInner {
                    layout,
                    vmm_child: AsyncMutex::new(Some(vmm_child)),
                    sidecars: AsyncMutex::new(sidecars),
                    console,
                    cancel,
                    listener_tasks: StdMutex::new(listener_tasks),
                    console_tasks: StdMutex::new(console_tasks),
                    stopped: AtomicBool::new(false),
                }),
            });

            Ok(vm as Arc<dyn Vm>)
        })
    }
}

struct KvmVmInner {
    layout: VmRuntimeLayout,
    vmm_child: AsyncMutex<Option<Child>>,
    sidecars: AsyncMutex<Vec<Child>>,
    console: Arc<StdMutex<ConsoleRingBuffer>>,
    cancel: CancellationToken,
    listener_tasks: StdMutex<Vec<JoinHandle<()>>>,
    console_tasks: StdMutex<Vec<JoinHandle<()>>>,
    stopped: AtomicBool,
}

impl Drop for KvmVmInner {
    fn drop(&mut self) {
        self.cancel.cancel();
        for task in self
            .listener_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            task.abort();
        }
        for task in self
            .console_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            task.abort();
        }
        if let Ok(mut guard) = self.vmm_child.try_lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.start_kill();
        }
        if let Ok(mut guard) = self.sidecars.try_lock() {
            for mut sc in guard.drain(..) {
                let _ = sc.start_kill();
            }
        }
        let _ = std::fs::remove_dir_all(&self.layout.vm_dir);
    }
}

/// A running Linux KVM microVM instance.
pub struct KvmVm {
    inner: Arc<KvmVmInner>,
}

impl KvmVm {
    pub fn layout(&self) -> &VmRuntimeLayout {
        &self.inner.layout
    }
}

impl Vm for KvmVm {
    fn client(&self) -> GuestClient {
        let inner = Arc::clone(&self.inner);
        Client::new(VmDialer::new(move || {
            let inner = Arc::clone(&inner);
            async move {
                if inner.stopped.load(Ordering::Acquire) {
                    return Err(io::Error::other("microvm(kvm): vm stopped"));
                }
                dial_hybrid_vsock(&inner.layout.vsock_sock, PORT_RPC).await
            }
        }))
    }

    fn dial_vsock(&self, port: u32) -> BoxFuture<'_, io::Result<Box<dyn ByteStream>>> {
        Box::pin(async move {
            if self.inner.stopped.load(Ordering::Acquire) {
                return Err(io::Error::other("microvm(kvm): vm stopped"));
            }
            dial_hybrid_vsock(&self.inner.layout.vsock_sock, port).await
        })
    }

    fn set_memory_target(&self, _bytes: u64) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn console_output(&self) -> BoxFuture<'_, String> {
        Box::pin(async move {
            self.inner
                .console
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot()
        })
    }

    fn stop(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            self.inner.stopped.store(true, Ordering::Release);
            self.inner.cancel.cancel();

            // Gracefully terminate the VMM process, falling back to SIGKILL.
            let child_opt = self.inner.vmm_child.lock().await.take();
            if let Some(mut child) = child_opt {
                #[cfg(unix)]
                if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
                    // SAFETY: kill(2) with SIGTERM on a live child PID.
                    let _ = unsafe { libc::kill(pid, libc::SIGTERM) };
                }
                if tokio::time::timeout(Duration::from_secs(2), child.wait())
                    .await
                    .is_err()
                {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                }
            }

            // Terminate virtiofsd sidecar processes.
            let sidecars: Vec<Child> = self.inner.sidecars.lock().await.drain(..).collect();
            for mut sc in sidecars {
                let _ = sc.kill().await;
                let _ = sc.wait().await;
            }

            // Abort background tasks (extracting handles without holding lock across .await).
            let listener_handles: Vec<JoinHandle<()>> = self
                .inner
                .listener_tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .collect();
            for handle in listener_handles {
                handle.abort();
                let _ = handle.await;
            }

            let console_handles: Vec<JoinHandle<()>> = self
                .inner
                .console_tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .collect();
            for handle in console_handles {
                handle.abort();
                let _ = handle.await;
            }

            let _ = std::fs::remove_dir_all(&self.inner.layout.vm_dir);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microvm::driver::{DriveSpec, VirtioFsSpec};

    fn sample_vm_config() -> VmConfig {
        VmConfig {
            kernel_path: PathBuf::from("/var/lib/vesper/vmlinux"),
            command_line: "console=ttyS0 root=/dev/vda ro".to_owned(),
            cpus: 4,
            memory_bytes: 2048 << 20,
            drives: vec![
                DriveSpec {
                    path: PathBuf::from("/var/lib/vesper/rootfs.erofs"),
                    read_only: true,
                },
                DriveSpec {
                    path: PathBuf::from("/var/lib/vesper/workspace.img"),
                    read_only: false,
                },
            ],
            shares: vec![VirtioFsSpec {
                tag: "workspace".to_owned(),
                host_dir: PathBuf::from("/srv/ws"),
                read_only: false,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn cloud_hypervisor_args_include_drives_shares_memory_cpus_cmdline_vsock() {
        let cfg = sample_vm_config();
        let layout = VmRuntimeLayout::new(PathBuf::from("/tmp/vm-1"), 7, &["workspace".to_owned()]);
        let args = build_cloud_hypervisor_args(&cfg, &layout);

        assert!(
            args.windows(2)
                .any(|w| w == ["--api-socket", "/tmp/vm-1/api.sock"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--kernel", "/var/lib/vesper/vmlinux"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--cmdline", "console=ttyS0 root=/dev/vda ro"])
        );
        assert!(args.windows(2).any(|w| w == ["--cpus", "boot=4"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--memory", "size=2048M,shared=on"])
        );
        assert!(
            args.iter()
                .any(|a| a == "path=/var/lib/vesper/rootfs.erofs,readonly=on")
        );
        assert!(
            args.iter()
                .any(|a| a == "path=/var/lib/vesper/workspace.img")
        );
        assert!(
            args.iter()
                .any(|a| a == "tag=workspace,socket=/tmp/vm-1/virtiofs-0.sock")
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--vsock", "cid=7,socket=/tmp/vm-1/vsock.sock"])
        );
    }

    #[test]
    fn cloud_hypervisor_args_without_shares_omit_shared_memory_and_fs() {
        let mut cfg = sample_vm_config();
        cfg.shares.clear();
        let layout = VmRuntimeLayout::new(PathBuf::from("/tmp/vm-2"), 3, &[]);
        let args = build_cloud_hypervisor_args(&cfg, &layout);
        assert!(args.windows(2).any(|w| w == ["--memory", "size=2048M"]));
        assert!(!args.iter().any(|a| a == "--fs"));
    }

    #[test]
    fn firecracker_config_and_args_match_schema() {
        let mut cfg = sample_vm_config();
        cfg.shares.clear();
        let layout = VmRuntimeLayout::new(PathBuf::from("/tmp/vm-fc"), 11, &[]);
        let fc = build_firecracker_config(&cfg, &layout);
        assert_eq!(
            fc["boot-source"]["kernel_image_path"],
            "/var/lib/vesper/vmlinux"
        );
        assert_eq!(
            fc["boot-source"]["boot_args"],
            "console=ttyS0 root=/dev/vda ro"
        );
        assert_eq!(fc["machine-config"]["vcpu_count"], 4);
        assert_eq!(fc["machine-config"]["mem_size_mib"], 2048);
        assert_eq!(fc["drives"][0]["drive_id"], "drive0");
        assert_eq!(fc["drives"][0]["is_root_device"], true);
        assert_eq!(fc["drives"][0]["is_read_only"], true);
        assert_eq!(fc["drives"][1]["drive_id"], "drive1");
        assert_eq!(fc["drives"][1]["is_root_device"], false);
        assert_eq!(fc["drives"][1]["is_read_only"], false);
        assert_eq!(fc["vsock"]["guest_cid"], 11);
        assert_eq!(fc["vsock"]["uds_path"], "/tmp/vm-fc/vsock.sock");

        let args = build_firecracker_args(&layout);
        assert_eq!(
            args,
            vec![
                "--api-sock",
                "/tmp/vm-fc/api.sock",
                "--config-file",
                "/tmp/vm-fc/firecracker-config.json",
            ]
        );
    }

    #[tokio::test]
    async fn hybrid_vsock_dial_handshake_and_bidirectional_echo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("vsock.sock");
        let listener = UnixListener::bind(&sock_path).expect("bind mock vsock");

        let server = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.expect("accept");
            let mut line = Vec::new();
            let mut b = [0u8; 1];
            loop {
                conn.read_exact(&mut b).await.expect("read byte");
                if b[0] == b'\n' {
                    break;
                }
                line.push(b[0]);
            }
            assert_eq!(String::from_utf8_lossy(&line), "CONNECT 1024");
            conn.write_all(b"OK 42001\n").await.expect("write OK");
            // Echo bidirectional payload immediately after handshake.
            let mut payload = [0u8; 11];
            conn.read_exact(&mut payload).await.expect("read payload");
            assert_eq!(&payload, b"hello-guest");
            conn.write_all(b"hello-host!").await.expect("write reply");
        });

        let mut stream = dial_hybrid_vsock(&sock_path, 1024)
            .await
            .expect("dial vsock");
        stream.write_all(b"hello-guest").await.expect("write");
        let mut reply = [0u8; 11];
        stream.read_exact(&mut reply).await.expect("read");
        assert_eq!(&reply, b"hello-host!");

        server.await.expect("server join");
    }

    #[tokio::test]
    async fn hybrid_vsock_dial_rejects_non_ok_response() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("vsock.sock");
        let listener = UnixListener::bind(&sock_path).expect("bind mock vsock");

        let server = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 32];
            let _ = conn.read(&mut buf).await;
            let _ = conn.write_all(b"ERR refused\n").await;
        });

        let err = dial_hybrid_vsock(&sock_path, 9999)
            .await
            .err()
            .expect("expected refusal");
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
        assert!(err.to_string().contains("ERR refused"), "{err}");

        server.await.expect("server join");
    }

    #[tokio::test]
    async fn inbound_vsock_listener_dispatches_handler_and_stops_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vsock_path = dir.path().join("vsock.sock");
        let cancel = CancellationToken::new();

        let mut listeners: HashMap<u32, VSockHandler> = HashMap::new();
        listeners.insert(
            5000,
            Arc::new(|mut conn| {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4];
                    if conn.read_exact(&mut buf).await.is_ok() {
                        let _ = conn.write_all(&buf).await;
                    }
                });
            }),
        );

        let handles = spawn_inbound_vsock_listeners(&vsock_path, listeners, cancel.clone())
            .await
            .expect("spawn listeners");
        assert_eq!(handles.len(), 1);

        let inbound_path = inbound_vsock_socket_path(&vsock_path, 5000);
        assert!(inbound_path.exists());

        let mut client = UnixStream::connect(&inbound_path)
            .await
            .expect("connect inbound");
        client.write_all(b"pong").await.expect("write");
        let mut out = [0u8; 4];
        client.read_exact(&mut out).await.expect("read");
        assert_eq!(&out, b"pong");

        cancel.cancel();
        for h in handles {
            h.await.expect("join listener");
        }
        assert!(!inbound_path.exists(), "socket removed on shutdown");
    }

    #[tokio::test]
    async fn start_errors_gracefully_when_kvm_or_vmm_bin_missing() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Missing /dev/kvm device.
        let mut cfg = KvmDriverConfig::new(
            KvmVmmKind::CloudHypervisor,
            "/bin/sh",
            dir.path().join("state"),
        );
        cfg.kvm_device = dir.path().join("nonexistent-kvm");
        let driver = KvmDriver::new(cfg);
        let mut vm_cfg = sample_vm_config();
        vm_cfg.shares.clear();
        let err = driver
            .start(vm_cfg.clone())
            .await
            .err()
            .expect("missing kvm device");
        assert!(err.to_string().contains("nonexistent-kvm"), "{err}");

        // Existing readable/writable dummy device, but missing VMM binary.
        let dummy_kvm = dir.path().join("dummy-kvm");
        std::fs::write(&dummy_kvm, b"").expect("dummy kvm");
        let mut cfg2 = KvmDriverConfig::new(
            KvmVmmKind::CloudHypervisor,
            dir.path().join("no-such-vmm"),
            dir.path().join("state2"),
        );
        cfg2.kvm_device = dummy_kvm;
        let driver2 = KvmDriver::new(cfg2);
        let err2 = driver2.start(vm_cfg).await.err().expect("missing vmm bin");
        assert_eq!(err2.kind(), io::ErrorKind::NotFound);
        assert!(err2.to_string().contains("no-such-vmm"), "{err2}");
    }

    #[cfg(unix)]
    fn write_exec(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, b"#!/bin/sh\n").expect("write stub");
        let mut perms = std::fs::metadata(path).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).expect("chmod");
    }

    #[cfg(unix)]
    #[test]
    fn resolve_vmm_bin_prefers_explicit_then_exe_dir_then_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe_dir = dir.path().join("bin");
        let path_dir = dir.path().join("path");
        let explicit_fc = dir.path().join("custom-firecracker");
        std::fs::create_dir_all(&exe_dir).expect("mkdir exe_dir");
        std::fs::create_dir_all(&path_dir).expect("mkdir path_dir");

        let path_ch = path_dir.join("cloud-hypervisor");
        write_exec(&path_ch);
        assert_eq!(
            resolve_vmm_bin(None, Some(&exe_dir), std::slice::from_ref(&path_dir)),
            Some((KvmVmmKind::CloudHypervisor, path_ch.clone()))
        );

        let sibling_ch = exe_dir.join("cloud-hypervisor");
        std::fs::write(&sibling_ch, b"not-exec").expect("write non-exec");
        // Non-executable sibling is skipped in favor of PATH.
        assert_eq!(
            resolve_vmm_bin(None, Some(&exe_dir), std::slice::from_ref(&path_dir)),
            Some((KvmVmmKind::CloudHypervisor, path_ch))
        );

        write_exec(&sibling_ch);
        assert_eq!(
            resolve_vmm_bin(None, Some(&exe_dir), std::slice::from_ref(&path_dir)),
            Some((KvmVmmKind::CloudHypervisor, sibling_ch))
        );

        let sibling_fc = exe_dir.join("firecracker");
        write_exec(&sibling_fc);
        assert_eq!(
            resolve_preferred_vmm_bin(
                KvmVmmKind::Firecracker,
                Some(&exe_dir),
                std::slice::from_ref(&path_dir)
            ),
            Some(sibling_fc)
        );

        write_exec(&explicit_fc);
        assert_eq!(
            resolve_vmm_bin(
                explicit_fc.to_str(),
                Some(&exe_dir),
                std::slice::from_ref(&path_dir)
            ),
            Some((KvmVmmKind::Firecracker, explicit_fc))
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_virtiofsd_bin_prefers_explicit_then_exe_dir_then_path_then_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe_dir = dir.path().join("bin");
        let path_dir = dir.path().join("path");
        let fb_dir = dir.path().join("libexec");
        let explicit = dir.path().join("custom-virtiofsd");
        std::fs::create_dir_all(&exe_dir).expect("mkdir exe_dir");
        std::fs::create_dir_all(&path_dir).expect("mkdir path_dir");
        std::fs::create_dir_all(&fb_dir).expect("mkdir fb_dir");

        let fb_bin = fb_dir.join("virtiofsd");
        write_exec(&fb_bin);
        let fb_str = fb_bin.to_str().expect("utf8");
        assert_eq!(
            resolve_virtiofsd_bin_with_fallbacks(
                None,
                Some(&exe_dir),
                std::slice::from_ref(&path_dir),
                &[fb_str],
            ),
            Some(fb_bin.clone())
        );

        let path_bin = path_dir.join("virtiofsd");
        write_exec(&path_bin);
        assert_eq!(
            resolve_virtiofsd_bin_with_fallbacks(
                None,
                Some(&exe_dir),
                std::slice::from_ref(&path_dir),
                &[fb_str],
            ),
            Some(path_bin)
        );

        let sibling = exe_dir.join("virtiofsd");
        write_exec(&sibling);
        assert_eq!(
            resolve_virtiofsd_bin_with_fallbacks(
                None,
                Some(&exe_dir),
                std::slice::from_ref(&path_dir),
                &[fb_str],
            ),
            Some(sibling)
        );

        write_exec(&explicit);
        assert_eq!(
            resolve_virtiofsd_bin_with_fallbacks(
                explicit.to_str(),
                Some(&exe_dir),
                std::slice::from_ref(&path_dir),
                &[fb_str],
            ),
            Some(explicit)
        );
    }
}
