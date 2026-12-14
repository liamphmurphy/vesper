//! Subcommands wired into the `vesper` CLI binary:
//! `export`, `import`, `pack`, `doctor`, `local-harness`, `app`, and `app-import`.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use axum::response::IntoResponse as _;
use clap::{Args, Subcommand};
use serde::Serialize;
use tokio::io::AsyncReadExt as _;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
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
    AppState, ApplicationServices, ApplicationServicesConfig, CompanionRuntimeInfo,
    router as http_router, session,
};
use vesper_realtime::hub::Hub;
use vesper_runner::codegraph::NativeCodeGraphEngine;
use vesper_runner::doctor;
use vesper_runner::engine::backend::Backend;
use vesper_runner::engine::microvm_backend::{
    DEFAULT_CACHE_DROP_DELAY, DEFAULT_PAUSE_SETTLE_DELAY, MicroVm, MicroVmConfig,
};
use vesper_runner::engine::playgrounds::PlaygroundConfig;
use vesper_runner::engine::runner_lifecycle::{
    AttachmentStore, BackendCaps, Blobs, Config as RunnerConfig, Runner,
};
use vesper_runner::engine::services::TurnEnvironment;
use vesper_runner::engine::warm_session::DEFAULT_WARM_SESSION_TTL;
use vesper_runner::microvm::kvm::{KvmDriver, KvmDriverConfig, KvmVmmKind, check_kvm_device};
use vesper_runner::microvm::{CacheStore, CacheStoreConfig, Driver, INTERNAL_API_HOST, VzDriver};
use vesper_runner::vmdeps::{ChannelResolver, DEFAULT_NIXPKGS_REV, HydraChannelResolver};

use crate::commands::{Shutdown, connect};
use crate::companion_tls::CompanionTlsServer;
use crate::harness_creds::{
    WorkspaceSecrets, configure_auth_savers, configure_runner, configure_runs,
};
use crate::runner_node_cmd::{
    LOOPBACK_APP_NODE_ID, LoopbackNodeLinkHandle, provision_local_host_node,
    provision_local_loopback_node, spawn_local_host_node, spawn_local_loopback_node,
};
use crate::serve;
use crate::vz::{self, RootfsStatus, VzProcess};
use crate::wiring;
use crate::workers::{AppWorkers, WorkerDeps};

// ---------------------------------------------------------------------------
// Argument structs
// ---------------------------------------------------------------------------

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct SearchArgs {
    #[command(subcommand)]
    pub command: SearchCommand,
}

#[derive(clap::Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum SearchCommand {
    /// Rebuild the search index from Postgres. Stop Vesper first: the
    /// running server holds the index. `--data-dir` targets a desktop app's
    /// index; otherwise SEARCH_INDEX_DIR (default beside BLOB_DIR).
    Rebuild {
        #[arg(long = "data-dir", value_name = "DIR")]
        data_dir: Option<PathBuf>,
    },
}

/// `vesper search rebuild`.
pub async fn run_search(args: SearchArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let SearchCommand::Rebuild { data_dir } = args.command;
    let cfg = Config::from_env()?;
    let dir = data_dir
        .map(|d| d.join("search-index"))
        .unwrap_or_else(|| cfg.search_index_dir.clone());
    let pool = tokio::select! {
        r = vesper_db::open(&cfg.database_url, Duration::from_secs(60)) => r?,
        () = shutdown.wait() => bail!("context canceled"),
    };
    let started = std::time::Instant::now();
    let docs = vesper_search::rebuild(&pool, dir.clone())
        .await
        .map_err(|e| anyhow!("{e} (is Vesper still running? stop it first)"))?;
    println!(
        "rebuilt {} in {:.1}s: {docs} documents, {} KiB",
        dir.display(),
        started.elapsed().as_secs_f64(),
        vesper_search::dir_size(&dir) / 1024
    );
    pool.close().await;
    Ok(())
}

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
    /// Inspect runner physical vs apparent disk usage (runs, mac-sandbox, caches, VM images).
    #[arg(long = "storage")]
    pub storage: bool,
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
// `vesper app`'s host-local runner backends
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

fn microvm_caps(mv: &Arc<MicroVm>) -> BackendCaps {
    BackendCaps {
        host_folders: Some(Arc::clone(mv) as _),
        spares: Some(Arc::clone(mv) as _),
        model_lister: Some(Arc::clone(mv) as _),
        usage_prober: Some(Arc::clone(mv) as _),
        login_starter: Some(Arc::clone(mv) as _),
        dependency_cache_dir: mv.dependency_cache_dir().to_string(),
        services: Some(Arc::clone(mv) as _),
        docker_proxy: Some(Arc::clone(mv) as _),
        run_deps: Some(Arc::clone(mv) as _),
        batch_prewarm: Some(Arc::clone(mv) as _),
        cache_lru: Some(Arc::clone(mv) as _),
        playground: Some(Arc::clone(mv) as _),
        storage: Some(Arc::clone(mv) as _),
        ..BackendCaps::default()
    }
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
    secrets: &Arc<WorkspaceSecrets>,
    ignore_extra_ca_errors: bool,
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
    let extra_ca_certs =
        wiring::load_extra_ca_certs_list(&cfg.runner.extra_ca_files, ignore_extra_ca_errors)?;
    let macos = wiring::build_macos_backend(&cfg.runner.macos, vm_dir);

    let mut mv_cfg = MicroVmConfig {
        driver: Some(driver),
        macos,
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
        extra_ca_certs,
        nixpkgs_rev: DEFAULT_NIXPKGS_REV.to_string(),
        ..MicroVmConfig::default()
    };
    configure_auth_savers(&mut mv_cfg, secrets);
    let mv = Arc::new(MicroVm::new(mv_cfg));
    Ok((mv, vz_proc, rootfs_path))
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

pub async fn run_doctor(args: DoctorArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    if args.storage {
        let state_dir = std::env::var("RUNNER_VM_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var("VESPER_APP_DATA_DIR")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(|d| PathBuf::from(d).join("vm"))
                    .unwrap_or_else(|| PathBuf::from(".vesper-run/vm"))
            });
        let max_runs_gb: u64 = std::env::var("RUNNER_MAX_RUNS_DISK_GB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(100);
        let report = vesper_runner::engine::storage::inspect_state_dir_storage(
            &state_dir,
            None,
            Some(&state_dir),
            max_runs_gb.saturating_mul(1 << 30),
        );
        if args.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print!(
                "{}",
                vesper_runner::engine::storage::format_storage_report(&report)
            );
        }
        return Ok(());
    }

    let mut pool = None;
    let mut ws_id = Uuid::nil();

    if let Ok(db_url) = std::env::var("DATABASE_URL") {
        let trimmed = db_url.trim();
        if !trimmed.is_empty() {
            let db_res = tokio::select! {
                r = vesper_db::open(trimmed, Duration::from_secs(5)) => r,
                () = shutdown.wait() => bail!("context canceled"),
            };
            if let Ok(p) = db_res {
                if let Ok(Some(id)) = sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM workspaces ORDER BY created_at ASC LIMIT 1",
                )
                .fetch_optional(&p)
                .await
                {
                    ws_id = id;
                }
                pool = Some(p);
            }
        }
    }

    let (bridge_inspector, heartbeat_svc) = if let Some(p) = &pool {
        let bridge = Arc::new(vesper_comms::msgbridge::Service::new(
            Some(p.clone()),
            Vec::new(),
        ));
        let adapter = Arc::new(wiring::BridgeDoctorAdapter(bridge));
        let hb = Arc::new(vesper_runner::heartbeat::Service::new(
            Some(p.clone()),
            Some(Arc::clone(&adapter) as _),
        ));
        (Some(adapter as Arc<dyn doctor::BridgeInspector>), Some(hb))
    } else {
        (None, None)
    };

    let svc = doctor::Service::new(pool.clone(), bridge_inspector, heartbeat_svc);

    let rep = if let Some(action) = args
        .repair
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (rep, msg) = svc
            .repair(ws_id, action)
            .await
            .map_err(|e| anyhow!("{e}"))?;
        if !args.json && !msg.is_empty() {
            println!("Repair: {msg}");
        }
        rep
    } else {
        svc.run(ws_id).await
    };

    if let Some(p) = pool {
        p.close().await;
    }

    if args.json {
        let out = doctor::format_json(&rep)?;
        println!("{out}");
    } else {
        print!("{}", doctor::format_text(&rep));
    }

    if rep.overall == doctor::STATUS_ERROR {
        bail!("doctor reported errors");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// `vesper local-harness`
// ---------------------------------------------------------------------------

pub async fn run_local_harness(args: Vec<String>, shutdown: Shutdown) -> anyhow::Result<()> {
    let cancel = shutdown_token(shutdown);
    let env_fn = |key: &str| std::env::var(key).unwrap_or_default();
    if args.iter().any(|a| a == "--stdio") {
        vesper_harness::local::run_stdio_cli(
            &args,
            &env_fn,
            tokio::io::stdin(),
            tokio::io::stdout(),
            &cancel,
        )
        .await
        .map_err(|e| anyhow!("{e}"))
    } else {
        let mut stdout = io::stdout();
        vesper_harness::local::run_cli(&args, &env_fn, &mut stdout, &cancel)
            .await
            .map_err(|e| anyhow!("{e}"))
    }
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

mod microvm_subagent;

/// Plane 2 [`vesper_node::TurnExecutor`] driving turns and mid-turn jobs inside
/// `vesper app`'s booted [`MicroVm`] backend over the loopback Node Link.
struct MicroVmNodeTurnExecutor {
    workloads: Arc<crate::node_workloads::MicroVmWorkloadHandler>,
    mv: Arc<MicroVm>,
    blobs: Arc<vesper_node::NodeCasBlobClient>,
    guest_mcp_url: String,
    runner: Option<Arc<Runner>>,
    pr_gate_caches: Arc<
        std::sync::Mutex<HashMap<Uuid, Arc<vesper_runner::engine::pr_gates::PrGateTier2Cache>>>,
    >,
    /// Each live main turn's test environment (services, Docker API), so
    /// mid-turn gate jobs and push staging share it. Entries are removed by
    /// [`TurnEnvRegistration`] when the turn ends.
    turn_envs: TurnEnvMap,
}

type TurnEnvMap = Arc<std::sync::Mutex<HashMap<Uuid, std::sync::Weak<TurnEnvLease>>>>;

/// One test environment shared by its turn and the gate and staging jobs
/// using it. It stops when the last holder drops it, so a push staged just
/// before the turn ended keeps its services until its gates finish.
struct TurnEnvLease {
    env: Arc<TurnEnvironment>,
}

impl Drop for TurnEnvLease {
    fn drop(&mut self) {
        let env = Arc::clone(&self.env);
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move { env.stop().await });
            }
            Err(_) => tracing::debug!("no runtime to stop a turn test environment"),
        }
    }
}

/// Holds a turn's lease and takes it out of the live-turn map when the turn
/// ends, on every exit path of `execute_turn`.
struct TurnEnvRegistration {
    map: TurnEnvMap,
    run_id: Uuid,
    lease: Arc<TurnEnvLease>,
}

impl TurnEnvRegistration {
    /// Registers `env` as the live environment of `run_id`'s turn.
    fn register(map: &TurnEnvMap, run_id: Uuid, env: Arc<TurnEnvironment>) -> Self {
        let lease = Arc::new(TurnEnvLease { env });
        map.lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(run_id, Arc::downgrade(&lease));
        Self {
            map: Arc::clone(map),
            run_id,
            lease,
        }
    }
}

impl Drop for TurnEnvRegistration {
    fn drop(&mut self) {
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(&self.run_id)
            .is_some_and(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(&self.lease)))
        {
            m.remove(&self.run_id);
        }
        // `self.lease` drops after this; jobs still holding it keep it alive.
    }
}

impl MicroVmNodeTurnExecutor {
    fn reset_pr_gate_cache(&self, run_id: Uuid) {
        let mut caches = self
            .pr_gate_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        caches.insert(
            run_id,
            Arc::new(vesper_runner::engine::pr_gates::PrGateTier2Cache::default()),
        );
    }

    /// The environment a PrGate or PushStage job runs against: a share of the
    /// run's live turn environment if there is one, else a job-scoped one.
    /// Either way the job holds the returned lease until it finishes.
    async fn job_environment(
        &self,
        runner: &Arc<Runner>,
        cancel: &CancellationToken,
        run_id: Uuid,
    ) -> Option<Arc<TurnEnvLease>> {
        let live = self
            .turn_envs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&run_id)
            .and_then(std::sync::Weak::upgrade);
        if live.is_some() {
            return live;
        }
        // Unique per job: a re-dispatched job must not reuse (and so tear
        // down) another job's containers and network.
        let suffix = Uuid::new_v4().simple().to_string();
        let key = format!("{run_id}-job-{}", &suffix[..12]);
        runner
            .start_node_job_environment(cancel, run_id, &key)
            .await
            .map(|env| Arc::new(TurnEnvLease { env }))
    }

    fn pr_gate_cache_for(
        &self,
        run_id: Uuid,
    ) -> Arc<vesper_runner::engine::pr_gates::PrGateTier2Cache> {
        let mut caches = self
            .pr_gate_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(caches.entry(run_id).or_insert_with(|| {
            Arc::new(vesper_runner::engine::pr_gates::PrGateTier2Cache::default())
        }))
    }
    /// Reconciles the run VM's Nix profile against the turn's packages, as the
    /// legacy runner's `ensure_chat_nix_packages` did. Failures are reported
    /// as lifecycle events and never fail the turn.
    async fn ensure_nix_packages(&self, ctx: &vesper_node::TurnExecutionContext) {
        use vesper_proto::runner_node::RunnerTurnEvent;
        use vesper_runner::engine::vm_deps::missing_nix_packages;
        use vesper_runner::vmdeps::{MAX_REQUEST_PACKAGES, default_workspace_config};

        let run_id = ctx.spec.run_id.as_str();
        let expected = &ctx.spec.nix_packages;
        let installed = match self.mv.list_run_nix_packages(&ctx.cancel, run_id).await {
            Ok(pkgs) => pkgs,
            Err(err) => {
                if !ctx.cancel.is_cancelled() {
                    tracing::debug!(run = %run_id, %err, "list run nix packages before turn");
                }
                Vec::new()
            }
        };
        let missing = missing_nix_packages(expected, &installed);
        if missing.is_empty() {
            return;
        }
        let flake_ref = ctx
            .spec
            .nix_flake_ref
            .clone()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| default_workspace_config().flake_ref());
        let allow_unfree = ctx.spec.allow_unfree;
        tracing::info!(run = %run_id, packages = ?missing, "installing missing Nix packages into microVM profile");
        let mut failed: Vec<String> = Vec::new();
        for chunk in missing.chunks(MAX_REQUEST_PACKAGES) {
            if ctx.cancel.is_cancelled() {
                return;
            }
            let Err(err) = self
                .mv
                .install_nix_packages(&ctx.cancel, run_id, &flake_ref, chunk, allow_unfree)
                .await
            else {
                continue;
            };
            if ctx.cancel.is_cancelled() {
                return;
            }
            tracing::warn!(run = %run_id, packages = ?chunk, err = %err.error, "install Nix packages chunk; retrying individually");
            if chunk.len() == 1 {
                failed.push(chunk[0].clone());
                continue;
            }
            for pkg in chunk {
                if ctx.cancel.is_cancelled() {
                    return;
                }
                if let Err(per_err) = self
                    .mv
                    .install_nix_packages(
                        &ctx.cancel,
                        run_id,
                        &flake_ref,
                        std::slice::from_ref(pkg),
                        allow_unfree,
                    )
                    .await
                {
                    if ctx.cancel.is_cancelled() {
                        return;
                    }
                    tracing::warn!(run = %run_id, pkg = %pkg, err = %per_err.error, "install Nix package");
                    failed.push(pkg.clone());
                }
            }
        }
        let (state, detail) = if failed.is_empty() {
            ("nix_packages_ready", missing.join(" "))
        } else {
            ("nix_packages_failed", failed.join(" "))
        };
        let _ = ctx.event_tx.send(RunnerTurnEvent::Lifecycle {
            state: state.to_string(),
            detail: Some(detail),
        });
    }

    async fn run_exec_capture(
        &self,
        cancel: &CancellationToken,
        run_id: &str,
        spec: vesper_runner::engine::backend::ExecSpec,
        timeout_secs: Option<u64>,
    ) -> Result<(i32, String), vesper_node::NodeError> {
        use tokio::io::AsyncReadExt as _;

        let proc = Backend::start(self.mv.as_ref(), cancel, run_id, spec)
            .await
            .map_err(vesper_node::NodeError::Io)?;
        let stdout = proc.take_stdout();
        let stderr = proc.take_stderr();

        let out_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(r) = stdout {
                let _ = r.take(64 * 1024).read_to_end(&mut buf).await;
            }
            String::from_utf8_lossy(&buf).into_owned()
        });
        let err_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(r) = stderr {
                let _ = r.take(64 * 1024).read_to_end(&mut buf).await;
            }
            String::from_utf8_lossy(&buf).into_owned()
        });

        let code = if let Some(secs) = timeout_secs.filter(|&s| s > 0) {
            tokio::select! {
                () = cancel.cancelled() => {
                    let _ = proc.kill();
                    proc.close();
                    return Err(vesper_node::NodeError::Cancelled);
                }
                () = tokio::time::sleep(Duration::from_secs(secs)) => {
                    let _ = proc.kill();
                    proc.close();
                    124
                }
                res = proc.wait() => res.map_err(vesper_node::NodeError::Io)?,
            }
        } else {
            tokio::select! {
                () = cancel.cancelled() => {
                    let _ = proc.kill();
                    proc.close();
                    return Err(vesper_node::NodeError::Cancelled);
                }
                res = proc.wait() => res.map_err(vesper_node::NodeError::Io)?,
            }
        };
        proc.close();

        let mut combined = out_task.await.unwrap_or_default();
        let err_txt = err_task.await.unwrap_or_default();
        if !err_txt.trim().is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&err_txt);
        }
        Ok((code, combined))
    }
}

impl MicroVmNodeTurnExecutor {
    /// Runs one harness turn in the run's VM: a main turn, or with `sub` a
    /// subagent job's, under the job's own identity, spec and directory.
    fn run_turn<'a>(
        &'a self,
        mut ctx: vesper_node::TurnExecutionContext,
        sub: Option<microvm_subagent::MicroVmSubagent>,
    ) -> vesper_node::BoxTurnFuture<'a> {
        Box::pin(async move {
            use tokio::io::{AsyncBufReadExt as _, BufReader};
            use vesper_harness::agentdef::{HarnessKind, Mode, Resolved, ResolvedScope, Source};
            use vesper_harness::core::{
                ImageAttachment, Turn as HarnessTurn, Workspace as HarnessWorkspace,
            };
            use vesper_proto::runner_node::RunnerTurnEvent;
            use vesper_runner::engine::backend::ExecSpec;
            use vesper_runner::engine::prepare::{SSH_KEY_ENV, chat_repo_setup_script};

            if ctx.cancel.is_cancelled() {
                return Err(vesper_node::NodeError::Cancelled);
            }
            // Stage timing for a main turn's `turn_timing` event.
            let mut timer = vesper_node::TurnTimer::start();

            let is_subagent =
                sub.is_some() || ctx.lease_id.starts_with("subagent-") || ctx.spec.seq == 0;
            if !is_subagent && let Ok(run_uuid) = Uuid::parse_str(&ctx.spec.run_id) {
                self.reset_pr_gate_cache(run_uuid);
            }

            Backend::ensure_workspace(self.mv.as_ref(), &ctx.cancel, &ctx.spec.run_id)
                .await
                .map_err(vesper_node::NodeError::Io)?;

            if !ctx.spec.nix_packages.is_empty() {
                self.ensure_nix_packages(&ctx).await;
                if ctx.cancel.is_cancelled() {
                    return Err(vesper_node::NodeError::Cancelled);
                }
            }

            let mut cred_bundle = std::mem::take(&mut ctx.spec.credentials);
            // Everything read back from the harness is redacted once, by the
            // same pump the process executor uses (`vesper_node::turn_common`).
            let mut redactor = vesper_node::TurnRedactor::builder()
                .credentials(&cred_bundle)
                .env(&ctx.spec.env)
                .token(ctx.spec.mcp_token.as_deref())
                .token(sub.as_ref().and_then(|s| s.policy_token.as_deref()));
            // Secret values handed to sidecars and the code review watch.
            let mut sensitive: Vec<String> = cred_bundle.env.values().cloned().collect();
            sensitive.extend(cred_bundle.ssh_private_key.iter().cloned());
            sensitive.extend(ctx.spec.mcp_token.iter().cloned());
            sensitive.retain(|v| v.len() >= 6);
            let mut launch_env: HashMap<String, String> =
                ctx.spec.env.clone().into_iter().collect();
            for (k, v) in &cred_bundle.env {
                launch_env.insert(k.clone(), v.clone());
            }
            if let Some(ssh_key) = cred_bundle
                .ssh_private_key
                .as_ref()
                .filter(|s| !s.trim().is_empty())
            {
                launch_env.insert(SSH_KEY_ENV.to_string(), ssh_key.clone());
            }
            let author = vesper_node::GitAuthor::from_bundle(&cred_bundle);
            author.apply_env(&mut launch_env);
            let vesper_node::GitAuthor {
                name: author_name,
                email: author_email,
            } = author;
            if ctx.spec.allow_unfree {
                launch_env.insert("NIXPKGS_ALLOW_UNFREE".to_string(), "1".to_string());
            }
            launch_env.insert("VESPER_TURN_ID".to_string(), ctx.spec.turn_id.clone());
            launch_env.insert("VESPER_RUN_ID".to_string(), ctx.spec.run_id.clone());
            launch_env.insert("VESPER_MCP_URL".to_string(), self.guest_mcp_url.clone());
            if let Some(tok) = &ctx.spec.mcp_token {
                launch_env.insert("VESPER_TOKEN".to_string(), tok.clone());
            }
            if let Some(s) = &sub {
                // The tool hook sends this so policy checks the job, not the
                // parent turn, which may have ended.
                launch_env.insert("VESPER_SUBAGENT_JOB_ID".to_string(), s.job_id.clone());
            }

            if !ctx.spec.repo_checkouts.is_empty() {
                let any_repo_checkpoint = ctx.spec.repo_checkouts.iter().any(|r| {
                    r.checkpoint_branch
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                });
                for (idx, repo) in ctx.spec.repo_checkouts.iter().enumerate() {
                    let dir = if repo.target_dir.trim().is_empty() || repo.target_dir.trim() == "."
                    {
                        String::new()
                    } else {
                        repo.target_dir.trim().to_string()
                    };
                    let branches: Vec<String> = repo.checkout_ref.iter().cloned().collect();
                    let mut script = chat_repo_setup_script(
                        &repo.clone_url,
                        &branches,
                        &author_name,
                        &author_email,
                    );
                    if ctx.spec.hydrate_from_checkpoint
                        && let Some(cp) = repo
                            .checkpoint_branch
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                (!any_repo_checkpoint)
                                    .then_some(ctx.spec.checkpoint_branch.as_deref())
                                    .flatten()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            })
                    {
                        script.push_str(&microvm_checkpoint_hydrate_script(cp));
                    }
                    let (code, out) = self
                        .run_exec_capture(
                            &ctx.cancel,
                            &ctx.spec.run_id,
                            ExecSpec {
                                name: format!("repo-setup-{idx}"),
                                argv: vec!["sh".to_string(), "-c".to_string(), script],
                                env: launch_env.clone(),
                                dir,
                                files: HashMap::new(),
                                networks: Vec::new(),
                            },
                            Some(300),
                        )
                        .await?;
                    if code != 0 {
                        vesper_node::zeroize_bundle(&mut cred_bundle);
                        return Err(vesper_node::NodeError::Protocol(format!(
                            "microVM repository setup exited {code}: {}",
                            out.trim()
                        )));
                    }
                }
            }

            // `files` lands in the checkout. The bundle's login files are
            // home-relative: the backend writes them under the guest's `$HOME`
            // from the matching auth env vars, so they never go here.
            let mut files: HashMap<String, Vec<u8>> = HashMap::new();
            for rule in &ctx.spec.rules_files {
                files.insert(rule.path.clone(), rule.content.as_bytes().to_vec());
            }

            let vm_ws_dir = Backend::workspace_dir(self.mv.as_ref(), &ctx.spec.run_id);
            let mut image_attachments = Vec::new();
            for att in &ctx.spec.attachment_digests {
                if att.sha256.trim().is_empty() {
                    continue;
                }
                let bytes = match self.blobs.get_bytes(&att.sha256).await {
                    Ok(b) => b,
                    Err(err) => {
                        vesper_node::zeroize_bundle(&mut cred_bundle);
                        return Err(err);
                    }
                };
                let disk_rel = att.disk_path.trim().trim_start_matches('/').to_string();
                if att.content_type.starts_with("image/") {
                    image_attachments
                        .push(ImageAttachment::path(format!("{vm_ws_dir}/{disk_rel}")));
                }
                files.insert(disk_rel, bytes);
            }
            vesper_node::zeroize_bundle(&mut cred_bundle);

            let _ = ctx.event_tx.send(RunnerTurnEvent::Lifecycle {
                state: "workspace_ready".to_string(),
                detail: Some(vm_ws_dir.clone()),
            });
            timer.workspace_ready();

            let kind = HarnessKind::from_alias(&ctx.spec.backend)
                .or_else(
                    || match ctx.spec.backend.trim().to_ascii_lowercase().as_str() {
                        "microvm" | "bwrap" | "fake" => Some(HarnessKind::ClaudeCode),
                        _ => None,
                    },
                )
                .ok_or_else(|| {
                    vesper_node::NodeError::InvalidInput(format!(
                        "unsupported microVM turn backend {:?}",
                        ctx.spec.backend
                    ))
                })?;
            let adapter = vesper_harness::registry::for_name(kind.as_str())
                .map_err(|e| vesper_node::NodeError::InvalidInput(e.to_string()))?;

            let exec_dir = sub.as_ref().map(|s| s.exec_dir.clone()).unwrap_or_default();
            let ws = HarnessWorkspace {
                dependency_cache_dir: self.mv.dependency_cache_dir().to_string(),
                dir: if exec_dir.is_empty() {
                    vm_ws_dir
                } else {
                    format!("{vm_ws_dir}/{exec_dir}")
                },
                mcp_url: self.guest_mcp_url.clone(),
                token: ctx.spec.mcp_token.clone().unwrap_or_default(),
                token_env: "VESPER_TOKEN".to_string(),
                policy_token: sub
                    .as_ref()
                    .and_then(|s| s.policy_token.clone())
                    .unwrap_or_default(),
                container_sandbox: true,
                policy_hook_command: Vec::new(),
                policy_wait_secs: ctx.spec.approval_wait_secs,
            };
            let resolved_scopes = ctx
                .spec
                .scopes
                .iter()
                .map(|s| ResolvedScope {
                    scope: s.clone(),
                    mode: Mode::Allowed,
                    source: Source::Agent,
                })
                .collect();
            let model_str = ctx.spec.model.clone().unwrap_or_default();
            let mut harness_options = std::collections::BTreeMap::new();
            if let Some(effort) = ctx
                .spec
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                harness_options.insert("effort".to_string(), effort.to_string());
            }
            let resolved = match sub.as_ref().and_then(|s| s.resolved.clone()) {
                // The isolated spec the server resolved for the job: no MCP,
                // no nested subagents, read-only for explorers.
                Some(mut r) => {
                    r.harness = kind.as_str().to_string();
                    if r.model.trim().is_empty() {
                        r.model = model_str.clone();
                    }
                    r
                }
                None => Resolved {
                    harness: kind.as_str().to_string(),
                    model: model_str.clone(),
                    scopes: resolved_scopes,
                    harness_options,
                    mcp_servers: vesper_node::turn_common::harness_mcp_servers(&ctx.spec),
                    ..Resolved::default()
                },
            };
            let model_str = resolved.model.clone();
            // Keep `config_tag` empty on main turns so Antigravity writes into
            // the persistent guest `$HOME` instead of a per-turn temp home,
            // preserving conversation state for resume on follow-up turns.
            let config_tag = if is_subagent {
                ctx.lease_id.clone()
            } else {
                String::new()
            };
            let turn = HarnessTurn {
                spec: resolved,
                prompt: ctx.spec.prompt.clone(),
                session_id: ctx.spec.resume_session_id.clone().unwrap_or_default(),
                images: image_attachments,
                system_append: ctx.spec.system_append.clone().unwrap_or_default(),
                config_tag,
            };
            let inv = adapter
                .invocation(&ws, &turn)
                .map_err(|e| vesper_node::NodeError::Protocol(e.to_string()))?;
            if inv.argv.is_empty() {
                return Err(vesper_node::NodeError::Protocol(
                    "harness invocation returned empty argv".into(),
                ));
            }
            for (rel, content) in inv.files {
                files.insert(rel, content);
            }
            for (k, v) in inv.env {
                launch_env.insert(k, v);
            }

            // A coding chat's test environment, as the legacy runner started
            // it: recipe packages, an inferred recipe on first sight, and the
            // recipe's services. What it exposes wins over the harness env.
            let mut turn_networks: Vec<String> = Vec::new();
            let mut _turn_env_guard = None;
            if !is_subagent
                && let Some(runner) = &self.runner
                && let Ok(run_uuid) = Uuid::parse_str(&ctx.spec.run_id)
            {
                let key = format!("{run_uuid}-{}", ctx.spec.seq);
                // Registered only once it is up: a push staged meanwhile
                // starts its own job environment, which is correct, if
                // wasteful.
                let prepared = runner
                    .prepare_node_turn_environment(&ctx.cancel, run_uuid, &key, &launch_env)
                    .await;
                _turn_env_guard = prepared
                    .environment
                    .map(|te| TurnEnvRegistration::register(&self.turn_envs, run_uuid, te));
                launch_env.extend(prepared.env);
                turn_networks = prepared.networks;
                if ctx.cancel.is_cancelled() {
                    return Err(vesper_node::NodeError::Cancelled);
                }
            }
            // A subagent joins its parent turn's test services, as the
            // legacy runner's jobs shared their parent's env and networks.
            let parent_env_lease = if sub.is_some()
                && let Ok(run_uuid) = Uuid::parse_str(&ctx.spec.run_id)
            {
                let envs = self.turn_envs.lock().unwrap_or_else(|e| e.into_inner());
                envs.get(&run_uuid).and_then(std::sync::Weak::upgrade)
            } else {
                None
            };
            let mut _parent_env_lease = None;
            if let Some(lease) = parent_env_lease {
                let sctx = vesper_runner::engine::execution::Ctx::new(ctx.cancel.clone());
                if let Some((env, networks)) = lease.env.service_env(&sctx).await {
                    launch_env.extend(env);
                    turn_networks = networks;
                }
                _parent_env_lease = Some(lease);
                if ctx.cancel.is_cancelled() {
                    return Err(vesper_node::NodeError::Cancelled);
                }
            }

            let (managed, networks) = self
                .workloads
                .environment(&ctx.spec.workspace_id, &ctx.spec.run_id)
                .await;
            for (k, v) in managed {
                if v.len() >= 6 && !sensitive.contains(&v) {
                    redactor.add_token(&v);
                    sensitive.push(v.clone());
                }
                launch_env.insert(k, v);
            }
            turn_networks.extend(networks);
            // What the legacy turn ran beside its harness: its playground,
            // the code-graph query worker and video sync. The guard stops
            // them on every early exit.
            let sidecar_cancel = ctx.cancel.child_token();
            let _sidecar_guard = sidecar_cancel.clone().drop_guard();
            let mut sidecars = None;
            if !is_subagent
                && let Some(runner) = &self.runner
                && let Ok(run_uuid) = Uuid::parse_str(&ctx.spec.run_id)
            {
                let mut redact: HashMap<String, String> = sensitive
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (format!("SECRET_{i}"), v.clone()))
                    .collect();
                let (sc, networks) = runner
                    .start_node_turn_sidecars(
                        &sidecar_cancel,
                        run_uuid,
                        &mut launch_env,
                        &mut redact,
                    )
                    .await;
                for net in networks {
                    if !turn_networks.contains(&net) {
                        turn_networks.push(net);
                    }
                }
                // The playground's token is a secret of the turn too.
                for v in redact.into_values() {
                    if v.len() >= 6 && !sensitive.contains(&v) {
                        redactor.add_token(&v);
                        sensitive.push(v);
                    }
                }
                sidecars = Some(sc);
            }

            // A coding chat's review stays live while the turn runs, as the
            // legacy runner's did; the guard ends the watch on every exit.
            let review_cancel = ctx.cancel.child_token();
            let _review_guard = review_cancel.clone().drop_guard();
            let mut code_review = None;
            if !is_subagent
                && !ctx.spec.repo_checkouts.is_empty()
                && let Some(runner) = &self.runner
                && let Ok(run_uuid) = Uuid::parse_str(&ctx.spec.run_id)
            {
                let redact: HashMap<String, String> = sensitive
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (format!("SECRET_{i}"), v.clone()))
                    .collect();
                code_review = Some(
                    runner
                        .watch_node_turn_code_review(&review_cancel, run_uuid, redact)
                        .await,
                );
            }

            let argv = microvm_subagent::launch_argv(is_subagent, inv.argv);
            let mut parser = adapter.new_parser(&model_str);
            // Only a main turn's context is the chat's.
            let mut pump = vesper_node::HarnessOutputPump::new(redactor.build(), !is_subagent);

            timer.spawn_started();
            let proc = Backend::start(
                self.mv.as_ref(),
                &ctx.cancel,
                &ctx.spec.run_id,
                ExecSpec {
                    // Each subagent gets its own process (and cgroup): a
                    // shared name would let the first to finish kill the rest.
                    name: match &sub {
                        Some(s) => microvm_subagent::process_name(&s.job_id),
                        None => format!("turn-{}", ctx.spec.seq.max(1)),
                    },
                    argv,
                    env: launch_env,
                    dir: exec_dir,
                    files,
                    networks: turn_networks,
                },
            )
            .await
            .map_err(vesper_node::NodeError::Io)?;
            timer.harness_started();

            // One-shot `adapter.invocation()` turns (`codex exec`, `claude -p`,
            // `agy -p`, `vesper local-harness --prompt-file`) pass the prompt via
            // argv/file and do not read steer lines from stdin. Closing the guest
            // stdin immediately prevents `codex exec` from blocking on EOF
            // ("Reading additional input from stdin...").
            drop(proc.take_stdin());
            let stdout = proc.take_stdout().ok_or_else(|| {
                vesper_node::NodeError::Protocol("microVM process stdout unavailable".into())
            })?;
            let stderr = proc.take_stderr();
            let stderr_task = tokio::spawn(async move {
                let Some(stderr) = stderr else {
                    return String::new();
                };
                let mut reader = BufReader::new(stderr).lines();
                let mut lines = std::collections::VecDeque::with_capacity(32);
                while let Ok(Some(line)) = reader.next_line().await {
                    if lines.len() == 32 {
                        lines.pop_front();
                    }
                    lines.push_back(line);
                }
                lines.into_iter().collect::<Vec<_>>().join("\n")
            });

            let mut stdout_lines = BufReader::new(stdout).lines();
            let mut timed_out = false;
            let mut cancelled = false;
            let timeout_dur = ctx
                .spec
                .timeout_secs
                .filter(|&s| s > 0)
                .map(Duration::from_secs);
            let has_timeout = timeout_dur.is_some();
            let mut timeout_fut = Box::pin(tokio::time::sleep(
                timeout_dur.unwrap_or(Duration::from_secs(86_400 * 365)),
            ));

            loop {
                tokio::select! {
                    () = ctx.cancel.cancelled() => {
                        cancelled = true;
                        let _ = proc.interrupt();
                        let _ = proc.kill();
                        break;
                    }
                    () = &mut timeout_fut, if has_timeout => {
                        timed_out = true;
                        let _ = proc.interrupt();
                        let _ = proc.kill();
                        break;
                    }
                    maybe_steer = ctx.steer_rx.recv() => {
                        if let Some(msg) = maybe_steer {
                            let _ = ctx.event_tx.send(vesper_node::steered_event(&msg));
                        }
                    }
                    line_res = stdout_lines.next_line() => {
                        match line_res {
                            Ok(Some(line)) => {
                                if pump.harness_line(parser.as_mut(), &line, &ctx.event_tx) {
                                    timer.first_text();
                                }
                            }
                            Ok(None) => break,
                            Err(err) => {
                                let _ = proc.kill();
                                proc.close();
                                return Err(vesper_node::NodeError::Io(err));
                            }
                        }
                    }
                }
            }

            let exit_code = proc.wait().await.unwrap_or(1);
            proc.close();
            let stderr_summary = pump.redact(&stderr_task.await.unwrap_or_default());

            if cancelled {
                return Err(vesper_node::NodeError::Cancelled);
            }

            // Subagent jobs have their own events; only a main turn's wait
            // before its first text is what a person feels.
            if !is_subagent {
                let _ = ctx.event_tx.send(timer.run_event(&ctx.spec));
            }

            let parsed = parser.result();
            if let (Some(runner), Some(sc)) = (&self.runner, sidecars.take()) {
                runner.finish_node_turn_sidecars(sc, &parsed).await;
            }
            let usage = vesper_node::harness_usage(&parsed, pump.record_context());
            let session_id =
                vesper_node::settled_session_id(&parsed, ctx.spec.resume_session_id.as_ref());
            let error = if timed_out {
                Some("turn execution timed out".to_string())
            } else if parsed.is_error && !parsed.error.trim().is_empty() {
                Some(pump.redact(&parsed.error))
            } else if exit_code != 0 {
                let detail = stderr_summary.trim();
                if detail.is_empty() {
                    Some(format!("microVM harness exited with code {exit_code}"))
                } else {
                    Some(format!(
                        "microVM harness exited with code {exit_code}: {detail}"
                    ))
                }
            } else {
                None
            };

            if !is_subagent && vesper_node::images::enabled(&ctx.spec) {
                let (files, _) = self
                    .mv
                    .read_outbox(&ctx.cancel, &ctx.spec.run_id)
                    .await
                    .unwrap_or_else(|err| {
                        tracing::warn!(%err, "read generated image outbox");
                        let _ = ctx.event_tx.send(vesper_node::images::outbox_warning());
                        Default::default()
                    });
                let names = files.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
                if error.is_none() {
                    vesper_node::images::stage(
                        &self.blobs,
                        &ctx.spec,
                        files.into_iter().map(|f| (f.name, f.data)),
                    )
                    .await;
                }
                if !names.is_empty()
                    && let Err(err) = self
                        .mv
                        .remove_outbox(&ctx.cancel, &ctx.spec.run_id, &names)
                        .await
                {
                    tracing::warn!(%err, "clear generated images");
                }
            }
            vesper_node::upload_transcript(
                &self.blobs,
                &ctx.spec.run_id,
                &ctx.spec.turn_id,
                ctx.spec.seq,
                pump.into_transcript(),
            )
            .await;

            let mut checkpoint_branch = ctx.spec.checkpoint_branch;
            let mut commit_sha = None;
            let mut checkpoint_error = None;
            if !is_subagent
                && !ctx.spec.repo_checkouts.is_empty()
                && let Some(runner) = &self.runner
                && let Ok(run_uuid) = Uuid::parse_str(&ctx.spec.run_id)
            {
                if let Some(review) = code_review.take() {
                    let changes = runner
                        .settle_node_turn_code_review(
                            review,
                            error.is_some(),
                            if timed_out { 124 } else { exit_code },
                        )
                        .await;
                    // Stored with the turn's events, for the reply's
                    // changes when the control plane settles it.
                    if changes.len() > 2
                        && let Ok(list) = serde_json::from_slice::<serde_json::Value>(&changes)
                    {
                        let _ = ctx.event_tx.send(RunnerTurnEvent::RunEvent {
                            event_type: "lifecycle".to_string(),
                            payload: serde_json::json!({
                                "state": vesper_proto::runner_node::TURN_CODE_CHANGES_STATE,
                                "changes": list,
                            }),
                        });
                    }
                }
                let cp = runner
                    .checkpoint_live_chat_turn(&ctx.cancel, run_uuid)
                    .await;
                if cp.checkpoint_branch.is_some() {
                    checkpoint_branch = cp.checkpoint_branch;
                }
                commit_sha = cp.commit_sha;
                checkpoint_error = cp.checkpoint_error;
            }

            Ok(vesper_node::TurnSettlement {
                session_id,
                exit_code: Some(if timed_out { 124 } else { exit_code }),
                usage,
                final_text: parsed.final_text,
                checkpoint_branch,
                commit_sha,
                checkpoint_error,
                error,
            })
        })
    }
}

impl vesper_node::TurnExecutor for MicroVmNodeTurnExecutor {
    fn execute_turn<'a>(
        &'a self,
        ctx: vesper_node::TurnExecutionContext,
    ) -> vesper_node::BoxTurnFuture<'a> {
        self.run_turn(ctx, None)
    }

    fn execute_turn_job<'a>(
        &'a self,
        req: vesper_proto::runner_node::TurnJobRequest,
        cancel: CancellationToken,
        event_tx: tokio::sync::mpsc::UnboundedSender<vesper_proto::runner_node::RunnerTurnEvent>,
    ) -> Pin<Box<dyn Future<Output = vesper_proto::runner_node::TurnJobResult> + Send + 'a>> {
        Box::pin(async move {
            use vesper_proto::runner_node::{PreparedCredentialBundle, TurnJobKind, TurnJobResult};
            use vesper_runner::engine::backend::{ExecSpec, shell_quote};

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

            match req.kind {
                TurnJobKind::PrGate => {
                    if let Some(runner) = &self.runner
                        && let Ok(run_uuid) = Uuid::parse_str(&req.run_id)
                    {
                        let op = req
                            .payload
                            .get("op")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("run");
                        let params = req.payload.get("params").unwrap_or(&req.payload);
                        let cache = self.pr_gate_cache_for(run_uuid);
                        // Only `run` executes commands; `infer` scans files.
                        let job_env = if op == "run" {
                            self.job_environment(runner, &cancel, run_uuid).await
                        } else {
                            None
                        };
                        let turn_env = job_env.as_ref().map(|l| Arc::clone(&l.env));
                        return match runner
                            .execute_pr_gate_job_for_node(
                                &cancel,
                                run_uuid,
                                op,
                                params,
                                Some(cache),
                                turn_env,
                            )
                            .await
                        {
                            Ok(val) => TurnJobResult {
                                job_id: req.job_id,
                                run_id: req.run_id,
                                kind: TurnJobKind::PrGate,
                                ok: true,
                                result: val,
                                error: None,
                            },
                            Err(err) => TurnJobResult {
                                job_id: req.job_id,
                                run_id: req.run_id,
                                kind: TurnJobKind::PrGate,
                                ok: false,
                                result: serde_json::Value::Null,
                                error: Some(err),
                            },
                        };
                    }

                    let mut checks = req
                        .payload
                        .get("checks")
                        .and_then(serde_json::Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let base_dir = req
                        .payload
                        .get("directory")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|d| !d.is_empty() && *d != ".")
                        .unwrap_or("");
                    if checks.is_empty()
                        && let Ok((0, yaml)) = self
                            .run_exec_capture(
                                &cancel,
                                &req.run_id,
                                ExecSpec {
                                    name: "pr-gate-read-yaml".to_string(),
                                    argv: vec![
                                        "sh".to_string(),
                                        "-c".to_string(),
                                        "cat .vesper/gates.yaml 2>/dev/null || cat .vesper/gates.yml 2>/dev/null".to_string(),
                                    ],
                                    env: HashMap::new(),
                                    dir: base_dir.to_string(),
                                    files: HashMap::new(),
                                    networks: Vec::new(),
                                },
                                Some(15),
                            )
                            .await
                        && let Ok(cfg) = vesper_runner::prgates::config::parse_yaml(yaml.as_bytes())
                    {
                        for (group, specs) in [
                            ("build", &cfg.commands.build),
                            ("lint", &cfg.commands.lint),
                            ("tests", &cfg.commands.tests),
                            ("codegen", &cfg.commands.codegen),
                        ] {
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
                                let eff_dir = if !cmd.dir.trim().is_empty() && cmd.dir.trim() != "."
                                {
                                    cmd.dir.trim()
                                } else {
                                    base_dir
                                };
                                let command = if eff_dir.is_empty() {
                                    run_cmd.to_owned()
                                } else {
                                    format!("cd {} && {run_cmd}", shell_quote(eff_dir))
                                };
                                let timeout_secs =
                                    u64::try_from(cmd.timeout_seconds).ok().filter(|&s| s > 0);
                                checks.push(serde_json::json!({
                                    "name": name,
                                    "command": command,
                                    "timeout_secs": timeout_secs,
                                }));
                            }
                        }
                    }
                    let mut receipts = Vec::new();
                    let mut failed_names = Vec::new();

                    for check in checks {
                        let name = check
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("check")
                            .to_string();
                        let command = check
                            .get("command")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let timeout_secs = check
                            .get("timeout_secs")
                            .and_then(serde_json::Value::as_u64);
                        let started = Instant::now();
                        match self
                            .run_exec_capture(
                                &cancel,
                                &req.run_id,
                                ExecSpec {
                                    name: format!("pr-gate-{name}"),
                                    argv: vec![
                                        "sh".to_string(),
                                        "-lc".to_string(),
                                        command.clone(),
                                    ],
                                    env: HashMap::new(),
                                    dir: String::new(),
                                    files: HashMap::new(),
                                    networks: Vec::new(),
                                },
                                timeout_secs,
                            )
                            .await
                        {
                            Ok((code, output)) => {
                                let passed = code == 0;
                                if !passed {
                                    failed_names.push(name.clone());
                                }
                                let duration_ms =
                                    u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                                receipts.push(serde_json::json!({
                                    "name": name,
                                    "command": command,
                                    "passed": passed,
                                    "exit_code": code,
                                    "duration_ms": duration_ms,
                                    "output": output.trim(),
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

                    let all_passed = failed_names.is_empty();
                    TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: all_passed,
                        result: serde_json::json!({
                            "passed": all_passed,
                            "checks": receipts,
                        }),
                        error: (!all_passed)
                            .then(|| format!("PR gates failed: {}", failed_names.join(", "))),
                    }
                }
                TurnJobKind::PushStage => {
                    if let Some(runner) = &self.runner
                        && let Ok(run_uuid) = Uuid::parse_str(&req.run_id)
                        && let Ok(pr_uuid) = Uuid::parse_str(&req.job_id)
                    {
                        let cache = self.pr_gate_cache_for(run_uuid);
                        let job_env = self.job_environment(runner, &cancel, run_uuid).await;
                        let turn_env = job_env.as_ref().map(|l| Arc::clone(&l.env));
                        return match runner
                            .stage_push_request_for_node(
                                &cancel,
                                run_uuid,
                                pr_uuid,
                                Some(cache),
                                turn_env,
                            )
                            .await
                        {
                            Ok(outcome) => TurnJobResult {
                                job_id: req.job_id,
                                run_id: req.run_id,
                                kind: TurnJobKind::PushStage,
                                ok: outcome.error.is_none(),
                                result: serde_json::json!({
                                    "branch": outcome.branch,
                                    "head_sha": outcome.head_sha.unwrap_or_default(),
                                    "state": outcome.state,
                                    "pr_url": outcome.pr_url,
                                    "already_settled": outcome.already_settled,
                                }),
                                error: outcome.error,
                            },
                            Err(err) => TurnJobResult {
                                job_id: req.job_id,
                                run_id: req.run_id,
                                kind: TurnJobKind::PushStage,
                                ok: false,
                                result: serde_json::Value::Null,
                                error: Some(err),
                            },
                        };
                    }

                    // Host-side fallback when `runner` is absent: never run `git push`
                    // inside the credential-free microVM. Bundle in the guest, copy the
                    // bundle to a host temp dir, and push from the host with `GH_TOKEN`.
                    let branch = req
                        .payload
                        .get("branch")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if branch.is_empty() {
                        return TurnJobResult {
                            job_id: req.job_id,
                            run_id: req.run_id,
                            kind: TurnJobKind::PushStage,
                            ok: false,
                            result: serde_json::Value::Null,
                            error: Some("push_stage branch must not be empty".to_string()),
                        };
                    }
                    let repo_url = req
                        .payload
                        .get("repo_url")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .and_then(vesper_runner::engine::push_staging::https_url)
                        .unwrap_or_default();
                    let staging_ref = req
                        .payload
                        .get("staging_ref")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("refs/heads/{branch}"));
                    let target_dir = req
                        .payload
                        .get("target_dir")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                        .unwrap_or(".")
                        .to_string();
                    let mut creds: PreparedCredentialBundle = req
                        .payload
                        .get("credentials")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    let token = creds
                        .env
                        .get("GH_TOKEN")
                        .or_else(|| creds.env.get("GITHUB_TOKEN"))
                        .cloned()
                        .unwrap_or_default();
                    vesper_node::zeroize_bundle(&mut creds);

                    if repo_url.is_empty() || token.is_empty() {
                        return TurnJobResult {
                            job_id: req.job_id,
                            run_id: req.run_id,
                            kind: TurnJobKind::PushStage,
                            ok: false,
                            result: serde_json::Value::Null,
                            error: Some(
                                "host-side push staging requires a github.com repo_url and GH_TOKEN"
                                    .to_string(),
                            ),
                        };
                    }

                    let guest_bundle =
                        vesper_runner::engine::push_staging::bundle_path(&req.job_id);
                    let bundle_cmd = vesper_runner::engine::push_staging::bundle_script(
                        &target_dir,
                        &format!("refs/heads/{branch}"),
                        &guest_bundle,
                    );
                    let bundle_res = self
                        .run_exec_capture(
                            &cancel,
                            &req.run_id,
                            ExecSpec {
                                name: "push-stage-bundle".to_string(),
                                argv: vec!["sh".to_string(), "-c".to_string(), bundle_cmd],
                                env: HashMap::new(),
                                dir: String::new(),
                                files: HashMap::new(),
                                networks: Vec::new(),
                            },
                            Some(120),
                        )
                        .await;
                    let host_res = match bundle_res {
                        Ok((0, out))
                            if out.contains(vesper_runner::engine::push_staging::BUNDLE_MARKER) =>
                        {
                            let tmp = tempfile::Builder::new()
                                .prefix("vesper-node-stage-")
                                .tempdir();
                            match tmp {
                                Ok(dir) => {
                                    let host_bundle = dir.path().join("push.bundle");
                                    let host_bare = dir.path().join("stage.git");
                                    match vesper_runner::engine::microvm_git::copy_guest_file_to_host(
                                        &cancel,
                                        self.mv.as_ref(),
                                        &req.run_id,
                                        &guest_bundle,
                                        &host_bundle,
                                        vesper_runner::engine::microvm_git::MAX_HOST_BUNDLE_BYTES,
                                    )
                                    .await
                                    {
                                        Ok(()) => {
                                            let host_ctx =
                                                vesper_runner::engine::execution::Ctx::new(
                                                    cancel.clone(),
                                                );
                                            let (push_out, push_err) =
                                                vesper_runner::engine::microvm_git::run_host_push_bundle(
                                                    &host_ctx,
                                                    &host_bundle,
                                                    &host_bare,
                                                    &repo_url,
                                                    &staging_ref,
                                                    &token,
                                                    true,
                                                )
                                                .await;
                                            if let Some(err) = push_err {
                                                Err(vesper_runner::engine::push_staging::push_error_detail(
                                                    &push_out,
                                                    Some(&err),
                                                ))
                                            } else {
                                                let sha = tokio::process::Command::new("git")
                                                    .arg("--git-dir")
                                                    .arg(&host_bare)
                                                    .args(["rev-parse", "--verify", "-q", "refs/heads/stage"])
                                                    .output()
                                                    .await
                                                    .ok()
                                                    .filter(|o| o.status.success())
                                                    .map(|o| {
                                                        String::from_utf8_lossy(&o.stdout)
                                                            .trim()
                                                            .to_string()
                                                    })
                                                    .unwrap_or_default();
                                                Ok(sha)
                                            }
                                        }
                                        Err(err) => Err(format!("read staged bundle: {err}")),
                                    }
                                }
                                Err(err) => Err(err.to_string()),
                            }
                        }
                        Ok((0, _)) => Err(format!(
                            "{branch} has no commits GitHub doesn't already have. Commit the work, then ask again."
                        )),
                        Ok((code, out)) => {
                            Err(format!("bundle {branch} exited {code}: {}", out.trim()))
                        }
                        Err(err) => Err(err.to_string()),
                    };

                    let cleanup = format!("rm -f {}", shell_quote(&guest_bundle));
                    let _ = self
                        .run_exec_capture(
                            &CancellationToken::new(),
                            &req.run_id,
                            ExecSpec {
                                name: "push-stage-cleanup".to_string(),
                                argv: vec!["sh".to_string(), "-c".to_string(), cleanup],
                                env: HashMap::new(),
                                dir: String::new(),
                                files: HashMap::new(),
                                networks: Vec::new(),
                            },
                            Some(30),
                        )
                        .await;

                    match host_res {
                        Ok(sha) => TurnJobResult {
                            job_id: req.job_id,
                            run_id: req.run_id,
                            kind: TurnJobKind::PushStage,
                            ok: true,
                            result: serde_json::json!({
                                "branch": branch,
                                "head_sha": sha,
                            }),
                            error: None,
                        },
                        Err(err) => TurnJobResult {
                            job_id: req.job_id,
                            run_id: req.run_id,
                            kind: TurnJobKind::PushStage,
                            ok: false,
                            result: serde_json::Value::Null,
                            error: Some(err),
                        },
                    }
                }
                TurnJobKind::Subagent => self.execute_subagent_job(req, cancel, event_tx).await,
            }
        })
    }
}

fn is_allowed_loopback_host(host: &str, port: u16) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}")
        || lower == format!("localhost:{port}")
        || lower == format!("[::1]:{port}")
}

/// Refuses requests whose `Host` header is not a loopback name for `port`.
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
    // The index mirrors this database, so it lives with it in the data
    // directory; a restore or import is caught by its generation check.
    cfg.search_index_dir = data_dir.join("search-index");

    let pool = connect(&cfg, shutdown.clone()).await?;
    if let Err(err) = vesper_search::configure(&pool, cfg.search_index_dir.clone()).await {
        tracing::warn!(err = %err, "search index directory not configured; using memory");
    }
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
    crate::serve::recover_interrupted_pushes(&pool).await;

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
    let fonts_dir = crate::app_wiring::resolve_fonts_dir(exe_dir);

    let secret_box = SecretBox::new(cfg.secrets_key.trim())
        .ok()
        .flatten()
        .map(Arc::new);
    let secrets_svc = vesper_db::secrets::Service::new(pool.clone(), secret_box.clone());

    let disable_runner = std::env::var("VESPER_APP_DISABLE_RUNNER")
        .ok()
        .is_some_and(|v| v.trim() == "1");
    let harness_secrets = WorkspaceSecrets::new(pool.clone(), secret_box.clone());
    let backend_env = std::env::var("RUNNER_BACKEND").unwrap_or_default();
    let backend_norm = backend_env.trim().to_ascii_lowercase();
    let is_fake = backend_norm == "fake";
    let is_bwrap = backend_norm == "bwrap";
    let require_harness_key = !is_fake;

    let services_cfg = ApplicationServicesConfig::new(pool.clone())
        .with_blobs(Some(Arc::clone(&blobs)))
        .with_secrets_key(secret_box.clone())
        .with_public_url(base_url.as_str())
        .with_data_dir(Some(data_dir.to_path_buf()))
        .with_artifact_bucket(cfg.blob.artifact_bucket.clone());
    let services = Arc::new(ApplicationServices::try_new(services_cfg)?);

    let media_svc = wiring::build_media_service(pool.clone(), secrets_svc);
    let speech_broker = Arc::new(vesper_comms::speech::Broker::new(Duration::from_secs(120)));
    let usage = wiring::build_usage_service(pool.clone(), !is_fake);
    let codegraph = Arc::new(vesper_runner::codegraph::Explorer::new(
        Some(pool.clone()),
        None,
    ));
    let nixpkgs_resolver: Arc<dyn ChannelResolver> = Arc::new(HydraChannelResolver::new());
    let design_worker_client = Some(Arc::new(vesper_knowledge::designs::Worker::local(
        fonts_dir.as_deref().map(|d| d.join("designs")),
    )));

    // Mirrors the runner below: microVM runs need the harness's stored key,
    // and a runner lists a plan login's models.
    let mut state = AppState::with_runs(
        pool.clone(),
        hub.clone(),
        Arc::clone(&blobs),
        cfg.version.as_str(),
        |runs| {
            configure_runs(runs, &harness_secrets, &pool, !is_fake);
            runs.rollover_context_tokens = cfg.rollover_context_tokens;
            runs.gemini_image_status = Some(wiring::gemini_image_status_fn(Arc::clone(&media_svc)));
        },
    )
    .with_urls(base_url.as_str(), base_url.as_str())
    .with_services(services)
    .with_usage(usage)
    .with_codegraph(codegraph)
    .with_speech_broker(Arc::clone(&speech_broker))
    .with_nixpkgs_resolver(Arc::clone(&nixpkgs_resolver))
    .with_custom_app_nix_scratch_dir(data_dir.join("custom-app-nix"))
    .with_artifact_bucket(cfg.blob.artifact_bucket.as_str());
    state.anonymous_api = false;
    state.companion_enabled = args
        .companion_addr
        .as_deref()
        .is_some_and(|a| !a.trim().is_empty());
    state
        .runner_starting
        .store(!disable_runner, Ordering::SeqCst);

    crate::wiring::start_workloads(&state, bg_cancel.clone(), cfg.runner.playground_idle_ttl);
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
    .await
    .with_node_leases(Arc::clone(&state.node_leases), base_url.clone())
    .with_node_jobs(
        Arc::clone(&state.node_jobs),
        Arc::clone(&state.node_leases),
        state.nixpkgs_resolver.clone(),
    );

    if let Some(sb) = &secret_box {
        state = state.with_secret_box(Arc::clone(sb));
    }
    if let Some(fonts_dir) = &fonts_dir {
        state = state.with_pdf_fonts_dir(fonts_dir.clone());
    }
    if let Some(sem) = workers.semantic() {
        state = state.with_semantic(sem);
    }
    if let Some(fs_svc) = workers.folder_sync() {
        state = state.with_folder_sync(fs_svc);
    }
    if let Some(bridge) = workers.msg_bridge() {
        state = state.with_msg_bridge(bridge);
    }
    if let Some(mail) = workers.mail() {
        state = state.with_mail(mail);
    }
    if let Some(push) = workers.push() {
        state = state.with_push(push);
    }

    let runner_starting = Arc::clone(&state.runner_starting);
    let custom_app_vm = Arc::clone(&state.custom_app_vm);
    let desktop_vm = Arc::clone(&state.desktop_vm);
    let nixpkgs_rev_hook = Arc::clone(&state.nixpkgs_rev_hook);
    let companion_info = Arc::clone(&state.companion_info);
    let rootfs_status = Arc::new(RwLock::new(RootfsStatus::checking()));
    // Mount `/api/v1/system/vm-image` outside auth middleware so the native shell
    // can poll VM image readiness during startup.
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
        if let Ok(mut guard) = companion_info.write() {
            *guard = Some(CompanionRuntimeInfo {
                enabled: true,
                port: srv.local_addr().port(),
                cert_fingerprint: srv.fingerprint_sha256().to_string(),
            });
        }
        companion_server = Some(srv);
    }

    let runner_cancel = CancellationToken::new();
    let mut runner_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut loopback_node_handle: Option<LoopbackNodeLinkHandle> = None;
    let mut host_node_handle: Option<LoopbackNodeLinkHandle> = None;

    if !disable_runner {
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
        let loopback_slot_limit = u32::try_from(max_concurrent.max(1)).unwrap_or(4);
        // Turns always run over the loopback Node Link; the host-local `Runner`
        // below only does host work (sign-ins, listings, playgrounds, sweeps).
        let mut node_token =
            provision_local_loopback_node(&pool, &backend_norm, loopback_slot_limit, &cfg.version)
                .await?;
        let local_origin = wiring::localhost_url(&base_url);
        let rcfg = RunnerConfig {
            id: format!("app-runner-{}", Uuid::new_v4()),
            max_concurrent,
            mcp_url: mcp_url.clone(),
            host_mcp_url,
            grace: Duration::from_secs(30),
            log_bucket: "run-logs".to_string(),
            attachment_bucket: cfg.blob.artifact_bucket.clone(),
            version: cfg.version.clone(),
            require_harness_key,
            model_prices: wiring::to_price_table(&cfg.runner.model_prices),
            chat_idle_ttl: cfg.runner.chat_idle_ttl,
            warm_session_ttl: DEFAULT_WARM_SESSION_TTL,
            max_hold: cfg.runner.max_hold,
            max_hold_attempts: i32::try_from(cfg.runner.max_hold_attempts).unwrap_or(i32::MAX),
            repo_map: cfg.runner.repo_map,
            playgrounds: PlaygroundConfig {
                ports: wiring::app_playground_ports(&cfg.runner.playground_ports),
                host: "127.0.0.1".to_string(),
                idle_ttl: cfg.runner.playground_idle_ttl,
                origins: wiring::origins(&[&base_url, &local_origin]),
            },
            failed_workspace_ttl: Some(cfg.runner.failed_workspace_ttl),
            checkpoint_retry_ttl: Some(cfg.runner.checkpoint_retry_ttl),
            max_runs_disk_bytes: Some(cfg.runner.max_runs_disk_gb.saturating_mul(1 << 30)),
            crates_cache_max_bytes: Some(cfg.runner.crates_cache_max_gb.saturating_mul(1 << 30)),
            build_cache_max_bytes: Some(cfg.runner.build_cache_max_gb.saturating_mul(1 << 30)),
            build_cache_max_age: Some(Duration::from_secs(
                cfg.runner
                    .build_cache_max_age_days
                    .saturating_mul(24 * 3600),
            )),
            git_cache_max_bytes: Some(cfg.runner.git_cache_max_gb.saturating_mul(1 << 30)),
            git_cache_max_age: Some(Duration::from_secs(
                cfg.runner.git_cache_max_age_days.saturating_mul(24 * 3600),
            )),
            ..RunnerConfig::default()
        };

        let mut designs_svc = vesper_knowledge::designs::Service::new(pool.clone(), None);
        designs_svc.worker = design_worker_client;
        designs_svc.blobs = Some(Arc::clone(&blobs));
        designs_svc.bucket = cfg.blob.artifact_bucket.clone();
        let designs_adapter = Arc::new(wiring::DesignDraftsAdapter(Arc::new(designs_svc)));
        let media_adapter = Arc::new(wiring::MediaAdapter(media_svc));
        let recall_adapter = workers.semantic().map(|sem| {
            Arc::new(wiring::RecallAdapter {
                pool: pool.clone(),
                semantic: sem,
            })
        });
        let session_auth = Arc::new(wiring::SessionAuthAdapter(pool.clone()));
        let on_heartbeat: Arc<dyn Fn() + Send + Sync> = {
            let starting = Arc::clone(&runner_starting);
            Arc::new(move || starting.store(false, Ordering::SeqCst))
        };

        if is_fake {
            if let Ok(mut g) = rootfs_status.write() {
                *g = RootfsStatus::ready(&data_dir.join("images"));
            }
            let handle_res = spawn_local_loopback_node(
                &base_url,
                &node_token,
                data_dir.join("loopback-node"),
                loopback_slot_limit,
                vesper_node::NodeSandboxMode::Process,
            )
            .await;
            vesper_node::zeroize_string(&mut node_token);
            loopback_node_handle = Some(handle_res?);
            runner_starting.store(false, Ordering::SeqCst);
        } else if is_bwrap {
            if let Ok(mut g) = rootfs_status.write() {
                *g = RootfsStatus::ready(&data_dir.join("images"));
            }
            let handle_res = spawn_local_loopback_node(
                &base_url,
                &node_token,
                data_dir.join("loopback-node"),
                loopback_slot_limit,
                vesper_node::NodeSandboxMode::Bwrap,
            )
            .await;
            vesper_node::zeroize_string(&mut node_token);
            loopback_node_handle = Some(handle_res?);
            runner_starting.store(false, Ordering::SeqCst);
        } else {
            // The host node runs turns the person asked to run on this machine
            // directly (no sandbox). A startup failure only costs that feature.
            if std::env::var("VESPER_HOST_RUNNER")
                .map(|v| v.trim() != "0")
                .unwrap_or(true)
            {
                match provision_local_host_node(&pool, 2, &cfg.version).await {
                    Ok(mut host_token) => {
                        let spawned = spawn_local_host_node(
                            &base_url,
                            &host_token,
                            data_dir.join("host-node"),
                            2,
                        )
                        .await;
                        vesper_node::zeroize_string(&mut host_token);
                        match spawned {
                            Ok(h) => host_node_handle = Some(h),
                            Err(err) => {
                                tracing::warn!(err = %err, "failed to start host runner node");
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(err = %err, "failed to provision host runner node");
                    }
                }
            }
            // Ensure rootfs (potentially downloading with live `/api/v1/system/vm-image`
            // progress) and boot the microVM backend asynchronously so `vesper app`
            // prints `VESPER_READY_URL=` and serves HTTP immediately.
            let cfg_clone = cfg.clone();
            let data_dir_buf = data_dir.to_path_buf();
            let exe_dir_buf = exe_dir.map(Path::to_path_buf);
            let api_router_clone = api_router.clone();
            let base_url_clone = base_url.clone();
            let loopback_url = base_url.clone();
            let pool_clone = pool.clone();
            let blobs_clone = Arc::clone(&blobs);
            let hub_clone = hub.clone();
            let rootfs_status_clone = Arc::clone(&rootfs_status);
            let harness_secrets = Arc::clone(&harness_secrets);
            let cancel = runner_cancel.clone();
            let starting_done = Arc::clone(&runner_starting);
            runner_task = Some(tokio::spawn(async move {
                let rootfs_res = tokio::select! {
                    r = vz::ensure_rootfs(
                        &cfg_clone.runner.rootfs_path,
                        &data_dir_buf,
                        exe_dir_buf.as_deref(),
                        Arc::clone(&rootfs_status_clone),
                    ) => r,
                    () = cancel.cancelled() => {
                        starting_done.store(false, Ordering::SeqCst);
                        return;
                    }
                };
                let rootfs_path = match rootfs_res {
                    Ok(p) => p,
                    Err(err) => {
                        tracing::warn!(err = %err, "vesper app rootfs unavailable; microvm runner inactive");
                        starting_done.store(false, Ordering::SeqCst);
                        return;
                    }
                };
                let vm_dir = data_dir_buf.join("vm");
                let guest_mcp_url = mcp_url.clone();
                let (mv, vz_proc, _rootfs) = match build_microvm_backend_with_rootfs(
                    &cfg_clone,
                    &vm_dir,
                    Some(&data_dir_buf),
                    exe_dir_buf.as_deref(),
                    rootfs_path,
                    mcp_url,
                    Some(api_router_clone),
                    base_url_clone,
                    &harness_secrets,
                    true,
                )
                .await
                {
                    Ok(tuple) => tuple,
                    Err(err) => {
                        tracing::warn!(err = %err, "vesper app microvm runner inactive");
                        if let Ok(mut g) = rootfs_status_clone.write() {
                            *g = RootfsStatus::error(err.to_string());
                        }
                        starting_done.store(false, Ordering::SeqCst);
                        return;
                    }
                };

                {
                    let mut vm_guard = custom_app_vm.write().await;
                    *vm_guard = Some(Arc::new(wiring::MicroVmCustomAppAdapter(Arc::clone(&mv))));
                }
                {
                    let mut dt_guard = desktop_vm.write().await;
                    *dt_guard = mv
                        .desktop_vm_manager()
                        .map(|m| m as Arc<dyn vesper_runner::engine::desktop_vm::DesktopVmBackend>);
                }
                {
                    let mv_for_hook = Arc::clone(&mv);
                    if let Ok(mut hook_guard) = nixpkgs_rev_hook.write() {
                        *hook_guard = Some(Arc::new(move |rev: String| {
                            mv_for_hook.set_nixpkgs_rev(&rev);
                        }));
                    }
                }

                let caps = microvm_caps(&mv);
                let mut runner = Runner::new(rcfg, pool_clone, Arc::clone(&mv) as Arc<dyn Backend>);
                runner.caps = caps;
                runner.chat_refs = vesper_http::chat_ports::canvas_chat_refs();
                runner.host_git = Some(Arc::clone(&mv) as _);
                let blob_adapter = Arc::new(BlobAdapter(blobs_clone));
                runner.blobs = Some(Arc::clone(&blob_adapter) as _);
                runner.attachments = Some(blob_adapter as _);
                runner.events = Some(Arc::new(hub_clone));
                runner.secret_box = secret_box;
                crate::wiring::wire_runner_collaborators(
                    &mut runner,
                    &crate::wiring::github_api_url_from_env(),
                );
                configure_runner(&mut runner, &harness_secrets);
                runner.code_graph = Some(Arc::new(NativeCodeGraphEngine::new()));
                runner.nixpkgs_resolver = Some(nixpkgs_resolver);
                runner.media = Some(media_adapter as _);
                if let Some(recall) = recall_adapter {
                    runner.recall = Some(recall as _);
                }
                runner.design_drafts = Some(designs_adapter as _);
                runner.playground_auth = Some(session_auth as _);
                runner.on_heartbeat = Some(on_heartbeat);
                let runner = Arc::new(runner);
                // Node Link runs this host's turns, so `Runner::run` doesn't
                // run here; its workspace sweeps (checkpoint then remove ended
                // runs, idle chats, orphans, the `runs/` disk budget) still
                // need this host's backend.
                let host_sweeps = {
                    let runner = Arc::clone(&runner);
                    let cancel = cancel.clone();
                    tokio::spawn(async move { runner.run_host_sweeps(cancel).await })
                };

                let mut mv_loopback_handle: Option<LoopbackNodeLinkHandle> = None;
                {
                    let mut node_token = node_token;
                    let loopback_dir = data_dir_buf.join("loopback-node");
                    let _ = tokio::fs::create_dir_all(&loopback_dir).await;
                    match vesper_node::NodeCasBlobClient::new(vesper_node::NodeCasBlobConfig::new(
                        &loopback_dir,
                        &loopback_url,
                        &node_token,
                    )) {
                        Ok(blob_client) => {
                            let workload_handler =
                                Arc::new(crate::node_workloads::MicroVmWorkloadHandler::new(
                                    Arc::clone(&mv),
                                    cancel.clone(),
                                ));
                            let executor: Arc<dyn vesper_node::TurnExecutor> =
                                Arc::new(MicroVmNodeTurnExecutor {
                                    workloads: workload_handler.clone(),
                                    mv: Arc::clone(&mv),
                                    blobs: Arc::new(blob_client),
                                    guest_mcp_url,
                                    runner: Some(Arc::clone(&runner)),
                                    pr_gate_caches: Arc::new(std::sync::Mutex::new(HashMap::new())),
                                    turn_envs: Arc::new(std::sync::Mutex::new(HashMap::new())),
                                });
                            let job_registry =
                                crate::node_jobs::build_microvm_job_registry(Arc::clone(&mv));
                            let mv_for_cfg = Arc::clone(&mv);
                            let config_handler: vesper_node::NodeConfigHandler =
                                Arc::new(move |rev: Option<String>| {
                                    if let Some(r) = rev {
                                        mv_for_cfg.set_nixpkgs_rev(&r);
                                    }
                                });
                            match crate::runner_node_cmd::spawn_loopback_node_link_full(
                                &loopback_url,
                                &node_token,
                                LOOPBACK_APP_NODE_ID,
                                loopback_slot_limit,
                                executor,
                                job_registry,
                                Some(workload_handler),
                                Some(config_handler),
                            )
                            .await
                            {
                                Ok(h) => mv_loopback_handle = Some(h),
                                Err(err) => {
                                    tracing::warn!(
                                        err = %err,
                                        "failed to attach microVM loopback NodeLinkClient"
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                err = %err,
                                "failed to create microVM loopback NodeCasBlobClient"
                            );
                        }
                    }
                    vesper_node::zeroize_string(&mut node_token);
                }

                starting_done.store(false, Ordering::SeqCst);
                cancel.cancelled().await;

                if let Some(h) = mv_loopback_handle {
                    let _ = tokio::time::timeout(Duration::from_secs(5), h.shutdown()).await;
                }
                // Let an in-flight sweep stop before the backend closes.
                let _ = tokio::time::timeout(Duration::from_secs(5), host_sweeps).await;

                {
                    if let Ok(mut hook_guard) = nixpkgs_rev_hook.write() {
                        *hook_guard = None;
                    }
                }
                {
                    let mut vm_guard = custom_app_vm.write().await;
                    *vm_guard = None;
                }
                {
                    let mut dt_guard = desktop_vm.write().await;
                    *dt_guard = None;
                }
                starting_done.store(false, Ordering::SeqCst);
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
    if let Some(h) = loopback_node_handle {
        let _ = tokio::time::timeout(Duration::from_secs(5), h.shutdown()).await;
    }
    if let Some(h) = host_node_handle {
        let _ = tokio::time::timeout(Duration::from_secs(5), h.shutdown()).await;
    }
    workers.stop().await;
    if let Some(srv) = companion_server {
        srv.stop().await;
    }
    if let Some(handle) = runner_task {
        let _ = tokio::time::timeout(Duration::from_secs(35), handle).await;
    }
    speech_broker.close();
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

    let res: anyhow::Result<()> = async {
        if effective_archive.is_dir() {
            importer.import_dir(&effective_archive).await?;
        } else {
            let data = fs::read(&effective_archive)?;
            importer.import_bytes(&data, "").await?;
        }
        Ok(())
    }
    .await;

    pool.close().await;
    if let Some(cluster) = pg_cluster
        && let Err(err) = cluster.stop(pgembed::STOP_GRACE).await
    {
        return Err(anyhow::Error::from(err).context("stop imported Postgres cluster"));
    }
    res
}

/// Builds the shell snippet appended to `chat_repo_setup_script` when a
/// microVM turn needs to hydrate a saved checkpoint ref from `origin`.
///
/// Accepts hidden refs (`refs/vesper/checkpoints/...`), legacy checkpoint
/// branches (`vesper-checkpoint/...`, including ones migrated to hidden refs),
/// and bare shadow-checkpoint suffixes stored under `refs/vesper/checkpoints/`.
fn microvm_checkpoint_hydrate_script(cp: &str) -> String {
    let cp = cp.trim();
    if cp.is_empty() || cp.starts_with('-') {
        return String::new();
    }
    let mut fetch_cmd = vesper_runner::repositories::fetch_checkpoint(cp);
    if !cp.starts_with("refs/") && !cp.starts_with("vesper-checkpoint/") {
        let hidden = format!("refs/vesper/checkpoints/{}", cp.trim_matches('/'));
        fetch_cmd.push_str(&format!(
            " || git fetch --quiet origin {} 2>/dev/null",
            vesper_runner::engine::backend::shell_quote(&hidden)
        ));
    }
    let clean = cp.replace('\'', "");
    format!(
        "\nif {fetch_cmd}; then git checkout -q -f --detach FETCH_HEAD; echo '→ recovered checkpoint {clean}'; else echo '→ checkpoint {clean} is no longer on origin: starting without it'; fi\n"
    )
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

    #[test]
    fn microvm_caps_wires_usage_prober_and_model_lister() {
        let mv = Arc::new(MicroVm::new(MicroVmConfig::default()));
        let caps = microvm_caps(&mv);
        assert!(caps.usage_prober.is_some());
        assert!(caps.model_lister.is_some());
        assert!(caps.login_starter.is_some());
        assert!(caps.host_folders.is_some());
        assert!(caps.spares.is_some());
        assert!(caps.playground.is_some());
    }

    #[tokio::test]
    async fn doctor_report_formats_json_and_text() {
        let svc = doctor::Service::new(None, None, None);
        let rep = svc.run(Uuid::nil()).await;
        assert_eq!(rep.checks.len(), 6);
        let json_str = doctor::format_json(&rep).expect("format doctor json");
        let parsed: serde_json::Value = serde_json::from_str(&json_str).expect("valid json");
        assert!(parsed.get("overall").is_some());
        assert!(parsed.get("go_version").is_some());

        let text = doctor::format_text(&rep);
        assert!(text.contains("vesper doctor"));
        assert!(text.contains("Postgres & Schema"));
    }

    #[test]
    fn microvm_checkpoint_hydrate_script_recovers_hidden_legacy_and_suffix_refs() {
        use std::process::Command;
        use vesper_runner::engine::prepare::chat_repo_setup_script;

        fn git(dir: &Path, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} in {dir:?} failed:\n{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let bare = tmp.path().join("origin.git");
        let seed = tmp.path().join("seed");
        git(
            tmp.path(),
            &["init", "-q", "--bare", bare.to_str().unwrap()],
        );
        git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                seed.to_str().unwrap(),
            ],
        );
        git(&seed, &["checkout", "-q", "-B", "main"]);
        std::fs::write(seed.join("state.txt"), "base\n").unwrap();
        git(&seed, &["add", "state.txt"]);
        git(&seed, &["commit", "-q", "-m", "base"]);
        git(&seed, &["push", "-q", "origin", "main"]);

        let cases = [
            (
                "hidden",
                "refs/vesper/checkpoints/chat/abc/run1",
                "refs/vesper/checkpoints/chat/abc/run1",
            ),
            (
                "legacy-moved",
                "vesper-checkpoint/chat/abc/moved",
                "refs/vesper/checkpoints/chat/abc/moved",
            ),
            (
                "bare-suffix",
                "shadow-run-42",
                "refs/vesper/checkpoints/shadow-run-42",
            ),
        ];

        for (label, stored, remote_ref) in cases {
            std::fs::write(seed.join("state.txt"), format!("{label}\n")).unwrap();
            git(&seed, &["add", "state.txt"]);
            git(&seed, &["commit", "-q", "-m", label]);
            let want_sha = git(&seed, &["rev-parse", "HEAD"]);
            git(
                &seed,
                &["push", "-q", "origin", &format!("HEAD:{remote_ref}")],
            );

            let ws = tmp.path().join(format!("ws-{label}"));
            std::fs::create_dir_all(&ws).unwrap();
            let mut script = chat_repo_setup_script(
                &format!("file://{}", bare.display()),
                &[],
                "Tester",
                "test@example.com",
            );
            script.push_str(&microvm_checkpoint_hydrate_script(stored));

            let out = Command::new("sh")
                .args(["-c", &script])
                .current_dir(&ws)
                .output()
                .expect("run setup+hydrate script");
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success(), "{label}: script failed:\n{combined}");
            assert_eq!(
                git(&ws, &["rev-parse", "HEAD"]),
                want_sha,
                "{label}: wrong HEAD:\n{combined}"
            );
            assert_eq!(
                std::fs::read_to_string(ws.join("state.txt")).unwrap(),
                format!("{label}\n"),
                "{label}: checkpoint content not restored"
            );
        }

        // Missing checkpoint degrades cleanly instead of failing the setup script.
        let ws_missing = tmp.path().join("ws-missing");
        std::fs::create_dir_all(&ws_missing).unwrap();
        let mut script = chat_repo_setup_script(
            &format!("file://{}", bare.display()),
            &[],
            "Tester",
            "test@example.com",
        );
        script.push_str(&microvm_checkpoint_hydrate_script(
            "refs/vesper/checkpoints/chat/abc/deleted",
        ));
        let out = Command::new("sh")
            .args(["-c", &script])
            .current_dir(&ws_missing)
            .output()
            .expect("run missing checkpoint script");
        assert!(
            out.status.success(),
            "missing checkpoint should fall back gracefully: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(ws_missing.join("state.txt")).unwrap(),
            "base\n"
        );
    }
}
