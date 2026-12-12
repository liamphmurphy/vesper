//! Content-addressed HTTP blob client and bounded local disk cache for Plane 2
//! runners (`RemoteBlobCache`).
//!
//! Replaces direct `BLOB_DIR` filesystem reads/writes on runner nodes by
//! talking to Plane 1's `/api/v1/runner-nodes/blobs/*` endpoints and caching
//! immutable blobs locally under `<cache_dir>/<sha256[..2]>/<sha256>.blob` with
//! end-to-end SHA-256 verification and LRU byte-budget eviction.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Mutex;
use vesper_core::blob::Store;
use vesper_core::error::AppError;

use crate::engine::runner_lifecycle::{AttachmentStore, Blobs};

/// Default local CAS disk cache budget (2 GiB).
pub const DEFAULT_MAX_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Default per-request HTTP timeout for remote blob transfers (120s).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Configuration for [`RemoteBlobCache`].
#[derive(Debug, Clone)]
pub struct RemoteBlobCacheConfig {
    pub cache_dir: PathBuf,
    pub server_url: String,
    pub bearer_token: String,
    pub max_cache_bytes: u64,
    pub request_timeout: Duration,
}

impl Default for RemoteBlobCacheConfig {
    fn default() -> Self {
        Self {
            cache_dir: PathBuf::new(),
            server_url: String::new(),
            bearer_token: String::new(),
            max_cache_bytes: DEFAULT_MAX_CACHE_BYTES,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }
}

impl RemoteBlobCacheConfig {
    pub fn new(
        cache_dir: impl Into<PathBuf>,
        server_url: impl Into<String>,
        bearer_token: impl Into<String>,
    ) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            server_url: server_url.into(),
            bearer_token: bearer_token.into(),
            max_cache_bytes: DEFAULT_MAX_CACHE_BYTES,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ResolveBlobResponse {
    sha256: String,
}

/// Zero-`BLOB_DIR` remote blob client with a local content-addressed SHA-256
/// disk cache.
pub struct RemoteBlobCache {
    cache_dir: PathBuf,
    server_url: String,
    bearer_token: RwLock<String>,
    max_cache_bytes: u64,
    client: reqwest::Client,
    evict_lock: Mutex<()>,
    clock_floor_ms: AtomicU64,
}

impl std::fmt::Debug for RemoteBlobCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteBlobCache")
            .field("cache_dir", &self.cache_dir)
            .field("server_url", &self.server_url)
            .field("max_cache_bytes", &self.max_cache_bytes)
            .finish_non_exhaustive()
    }
}

impl RemoteBlobCache {
    pub fn new(cfg: RemoteBlobCacheConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(cfg.request_timeout)
            .build()
            .unwrap_or_default();
        Self {
            cache_dir: cfg.cache_dir,
            server_url: cfg.server_url.trim().trim_end_matches('/').to_owned(),
            bearer_token: RwLock::new(cfg.bearer_token),
            max_cache_bytes: cfg.max_cache_bytes,
            client,
            evict_lock: Mutex::new(()),
            clock_floor_ms: AtomicU64::new(0),
        }
    }

    /// Rotates the bearer token used for subsequent Plane 1 blob requests.
    pub fn set_bearer_token(&self, token: impl Into<String>) {
        let mut guard = self.bearer_token.write().unwrap_or_else(|e| e.into_inner());
        *guard = token.into();
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn current_bearer_token(&self) -> String {
        self.bearer_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn normalize_sha256(sha256: &str) -> Result<String, AppError> {
        Store::normalize_sha256_hex(sha256).map_err(|e| AppError::invalid("sha256", e.to_string()))
    }

    fn cas_blob_path(&self, sha: &str) -> PathBuf {
        self.cache_dir.join(&sha[..2]).join(format!("{sha}.blob"))
    }

    fn tmp_dir(&self) -> PathBuf {
        self.cache_dir.join(".tmp")
    }

    /// Generates a strictly increasing `SystemTime` so rapid back-to-back cache
    /// writes and hits have deterministic LRU `modified()` ordering on every
    /// filesystem.
    fn next_mtime(&self) -> SystemTime {
        let now_ms = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        )
        .unwrap_or(0);
        let mut prev = self.clock_floor_ms.load(Ordering::Relaxed);
        let next_ms = loop {
            let candidate = now_ms.max(prev.saturating_add(1));
            match self.clock_floor_ms.compare_exchange_weak(
                prev,
                candidate,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break candidate,
                Err(actual) => prev = actual,
            }
        };
        UNIX_EPOCH + Duration::from_millis(next_ms)
    }

    fn touch_path(&self, path: &Path) {
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
            let _ = file.set_modified(self.next_mtime());
        }
    }

    async fn create_temp(&self, prefix: &str) -> io::Result<(File, TempPath)> {
        let tmp = self.tmp_dir();
        mkdir_all(&tmp).await?;
        let mut last_err = None;
        for _ in 0..10_000 {
            let path = tmp.join(format!("{prefix}{}", rand::random::<u32>()));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            opts.mode(0o600);
            match opts.open(&path).await {
                Ok(file) => return Ok((file, TempPath(Some(path)))),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("no unique temp file name")))
    }

    fn authorize(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let token = self.current_bearer_token();
        if token.trim().is_empty() {
            req
        } else {
            req.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        }
    }

    /// Fetches a content-addressed blob by `sha256` into the local disk cache
    /// (`<cache_dir>/<sha[..2]>/<sha>.blob`), verifying its SHA-256 digest
    /// before atomically committing it. If already cached on disk, touches and
    /// returns the cached path with zero HTTP requests.
    pub async fn fetch_cas_to_cache(&self, sha256: &str) -> Result<PathBuf, AppError> {
        let sha = Self::normalize_sha256(sha256)?;
        let dest = self.cas_blob_path(&sha);
        if fs::metadata(&dest).await.is_ok_and(|m| m.is_file()) {
            self.touch_path(&dest);
            return Ok(dest);
        }

        let url = format!("{}/api/v1/runner-nodes/blobs/{sha}", self.server_url);
        let resp = self
            .authorize(self.client.get(&url))
            .send()
            .await
            .map_err(AppError::internal)?;

        match resp.status() {
            reqwest::StatusCode::NOT_FOUND => return Err(AppError::NotFound),
            reqwest::StatusCode::BAD_REQUEST => {
                return Err(AppError::invalid(
                    "sha256",
                    "remote blob GET rejected (400)",
                ));
            }
            s if !s.is_success() => {
                return Err(AppError::internal(format!(
                    "remote blob GET {sha} failed with status {s}"
                )));
            }
            _ => {}
        }

        let (mut tmp_file, tmp_path) = self.create_temp("dl-").await.map_err(AppError::internal)?;
        let mut hasher = Sha256::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(AppError::internal)?;
            hasher.update(&chunk);
            tmp_file
                .write_all(&chunk)
                .await
                .map_err(AppError::internal)?;
        }
        tmp_file.flush().await.map_err(AppError::internal)?;
        drop(tmp_file);

        let actual = hex::encode(hasher.finalize());
        if actual != sha {
            return Err(AppError::invalid(
                "sha256",
                "remote blob sha256 verification failed",
            ));
        }

        if let Some(parent) = dest.parent() {
            mkdir_all(parent).await.map_err(AppError::internal)?;
        }
        fs::rename(tmp_path.path(), &dest)
            .await
            .map_err(AppError::internal)?;
        tmp_path.disarm();
        self.touch_path(&dest);

        self.evict_to_budget(Some(&dest)).await;
        Ok(dest)
    }

    /// Reads at most `limit` bytes of a content-addressed blob, serving from
    /// the local SHA-256 disk cache when present or populating the cache on
    /// miss (falling back to an HTTP `Range` read when `max_cache_bytes == 0`).
    pub async fn get_cas_bytes(&self, sha256: &str, limit: u64) -> Result<Vec<u8>, AppError> {
        let sha = Self::normalize_sha256(sha256)?;
        if limit == 0 {
            return Ok(Vec::new());
        }

        let dest = self.cas_blob_path(&sha);
        if let Ok(file) = File::open(&dest).await {
            self.touch_path(&dest);
            let mut out = Vec::new();
            file.take(limit)
                .read_to_end(&mut out)
                .await
                .map_err(AppError::internal)?;
            return Ok(out);
        }

        if self.max_cache_bytes == 0 {
            let url = format!("{}/api/v1/runner-nodes/blobs/{sha}", self.server_url);
            let end = limit.saturating_sub(1);
            let resp = self
                .authorize(self.client.get(&url))
                .header(reqwest::header::RANGE, format!("bytes=0-{end}"))
                .send()
                .await
                .map_err(AppError::internal)?;

            match resp.status() {
                reqwest::StatusCode::NOT_FOUND => return Err(AppError::NotFound),
                reqwest::StatusCode::RANGE_NOT_SATISFIABLE => {
                    let is_empty_blob = resp
                        .headers()
                        .get(reqwest::header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|cr| cr.trim() == "bytes */0");
                    if is_empty_blob {
                        return Ok(Vec::new());
                    }
                    return Err(AppError::internal(
                        "remote blob range request returned unexpected 416",
                    ));
                }
                reqwest::StatusCode::BAD_REQUEST => {
                    return Err(AppError::invalid(
                        "sha256",
                        "remote blob range GET rejected (400)",
                    ));
                }
                s if !s.is_success() => {
                    return Err(AppError::internal(format!(
                        "remote blob range GET {sha} failed with status {s}"
                    )));
                }
                _ => {}
            }

            let is_full_object = resp.status() == reqwest::StatusCode::OK
                || resp
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(content_range_covers_entire_blob);

            let mut out = Vec::new();
            let mut stream = resp.bytes_stream();
            while let Some(chunk_res) = stream.next().await {
                let chunk = chunk_res.map_err(AppError::internal)?;
                let remaining = usize::try_from(limit)
                    .unwrap_or(usize::MAX)
                    .saturating_sub(out.len());
                if remaining == 0 {
                    break;
                }
                let take_len = chunk.len().min(remaining);
                out.extend_from_slice(&chunk[..take_len]);
                if out.len() as u64 >= limit && !is_full_object {
                    break;
                }
            }

            if is_full_object {
                let actual = hex::encode(Sha256::digest(&out));
                if actual != sha {
                    return Err(AppError::invalid(
                        "sha256",
                        "remote blob sha256 verification failed",
                    ));
                }
            }
            return Ok(out);
        }

        let path = self.fetch_cas_to_cache(&sha).await?;
        let file = File::open(&path).await.map_err(AppError::internal)?;
        let mut out = Vec::new();
        file.take(limit)
            .read_to_end(&mut out)
            .await
            .map_err(AppError::internal)?;
        Ok(out)
    }

    /// Uploads `body` to `{bucket}/{key}` with server-side SHA-256 verification
    /// and populates the local CAS cache when within `max_cache_bytes`.
    pub async fn upload_verified(
        &self,
        bucket: &str,
        key: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> Result<String, AppError> {
        if bucket.is_empty() || key.is_empty() {
            return Err(AppError::invalid("blob", "bucket and key are required"));
        }
        let sha = hex::encode(Sha256::digest(&body));
        let encoded_key = utf8_percent_encode(key, NON_ALPHANUMERIC);
        let url = format!(
            "{}/api/v1/runner-nodes/blobs/{bucket}?key={encoded_key}&sha256={sha}",
            self.server_url
        );
        let ct = if content_type.trim().is_empty() {
            "application/octet-stream"
        } else {
            content_type
        };
        let payload = Bytes::from(body);
        let resp = self
            .authorize(self.client.put(&url))
            .header(reqwest::header::CONTENT_TYPE, ct)
            .body(payload.clone())
            .send()
            .await
            .map_err(AppError::internal)?;

        match resp.status() {
            reqwest::StatusCode::BAD_REQUEST => {
                return Err(AppError::invalid("blob", "remote blob PUT rejected (400)"));
            }
            s if !s.is_success() => {
                return Err(AppError::internal(format!(
                    "remote blob PUT {bucket}/{key} failed with status {s}"
                )));
            }
            _ => {}
        }

        let size = payload.len() as u64;
        if self.max_cache_bytes > 0 && size <= self.max_cache_bytes {
            let dest = self.cas_blob_path(&sha);
            if !fs::metadata(&dest).await.is_ok_and(|m| m.is_file())
                && let Ok((mut tmp_file, tmp_path)) = self.create_temp("up-").await
                && tmp_file.write_all(&payload).await.is_ok()
                && tmp_file.flush().await.is_ok()
            {
                drop(tmp_file);
                if let Some(parent) = dest.parent()
                    && mkdir_all(parent).await.is_ok()
                    && fs::rename(tmp_path.path(), &dest).await.is_ok()
                {
                    tmp_path.disarm();
                    self.touch_path(&dest);
                    self.evict_to_budget(Some(&dest)).await;
                }
            }
        }

        Ok(sha)
    }

    /// Deletes `{bucket}/{key}` on Plane 1 via HTTP.
    pub async fn delete_remote(&self, bucket: &str, key: &str) -> Result<(), AppError> {
        if bucket.is_empty() || key.is_empty() {
            return Err(AppError::invalid("blob", "bucket and key are required"));
        }
        let encoded_key = utf8_percent_encode(key, NON_ALPHANUMERIC);
        let url = format!(
            "{}/api/v1/runner-nodes/blobs/{bucket}?key={encoded_key}",
            self.server_url
        );
        let resp = self
            .authorize(self.client.delete(&url))
            .send()
            .await
            .map_err(AppError::internal)?;

        match resp.status() {
            s if s.is_success() || s == reqwest::StatusCode::NOT_FOUND => Ok(()),
            reqwest::StatusCode::BAD_REQUEST => Err(AppError::invalid(
                "blob",
                "remote blob DELETE rejected (400)",
            )),
            s => Err(AppError::internal(format!(
                "remote blob DELETE {bucket}/{key} failed with status {s}"
            ))),
        }
    }

    async fn resolve_remote_sha256(&self, bucket: &str, key: &str) -> Result<String, AppError> {
        if bucket.is_empty() || key.is_empty() {
            return Err(AppError::invalid("blob", "bucket and key are required"));
        }
        let encoded_key = utf8_percent_encode(key, NON_ALPHANUMERIC);
        let url = format!(
            "{}/api/v1/runner-nodes/blobs/{bucket}/resolve?key={encoded_key}",
            self.server_url
        );
        let resp = self
            .authorize(self.client.get(&url))
            .send()
            .await
            .map_err(AppError::internal)?;

        match resp.status() {
            reqwest::StatusCode::NOT_FOUND => return Err(AppError::NotFound),
            reqwest::StatusCode::BAD_REQUEST => {
                return Err(AppError::invalid(
                    "blob",
                    "remote blob resolve rejected (400)",
                ));
            }
            s if !s.is_success() => {
                return Err(AppError::internal(format!(
                    "remote blob resolve {bucket}/{key} failed with status {s}"
                )));
            }
            _ => {}
        }

        let dto: ResolveBlobResponse = resp.json().await.map_err(AppError::internal)?;
        Self::normalize_sha256(&dto.sha256)
    }

    /// Prunes oldest cached `.blob` files by `modified()` time until total
    /// cached bytes are `<= self.max_cache_bytes`. Protects `protected` so a
    /// newly fetched file returned by [`Self::fetch_cas_to_cache`] remains
    /// readable even if that single file exceeds the cache budget.
    pub async fn evict_to_budget(&self, protected: Option<&Path>) {
        let _guard = self.evict_lock.lock().await;
        let mut root_entries = match fs::read_dir(&self.cache_dir).await {
            Ok(entries) => entries,
            Err(_) => return,
        };

        let mut cached = Vec::<CachedFileEntry>::new();
        let mut total_bytes = 0u64;

        while let Ok(Some(prefix_entry)) = root_entries.next_entry().await {
            let name = prefix_entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(ft) = prefix_entry.file_type().await else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let Ok(mut sub_entries) = fs::read_dir(prefix_entry.path()).await else {
                continue;
            };
            while let Ok(Some(blob_entry)) = sub_entries.next_entry().await {
                let blob_name = blob_entry.file_name().to_string_lossy().into_owned();
                if !blob_name.ends_with(".blob") {
                    continue;
                }
                let path = blob_entry.path();
                let Ok(md) = fs::metadata(&path).await else {
                    continue;
                };
                if !md.is_file() {
                    continue;
                }
                let size = md.len();
                let modified = md.modified().unwrap_or(UNIX_EPOCH);
                total_bytes = total_bytes.saturating_add(size);
                cached.push(CachedFileEntry {
                    path,
                    size,
                    modified,
                });
            }
        }

        if total_bytes <= self.max_cache_bytes {
            return;
        }

        cached.sort_by(|a, b| {
            a.modified
                .cmp(&b.modified)
                .then_with(|| a.path.cmp(&b.path))
        });

        for entry in cached {
            if total_bytes <= self.max_cache_bytes {
                break;
            }
            if protected.is_some_and(|p| p == entry.path) {
                continue;
            }
            match fs::remove_file(&entry.path).await {
                Ok(()) => {
                    total_bytes = total_bytes.saturating_sub(entry.size);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    total_bytes = total_bytes.saturating_sub(entry.size);
                }
                Err(_) => {}
            }
        }
    }
}

impl Blobs for RemoteBlobCache {
    fn put<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        body: Vec<u8>,
        content_type: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.upload_verified(bucket, key, body, content_type)
                .await
                .map(|_| ())
        })
    }

    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move { self.delete_remote(bucket, key).await })
    }
}

impl AttachmentStore for RemoteBlobCache {
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move { self.delete_remote(bucket, key).await })
    }

    fn get<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, AppError>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let sha = self.resolve_remote_sha256(bucket, key).await?;
            self.get_cas_bytes(&sha, limit).await
        })
    }
}

struct CachedFileEntry {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

struct TempPath(Option<PathBuf>);

impl TempPath {
    fn path(&self) -> &Path {
        self.0.as_deref().unwrap_or(Path::new(""))
    }

    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

async fn mkdir_all(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o755);
    builder.create(dir).await
}

/// Returns true when a `Content-Range: bytes start-end/total` header covers
/// bytes `0` through `total - 1`.
fn content_range_covers_entire_blob(raw: &str) -> bool {
    let Some(rest) = raw.trim().strip_prefix("bytes ") else {
        return false;
    };
    let Some((range_part, total_str)) = rest.split_once('/') else {
        return false;
    };
    let Some((start_str, end_str)) = range_part.split_once('-') else {
        return false;
    };
    let (Ok(start), Ok(end), Ok(total)) = (
        start_str.parse::<u64>(),
        end_str.parse::<u64>(),
        total_str.parse::<u64>(),
    ) else {
        return false;
    };
    start == 0 && total > 0 && end + 1 == total
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::extract::{Path as AxumPath, Query as AxumQuery, State as AxumState};
    use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, head};
    use serde_json::json;
    use tokio::net::TcpListener;
    use tokio_util::io::{ReaderStream, StreamReader};
    use vesper_core::blob::{BlobError, Store};

    use super::*;

    #[derive(Clone)]
    struct MockServerState {
        blobs: Arc<Store>,
        expected_token: String,
        get_cas_hits: Arc<AtomicUsize>,
        resolve_hits: Arc<AtomicUsize>,
        tamper_get: Arc<AtomicBool>,
    }

    fn check_bearer(headers: &HeaderMap, expected: &str) -> Result<(), Response> {
        let ok = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .is_some_and(|tok| tok.trim() == expected);
        if ok {
            Ok(())
        } else {
            Err((StatusCode::UNAUTHORIZED, "unauthorized").into_response())
        }
    }

    async fn mock_head_cas(
        AxumState(st): AxumState<MockServerState>,
        AxumPath(target): AxumPath<String>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(resp) = check_bearer(&headers, &st.expected_token) {
            return resp;
        }
        let Ok(sha) = Store::normalize_sha256_hex(&target) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        match st.blobs.head_cas(&sha).await {
            Ok(info) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, info.content_type),
                    (header::CONTENT_LENGTH, info.size.to_string()),
                ],
                Body::empty(),
            )
                .into_response(),
            Err(BlobError::NotFound) => StatusCode::NOT_FOUND.into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    async fn mock_get_cas(
        AxumState(st): AxumState<MockServerState>,
        AxumPath(target): AxumPath<String>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(resp) = check_bearer(&headers, &st.expected_token) {
            return resp;
        }
        st.get_cas_hits.fetch_add(1, Ordering::SeqCst);
        let Ok(sha) = Store::normalize_sha256_hex(&target) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if st.tamper_get.load(Ordering::SeqCst) {
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/octet-stream")],
                Body::from(&b"tampered-corrupted-bytes"[..]),
            )
                .into_response();
        }
        if let Some(raw_range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok())
            && let Some(spec) = raw_range.strip_prefix("bytes=")
            && let Some((s_str, e_str)) = spec.split_once('-')
            && let Ok(start) = s_str.parse::<u64>()
        {
            let info = match st.blobs.head_cas(&sha).await {
                Ok(i) => i,
                Err(BlobError::NotFound) => return StatusCode::NOT_FOUND.into_response(),
                Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
            let opt_end = if e_str.is_empty() {
                None
            } else {
                e_str.parse::<u64>().ok()
            };
            if info.size == 0 || start >= info.size {
                let mut h = HeaderMap::new();
                h.insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes */{}", info.size)).expect("cr"),
                );
                return (StatusCode::RANGE_NOT_SATISFIABLE, h, Body::empty()).into_response();
            }
            let end = opt_end.unwrap_or(info.size - 1).min(info.size - 1);
            let obj = st
                .blobs
                .get_cas_range(&sha, start, end)
                .await
                .expect("range");
            let mut h = HeaderMap::new();
            h.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{}", info.size)).expect("cr"),
            );
            return (
                StatusCode::PARTIAL_CONTENT,
                h,
                Body::from_stream(ReaderStream::new(obj.body)),
            )
                .into_response();
        }

        match st.blobs.get_cas(&sha).await {
            Ok(obj) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, obj.content_type)],
                Body::from_stream(ReaderStream::new(obj.body)),
            )
                .into_response(),
            Err(BlobError::NotFound) => StatusCode::NOT_FOUND.into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    async fn mock_resolve(
        AxumState(st): AxumState<MockServerState>,
        AxumPath(target): AxumPath<String>,
        AxumQuery(q): AxumQuery<HashMap<String, String>>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(resp) = check_bearer(&headers, &st.expected_token) {
            return resp;
        }
        st.resolve_hits.fetch_add(1, Ordering::SeqCst);
        let key = q.get("key").cloned().unwrap_or_default();
        if key.is_empty() {
            return StatusCode::BAD_REQUEST.into_response();
        }
        match st.blobs.ensure_cas_for_object(&target, &key).await {
            Ok(info) => (
                StatusCode::OK,
                axum::Json(json!({
                    "sha256": info.sha256,
                    "content_type": info.content_type,
                    "size": info.size,
                })),
            )
                .into_response(),
            Err(BlobError::NotFound) => StatusCode::NOT_FOUND.into_response(),
            Err(BlobError::InvalidBucket(_) | BlobError::Invalid(_)) => {
                StatusCode::BAD_REQUEST.into_response()
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    async fn mock_put(
        AxumState(st): AxumState<MockServerState>,
        AxumPath(target): AxumPath<String>,
        AxumQuery(q): AxumQuery<HashMap<String, String>>,
        headers: HeaderMap,
        body: Body,
    ) -> Response {
        if let Err(resp) = check_bearer(&headers, &st.expected_token) {
            return resp;
        }
        let key = q.get("key").cloned().unwrap_or_default();
        let sha = q.get("sha256").cloned().unwrap_or_default();
        let ct = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_owned();
        let reader =
            StreamReader::new(body.into_data_stream().map(|r| r.map_err(io::Error::other)));
        match st
            .blobs
            .put_verified(&target, &key, &sha, reader, 64 * 1024 * 1024, &ct)
            .await
        {
            Ok(info) => (
                StatusCode::CREATED,
                axum::Json(json!({
                    "sha256": info.sha256,
                    "content_type": info.content_type,
                    "size": info.size,
                })),
            )
                .into_response(),
            Err(BlobError::InvalidBucket(_) | BlobError::Invalid(_)) => {
                StatusCode::BAD_REQUEST.into_response()
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    async fn mock_delete(
        AxumState(st): AxumState<MockServerState>,
        AxumPath(target): AxumPath<String>,
        AxumQuery(q): AxumQuery<HashMap<String, String>>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(resp) = check_bearer(&headers, &st.expected_token) {
            return resp;
        }
        let key = q.get("key").cloned().unwrap_or_default();
        if key.is_empty() {
            return StatusCode::BAD_REQUEST.into_response();
        }
        match st.blobs.delete(&target, &key).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(BlobError::InvalidBucket(_)) => StatusCode::BAD_REQUEST.into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    struct Harness {
        server_url: String,
        server_blobs: Arc<Store>,
        get_cas_hits: Arc<AtomicUsize>,
        resolve_hits: Arc<AtomicUsize>,
        tamper_get: Arc<AtomicBool>,
        _server_dir: tempfile::TempDir,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn start_mock_server(expected_token: &str) -> Harness {
        let server_dir = tempfile::tempdir().expect("server tempdir");
        let server_blobs = Arc::new(Store::with_dir(
            server_dir.path(),
            vec!["artifacts".into(), "run-logs".into()],
        ));
        server_blobs.ensure_buckets().await.expect("ensure buckets");

        let get_cas_hits = Arc::new(AtomicUsize::new(0));
        let resolve_hits = Arc::new(AtomicUsize::new(0));
        let tamper_get = Arc::new(AtomicBool::new(false));

        let st = MockServerState {
            blobs: Arc::clone(&server_blobs),
            expected_token: expected_token.to_owned(),
            get_cas_hits: Arc::clone(&get_cas_hits),
            resolve_hits: Arc::clone(&resolve_hits),
            tamper_get: Arc::clone(&tamper_get),
        };

        let app = Router::new()
            .route(
                "/api/v1/runner-nodes/blobs/{target}",
                head(mock_head_cas)
                    .get(mock_get_cas)
                    .put(mock_put)
                    .delete(mock_delete),
            )
            .route(
                "/api/v1/runner-nodes/blobs/{target}/resolve",
                get(mock_resolve),
            )
            .with_state(st);

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Harness {
            server_url: format!("http://{addr}"),
            server_blobs,
            get_cas_hits,
            resolve_hits,
            tamper_get,
            _server_dir: server_dir,
            task,
        }
    }

    #[tokio::test]
    async fn blobs_put_attachment_get_delete_and_not_found_round_trip() {
        let h = start_mock_server("vsp_runner_secret").await;
        let cache_dir = tempfile::tempdir().expect("cache tempdir");

        let cache = RemoteBlobCache::new(RemoteBlobCacheConfig::new(
            cache_dir.path(),
            &h.server_url,
            "vsp_wrong_initial_token",
        ));

        // Rotate to the valid token before making requests.
        cache.set_bearer_token("vsp_runner_secret");

        let key = "chats/c-1/hello world+attachment?.txt";
        let payload = b"zero-blob-dir-remote-attachment-bytes".to_vec();
        Blobs::put(&cache, "artifacts", key, payload.clone(), "text/plain")
            .await
            .expect("Blobs::put");

        // Full AttachmentStore::get and prefix limit read.
        let got = AttachmentStore::get(&cache, "artifacts", key, 1024)
            .await
            .expect("AttachmentStore::get");
        assert_eq!(got, payload);

        let prefix = AttachmentStore::get(&cache, "artifacts", key, 13)
            .await
            .expect("AttachmentStore::get limited");
        assert_eq!(prefix, b"zero-blob-dir");

        let zero = AttachmentStore::get(&cache, "artifacts", key, 0)
            .await
            .expect("limit 0");
        assert!(zero.is_empty());

        // Missing key maps to AppError::NotFound.
        let missing = AttachmentStore::get(&cache, "artifacts", "no-such-key", 64).await;
        assert!(matches!(missing, Err(AppError::NotFound)));

        // Delete removes the key on Plane 1 so subsequent resolve returns NotFound.
        AttachmentStore::delete(&cache, "artifacts", key)
            .await
            .expect("AttachmentStore::delete");
        let after_del = AttachmentStore::get(&cache, "artifacts", key, 64).await;
        assert!(matches!(after_del, Err(AppError::NotFound)));
    }

    #[tokio::test]
    async fn two_consecutive_turns_perform_exactly_one_http_blob_get() {
        let h = start_mock_server("vsp_cache_token").await;
        let payload = b"large-shared-chat-image-payload-across-turns";
        let sha = h
            .server_blobs
            .put_returning_sha256(
                "artifacts",
                "chats/c1/att-turn1.png",
                &payload[..],
                payload.len() as u64,
                "image/png",
            )
            .await
            .expect("seed turn 1 attachment");
        // Second key with identical content shares the same SHA-256 in CAS.
        h.server_blobs
            .put(
                "artifacts",
                "chats/c1/att-turn2-copy.png",
                &payload[..],
                payload.len() as u64,
                "image/png",
            )
            .await
            .expect("seed duplicate content key");

        let cache_dir = tempfile::tempdir().expect("cache tempdir");
        let cache = RemoteBlobCache::new(RemoteBlobCacheConfig::new(
            cache_dir.path(),
            &h.server_url,
            "vsp_cache_token",
        ));

        // Turn 1: cold cache miss performs 1 resolve + 1 blob GET.
        let turn1 =
            AttachmentStore::get(&cache, "artifacts", "chats/c1/att-turn1.png", 1024 * 1024)
                .await
                .expect("turn 1 get");
        assert_eq!(turn1, payload);
        assert_eq!(h.get_cas_hits.load(Ordering::SeqCst), 1);

        // Turn 2: reading the same attachment AND another key with identical SHA-256
        // AND fetch_cas_to_cache must all hit local disk with ZERO extra blob GETs!
        let turn2 =
            AttachmentStore::get(&cache, "artifacts", "chats/c1/att-turn1.png", 1024 * 1024)
                .await
                .expect("turn 2 get");
        assert_eq!(turn2, payload);

        let turn2_dup = AttachmentStore::get(
            &cache,
            "artifacts",
            "chats/c1/att-turn2-copy.png",
            1024 * 1024,
        )
        .await
        .expect("turn 2 duplicate content get");
        assert_eq!(turn2_dup, payload);

        let cached_path = cache
            .fetch_cas_to_cache(&sha)
            .await
            .expect("fetch_cas_to_cache hit");
        assert_eq!(std::fs::read(&cached_path).expect("read cached"), payload);
        assert_eq!(
            h.get_cas_hits.load(Ordering::SeqCst),
            1,
            "second turn must be served from local SHA-256 disk cache"
        );
        assert_eq!(h.resolve_hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn corrupted_server_payload_is_rejected_and_leaves_no_poisoned_file() {
        let h = start_mock_server("vsp_tamper_token").await;
        let clean = b"authentic-untampered-blob";
        let sha = h
            .server_blobs
            .put_returning_sha256(
                "artifacts",
                "chats/c1/authentic.bin",
                &clean[..],
                clean.len() as u64,
                "application/octet-stream",
            )
            .await
            .expect("seed clean");

        let cache_dir = tempfile::tempdir().expect("cache tempdir");
        let cache = RemoteBlobCache::new(RemoteBlobCacheConfig::new(
            cache_dir.path(),
            &h.server_url,
            "vsp_tamper_token",
        ));

        h.tamper_get.store(true, Ordering::SeqCst);
        let err = cache
            .fetch_cas_to_cache(&sha)
            .await
            .expect_err("tampered payload must fail verification");
        assert!(
            err.to_string()
                .contains("remote blob sha256 verification failed"),
            "unexpected error: {err}"
        );

        // Neither the target CAS file nor any temp file may remain on disk.
        assert!(!cache.cas_blob_path(&sha).exists());
        if cache.tmp_dir().exists() {
            let leaked: Vec<_> = std::fs::read_dir(cache.tmp_dir())
                .expect("read .tmp")
                .collect();
            assert!(leaked.is_empty(), "leaked temp files: {leaked:?}");
        }

        // Once tampering clears, fetching succeeds cleanly.
        h.tamper_get.store(false, Ordering::SeqCst);
        let path = cache.fetch_cas_to_cache(&sha).await.expect("clean retry");
        assert_eq!(std::fs::read(&path).expect("read clean"), clean);
    }

    #[tokio::test]
    async fn max_cache_bytes_lru_eviction_evicts_oldest_cached_blobs() {
        let h = start_mock_server("vsp_lru_token").await;
        let blob_a = b"aaaaaaaaaa"; // 10 bytes
        let blob_b = b"bbbbbbbbbb"; // 10 bytes
        let blob_c = b"cccccccccc"; // 10 bytes

        let sha_a = h
            .server_blobs
            .put_returning_sha256("artifacts", "a", &blob_a[..], 10, "text/plain")
            .await
            .expect("put a");
        let sha_b = h
            .server_blobs
            .put_returning_sha256("artifacts", "b", &blob_b[..], 10, "text/plain")
            .await
            .expect("put b");
        let sha_c = h
            .server_blobs
            .put_returning_sha256("artifacts", "c", &blob_c[..], 10, "text/plain")
            .await
            .expect("put c");

        let cache_dir = tempfile::tempdir().expect("cache tempdir");
        let mut cfg = RemoteBlobCacheConfig::new(cache_dir.path(), &h.server_url, "vsp_lru_token");
        // Budget holds at most two 10-byte blobs (20 <= 25 < 30).
        cfg.max_cache_bytes = 25;
        let cache = RemoteBlobCache::new(cfg);

        let path_a = cache.fetch_cas_to_cache(&sha_a).await.expect("fetch a");
        let path_b = cache.fetch_cas_to_cache(&sha_b).await.expect("fetch b");
        assert!(path_a.exists());
        assert!(path_b.exists());
        assert_eq!(h.get_cas_hits.load(Ordering::SeqCst), 2);

        // Touch A so B becomes the least-recently-used entry.
        cache.fetch_cas_to_cache(&sha_a).await.expect("touch a");
        assert_eq!(h.get_cas_hits.load(Ordering::SeqCst), 2);

        // Fetching C exceeds 25 bytes and must evict B while keeping A and C.
        let path_c = cache.fetch_cas_to_cache(&sha_c).await.expect("fetch c");
        assert_eq!(h.get_cas_hits.load(Ordering::SeqCst), 3);
        assert!(path_a.exists(), "recently used A must remain cached");
        assert!(path_c.exists(), "newly fetched C must remain cached");
        assert!(!path_b.exists(), "oldest entry B must be evicted");
    }
}
