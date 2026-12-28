//! Internal Plane 1 <-> Plane 2 streaming content-addressed blob HTTP transport
//! (`/api/v1/runner-nodes/blobs/*`).
//!
//! Authenticates runner-node and active run bearer tokens directly without
//! browser session cookies or `BLOB_DIR` shared filesystem access. Reads by
//! digest are scoped to the caller's leased turns, run or workspace (see
//! [`BlobCaller`]); out-of-scope digests answer 404. Writes, deletes and
//! key resolves are limited to `run-logs/runs/{run_id}/…` keys of a run the
//! caller holds (see [`ensure_key_writable`]).

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt as _, ReadBuf};
use uuid::Uuid;
use vesper_core::blob::{BlobError, CasInfo, Store};
use vesper_proto::error::ErrorCode;
use vesper_runner::agents::tokens::{TokenError, resolve_token};

use crate::AppState;
use crate::error::{ApiError, json_response};

const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_PUT_BLOB_BYTES: u64 = 512 * 1024 * 1024;
const DEFAULT_RUN_BLOB_QUOTA_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/runner-nodes/blobs/{target}",
            head(handle_head_cas)
                .get(handle_get_cas)
                .put(handle_put_blob)
                .delete(handle_delete_blob),
        )
        .route(
            "/api/v1/runner-nodes/blobs/{target}/resolve",
            get(handle_resolve_blob),
        )
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct KeyQuery {
    key: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PutBlobQuery {
    key: String,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct CasBlobDto {
    sha256: String,
    content_type: String,
    size: u64,
}

impl From<CasInfo> for CasBlobDto {
    fn from(info: CasInfo) -> Self {
        Self {
            sha256: info.sha256,
            content_type: info.content_type,
            size: info.size,
        }
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let prefix = raw.get(..7)?;
    if !prefix.eq_ignore_ascii_case("Bearer ") {
        return None;
    }
    let token = raw.get(7..)?.trim();
    (!token.is_empty()).then_some(token)
}

/// Who is calling the runner blob API, and therefore which digests it may read.
///
/// The CAS store has no owner, so reads by digest are scoped (out-of-scope
/// digests answer 404, exactly like missing ones, so existence isn't leaked):
///
/// - `Node`: a `vrn_` runner node may read the attachment digests of turns
///   currently leased to it in [`NodeLeaseCoordinator`] (same process as the
///   node WebSocket that holds the lease) and blobs it uploaded while holding
///   them. Leases reconciled after a restart carry no spec, so their turns'
///   chat attachments are looked up in the database instead.
/// - `Run`: an active run token may read blobs uploaded under that run
///   (`runner_blob_grants`) and the chat attachments of that run's messages.
/// - `Agent`: a run-less agent token may read blobs uploaded by any run or
///   agent token of its workspace (`runner_blob_grants`).
///
/// [`NodeLeaseCoordinator`]: vesper_realtime::node_lease::NodeLeaseCoordinator
#[derive(Debug, Clone, PartialEq, Eq)]
enum BlobCaller {
    Node { node_id: String, workspace_id: Uuid },
    Run { run_id: Uuid, workspace_id: Uuid },
    Agent { workspace_id: Uuid },
}

fn blob_not_found() -> ApiError {
    map_blob_error("blob scope", BlobError::NotFound)
}

/// The `{run_id}` of a `runs/{run_id}/…` object key (how nodes key turn
/// transcripts), used to pin a node upload to the matching lease.
fn run_hint_from_key(key: &str) -> Option<&str> {
    let rest = key.trim_start_matches('/').strip_prefix("runs/")?;
    let run = rest.split('/').next()?.trim();
    (!run.is_empty()).then_some(run)
}

const ATTACHMENT_DIGEST_CACHE_MAX: usize = 4096;

/// `(bucket, blob_key)` -> SHA-256 of attachment objects already hashed.
/// `chat_attachments` stores no digest, so this avoids re-reading every
/// same-size attachment on each un-granted GET/HEAD.
fn attachment_digest_cache()
-> &'static std::sync::Mutex<std::collections::HashMap<(String, String), String>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Whether `sha` (normalized) is the content of one of `refs` in the artifact
/// bucket. Only attachments whose recorded size equals the blob's size are
/// hashed, so probing an unrelated digest stays cheap.
async fn attachment_refs_contain(
    state: &AppState,
    refs: &[vesper_db::runner_blob_grants::AttachmentBlobRef],
    sha: &str,
) -> Result<bool, ApiError> {
    if refs.is_empty() {
        return Ok(false);
    }
    // Keys that already are digests (the turn compiler's no-store fallback).
    if refs
        .iter()
        .any(|r| Store::normalize_sha256_hex(&r.blob_key).is_ok_and(|k| k == sha))
    {
        return Ok(true);
    }
    let size = match state.blobs.head_cas(sha).await {
        Ok(info) => info.size,
        Err(BlobError::NotFound) => return Ok(false),
        Err(err) => return Err(map_blob_error("head cas", err)),
    };
    for r in refs {
        if u64::try_from(r.size_bytes).ok() != Some(size) {
            continue;
        }
        let cache_key = (state.artifact_bucket.to_string(), r.blob_key.clone());
        let cached = attachment_digest_cache()
            .lock()
            .ok()
            .and_then(|c| c.get(&cache_key).cloned());
        if let Some(known) = cached {
            if known == sha {
                return Ok(true);
            }
            continue;
        }
        match state
            .blobs
            .ensure_cas_for_object(&state.artifact_bucket, &r.blob_key)
            .await
        {
            Ok(cas) => {
                // Attachment objects are immutable: remember the digest so
                // later probes don't re-hash the same bytes.
                if let Ok(mut c) = attachment_digest_cache().lock() {
                    if c.len() >= ATTACHMENT_DIGEST_CACHE_MAX {
                        c.clear();
                    }
                    c.insert(cache_key, cas.sha256.clone());
                }
                if cas.sha256 == sha {
                    return Ok(true);
                }
            }
            Err(BlobError::NotFound | BlobError::Invalid(_)) => {}
            Err(err) => return Err(map_blob_error("resolve attachment cas", err)),
        }
    }
    Ok(false)
}

/// Fails with 404 unless `caller` may read the blob `sha` (normalized).
async fn ensure_blob_readable(
    state: &AppState,
    caller: &BlobCaller,
    sha: &str,
) -> Result<(), ApiError> {
    let allowed = match caller {
        BlobCaller::Node {
            node_id,
            workspace_id,
        } => {
            if state.node_leases.node_lease_grants_blob(node_id, sha) {
                true
            } else {
                let turn_ids: Vec<Uuid> = state
                    .node_leases
                    .node_leased_turn_ids(node_id)
                    .iter()
                    .filter_map(|t| Uuid::parse_str(t).ok())
                    .collect();
                if turn_ids.is_empty() {
                    false
                } else {
                    let refs = vesper_db::runner_blob_grants::turn_attachment_blob_refs(
                        &state.pool,
                        *workspace_id,
                        &turn_ids,
                    )
                    .await
                    .map_err(|e| ApiError::internal("list leased turn attachments", e))?;
                    attachment_refs_contain(state, &refs, sha).await?
                }
            }
        }
        BlobCaller::Run {
            run_id,
            workspace_id,
        } => {
            let granted = vesper_db::runner_blob_grants::run_has_blob_grant(
                &state.pool,
                *workspace_id,
                *run_id,
                sha,
            )
            .await
            .map_err(|e| ApiError::internal("check run blob grant", e))?;
            if granted {
                true
            } else {
                let refs = vesper_db::runner_blob_grants::run_attachment_blob_refs(
                    &state.pool,
                    *workspace_id,
                    *run_id,
                )
                .await
                .map_err(|e| ApiError::internal("list run attachments", e))?;
                attachment_refs_contain(state, &refs, sha).await?
            }
        }
        BlobCaller::Agent { workspace_id } => {
            vesper_db::runner_blob_grants::workspace_has_blob_grant(&state.pool, *workspace_id, sha)
                .await
                .map_err(|e| ApiError::internal("check workspace blob grant", e))?
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(blob_not_found())
    }
}

/// The only bucket runner callers may write, delete or resolve keys in: turn
/// transcripts (`vesper_node`'s `DEFAULT_TRANSCRIPT_BUCKET`).
const RUNNER_WRITABLE_BUCKET: &str = "run-logs";

/// Fails with 404 unless `caller` may write, delete or resolve `key` in
/// `bucket`: only `run-logs/runs/{run_id}/…` keys of a run the caller holds
/// (a node's leased turn, or a run token's own run). Run-less agent tokens may
/// not touch keys. Without this, any runner token could overwrite or delete
/// any workspace's objects (attachments, artifacts) by key.
async fn ensure_key_writable(
    state: &AppState,
    caller: &BlobCaller,
    bucket: &str,
    key: &str,
) -> Result<(), ApiError> {
    let key = key.trim_start_matches('/');
    let clean = bucket == RUNNER_WRITABLE_BUCKET
        && !key
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..");
    let Some(run) = clean.then(|| run_hint_from_key(key)).flatten() else {
        return Err(blob_not_found());
    };
    let allowed = match caller {
        BlobCaller::Node { node_id, .. } => state.node_leases.node_holds_run(node_id, run),
        BlobCaller::Run { run_id, .. } => Uuid::parse_str(run).is_ok_and(|r| r == *run_id),
        BlobCaller::Agent { .. } => false,
    };
    if !allowed {
        return Err(blob_not_found());
    }
    // Transcripts are per turn (`runs/{run}/turn-NNN.jsonl`, NNN = the turn's
    // `seq`): a node may create one, but may only replace or delete an
    // existing one while it holds that very turn's lease, so a later turn's
    // node can't rewrite earlier turns' history. Run agent tokens carry no
    // turn identity, so they keep run-wide scope.
    // Turn-keyed transcripts (`runs/{run}/turns/{turn_id}.jsonl`, written by
    // `vesper_node`) name the turn directly: a node may only write the ones of
    // turns it holds the lease for, new or not.
    if let BlobCaller::Node { node_id, .. } = caller
        && let Some(turn_ref) = transcript_turn_ref(key)
    {
        let held = turn_ref.is_some_and(|t| {
            state
                .node_leases
                .node_leased_turn_ids(node_id)
                .iter()
                .any(|l| Uuid::parse_str(l).is_ok_and(|l| l == t))
        });
        if !held {
            return Err(blob_not_found());
        }
    }
    if let BlobCaller::Node { node_id, .. } = caller
        && let Some(seq) = transcript_seq(key)
        && object_exists(state, bucket, key).await?
    {
        let run_id = Uuid::parse_str(run).map_err(|_| blob_not_found())?;
        let turn_id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1 AND seq = $2")
                .bind(run_id)
                .bind(seq)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::internal("look up transcript turn", e))?;
        let held = turn_id.is_some_and(|t| {
            state
                .node_leases
                .node_leased_turn_ids(node_id)
                .iter()
                .any(|l| Uuid::parse_str(l).is_ok_and(|l| l == t))
        });
        if !held {
            return Err(blob_not_found());
        }
    }
    Ok(())
}

async fn object_exists(state: &AppState, bucket: &str, key: &str) -> Result<bool, ApiError> {
    match state.blobs.get(bucket, key).await {
        Ok(_) => Ok(true),
        Err(BlobError::NotFound) => Ok(false),
        Err(e) => Err(map_blob_error("stat blob", e)),
    }
}

/// Per-run cap on total bytes under `runs/{run}/` in the writable bucket
/// (`RUNNER_RUN_BLOB_QUOTA_BYTES`, default 2 GiB).
fn run_blob_quota_bytes() -> u64 {
    std::env::var("RUNNER_RUN_BLOB_QUOTA_BYTES")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_RUN_BLOB_QUOTA_BYTES)
}

/// Bytes each run has stored under `runs/{run}/` through this process, plus
/// the keys being written right now. Uploads reserve quota up front so
/// parallel PUTs can't overshoot it together, and one key is written by one
/// request at a time so concurrent overwrites can't each subtract the same
/// replaced object. Kept in memory (a restart starts every run at zero): it
/// is a guard against filling the disk, and listing the bucket on every
/// upload would cost as much as the whole install's history.
#[derive(Default)]
struct RunQuotaLedger {
    used: std::collections::HashMap<String, u64>,
    writing: std::collections::HashSet<String>,
}

fn run_quota_ledger() -> std::sync::MutexGuard<'static, RunQuotaLedger> {
    static LEDGER: std::sync::OnceLock<std::sync::Mutex<RunQuotaLedger>> =
        std::sync::OnceLock::new();
    LEDGER
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Exclusive write access to one key, holding its run's quota reservation.
/// Dropped without [`KeyWrite::settle`] (an error, or the client going away
/// mid-upload and axum dropping the handler) it releases the reservation and
/// leaves the run's usage as it was.
struct KeyWrite {
    run: String,
    key: String,
    reserved: u64,
    stored: u64,
    replaced: u64,
}

impl KeyWrite {
    /// `None` while another request is writing or deleting `bucket/key`.
    fn acquire(run: &str, bucket: &str, key: &str) -> Option<Self> {
        let key = format!("{bucket}/{}", key.trim_start_matches('/'));
        run_quota_ledger()
            .writing
            .insert(key.clone())
            .then(|| Self {
                run: run.to_owned(),
                key,
                reserved: 0,
                stored: 0,
                replaced: 0,
            })
    }

    /// Reserves up to `MAX_PUT_BLOB_BYTES` of the run's remaining quota for
    /// an upload replacing an object of `replaced` bytes. Returns the
    /// reservation (0 when the quota is used up).
    fn reserve(&mut self, replaced: u64) -> u64 {
        let mut ledger = run_quota_ledger();
        let used = ledger.used.entry(self.run.clone()).or_insert(0);
        let remaining = run_blob_quota_bytes()
            .saturating_add(replaced)
            .saturating_sub(*used);
        let reserve = MAX_PUT_BLOB_BYTES.min(remaining);
        *used = used.saturating_add(reserve);
        self.reserved = reserve;
        reserve
    }

    /// Records that `stored` bytes now replace `replaced` ones; applied when
    /// the guard drops.
    fn settle(&mut self, stored: u64, replaced: u64) {
        self.stored = stored;
        self.replaced = replaced;
    }
}

impl Drop for KeyWrite {
    fn drop(&mut self) {
        let mut ledger = run_quota_ledger();
        ledger.writing.remove(&self.key);
        if self.run.is_empty() {
            return;
        }
        let used = ledger.used.entry(self.run.clone()).or_insert(0);
        *used = used
            .saturating_sub(self.reserved)
            .saturating_add(self.stored)
            .saturating_sub(self.replaced);
    }
}

fn key_busy() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        "another request is writing this key",
    )
}

/// Size of the object at `key`, or 0 when there is none.
async fn existing_object_size(state: &AppState, bucket: &str, key: &str) -> u64 {
    match state.blobs.get(bucket, key).await {
        Ok(obj) => obj.content_length,
        Err(_) => 0,
    }
}

/// `N` of a `runs/{run}/turn-N.jsonl` transcript key.
fn transcript_seq(key: &str) -> Option<i32> {
    let name = key.trim_start_matches('/').rsplit('/').next()?;
    name.strip_prefix("turn-")?
        .strip_suffix(".jsonl")?
        .parse()
        .ok()
}

/// For a key under `runs/{run}/turns/`, `Some(turn id)` (or `Some(None)` when
/// the name isn't a turn id); `None` for any other key.
fn transcript_turn_ref(key: &str) -> Option<Option<Uuid>> {
    let mut segs = key.trim_start_matches('/').split('/');
    let (Some("runs"), Some(_run), Some("turns"), Some(name), None) = (
        segs.next(),
        segs.next(),
        segs.next(),
        segs.next(),
        segs.next(),
    ) else {
        // Deeper paths under `turns/` are refused too.
        let key = key.trim_start_matches('/');
        let mut parts = key.splitn(4, '/');
        return (parts.next() == Some("runs")
            && parts.next().is_some()
            && parts.next() == Some("turns"))
        .then_some(None);
    };
    Some(
        name.strip_suffix(".jsonl")
            .or_else(|| image_slot_turn(name))
            .and_then(|id| Uuid::parse_str(id).ok()),
    )
}

/// The turn id of a generated-image slot name (`{turn}.image-{slot}`, see
/// `vesper_node_proto::image_slot_key`). These slots carry a turn's
/// outbox images to settlement, so they're scoped to the turn like its
/// transcript.
fn image_slot_turn(name: &str) -> Option<&str> {
    let (turn, slot) = name.rsplit_once(".image-")?;
    let in_range = !slot.is_empty()
        && slot.bytes().all(|b| b.is_ascii_digit())
        && slot
            .parse::<usize>()
            .is_ok_and(|s| s < vesper_node_proto::MAX_IMAGE_SLOTS);
    in_range.then_some(turn)
}

/// Puts a freshly uploaded `sha` in `caller`'s read scope.
async fn record_upload_grant(
    state: &AppState,
    caller: &BlobCaller,
    key: &str,
    sha: &str,
) -> Result<(), ApiError> {
    match caller {
        BlobCaller::Node { node_id, .. } => {
            let granted = state
                .node_leases
                .grant_node_blob(node_id, sha, run_hint_from_key(key));
            if granted == 0 {
                tracing::debug!(
                    %node_id,
                    sha256 = %sha,
                    "runner node uploaded a blob while holding no turn lease; it is not readable back"
                );
            }
            Ok(())
        }
        BlobCaller::Run {
            run_id,
            workspace_id,
        } => vesper_db::runner_blob_grants::record_blob_grant(
            &state.pool,
            *workspace_id,
            Some(*run_id),
            sha,
        )
        .await
        .map_err(|e| ApiError::internal("record run blob grant", e)),
        BlobCaller::Agent { workspace_id } => {
            vesper_db::runner_blob_grants::record_blob_grant(&state.pool, *workspace_id, None, sha)
                .await
                .map_err(|e| ApiError::internal("record agent blob grant", e))
        }
    }
}

async fn authorize_runner_blob_request(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<BlobCaller, ApiError> {
    let Some(token) = extract_bearer_token(headers) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "missing or invalid bearer token",
        ));
    };

    if token.starts_with(vesper_db::runner_nodes::RUNNER_TOKEN_PREFIX) {
        let node = vesper_db::runner_nodes::authenticate_node_token(&state.pool, token)
            .await
            .map_err(|e| ApiError::internal("authenticate runner node token", e))?;
        let Some(node) = node else {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                "invalid or revoked runner node token",
            ));
        };
        return Ok(BlobCaller::Node {
            node_id: node.id,
            workspace_id: node.workspace_id,
        });
    }

    let caller = {
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|e| ApiError::internal("acquire db conn", e))?;
        resolve_token(&mut conn, token)
            .await
            .map_err(|err| match err {
                TokenError::BadToken => ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthenticated,
                    "invalid or revoked bearer token",
                ),
                TokenError::Db(db_err) => ApiError::internal("resolve runner token", db_err),
            })?
    };

    let workspace_id = caller.agent.workspace_id;
    let Some(run_id) = caller.run_id else {
        return Ok(BlobCaller::Agent { workspace_id });
    };
    let run = vesper_runner::store::runs::get_run(&state.pool, run_id, workspace_id)
        .await
        .map_err(|e| ApiError::internal("lookup token run", e))?;
    match run {
        Some(r) if !matches!(r.state.as_str(), "completed" | "failed" | "cancelled") => {
            Ok(BlobCaller::Run {
                run_id,
                workspace_id,
            })
        }
        _ => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "run token is no longer active",
        )),
    }
}

fn map_blob_error(what: &str, err: BlobError) -> ApiError {
    match err {
        BlobError::NotFound => {
            ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "blob not found")
        }
        BlobError::InvalidBucket(_) | BlobError::Invalid(_) => {
            ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, err.to_string())
        }
        other => ApiError::internal(what, other),
    }
}

fn cas_headers(content_type: &str, content_length: u64, sha256: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let ct_val = if content_type.trim().is_empty() {
        HeaderValue::from_static("application/octet-stream")
    } else {
        HeaderValue::from_str(content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
    };
    headers.insert(header::CONTENT_TYPE, ct_val);
    if let Ok(len_val) = HeaderValue::from_str(&content_length.to_string()) {
        headers.insert(header::CONTENT_LENGTH, len_val);
    }
    if let Ok(etag_val) = HeaderValue::from_str(&format!("\"{sha256}\"")) {
        headers.insert(header::ETAG, etag_val);
    }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers
}

fn range_not_satisfiable(total_size: u64) -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(cr) = HeaderValue::from_str(&format!("bytes */{total_size}")) {
        headers.insert(header::CONTENT_RANGE, cr);
    }
    (StatusCode::RANGE_NOT_SATISFIABLE, headers, Body::empty()).into_response()
}

/// Strictly parses `bytes=<start>-[<end>]`.
fn parse_byte_range(raw: &HeaderValue) -> Option<(u64, Option<u64>)> {
    let s = raw.to_str().ok()?.trim();
    let spec = s.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_str, end_str) = spec.split_once('-')?;
    if start_str.is_empty() || !start_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let start = start_str.parse::<u64>().ok()?;
    let opt_end = if end_str.is_empty() {
        None
    } else {
        if !end_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(end_str.parse::<u64>().ok()?)
    };
    Some((start, opt_end))
}

fn reader_body<R>(reader: R) -> Body
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let stream = futures_util::stream::unfold(reader, |mut r| async move {
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        match r.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<Bytes, io::Error>(Bytes::from(buf)), r))
            }
            Err(e) => Some((Err(e), r)),
        }
    });
    Body::from_stream(stream)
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

async fn handle_head_cas(
    State(state): State<AppState>,
    Path(target): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let caller = authorize_runner_blob_request(&state, &headers).await?;
    let sha =
        Store::normalize_sha256_hex(&target).map_err(|e| map_blob_error("normalize sha256", e))?;
    ensure_blob_readable(&state, &caller, &sha).await?;
    let info = state
        .blobs
        .head_cas(&sha)
        .await
        .map_err(|e| map_blob_error("head cas", e))?;
    let resp_headers = cas_headers(&info.content_type, info.size, &info.sha256);
    Ok((StatusCode::OK, resp_headers, Body::empty()).into_response())
}

async fn handle_get_cas(
    State(state): State<AppState>,
    Path(target): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let caller = authorize_runner_blob_request(&state, &headers).await?;
    let sha =
        Store::normalize_sha256_hex(&target).map_err(|e| map_blob_error("normalize sha256", e))?;
    ensure_blob_readable(&state, &caller, &sha).await?;

    if let Some(raw_range) = headers.get(header::RANGE) {
        let info = state
            .blobs
            .head_cas(&sha)
            .await
            .map_err(|e| map_blob_error("head cas", e))?;
        let Some((start, opt_end)) = parse_byte_range(raw_range) else {
            return Ok(range_not_satisfiable(info.size));
        };
        if info.size == 0 || start >= info.size || opt_end.is_some_and(|e| e < start) {
            return Ok(range_not_satisfiable(info.size));
        }
        let end = opt_end.unwrap_or(info.size - 1).min(info.size - 1);
        let obj = state
            .blobs
            .get_cas_range(&sha, start, end)
            .await
            .map_err(|e| map_blob_error("get cas range", e))?;
        let mut resp_headers = cas_headers(&obj.content_type, obj.content_length, &sha);
        if let Ok(cr) = HeaderValue::from_str(&format!("bytes {start}-{end}/{}", info.size)) {
            resp_headers.insert(header::CONTENT_RANGE, cr);
        }
        return Ok((
            StatusCode::PARTIAL_CONTENT,
            resp_headers,
            reader_body(obj.body),
        )
            .into_response());
    }

    let obj = state
        .blobs
        .get_cas(&sha)
        .await
        .map_err(|e| map_blob_error("get cas", e))?;
    let resp_headers = cas_headers(&obj.content_type, obj.content_length, &sha);
    Ok((StatusCode::OK, resp_headers, reader_body(obj.body)).into_response())
}

async fn handle_resolve_blob(
    State(state): State<AppState>,
    Path(target): Path<String>,
    Query(q): Query<KeyQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let caller = authorize_runner_blob_request(&state, &headers).await?;
    if q.key.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "key query parameter is required",
        ));
    }
    ensure_key_writable(&state, &caller, &target, &q.key).await?;
    let info = state
        .blobs
        .ensure_cas_for_object(&target, &q.key)
        .await
        .map_err(|e| map_blob_error("resolve cas blob", e))?;
    Ok(json_response(StatusCode::OK, &CasBlobDto::from(info)))
}

async fn handle_put_blob(
    State(state): State<AppState>,
    Path(target): Path<String>,
    Query(q): Query<PutBlobQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let caller = authorize_runner_blob_request(&state, &headers).await?;
    if q.key.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "key query parameter is required",
        ));
    }
    ensure_key_writable(&state, &caller, &target, &q.key).await?;
    let sha = Store::normalize_sha256_hex(&q.sha256)
        .map_err(|e| map_blob_error("normalize sha256", e))?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream")
        .to_owned();

    let run = run_hint_from_key(q.key.trim_start_matches('/'))
        .unwrap_or_default()
        .to_owned();
    let mut write = KeyWrite::acquire(&run, &target, &q.key).ok_or_else(key_busy)?;
    let replaced = existing_object_size(&state, &target, &q.key).await;
    let max_bytes = write.reserve(replaced);
    let quota_err = || {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "run blob quota exceeded",
        )
    };
    if max_bytes == 0 {
        return Err(quota_err());
    }

    let reader = BodyStreamReader::new(body);
    let info = state
        .blobs
        .put_verified(&target, &q.key, &sha, reader, max_bytes, &content_type)
        .await
        .map_err(|e| match e {
            BlobError::Invalid(ref m) if m.contains("body exceeds max") => quota_err(),
            e => map_blob_error("put verified blob", e),
        })?;
    write.settle(info.size, replaced);
    drop(write);
    record_upload_grant(&state, &caller, &q.key, &info.sha256).await?;
    Ok(json_response(StatusCode::CREATED, &CasBlobDto::from(info)))
}

async fn handle_delete_blob(
    State(state): State<AppState>,
    Path(target): Path<String>,
    Query(q): Query<KeyQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let caller = authorize_runner_blob_request(&state, &headers).await?;
    if q.key.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "key query parameter is required",
        ));
    }
    ensure_key_writable(&state, &caller, &target, &q.key).await?;
    let run = run_hint_from_key(q.key.trim_start_matches('/')).unwrap_or_default();
    let mut write = KeyWrite::acquire(run, &target, &q.key).ok_or_else(key_busy)?;
    let removed = existing_object_size(&state, &target, &q.key).await;
    state
        .blobs
        .delete(&target, &q.key)
        .await
        .map_err(|e| map_blob_error("delete blob", e))?;
    write.settle(0, removed);
    drop(write);
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::to_bytes;
    use axum::http::{Method, Request};
    use serde_json::json;
    use sha2::{Digest as _, Sha256};
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_db::testdb::{self, TestDb};
    use vesper_realtime::hub::Hub;
    use vesper_runner::agents::store::{CreateAgentParams, create_agent};
    use vesper_runner::agents::tokens::{
        TOKEN_KIND_POLICY, TOKEN_KIND_RUN, TOKEN_KIND_UNMANAGED, issue_token,
    };
    use vesper_runner::store::runs::{CreateRunParams, create_run, set_run_state};

    use super::*;

    struct TestEnv {
        db: TestDb,
        state: AppState,
        app: Router,
        workspace_id: uuid::Uuid,
        user_id: uuid::Uuid,
        agent_id: uuid::Uuid,
        bearer: String,
        _blob_dir: tempfile::TempDir,
    }

    async fn setup() -> Option<TestEnv> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => {
                eprintln!("skipping: {e}");
                return None;
            }
            Err(e) => panic!("{e}"),
        };
        let opts = vesper_db::seed::Options {
            user_name: "Liam".into(),
            ..Default::default()
        };
        vesper_db::seed::run(&db.pool, &opts, vesper_core::auth::hash_password)
            .await
            .expect("seed");
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("query local user")
            .expect("seeded local user");
        let agent = create_agent(
            &db.pool,
            &CreateAgentParams {
                workspace_id: user.workspace_id,
                name: "RunnerBlobTester".into(),
                handle: "runner-blob-tester".into(),
                color_index: 1,
                role: "Runner".into(),
                specialty: "CAS".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .expect("create agent");

        let mut conn = db.pool.acquire().await.expect("acquire conn");
        let (bearer, _) = issue_token(
            &mut conn,
            agent.id,
            TOKEN_KIND_UNMANAGED,
            "runner-node",
            None,
            Some(user.id),
            None,
        )
        .await
        .expect("issue token");
        drop(conn);

        let blob_dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(
            blob_dir.path(),
            vec!["artifacts".into(), "run-logs".into()],
        ));
        blobs.ensure_buckets().await.expect("ensure buckets");

        let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
        let app = vesper_http_base::assemble(state.clone(), crate::router(), Vec::new());
        Some(TestEnv {
            db,
            state,
            app,
            workspace_id: user.workspace_id,
            user_id: user.id,
            agent_id: agent.id,
            bearer,
            _blob_dir: blob_dir,
        })
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    async fn send(app: &Router, method: Method, uri: &str, auth: &str) -> StatusCode {
        app.clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::AUTHORIZATION, auth)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response")
            .status()
    }

    async fn get_sha(app: &Router, sha: &str, auth: &str) -> StatusCode {
        send(
            app,
            Method::GET,
            &format!("/api/v1/runner-nodes/blobs/{sha}"),
            auth,
        )
        .await
    }

    async fn head_sha(app: &Router, sha: &str, auth: &str) -> StatusCode {
        send(
            app,
            Method::HEAD,
            &format!("/api/v1/runner-nodes/blobs/{sha}"),
            auth,
        )
        .await
    }

    /// Uploads `payload` through the API; returns the status and its digest.
    async fn put_bytes(
        app: &Router,
        auth: &str,
        key: &str,
        payload: &[u8],
    ) -> (StatusCode, String) {
        let sha = sha256_hex(payload);
        let encoded_key: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
        let status = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(format!(
                        "/api/v1/runner-nodes/blobs/run-logs?key={encoded_key}&sha256={sha}"
                    ))
                    .header(header::AUTHORIZATION, auth)
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .body(Body::from(payload.to_vec()))
                    .expect("put req"),
            )
            .await
            .expect("put resp")
            .status();
        (status, sha)
    }

    /// Stores `payload` directly in the blob store (as a chat upload would).
    async fn store_object(env: &TestEnv, bucket: &str, key: &str, payload: &[u8]) -> String {
        env.state
            .blobs
            .put_returning_sha256(
                bucket,
                key,
                payload,
                payload.len() as u64,
                "application/octet-stream",
            )
            .await
            .expect("store object")
    }

    /// Enrolls `node_id` in the env's workspace and connects it to the lease
    /// coordinator; returns its `Bearer vrn_…` header and the live handle.
    async fn enroll_and_connect(
        env: &TestEnv,
        node_id: &str,
    ) -> (String, vesper_realtime::node_lease::NodeConnectionHandle) {
        use vesper_node_proto::{NodeAdminState, NodeDiskStats, NodePowerState};
        let minted = vesper_db::runner_nodes::mint_enrollment_token(
            &env.db.pool,
            &vesper_db::runner_nodes::MintEnrollmentTokenParams {
                workspace_id: env.workspace_id,
                created_by_user_id: Some(env.user_id),
                label: format!("{node_id} label"),
                ttl: None,
            },
        )
        .await
        .expect("mint enrollment token");
        let enrolled = vesper_db::runner_nodes::redeem_enrollment_token(
            &env.db.pool,
            &minted.plaintext_token,
            &vesper_db::runner_nodes::RedeemEnrollmentParams {
                node_id: node_id.into(),
                name: node_id.into(),
                hostname: format!("{node_id}.local"),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: vec![],
                slot_limit: 4,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: vec![],
                disk_stats: json!({}),
                sandbox_kind: "unknown".into(),
                resource_stats: serde_json::json!({}),
                version: "0.1.0".into(),
            },
        )
        .await
        .expect("redeem enrollment token");
        let handle = env
            .state
            .node_leases
            .register_node(vesper_realtime::node_lease::NodeRegistration {
                node_id: node_id.into(),
                workspace_id: env.workspace_id,
                name: node_id.into(),
                hostname: format!("{node_id}.local"),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["claude-code".into()],
                capabilities: vec![],
                slot_limit: 4,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: vec![],
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.1.0".into(),
                running_turn_ids: vec![],
                pinned_chat_id: None,
            })
            .expect("register node");
        (format!("Bearer {}", enrolled.node_token), handle)
    }

    fn turn_spec(
        env: &TestEnv,
        turn_id: &str,
        run_id: &str,
        attachment_shas: &[&str],
    ) -> vesper_node_proto::PreparedTurnSpec {
        vesper_node_proto::PreparedTurnSpec {
            turn_id: turn_id.into(),
            run_id: run_id.into(),
            workspace_id: env.workspace_id.to_string(),
            seq: 1,
            backend: "claude-code".into(),
            prompt: "hi".into(),
            attachment_digests: attachment_shas
                .iter()
                .map(|sha| vesper_node_proto::AttachmentDigest {
                    sha256: (*sha).to_owned(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    async fn running_run(
        pool: &sqlx::PgPool,
        workspace_id: uuid::Uuid,
        agent_id: uuid::Uuid,
    ) -> vesper_runner::store::models::Run {
        create_run(
            pool,
            &CreateRunParams {
                workspace_id,
                agent_id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "sonnet".into(),
                purpose: "chat".into(),
            },
        )
        .await
        .expect("create run")
        .expect("run row")
    }

    async fn run_bearer(
        pool: &sqlx::PgPool,
        agent_id: uuid::Uuid,
        run_id: uuid::Uuid,
        user_id: uuid::Uuid,
    ) -> String {
        let mut conn = pool.acquire().await.expect("acquire");
        let (tok, _) = issue_token(
            &mut conn,
            agent_id,
            TOKEN_KIND_RUN,
            "run",
            Some(run_id),
            Some(user_id),
            None,
        )
        .await
        .expect("issue run token");
        format!("Bearer {tok}")
    }

    /// Attaches the artifact object `blob_key` to a new user message of `run_id`
    /// started by a new turn; returns the turn id.
    async fn attach_to_new_turn(
        env: &TestEnv,
        run_id: uuid::Uuid,
        blob_key: &str,
        size: usize,
    ) -> uuid::Uuid {
        use vesper_runner::store::chat::{
            CreateChatAttachmentParams, CreateChatSessionParams, create_chat_attachment,
            create_chat_session,
        };
        let pool = &env.db.pool;
        let session = create_chat_session(
            pool,
            &CreateChatSessionParams {
                workspace_id: env.workspace_id,
                title: "blob scope".into(),
                created_by: env.user_id,
                agent_id: env.agent_id,
                harness: "claude-code".into(),
                model: "sonnet".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create chat")
        .expect("chat row");
        let turn = vesper_runner::store::runs::start_turn(pool, run_id, "start", "hi", None)
            .await
            .expect("start turn")
            .expect("turn row");
        let message_id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id, run_turn_id) \
             VALUES ($1, 1, 'user', 'see attached', $2, $3) RETURNING id",
        )
        .bind(session.id)
        .bind(run_id)
        .bind(turn.id)
        .fetch_one(pool)
        .await
        .expect("insert message");
        let att = create_chat_attachment(
            pool,
            &CreateChatAttachmentParams {
                workspace_id: env.workspace_id,
                user_id: env.user_id,
                filename: "notes.txt".into(),
                content_type: "text/plain".into(),
                size_bytes: size as i64,
                blob_key: blob_key.into(),
            },
        )
        .await
        .expect("create attachment")
        .expect("attachment row");
        sqlx::query("UPDATE chat_attachments SET message_id = $1 WHERE id = $2")
            .bind(message_id)
            .bind(att.id)
            .execute(pool)
            .await
            .expect("link attachment");
        turn.id
    }

    #[test]
    fn run_hint_parses_runs_prefixed_keys() {
        assert_eq!(run_hint_from_key("runs/r1/turn-001.jsonl"), Some("r1"));
        assert_eq!(run_hint_from_key("/runs/r2/turns/t.jsonl"), Some("r2"));
        assert_eq!(run_hint_from_key("runs//x"), None);
        assert_eq!(run_hint_from_key("node/cas.bin"), None);
    }

    #[tokio::test]
    async fn node_reads_are_scoped_to_its_leased_turns() {
        let Some(env) = setup().await else {
            return;
        };
        let (node_a, _ha) = enroll_and_connect(&env, "node-scope-a").await;
        let (node_b, _hb) = enroll_and_connect(&env, "node-scope-b").await;

        let attached = store_object(&env, "artifacts", "chat/a.txt", b"leased attachment").await;
        let unleased =
            store_object(&env, "artifacts", "chat/b.txt", b"other turn attachment").await;
        let missing = sha256_hex(b"never stored");

        let lease_id = env
            .state
            .node_leases
            .assign_turn(
                "node-scope-a",
                turn_spec(&env, "turn-scope-1", "run-scope-1", &[attached.as_str()]),
                45,
            )
            .await
            .expect("assign turn");

        // In scope: an attachment digest of a turn leased to this node.
        assert_eq!(get_sha(&env.app, &attached, &node_a).await, StatusCode::OK);
        assert_eq!(head_sha(&env.app, &attached, &node_a).await, StatusCode::OK);
        // Out of scope: another node, a blob no leased turn references, and a
        // missing digest all answer the same 404.
        assert_eq!(
            get_sha(&env.app, &attached, &node_b).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            head_sha(&env.app, &attached, &node_b).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_sha(&env.app, &unleased, &node_a).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_sha(&env.app, &missing, &node_a).await,
            StatusCode::NOT_FOUND
        );

        // A node reads back what it uploaded for a turn it holds; nobody else can.
        let (status, transcript) = put_bytes(
            &env.app,
            &node_a,
            "runs/run-scope-1/turn-001.jsonl",
            b"{\"type\":\"done\"}\n",
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(
            get_sha(&env.app, &transcript, &node_a).await,
            StatusCode::OK
        );
        assert_eq!(
            get_sha(&env.app, &transcript, &node_b).await,
            StatusCode::NOT_FOUND
        );

        // Writes are scoped too: no key of a run the node doesn't hold, and
        // nothing outside `run-logs/runs/{run}/`.
        let (status, _) = put_bytes(
            &env.app,
            &node_b,
            "runs/run-scope-1/turn-001.jsonl",
            b"hijack",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = put_bytes(&env.app, &node_a, "runs/run-scope-1/../x", b"dots").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            send(
                &env.app,
                Method::PUT,
                "/api/v1/runner-nodes/blobs/artifacts?key=chat%2Fa.txt&sha256=00",
                &node_a
            )
            .await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(
                &env.app,
                Method::DELETE,
                "/api/v1/runner-nodes/blobs/artifacts?key=chat%2Fa.txt",
                &node_a
            )
            .await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(
                &env.app,
                Method::GET,
                "/api/v1/runner-nodes/blobs/artifacts/resolve?key=chat%2Fa.txt",
                &node_a
            )
            .await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(
                &env.app,
                Method::DELETE,
                "/api/v1/runner-nodes/blobs/run-logs?key=runs%2Frun-scope-1%2Fturn-001.jsonl",
                &node_b
            )
            .await,
            StatusCode::NOT_FOUND
        );
        assert!(env.state.blobs.get("artifacts", "chat/a.txt").await.is_ok());

        // Once the turn settles, its blobs leave the node's scope.
        env.state
            .node_leases
            .handle_turn_complete(
                None,
                vesper_realtime::node_lease::CompleteNodeTurnInput {
                    node_id: "node-scope-a".into(),
                    turn_id: "turn-scope-1".into(),
                    run_id: "run-scope-1".into(),
                    lease_id,
                    session_id: None,
                    exit_code: Some(0),
                    usage: Default::default(),
                    final_text: String::new(),
                    checkpoint_branch: None,
                    error: None,
                },
            )
            .expect("complete turn");
        assert_eq!(
            get_sha(&env.app, &attached, &node_a).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_sha(&env.app, &transcript, &node_a).await,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn node_with_reconciled_lease_reads_turn_attachments_from_db() {
        let Some(env) = setup().await else {
            return;
        };
        let payload = b"attachment hydrated after a control-plane restart";
        let sha = store_object(&env, "artifacts", "chat/reconciled.txt", payload).await;
        let run = running_run(&env.db.pool, env.workspace_id, env.agent_id).await;
        let turn_id = attach_to_new_turn(&env, run.id, "chat/reconciled.txt", payload.len()).await;

        let (node, _h) = enroll_and_connect(&env, "node-reconciled").await;
        assert_eq!(get_sha(&env.app, &sha, &node).await, StatusCode::NOT_FOUND);

        // A node merely claiming the turn in a heartbeat gains nothing.
        env.state
            .node_leases
            .handle_heartbeat(vesper_realtime::node_lease::NodeHeartbeatInput {
                node_id: "node-reconciled".into(),
                active_slots: 1,
                slot_limit: 4,
                power_state: vesper_node_proto::NodePowerState::Ac,
                ac_only: false,
                disk_stats: Default::default(),
                resources: Default::default(),
                running_turn_ids: vec![turn_id.to_string()],
                tailscale_addrs: vec![],
                capabilities: vec![],
            })
            .expect("heartbeat");
        assert_eq!(get_sha(&env.app, &sha, &node).await, StatusCode::NOT_FOUND);

        // A lease re-adopted after the server verified it against the turn
        // row (as the WS session does on reconnect) grants the turn's blobs.
        let rejected = env.state.node_leases.adopt_leases(
            "node-reconciled",
            vec![vesper_realtime::node_lease::AdoptableLease {
                turn_id: turn_id.to_string(),
                lease_id: "lease-reconciled".into(),
                run_id: run.id.to_string(),
                chat_id: None,
                workspace_id: env.workspace_id,
            }],
        );
        assert!(rejected.is_empty());
        assert_eq!(get_sha(&env.app, &sha, &node).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn run_token_reads_only_its_own_runs_blobs() {
        let Some(env) = setup().await else {
            return;
        };
        let pool = &env.db.pool;
        let run_a = running_run(pool, env.workspace_id, env.agent_id).await;
        let run_a2 = running_run(pool, env.workspace_id, env.agent_id).await;
        let auth_a = run_bearer(pool, env.agent_id, run_a.id, env.user_id).await;
        let auth_a2 = run_bearer(pool, env.agent_id, run_a2.id, env.user_id).await;

        // Another workspace with its own agent and run.
        let other_ws: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('blob-other', 'blob-other') RETURNING id",
        )
        .fetch_one(pool)
        .await
        .expect("insert workspace");
        let other_agent = create_agent(
            pool,
            &CreateAgentParams {
                workspace_id: other_ws,
                name: "OtherRunner".into(),
                handle: "other-runner".into(),
                color_index: 2,
                role: "Runner".into(),
                specialty: "CAS".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .expect("create other agent");
        let run_other = running_run(pool, other_ws, other_agent.id).await;
        let auth_other = run_bearer(pool, other_agent.id, run_other.id, env.user_id).await;

        // Each run reads back its own upload (200), never another's (404).
        let (status, own) = put_bytes(
            &env.app,
            &auth_a,
            &format!("runs/{}/out.bin", run_a.id),
            b"run a output",
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(get_sha(&env.app, &own, &auth_a).await, StatusCode::OK);
        assert_eq!(head_sha(&env.app, &own, &auth_a).await, StatusCode::OK);
        assert_eq!(
            get_sha(&env.app, &own, &auth_a2).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_sha(&env.app, &own, &auth_other).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            head_sha(&env.app, &own, &auth_other).await,
            StatusCode::NOT_FOUND
        );

        // A run token can't write under another run's prefix.
        let (status, _) = put_bytes(
            &env.app,
            &auth_a2,
            &format!("runs/{}/out.bin", run_a.id),
            b"overwrite",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, foreign) = put_bytes(
            &env.app,
            &auth_other,
            &format!("runs/{}/out.bin", run_other.id),
            b"other workspace output",
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(
            get_sha(&env.app, &foreign, &auth_other).await,
            StatusCode::OK
        );
        assert_eq!(
            get_sha(&env.app, &foreign, &auth_a).await,
            StatusCode::NOT_FOUND
        );
        // A run-less agent token of workspace A can't see workspace B's blob either.
        let agent_auth = format!("Bearer {}", env.bearer);
        assert_eq!(
            get_sha(&env.app, &foreign, &agent_auth).await,
            StatusCode::NOT_FOUND
        );

        // A chat attachment on the run's own message is readable by that run only.
        let payload = b"attached to run a";
        let attached = store_object(&env, "artifacts", "chat/run-a.txt", payload).await;
        attach_to_new_turn(&env, run_a.id, "chat/run-a.txt", payload.len()).await;
        assert_eq!(get_sha(&env.app, &attached, &auth_a).await, StatusCode::OK);
        assert_eq!(
            get_sha(&env.app, &attached, &auth_a2).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_sha(&env.app, &attached, &auth_other).await,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn auth_rejects_unauthenticated_invalid_and_completed_run_tokens() {
        let Some(env) = setup().await else {
            return;
        };
        let dummy_sha = "a".repeat(64);
        let uri = format!("/api/v1/runner-nodes/blobs/{dummy_sha}");

        // 1. Missing Authorization header -> 401.
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 2. Invalid bearer token -> 401.
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, "Bearer vsp_not_a_valid_token")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 3. Policy-only token -> 401.
        let run = create_run(
            &env.db.pool,
            &CreateRunParams {
                workspace_id: env.workspace_id,
                agent_id: env.agent_id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "sonnet".into(),
                purpose: "chat".into(),
            },
        )
        .await
        .expect("create run")
        .expect("run row");

        let mut conn = env.db.pool.acquire().await.expect("acquire");
        let (policy_tok, _) = issue_token(
            &mut conn,
            env.agent_id,
            TOKEN_KIND_POLICY,
            "policy-only",
            Some(run.id),
            Some(env.user_id),
            None,
        )
        .await
        .expect("issue policy token");
        let (run_tok, _) = issue_token(
            &mut conn,
            env.agent_id,
            TOKEN_KIND_RUN,
            "active-run",
            Some(run.id),
            Some(env.user_id),
            None,
        )
        .await
        .expect("issue run token");
        drop(conn);

        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("Bearer {policy_tok}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 4. Active run token is accepted (returns 404 for missing CAS digest).
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("bEaReR  {run_tok} "))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // 5. Once run completes, run token is rejected with 401.
        set_run_state(&env.db.pool, run.id, "completed", None, Some("done"))
            .await
            .expect("complete run");
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("Bearer {run_tok}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn streaming_put_head_get_range_resolve_and_delete_round_trip() {
        let Some(env) = setup().await else {
            return;
        };
        let run = running_run(&env.db.pool, env.workspace_id, env.agent_id).await;
        let auth = run_bearer(&env.db.pool, env.agent_id, run.id, env.user_id).await;
        let key = format!("runs%2F{}%2Fturn-1.txt", run.id);

        let chunks: Vec<Bytes> = vec![
            Bytes::from_static(b"0123456789"),
            Bytes::from_static(b"abcdefghij"),
            Bytes::from_static(b"KLMNOPQRST"),
        ];
        let full_payload = b"0123456789abcdefghijKLMNOPQRST";
        let sha = sha256_hex(full_payload);

        let stream = futures_util::stream::iter(chunks.into_iter().map(Ok::<Bytes, io::Error>));
        let put_uri = format!("/api/v1/runner-nodes/blobs/run-logs?key={key}&sha256={sha}");
        let put_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(&put_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .body(Body::from_stream(stream))
                    .expect("put req"),
            )
            .await
            .expect("put resp");
        assert_eq!(put_resp.status(), StatusCode::CREATED);
        let put_dto: CasBlobDto = serde_json::from_slice(
            &to_bytes(put_resp.into_body(), 16 * 1024)
                .await
                .expect("put body"),
        )
        .expect("put json");
        assert_eq!(
            put_dto,
            CasBlobDto {
                sha256: sha.clone(),
                content_type: "text/plain; charset=utf-8".into(),
                size: 30,
            }
        );

        // HEAD by SHA-256.
        let cas_uri = format!("/api/v1/runner-nodes/blobs/{sha}");
        let head_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("head req"),
            )
            .await
            .expect("head resp");
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert_eq!(
            head_resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(
            head_resp
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("30")
        );
        assert_eq!(
            head_resp
                .headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some(format!("\"{sha}\"").as_str())
        );
        assert_eq!(
            head_resp
                .headers()
                .get(header::ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok()),
            Some("bytes")
        );
        assert!(
            to_bytes(head_resp.into_body(), 1024)
                .await
                .expect("head body")
                .is_empty()
        );

        // Full GET by SHA-256.
        let get_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("get req"),
            )
            .await
            .expect("get resp");
        assert_eq!(get_resp.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(get_resp.into_body(), 16 * 1024)
                .await
                .expect("get body")
                .as_ref(),
            full_payload
        );

        // Partial GET Range (206).
        let range_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::RANGE, "bytes=10-19")
                    .body(Body::empty())
                    .expect("range req"),
            )
            .await
            .expect("range resp");
        assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            range_resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 10-19/30")
        );
        assert_eq!(
            range_resp
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("10")
        );
        assert_eq!(
            to_bytes(range_resp.into_body(), 16 * 1024)
                .await
                .expect("range body")
                .as_ref(),
            b"abcdefghij"
        );

        // Open-ended Range (bytes=25-).
        let tail_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::RANGE, "bytes=25-")
                    .body(Body::empty())
                    .expect("tail range req"),
            )
            .await
            .expect("tail range resp");
        assert_eq!(tail_resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            tail_resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 25-29/30")
        );
        assert_eq!(
            to_bytes(tail_resp.into_body(), 16 * 1024)
                .await
                .expect("tail body")
                .as_ref(),
            b"PQRST"
        );

        // Out-of-bounds Range -> 416.
        let bad_range_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::RANGE, "bytes=30-40")
                    .body(Body::empty())
                    .expect("416 req"),
            )
            .await
            .expect("416 resp");
        assert_eq!(bad_range_resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            bad_range_resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes */30")
        );

        // Resolve bucket+key -> CasBlobDto.
        let resolve_uri = format!("/api/v1/runner-nodes/blobs/run-logs/resolve?key={key}");
        let resolve_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&resolve_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("resolve req"),
            )
            .await
            .expect("resolve resp");
        assert_eq!(resolve_resp.status(), StatusCode::OK);
        let resolved: CasBlobDto = serde_json::from_slice(
            &to_bytes(resolve_resp.into_body(), 16 * 1024)
                .await
                .expect("resolve body"),
        )
        .expect("resolve json");
        assert_eq!(resolved, put_dto);

        // DELETE bucket+key -> 204 No Content, subsequent resolve -> 404.
        let del_uri = format!("/api/v1/runner-nodes/blobs/run-logs?key={key}");
        let del_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(&del_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("del req"),
            )
            .await
            .expect("del resp");
        assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

        let after_del = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&resolve_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("resolve after del"),
            )
            .await
            .expect("resolve after del resp");
        assert_eq!(after_del.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn corrupted_put_stream_rejected_with_400_and_nothing_persisted() {
        let Some(env) = setup().await else {
            return;
        };
        let run = running_run(&env.db.pool, env.workspace_id, env.agent_id).await;
        let auth = run_bearer(&env.db.pool, env.agent_id, run.id, env.user_id).await;

        let expected_sha = sha256_hex(b"expected-clean-stream");
        let corrupted_bytes = b"corrupted-wire-stream";
        let corrupted_sha = sha256_hex(corrupted_bytes);

        let stream = futures_util::stream::iter(vec![
            Ok::<Bytes, io::Error>(Bytes::from_static(b"corrupted-")),
            Ok::<Bytes, io::Error>(Bytes::from_static(b"wire-stream")),
        ]);
        let put_uri = format!(
            "/api/v1/runner-nodes/blobs/run-logs?key=runs%2F{}%2Fcorrupt.bin&sha256={expected_sha}",
            run.id
        );
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(&put_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::from_stream(stream))
                    .expect("put req"),
            )
            .await
            .expect("put resp");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        assert!(matches!(
            env.state
                .blobs
                .get("run-logs", &format!("runs/{}/corrupt.bin", run.id))
                .await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            env.state.blobs.head_cas(&expected_sha).await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            env.state.blobs.head_cas(&corrupted_sha).await,
            Err(BlobError::NotFound)
        ));
    }

    #[tokio::test]
    async fn enrolled_vrn_node_token_streams_cas_blobs_until_revoked() {
        let Some(env) = setup().await else {
            return;
        };
        let (auth, _handle) = enroll_and_connect(&env, "node-cas-1").await;
        // Reads are scoped to leased turns, so the node holds one while it
        // uploads and reads back.
        env.state
            .node_leases
            .assign_turn(
                "node-cas-1",
                turn_spec(&env, "turn-cas-1", "run-cas-1", &[]),
                45,
            )
            .await
            .expect("assign turn");

        let payload = b"vrn-authenticated-cas-blob";
        let sha = sha256_hex(payload);
        let put_uri = format!(
            "/api/v1/runner-nodes/blobs/run-logs?key=runs%2Frun-cas-1%2Fcas.bin&sha256={sha}"
        );
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(&put_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .body(Body::from(&payload[..]))
                    .expect("put req"),
            )
            .await
            .expect("put resp");
        assert_eq!(resp.status(), StatusCode::CREATED);

        let get_uri = format!("/api/v1/runner-nodes/blobs/{sha}");
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&get_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("get req"),
            )
            .await
            .expect("get resp");
        assert_eq!(resp.status(), StatusCode::OK);

        vesper_db::runner_nodes::revoke_runner_node(&env.db.pool, env.workspace_id, "node-cas-1")
            .await
            .expect("revoke runner node");

        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&get_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("revoked get req"),
            )
            .await
            .expect("revoked get resp");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn transcript_seq_parses_turn_keys() {
        assert_eq!(transcript_seq("runs/r/turn-003.jsonl"), Some(3));
        assert_eq!(transcript_seq("/runs/r/turn-12.jsonl"), Some(12));
        assert_eq!(transcript_seq("runs/r/notes.txt"), None);
        assert_eq!(transcript_seq("runs/r/turn-x.jsonl"), None);
    }

    #[test]
    fn key_write_is_exclusive_and_releases_its_reservation_on_drop() {
        let run = "run-keywrite-test";
        let used = || run_quota_ledger().used.get(run).copied().unwrap_or(0);
        let mut w = KeyWrite::acquire(run, "run-logs", "runs/r/a.jsonl").expect("free key");
        assert!(KeyWrite::acquire(run, "run-logs", "/runs/r/a.jsonl").is_none());
        assert!(w.reserve(0) > 0);
        assert!(used() > 0);
        // Dropped unsettled (an error or an aborted upload): nothing stays.
        drop(w);
        assert_eq!(used(), 0);
        let mut w = KeyWrite::acquire(run, "run-logs", "runs/r/a.jsonl").expect("released");
        w.reserve(0);
        w.settle(10, 0);
        drop(w);
        assert_eq!(used(), 10);
        // An overwrite replaces the old size once.
        let mut w = KeyWrite::acquire(run, "run-logs", "runs/r/a.jsonl").expect("released");
        w.reserve(10);
        w.settle(4, 10);
        drop(w);
        assert_eq!(used(), 4);
    }

    #[test]
    fn transcript_turn_ref_parses_turn_id_keys() {
        let id = Uuid::new_v4();
        assert_eq!(
            transcript_turn_ref(&format!("runs/r/turns/{id}.jsonl")),
            Some(Some(id))
        );
        assert_eq!(transcript_turn_ref("runs/r/turns/nope.jsonl"), Some(None));
        assert_eq!(transcript_turn_ref("runs/r/turns/a/b.jsonl"), Some(None));
        assert_eq!(transcript_turn_ref("runs/r/turn-003.jsonl"), None);
        assert_eq!(transcript_turn_ref("runs/r/notes.txt"), None);
    }

    #[test]
    fn image_slots_are_scoped_to_their_turn() {
        let id = Uuid::new_v4();
        let max = vesper_node_proto::MAX_IMAGE_SLOTS;
        assert_eq!(
            transcript_turn_ref(&format!("runs/r/turns/{id}.image-0")),
            Some(Some(id))
        );
        assert_eq!(
            transcript_turn_ref(&format!("runs/r/turns/{id}.image-{}", max - 1)),
            Some(Some(id))
        );
        // Out-of-range, signed or empty slots name no turn, so they're refused.
        for slot in [max.to_string(), "+1".into(), String::new()] {
            assert_eq!(
                transcript_turn_ref(&format!("runs/r/turns/{id}.image-{slot}")),
                Some(None),
                "slot {slot:?}"
            );
        }
    }

    #[tokio::test]
    async fn put_enforces_exact_bucket_and_per_run_quota() {
        let Some(env) = setup().await else {
            return;
        };
        let run = running_run(&env.db.pool, env.workspace_id, env.agent_id).await;
        // Leave the run 20 bytes of quota by charging it the rest up front.
        // The ledger is per run, so tests sharing a `cargo test` process keep
        // their own quota (a process-wide env var would shrink theirs too).
        run_quota_ledger()
            .used
            .insert(run.id.to_string(), run_blob_quota_bytes() - 20);
        let auth = run_bearer(&env.db.pool, env.agent_id, run.id, env.user_id).await;
        let key = |n: u32| format!("runs/{}/extra-{n}.bin", run.id);
        let payload = [7u8; 15];

        let (st, sha) = put_bytes(&env.app, &auth, &key(1), &payload).await;
        assert_eq!(st, StatusCode::CREATED);
        // A second 15-byte object would take the run to 30 > 20.
        let (st, _) = put_bytes(&env.app, &auth, &key(2), &payload).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
        // Replacing the existing key does not double count.
        let (st, _) = put_bytes(&env.app, &auth, &key(1), &payload).await;
        assert_eq!(st, StatusCode::CREATED);

        // Whitespace-padded bucket names are not the writable bucket.
        let encoded: String = url::form_urlencoded::byte_serialize(key(3).as_bytes()).collect();
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(format!(
                        "/api/v1/runner-nodes/blobs/run-logs%20?key={encoded}&sha256={sha}"
                    ))
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::from(payload.to_vec()))
                    .expect("put req"),
            )
            .await
            .expect("put resp");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}
