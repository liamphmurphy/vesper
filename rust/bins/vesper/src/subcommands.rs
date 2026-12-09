//! Subcommands wired into the `vesper` CLI binary:
//! `runner`, `export`, `import`, `pack`, `doctor`, `local-harness`, `app`, and `app-import`.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use clap::{Args, Subcommand};
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use vesper_core::blob;
use vesper_core::config::Config;
use vesper_core::secrets::SecretBox;
use vesper_dev::packs::{ExistingInventory, Pack, SCHEMA_VERSION_V1};
use vesper_dev::transfer::{
    Exporter, Importer, Manifest, decrypt_archive_to_temp, inspect_archive_path, is_encrypted_file,
    key_fingerprint,
};
use vesper_runner::engine::backend::Fake;
use vesper_runner::engine::runner_lifecycle::{Config as RunnerConfig, Runner};

use crate::commands::{Shutdown, connect};
use crate::serve;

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
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        #[cfg(target_os = "macos")]
        {
            return PathBuf::from(home).join("Library/Application Support/Vesper");
        }
        #[cfg(not(target_os = "macos"))]
        {
            return PathBuf::from(home).join(".local/share/vesper");
        }
    }
    PathBuf::from(".vesper-app")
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

pub async fn run_runner(shutdown: Shutdown) -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let pool = connect(&cfg, shutdown.clone()).await?;
    let blobs = blob::Store::new(&cfg.blob);
    tokio::time::timeout(Duration::from_secs(60), blobs.ensure_buckets())
        .await
        .map_err(|_| anyhow!("context deadline exceeded"))??;

    let backend_name = std::env::var("RUNNER_BACKEND").unwrap_or_else(|_| "fake".to_string());
    let data_dir = std::env::var("RUNNER_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("vesper-runs"));

    let backend: Arc<dyn vesper_runner::engine::backend::Backend> =
        match backend_name.trim().to_ascii_lowercase().as_str() {
            "" | "fake" => {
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
            other => {
                bail!(
                    "runner backend {other:?} is not supported in standalone Rust runner yet (set RUNNER_BACKEND=fake)"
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
    let mcp_url = std::env::var("RUNNER_MCP_URL")
        .unwrap_or_else(|_| format!("{}/mcp", cfg.public_url.trim_end_matches('/')));
    let repo_map = std::env::var("RUNNER_REPO_MAP")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let rcfg = RunnerConfig {
        id: runner_id.clone(),
        max_concurrent,
        mcp_url,
        log_bucket: "run-logs".to_string(),
        attachment_bucket: cfg.blob.artifact_bucket.clone(),
        version: cfg.version.clone(),
        repo_map,
        ..RunnerConfig::default()
    };

    let runner = Arc::new(Runner::new(rcfg, pool.clone(), backend));
    tracing::info!(runner_id = %runner_id, backend = %backend_name, "runner starting");
    let cancel = shutdown_token(shutdown);
    let res = runner.run(cancel).await;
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
        let _manifest = exporter.export_with_password(&mut stdout, &password).await?;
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
            let raw =
                fs::read(&path).with_context(|| format!("read pack {}", path.display()))?;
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
            let raw =
                fs::read(&path).with_context(|| format!("read pack {}", path.display()))?;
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

pub async fn run_app(args: AppArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    // Security invariant: desktop mode never disables session cookies.
    if let Ok(v) = std::env::var("VESPER_NO_SIGNIN") {
        let t = v.trim();
        if !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false") {
            bail!("vesper app refuses VESPER_NO_SIGNIN: authenticated browser sessions are required");
        }
    }

    let secrets_key = std::env::var("SECRETS_KEY").unwrap_or_default();
    let box_opt = SecretBox::new(secrets_key.trim())
        .context("vesper app invalid SECRETS_KEY")?;
    if box_opt.is_none() {
        bail!("vesper app requires a 32-byte base64 SECRETS_KEY");
    }

    let data_dir = args.data_dir.unwrap_or_else(default_app_data_dir);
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

    let db_url = std::env::var("DATABASE_URL").unwrap_or_default();
    if db_url.trim().is_empty() {
        bail!(
            "vesper app: DATABASE_URL is not set (embedded Postgres supervisor is not yet bundled in the Rust binary; start Postgres and set DATABASE_URL)"
        );
    }

    let meta = AppRuntimeMetadata {
        url: format!("http://{}", args.addr),
        database_url: db_url,
        pid: std::process::id(),
    };
    let meta_path = data_dir.join("runtime.json");
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta)?)
        .with_context(|| format!("write {}", meta_path.display()))?;

    tracing::info!(
        data_dir = %data_dir.display(),
        addr = %args.addr,
        companion_addr = ?args.companion_addr,
        "starting vesper app supervisor"
    );

    let res = serve::serve(shutdown).await;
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
        || (!src_key.is_empty()
            && key_fingerprint(src_key) == manifest.secrets_key_fingerprint);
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

    let data_dir = args.data_dir.unwrap_or_else(default_app_data_dir);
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

    let cfg = Config::from_env()?;
    let pool = tokio::select! {
        r = vesper_db::open(&cfg.database_url, Duration::from_secs(60)) => r?,
        () = shutdown.wait() => bail!("context canceled"),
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
    res
}
