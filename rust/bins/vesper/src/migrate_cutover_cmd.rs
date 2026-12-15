//! CLI entrypoint for resumable content-addressed instance cutover (`vesper migrate --to https://...`).
//!
//! Two-phase architecture:
//! - **Phase A (Online CAS Blob Pre-Sync):** enumerates local buckets, computes
//!   streaming SHA-256 digests, probes `/missing-blobs` in batches so existing
//!   remote `.cas/` digests link with zero network upload, and streams only
//!   missing blobs via `PUT .../blobs/{sha256}`. With `--blobs-only`, exits
//!   after Phase A while keeping local Vesper live.
//! - **Phase B (Catalog Snapshot & Commit):** syncs any remaining delta blobs,
//!   exports a consistent `REPEATABLE READ` Postgres catalog snapshot via
//!   `vesper_dev::transfer::export::Exporter`, uploads per-table chunks to
//!   `/tables`, atomically commits via `/commit`, and prints a verification
//!   summary.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use chrono::{DateTime, Utc};
use clap::Args;
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;
use vesper_core::blob::{self, BlobError};
use vesper_core::config::{BlobConfig, Config};
use vesper_core::pgembed;
use vesper_desktop::paths::DesktopDirs;
use vesper_dev::transfer::export::Exporter;
use vesper_dev::transfer::{
    BucketEntry, MANIFEST_NAME, MIN_PASSPHRASE_CHARS, Manifest, ObjectEntry,
    decrypt_archive_to_temp, discover, exclude_blob_reason, is_encrypted_file, key_fingerprint,
    seal_handover,
};
use vesper_http::routes::instance_migrate::{
    MigrateBeginRequest, MigrateBeginResponse, MigrateBlobObjectRef, MigrateCommitResponse,
    MigrateHandoverRequest, MissingBlobsRequest, MissingBlobsResponse, StageTableRequest,
    StageTableResponse,
};

use crate::commands::Shutdown;

const DEFAULT_TOKEN_ENV: &str = "VESPER_MIGRATE_TOKEN";
const DEFAULT_STATE_FILE: &str = ".vesper-migrate-state.json";
const MISSING_BLOBS_BATCH_SIZE: usize = 100;
const BLOB_STREAM_CHUNK_BYTES: usize = 64 * 1024;
const TABLE_UPLOAD_CHUNK_BYTES: usize = 2 * 1024 * 1024;

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrateArgs {
    /// Target remote Vesper server URL for resumable instance cutover (when omitted, runs SQL schema migrations).
    #[arg(long = "to")]
    pub to: Option<String>,
    /// Environment variable holding the target owner bearer/device token (defaults to `VESPER_MIGRATE_TOKEN`).
    #[arg(long = "token-env")]
    pub token_env: Option<String>,
    /// Path to local JSON checkpoint state file for resumable blob/table uploads.
    #[arg(long = "state-file")]
    pub state_file: Option<PathBuf>,
    /// Replace existing workspace data on the target server.
    #[arg(long = "replace", default_value_t = false)]
    pub replace: bool,
    /// Environment variable holding the owner passphrase that seals `SECRETS_KEY` for the target
    /// (required when the source has encrypted secrets; the target needs the same passphrase in
    /// `VESPER_MIGRATE_PASSPHRASE`).
    #[arg(long = "passphrase-env")]
    pub passphrase_env: Option<String>,
    /// Move a Vesper backup archive (`.zip`, or `.vesper.enc` with `--archive-password-env`)
    /// to the target instead of this machine's live instance.
    #[arg(long = "from-archive")]
    pub from_archive: Option<PathBuf>,
    /// Environment variable holding the backup password of an encrypted `--from-archive`.
    #[arg(long = "archive-password-env")]
    pub archive_password_env: Option<String>,
    /// Environment variable holding the `SECRETS_KEY` the archive's secrets are sealed with.
    #[arg(long = "archive-key-env")]
    pub archive_key_env: Option<String>,
    /// Import without the archive's sealed secrets (nothing is handed over).
    #[arg(long = "drop-secrets", default_value_t = false)]
    pub drop_secrets: bool,
    /// Run Phase A online CAS blob pre-sync only without final table cutover.
    #[arg(long = "blobs-only", default_value_t = false)]
    pub blobs_only: bool,
}

// ---------------------------------------------------------------------------
// Resumable Checkpoint State
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateCheckpointState {
    pub target_url: String,
    pub session_id: Uuid,
    pub source_schema_version: i64,
    #[serde(default)]
    pub key_fingerprint: String,
    #[serde(default)]
    pub replace: bool,
    #[serde(default)]
    pub uploaded_digests: BTreeSet<String>,
    #[serde(default)]
    pub linked_objects: BTreeSet<String>,
    #[serde(default)]
    pub uploaded_tables: BTreeSet<String>,
    /// The target accepted the secrets envelope for this session.
    #[serde(default)]
    pub handover_sent: bool,
    pub updated_at: DateTime<Utc>,
}

impl MigrateCheckpointState {
    pub fn new(
        target_url: String,
        session_id: Uuid,
        source_schema_version: i64,
        key_fingerprint: String,
        replace: bool,
    ) -> Self {
        Self {
            target_url,
            session_id,
            source_schema_version,
            key_fingerprint,
            replace,
            uploaded_digests: BTreeSet::new(),
            linked_objects: BTreeSet::new(),
            uploaded_tables: BTreeSet::new(),
            handover_sent: false,
            updated_at: Utc::now(),
        }
    }

    pub fn object_key(bucket: &str, key: &str, sha256: &str) -> String {
        format!("{bucket}/{key}@{sha256}")
    }
}

pub fn load_checkpoint(path: &Path, expected_target_url: &str) -> Option<MigrateCheckpointState> {
    let raw = fs::read(path).ok()?;
    let state: MigrateCheckpointState = serde_json::from_slice(&raw).ok()?;
    if state.target_url != expected_target_url || state.session_id.is_nil() {
        return None;
    }
    Some(state)
}

pub fn save_checkpoint(path: &Path, state: &mut MigrateCheckpointState) -> anyhow::Result<()> {
    state.updated_at = Utc::now();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("create checkpoint parent dir {}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(DEFAULT_STATE_FILE);
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    let mut payload = serde_json::to_vec_pretty(state).context("serialize migrate checkpoint")?;
    payload.push(b'\n');

    {
        let mut f = fs::File::create(&tmp_path)
            .with_context(|| format!("create temp checkpoint {}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod 0600 {}", tmp_path.display()))?;
        }
        f.write_all(&payload)
            .with_context(|| format!("write temp checkpoint {}", tmp_path.display()))?;
        f.sync_all()
            .with_context(|| format!("sync temp checkpoint {}", tmp_path.display()))?;
    }
    fs::rename(&tmp_path, path).with_context(|| format!("commit checkpoint {}", path.display()))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// URL, Header & Base64 Helpers
// ---------------------------------------------------------------------------

pub fn normalize_target_base_url(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("--to requires a target Vesper server URL (e.g. https://vesper.tailnet.ts.net)");
    }
    let parsed =
        reqwest::Url::parse(trimmed).with_context(|| format!("invalid --to URL {trimmed:?}"))?;
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        bail!("--to URL must use https:// (or http:// for local/private testing), got {scheme:?}");
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        bail!("--to URL must include a hostname");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!(
            "--to URL must not embed credentials; pass the owner bearer token via VESPER_MIGRATE_TOKEN"
        );
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("--to URL must be a base origin/path without query or fragment");
    }
    if scheme == "http"
        && let Some(host) = parsed.host_str()
        && !matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
    {
        tracing::warn!(
            host = %host,
            "target URL uses plaintext http://; prefer https:// (e.g. Tailscale HTTPS) outside private WireGuard links"
        );
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

pub fn build_auth_headers(raw_token: &str) -> anyhow::Result<HeaderMap> {
    let token = raw_token.trim();
    if token.is_empty() {
        bail!("target migration bearer token must not be empty");
    }
    if token.contains(['\r', '\n']) {
        bail!("target migration bearer token must not contain newlines");
    }
    let val = HeaderValue::from_str(&format!("Bearer {token}"))
        .context("target migration bearer token contains invalid HTTP header bytes")?;
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, val);
    Ok(headers)
}

pub fn percent_encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

pub fn build_begin_url(base_url: &str) -> String {
    format!(
        "{}/api/v1/instance/migrate/begin",
        base_url.trim_end_matches('/')
    )
}

pub fn build_missing_blobs_url(base_url: &str, session_id: Uuid) -> String {
    format!(
        "{}/api/v1/instance/migrate/{session_id}/missing-blobs",
        base_url.trim_end_matches('/')
    )
}

pub fn build_put_blob_url(
    base_url: &str,
    session_id: Uuid,
    sha256: &str,
    bucket: &str,
    key: &str,
) -> String {
    format!(
        "{}/api/v1/instance/migrate/{session_id}/blobs/{sha256}?bucket={}&key={}",
        base_url.trim_end_matches('/'),
        percent_encode_query_component(bucket),
        percent_encode_query_component(key),
    )
}

pub fn build_stage_tables_url(base_url: &str, session_id: Uuid) -> String {
    format!(
        "{}/api/v1/instance/migrate/{session_id}/tables",
        base_url.trim_end_matches('/')
    )
}

pub fn build_commit_url(base_url: &str, session_id: Uuid) -> String {
    format!(
        "{}/api/v1/instance/migrate/{session_id}/commit",
        base_url.trim_end_matches('/')
    )
}

/// Zero-dependency RFC 4648 standard Base64 encoder for chunked table uploads.
pub fn encode_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        out.push(ALPHABET[usize::from(b0 >> 2)]);
        out.push(ALPHABET[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))]);
        if chunk.len() > 1 {
            out.push(ALPHABET[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))]);
        } else {
            out.push(b'=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[usize::from(b2 & 0x3f)]);
        } else {
            out.push(b'=');
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn read_bearer_token_from_env(token_env: Option<&str>) -> anyhow::Result<String> {
    let env_name = token_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_TOKEN_ENV);
    let raw = std::env::var(env_name).map_err(|_| {
        anyhow!(
            "missing target owner bearer token: set environment variable {env_name}=vcd_... (never pass tokens on CLI argv)"
        )
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("environment variable {env_name} is empty; set {env_name}=vcd_...");
    }
    Ok(trimmed.to_owned())
}

/// The owner passphrase is mandatory whenever the source holds sealed secrets
/// (a non-empty key fingerprint); it is never accepted on the command line.
fn read_handover_passphrase(
    passphrase_env: Option<&str>,
    source_has_secrets: bool,
) -> anyhow::Result<Option<String>> {
    if !source_has_secrets {
        return Ok(None);
    }
    let Some(env_name) = passphrase_env.map(str::trim).filter(|s| !s.is_empty()) else {
        bail!(
            "this instance has encrypted secrets: pass --passphrase-env <VAR> naming an environment variable that holds an owner passphrase (the target needs the same value in VESPER_MIGRATE_PASSPHRASE)"
        );
    };
    let passphrase = std::env::var(env_name).map_err(|_| {
        anyhow!("--passphrase-env {env_name} was specified, but {env_name} is not set")
    })?;
    if passphrase.trim().chars().count() < MIN_PASSPHRASE_CHARS {
        bail!("{env_name} must hold a passphrase of at least {MIN_PASSPHRASE_CHARS} characters");
    }
    Ok(Some(passphrase))
}

fn build_handover_url(base_url: &str, session_id: Uuid) -> String {
    format!(
        "{}/api/v1/instance/migrate/{session_id}/handover",
        base_url.trim_end_matches('/')
    )
}

/// Seals the source `SECRETS_KEY` to the session's ephemeral target key and
/// posts it. A rejected envelope aborts the session on the target.
async fn send_handover(
    client: &reqwest::Client,
    target_url: &str,
    session_id: Uuid,
    target_public_key_hex: &str,
    passphrase: &str,
    secrets_key: &str,
    fingerprint: &str,
) -> anyhow::Result<()> {
    let envelope = seal_handover(target_public_key_hex, passphrase, secrets_key, fingerprint)
        .context("seal SECRETS_KEY for the target")?;
    let url = build_handover_url(target_url, session_id);
    let resp = client
        .post(&url)
        .json(&MigrateHandoverRequest { envelope })
        .send()
        .await
        .with_context(|| format!("POST {url}"))?;
    check_http_error(resp, "POST /instance/migrate/{session}/handover").await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Source Instance Connection (headless `DATABASE_URL` or desktop `data-dir`)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DesktopRuntimeJson {
    #[serde(default)]
    database_url: String,
}

/// A backup archive standing in for the live database: its blobs are unpacked
/// into `SourceRuntime::blobs` and its catalog zip is uploaded as-is.
struct ArchiveCatalog {
    zip_path: PathBuf,
    manifest: Manifest,
}

struct SourceRuntime {
    pool: Option<PgPool>,
    archive: Option<ArchiveCatalog>,
    /// Holds unpacked archive blobs; removed with the runtime.
    _scratch: Option<tempfile::TempDir>,
    scratch_files: Vec<PathBuf>,
    blobs: blob::Store,
    known_buckets: Vec<String>,
    secrets_key: String,
    app_version: String,
    embedded_pg: Option<pgembed::Cluster>,
}

impl SourceRuntime {
    async fn close(self) {
        if let Some(pool) = &self.pool {
            pool.close().await;
        }
        for path in &self.scratch_files {
            let _ = fs::remove_file(path);
        }
        if let Some(cluster) = self.embedded_pg {
            let _ = cluster.stop(pgembed::STOP_GRACE).await;
        }
    }
}

fn resolve_desktop_postgres_bin_dir() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("VESPER_POSTGRES_BIN_DIR")
        && !raw.trim().is_empty()
    {
        return Some(PathBuf::from(raw.trim()));
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    if let Some(parent) = exe_dir.as_deref().and_then(Path::parent) {
        let cand = parent.join("postgres").join("bin");
        if cand.join("postgres").is_file() {
            return Some(cand);
        }
    }
    None
}

async fn open_source_runtime(shutdown: &Shutdown) -> anyhow::Result<SourceRuntime> {
    let has_explicit_db = std::env::var("DATABASE_URL")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());

    if has_explicit_db {
        let cfg = Config::from_env()?;
        let stop = shutdown.clone();
        let pool = tokio::select! {
            res = vesper_db::open(&cfg.database_url, Duration::from_secs(60)) => res?,
            () = stop.wait() => bail!("context canceled"),
        };
        return Ok(SourceRuntime {
            pool: Some(pool),
            archive: None,
            _scratch: None,
            scratch_files: Vec::new(),
            blobs: blob::Store::new(&cfg.blob),
            known_buckets: cfg.blob.buckets,
            secrets_key: cfg.secrets_key,
            app_version: cfg.version,
            embedded_pg: None,
        });
    }

    // Desktop fallback when invoked without DATABASE_URL (e.g. macOS terminal or wizard while stopped).
    let data_dir = std::env::var("VESPER_APP_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| DesktopDirs::resolve().ok().map(|d| d.data_dir))
        .ok_or_else(|| {
            anyhow!("DATABASE_URL is not set and no desktop VESPER_APP_DATA_DIR was found")
        })?;

    let blob_dir = std::env::var("BLOB_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join("blobs"));
    let buckets: Vec<String> = std::env::var("BLOB_BUCKETS")
        .unwrap_or_else(|_| "artifacts,run-logs".to_owned())
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let blob_cfg = BlobConfig {
        dir: blob_dir,
        artifact_bucket: std::env::var("BLOB_ARTIFACT_BUCKET")
            .unwrap_or_else(|_| "artifacts".to_owned()),
        buckets: buckets.clone(),
    };
    let secrets_key = std::env::var("SECRETS_KEY").unwrap_or_default();
    let app_version =
        std::env::var("VESPER_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_owned());

    // First try live running `vesper app` via `<data_dir>/runtime.json`.
    let runtime_json_path = data_dir.join("runtime.json");
    if let Ok(raw) = fs::read(&runtime_json_path)
        && let Ok(rt) = serde_json::from_slice::<DesktopRuntimeJson>(&raw)
        && !rt.database_url.trim().is_empty()
        && let Ok(pool) = vesper_db::open(rt.database_url.trim(), Duration::from_secs(5)).await
    {
        return Ok(SourceRuntime {
            pool: Some(pool),
            archive: None,
            _scratch: None,
            scratch_files: Vec::new(),
            blobs: blob::Store::new(&blob_cfg),
            known_buckets: buckets,
            secrets_key,
            app_version,
            embedded_pg: None,
        });
    }

    // Otherwise boot embedded PostgreSQL on `<data_dir>/postgres` temporarily.
    let pg_data = data_dir.join("postgres");
    if !pg_data.is_dir() {
        bail!(
            "DATABASE_URL is not set and desktop Postgres directory {} does not exist",
            pg_data.display()
        );
    }
    let pg_cfg = pgembed::Config {
        bin_dir: resolve_desktop_postgres_bin_dir(),
        data_dir: pg_data,
        database: "vesper".to_owned(),
        user: "vesper".to_owned(),
        log_path: Some(data_dir.join("logs").join("postgres-migrate.log")),
        ..pgembed::Config::default()
    };
    let cluster = pgembed::Cluster::start(pg_cfg)
        .await
        .context("start embedded postgres for migration export")?;
    let pool = match vesper_db::open(cluster.dsn(), Duration::from_secs(30)).await {
        Ok(p) => p,
        Err(err) => {
            let _ = cluster.stop(pgembed::STOP_GRACE).await;
            return Err(anyhow::Error::from(err));
        }
    };
    Ok(SourceRuntime {
        pool: Some(pool),
        archive: None,
        _scratch: None,
        scratch_files: Vec::new(),
        blobs: blob::Store::new(&blob_cfg),
        known_buckets: buckets,
        secrets_key,
        app_version,
        embedded_pg: Some(cluster),
    })
}

// ---------------------------------------------------------------------------
// Blob Enumeration & Two-Phase Transfer Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LocalBlobInventory {
    objects: Vec<MigrateBlobObjectRef>,
    buckets: Vec<BucketEntry>,
}

async fn enumerate_local_blobs(
    blobs: &blob::Store,
    known_buckets: &[String],
) -> anyhow::Result<LocalBlobInventory> {
    let mut bucket_names = blobs
        .list_buckets()
        .await
        .context("list local blob buckets")?;
    for b in known_buckets {
        if !bucket_names.contains(b) {
            bucket_names.push(b.clone());
        }
    }
    bucket_names.sort();

    let mut objects = Vec::new();
    let mut buckets = Vec::new();
    let mut entry_idx = 0usize;

    for bucket in bucket_names {
        let infos = match blobs.list(&bucket).await {
            Ok(list) => list,
            Err(BlobError::NotFound) => continue,
            Err(err) => return Err(err).with_context(|| format!("list local bucket {bucket}")),
        };
        let mut be = BucketEntry {
            name: bucket.clone(),
            objects: Vec::new(),
        };
        for info in infos {
            if exclude_blob_reason(&info.key).is_some() {
                continue;
            }
            match blobs.ensure_cas_for_object(&bucket, &info.key).await {
                Ok(cas) => {
                    objects.push(MigrateBlobObjectRef {
                        bucket: bucket.clone(),
                        key: info.key.clone(),
                        sha256: cas.sha256.clone(),
                        content_type: cas.content_type.clone(),
                        size: cas.size,
                    });
                    be.objects.push(ObjectEntry {
                        key: info.key,
                        size: i64::try_from(cas.size).unwrap_or(i64::MAX),
                        sha256: cas.sha256,
                        content_type: cas.content_type,
                        entry: format!("blobs/{entry_idx:07}"),
                    });
                    entry_idx += 1;
                }
                Err(BlobError::NotFound) => {
                    tracing::warn!(bucket = %bucket, key = %info.key, "blob disappeared during scan; skipping");
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("compute CAS digest for local blob {bucket}/{}", info.key)
                    });
                }
            }
        }
        if !be.objects.is_empty() || known_buckets.contains(&bucket) {
            buckets.push(be);
        }
    }

    Ok(LocalBlobInventory { objects, buckets })
}

async fn read_source_schema_and_table_count(pool: &PgPool) -> anyhow::Result<(i64, usize)> {
    let mut tx = pool
        .begin()
        .await
        .context("begin source schema inspection")?;
    let schema_version: i64 = sqlx::query_scalar(
        "SELECT COALESCE(max(version_id), 0) FROM goose_db_version WHERE is_applied",
    )
    .fetch_one(&mut *tx)
    .await
    .context("read source goose_db_version")?;
    let schema = discover(&mut tx)
        .await
        .context("discover source Postgres catalog")?;
    let count = schema.tables.len();
    tx.rollback().await.ok();
    Ok((schema_version, count))
}

async fn check_http_error(
    resp: reqwest::Response,
    context_label: &str,
) -> anyhow::Result<reqwest::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body_text = resp.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<serde_json::Value>(&body_text)
        .ok()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("error").and_then(|e| e.get("message")))
                .and_then(|m| m.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body_text.trim().to_owned());
    if detail.is_empty() {
        bail!(
            "{context_label}: remote server returned HTTP {}",
            status.as_u16()
        );
    }
    bail!(
        "{context_label}: remote server returned HTTP {}: {detail}",
        status.as_u16()
    );
}

async fn probe_existing_session(
    client: &reqwest::Client,
    base_url: &str,
    session_id: Uuid,
) -> anyhow::Result<bool> {
    let url = build_missing_blobs_url(base_url, session_id);
    let resp = client
        .post(&url)
        .json(&MissingBlobsRequest::default())
        .send()
        .await
        .with_context(|| format!("probe existing session {session_id}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    let _ = check_http_error(resp, "probe existing migration session").await?;
    Ok(true)
}

#[derive(Debug, Default, Clone, Copy)]
struct BlobSyncStats {
    uploaded: usize,
    deduplicated: usize,
    resumed_from_checkpoint: usize,
}

async fn sync_blobs_phase(
    client: &reqwest::Client,
    base_url: &str,
    blobs: &blob::Store,
    inventory: &[MigrateBlobObjectRef],
    checkpoint_path: &Path,
    checkpoint: &mut MigrateCheckpointState,
    shutdown: &Shutdown,
) -> anyhow::Result<BlobSyncStats> {
    let mut stats = BlobSyncStats::default();
    let mut pending = Vec::new();
    for obj in inventory {
        let marker = MigrateCheckpointState::object_key(&obj.bucket, &obj.key, &obj.sha256);
        if checkpoint.linked_objects.contains(&marker) {
            stats.resumed_from_checkpoint += 1;
        } else {
            pending.push(obj.clone());
        }
    }

    for batch in pending.chunks(MISSING_BLOBS_BATCH_SIZE) {
        let probe_url = build_missing_blobs_url(base_url, checkpoint.session_id);
        let stop = shutdown.clone();
        let probe_resp = tokio::select! {
            res = client
                .post(&probe_url)
                .json(&MissingBlobsRequest {
                    digests: Vec::new(),
                    objects: batch.to_vec(),
                })
                .send() => res.context("POST /missing-blobs")?,
            () = stop.wait() => bail!("migration interrupted by shutdown signal; resume with the same command"),
        };
        let probe_resp = check_http_error(probe_resp, "POST /missing-blobs").await?;
        let missing_out: MissingBlobsResponse = probe_resp
            .json()
            .await
            .context("decode /missing-blobs response")?;

        stats.deduplicated += missing_out.linked_existing;
        let missing_set: BTreeSet<String> = missing_out.missing.iter().cloned().collect();

        for obj in batch {
            if !missing_set.contains(&obj.sha256) {
                checkpoint.uploaded_digests.insert(obj.sha256.clone());
                checkpoint
                    .linked_objects
                    .insert(MigrateCheckpointState::object_key(
                        &obj.bucket,
                        &obj.key,
                        &obj.sha256,
                    ));
            }
        }
        save_checkpoint(checkpoint_path, checkpoint)?;

        // Group missing objects by SHA-256 so each unique digest uploads ONCE over WAN
        // and any duplicate-digest sibling keys link from target `.cas/` afterwards.
        let mut by_digest: BTreeMap<String, Vec<&MigrateBlobObjectRef>> = BTreeMap::new();
        for obj in batch {
            if missing_set.contains(&obj.sha256) {
                by_digest.entry(obj.sha256.clone()).or_default().push(obj);
            }
        }

        let mut sibling_links: Vec<MigrateBlobObjectRef> = Vec::new();
        for sha in &missing_out.missing {
            let Some(group) = by_digest.get(sha) else {
                continue;
            };
            let Some(&primary) = group.first() else {
                continue;
            };
            let local_obj = blobs
                .get(&primary.bucket, &primary.key)
                .await
                .with_context(|| {
                    format!("open local blob {}/{} ({sha})", primary.bucket, primary.key)
                })?;
            let content_len = local_obj.content_length;
            let content_type = if !local_obj.content_type.trim().is_empty() {
                local_obj.content_type.clone()
            } else if !primary.content_type.trim().is_empty() {
                primary.content_type.clone()
            } else {
                "application/octet-stream".to_owned()
            };

            let byte_stream =
                futures_util::stream::unfold(local_obj.body, |mut reader| async move {
                    let mut buf = vec![0u8; BLOB_STREAM_CHUNK_BYTES];
                    match reader.read(&mut buf).await {
                        Ok(0) => None,
                        Ok(n) => {
                            buf.truncate(n);
                            Some((Ok::<Vec<u8>, io::Error>(buf), reader))
                        }
                        Err(err) => Some((Err(err), reader)),
                    }
                });

            let put_url = build_put_blob_url(
                base_url,
                checkpoint.session_id,
                sha,
                &primary.bucket,
                &primary.key,
            );
            let stop_put = shutdown.clone();
            let put_resp = tokio::select! {
                res = client
                    .put(&put_url)
                    .header(CONTENT_TYPE, &content_type)
                    .header(CONTENT_LENGTH, content_len.to_string())
                    .body(reqwest::Body::wrap_stream(byte_stream))
                    .send() => res.with_context(|| format!("PUT blob {}/{}", primary.bucket, primary.key))?,
                () = stop_put.wait() => bail!("migration interrupted during blob upload; resume with the same command"),
            };
            let _ = check_http_error(put_resp, "PUT /blobs/{sha256}").await?;

            stats.uploaded += 1;
            checkpoint.uploaded_digests.insert(sha.clone());
            checkpoint
                .linked_objects
                .insert(MigrateCheckpointState::object_key(
                    &primary.bucket,
                    &primary.key,
                    sha,
                ));
            save_checkpoint(checkpoint_path, checkpoint)?;

            for &sibling in group.iter().skip(1) {
                sibling_links.push(sibling.clone());
            }
        }

        if !sibling_links.is_empty() {
            let sib_resp = client
                .post(&probe_url)
                .json(&MissingBlobsRequest {
                    digests: Vec::new(),
                    objects: sibling_links.clone(),
                })
                .send()
                .await
                .context("link duplicate-digest sibling blobs on target")?;
            let sib_resp = check_http_error(sib_resp, "link sibling CAS blobs").await?;
            let sib_out: MissingBlobsResponse = sib_resp
                .json()
                .await
                .context("decode sibling /missing-blobs response")?;
            if !sib_out.missing.is_empty() {
                bail!(
                    "unexpected missing sibling CAS digests after upload: {:?}",
                    sib_out.missing
                );
            }
            stats.deduplicated += sib_out.linked_existing;
            for sib in &sibling_links {
                checkpoint
                    .linked_objects
                    .insert(MigrateCheckpointState::object_key(
                        &sib.bucket,
                        &sib.key,
                        &sib.sha256,
                    ));
            }
            save_checkpoint(checkpoint_path, checkpoint)?;
        }
    }

    Ok(stats)
}

pub async fn run_migrate_cutover(args: MigrateArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let raw_to = args
        .to
        .as_deref()
        .ok_or_else(|| anyhow!("missing --to <https://remote-vesper-url>"))?;
    let target_url = normalize_target_base_url(raw_to)?;
    let bearer_token = read_bearer_token_from_env(args.token_env.as_deref())?;
    let auth_headers = build_auth_headers(&bearer_token)?;

    let client = reqwest::Client::builder()
        .default_headers(auth_headers)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30 * 60))
        .build()
        .context("build HTTP migration client")?;

    let state_file = args
        .state_file
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_FILE));

    let source = match args.from_archive.as_deref() {
        Some(archive) => open_archive_runtime(&args, archive).await?,
        None => open_source_runtime(&shutdown).await?,
    };
    let result =
        run_cutover_with_source(&args, &target_url, &state_file, &client, &source, &shutdown).await;
    source.close().await;
    result
}

/// Opens a backup archive as a migration source: decrypts it if needed, reads
/// its manifest, checks the supplied `SECRETS_KEY` against the manifest
/// fingerprint and unpacks its blobs into a scratch store.
async fn open_archive_runtime(args: &MigrateArgs, archive: &Path) -> anyhow::Result<SourceRuntime> {
    let mut scratch_files = Vec::new();
    let zip_path = if is_encrypted_file(archive).context("read backup archive")? {
        let env_name = args
            .archive_password_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!("this backup is encrypted: pass --archive-password-env <VAR>")
            })?;
        let password = std::env::var(env_name)
            .map_err(|_| anyhow!("--archive-password-env {env_name} is not set"))?;
        let path = decrypt_archive_to_temp(archive, &password).context("decrypt backup archive")?;
        scratch_files.push(path.clone());
        path
    } else {
        archive.to_path_buf()
    };

    let mut zip = zip::ZipArchive::new(fs::File::open(&zip_path).context("open backup archive")?)
        .context("read backup archive")?;
    let manifest: Manifest = {
        let entry = zip
            .by_name(MANIFEST_NAME)
            .context("backup archive has no manifest.json")?;
        serde_json::from_reader(entry).context("parse backup manifest")?
    };

    let secrets_key = match args
        .archive_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(env_name) => std::env::var(env_name)
            .map_err(|_| anyhow!("--archive-key-env {env_name} is not set"))?,
        None => String::new(),
    };
    if !args.drop_secrets && !manifest.secrets_key_fingerprint.is_empty() {
        if secrets_key.trim().is_empty() {
            bail!(
                "this backup holds encrypted secrets: pass --archive-key-env <VAR> with its SECRETS_KEY, or --drop-secrets"
            );
        }
        if key_fingerprint(&secrets_key) != manifest.secrets_key_fingerprint {
            bail!("the supplied SECRETS_KEY does not match this backup");
        }
    }

    let scratch = tempfile::tempdir().context("create scratch dir for backup blobs")?;
    let buckets: Vec<String> = manifest.buckets.iter().map(|b| b.name.clone()).collect();
    let blobs = blob::Store::with_dir(scratch.path().join("blobs"), buckets.clone());
    blobs
        .ensure_buckets()
        .await
        .context("prepare scratch blob store")?;
    for bucket in &manifest.buckets {
        for object in &bucket.objects {
            let staged = scratch.path().join("object.tmp");
            {
                let mut entry = zip
                    .by_name(&object.entry)
                    .with_context(|| format!("locate {} in backup", object.entry))?;
                let mut out = fs::File::create(&staged).context("stage backup blob")?;
                io::copy(&mut entry, &mut out).context("unpack backup blob")?;
            }
            let file = tokio::fs::File::open(&staged)
                .await
                .context("open staged blob")?;
            let len = file.metadata().await.context("stat staged blob")?.len();
            blobs
                .put(&bucket.name, &object.key, file, len, &object.content_type)
                .await
                .with_context(|| format!("unpack blob {}/{}", bucket.name, object.key))?;
        }
    }
    let _ = fs::remove_file(scratch.path().join("object.tmp"));

    Ok(SourceRuntime {
        pool: None,
        archive: Some(ArchiveCatalog { zip_path, manifest }),
        _scratch: Some(scratch),
        scratch_files,
        blobs,
        known_buckets: buckets,
        secrets_key,
        app_version: String::new(),
        embedded_pg: None,
    })
}

async fn run_cutover_with_source(
    args: &MigrateArgs,
    target_url: &str,
    state_file: &Path,
    client: &reqwest::Client,
    source: &SourceRuntime,
    shutdown: &Shutdown,
) -> anyhow::Result<()> {
    let (source_schema_version, expected_tables) = match (&source.archive, &source.pool) {
        (Some(archive), _) => (
            archive.manifest.schema_version,
            archive.manifest.tables.len(),
        ),
        (None, Some(pool)) => read_source_schema_and_table_count(pool).await?,
        (None, None) => bail!("migration source has neither a database nor an archive"),
    };
    let key_fp = key_fingerprint(&source.secrets_key);
    let passphrase = read_handover_passphrase(
        args.passphrase_env.as_deref(),
        !key_fp.is_empty() && !args.drop_secrets,
    )?;

    println!("Scanning local blobs across buckets...");
    let initial_inventory = enumerate_local_blobs(&source.blobs, &source.known_buckets).await?;
    let expected_blobs = initial_inventory.objects.len() as u64;

    let mut checkpoint = match load_checkpoint(state_file, target_url) {
        Some(existing)
            if existing.replace == args.replace
                && existing.key_fingerprint == key_fp
                && existing.source_schema_version == source_schema_version
                && existing.handover_sent
                && probe_existing_session(client, target_url, existing.session_id).await? =>
        {
            println!(
                "Resuming migration session {} from checkpoint {} ({} blobs, {} tables already staged)...",
                existing.session_id,
                state_file.display(),
                existing.linked_objects.len(),
                existing.uploaded_tables.len()
            );
            existing
        }
        _ => {
            let begin_url = build_begin_url(target_url);
            let begin_resp = client
                .post(&begin_url)
                .json(&MigrateBeginRequest {
                    source_schema_version,
                    key_fingerprint: key_fp.clone(),
                    replace: args.replace,
                    drop_secrets: args.drop_secrets,
                    expected_blobs: if args.blobs_only { 0 } else { expected_blobs },
                    expected_tables: if args.blobs_only { 0 } else { expected_tables },
                    dry_run: false,
                })
                .send()
                .await
                .with_context(|| format!("POST {begin_url}"))?;
            let begin_resp = check_http_error(begin_resp, "POST /instance/migrate/begin").await?;
            let begin_out: MigrateBeginResponse = begin_resp
                .json()
                .await
                .context("decode /instance/migrate/begin response")?;

            let mut fresh = MigrateCheckpointState::new(
                target_url.to_owned(),
                begin_out.session_id,
                source_schema_version,
                key_fp.clone(),
                args.replace,
            );
            save_checkpoint(state_file, &mut fresh)?;
            if begin_out.handover_required {
                let (Some(public_key), Some(passphrase)) = (
                    begin_out.handover_public_key_hex.as_deref(),
                    passphrase.as_deref(),
                ) else {
                    bail!(
                        "the target requires a secrets handover but offered no key or no passphrase was set"
                    );
                };
                send_handover(
                    client,
                    target_url,
                    begin_out.session_id,
                    public_key,
                    passphrase,
                    &source.secrets_key,
                    &key_fp,
                )
                .await?;
                println!("Secrets key handed over inside a passphrase envelope.");
            }
            fresh.handover_sent = true;
            save_checkpoint(state_file, &mut fresh)?;
            println!(
                "Started migration session {} (source schema {}, target schema {})",
                begin_out.session_id, source_schema_version, begin_out.target_schema_version
            );
            fresh
        }
    };

    // -----------------------------------------------------------------------
    // Phase A: Online Content-Addressed Blob Pre-Sync
    // -----------------------------------------------------------------------
    println!(
        "Phase A: Syncing {} content-addressed blobs to {target_url}...",
        initial_inventory.objects.len()
    );
    let phase_a_stats = sync_blobs_phase(
        client,
        target_url,
        &source.blobs,
        &initial_inventory.objects,
        state_file,
        &mut checkpoint,
        shutdown,
    )
    .await?;

    println!(
        "Phase A complete: {} uploaded, {} deduplicated on remote CAS, {} resumed from checkpoint.",
        phase_a_stats.uploaded, phase_a_stats.deduplicated, phase_a_stats.resumed_from_checkpoint
    );

    if args.blobs_only {
        println!(
            "Online blob pre-sync finished (--blobs-only). Local Vesper remains live; re-run without --blobs-only for final catalog cutover."
        );
        return Ok(());
    }

    // -----------------------------------------------------------------------
    // Phase B: Delta Blob Sync + Consistent Catalog Snapshot + Atomic Commit
    // -----------------------------------------------------------------------
    println!("Phase B: Checking delta blobs and exporting consistent Postgres catalog...");
    let final_inventory = enumerate_local_blobs(&source.blobs, &source.known_buckets).await?;
    let delta_stats = sync_blobs_phase(
        client,
        target_url,
        &source.blobs,
        &final_inventory.objects,
        state_file,
        &mut checkpoint,
        shutdown,
    )
    .await?;

    let export_scratch = tempfile::tempdir().context("create temp dir for catalog export")?;
    let (catalog_zip_path, mut manifest) = if let Some(archive) = &source.archive {
        (archive.zip_path.clone(), archive.manifest.clone())
    } else {
        let pool = source
            .pool
            .clone()
            .ok_or_else(|| anyhow!("migration source has no database"))?;
        let catalog_zip_path = export_scratch.path().join("catalog-only.zip");
        let exporter = Exporter {
            pool,
            blobs: blob::Store::with_dir(export_scratch.path().join("empty"), Vec::new()),
            app_version: source.app_version.clone(),
            secrets_key: source.secrets_key.clone(),
            known_buckets: Vec::new(),
        };
        let zip_file = fs::File::create(&catalog_zip_path)
            .context("create temporary catalog snapshot archive")?;
        let manifest = exporter
            .export(zip_file)
            .await
            .context("export local Postgres catalog snapshot")?;
        (catalog_zip_path, manifest)
    };
    manifest.buckets = final_inventory.buckets;

    let zip_read_file =
        fs::File::open(&catalog_zip_path).context("open temporary catalog snapshot archive")?;
    let mut zip_archive =
        zip::ZipArchive::new(zip_read_file).context("read temporary catalog snapshot archive")?;

    let tables_url = build_stage_tables_url(target_url, checkpoint.session_id);
    let total_tables = manifest.tables.len();

    for (idx, te) in manifest.tables.iter().enumerate() {
        if checkpoint.uploaded_tables.contains(&te.name) {
            continue;
        }
        let mut entry = zip_archive
            .by_name(&te.entry)
            .with_context(|| format!("locate {} in catalog snapshot", te.entry))?;

        let mut chunk_index = 0usize;
        let mut buf = vec![0u8; TABLE_UPLOAD_CHUNK_BYTES];
        let mut pending_chunk: Option<Vec<u8>> = None;

        loop {
            let mut read_len = 0usize;
            while read_len < buf.len() {
                let n = entry
                    .read(&mut buf[read_len..])
                    .with_context(|| format!("read exported CSV for table {}", te.name))?;
                if n == 0 {
                    break;
                }
                read_len += n;
            }

            if let Some(prev) = pending_chunk.take() {
                let is_last = read_len == 0;
                let req_payload = StageTableRequest {
                    manifest: None,
                    table_name: Some(te.name.clone()),
                    columns: if is_last {
                        te.columns.clone()
                    } else {
                        Vec::new()
                    },
                    rows: if is_last { Some(te.rows) } else { None },
                    sha256: if is_last {
                        Some(te.sha256.clone())
                    } else {
                        None
                    },
                    csv_data: None,
                    csv_base64: Some(encode_base64(&prev)),
                    rows_jsonl: None,
                    chunk_index,
                    is_last_chunk: is_last,
                };
                let stop = shutdown.clone();
                let resp = tokio::select! {
                    res = client.post(&tables_url).json(&req_payload).send() => {
                        res.with_context(|| format!("POST table {} chunk {chunk_index}", te.name))?
                    }
                    () = stop.wait() => bail!("migration interrupted during table upload; resume with the same command"),
                };
                let resp = check_http_error(resp, "POST /tables").await?;
                let _: StageTableResponse = resp.json().await.context("decode /tables response")?;
                chunk_index += 1;
                if is_last {
                    break;
                }
            } else if read_len == 0 {
                // Empty table (0 bytes CSV): upload single final chunk.
                let req_payload = StageTableRequest {
                    manifest: None,
                    table_name: Some(te.name.clone()),
                    columns: te.columns.clone(),
                    rows: Some(te.rows),
                    sha256: Some(te.sha256.clone()),
                    csv_data: None,
                    csv_base64: Some(String::new()),
                    rows_jsonl: None,
                    chunk_index: 0,
                    is_last_chunk: true,
                };
                let resp = client
                    .post(&tables_url)
                    .json(&req_payload)
                    .send()
                    .await
                    .with_context(|| format!("POST empty table {}", te.name))?;
                let resp = check_http_error(resp, "POST /tables").await?;
                let _: StageTableResponse = resp.json().await.context("decode /tables response")?;
                break;
            }

            if read_len > 0 {
                pending_chunk = Some(buf[..read_len].to_vec());
            }
        }

        drop(entry);
        checkpoint.uploaded_tables.insert(te.name.clone());
        save_checkpoint(state_file, &mut checkpoint)?;
        tracing::info!(
            progress = format!("{}/{total_tables}", idx + 1),
            table = %te.name,
            rows = te.rows,
            "staged catalog table"
        );
    }

    // Upload complete manifest metadata and execute atomic commit.
    let manifest_resp = client
        .post(&tables_url)
        .json(&StageTableRequest {
            manifest: Some(manifest),
            ..Default::default()
        })
        .send()
        .await
        .context("upload final migration manifest")?;
    let _ = check_http_error(manifest_resp, "POST /tables (manifest)").await?;

    println!("Committing staged catalog and verifying remote CAS blobs...");
    let commit_url = build_commit_url(target_url, checkpoint.session_id);
    let commit_resp = client
        .post(&commit_url)
        .send()
        .await
        .context("POST /instance/migrate/{session_id}/commit")?;
    let commit_resp = check_http_error(commit_resp, "POST /commit").await?;
    let commit_out: MigrateCommitResponse = commit_resp
        .json()
        .await
        .context("decode /commit response")?;

    if !commit_out.committed {
        bail!("remote server returned committed=false");
    }

    let _ = fs::remove_file(state_file);

    let total_uploaded = phase_a_stats.uploaded + delta_stats.uploaded;
    let total_dedup = phase_a_stats.deduplicated
        + delta_stats.deduplicated
        + phase_a_stats.resumed_from_checkpoint;

    println!("Instance cutover committed successfully!");
    println!("  Target URL:          {target_url}");
    println!("  Tables imported:     {}", commit_out.tables_imported);
    println!(
        "  Blobs verified:      {} ({} uploaded, {} deduplicated/skipped)",
        commit_out.blobs_verified, total_uploaded, total_dedup
    );
    println!("  Target schema:       v{}", commit_out.schema_version);
    println!("  Local source data:   untouched (ready for instant rollback)");

    Ok(())
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_state_roundtrip_and_target_isolation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_path = dir.path().join(".vesper-migrate-state.json");
        let sid = Uuid::new_v4();
        let mut st = MigrateCheckpointState::new(
            "https://vesper.tailnet.ts.net".into(),
            sid,
            155,
            "0123456789abcdef0123456789abcdef".into(),
            true,
        );
        st.uploaded_digests.insert("a".repeat(64));
        st.linked_objects.insert(MigrateCheckpointState::object_key(
            "artifacts",
            "wiki/page.png",
            &"a".repeat(64),
        ));
        st.uploaded_tables.insert("workspaces".into());
        st.uploaded_tables.insert("users".into());

        save_checkpoint(&state_path, &mut st).expect("save checkpoint");

        let recovered = load_checkpoint(&state_path, "https://vesper.tailnet.ts.net")
            .expect("recover matching target checkpoint");
        assert_eq!(recovered.session_id, sid);
        assert_eq!(recovered.source_schema_version, 155);
        assert!(recovered.replace);
        assert!(recovered.uploaded_tables.contains("workspaces"));
        assert!(recovered.uploaded_tables.contains("users"));
        assert_eq!(recovered.linked_objects.len(), 1);

        // Different target URL must NOT reuse an unrelated server's session checkpoint.
        assert!(
            load_checkpoint(&state_path, "https://other-server.tailnet.ts.net").is_none(),
            "mismatched target_url must not recover old checkpoint"
        );
    }

    #[test]
    fn url_normalization_endpoint_building_and_headers() {
        assert_eq!(
            normalize_target_base_url(" https://vesper.tailnet.ts.net/ ").unwrap(),
            "https://vesper.tailnet.ts.net"
        );
        assert_eq!(
            normalize_target_base_url("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert!(normalize_target_base_url("").is_err());
        assert!(normalize_target_base_url("ftp://vesper.example.com").is_err());
        assert!(
            normalize_target_base_url("https://owner:secret@vesper.example.com").is_err(),
            "embedded credentials must be rejected"
        );
        assert!(normalize_target_base_url("https://vesper.example.com?token=abc").is_err());

        let sid = Uuid::parse_str("0192f3a4-5b6c-7d8e-9f01-23456789abcd").unwrap();
        let base = "https://vesper.tailnet.ts.net";
        let sha = "b".repeat(64);
        assert_eq!(
            build_begin_url(base),
            "https://vesper.tailnet.ts.net/api/v1/instance/migrate/begin"
        );
        assert_eq!(
            build_missing_blobs_url(base, sid),
            "https://vesper.tailnet.ts.net/api/v1/instance/migrate/0192f3a4-5b6c-7d8e-9f01-23456789abcd/missing-blobs"
        );
        assert_eq!(
            build_put_blob_url(base, sid, &sha, "artifacts", "folder/hello world+1.png"),
            format!(
                "https://vesper.tailnet.ts.net/api/v1/instance/migrate/0192f3a4-5b6c-7d8e-9f01-23456789abcd/blobs/{sha}?bucket=artifacts&key=folder%2Fhello%20world%2B1.png"
            )
        );
        assert_eq!(
            build_stage_tables_url(base, sid),
            "https://vesper.tailnet.ts.net/api/v1/instance/migrate/0192f3a4-5b6c-7d8e-9f01-23456789abcd/tables"
        );
        assert_eq!(
            build_commit_url(base, sid),
            "https://vesper.tailnet.ts.net/api/v1/instance/migrate/0192f3a4-5b6c-7d8e-9f01-23456789abcd/commit"
        );

        let headers = build_auth_headers("  vcd_live_owner_token_123  ").unwrap();
        assert_eq!(
            headers.get(AUTHORIZATION).unwrap().to_str().unwrap(),
            "Bearer vcd_live_owner_token_123"
        );
        assert!(build_auth_headers("   ").is_err());
        assert!(build_auth_headers("vcd_bad\ntoken").is_err());
    }

    #[test]
    fn handover_passphrase_is_mandatory_when_the_source_has_secrets() {
        assert!(read_handover_passphrase(None, true).is_err());
        assert!(read_handover_passphrase(Some("  "), true).is_err());
        assert!(read_handover_passphrase(Some("VESPER_TEST_UNSET_HANDOVER_VAR"), true).is_err());
        assert!(matches!(read_handover_passphrase(None, false), Ok(None)));
    }

    #[test]
    fn base64_encoder_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }
}
