//! Subcommands wired into the `vesper` CLI binary:
//! `runner`, `export`, `import`, `pack`, `doctor`, `local-harness`, `app`, and `app-import`.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use axum::response::IntoResponse as _;
use clap::{Args, Subcommand};
use serde::Serialize;
use tokio::io::AsyncReadExt as _;
use tokio_util::sync::CancellationToken;
use vesper_core::auth::hash_password;
use vesper_core::blob::{self, BlobError};
use vesper_core::config::{BlobConfig, Config};
use vesper_core::error::AppError;
use vesper_core::pgembed;
use vesper_core::secrets::SecretBox;
use vesper_desktop::paths::DesktopDirs;
use vesper_dev::packs::{ExistingInventory, Pack, SCHEMA_VERSION_V1};
use vesper_dev::transfer::{
    Exporter, Importer, Manifest, decrypt_archive_to_temp, inspect_archive_path, is_encrypted_file,
    key_fingerprint,
};
use vesper_http::{
    AppState, ApplicationServices, ApplicationServicesConfig, router as http_router, session,
};
use vesper_realtime::hub::Hub;
use vesper_runner::engine::backend::{Backend, Fake};
use vesper_runner::engine::bwrap::BwrapBackend;
use vesper_runner::engine::microvm_backend::{
    DEFAULT_CACHE_DROP_DELAY, DEFAULT_PAUSE_SETTLE_DELAY, MicroVm, MicroVmConfig,
};
use vesper_runner::engine::runner_lifecycle::{
    AttachmentStore, BackendCaps, Blobs, Config as RunnerConfig, Runner,
};
use vesper_runner::microvm::driver::Driver;
use vesper_runner::microvm::kvm::{KvmDriver, KvmDriverConfig, KvmVmmKind, check_kvm_device};
use vesper_runner::microvm::{CacheStore, CacheStoreConfig, INTERNAL_API_HOST, VzDriver};
use vesper_runner::vmdeps::DEFAULT_NIXPKGS_REV;

use crate::commands::{Shutdown, connect};
use crate::companion_tls::CompanionTlsServer;
use crate::design_worker::{self, DesignWorkerProcess};
use crate::serve;
use crate::vz::{self, RootfsStatus, VzProcess};
use crate::workers::{AppWorkers, WorkerDeps};

// ---------------------------------------------------------------------------
// Argument structs
// ---------------------------------------------------------------------------

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct ExportArgs {
    /// Archive file to write, or "-" for stdout.
    #[arg(short = 'o', long = "output", value_name = "FILE|-")]
    pub output: String,
    /// Read backup encryption password from FILE (defaults to VESPER_BACKUP_PASSWORD).
    #[arg(long = "password-file", value_name = "FILE")]
    pub password_file: Option<PathBuf>,
    /// Write an unencrypted archive even if backup encryption is enabled.
    #[arg(long = "plaintext")]
    pub plaintext: bool,
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct ImportArgs {
    /// Discard rows the target already has instead of refusing.
    #[arg(long = "replace")]
    pub replace: bool,
    /// Import archive without SECRETS_KEY and clear stored secret ciphertexts.
    #[arg(long = "drop-secrets")]
    pub drop_secrets: bool,
    /// Read backup encryption password from FILE (defaults to VESPER_BACKUP_PASSWORD).
    #[arg(long = "password-file", value_name = "FILE")]
    pub password_file: Option<PathBuf>,
    /// Archive file path, unpacked export directory, or "-" for stdin.
    #[arg(value_name = "FILE|-")]
    pub archive: String,
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct PackArgs {
    #[command(subcommand)]
    pub command: PackCommand,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum PackCommand {
    /// Statically inspect a vesper-pack.json bundle for safety and validity.
    Inspect {
        /// Path to vesper-pack.json.
        #[arg(value_name = "PATH")]
        path: PathBuf,
    },
    /// Validate and install a vesper-pack.json bundle.
    Install {
        /// Path to vesper-pack.json.
        #[arg(value_name = "PATH")]
        path: PathBuf,
    },
    /// Export a starter vesper-pack/v1 bundle skeleton as JSON.
    Export {
        /// Output file path (defaults to stdout).
        #[arg(short = 'o', long = "out", value_name = "FILE")]
        out: Option<PathBuf>,
    },
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct DoctorArgs {
    /// Output diagnostic report as JSON.
    #[arg(long = "json")]
    pub json: bool,
    /// Optional safe repair action (reseed_defaults|sync_needs_you|run_heartbeat|refresh_network).
    #[arg(long = "repair", value_name = "ACTION")]
    pub repair: Option<String>,
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct AppArgs {
    /// Persistent Vesper desktop data directory.
    #[arg(long = "data-dir", env = "VESPER_APP_DATA_DIR", value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// Loopback listen address for Vesper app.
    #[arg(
        long = "addr",
        env = "VESPER_APP_ADDR",
        default_value = "127.0.0.1:8080",
        value_name = "HOST:PORT"
    )]
    pub addr: String,
    /// Optional TLS listen address for LAN/Tailscale companion devices (e.g. :8443).
    #[arg(
        long = "companion-addr",
        env = "VESPER_COMPANION_ADDR",
        value_name = "HOST:PORT"
    )]
    pub companion_addr: Option<String>,
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct AppImportArgs {
    /// Inspect backup archive manifest as JSON and exit.
    #[arg(long = "inspect")]
    pub inspect: bool,
    /// Persistent Vesper desktop data directory.
    #[arg(long = "data-dir", env = "VESPER_APP_DATA_DIR", value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// Import archive without SECRETS_KEY and clear stored secret ciphertexts.
    #[arg(long = "drop-secrets")]
    pub drop_secrets: bool,
    /// Read backup encryption password from FILE (defaults to VESPER_BACKUP_PASSWORD).
    #[arg(long = "password-file", value_name = "FILE")]
    pub password_file: Option<PathBuf>,
    /// Archive file (.zip / .vesper.enc) or unpacked export directory.
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn shutdown_token(shutdown: Shutdown) -> CancellationToken {
    let token = CancellationToken::new();
    let child = token.clone();
    tokio::spawn(async move {
        shutdown.wait().await;
        child.cancel();
    });
    token
}

fn read_backup_password(password_file: Option<&Path>) -> anyhow::Result<String> {
    if let Some(path) = password_file {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("read backup password file {}", path.display()))?;
        let pw = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(&raw);
        if pw.is_empty() {
            bail!("backup password file is empty");
        }
        return Ok(pw.to_string());
    }
    Ok(std::env::var("VESPER_BACKUP_PASSWORD").unwrap_or_default())
}

fn default_app_data_dir() -> PathBuf {
    DesktopDirs::resolve()
        .map(|d| d.data_dir)
        .unwrap_or_else(|_| PathBuf::from(".vesper-app"))
}

pub fn is_loopback_host_port(addr: &str) -> bool {
    let trimmed = addr.trim();
    let Some((host, port)) = trimmed.rsplit_once(':') else {
        return false;
    };
    if port.is_empty() || port.parse::<u16>().is_err() {
        return false;
    }
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

// ---------------------------------------------------------------------------
// `vesper runner`
// ---------------------------------------------------------------------------

struct BlobAdapter(Arc<blob::Store>);

fn map_blob_err(err: BlobError) -> AppError {
    match err {
        BlobError::NotFound => AppError::NotFound,
        other => AppError::Internal(Box::new(other)),
    }
}

impl Blobs for BlobAdapter {
    fn put<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        body: Vec<u8>,
        content_type: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>> {
        Box::pin(async move {
            let size = u64::try_from(body.len()).unwrap_or(u64::MAX);
            self.0
                .put(bucket, key, body.as_slice(), size, content_type)
                .await
                .map_err(map_blob_err)
        })
    }

    fn delete<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>> {
        Box::pin(async move { self.0.delete(bucket, key).await.map_err(map_blob_err) })
    }
}

impl AttachmentStore for BlobAdapter {
    fn delete<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>> {
        Box::pin(async move { self.0.delete(bucket, key).await.map_err(map_blob_err) })
    }

    fn get<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, AppError>> + Send + 'a>> {
        Box::pin(async move {
            let obj = self.0.get(bucket, key).await.map_err(map_blob_err)?;
            let mut buf = Vec::new();
            let read_res = if limit > 0 {
                obj.body.take(limit).read_to_end(&mut buf).await
            } else {
                let mut reader = obj.body;
                reader.read_to_end(&mut buf).await
            };
            read_res.map_err(|e| AppError::Internal(Box::new(e)))?;
            Ok(buf)
        })
    }
}

fn build_fake_backend(data_dir: PathBuf) -> Arc<Fake> {
    let mut bins = HashMap::new();
    if let Ok(b) = std::env::var("RUNNER_CLAUDE_BIN")
        && !b.trim().is_empty()
    {
        bins.insert("claude".to_string(), b);
    }
    if let Ok(b) = std::env::var("RUNNER_CODEX_BIN")
        && !b.trim().is_empty()
    {
        bins.insert("codex".to_string(), b);
    }
    if let Ok(b) = std::env::var("RUNNER_ANTIGRAVITY_BIN")
        && !b.trim().is_empty()
    {
        bins.insert("agy".to_string(), b);
    }
    Arc::new(Fake {
        dir: data_dir,
        bins,
        env: None,
    })
}

fn microvm_caps(mv: &Arc<MicroVm>) -> BackendCaps {
    BackendCaps {
        host_folders: Some(Arc::clone(mv) as _),
        spares: Some(Arc::clone(mv) as _),
        login_starter: Some(Arc::clone(mv) as _),
        dependency_cache_dir: mv.dependency_cache_dir().to_string(),
        services: Some(Arc::clone(mv) as _),
        docker_proxy: Some(Arc::clone(mv) as _),
        run_deps: Some(Arc::clone(mv) as _),
        batch_prewarm: Some(Arc::clone(mv) as _),
        cache_lru: Some(Arc::clone(mv) as _),
        playground: Some(Arc::clone(mv) as _),
        dev_workspace: Some(Arc::clone(mv) as _),
        run_pty: Some(Arc::clone(mv) as _),
        ..BackendCaps::default()
    }
}

async fn build_microvm_backend(
    cfg: &Config,
    vm_dir: &Path,
    data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    mcp_url: String,
    api_handler: Option<axum::Router>,
    api_upstream: String,
) -> anyhow::Result<(Arc<MicroVm>, Option<VzProcess>, PathBuf)> {
    let rootfs_path = vz::resolve_rootfs_path(&cfg.runner.rootfs_path, data_dir, exe_dir)
        .ok_or_else(|| anyhow!("microvm rootfs (agent-base.erofs) not found"))?;
    build_microvm_backend_with_rootfs(
        cfg,
        vm_dir,
        data_dir,
        exe_dir,
        rootfs_path,
        mcp_url,
        api_handler,
        api_upstream,
    )
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectedVmDriver {
    Vz,
    Kvm(Option<KvmVmmKind>),
}

fn select_vm_driver(vm_driver_cfg: &str, is_macos: bool) -> SelectedVmDriver {
    match vm_driver_cfg.trim().to_ascii_lowercase().as_str() {
        "vz" => SelectedVmDriver::Vz,
        "cloud-hypervisor" => SelectedVmDriver::Kvm(Some(KvmVmmKind::CloudHypervisor)),
        "firecracker" => SelectedVmDriver::Kvm(Some(KvmVmmKind::Firecracker)),
        "kvm" => SelectedVmDriver::Kvm(None),
        _ => {
            if is_macos {
                SelectedVmDriver::Vz
            } else {
                SelectedVmDriver::Kvm(None)
            }
        }
    }
}

fn build_kvm_driver(
    cfg: &Config,
    vm_dir: &Path,
    preferred: Option<KvmVmmKind>,
) -> anyhow::Result<Arc<dyn Driver>> {
    let state_dir = vm_dir.join("kvm");
    let explicit_bin = cfg.runner.kvm_bin.trim();
    let explicit_virtiofsd = {
        let s = cfg.runner.virtiofsd_bin.trim();
        (!s.is_empty()).then(|| PathBuf::from(s))
    };

    if !explicit_bin.is_empty() {
        check_kvm_device(Path::new("/dev/kvm"))?;
        let kind = preferred.unwrap_or_else(|| {
            if explicit_bin.to_ascii_lowercase().contains("firecracker") {
                KvmVmmKind::Firecracker
            } else {
                KvmVmmKind::CloudHypervisor
            }
        });
        let mut drv_cfg = KvmDriverConfig::new(kind, PathBuf::from(explicit_bin), state_dir);
        drv_cfg.virtiofsd_bin = explicit_virtiofsd;
        return Ok(Arc::new(KvmDriver::new(drv_cfg)));
    }

    let driver = KvmDriver::detect_with_state_dir(state_dir.clone())?;
    if let Some(want) = preferred
        && driver.config().vmm_kind != want
    {
        let mut drv_cfg = KvmDriverConfig::new(want, want.default_bin_name(), state_dir);
        drv_cfg.virtiofsd_bin =
            explicit_virtiofsd.or_else(|| driver.config().virtiofsd_bin.clone());
        return Ok(Arc::new(KvmDriver::new(drv_cfg)));
    }
    if let Some(vfs) = explicit_virtiofsd {
        let mut drv_cfg = driver.config().clone();
        drv_cfg.virtiofsd_bin = Some(vfs);
        return Ok(Arc::new(KvmDriver::new(drv_cfg)));
    }
    Ok(Arc::new(driver))
}

#[allow(clippy::too_many_arguments)]
async fn build_microvm_backend_with_rootfs(
    cfg: &Config,
    vm_dir: &Path,
    data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    rootfs_path: PathBuf,
    mcp_url: String,
    api_handler: Option<axum::Router>,
    api_upstream: String,
) -> anyhow::Result<(Arc<MicroVm>, Option<VzProcess>, PathBuf)> {
    let kernel_path = vz::resolve_kernel_path(&cfg.runner.kernel_path, data_dir, exe_dir)
        .ok_or_else(|| anyhow!("microvm kernel (vmlinux) not found"))?;

    let (driver, vz_proc): (Arc<dyn Driver>, Option<VzProcess>) = match select_vm_driver(
        &cfg.runner.vm_driver,
        cfg!(target_os = "macos"),
    ) {
        SelectedVmDriver::Vz => {
            let (socket_path, vz_proc) = if let Ok(sock) = std::env::var("VESPER_VZ_SOCKET")
                && !sock.trim().is_empty()
            {
                (PathBuf::from(sock.trim()), None)
            } else {
                let env_bin = std::env::var("VESPER_VZ_BIN").ok();
                let vz_bin = vz::resolve_vz_bin(env_bin.as_deref(), exe_dir).ok_or_else(
                        || {
                            anyhow!(
                                "vesper-vz helper binary not found (set VESPER_VZ_BIN or stage macos/staged/bin/vesper-vz)"
                            )
                        },
                    )?;
                let sock = vm_dir.join("vesper-vz.sock");
                let proc = VzProcess::spawn(&vz_bin, sock.clone()).await?;
                (sock, Some(proc))
            };
            (Arc::new(VzDriver::new(socket_path)), vz_proc)
        }
        SelectedVmDriver::Kvm(preferred) => {
            let drv = build_kvm_driver(cfg, vm_dir, preferred)?;
            (drv, None)
        }
    };
    let cache_store = CacheStore::new(CacheStoreConfig {
        dir: vm_dir.join("caches"),
        ..CacheStoreConfig::default()
    })
    .ok()
    .map(Arc::new);

    let mv = Arc::new(MicroVm::new(MicroVmConfig {
        driver: Some(driver),
        state_dir: vm_dir.to_path_buf(),
        kernel_path,
        rootfs_path: rootfs_path.clone(),
        host_workspaces: cfg.runner.host_workspaces.clone(),
        cpus: cfg.runner.cpus,
        memory_mb: cfg.runner.memory_mb,
        pids_limit: cfg.runner.pids_limit,
        warm_ttl: cfg.runner.warm_ttl,
        cache_drop_delay: DEFAULT_CACHE_DROP_DELAY,
        pause_settle_delay: DEFAULT_PAUSE_SETTLE_DELAY,
        spare_vms: usize::try_from(cfg.runner.spare_vms.max(0)).unwrap_or(0),
        mcp_url,
        api_handler,
        api_upstream,
        cache_store,
        nixpkgs_rev: DEFAULT_NIXPKGS_REV.to_string(),
        ..MicroVmConfig::default()
    }));
    Ok((mv, vz_proc, rootfs_path))
}

pub async fn run_runner(shutdown: Shutdown) -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let pool = connect(&cfg, shutdown.clone()).await?;
    let blobs = Arc::new(blob::Store::new(&cfg.blob));
    tokio::time::timeout(Duration::from_secs(60), blobs.ensure_buckets())
        .await
        .map_err(|_| anyhow!("context deadline exceeded"))??;

    let backend_name = std::env::var("RUNNER_BACKEND").unwrap_or_else(|_| "fake".to_string());
    let data_dir = std::env::var("RUNNER_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("vesper-runs"));
    let host_mcp_url = std::env::var("RUNNER_MCP_URL")
        .unwrap_or_else(|_| format!("{}/mcp", cfg.public_url.trim_end_matches('/')));
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    let mut vz_proc: Option<VzProcess> = None;
    let mut microvm_handle: Option<Arc<MicroVm>> = None;
    let mut caps = BackendCaps::default();
    let mcp_url: String;

    let backend: Arc<dyn Backend> = match backend_name.trim().to_ascii_lowercase().as_str() {
        "" | "fake" => {
            mcp_url = host_mcp_url.clone();
            let fake = build_fake_backend(data_dir);
            caps.turn_gate = Some(Arc::clone(&fake) as _);
            fake
        }
        "bwrap" => {
            if !BwrapBackend::is_available() {
                bail!("runner backend \"bwrap\" requested, but `bwrap` was not found on PATH");
            }
            mcp_url = host_mcp_url.clone();
            Arc::new(BwrapBackend::new(data_dir))
        }
        "microvm" => {
            mcp_url = std::env::var("RUNNER_MCP_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("http://{INTERNAL_API_HOST}/mcp"));
            let vm_dir = if cfg.runner.vm_dir.trim().is_empty() {
                data_dir.join("vm")
            } else {
                PathBuf::from(cfg.runner.vm_dir.trim())
            };
            let (mv, proc, _rootfs) = build_microvm_backend(
                &cfg,
                &vm_dir,
                None,
                exe_dir.as_deref(),
                mcp_url.clone(),
                None,
                cfg.public_url.clone(),
            )
            .await?;
            caps = microvm_caps(&mv);
            vz_proc = proc;
            microvm_handle = Some(Arc::clone(&mv));
            mv
        }
        "auto" => {
            let vm_dir = if cfg.runner.vm_dir.trim().is_empty() {
                data_dir.join("vm")
            } else {
                PathBuf::from(cfg.runner.vm_dir.trim())
            };
            let vm_mcp_url = std::env::var("RUNNER_MCP_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("http://{INTERNAL_API_HOST}/mcp"));
            match build_microvm_backend(
                &cfg,
                &vm_dir,
                None,
                exe_dir.as_deref(),
                vm_mcp_url.clone(),
                None,
                cfg.public_url.clone(),
            )
            .await
            {
                Ok((mv, proc, _rootfs)) => {
                    mcp_url = vm_mcp_url;
                    caps = microvm_caps(&mv);
                    vz_proc = proc;
                    microvm_handle = Some(Arc::clone(&mv));
                    mv
                }
                Err(vm_err) if cfg!(target_os = "linux") && BwrapBackend::is_available() => {
                    tracing::warn!(
                        err = %vm_err,
                        "microVM driver unavailable; falling back to rootless bwrap sandbox"
                    );
                    mcp_url = host_mcp_url.clone();
                    Arc::new(BwrapBackend::new(data_dir))
                }
                Err(vm_err) => {
                    return Err(vm_err.context(
                        "RUNNER_BACKEND=auto found no usable microVM driver or rootless bwrap sandbox",
                    ));
                }
            }
        }
        other => {
            bail!(
                "runner backend {other:?} is not supported (want \"fake\", \"bwrap\", \"microvm\", or \"auto\")"
            );
        }
    };

    let runner_id = std::env::var("RUNNER_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("runner-{}", uuid::Uuid::new_v4()));
    let max_concurrent = std::env::var("RUNNER_MAX_CONCURRENT")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(2);
    let repo_map = std::env::var("RUNNER_REPO_MAP")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let rcfg = RunnerConfig {
        id: runner_id.clone(),
        max_concurrent,
        mcp_url,
        host_mcp_url,
        grace: Duration::from_secs(30),
        log_bucket: "run-logs".to_string(),
        attachment_bucket: cfg.blob.artifact_bucket.clone(),
        version: cfg.version.clone(),
        chat_idle_ttl: cfg.runner.chat_idle_ttl,
        max_hold: cfg.runner.max_hold,
        max_hold_attempts: i32::try_from(cfg.runner.max_hold_attempts).unwrap_or(i32::MAX),
        repo_map,
        ..RunnerConfig::default()
    };

    let mut runner = Runner::new(rcfg, pool.clone(), backend);
    runner.caps = caps;
    if let Some(mv) = &microvm_handle {
        runner.host_git = Some(Arc::clone(mv) as _);
    }
    let blob_adapter = Arc::new(BlobAdapter(blobs));
    runner.blobs = Some(Arc::clone(&blob_adapter) as _);
    runner.attachments = Some(blob_adapter as _);
    runner.secret_box = SecretBox::new(cfg.secrets_key.trim())
        .ok()
        .flatten()
        .map(Arc::new);

    let runner = Arc::new(runner);
    tracing::info!(runner_id = %runner_id, backend = %backend_name, "runner starting");
    let cancel = shutdown_token(shutdown);
    let res = runner.run(cancel).await;
    if let Some(mv) = microvm_handle {
        let _ = mv.close().await;
    }
    if let Some(proc) = vz_proc {
        proc.stop().await;
    }
    pool.close().await;
    res.map_err(|e| anyhow!("{e}"))
}

// ---------------------------------------------------------------------------
// `vesper export`
// ---------------------------------------------------------------------------

pub async fn run_export(args: ExportArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let password = read_backup_password(args.password_file.as_deref())?;
    if args.plaintext && !password.is_empty() {
        bail!("export: --plaintext cannot be combined with a backup password");
    }
    let cfg = Config::from_env()?;
    let pool = tokio::select! {
        r = vesper_db::open(&cfg.database_url, Duration::from_secs(60)) => r?,
        () = shutdown.wait() => bail!("context canceled"),
    };

    let exporter = Exporter {
        pool: pool.clone(),
        blobs: blob::Store::new(&cfg.blob),
        app_version: cfg.version.clone(),
        secrets_key: cfg.secrets_key.clone(),
        known_buckets: cfg.blob.buckets.clone(),
    };

    let res: anyhow::Result<()> = if args.output == "-" {
        let mut stdout = io::stdout().lock();
        let _manifest = exporter
            .export_with_password(&mut stdout, &password)
            .await?;
        stdout.flush()?;
        Ok(())
    } else {
        let out_path = PathBuf::from(&args.output);
        let parent = out_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut tmp = tempfile::Builder::new()
            .prefix(".vesper-export-")
            .tempfile_in(parent)
            .with_context(|| format!("create temp file in {}", parent.display()))?;
        let manifest = exporter.export_with_password(&mut tmp, &password).await?;
        tmp.flush()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o600))?;
        }
        tmp.persist(&out_path)
            .map_err(|e| anyhow!("rename export to {}: {}", out_path.display(), e.error))?;
        let objects: usize = manifest.buckets.iter().map(|b| b.objects.len()).sum();
        tracing::info!(
            file = %out_path.display(),
            tables = manifest.tables.len(),
            buckets = manifest.buckets.len(),
            objects,
            schema_version = manifest.schema_version,
            encrypted = !password.is_empty(),
            "export written"
        );
        Ok(())
    };

    pool.close().await;
    res
}

// ---------------------------------------------------------------------------
// `vesper import`
// ---------------------------------------------------------------------------

pub async fn run_import(args: ImportArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let password = read_backup_password(args.password_file.as_deref())?;
    let cfg = Config::from_env()?;

    // No migrate here: the importer brings the schema to the archive's
    // version first, then upgrades it after the rows are in.
    let pool = tokio::select! {
        r = vesper_db::open(&cfg.database_url, Duration::from_secs(60)) => r?,
        () = shutdown.wait() => bail!("context canceled"),
    };

    let importer = Importer {
        pool: pool.clone(),
        blobs: blob::Store::new(&cfg.blob),
        secrets_key: cfg.secrets_key.clone(),
        replace: args.replace,
        drop_secrets: args.drop_secrets,
    };

    let start = Instant::now();
    let res: anyhow::Result<()> = if args.archive == "-" {
        let mut buf = Vec::new();
        io::stdin()
            .read_to_end(&mut buf)
            .context("import: read stdin")?;
        importer.import_bytes(&buf, &password).await?;
        Ok(())
    } else {
        let path = Path::new(&args.archive);
        if path.is_dir() {
            importer.import_dir(path).await?;
        } else {
            let data = fs::read(path)
                .with_context(|| format!("import: read archive {}", path.display()))?;
            importer.import_bytes(&data, &password).await?;
        }
        Ok(())
    };

    pool.close().await;
    res?;
    tracing::info!(took_ms = start.elapsed().as_millis(), "import finished");
    Ok(())
}

// ---------------------------------------------------------------------------
// `vesper pack`
// ---------------------------------------------------------------------------

pub fn run_pack(args: PackArgs) -> anyhow::Result<()> {
    match args.command {
        PackCommand::Inspect { path } => {
            let raw = fs::read(&path).with_context(|| format!("read pack {}", path.display()))?;
            let pack: Pack = serde_json::from_slice(&raw).context("parse pack JSON")?;
            let slug = pack.slug.clone();
            let report = vesper_dev::packs::inspect(pack, &ExistingInventory::default());
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.safe_to_install {
                bail!("pack {slug:?} failed static safety or validation inspection");
            }
            Ok(())
        }
        PackCommand::Install { path } => {
            let raw = fs::read(&path).with_context(|| format!("read pack {}", path.display()))?;
            let pack: Pack = serde_json::from_slice(&raw).context("parse pack JSON")?;
            let slug = pack.slug.clone();
            let report = vesper_dev::packs::inspect(pack, &ExistingInventory::default());
            if !report.safe_to_install {
                println!("{}", serde_json::to_string_pretty(&report)?);
                bail!("pack {slug:?} failed static safety or validation inspection");
            }
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        PackCommand::Export { out } => {
            let skeleton = Pack {
                schema_version: SCHEMA_VERSION_V1.to_string(),
                slug: "my-pack".to_string(),
                name: "My Vesper Pack".to_string(),
                version: "0.1.0".to_string(),
                description: "Declarative Vesper capability bundle".to_string(),
                ..Pack::default()
            };
            let json = serde_json::to_string_pretty(&skeleton)?;
            if let Some(path) = out {
                fs::write(&path, format!("{json}\n"))
                    .with_context(|| format!("write pack {}", path.display()))?;
            } else {
                println!("{json}");
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// `vesper doctor`
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct DoctorCheck {
    name: String,
    status: String,
    detail: String,
}

#[derive(Debug, Serialize)]
struct DoctorReport {
    ok: bool,
    checks: Vec<DoctorCheck>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<String>,
}

pub async fn run_doctor(args: DoctorArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let mut checks = Vec::new();
    let mut all_ok = true;

    // 1. Environment / Config check
    let cfg_res = Config::from_env();
    match &cfg_res {
        Ok(cfg) => {
            checks.push(DoctorCheck {
                name: "config".to_string(),
                status: "ok".to_string(),
                detail: format!("addr={}, public_url={}", cfg.addr, cfg.public_url),
            });
            // Secrets key check
            match SecretBox::new(&cfg.secrets_key) {
                Ok(Some(_)) => checks.push(DoctorCheck {
                    name: "secrets_key".to_string(),
                    status: "ok".to_string(),
                    detail: "configured".to_string(),
                }),
                Ok(None) => checks.push(DoctorCheck {
                    name: "secrets_key".to_string(),
                    status: "warn".to_string(),
                    detail: "SECRETS_KEY is not set; storing secrets is disabled".to_string(),
                }),
                Err(err) => {
                    all_ok = false;
                    checks.push(DoctorCheck {
                        name: "secrets_key".to_string(),
                        status: "error".to_string(),
                        detail: format!("invalid SECRETS_KEY: {err}"),
                    });
                }
            }
        }
        Err(err) => {
            all_ok = false;
            checks.push(DoctorCheck {
                name: "config".to_string(),
                status: "error".to_string(),
                detail: err.to_string(),
            });
        }
    }

    // 2. Database connectivity check
    if let Ok(db_url) = std::env::var("DATABASE_URL")
        && !db_url.trim().is_empty()
    {
        let db_check = tokio::select! {
            r = vesper_db::open(&db_url, Duration::from_secs(5)) => r,
            () = shutdown.wait() => bail!("context canceled"),
        };
        match db_check {
            Ok(pool) => {
                let ping: Result<(i32,), _> = sqlx::query_as("SELECT 1").fetch_one(&pool).await;
                pool.close().await;
                match ping {
                    Ok(_) => checks.push(DoctorCheck {
                        name: "database".to_string(),
                        status: "ok".to_string(),
                        detail: "connected".to_string(),
                    }),
                    Err(err) => {
                        all_ok = false;
                        checks.push(DoctorCheck {
                            name: "database".to_string(),
                            status: "error".to_string(),
                            detail: format!("query failed: {err}"),
                        });
                    }
                }
            }
            Err(err) => {
                all_ok = false;
                checks.push(DoctorCheck {
                    name: "database".to_string(),
                    status: "error".to_string(),
                    detail: format!("connection failed: {err}"),
                });
            }
        }
    } else {
        checks.push(DoctorCheck {
            name: "database".to_string(),
            status: "warn".to_string(),
            detail: "DATABASE_URL is not set".to_string(),
        });
    }

    // 3. Blob storage check
    if let Ok(cfg) = &cfg_res {
        let blob_dir = &cfg.blob.dir;
        if blob_dir.is_dir() {
            checks.push(DoctorCheck {
                name: "blobs".to_string(),
                status: "ok".to_string(),
                detail: format!("dir {}", blob_dir.display()),
            });
        } else {
            checks.push(DoctorCheck {
                name: "blobs".to_string(),
                status: "warn".to_string(),
                detail: format!("dir {} does not exist yet", blob_dir.display()),
            });
        }
    }

    // 4. Harness registry / local harness check
    let local_base = std::env::var("VESPER_LOCAL_BASE_URL").unwrap_or_default();
    checks.push(DoctorCheck {
        name: "harness".to_string(),
        status: "ok".to_string(),
        detail: if local_base.is_empty() {
            "built-in harnesses ready (claude, codex, antigravity, local)".to_string()
        } else {
            format!("local harness base_url={local_base}")
        },
    });

    let repair_msg = args.repair.as_deref().map(|action| {
        format!("repair action {action:?} acknowledged (no offline mutations needed)")
    });

    let report = DoctorReport {
        ok: all_ok,
        checks,
        repair: repair_msg,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        if let Some(msg) = &report.repair {
            println!("Repair: {msg}");
        }
        for c in &report.checks {
            println!("[{:5}] {}: {}", c.status, c.name, c.detail);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// `vesper local-harness`
// ---------------------------------------------------------------------------

pub async fn run_local_harness(args: Vec<String>, shutdown: Shutdown) -> anyhow::Result<()> {
    let cancel = shutdown_token(shutdown);
    let env_fn = |key: &str| std::env::var(key).unwrap_or_default();
    let mut stdout = io::stdout();
    vesper_harness::local::run_cli(&args, &env_fn, &mut stdout, &cancel)
        .await
        .map_err(|e| anyhow!("{e}"))
}

// ---------------------------------------------------------------------------
// `vesper app` & `vesper app-import`
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppRuntimeMetadata {
    url: String,
    database_url: String,
    pid: u32,
}

fn resolve_postgres_bin_dir(exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("VESPER_POSTGRES_BIN_DIR")
        && !raw.trim().is_empty()
    {
        return Some(PathBuf::from(raw.trim()));
    }
    if let Some(parent) = exe_dir.and_then(Path::parent) {
        let cand = parent.join("postgres").join("bin");
        if cand.join("postgres").is_file() {
            return Some(cand);
        }
    }
    None
}

pub async fn run_app(args: AppArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    // Security invariant: desktop mode never disables session cookies.
    if let Ok(v) = std::env::var("VESPER_NO_SIGNIN") {
        let t = v.trim();
        if !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false") {
            bail!(
                "vesper app refuses VESPER_NO_SIGNIN: authenticated browser sessions are required"
            );
        }
    }

    let secrets_key = std::env::var("SECRETS_KEY").unwrap_or_default();
    let box_opt = SecretBox::new(secrets_key.trim()).context("vesper app invalid SECRETS_KEY")?;
    if box_opt.is_none() {
        bail!("vesper app requires a 32-byte base64 SECRETS_KEY");
    }

    let data_dir = args.data_dir.clone().unwrap_or_else(default_app_data_dir);
    if data_dir.as_os_str().is_empty() {
        bail!("vesper app: data-dir is required");
    }
    if !is_loopback_host_port(&args.addr) {
        bail!("vesper app refuses non-loopback addr {:?}", args.addr);
    }

    for sub in ["postgres", "blobs", "images", "vm", "logs"] {
        fs::create_dir_all(data_dir.join(sub))
            .with_context(|| format!("create app dir {}", data_dir.join(sub).display()))?;
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    // Use explicit DATABASE_URL when provided (tests/external DB); otherwise
    // supervise the bundled PostgreSQL 17 cluster over a Unix socket.
    let mut pg_cluster: Option<pgembed::Cluster> = None;
    let db_url = if let Ok(url) = std::env::var("DATABASE_URL")
        && !url.trim().is_empty()
    {
        url.trim().to_string()
    } else {
        let pg_cfg = pgembed::Config {
            bin_dir: resolve_postgres_bin_dir(exe_dir.as_deref()),
            data_dir: data_dir.join("postgres"),
            database: "vesper".to_string(),
            user: "vesper".to_string(),
            log_path: Some(data_dir.join("logs").join("postgres.log")),
            ..pgembed::Config::default()
        };
        let cluster = pgembed::Cluster::start(pg_cfg)
            .await
            .context("embedded postgres")?;
        let dsn = cluster.dsn().to_string();
        pg_cluster = Some(cluster);
        dsn
    };

    let run_result = run_app_with_db(&args, &data_dir, exe_dir.as_deref(), &db_url, shutdown).await;

    if let Some(cluster) = pg_cluster
        && let Err(err) = cluster.stop(pgembed::STOP_GRACE).await
    {
        tracing::warn!(err = %err, "embedded postgres shutdown warning");
    }

    run_result
}

fn is_allowed_loopback_host(host: &str, port: u16) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}")
        || lower == format!("localhost:{port}")
        || lower == format!("[::1]:{port}")
}

/// Refuses requests whose `Host` header is not a loopback name for `port`,
/// mirroring `loopbackHostOnly` in `server/cmd/vesper/app.go`.
///
/// Applied ONLY to the outer `127.0.0.1` listener — NOT to the in-process
/// `MicroVm` router (`api.vesper.internal`) or the companion TLS listener.
fn wrap_loopback_host_only(router: axum::Router, port: u16) -> axum::Router {
    router.layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| async move {
            let host = req
                .headers()
                .get(axum::http::header::HOST)
                .and_then(|v| v.to_str().ok())
                .or_else(|| req.uri().authority().map(|a| a.as_str()))
                .unwrap_or("");
            if !is_allowed_loopback_host(host, port) {
                return (axum::http::StatusCode::MISDIRECTED_REQUEST, "unknown host")
                    .into_response();
            }
            next.run(req).await
        },
    ))
}

async fn run_app_with_db(
    args: &AppArgs,
    data_dir: &Path,
    exe_dir: Option<&Path>,
    db_url: &str,
    shutdown: Shutdown,
) -> anyhow::Result<()> {
    let mut cfg = Config::from_env()?;
    cfg.database_url = db_url.to_string();
    cfg.blob = BlobConfig {
        dir: data_dir.join("blobs"),
        artifact_bucket: cfg.blob.artifact_bucket.clone(),
        buckets: cfg.blob.buckets.clone(),
    };
    cfg.no_sign_in = false;

    let pool = connect(&cfg, shutdown.clone()).await?;
    let blobs = Arc::new(blob::Store::new(&cfg.blob));
    tokio::time::timeout(Duration::from_secs(60), blobs.ensure_buckets())
        .await
        .map_err(|_| anyhow!("context deadline exceeded"))??;

    let seed_opts = vesper_db::seed::Options {
        demo: false,
        user_name: cfg.local_user_name.clone(),
        user_email: cfg.local_user_email.clone(),
    };
    vesper_db::seed::run(&pool, &seed_opts, hash_password)
        .await
        .context("seed")?;

    // Seal onboarding claim immediately BEFORE opening the HTTP listener so
    // unauthenticated requests cannot claim the workspace.
    sqlx::query("UPDATE users SET claimed_at = COALESCE(claimed_at, now())")
        .execute(&pool)
        .await
        .context("seal local user claim")?;

    let listener = serve::bind(&args.addr).await?;
    let bound_addr = listener.local_addr()?;
    let base_url = format!("http://{bound_addr}");
    cfg.public_url = base_url.clone();
    cfg.web_url = base_url.clone();

    let meta = AppRuntimeMetadata {
        url: base_url.clone(),
        database_url: db_url.to_string(),
        pid: std::process::id(),
    };
    let meta_path = data_dir.join("runtime.json");
    let mut meta_bytes = serde_json::to_vec_pretty(&meta)?;
    meta_bytes.push(b'\n');
    fs::write(&meta_path, &meta_bytes).with_context(|| format!("write {}", meta_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&meta_path, fs::Permissions::from_mode(0o600));
    }

    let hub = Hub::new();
    let hub_task = tokio::spawn({
        let (hub, pool, stop) = (hub.clone(), pool.clone(), shutdown.clone());
        async move { hub.run(pool, stop.wait()).await }
    });

    let bg_cancel = shutdown_token(shutdown.clone());

    let design_worker_dir = design_worker::resolve_design_worker_dir(exe_dir);
    let mut design_worker: Option<DesignWorkerProcess> = None;
    if let Some(worker_dir) = &design_worker_dir {
        let token = design_worker::random_hex_16();
        let log_path = data_dir.join("logs").join("design-worker.log");
        match DesignWorkerProcess::start(worker_dir, exe_dir, token, Some(&log_path)).await {
            Ok(proc) => {
                tracing::info!(
                    url = %proc.url(),
                    port = proc.port(),
                    dir = %worker_dir.display(),
                    "design worker ready"
                );
                design_worker = Some(proc);
            }
            Err(err) => {
                tracing::warn!(
                    err = %err,
                    dir = %worker_dir.display(),
                    "design worker failed to start; continuing without design worker"
                );
            }
        }
    }

    let secret_box = SecretBox::new(cfg.secrets_key.trim())
        .ok()
        .flatten()
        .map(Arc::new);

    let services_cfg = ApplicationServicesConfig::new(pool.clone())
        .with_blobs(Some(Arc::clone(&blobs)))
        .with_secrets_key(secret_box.clone())
        .with_public_url(base_url.as_str())
        .with_data_dir(Some(data_dir.to_path_buf()))
        .with_artifact_bucket(cfg.blob.artifact_bucket.clone());
    let services = Arc::new(ApplicationServices::try_new(services_cfg)?);

    let mut state = AppState::new(
        pool.clone(),
        hub.clone(),
        Arc::clone(&blobs),
        cfg.version.as_str(),
    )
    .with_urls(base_url.as_str(), base_url.as_str())
    .with_services(services);
    state.anonymous_api = false;
    state.companion_enabled = args
        .companion_addr
        .as_deref()
        .is_some_and(|a| !a.trim().is_empty());

    let workers = AppWorkers::start(WorkerDeps {
        pool: pool.clone(),
        blobs: Arc::clone(&blobs),
        artifact_bucket: cfg.blob.artifact_bucket.clone(),
        data_dir: data_dir.to_path_buf(),
        secret_box: secret_box.clone(),
        runs: Arc::clone(&state.runs),
        pr_sync_interval_secs: cfg.pr_sync_interval_secs,
        memory_consolidate_interval_secs: cfg.memory_consolidate_interval_secs,
        cancel: bg_cancel.clone(),
    })
    .await;

    let local_leases = Arc::clone(&state.local_leases);
    let rootfs_status = Arc::new(RwLock::new(RootfsStatus::checking()));
    // Mount `/api/v1/system/vm-image` outside auth middleware so the native shell
    // can poll VM image readiness during startup (matching Go's `buildAppMux`).
    let api_router = vz::vm_image_router(Arc::clone(&rootfs_status)).merge(http_router(state));

    // Companion TLS listener intentionally omits `loopback_host_only` because
    // LAN/Tailscale clients connect by IP or MagicDNS and authenticate via TLS
    // + paired bearer token / session cookie.
    let mut companion_server: Option<CompanionTlsServer> = None;
    if let Some(caddr) = args
        .companion_addr
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let srv = CompanionTlsServer::start(
            caddr,
            &data_dir.join("companion"),
            api_router.clone(),
            hub.clone(),
            bg_cancel.clone(),
        )
        .await?;
        companion_server = Some(srv);
    }

    let disable_runner = std::env::var("VESPER_APP_DISABLE_RUNNER")
        .ok()
        .is_some_and(|v| v.trim() == "1");

    let runner_cancel = CancellationToken::new();
    let mut runner_task: Option<tokio::task::JoinHandle<()>> = None;

    if !disable_runner {
        let backend_env = std::env::var("RUNNER_BACKEND").unwrap_or_default();
        let backend_norm = backend_env.trim().to_ascii_lowercase();
        let is_fake = backend_norm == "fake";
        let is_bwrap = backend_norm == "bwrap";
        let host_mcp_url = format!("{base_url}/mcp");
        let mcp_url = if is_fake || is_bwrap {
            host_mcp_url.clone()
        } else {
            format!("http://{INTERNAL_API_HOST}/mcp")
        };
        let max_concurrent = std::env::var("RUNNER_MAX_CONCURRENT")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_else(|| usize::try_from(cfg.runner.max_concurrent.max(1)).unwrap_or(2));
        let rcfg = RunnerConfig {
            id: format!("app-runner-{}", uuid::Uuid::new_v4()),
            max_concurrent,
            mcp_url: mcp_url.clone(),
            host_mcp_url,
            grace: Duration::from_secs(30),
            log_bucket: "run-logs".to_string(),
            attachment_bucket: cfg.blob.artifact_bucket.clone(),
            version: cfg.version.clone(),
            require_harness_key: !is_fake,
            chat_idle_ttl: cfg.runner.chat_idle_ttl,
            max_hold: cfg.runner.max_hold,
            max_hold_attempts: i32::try_from(cfg.runner.max_hold_attempts).unwrap_or(i32::MAX),
            repo_map: cfg.runner.repo_map,
            ..RunnerConfig::default()
        };

        if is_fake {
            if let Ok(mut g) = rootfs_status.write() {
                *g = RootfsStatus::ready(&data_dir.join("images"));
            }
            let fake = build_fake_backend(data_dir.join("runs"));
            let caps = BackendCaps {
                turn_gate: Some(Arc::clone(&fake) as _),
                ..BackendCaps::default()
            };
            let mut runner = Runner::new(rcfg, pool.clone(), fake).with_local_leases(local_leases);
            runner.caps = caps;
            let blob_adapter = Arc::new(BlobAdapter(Arc::clone(&blobs)));
            runner.blobs = Some(Arc::clone(&blob_adapter) as _);
            runner.attachments = Some(blob_adapter as _);
            runner.events = Some(Arc::new(hub.clone()));
            runner.secret_box = secret_box;
            let runner = Arc::new(runner);
            let cancel = runner_cancel.clone();
            runner_task = Some(tokio::spawn(async move {
                if let Err(err) = runner.run(cancel).await {
                    tracing::warn!(err = %err, "embedded runner stopped with error");
                }
            }));
        } else if is_bwrap {
            if let Ok(mut g) = rootfs_status.write() {
                *g = RootfsStatus::ready(&data_dir.join("images"));
            }
            let bwrap = Arc::new(BwrapBackend::new(data_dir.join("runs")));
            let mut runner = Runner::new(rcfg, pool.clone(), bwrap).with_local_leases(local_leases);
            let blob_adapter = Arc::new(BlobAdapter(Arc::clone(&blobs)));
            runner.blobs = Some(Arc::clone(&blob_adapter) as _);
            runner.attachments = Some(blob_adapter as _);
            runner.events = Some(Arc::new(hub.clone()));
            runner.secret_box = secret_box;
            let runner = Arc::new(runner);
            let cancel = runner_cancel.clone();
            runner_task = Some(tokio::spawn(async move {
                if let Err(err) = runner.run(cancel).await {
                    tracing::warn!(err = %err, "embedded bwrap runner stopped with error");
                }
            }));
        } else {
            // Ensure rootfs (potentially downloading with live `/api/v1/system/vm-image`
            // progress) and boot the microVM backend asynchronously so `vesper app`
            // prints `VESPER_READY_URL=` and serves HTTP immediately.
            let cfg_clone = cfg.clone();
            let data_dir_buf = data_dir.to_path_buf();
            let exe_dir_buf = exe_dir.map(Path::to_path_buf);
            let api_router_clone = api_router.clone();
            let base_url_clone = base_url.clone();
            let pool_clone = pool.clone();
            let blobs_clone = Arc::clone(&blobs);
            let hub_clone = hub.clone();
            let rootfs_status_clone = Arc::clone(&rootfs_status);
            let cancel = runner_cancel.clone();
            runner_task = Some(tokio::spawn(async move {
                let rootfs_res = tokio::select! {
                    r = vz::ensure_rootfs(
                        &cfg_clone.runner.rootfs_path,
                        &data_dir_buf,
                        exe_dir_buf.as_deref(),
                        Arc::clone(&rootfs_status_clone),
                    ) => r,
                    () = cancel.cancelled() => return,
                };
                let rootfs_path = match rootfs_res {
                    Ok(p) => p,
                    Err(err) => {
                        tracing::warn!(err = %err, "vesper app rootfs unavailable; microvm runner inactive");
                        return;
                    }
                };
                let vm_dir = data_dir_buf.join("vm");
                let (mv, vz_proc, _rootfs) = match build_microvm_backend_with_rootfs(
                    &cfg_clone,
                    &vm_dir,
                    Some(&data_dir_buf),
                    exe_dir_buf.as_deref(),
                    rootfs_path,
                    mcp_url,
                    Some(api_router_clone),
                    base_url_clone,
                )
                .await
                {
                    Ok(tuple) => tuple,
                    Err(err) => {
                        tracing::warn!(err = %err, "vesper app microvm runner inactive");
                        if let Ok(mut g) = rootfs_status_clone.write() {
                            *g = RootfsStatus::error(err.to_string());
                        }
                        return;
                    }
                };
                let caps = microvm_caps(&mv);
                let mut runner = Runner::new(rcfg, pool_clone, Arc::clone(&mv) as Arc<dyn Backend>)
                    .with_local_leases(local_leases);
                runner.caps = caps;
                runner.host_git = Some(Arc::clone(&mv) as _);
                let blob_adapter = Arc::new(BlobAdapter(blobs_clone));
                runner.blobs = Some(Arc::clone(&blob_adapter) as _);
                runner.attachments = Some(blob_adapter as _);
                runner.events = Some(Arc::new(hub_clone));
                runner.secret_box = secret_box;
                let runner = Arc::new(runner);
                if let Err(err) = runner.run(cancel).await {
                    tracing::warn!(err = %err, "embedded microvm runner stopped with error");
                }
                let _ = mv.close().await;
                if let Some(proc) = vz_proc {
                    proc.stop().await;
                }
            }));
        }
    }

    // The native macOS shell (`StackController.swift`) reads VESPER_SIGN_IN_CODE
    // and VESPER_READY_URL from stdout before redeeming a session cookie.
    if std::env::var("VESPER_APP_SIGN_IN_CODE")
        .ok()
        .is_some_and(|v| v.trim() == "stdout")
    {
        let code = session::new_sign_in_code(&pool)
            .await
            .context("sign-in code")?;
        println!("VESPER_SIGN_IN_CODE={code}");
    }
    println!("VESPER_READY_URL={base_url}");
    let _ = io::stdout().flush();

    tracing::info!(
        url = %base_url,
        data_dir = %data_dir.display(),
        design_worker_url = design_worker.as_ref().map(DesignWorkerProcess::url),
        companion_addr = companion_server.as_ref().map(|s| s.local_addr().to_string()),
        companion_fingerprint = companion_server.as_ref().map(CompanionTlsServer::fingerprint_sha256),
        "vesper app ready"
    );

    // Only the outer loopback listener checks `Host`: microVMs reach
    // `api_router` in-process as `api.vesper.internal`, and companion clients
    // reach it over TLS by LAN/Tailscale IP or MagicDNS.
    let outer_router = wrap_loopback_host_only(api_router, bound_addr.port());
    let res = serve::serve_router(listener, outer_router, hub.clone(), shutdown).await;

    bg_cancel.cancel();
    runner_cancel.cancel();
    workers.stop().await;
    if let Some(srv) = companion_server {
        srv.stop().await;
    }
    if let Some(handle) = runner_task {
        let _ = tokio::time::timeout(Duration::from_secs(35), handle).await;
    }
    if let Some(dw) = design_worker {
        dw.stop().await;
    }
    hub.close();
    hub_task.abort();
    pool.close().await;
    let _ = fs::remove_file(&meta_path);
    res
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppImportInspection {
    exported_at: String,
    app_version: String,
    schema_version: i64,
    table_count: usize,
    total_rows: i64,
    object_count: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    secrets_key_fingerprint: String,
    encrypted_secret_rows: i64,
    matches_current_key: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    encrypted: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    needs_password: bool,
}

fn inspect_archive_manifest(manifest: &Manifest, src_key: &str) -> AppImportInspection {
    let total_rows: i64 = manifest.tables.iter().map(|t| t.rows).sum();
    let object_count: usize = manifest.buckets.iter().map(|b| b.objects.len()).sum();
    let encrypted_secret_rows: i64 = manifest
        .tables
        .iter()
        .filter(|t| t.name == "secrets")
        .map(|t| t.rows)
        .sum();
    let matches_current_key = manifest.secrets_key_fingerprint.is_empty()
        || (!src_key.is_empty() && key_fingerprint(src_key) == manifest.secrets_key_fingerprint);
    AppImportInspection {
        exported_at: manifest.exported_at.to_rfc3339(),
        app_version: manifest.app_version.clone(),
        schema_version: manifest.schema_version,
        table_count: manifest.tables.len(),
        total_rows,
        object_count,
        secrets_key_fingerprint: manifest.secrets_key_fingerprint.clone(),
        encrypted_secret_rows,
        matches_current_key,
        encrypted: false,
        needs_password: false,
    }
}

pub async fn run_app_import(args: AppImportArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let password = read_backup_password(args.password_file.as_deref())?;
    let encrypted = is_encrypted_file(&args.archive)
        .with_context(|| format!("transfer: inspect {}", args.archive.display()))?;

    let mut decrypted_temp: Option<PathBuf> = None;
    let effective_archive: PathBuf = if encrypted {
        if password.is_empty() {
            if args.inspect {
                let insp = AppImportInspection {
                    exported_at: String::new(),
                    app_version: String::new(),
                    schema_version: 0,
                    table_count: 0,
                    total_rows: 0,
                    object_count: 0,
                    secrets_key_fingerprint: String::new(),
                    encrypted_secret_rows: 0,
                    matches_current_key: false,
                    encrypted: true,
                    needs_password: true,
                };
                println!("{}", serde_json::to_string_pretty(&insp)?);
                return Ok(());
            }
            bail!("backup archive is encrypted; provide --password-file or VESPER_BACKUP_PASSWORD");
        }
        let temp = decrypt_archive_to_temp(&args.archive, &password)?;
        decrypted_temp = Some(temp.clone());
        temp
    } else {
        args.archive.clone()
    };

    struct TempCleanup(Option<PathBuf>);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            if let Some(p) = &self.0 {
                let _ = fs::remove_file(p);
            }
        }
    }
    let _cleanup = TempCleanup(decrypted_temp);

    let manifest = inspect_archive_path(&effective_archive)?;
    let latest = vesper_db::migrate::latest_version();
    if manifest.schema_version > latest {
        bail!(
            "app-import: backup schema version {} is newer than this Vesper build ({}); upgrade Vesper first",
            manifest.schema_version,
            latest
        );
    }

    let src_key = std::env::var("SECRETS_KEY")
        .unwrap_or_default()
        .trim()
        .to_string();
    if args.inspect {
        let mut insp = inspect_archive_manifest(&manifest, &src_key);
        insp.encrypted = encrypted;
        println!("{}", serde_json::to_string_pretty(&insp)?);
        return Ok(());
    }

    let data_dir = args.data_dir.clone().unwrap_or_else(default_app_data_dir);
    if data_dir.as_os_str().is_empty() {
        bail!("vesper app-import: data-dir is required");
    }

    if !args.drop_secrets {
        if !src_key.is_empty() {
            SecretBox::new(&src_key).context("app-import invalid SECRETS_KEY")?;
            if !manifest.secrets_key_fingerprint.is_empty()
                && key_fingerprint(&src_key) != manifest.secrets_key_fingerprint
            {
                bail!("the provided SECRETS_KEY does not match this backup archive");
            }
        } else if !manifest.secrets_key_fingerprint.is_empty() {
            bail!("this backup holds encrypted secrets; provide SECRETS_KEY or use --drop-secrets");
        }
    }

    for sub in ["postgres", "blobs", "logs"] {
        fs::create_dir_all(data_dir.join(sub))
            .with_context(|| format!("create app-import dir {}", data_dir.join(sub).display()))?;
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    let mut pg_cluster: Option<pgembed::Cluster> = None;
    let db_url = if let Ok(url) = std::env::var("DATABASE_URL")
        && !url.trim().is_empty()
    {
        url.trim().to_string()
    } else {
        let pg_cfg = pgembed::Config {
            bin_dir: resolve_postgres_bin_dir(exe_dir.as_deref()),
            data_dir: data_dir.join("postgres"),
            database: "vesper".to_string(),
            user: "vesper".to_string(),
            log_path: Some(data_dir.join("logs").join("postgres.log")),
            ..pgembed::Config::default()
        };
        let cluster = pgembed::Cluster::start(pg_cfg)
            .await
            .context("embedded postgres")?;
        let dsn = cluster.dsn().to_string();
        pg_cluster = Some(cluster);
        dsn
    };

    let cfg = Config::from_env()?;
    let pool = tokio::select! {
        r = vesper_db::open(&db_url, Duration::from_secs(60)) => r?,
        () = shutdown.wait() => {
            if let Some(cluster) = pg_cluster {
                let _ = cluster.stop(pgembed::STOP_GRACE).await;
            }
            bail!("context canceled");
        }
    };

    let mut blob_cfg = cfg.blob.clone();
    blob_cfg.dir = data_dir.join("blobs");
    let importer = Importer {
        pool: pool.clone(),
        blobs: blob::Store::new(&blob_cfg),
        secrets_key: if args.drop_secrets {
            String::new()
        } else {
            src_key
        },
        replace: true,
        drop_secrets: args.drop_secrets,
    };

    let res: anyhow::Result<()> = if effective_archive.is_dir() {
        importer.import_dir(&effective_archive).await?;
        Ok(())
    } else {
        let data = fs::read(&effective_archive)?;
        importer.import_bytes(&data, "").await?;
        Ok(())
    };

    pool.close().await;
    if let Some(cluster) = pg_cluster
        && let Err(err) = cluster.stop(pgembed::STOP_GRACE).await
    {
        tracing::warn!(err = %err, "embedded postgres shutdown warning");
    }
    res
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use axum::routing::get;
    use tower::ServiceExt as _;

    use super::*;

    #[tokio::test]
    async fn loopback_host_only_allows_loopback_and_rejects_rebind_hosts() {
        let base = axum::Router::new().route("/ok", get(|| async { "ok" }));
        let app = wrap_loopback_host_only(base, 8080);

        for good in [
            "127.0.0.1:8080",
            "localhost:8080",
            "LOCALHOST:8080",
            "[::1]:8080",
        ] {
            let req = Request::builder()
                .uri("/ok")
                .header(header::HOST, good)
                .body(Body::empty())
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "host={good}");
        }

        for bad in [
            "evil.example:8080",
            "127.0.0.1:9999",
            "localhost",
            "api.vesper.internal",
            "",
        ] {
            let mut builder = Request::builder().uri("/ok");
            if !bad.is_empty() {
                builder = builder.header(header::HOST, bad);
            }
            let req = builder.body(Body::empty()).unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::MISDIRECTED_REQUEST, "host={bad}");
            let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
            assert_eq!(bytes.as_ref(), b"unknown host", "host={bad}");
        }
    }

    #[test]
    fn select_vm_driver_matches_platform_and_explicit_overrides() {
        assert_eq!(select_vm_driver("auto", true), SelectedVmDriver::Vz);
        assert_eq!(select_vm_driver("auto", false), SelectedVmDriver::Kvm(None));
        assert_eq!(select_vm_driver("vz", false), SelectedVmDriver::Vz);
        assert_eq!(select_vm_driver("kvm", true), SelectedVmDriver::Kvm(None));
        assert_eq!(
            select_vm_driver("cloud-hypervisor", false),
            SelectedVmDriver::Kvm(Some(KvmVmmKind::CloudHypervisor))
        );
        assert_eq!(
            select_vm_driver("firecracker", false),
            SelectedVmDriver::Kvm(Some(KvmVmmKind::Firecracker))
        );
    }
}
