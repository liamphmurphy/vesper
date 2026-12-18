//! Resumable, content-SHA-256 deduplicated HTTP instance cutover endpoints
//! (`/api/v1/instance/migrate/*`).
//!
//! Enables two-phase WAN instance migration (`vesper migrate --to https://...`
//! and macOS *Move Instance to Remote Server…*):
//! - **Phase A (Online CAS Pre-Sync):** probes `/missing-blobs` to link blobs
//!   already present in `.cas/` with zero network upload and streams missing
//!   blobs to `PUT .../blobs/{sha256}` with end-to-end SHA-256 verification.
//! - **Phase B (Catalog Snapshot & Atomic Commit):** stages Postgres tables in
//!   resumable chunks to `/tables` on disk (never buffering a multi-GB archive
//!   in RAM) and atomically commits via `vesper_dev::transfer::Importer` at
//!   `/commit`, running any newer SQL migrations forward automatically.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path as FsPath, PathBuf};
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::{post, put};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::{DateTime, Utc};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _, ReadBuf};
use tokio::sync::Mutex;
use uuid::Uuid;
use vesper_core::blob::{self, BlobError, Store};
use vesper_core::secrets::SecretBox;
use vesper_db::identity::User;
use vesper_dev::transfer::{
    BucketEntry, Column, EnvelopeError, EnvelopeKeypair, FORMAT_VERSION, Handover,
    HandoverEnvelope, Importer, MANIFEST_NAME, Manifest, TableEntry, TransferError, discover,
    exclude_blob_reason, key_fingerprint,
};
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::middleware::CompanionAuth;
use crate::{AppState, acting_user};

/// Maximum single blob upload size during instance migration (2 GiB).
const MAX_MIGRATE_BLOB_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum JSON control/table-chunk request body size (32 MiB).
const MAX_CONTROL_JSON_BYTES: usize = 32 * 1024 * 1024;
/// Idle TTL for an uncommitted migration session before automatic cleanup (2 hours).
const SESSION_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// Streaming disk verification buffer size (64 KiB).
const IO_BUF_BYTES: usize = 64 * 1024;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/instance/migrate/begin", post(handle_begin))
        .route(
            "/api/v1/instance/migrate/{session_id}/missing-blobs",
            post(handle_missing_blobs),
        )
        .route(
            "/api/v1/instance/migrate/{session_id}/blobs/{sha256}",
            put(handle_put_blob),
        )
        .route(
            "/api/v1/instance/migrate/{session_id}/tables",
            post(handle_stage_tables),
        )
        .route(
            "/api/v1/instance/migrate/{session_id}/handover",
            post(handle_handover),
        )
        .route(
            "/api/v1/instance/migrate/{session_id}/commit",
            post(handle_commit),
        )
}

// ---------------------------------------------------------------------------
// Wire DTOs (shared with `vesper migrate --to` CLI)
// ---------------------------------------------------------------------------

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MigrateBeginRequest {
    pub source_schema_version: i64,
    #[serde(default)]
    pub key_fingerprint: String,
    #[serde(default)]
    pub replace: bool,
    #[serde(default)]
    pub drop_secrets: bool,
    #[serde(default)]
    pub expected_blobs: u64,
    #[serde(default)]
    pub expected_tables: usize,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateBeginResponse {
    pub session_id: Uuid,
    pub target_schema_version: i64,
    pub key_configured: bool,
    pub replace: bool,
    /// The source's sealed secrets can only be read with its `SECRETS_KEY`, so
    /// the source must post a passphrase envelope to `/handover` before commit.
    #[serde(default)]
    pub handover_required: bool,
    /// Hex X25519 public key the envelope is sealed to. Present only when a
    /// handover is required and the session is real (not a dry run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover_public_key_hex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrateHandoverRequest {
    pub envelope: HandoverEnvelope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateHandoverResponse {
    pub accepted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateBlobObjectRef {
    pub bucket: String,
    pub key: String,
    pub sha256: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MissingBlobsRequest {
    #[serde(default)]
    pub digests: Vec<String>,
    #[serde(default)]
    pub objects: Vec<MigrateBlobObjectRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingBlobsResponse {
    pub missing: Vec<String>,
    pub linked_existing: usize,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct MigratePutBlobQuery {
    pub bucket: String,
    pub key: String,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratePutBlobResponse {
    pub sha256: String,
    pub bucket: String,
    pub key: String,
    pub size: u64,
    pub content_type: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StageTableRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<Manifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_name: Option<String>,
    #[serde(default)]
    pub columns: Vec<Column>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csv_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csv_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows_jsonl: Option<String>,
    #[serde(default)]
    pub chunk_index: usize,
    #[serde(default = "default_true")]
    pub is_last_chunk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageTableResponse {
    pub staged_tables: usize,
    pub table_name: Option<String>,
    pub bytes_written: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateCommitResponse {
    pub committed: bool,
    pub tables_imported: usize,
    pub blobs_verified: usize,
    pub schema_version: i64,
}

// ---------------------------------------------------------------------------
// In-memory + Temp-Dir Session Registry with TTL Cleanup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct StagedBlobRecord {
    bucket: String,
    key: String,
    sha256: String,
}

#[derive(Debug, Clone)]
struct MigrateSession {
    workspace_id: Uuid,
    source_schema_version: i64,
    key_fingerprint: String,
    handover_required: bool,
    /// Private half lives only here: dropped (and zeroized) when the session is
    /// committed, aborted or expires.
    envelope_keys: Option<std::sync::Arc<EnvelopeKeypair>>,
    handover: Option<std::sync::Arc<Handover>>,
    replace: bool,
    drop_secrets: bool,
    expected_blobs: u64,
    expected_tables: usize,
    staging_dir: PathBuf,
    manifest: Option<Manifest>,
    staged_tables: BTreeMap<String, TableEntry>,
    partial_table_rows: BTreeMap<String, i64>,
    staged_blobs: BTreeMap<(String, String), StagedBlobRecord>,
    verified_digests: BTreeSet<String>,
    last_touched: Instant,
}

fn session_registry() -> &'static Mutex<HashMap<Uuid, MigrateSession>> {
    static REGISTRY: OnceLock<Mutex<HashMap<Uuid, MigrateSession>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn sweep_expired_sessions(now: Instant) {
    let expired_dirs: Vec<PathBuf> = {
        let mut map = session_registry().lock().await;
        let expired_ids: Vec<Uuid> = map
            .iter()
            .filter(|(_, s)| now.saturating_duration_since(s.last_touched) >= SESSION_TTL)
            .map(|(id, _)| *id)
            .collect();
        let mut dirs = Vec::with_capacity(expired_ids.len());
        for id in expired_ids {
            if let Some(removed) = map.remove(&id) {
                dirs.push(removed.staging_dir);
            }
        }
        dirs
    };
    for dir in expired_dirs {
        let _ = fs::remove_dir_all(&dir).await;
    }
}

async fn get_active_session(
    session_id: Uuid,
    workspace_id: Uuid,
) -> Result<MigrateSession, ApiError> {
    let now = Instant::now();
    sweep_expired_sessions(now).await;
    let mut map = session_registry().lock().await;
    let Some(sess) = map.get_mut(&session_id) else {
        return Err(session_not_found());
    };
    if sess.workspace_id != workspace_id {
        return Err(session_not_found());
    }
    sess.last_touched = now;
    Ok(sess.clone())
}

async fn take_active_session(
    session_id: Uuid,
    workspace_id: Uuid,
) -> Result<MigrateSession, ApiError> {
    let now = Instant::now();
    sweep_expired_sessions(now).await;
    let mut map = session_registry().lock().await;
    let matches_ws = map
        .get(&session_id)
        .is_some_and(|s| s.workspace_id == workspace_id);
    if !matches_ws {
        return Err(session_not_found());
    }
    map.remove(&session_id).ok_or_else(session_not_found)
}

// ---------------------------------------------------------------------------
// Auth, Validation & Streaming Helpers
// ---------------------------------------------------------------------------

fn require_owner(ext: &Extensions) -> Result<&User, ApiError> {
    if ext.get::<CompanionAuth>().is_some_and(|c| !c.owner_scope) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices without owner scope cannot migrate an instance",
        ));
    }
    acting_user(ext)
}

fn session_not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "migration session not found or expired",
    )
}

fn bad_request(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg)
}

fn invalid_field(field: &str, msg: impl Into<String>) -> ApiError {
    ApiError::with_field(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::Invalid,
        msg,
        field,
    )
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, msg)
}

fn parse_session_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| bad_request("invalid migration session_id"))
}

fn map_blob_error(what: &str, err: BlobError) -> ApiError {
    match err {
        BlobError::NotFound => {
            ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "blob not found")
        }
        BlobError::InvalidBucket(_) | BlobError::Invalid(_) => bad_request(err.to_string()),
        other => ApiError::internal(what, other),
    }
}

fn map_transfer_error(err: TransferError) -> ApiError {
    match err {
        TransferError::Message(msg) => conflict(msg),
        TransferError::Crypto(cerr) => bad_request(cerr.to_string()),
        other => ApiError::internal("import staged instance catalog", other),
    }
}

async fn read_json_body<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| bad_request("request body exceeds limit or could not be read"))?;
    serde_json::from_slice(&bytes).map_err(|e| bad_request(format!("invalid JSON body: {e}")))
}

fn validate_table_name(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(invalid_field(
            "table_name",
            "table_name must be 1..=128 characters",
        ));
    }
    if trimmed.starts_with('.')
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(invalid_field(
            "table_name",
            "table_name may only contain ASCII letters, digits, and underscores",
        ));
    }
    Ok(trimmed.to_owned())
}

fn resolve_target_secrets_key(state: &AppState) -> Result<(String, bool), ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    let env_box = SecretBox::new(&raw).map_err(|e| ApiError::internal("parse SECRETS_KEY", e))?;
    let key_configured = state.secret_box.is_some() || env_box.is_some();
    Ok((raw, key_configured))
}

/// Owner passphrase for opening the secrets envelope, supplied to the target
/// out of band (never by the source).
fn target_handover_passphrase() -> String {
    std::env::var("VESPER_MIGRATE_PASSPHRASE").unwrap_or_default()
}

fn map_envelope_error(err: EnvelopeError) -> ApiError {
    match err {
        EnvelopeError::Crypto(_) => ApiError::internal("open secrets envelope", err),
        other => invalid_field("envelope", other.to_string()),
    }
}

/// Checks whether the target database only contains `vesper_db::seed::run`'s
/// initial bootstrap rows (`<= 1` workspace, `<= 1` user, `<= 1` persona, and
/// `0` rows in every other exported table).
async fn is_target_fresh_seed_only(pool: &PgPool) -> Result<bool, ApiError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin target inspection tx", e))?;
    let schema = discover(&mut tx)
        .await
        .map_err(|e| ApiError::internal("discover target schema", e))?;
    for table in &schema.tables {
        let quoted = format!("\"{}\"", table.name.replace('"', "\"\""));
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {quoted}"
        )))
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("count target table rows", e))?;

        let max_seed_rows = match table.name.as_str() {
            "workspaces" | "users" | "personas" => 1,
            _ => 0,
        };
        if count > max_seed_rows {
            let _ = tx.rollback().await;
            return Ok(false);
        }
    }
    let _ = tx.rollback().await;
    Ok(true)
}

struct BodyStreamReader {
    stream: Pin<Box<dyn Stream<Item = Result<Bytes, axum::Error>> + Send>>,
    chunk: Bytes,
}

impl BodyStreamReader {
    fn new(body: Body) -> Self {
        Self {
            stream: Box::pin(body.into_data_stream()),
            chunk: Bytes::new(),
        }
    }
}

impl AsyncRead for BodyStreamReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        while self.chunk.is_empty() {
            match self.stream.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Ready(Some(Ok(bytes))) => {
                    self.chunk = bytes;
                }
                Poll::Ready(Some(Err(err))) => {
                    return Poll::Ready(Err(io::Error::other(err)));
                }
            }
        }
        let to_copy = self.chunk.len().min(buf.remaining());
        buf.put_slice(&self.chunk[..to_copy]);
        let _ = self.chunk.split_to(to_copy);
        Poll::Ready(Ok(()))
    }
}

// ---------------------------------------------------------------------------
// Route 1: POST /api/v1/instance/migrate/begin
// ---------------------------------------------------------------------------

async fn handle_begin(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = require_owner(&ext)?;
    sweep_expired_sessions(Instant::now()).await;

    let req: MigrateBeginRequest = read_json_body(body, MAX_CONTROL_JSON_BYTES).await?;
    if req.source_schema_version < 0 {
        return Err(invalid_field(
            "source_schema_version",
            "source_schema_version must be non-negative",
        ));
    }

    let latest_known = vesper_db::migrate::latest_version();
    let current_db_version = vesper_db::migrate::version(&state.pool)
        .await
        .map_err(|e| ApiError::internal("read target schema version", e))?;
    let target_schema_version = latest_known.max(current_db_version);

    if req.source_schema_version > target_schema_version {
        return Err(conflict(format!(
            "source schema version ({}) is newer than this target server ({target_schema_version}); upgrade the target Vesper server first",
            req.source_schema_version
        )));
    }

    let (target_secrets_key, key_configured) = resolve_target_secrets_key(&state)?;
    let target_fp = key_fingerprint(&target_secrets_key);
    let source_fp = req.key_fingerprint.trim();

    let mut handover_required = false;
    if !req.drop_secrets && !source_fp.is_empty() {
        if target_fp.is_empty() {
            return Err(conflict(
                "configure a persistent target SECRETS_KEY before migrating secrets",
            ));
        }
        handover_required = target_fp != source_fp;
    }
    if handover_required && target_handover_passphrase().trim().is_empty() {
        return Err(conflict(
            "different SECRETS_KEY on target. Set VESPER_MIGRATE_PASSPHRASE on the target, then migrate with the same passphrase",
        ));
    }

    if !req.replace && !is_target_fresh_seed_only(&state.pool).await? {
        return Err(conflict(
            "target server already contains workspace data; enable replace (--replace) to overwrite existing workspace data",
        ));
    }

    if req.dry_run {
        return Ok(json_response(
            StatusCode::OK,
            &MigrateBeginResponse {
                session_id: Uuid::nil(),
                target_schema_version,
                key_configured,
                replace: req.replace,
                handover_required,
                handover_public_key_hex: None,
            },
        ));
    }
    let envelope_keys = if handover_required {
        Some(std::sync::Arc::new(
            EnvelopeKeypair::generate().map_err(map_envelope_error)?,
        ))
    } else {
        None
    };
    let handover_public_key_hex = envelope_keys
        .as_deref()
        .map(EnvelopeKeypair::public_key_hex);

    let session_id = Uuid::new_v4();
    let staging_dir = std::env::temp_dir().join(format!("vesper-instance-migrate-{session_id}"));
    fs::create_dir_all(staging_dir.join("db"))
        .await
        .map_err(|e| ApiError::internal("create migration staging dir", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&staging_dir, std::fs::Permissions::from_mode(0o700)).await;
    }

    let session = MigrateSession {
        workspace_id: user.workspace_id,
        source_schema_version: req.source_schema_version,
        key_fingerprint: source_fp.to_owned(),
        handover_required,
        envelope_keys,
        handover: None,
        replace: req.replace,
        drop_secrets: req.drop_secrets,
        expected_blobs: req.expected_blobs,
        expected_tables: req.expected_tables,
        staging_dir,
        manifest: None,
        staged_tables: BTreeMap::new(),
        partial_table_rows: BTreeMap::new(),
        staged_blobs: BTreeMap::new(),
        verified_digests: BTreeSet::new(),
        last_touched: Instant::now(),
    };

    {
        let mut map = session_registry().lock().await;
        map.insert(session_id, session);
    }

    Ok(json_response(
        StatusCode::OK,
        &MigrateBeginResponse {
            session_id,
            target_schema_version,
            key_configured,
            replace: req.replace,
            handover_required,
            handover_public_key_hex,
        },
    ))
}

// ---------------------------------------------------------------------------
// Route: POST /api/v1/instance/migrate/{session_id}/handover
// ---------------------------------------------------------------------------

/// Opens the source's passphrase envelope. Any failure aborts the session and
/// deletes its staging data, so a bad envelope can neither be retried against
/// the passphrase nor leave a half-imported instance.
async fn handle_handover(
    Path(raw_session_id): Path<String>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = require_owner(&ext)?;
    let session_id = parse_session_id(&raw_session_id)?;
    let session = get_active_session(session_id, user.workspace_id).await?;
    let outcome = open_handover(&session, body).await;
    match outcome {
        Ok(handover) => {
            let mut map = session_registry().lock().await;
            if let Some(sess) = map.get_mut(&session_id) {
                sess.handover = Some(std::sync::Arc::new(handover));
                // Single use: the private key has done its job.
                sess.envelope_keys = None;
            }
            Ok(json_response(
                StatusCode::OK,
                &MigrateHandoverResponse { accepted: true },
            ))
        }
        Err(err) => {
            let removed = session_registry().lock().await.remove(&session_id);
            if let Some(removed) = removed {
                let _ = fs::remove_dir_all(&removed.staging_dir).await;
            }
            Err(err)
        }
    }
}

async fn open_handover(session: &MigrateSession, body: Body) -> Result<Handover, ApiError> {
    let keys = session
        .envelope_keys
        .clone()
        .ok_or_else(|| conflict("this migration session does not need a secrets handover"))?;
    let req: MigrateHandoverRequest = read_json_body(body, MAX_CONTROL_JSON_BYTES).await?;
    let fingerprint = session.key_fingerprint.clone();
    let passphrase = target_handover_passphrase();
    tokio::task::spawn_blocking(move || keys.open(&req.envelope, &passphrase, &fingerprint))
        .await
        .map_err(|e| ApiError::internal("open secrets envelope", e))?
        .map_err(map_envelope_error)
}

// ---------------------------------------------------------------------------
// Route 2: POST /api/v1/instance/migrate/{session_id}/missing-blobs
// ---------------------------------------------------------------------------

async fn link_object_from_existing_cas(
    blobs: &Store,
    bucket: &str,
    key: &str,
    sha256: &str,
    preferred_content_type: &str,
) -> Result<(), ApiError> {
    if key.is_empty() {
        return Err(bad_request("blob object key must not be empty"));
    }
    if let Ok(existing) = blobs.ensure_cas_for_object(bucket, key).await
        && existing.sha256 == sha256
    {
        return Ok(());
    }
    let cas_obj = blobs
        .get_cas(sha256)
        .await
        .map_err(|e| map_blob_error("open existing cas blob", e))?;
    let effective_ct = if !preferred_content_type.trim().is_empty() {
        preferred_content_type.trim().to_owned()
    } else if !cas_obj.content_type.trim().is_empty() {
        cas_obj.content_type.clone()
    } else {
        "application/octet-stream".to_owned()
    };
    blobs
        .put(
            bucket,
            key,
            cas_obj.body,
            cas_obj.content_length,
            &effective_ct,
        )
        .await
        .map_err(|e| map_blob_error("link existing cas blob to bucket key", e))?;
    Ok(())
}

async fn handle_missing_blobs(
    State(state): State<AppState>,
    Path(raw_session_id): Path<String>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = require_owner(&ext)?;
    let session_id = parse_session_id(&raw_session_id)?;
    let _ = get_active_session(session_id, user.workspace_id).await?;

    let req: MissingBlobsRequest = read_json_body(body, MAX_CONTROL_JSON_BYTES).await?;

    let mut missing = Vec::new();
    let mut missing_seen = BTreeSet::new();
    let mut linked_existing = 0usize;
    let mut newly_linked_records = Vec::new();
    let mut newly_verified_digests = Vec::new();

    for obj in &req.objects {
        if exclude_blob_reason(&obj.key).is_some() {
            continue;
        }
        let sha = Store::normalize_sha256_hex(&obj.sha256)
            .map_err(|e| map_blob_error("normalize object sha256", e))?;
        if obj.bucket.trim().is_empty() || obj.key.is_empty() {
            return Err(bad_request("blob object requires non-empty bucket and key"));
        }
        match state.blobs.head_cas(&sha).await {
            Ok(_) => {
                link_object_from_existing_cas(
                    &state.blobs,
                    obj.bucket.trim(),
                    &obj.key,
                    &sha,
                    &obj.content_type,
                )
                .await?;
                linked_existing += 1;
                newly_verified_digests.push(sha.clone());
                newly_linked_records.push(StagedBlobRecord {
                    bucket: obj.bucket.trim().to_owned(),
                    key: obj.key.clone(),
                    sha256: sha,
                });
            }
            Err(BlobError::NotFound) => {
                if missing_seen.insert(sha.clone()) {
                    missing.push(sha);
                }
            }
            Err(other) => return Err(map_blob_error("head_cas during missing-blobs", other)),
        }
    }

    for raw_digest in &req.digests {
        let sha = Store::normalize_sha256_hex(raw_digest)
            .map_err(|e| map_blob_error("normalize digest sha256", e))?;
        match state.blobs.head_cas(&sha).await {
            Ok(_) => {
                if !newly_verified_digests.contains(&sha) {
                    linked_existing += 1;
                    newly_verified_digests.push(sha);
                }
            }
            Err(BlobError::NotFound) => {
                if missing_seen.insert(sha.clone()) {
                    missing.push(sha);
                }
            }
            Err(other) => return Err(map_blob_error("head_cas digest probe", other)),
        }
    }

    if !newly_linked_records.is_empty() || !newly_verified_digests.is_empty() {
        let mut map = session_registry().lock().await;
        if let Some(sess) = map.get_mut(&session_id)
            && sess.workspace_id == user.workspace_id
        {
            sess.last_touched = Instant::now();
            for rec in newly_linked_records {
                sess.staged_blobs
                    .insert((rec.bucket.clone(), rec.key.clone()), rec);
            }
            for sha in newly_verified_digests {
                sess.verified_digests.insert(sha);
            }
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &MissingBlobsResponse {
            missing,
            linked_existing,
        },
    ))
}

// ---------------------------------------------------------------------------
// Route 3: PUT /api/v1/instance/migrate/{session_id}/blobs/{sha256}
// ---------------------------------------------------------------------------

async fn handle_put_blob(
    State(state): State<AppState>,
    Path((raw_session_id, raw_sha256)): Path<(String, String)>,
    Query(q): Query<MigratePutBlobQuery>,
    headers: HeaderMap,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = require_owner(&ext)?;
    let session_id = parse_session_id(&raw_session_id)?;
    let _ = get_active_session(session_id, user.workspace_id).await?;

    let sha = Store::normalize_sha256_hex(&raw_sha256)
        .map_err(|e| map_blob_error("normalize path sha256", e))?;
    let bucket = q.bucket.trim();
    if bucket.is_empty() {
        return Err(bad_request("bucket query parameter is required"));
    }
    if q.key.is_empty() {
        return Err(bad_request("key query parameter is required"));
    }

    let content_type = q
        .content_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("application/octet-stream")
        .to_owned();

    let reader = BodyStreamReader::new(body);
    let info = state
        .blobs
        .put_verified(
            bucket,
            &q.key,
            &sha,
            reader,
            MAX_MIGRATE_BLOB_BYTES,
            &content_type,
        )
        .await
        .map_err(|e| map_blob_error("put verified migration blob", e))?;

    {
        let mut map = session_registry().lock().await;
        if let Some(sess) = map.get_mut(&session_id)
            && sess.workspace_id == user.workspace_id
        {
            sess.last_touched = Instant::now();
            sess.verified_digests.insert(info.sha256.clone());
            sess.staged_blobs.insert(
                (bucket.to_owned(), q.key.clone()),
                StagedBlobRecord {
                    bucket: bucket.to_owned(),
                    key: q.key.clone(),
                    sha256: info.sha256.clone(),
                },
            );
        }
    }

    Ok(json_response(
        StatusCode::CREATED,
        &MigratePutBlobResponse {
            sha256: info.sha256,
            bucket: bucket.to_owned(),
            key: q.key,
            size: info.size,
            content_type: info.content_type,
        },
    ))
}

// ---------------------------------------------------------------------------
// Route 4: POST /api/v1/instance/migrate/{session_id}/tables
// ---------------------------------------------------------------------------

fn json_value_to_csv_field(val: Option<&serde_json::Value>) -> String {
    match val {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::Bool(b)) => {
            if *b {
                "t".to_owned()
            } else {
                "f".to_owned()
            }
        }
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::String(s)) => csv_quote_str(s),
        Some(other) => csv_quote_str(&other.to_string()),
    }
}

fn csv_quote_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn jsonl_to_postgres_csv(rows_jsonl: &str, columns: &[Column]) -> Result<(Vec<u8>, i64), ApiError> {
    if columns.is_empty() {
        return Err(invalid_field(
            "columns",
            "columns list is required when staging rows_jsonl",
        ));
    }
    let mut csv_out = String::new();
    let mut count = 0i64;
    for (idx, raw_line) in rows_jsonl.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
            invalid_field(
                "rows_jsonl",
                format!("line {} is not valid JSON: {e}", idx + 1),
            )
        })?;
        let Some(obj) = parsed.as_object() else {
            return Err(invalid_field(
                "rows_jsonl",
                format!("line {} must be a JSON object", idx + 1),
            ));
        };
        for (col_idx, col) in columns.iter().enumerate() {
            if col_idx > 0 {
                csv_out.push(',');
            }
            csv_out.push_str(&json_value_to_csv_field(obj.get(&col.name)));
        }
        csv_out.push('\n');
        count += 1;
    }
    Ok((csv_out.into_bytes(), count))
}

async fn compute_file_sha256_and_lines(path: &FsPath) -> Result<(String, u64), ApiError> {
    let mut f = File::open(path)
        .await
        .map_err(|e| ApiError::internal("open staged table csv for checksum", e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_BUF_BYTES];
    let mut total_bytes = 0u64;
    loop {
        let n = f
            .read(&mut buf)
            .await
            .map_err(|e| ApiError::internal("read staged table csv", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total_bytes = total_bytes.saturating_add(n as u64);
    }
    Ok((hex::encode(hasher.finalize()), total_bytes))
}

async fn handle_stage_tables(
    State(_state): State<AppState>,
    Path(raw_session_id): Path<String>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = require_owner(&ext)?;
    let session_id = parse_session_id(&raw_session_id)?;
    let sess = get_active_session(session_id, user.workspace_id).await?;

    let req: StageTableRequest = read_json_body(body, MAX_CONTROL_JSON_BYTES).await?;
    if req.manifest.is_none() && req.table_name.is_none() {
        return Err(bad_request(
            "provide at least one of `manifest` or `table_name`",
        ));
    }

    if let Some(m) = &req.manifest
        && m.format != FORMAT_VERSION
    {
        return Err(bad_request(format!(
            "unsupported manifest format {} (expected {FORMAT_VERSION})",
            m.format
        )));
    }

    let mut bytes_written = 0u64;
    let mut completed_entry: Option<TableEntry> = None;
    let mut jsonl_chunk_rows: Option<(String, i64)> = None;
    let mut normalized_table_name: Option<String> = None;

    if let Some(raw_tbl) = req.table_name.as_deref() {
        let tbl = validate_table_name(raw_tbl)?;
        let rel_entry = format!("db/{tbl}.csv");
        let csv_path = sess.staging_dir.join(&rel_entry);

        let manifest_table_meta = req
            .manifest
            .as_ref()
            .or(sess.manifest.as_ref())
            .and_then(|m| m.tables.iter().find(|t| t.name == tbl));

        let columns = if !req.columns.is_empty() {
            req.columns.clone()
        } else if let Some(mt) = manifest_table_meta {
            mt.columns.clone()
        } else {
            Vec::new()
        };

        let (chunk_bytes, parsed_jsonl_rows) = if let Some(b64) = req.csv_base64.as_deref() {
            let decoded = BASE64_STANDARD
                .decode(b64.trim())
                .map_err(|_| invalid_field("csv_base64", "invalid base64 payload"))?;
            (decoded, None)
        } else if let Some(csv) = req.csv_data.as_deref() {
            (csv.as_bytes().to_vec(), None)
        } else if let Some(jsonl) = req.rows_jsonl.as_deref() {
            let (csv_bytes, row_cnt) = jsonl_to_postgres_csv(jsonl, &columns)?;
            (csv_bytes, Some(row_cnt))
        } else {
            (Vec::new(), Some(0))
        };

        let mut opts = OpenOptions::new();
        opts.create(true).write(true);
        if req.chunk_index == 0 {
            opts.truncate(true);
        } else {
            opts.append(true);
        }
        let mut file = opts
            .open(&csv_path)
            .await
            .map_err(|e| ApiError::internal("open staged table file", e))?;
        if !chunk_bytes.is_empty() {
            file.write_all(&chunk_bytes)
                .await
                .map_err(|e| ApiError::internal("write staged table chunk", e))?;
        }
        file.flush()
            .await
            .map_err(|e| ApiError::internal("flush staged table chunk", e))?;
        drop(file);
        bytes_written = chunk_bytes.len() as u64;

        if let Some(rc) = parsed_jsonl_rows {
            jsonl_chunk_rows = Some((tbl.clone(), rc));
        }

        if req.is_last_chunk {
            if columns.is_empty() {
                return Err(invalid_field(
                    "columns",
                    "columns metadata is required on final chunk (or via manifest)",
                ));
            }
            let (actual_sha, _) = compute_file_sha256_and_lines(&csv_path).await?;
            let expected_sha = req
                .sha256
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| manifest_table_meta.map(|m| m.sha256.as_str()));
            if let Some(exp) = expected_sha {
                let norm_exp = Store::normalize_sha256_hex(exp)
                    .map_err(|e| map_blob_error("normalize table sha256", e))?;
                if actual_sha != norm_exp {
                    let _ = fs::remove_file(&csv_path).await;
                    return Err(bad_request(format!(
                        "staged table {tbl:?} sha256 mismatch (got {actual_sha}, expected {norm_exp})"
                    )));
                }
            }
            let prior_rows = if req.chunk_index == 0 {
                0
            } else {
                sess.partial_table_rows.get(&tbl).copied().unwrap_or(0)
            };
            let total_rows = req
                .rows
                .or_else(|| manifest_table_meta.map(|m| m.rows))
                .or_else(|| parsed_jsonl_rows.map(|r| prior_rows + r))
                .ok_or_else(|| {
                    invalid_field(
                        "rows",
                        "row count is required when staging CSV chunks without manifest",
                    )
                })?;

            completed_entry = Some(TableEntry {
                name: tbl.clone(),
                columns,
                rows: total_rows,
                sha256: actual_sha,
                entry: rel_entry,
            });
        }

        normalized_table_name = Some(tbl);
    }

    let staged_tables_count = {
        let mut map = session_registry().lock().await;
        let Some(s) = map.get_mut(&session_id) else {
            return Err(session_not_found());
        };
        if s.workspace_id != user.workspace_id {
            return Err(session_not_found());
        }
        s.last_touched = Instant::now();
        if let Some(m) = req.manifest {
            s.manifest = Some(m);
        }
        if let Some((tbl, rc)) = jsonl_chunk_rows {
            if req.chunk_index == 0 {
                s.partial_table_rows.insert(tbl, rc);
            } else {
                let entry = s.partial_table_rows.entry(tbl).or_insert(0);
                *entry += rc;
            }
        }
        if let Some(te) = completed_entry {
            s.partial_table_rows.remove(&te.name);
            s.staged_tables.insert(te.name.clone(), te);
        }
        s.staged_tables.len()
    };

    Ok(json_response(
        StatusCode::OK,
        &StageTableResponse {
            staged_tables: staged_tables_count,
            table_name: normalized_table_name,
            bytes_written,
        },
    ))
}

// ---------------------------------------------------------------------------
// Route 5: POST /api/v1/instance/migrate/{session_id}/commit
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct SavedCompanionDeviceRow {
    id: Uuid,
    name: String,
    platform: String,
    token_hash: Vec<u8>,
    created_at: DateTime<Utc>,
    last_used_at: DateTime<Utc>,
}

struct TargetAuthSnapshot {
    login: Option<String>,
    password_hash: String,
    password_set_at: Option<DateTime<Utc>>,
    claimed_at: Option<DateTime<Utc>>,
    devices: Vec<SavedCompanionDeviceRow>,
}

async fn snapshot_target_auth(pool: &PgPool) -> Result<TargetAuthSnapshot, ApiError> {
    let local_user = vesper_db::identity::get_local_user(pool)
        .await
        .map_err(|e| ApiError::internal("read target local user before commit", e))?;
    let devices: Vec<SavedCompanionDeviceRow> = sqlx::query_as(
        "SELECT id, name, platform, token_hash, created_at, last_used_at \
         FROM companion_devices WHERE revoked_at IS NULL",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal("snapshot active companion devices", e))?;

    if let Some(u) = local_user {
        Ok(TargetAuthSnapshot {
            login: u.login,
            password_hash: u.password_hash,
            password_set_at: u.password_set_at,
            claimed_at: u.claimed_at,
            devices,
        })
    } else {
        Ok(TargetAuthSnapshot {
            login: None,
            password_hash: String::new(),
            password_set_at: None,
            claimed_at: None,
            devices,
        })
    }
}

async fn restore_target_auth(pool: &PgPool, snap: &TargetAuthSnapshot) -> Result<(), ApiError> {
    let Some(imported_user) = vesper_db::identity::get_local_user(pool)
        .await
        .map_err(|e| ApiError::internal("read imported local user after commit", e))?
    else {
        return Ok(());
    };

    if snap.password_set_at.is_some() {
        sqlx::query(
            "UPDATE users \
             SET login = COALESCE(login, $2), \
                 password_hash = CASE WHEN password_set_at IS NULL THEN $3 ELSE password_hash END, \
                 password_set_at = COALESCE(password_set_at, $4), \
                 claimed_at = COALESCE(claimed_at, $5) \
             WHERE id = $1",
        )
        .bind(imported_user.id)
        .bind(&snap.login)
        .bind(&snap.password_hash)
        .bind(snap.password_set_at)
        .bind(snap.claimed_at)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal("preserve target owner login credentials", e))?;
    }

    for dev in &snap.devices {
        sqlx::query(
            "INSERT INTO companion_devices (id, user_id, name, platform, token_hash, created_at, last_used_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (token_hash) DO NOTHING",
        )
        .bind(dev.id)
        .bind(imported_user.id)
        .bind(&dev.name)
        .bind(&dev.platform)
        .bind(&dev.token_hash)
        .bind(dev.created_at)
        .bind(dev.last_used_at)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal("restore active device token after commit", e))?;
    }
    Ok(())
}

async fn verify_all_staged_blobs(
    blobs: &Store,
    session: &MigrateSession,
    manifest_buckets: &[BucketEntry],
) -> Result<usize, ApiError> {
    let mut required_objects: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    for b in manifest_buckets {
        for o in &b.objects {
            if exclude_blob_reason(&o.key).is_some() {
                continue;
            }
            let sha = Store::normalize_sha256_hex(&o.sha256)
                .map_err(|e| map_blob_error("normalize manifest blob sha256", e))?;
            required_objects.insert(
                (b.name.clone(), o.key.clone()),
                (sha, o.content_type.clone()),
            );
        }
    }
    for ((bucket, key), rec) in &session.staged_blobs {
        required_objects
            .entry((bucket.clone(), key.clone()))
            .or_insert_with(|| (rec.sha256.clone(), String::new()));
    }

    let mut verified_count = 0usize;
    let mut covered_digests = BTreeSet::new();

    for ((bucket, key), (expected_sha, content_type)) in &required_objects {
        let _ = blobs.head_cas(expected_sha).await.map_err(|_| {
            conflict(format!(
                "missing CAS blob {expected_sha} for {bucket}/{key}; upload all missing blobs before commit"
            ))
        })?;
        link_object_from_existing_cas(blobs, bucket, key, expected_sha, content_type).await?;
        let obj_cas = blobs
            .ensure_cas_for_object(bucket, key)
            .await
            .map_err(|e| map_blob_error("verify committed bucket object", e))?;
        if &obj_cas.sha256 != expected_sha {
            return Err(conflict(format!(
                "blob checksum mismatch at {bucket}/{key} (got {}, expected {expected_sha})",
                obj_cas.sha256
            )));
        }
        covered_digests.insert(expected_sha.clone());
        verified_count += 1;
    }

    for sha in &session.verified_digests {
        if covered_digests.contains(sha) {
            continue;
        }
        let _ = blobs.head_cas(sha).await.map_err(|_| {
            conflict(format!(
                "expected CAS digest {sha} is missing on target server"
            ))
        })?;
        verified_count += 1;
    }

    if session.expected_blobs > 0 && (verified_count as u64) < session.expected_blobs {
        return Err(conflict(format!(
            "expected {} blobs for session, but only {verified_count} were uploaded or linked",
            session.expected_blobs
        )));
    }

    Ok(verified_count)
}

async fn commit_session_inner(
    state: &AppState,
    session: &MigrateSession,
) -> Result<MigrateCommitResponse, ApiError> {
    if !session.replace && !is_target_fresh_seed_only(&state.pool).await? {
        return Err(conflict(
            "target server already contains workspace data; enable replace (--replace) to overwrite it",
        ));
    }

    if let Some(manifest) = &session.manifest
        && manifest.secrets_key_fingerprint != session.key_fingerprint
    {
        return Err(conflict("source key fingerprint changed during migration"));
    }
    let manifest_buckets = session
        .manifest
        .as_ref()
        .map(|m| m.buckets.clone())
        .unwrap_or_default();
    let blobs_verified = verify_all_staged_blobs(&state.blobs, session, &manifest_buckets).await?;

    let mut tables_map: BTreeMap<String, TableEntry> = BTreeMap::new();
    if let Some(m) = &session.manifest {
        for t in &m.tables {
            tables_map.insert(t.name.clone(), t.clone());
        }
    }
    for (name, te) in &session.staged_tables {
        tables_map.insert(name.clone(), te.clone());
    }

    if session.expected_tables > 0 && tables_map.len() != session.expected_tables {
        return Err(conflict(format!(
            "expected {} staged tables, but received {}",
            session.expected_tables,
            tables_map.len()
        )));
    }

    for te in tables_map.values() {
        let p = session.staging_dir.join(&te.entry);
        let exists = fs::metadata(&p).await.is_ok_and(|m| m.is_file());
        if !exists {
            return Err(conflict(format!(
                "staged table data file {:?} for table {:?} is missing",
                te.entry, te.name
            )));
        }
    }

    let tables: Vec<TableEntry> = tables_map.into_values().collect();
    let tables_imported = tables.len();

    if session.handover_required && session.handover.is_none() {
        return Err(conflict(
            "the source's secrets key was never handed over; post the passphrase envelope to /handover before commit",
        ));
    }

    let (target_secrets_key, _) = resolve_target_secrets_key(state)?;
    let effective_fp = if session.drop_secrets {
        String::new()
    } else if let Some(m) = &session.manifest
        && !m.secrets_key_fingerprint.is_empty()
    {
        m.secrets_key_fingerprint.clone()
    } else {
        session.key_fingerprint.clone()
    };

    // Blobs were already streamed & SHA-256 verified directly into `state.blobs`
    // without buffering multi-GB data in memory; write `buckets: []` into the
    // catalog staging manifest so `vesper_dev::transfer::Importer` atomically
    // imports all staged Postgres tables and runs any newer SQL migrations forward.
    let catalog_manifest = Manifest {
        format: FORMAT_VERSION,
        exported_at: session
            .manifest
            .as_ref()
            .map_or_else(Utc::now, |m| m.exported_at),
        app_version: session
            .manifest
            .as_ref()
            .filter(|m| !m.app_version.is_empty())
            .map_or_else(|| state.version.to_string(), |m| m.app_version.clone()),
        schema_version: session
            .manifest
            .as_ref()
            .map_or(session.source_schema_version, |m| m.schema_version),
        secrets_key_fingerprint: effective_fp,
        tables,
        buckets: Vec::new(),
    };

    let manifest_bytes = serde_json::to_vec_pretty(&catalog_manifest)
        .map_err(|e| ApiError::internal("serialize catalog manifest", e))?;
    fs::write(session.staging_dir.join(MANIFEST_NAME), &manifest_bytes)
        .await
        .map_err(|e| ApiError::internal("write staging manifest.json", e))?;

    let auth_snapshot = snapshot_target_auth(&state.pool).await?;

    let empty_blobs_dir = session.staging_dir.join("empty-blobs");
    fs::create_dir_all(&empty_blobs_dir)
        .await
        .map_err(|e| ApiError::internal("create empty blobs scratch dir", e))?;

    let importer = Importer {
        pool: state.pool.clone(),
        blobs: blob::Store::with_dir(&empty_blobs_dir, Vec::new()),
        secrets_key: target_secrets_key,
        // Safe because we verified `is_target_fresh_seed_only` when `session.replace == false`.
        replace: true,
        drop_secrets: session.drop_secrets,
    };
    importer
        .import_dir_with_handover(&session.staging_dir, session.handover.as_deref())
        .await
        .map_err(map_transfer_error)?;

    restore_target_auth(&state.pool, &auth_snapshot).await?;

    let final_schema_version = vesper_db::migrate::version(&state.pool)
        .await
        .map_err(|e| ApiError::internal("read final schema version", e))?;

    Ok(MigrateCommitResponse {
        committed: true,
        tables_imported,
        blobs_verified,
        schema_version: final_schema_version,
    })
}

async fn handle_commit(
    State(state): State<AppState>,
    Path(raw_session_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let user = require_owner(&ext)?;
    let session_id = parse_session_id(&raw_session_id)?;
    let session = take_active_session(session_id, user.workspace_id).await?;

    let _commit_guard = state.enter_migration_commit();
    let result = commit_session_inner(&state, &session).await;
    let _ = fs::remove_dir_all(&session.staging_dir).await;
    let out = result?;
    Ok(json_response(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Arc;

    use axum::body::to_bytes;
    use axum::http::{Method, Request};
    use serde_json::json;
    use tower::ServiceExt as _;
    use vesper_db::testdb::{self, TestDb};
    use vesper_dev::transfer::Exporter;
    use vesper_realtime::companion::mint_device_token;
    use vesper_realtime::hub::Hub;

    use super::*;

    struct MigrateTestEnv {
        src_db: TestDb,
        dst_db: TestDb,
        app: Router,
        dst_blobs: Arc<blob::Store>,
        owner_bearer: String,
        companion_bearer: String,
        _src_blob_dir: tempfile::TempDir,
        _dst_blob_dir: tempfile::TempDir,
    }

    async fn setup_pair() -> Option<MigrateTestEnv> {
        let src_db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("src testdb: {e}"),
        };
        let dst_db = testdb::new().await.expect("dst testdb");

        let seed_opts = vesper_db::seed::Options {
            user_name: "Target Owner".into(),
            ..Default::default()
        };
        vesper_db::seed::run(&dst_db.pool, &seed_opts, vesper_core::auth::hash_password)
            .await
            .expect("seed dst");
        let dst_user = vesper_db::identity::get_local_user(&dst_db.pool)
            .await
            .expect("dst local user query")
            .expect("dst local user");

        let (_, owner_tok) =
            mint_device_token(&dst_db.pool, dst_user.id, "Owner Mac", "desktop-owner")
                .await
                .expect("mint owner token");
        let (_, ios_tok) = mint_device_token(&dst_db.pool, dst_user.id, "iPhone", "ios")
            .await
            .expect("mint ios companion token");

        let src_blob_dir = tempfile::tempdir().expect("src blob dir");
        let dst_blob_dir = tempfile::tempdir().expect("dst blob dir");
        let dst_blobs = Arc::new(blob::Store::with_dir(
            dst_blob_dir.path(),
            vec!["artifacts".into(), "run-logs".into()],
        ));
        dst_blobs
            .ensure_buckets()
            .await
            .expect("ensure dst buckets");

        let mut state = AppState::new(
            dst_db.pool.clone(),
            Hub::new(),
            Arc::clone(&dst_blobs),
            "test-1.0",
        );
        state.companion_enabled = true;
        let app = vesper_http_base::assemble(state, crate::router(), Vec::new());

        Some(MigrateTestEnv {
            src_db,
            dst_db,
            app,
            dst_blobs,
            owner_bearer: format!("Bearer {owner_tok}"),
            companion_bearer: format!("Bearer {ios_tok}"),
            _src_blob_dir: src_blob_dir,
            _dst_blob_dir: dst_blob_dir,
        })
    }

    #[test]
    fn table_name_and_jsonl_csv_conversion_are_safe() {
        assert_eq!(
            validate_table_name("chat_sessions").unwrap(),
            "chat_sessions"
        );
        assert!(validate_table_name("../etc/passwd").is_err());
        assert!(validate_table_name("workspaces;DROP").is_err());
        assert!(validate_table_name("").is_err());

        let cols = vec![
            Column {
                name: "id".into(),
                col_type: "uuid".into(),
            },
            Column {
                name: "title".into(),
                col_type: "text".into(),
            },
            Column {
                name: "pinned".into(),
                col_type: "boolean".into(),
            },
            Column {
                name: "note".into(),
                col_type: "text".into(),
            },
        ];
        let jsonl = "{\"id\":\"11111111-1111-1111-1111-111111111111\",\"title\":\"Hello, \\\"Vesper\\\"\",\"pinned\":true,\"note\":null}\n";
        let (csv, rows) = jsonl_to_postgres_csv(jsonl, &cols).expect("jsonl to csv");
        assert_eq!(rows, 1);
        assert_eq!(
            String::from_utf8(csv).unwrap(),
            "\"11111111-1111-1111-1111-111111111111\",\"Hello, \"\"Vesper\"\"\",t,\n"
        );
    }

    #[tokio::test]
    async fn begin_enforces_owner_auth_and_schema_version_compatibility() {
        let Some(env) = setup_pair().await else {
            return;
        };
        let latest = vesper_db::migrate::latest_version();

        // 1. Unauthenticated request -> 401.
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/instance/migrate/begin")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "source_schema_version": latest,
                            "key_fingerprint": "",
                            "replace": false,
                            "expected_blobs": 0,
                            "expected_tables": 0
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 2. Non-owner iOS companion token -> 403 Forbidden.
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/instance/migrate/begin")
                    .header(header::AUTHORIZATION, &env.companion_bearer)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "source_schema_version": latest,
                            "key_fingerprint": "",
                            "replace": false,
                            "expected_blobs": 0,
                            "expected_tables": 0
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 3. Future schema version -> 409 Conflict.
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/instance/migrate/begin")
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "source_schema_version": latest + 999,
                            "key_fingerprint": "",
                            "replace": false,
                            "expected_blobs": 0,
                            "expected_tables": 0
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        env.src_db.close().await;
        env.dst_db.close().await;
    }

    #[tokio::test]
    async fn end_to_end_cas_dedup_corrupt_put_rejection_and_atomic_commit() {
        let Some(env) = setup_pair().await else {
            return;
        };

        // Populate source DB with a distinct workspace + user.
        let src_ws_id = Uuid::new_v4();
        let src_user_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO workspaces (id, name, slug) VALUES ($1, 'Migrated Remote WS', 'migrated-ws')",
        )
        .bind(src_ws_id)
        .execute(&env.src_db.pool)
        .await
        .expect("insert src ws");
        sqlx::query(
            "INSERT INTO users (id, workspace_id, email, name, initials, password_hash) \
             VALUES ($1, $2, 'moved@vesper.local', 'Moved Owner', 'MO', 'hash')",
        )
        .bind(src_user_id)
        .bind(src_ws_id)
        .execute(&env.src_db.pool)
        .await
        .expect("insert src user");

        // Pre-seed one blob in target `.cas/` under a different key so `/missing-blobs`
        // links it into `artifacts/dedup.txt` with ZERO network upload!
        let existing_bytes = b"already-on-target-cas-bytes";
        let existing_sha = hex::encode(Sha256::digest(existing_bytes));
        env.dst_blobs
            .put(
                "run-logs",
                "seed/original.txt",
                Cursor::new(existing_bytes.as_slice()),
                existing_bytes.len() as u64,
                "text/plain",
            )
            .await
            .expect("seed existing cas blob");

        let fresh_bytes = b"brand-new-blob-streamed-over-wan";
        let fresh_sha = hex::encode(Sha256::digest(fresh_bytes));

        // Export source catalog via Exporter so we have authentic CSV + Manifest metadata.
        let src_blobs = blob::Store::with_dir(env._src_blob_dir.path(), vec!["artifacts".into()]);
        src_blobs
            .ensure_buckets()
            .await
            .expect("ensure src buckets");
        let exporter = Exporter {
            pool: env.src_db.pool.clone(),
            blobs: src_blobs,
            app_version: "test-1.0".into(),
            secrets_key: String::new(),
            known_buckets: Vec::new(),
        };
        let mut zip_bytes = Vec::new();
        let mut manifest = exporter.export(&mut zip_bytes).await.expect("export src");

        // Begin migration session on freshly seeded target (`replace: false` succeeds on fresh target!).
        let begin_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/instance/migrate/begin")
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&MigrateBeginRequest {
                            source_schema_version: manifest.schema_version,
                            key_fingerprint: String::new(),
                            replace: false,
                            drop_secrets: false,
                            expected_blobs: 2,
                            expected_tables: manifest.tables.len(),
                            dry_run: false,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(begin_resp.status(), StatusCode::OK);
        let begin_out: MigrateBeginResponse =
            serde_json::from_slice(&to_bytes(begin_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        let sid = begin_out.session_id;
        assert_ne!(sid, Uuid::nil());

        // Probe `/missing-blobs`: `existing_sha` must be deduplicated & linked immediately;
        // `fresh_sha` must be reported in `missing`.
        let missing_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/api/v1/instance/migrate/{sid}/missing-blobs"))
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&MissingBlobsRequest {
                            digests: Vec::new(),
                            objects: vec![
                                MigrateBlobObjectRef {
                                    bucket: "artifacts".into(),
                                    key: "dedup.txt".into(),
                                    sha256: existing_sha.clone(),
                                    content_type: "text/plain".into(),
                                    size: existing_bytes.len() as u64,
                                },
                                MigrateBlobObjectRef {
                                    bucket: "artifacts".into(),
                                    key: "fresh.txt".into(),
                                    sha256: fresh_sha.clone(),
                                    content_type: "text/plain".into(),
                                    size: fresh_bytes.len() as u64,
                                },
                            ],
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_resp.status(), StatusCode::OK);
        let missing_out: MissingBlobsResponse =
            serde_json::from_slice(&to_bytes(missing_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(missing_out.linked_existing, 1);
        assert_eq!(missing_out.missing, vec![fresh_sha.clone()]);

        // Verify `artifacts/dedup.txt` was materialized directly from `.cas/` with zero upload!
        let mut dedup_obj = env
            .dst_blobs
            .get("artifacts", "dedup.txt")
            .await
            .expect("linked dedup blob");
        let mut dedup_read = Vec::new();
        dedup_obj.body.read_to_end(&mut dedup_read).await.unwrap();
        assert_eq!(dedup_read, existing_bytes);

        // Corrupted PUT for `fresh_sha` must be rejected with 400 and leave nothing committed!
        let bad_put = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(format!(
                        "/api/v1/instance/migrate/{sid}/blobs/{fresh_sha}?bucket=artifacts&key=fresh.txt"
                    ))
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::from("tampered-corrupt-bytes"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_put.status(), StatusCode::BAD_REQUEST);
        assert!(env.dst_blobs.get("artifacts", "fresh.txt").await.is_err());

        // Valid streaming PUT for `fresh_sha` succeeds with 201 Created.
        let good_put = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(format!(
                        "/api/v1/instance/migrate/{sid}/blobs/{fresh_sha}?bucket=artifacts&key=fresh.txt"
                    ))
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::from(fresh_bytes.as_slice().to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(good_put.status(), StatusCode::CREATED);

        // Stage each exported table chunk by chunk from the zip archive.
        let mut zip_archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).expect("open zip");
        for te in &manifest.tables {
            let mut csv_bytes = Vec::new();
            {
                let mut zf = zip_archive.by_name(&te.entry).expect("table zip entry");
                std::io::Read::read_to_end(&mut zf, &mut csv_bytes).unwrap();
            }
            let stage_resp = env
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(format!("/api/v1/instance/migrate/{sid}/tables"))
                        .header(header::AUTHORIZATION, &env.owner_bearer)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&StageTableRequest {
                                manifest: None,
                                table_name: Some(te.name.clone()),
                                columns: te.columns.clone(),
                                rows: Some(te.rows),
                                sha256: Some(te.sha256.clone()),
                                csv_data: None,
                                csv_base64: Some(BASE64_STANDARD.encode(&csv_bytes)),
                                rows_jsonl: None,
                                chunk_index: 0,
                                is_last_chunk: true,
                            })
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(stage_resp.status(), StatusCode::OK);
        }

        manifest.buckets = vec![BucketEntry {
            name: "artifacts".into(),
            objects: vec![
                vesper_dev::transfer::ObjectEntry {
                    key: "dedup.txt".into(),
                    size: existing_bytes.len() as i64,
                    sha256: existing_sha,
                    content_type: "text/plain".into(),
                    entry: "blobs/0000000".into(),
                },
                vesper_dev::transfer::ObjectEntry {
                    key: "fresh.txt".into(),
                    size: fresh_bytes.len() as i64,
                    sha256: fresh_sha,
                    content_type: "text/plain".into(),
                    entry: "blobs/0000001".into(),
                },
            ],
        }];

        // Upload manifest metadata.
        let manifest_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/api/v1/instance/migrate/{sid}/tables"))
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StageTableRequest {
                            manifest: Some(manifest.clone()),
                            ..Default::default()
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(manifest_resp.status(), StatusCode::OK);

        let expected_staging_dir =
            std::env::temp_dir().join(format!("vesper-instance-migrate-{sid}"));
        assert!(expected_staging_dir.exists());

        // Commit migration atomically!
        let commit_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/api/v1/instance/migrate/{sid}/commit"))
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(commit_resp.status(), StatusCode::OK);
        let commit_out: MigrateCommitResponse =
            serde_json::from_slice(&to_bytes(commit_resp.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        assert!(commit_out.committed);
        assert_eq!(commit_out.tables_imported, manifest.tables.len());
        assert_eq!(commit_out.blobs_verified, 2);
        assert_eq!(
            commit_out.schema_version,
            vesper_db::migrate::latest_version()
        );
        assert!(
            !expected_staging_dir.exists(),
            "staging dir must be cleaned up"
        );

        // Verify imported catalog rows in target DB AND verify owner bearer token still works!
        let imported_ws_name: String =
            sqlx::query_scalar("SELECT name FROM workspaces WHERE id = $1")
                .bind(src_ws_id)
                .fetch_one(&env.dst_db.pool)
                .await
                .expect("imported workspace row");
        assert_eq!(imported_ws_name, "Migrated Remote WS");

        let auth_check = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/auth/status")
                    .header(header::AUTHORIZATION, &env.owner_bearer)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(auth_check.status(), StatusCode::OK);

        env.src_db.close().await;
        env.dst_db.close().await;
    }
}
