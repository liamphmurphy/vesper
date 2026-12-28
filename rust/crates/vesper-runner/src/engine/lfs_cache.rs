//! Host-side strictly-downward Git LFS pull-through cache and read-only Batch
//! API proxy served at `http://git.vesper.internal`.
//!
//! Security invariants:
//! - Guest `POST /github/{owner}/{repo}.git/info/lfs/objects/batch` ONLY
//!   accepts `operation == "download"`; `"upload"` (or any other operation) is
//!   rejected with `403 Forbidden`.
//! - Guest `Authorization` headers are stripped; upstream batch calls use the
//!   host's `GH_TOKEN` (`Basic x-access-token:<token>`).
//! - Returned `actions.download.href` URLs are rewritten to
//!   `http://git.vesper.internal/lfs-cache/{owner}/{repo}/{oid}` and all
//!   upstream CDN headers/tokens (`actions.download.header`) are stripped.
//! - Cached objects at `<StateDir>/cache/lfs/<aa>/<bb>/<oid>` are ONLY served
//!   after verifying an active `(mirror_key, auth_fp, oid)` download grant
//!   issued by an upstream batch check with the caller's exact token
//!   fingerprint (`auth_fingerprint`), preventing cross-token private-repo
//!   cache leaks.
//! - Every downloaded object is streamed to a `0600` temp file while hashing
//!   SHA-256 and verified against `oid` (and `MAX_LFS_OBJECT_BYTES`) before
//!   atomic rename into the cache.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use axum::body::Body;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use http::{HeaderMap, HeaderValue, StatusCode};
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
use vesper_core::lfs::{MAX_LFS_OBJECT_BYTES, is_valid_lfs_oid};

use super::disk::disk_usage;
use crate::microvm::{CACHE_KIND_LFS, CacheBucketStats, INTERNAL_GIT_HOST};

/// Max JSON request body accepted on `POST .../info/lfs/objects/batch` (2 MiB).
pub(crate) const MAX_LFS_BATCH_REQUEST_BYTES: usize = 2 << 20;

/// Max JSON response body read from upstream LFS Batch API (8 MiB).
const MAX_LFS_BATCH_RESPONSE_BYTES: usize = 8 << 20;

/// Max objects allowed in a single LFS Batch request.
const MAX_LFS_BATCH_OBJECTS: usize = 1000;

/// Default TTL for an authorized `(mirror_key, auth_fp, oid)` download grant.
const DEFAULT_GRANT_TTL: Duration = Duration::from_secs(15 * 60);

/// Hard upper bound on a grant TTL even if upstream advertises a longer expiry.
const MAX_GRANT_TTL: Duration = Duration::from_secs(60 * 60);

/// Throttle mtime bumps on immutable LFS cache hits (6 hours).
const LFS_HIT_TOUCH_INTERVAL: Duration = Duration::from_secs(6 * 3600);

const LFS_MEDIA_TYPE: &str = "application/vnd.git-lfs+json";

/// Authorized upstream download descriptor recorded when a caller's token
/// passes upstream `POST .../info/lfs/objects/batch`.
#[derive(Clone)]
pub struct LfsDownloadGrant {
    pub href: String,
    pub headers: BTreeMap<String, String>,
    pub expected_size: u64,
    pub expires_at: Instant,
}

#[derive(Debug, Clone)]
struct LfsDiskEntry {
    oid: String,
    path: PathBuf,
    allocated_bytes: u64,
    last_access: SystemTime,
}

/// Content-addressed host Git LFS pull-through cache rooted at
/// `<StateDir>/cache/lfs/`.
pub struct LfsCacheStore {
    root: PathBuf,
    hits: AtomicI64,
    misses: AtomicI64,
    /// Per-`(mirror_key, auth_fp, oid)` download grants proving THIS caller's
    /// token was authorized by upstream GitHub for this object.
    grants: StdMutex<HashMap<(String, String, String), LfsDownloadGrant>>,
    /// Serializes concurrent cache-miss downloads of the same `oid`.
    inflight: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl LfsCacheStore {
    /// Creates an LFS object cache rooted at `root` (`<cache_dir>/lfs`).
    pub fn new(root: PathBuf) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&root);
        Arc::new(Self {
            root,
            hits: AtomicI64::new(0),
            misses: AtomicI64::new(0),
            grants: StdMutex::new(HashMap::new()),
            inflight: StdMutex::new(HashMap::new()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves `<root>/<oid[0..2]>/<oid[2..4]>/<oid>` for a valid 64-hex OID.
    pub fn object_path(&self, oid: &str) -> Option<PathBuf> {
        if !is_valid_lfs_oid(oid) {
            return None;
        }
        Some(self.root.join(&oid[0..2]).join(&oid[2..4]).join(oid))
    }

    fn inflight_lock(&self, oid: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() > 2048 {
            guard.retain(|_, v| Arc::strong_count(v) > 1);
        }
        Arc::clone(
            guard
                .entry(oid.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Records an upstream-authorized download grant for `(mirror_key, auth_fp, oid)`.
    pub fn record_grant(
        &self,
        mirror_key: &str,
        auth_fp: &str,
        oid: &str,
        grant: LfsDownloadGrant,
    ) {
        let mut guard = self.grants.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() > 4096 {
            let now = Instant::now();
            guard.retain(|_, g| g.expires_at > now);
        }
        guard.insert(
            (mirror_key.to_string(), auth_fp.to_string(), oid.to_string()),
            grant,
        );
    }

    /// Returns a non-expired grant for `(mirror_key, auth_fp, oid)` if present.
    pub fn lookup_grant(
        &self,
        mirror_key: &str,
        auth_fp: &str,
        oid: &str,
    ) -> Option<LfsDownloadGrant> {
        let guard = self.grants.lock().unwrap_or_else(|e| e.into_inner());
        let grant = guard.get(&(mirror_key.to_string(), auth_fp.to_string(), oid.to_string()))?;
        if grant.expires_at <= Instant::now() {
            return None;
        }
        Some(grant.clone())
    }

    /// Computes live disk usage and hit/miss counters for the LFS cache bucket.
    pub fn stats(&self) -> CacheBucketStats {
        let entries = self.list_objects();
        let mut bytes: i64 = 0;
        for e in &entries {
            bytes = bytes.saturating_add(i64::try_from(e.allocated_bytes).unwrap_or(i64::MAX));
        }
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits.saturating_add(misses);
        let hit_rate = if total > 0 {
            hits as f64 / total as f64
        } else {
            0.0
        };
        CacheBucketStats {
            kind: CACHE_KIND_LFS.to_string(),
            bytes,
            objects: entries.len(),
            hits,
            misses,
            hit_rate,
            route_path: format!("http://{INTERNAL_GIT_HOST}/lfs-cache/"),
        }
    }

    /// Deletes every cached LFS object under `self.root`.
    pub fn prune_all(&self) -> io::Result<(i64, usize)> {
        let entries = self.list_objects();
        let mut freed: i64 = 0;
        let mut removed: usize = 0;
        for e in entries {
            if std::fs::remove_file(&e.path).is_ok() {
                freed = freed.saturating_add(i64::try_from(e.allocated_bytes).unwrap_or(i64::MAX));
                removed += 1;
            }
        }
        prune_empty_lfs_parents(&self.root);
        Ok((freed, removed))
    }

    /// Evicts cached LFS objects older than `max_age` (when non-zero), then
    /// least-recently-used objects until total bytes are at or below `max_bytes`.
    pub fn prune_lru(&self, max_age: Duration, max_bytes: u64) -> io::Result<(i64, usize)> {
        if max_age.is_zero() && max_bytes == 0 {
            return Ok((0, 0));
        }
        let now = SystemTime::now();
        let entries = self.list_objects();
        let mut freed: i64 = 0;
        let mut removed: usize = 0;
        let mut remaining: Vec<LfsDiskEntry> = Vec::with_capacity(entries.len());
        let mut remaining_bytes: u64 = 0;

        for e in entries {
            let age = now.duration_since(e.last_access).unwrap_or(Duration::ZERO);
            if !max_age.is_zero() && age > max_age && std::fs::remove_file(&e.path).is_ok() {
                freed = freed.saturating_add(i64::try_from(e.allocated_bytes).unwrap_or(i64::MAX));
                removed += 1;
                continue;
            }
            remaining_bytes = remaining_bytes.saturating_add(e.allocated_bytes);
            remaining.push(e);
        }

        if max_bytes > 0 && remaining_bytes > max_bytes {
            remaining.sort_by(|a, b| a.last_access.cmp(&b.last_access).then(a.oid.cmp(&b.oid)));
            for e in remaining {
                if remaining_bytes <= max_bytes {
                    break;
                }
                if std::fs::remove_file(&e.path).is_ok() {
                    freed =
                        freed.saturating_add(i64::try_from(e.allocated_bytes).unwrap_or(i64::MAX));
                    remaining_bytes = remaining_bytes.saturating_sub(e.allocated_bytes);
                    removed += 1;
                }
            }
        }
        prune_empty_lfs_parents(&self.root);
        Ok((freed, removed))
    }

    fn list_objects(&self) -> Vec<LfsDiskEntry> {
        let mut out = Vec::new();
        let Ok(l1s) = std::fs::read_dir(&self.root) else {
            return out;
        };
        for l1 in l1s.flatten() {
            let l1_path = l1.path();
            if !l1_path.is_dir() {
                continue;
            }
            let Ok(l2s) = std::fs::read_dir(&l1_path) else {
                continue;
            };
            for l2 in l2s.flatten() {
                let l2_path = l2.path();
                if !l2_path.is_dir() {
                    continue;
                }
                let Ok(files) = std::fs::read_dir(&l2_path) else {
                    continue;
                };
                for f in files.flatten() {
                    let path = f.path();
                    if !path.is_file() {
                        continue;
                    }
                    let oid = f.file_name().to_string_lossy().into_owned();
                    if !is_valid_lfs_oid(&oid) {
                        continue;
                    }
                    let usage = disk_usage(&path).unwrap_or_default();
                    let last_access = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    out.push(LfsDiskEntry {
                        oid,
                        path,
                        allocated_bytes: usage.allocated_bytes.max(usage.apparent_bytes),
                        last_access,
                    });
                }
            }
        }
        out
    }

    /// Serves a cached LFS object (or pulls through from upstream on cache miss)
    /// strictly after verifying an active `(mirror_key, auth_fp, oid)` grant.
    pub(crate) async fn serve_cached_or_fetch(
        &self,
        client: &reqwest::Client,
        mirror_key: &str,
        auth_fp: &str,
        oid: &str,
        has_auth: bool,
    ) -> Response {
        let Some(obj_path) = self.object_path(oid) else {
            return (
                StatusCode::BAD_REQUEST,
                "vesper git proxy: invalid LFS object id\n",
            )
                .into_response();
        };

        let Some(grant) = self.lookup_grant(mirror_key, auth_fp, oid) else {
            let status = if has_auth {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNAUTHORIZED
            };
            return (status, "vesper git proxy: unauthorized LFS object access\n").into_response();
        };

        if let Some(resp) = self.try_serve_local(&obj_path, true).await {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return resp;
        }

        let lock = self.inflight_lock(oid);
        let _guard = lock.lock().await;

        if let Some(resp) = self.try_serve_local(&obj_path, true).await {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return resp;
        }

        self.misses.fetch_add(1, Ordering::Relaxed);
        if let Err(resp) = self
            .fetch_and_verify_into_cache(client, &grant, oid, &obj_path)
            .await
        {
            return resp;
        }

        match self.try_serve_local(&obj_path, false).await {
            Some(resp) => resp,
            None => (
                StatusCode::BAD_GATEWAY,
                "vesper git proxy: failed to read cached LFS object\n",
            )
                .into_response(),
        }
    }

    async fn try_serve_local(&self, obj_path: &Path, hit: bool) -> Option<Response> {
        let meta = tokio::fs::metadata(obj_path).await.ok()?;
        if !meta.is_file() {
            return None;
        }
        if hit {
            maybe_touch_mtime(obj_path, meta.modified().ok());
        }
        let file = tokio::fs::File::open(obj_path).await.ok()?;
        let stream = tokio_util::io::ReaderStream::new(file);
        Response::builder()
            .status(StatusCode::OK)
            .header(http::header::CONTENT_TYPE, "application/octet-stream")
            .header(http::header::CONTENT_LENGTH, meta.len().to_string())
            .header("x-vesper-cache", if hit { "HIT" } else { "MISS" })
            .body(Body::from_stream(stream))
            .ok()
    }

    async fn fetch_and_verify_into_cache(
        &self,
        client: &reqwest::Client,
        grant: &LfsDownloadGrant,
        oid: &str,
        dst_path: &Path,
    ) -> Result<(), Response> {
        let mut rb = client.get(&grant.href);
        for (k, v) in &grant.headers {
            if let (Ok(name), Ok(val)) = (
                http::header::HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                rb = rb.header(name, val);
            }
        }
        let resp = rb.send().await.map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "vesper git proxy: upstream LFS download failed\n",
            )
                .into_response()
        })?;
        if !resp.status().is_success() {
            return Err((
                resp.status(),
                "vesper git proxy: upstream LFS object error\n",
            )
                .into_response());
        }

        let parent = dst_path.parent().ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "vesper git proxy: invalid LFS cache path\n",
            )
                .into_response()
        })?;
        tokio::fs::create_dir_all(parent).await.map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "vesper git proxy: failed to prepare LFS cache dir\n",
            )
                .into_response()
        })?;

        let suffix: u64 = rand::rng().random();
        let tmp_path = parent.join(format!(".tmp-{oid}-{suffix:016x}"));
        let std_file = open_private_temp(&tmp_path).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "vesper git proxy: failed to open LFS cache temp file\n",
            )
                .into_response()
        })?;
        let mut file = tokio::fs::File::from_std(std_file);
        let mut hasher = Sha256::new();
        let mut written: u64 = 0;
        let max_bytes = if grant.expected_size > 0 {
            grant.expected_size.min(MAX_LFS_OBJECT_BYTES)
        } else {
            MAX_LFS_OBJECT_BYTES
        };

        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(_) => {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err((
                        StatusCode::BAD_GATEWAY,
                        "vesper git proxy: interrupted upstream LFS download\n",
                    )
                        .into_response());
                }
            };
            written = written.saturating_add(chunk.len() as u64);
            if written > max_bytes {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err((
                    StatusCode::BAD_GATEWAY,
                    "vesper git proxy: LFS object exceeds size limit\n",
                )
                    .into_response());
            }
            hasher.update(&chunk);
            if file.write_all(&chunk).await.is_err() {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "vesper git proxy: failed to write LFS cache temp file\n",
                )
                    .into_response());
            }
        }
        if file.flush().await.is_err() {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "vesper git proxy: failed to flush LFS cache temp file\n",
            )
                .into_response());
        }
        drop(file);

        let actual_oid = hex::encode(hasher.finalize());
        if actual_oid != oid || (grant.expected_size > 0 && written != grant.expected_size) {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err((
                StatusCode::BAD_GATEWAY,
                "vesper git proxy: LFS object SHA-256 verification failed\n",
            )
                .into_response());
        }

        if tokio::fs::rename(&tmp_path, dst_path).await.is_err() {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "vesper git proxy: failed to commit LFS cache object\n",
            )
                .into_response());
        }
        Ok(())
    }
}

fn open_private_temp(path: &Path) -> io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn maybe_touch_mtime(path: &Path, modified: Option<SystemTime>) {
    let stale = modified
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_none_or(|age| age >= LFS_HIT_TOUCH_INTERVAL);
    if !stale {
        return;
    }
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn prune_empty_lfs_parents(root: &Path) {
    let Ok(l1s) = std::fs::read_dir(root) else {
        return;
    };
    for l1 in l1s.flatten() {
        let l1_path = l1.path();
        if !l1_path.is_dir() {
            continue;
        }
        if let Ok(l2s) = std::fs::read_dir(&l1_path) {
            for l2 in l2s.flatten() {
                let l2_path = l2.path();
                if l2_path.is_dir() {
                    let _ = std::fs::remove_dir(&l2_path);
                }
            }
        }
        let _ = std::fs::remove_dir(&l1_path);
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct LfsBatchObjectReq {
    oid: String,
    size: u64,
}

#[derive(Debug, Deserialize, Serialize)]
struct LfsBatchRequest {
    operation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    transfers: Vec<String>,
    #[serde(default)]
    objects: Vec<LfsBatchObjectReq>,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    git_ref: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hash_algo: Option<String>,
}

/// Handles `POST /github/{owner}/{repo}[.git]/info/lfs/objects/batch` strictly
/// read-only (`operation == "download"` only), authenticating upstream with
/// `auth_header`, recording per-`(mirror_key, auth_fp, oid)` download grants,
/// rewriting `actions.download.href` to `http://git.vesper.internal/lfs-cache/...`,
/// and stripping upstream CDN headers/tokens.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_lfs_batch_proxy(
    client: &reqwest::Client,
    upstream_base: &url::Url,
    target_host: &HeaderValue,
    auth_header: Option<&HeaderValue>,
    lfs_cache: &LfsCacheStore,
    mirror_key: &str,
    auth_fp: &str,
    owner: &str,
    bare_repo: &str,
    body_bytes: bytes::Bytes,
) -> Response {
    let Ok(parsed) = serde_json::from_slice::<LfsBatchRequest>(&body_bytes) else {
        return (
            StatusCode::BAD_REQUEST,
            "vesper git proxy: invalid LFS batch request\n",
        )
            .into_response();
    };
    if parsed.operation != "download" {
        return (
            StatusCode::FORBIDDEN,
            "vesper git proxy: LFS upload disabled from microVM (host-side push only)\n",
        )
            .into_response();
    }
    if parsed.objects.is_empty() || parsed.objects.len() > MAX_LFS_BATCH_OBJECTS {
        return (
            StatusCode::BAD_REQUEST,
            "vesper git proxy: invalid LFS batch object count\n",
        )
            .into_response();
    }
    for obj in &parsed.objects {
        if !is_valid_lfs_oid(&obj.oid) {
            return (
                StatusCode::BAD_REQUEST,
                "vesper git proxy: invalid LFS object OID\n",
            )
                .into_response();
        }
    }

    let sanitized_body = match serde_json::to_vec(&parsed) {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                "vesper git proxy: invalid LFS batch request\n",
            )
                .into_response();
        }
    };

    let mut upstream_url = upstream_base.clone();
    let base = upstream_url.path().trim_end_matches('/').to_string();
    upstream_url.set_path(&format!(
        "{base}/{owner}/{bare_repo}.git/info/lfs/objects/batch"
    ));
    upstream_url.set_query(None);

    let mut rb = client
        .post(upstream_url)
        .header(http::header::HOST, target_host.clone())
        .header(http::header::ACCEPT, LFS_MEDIA_TYPE)
        .header(http::header::CONTENT_TYPE, LFS_MEDIA_TYPE)
        .body(sanitized_body);
    if let Some(auth) = auth_header {
        rb = rb.header(http::header::AUTHORIZATION, auth.clone());
    }

    let resp = match rb.send().await {
        Ok(r) => r,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                "vesper git proxy: upstream LFS batch error\n",
            )
                .into_response();
        }
    };
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let resp_bytes = match read_bounded_response(resp, MAX_LFS_BATCH_RESPONSE_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                "vesper git proxy: invalid upstream LFS batch response\n",
            )
                .into_response();
        }
    };
    if !status.is_success() {
        return passthrough_error_response(status, &resp_headers, resp_bytes);
    }

    let mut json_val: serde_json::Value = match serde_json::from_slice(&resp_bytes) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                "vesper git proxy: invalid JSON from upstream LFS batch API\n",
            )
                .into_response();
        }
    };

    if let Some(objects) = json_val.get_mut("objects").and_then(|v| v.as_array_mut()) {
        for obj in objects.iter_mut() {
            let oid = obj
                .get("oid")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let size = obj.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            if !is_valid_lfs_oid(&oid) {
                continue;
            }
            let Some(actions) = obj.get_mut("actions").and_then(|v| v.as_object_mut()) else {
                continue;
            };
            // Defensively strip any write actions even if an upstream server
            // ever returned them.
            actions.remove("upload");
            actions.remove("verify");
            let Some(download) = actions.get_mut("download").and_then(|v| v.as_object_mut()) else {
                continue;
            };
            let Some(upstream_href) = download
                .get("href")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                continue;
            };
            let mut upstream_headers = BTreeMap::new();
            if let Some(hdrs) = download.get("header").and_then(|v| v.as_object()) {
                for (k, v) in hdrs {
                    if let Some(s) = v.as_str() {
                        upstream_headers.insert(k.clone(), s.to_string());
                    }
                }
            }
            let ttl_secs = download
                .get("expires_in")
                .and_then(|v| v.as_u64())
                .unwrap_or(DEFAULT_GRANT_TTL.as_secs())
                .clamp(60, MAX_GRANT_TTL.as_secs());
            lfs_cache.record_grant(
                mirror_key,
                auth_fp,
                &oid,
                LfsDownloadGrant {
                    href: upstream_href,
                    headers: upstream_headers,
                    expected_size: size,
                    expires_at: Instant::now() + Duration::from_secs(ttl_secs),
                },
            );
            // Rewrite href to local cache route and strip upstream CDN tokens.
            download.insert(
                "href".to_string(),
                serde_json::Value::String(format!(
                    "http://{INTERNAL_GIT_HOST}/lfs-cache/{owner}/{bare_repo}/{oid}"
                )),
            );
            download.remove("header");
        }
    }

    let rewritten = match serde_json::to_vec(&json_val) {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                "vesper git proxy: failed to encode LFS batch response\n",
            )
                .into_response();
        }
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(http::header::CONTENT_TYPE, LFS_MEDIA_TYPE)
        .header(http::header::CACHE_CONTROL, "no-cache")
        .body(Body::from(rewritten))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

async fn read_bounded_response(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, ()> {
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ())?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn passthrough_error_response(status: StatusCode, headers: &HeaderMap, body: Vec<u8>) -> Response {
    let mut out = Response::builder().status(status);
    for (k, v) in headers {
        if matches!(
            k.as_str(),
            "connection" | "keep-alive" | "transfer-encoding" | "content-length"
        ) {
            continue;
        }
        out = out.header(k, v);
    }
    out.body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}
