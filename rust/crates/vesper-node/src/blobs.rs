//! Zero-DB content-addressed HTTP blob client (`NodeCasBlobClient`) for Plane 2
//! compute nodes.
//!
//! Talks to `{server_url}/api/v1/runner-nodes/blobs/{sha256}` with
//! `Authorization: Bearer vrn_…`, maintains a bounded local SHA-256 disk cache
//! at `<data_dir>/cas/<sha[..2]>/<sha>`, verifies SHA-256 digests on streaming
//! downloads before atomic rename, reuses cached digests across turns with zero
//! network fetch, and streams `PUT /api/v1/runner-nodes/blobs/{bucket}?key=...&sha256=...`
//! uploads.

use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::fs::{self, File};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Mutex;
use tokio_util::io::ReaderStream;
use url::Url;
use uuid::Uuid;
use vesper_proto::runner_node::AttachmentDigest;

use crate::credentials::validate_safe_relative_path;
use crate::error::NodeError;

/// Default local CAS disk cache byte budget (2 GiB).
pub const DEFAULT_CAS_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Default HTTP request timeout for CAS blob downloads and uploads (120s).
pub const DEFAULT_BLOB_HTTP_TIMEOUT: Duration = Duration::from_secs(120);

/// Configuration for [`NodeCasBlobClient`].
#[derive(Debug, Clone)]
pub struct NodeCasBlobConfig {
    pub data_dir: PathBuf,
    pub server_url: String,
    pub node_token: String,
    pub max_cache_bytes: u64,
    pub request_timeout: Duration,
}

impl NodeCasBlobConfig {
    #[must_use]
    pub fn new(
        data_dir: impl Into<PathBuf>,
        server_url: impl Into<String>,
        node_token: impl Into<String>,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            server_url: server_url.into(),
            node_token: node_token.into(),
            max_cache_bytes: DEFAULT_CAS_CACHE_MAX_BYTES,
            request_timeout: DEFAULT_BLOB_HTTP_TIMEOUT,
        }
    }

    #[must_use]
    pub fn with_max_cache_bytes(mut self, max_cache_bytes: u64) -> Self {
        self.max_cache_bytes = max_cache_bytes;
        self
    }

    #[must_use]
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }
}

/// Metadata returned by `PUT /api/v1/runner-nodes/blobs/{bucket}?key=...&sha256=...`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedCasBlob {
    pub sha256: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size: u64,
}

/// Validates and normalizes a 64-character hex SHA-256 digest to lowercase.
pub fn normalize_sha256_hex(raw: &str) -> Result<String, NodeError> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(NodeError::InvalidInput(format!(
            "invalid sha256 hex digest (expected 64 hex chars): {trimmed:?}"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

struct TempFileCleanup(Option<PathBuf>);

impl TempFileCleanup {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Content-addressed HTTP blob client with a bounded local SHA-256 disk cache
/// under `<data_dir>/cas/<sha[..2]>/<sha>`.
pub struct NodeCasBlobClient {
    cas_dir: PathBuf,
    server_url: String,
    node_token: RwLock<String>,
    max_cache_bytes: u64,
    client: reqwest::Client,
    evict_lock: Mutex<()>,
    clock_floor_ms: AtomicU64,
    cache_hits: AtomicU64,
    network_fetches: AtomicU64,
}

impl std::fmt::Debug for NodeCasBlobClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeCasBlobClient")
            .field("cas_dir", &self.cas_dir)
            .field("server_url", &self.server_url)
            .field("max_cache_bytes", &self.max_cache_bytes)
            .field("cache_hits", &self.cache_hits.load(Ordering::Relaxed))
            .field(
                "network_fetches",
                &self.network_fetches.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

impl NodeCasBlobClient {
    pub fn new(cfg: NodeCasBlobConfig) -> Result<Self, NodeError> {
        let server_url = cfg.server_url.trim().trim_end_matches('/').to_string();
        if server_url.is_empty() {
            return Err(NodeError::InvalidInput(
                "NodeCasBlobClient server_url must not be empty".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(cfg.request_timeout)
            .build()?;
        Ok(Self {
            cas_dir: cfg.data_dir.join("cas"),
            server_url,
            node_token: RwLock::new(cfg.node_token.trim().to_string()),
            max_cache_bytes: cfg.max_cache_bytes,
            client,
            evict_lock: Mutex::new(()),
            clock_floor_ms: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            network_fetches: AtomicU64::new(0),
        })
    }

    /// Updates the `vrn_…` bearer token used for subsequent CAS requests.
    pub fn set_node_token(&self, token: impl Into<String>) {
        let mut guard = self.node_token.write().unwrap_or_else(|e| e.into_inner());
        *guard = token.into().trim().to_string();
    }

    /// Root directory of the local CAS disk cache (`<data_dir>/cas`).
    #[must_use]
    pub fn cas_dir(&self) -> &Path {
        &self.cas_dir
    }

    /// Exact local cache path for a normalized 64-character hex SHA-256 digest:
    /// `<data_dir>/cas/<sha[..2]>/<sha>`.
    pub fn cached_blob_path(&self, sha256: &str) -> Result<PathBuf, NodeError> {
        let sha = normalize_sha256_hex(sha256)?;
        Ok(self.cas_path_for_normalized(&sha))
    }

    /// Number of cache hits served from local disk without network I/O.
    #[must_use]
    pub fn cache_hits(&self) -> u64 {
        self.cache_hits.load(Ordering::Relaxed)
    }

    /// Number of network GET requests performed on cache misses.
    #[must_use]
    pub fn network_fetches(&self) -> u64 {
        self.network_fetches.load(Ordering::Relaxed)
    }

    fn cas_path_for_normalized(&self, sha: &str) -> PathBuf {
        self.cas_dir.join(&sha[..2]).join(sha)
    }

    fn tmp_dir(&self) -> PathBuf {
        self.cas_dir.join(".tmp")
    }

    fn current_token(&self) -> String {
        self.node_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn authorize(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let tok = self.current_token();
        if tok.is_empty() {
            req
        } else {
            req.header(reqwest::header::AUTHORIZATION, format!("Bearer {tok}"))
        }
    }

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

    async fn open_temp_file(
        &self,
        prefix: &str,
    ) -> Result<(File, PathBuf, TempFileCleanup), NodeError> {
        let tmp_dir = self.tmp_dir();
        fs::create_dir_all(&tmp_dir).await?;
        let tmp_path = tmp_dir.join(format!("{prefix}-{}", Uuid::new_v4()));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            opts.mode(0o600);
        }
        let file = opts.open(&tmp_path).await?;
        Ok((file, tmp_path.clone(), TempFileCleanup(Some(tmp_path))))
    }

    /// Ensures `sha256` is present in `<data_dir>/cas/<sha[..2]>/<sha>`.
    ///
    /// On cache hit, returns the local path immediately with zero network I/O.
    /// On cache miss, streams `GET {server_url}/api/v1/runner-nodes/blobs/{sha256}`,
    /// verifies the SHA-256 digest before atomic rename, and enforces `max_cache_bytes`.
    pub async fn ensure_cached(&self, sha256: &str) -> Result<PathBuf, NodeError> {
        let sha = normalize_sha256_hex(sha256)?;
        let dest = self.cas_path_for_normalized(&sha);
        if fs::metadata(&dest).await.is_ok_and(|m| m.is_file()) {
            self.touch_path(&dest);
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(dest);
        }

        self.network_fetches.fetch_add(1, Ordering::Relaxed);
        let url = format!("{}/api/v1/runner-nodes/blobs/{sha}", self.server_url);
        let resp = self.authorize(self.client.get(&url)).send().await?;

        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(NodeError::NotFound(format!("cas blob {sha}")));
        }
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            let body = resp.text().await.unwrap_or_default();
            return Err(NodeError::Auth(format!(
                "cas blob GET {sha} unauthorized ({status}): {body}"
            )));
        }
        if !status.is_success() {
            let code = status.as_u16();
            let body = resp.text().await.unwrap_or_default();
            return Err(NodeError::HttpStatus { status: code, body });
        }

        let (mut tmp_file, tmp_path, mut cleanup) = self.open_temp_file("dl").await?;
        let mut hasher = Sha256::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res?;
            hasher.update(&chunk);
            tmp_file.write_all(&chunk).await?;
        }
        tmp_file.flush().await?;
        tmp_file.sync_all().await?;
        drop(tmp_file);

        let actual = hex::encode(hasher.finalize());
        if actual != sha {
            return Err(NodeError::DigestMismatch {
                expected: sha,
                actual,
            });
        }

        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).await?;
        }
        fs::rename(&tmp_path, &dest).await?;
        cleanup.disarm();
        self.touch_path(&dest);

        self.evict_to_budget(Some(&dest)).await;
        Ok(dest)
    }

    /// Reads the verified bytes of `sha256` (from local disk cache or network on miss).
    pub async fn get_bytes(&self, sha256: &str) -> Result<Vec<u8>, NodeError> {
        let cached = self.ensure_cached(sha256).await?;
        Ok(fs::read(cached).await?)
    }

    /// Materializes a [`AttachmentDigest`] into `workspace_dir` by fetching/reusing
    /// its SHA-256 blob in the local CAS cache and copying it to `attachment.disk_path`.
    pub async fn materialize_attachment(
        &self,
        workspace_dir: &Path,
        attachment: &AttachmentDigest,
    ) -> Result<PathBuf, NodeError> {
        let cached = self.ensure_cached(&attachment.sha256).await?;
        let rel = if attachment.disk_path.trim().is_empty() {
            let fallback_name = if attachment.filename.trim().is_empty() {
                attachment.sha256.trim()
            } else {
                attachment.filename.trim()
            };
            PathBuf::from(".vesper-run/attachments")
                .join(validate_safe_relative_path(fallback_name)?)
        } else {
            validate_safe_relative_path(&attachment.disk_path)?
        };
        let target = workspace_dir.join(&rel);
        // Never through a link the repository (or agent) placed on the path:
        // links inside `.vesper-run` are replaced, others refused.
        let root = workspace_dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            crate::safe_fs::copy_file_into_root(&root, &rel, &cached, 0o600)
        })
        .await
        .map_err(|e| NodeError::Protocol(format!("attachment copy task failed: {e}")))??;
        Ok(target)
    }

    /// Builds `{server_url}/api/v1/runner-nodes/blobs/{bucket}?key=...&sha256=...`.
    fn build_put_url(&self, bucket: &str, key: &str, sha: &str) -> Result<Url, NodeError> {
        let bucket_trimmed = bucket.trim();
        let key_trimmed = key.trim();
        if bucket_trimmed.is_empty() || bucket_trimmed.contains('/') {
            return Err(NodeError::InvalidInput(format!(
                "invalid blob bucket: {bucket_trimmed:?}"
            )));
        }
        if key_trimmed.is_empty() {
            return Err(NodeError::InvalidInput("blob key must not be empty".into()));
        }
        let mut url = Url::parse(&format!(
            "{}/api/v1/runner-nodes/blobs/{bucket_trimmed}",
            self.server_url
        ))?;
        url.query_pairs_mut()
            .append_pair("key", key_trimmed)
            .append_pair("sha256", sha);
        Ok(url)
    }

    /// Streams an async reader to `PUT /api/v1/runner-nodes/blobs/{bucket}?key=...&sha256=...`
    /// with end-to-end SHA-256 verification on the control plane.
    pub async fn upload_stream<R>(
        &self,
        bucket: &str,
        key: &str,
        sha256: &str,
        content_length: Option<u64>,
        content_type: &str,
        reader: R,
    ) -> Result<UploadedCasBlob, NodeError>
    where
        R: AsyncRead + Send + Sync + Unpin + 'static,
    {
        let sha = normalize_sha256_hex(sha256)?;
        let url = self.build_put_url(bucket, key, &sha)?;
        let ct = if content_type.trim().is_empty() {
            "application/octet-stream"
        } else {
            content_type.trim()
        };

        let body = reqwest::Body::wrap_stream(ReaderStream::new(reader));
        let mut req = self
            .authorize(self.client.put(url))
            .header(reqwest::header::CONTENT_TYPE, ct);
        if let Some(len) = content_length {
            req = req.header(reqwest::header::CONTENT_LENGTH, len);
        }
        let resp = req.body(body).send().await?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            let text = resp.text().await.unwrap_or_default();
            return Err(NodeError::Auth(format!(
                "cas blob PUT unauthorized ({status}): {text}"
            )));
        }
        if !status.is_success() {
            let code = status.as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(NodeError::HttpStatus {
                status: code,
                body: text,
            });
        }

        let text = resp.text().await.unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(UploadedCasBlob {
                sha256: sha,
                content_type: ct.to_string(),
                size: content_length.unwrap_or(0),
            });
        }
        let parsed: UploadedCasBlob = serde_json::from_str(&text)?;
        Ok(parsed)
    }

    /// Computes SHA-256 of `file_path` via streaming read and streams it via
    /// `PUT /api/v1/runner-nodes/blobs/{bucket}?key=...&sha256=...`.
    pub async fn upload_file(
        &self,
        bucket: &str,
        key: &str,
        file_path: &Path,
        content_type: &str,
    ) -> Result<UploadedCasBlob, NodeError> {
        let mut hashing_file = File::open(file_path).await?;
        let mut hasher = Sha256::new();
        let mut total_bytes: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = hashing_file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total_bytes = total_bytes.saturating_add(n as u64);
        }
        let sha = hex::encode(hasher.finalize());
        let upload_file = File::open(file_path).await?;
        let uploaded = self
            .upload_stream(
                bucket,
                key,
                &sha,
                Some(total_bytes),
                content_type,
                upload_file,
            )
            .await?;
        self.seed_cache_from_file(&sha, file_path, total_bytes)
            .await;
        Ok(uploaded)
    }

    /// Uploads `body` to `PUT /api/v1/runner-nodes/blobs/{bucket}?key=...&sha256=...`
    /// with end-to-end SHA-256 verification and seeds the local CAS disk cache.
    pub async fn upload_verified(
        &self,
        bucket: &str,
        key: &str,
        body: impl Into<Bytes>,
        content_type: &str,
    ) -> Result<UploadedCasBlob, NodeError> {
        self.upload_bytes(bucket, key, body.into(), content_type)
            .await
    }

    /// Streams in-memory `bytes` to `PUT /api/v1/runner-nodes/blobs/{bucket}?key=...&sha256=...`
    /// and populates the local SHA-256 disk cache if within `max_cache_bytes`.
    pub async fn upload_bytes(
        &self,
        bucket: &str,
        key: &str,
        bytes: Bytes,
        content_type: &str,
    ) -> Result<UploadedCasBlob, NodeError> {
        let sha = hex::encode(Sha256::digest(&bytes));
        let len = bytes.len() as u64;
        let cursor = std::io::Cursor::new(bytes.clone());
        let uploaded = self
            .upload_stream(bucket, key, &sha, Some(len), content_type, cursor)
            .await?;
        if self.max_cache_bytes > 0 && len <= self.max_cache_bytes {
            let dest = self.cas_path_for_normalized(&sha);
            if fs::metadata(&dest).await.is_err()
                && let Ok((mut tmp, tmp_path, mut cleanup)) = self.open_temp_file("seed").await
                && tmp.write_all(&bytes).await.is_ok()
                && tmp.flush().await.is_ok()
            {
                drop(tmp);
                if let Some(parent) = dest.parent() {
                    let _ = fs::create_dir_all(parent).await;
                }
                if fs::rename(&tmp_path, &dest).await.is_ok() {
                    cleanup.disarm();
                    self.touch_path(&dest);
                    self.evict_to_budget(Some(&dest)).await;
                }
            }
        }
        Ok(uploaded)
    }

    async fn seed_cache_from_file(&self, sha: &str, source: &Path, len: u64) {
        if self.max_cache_bytes == 0 || len > self.max_cache_bytes {
            return;
        }
        let dest = self.cas_path_for_normalized(sha);
        if fs::metadata(&dest).await.is_ok() {
            return;
        }
        if let Ok((tmp, tmp_path, mut cleanup)) = self.open_temp_file("seedf").await {
            drop(tmp);
            if fs::copy(source, &tmp_path).await.is_ok() {
                if let Some(parent) = dest.parent() {
                    let _ = fs::create_dir_all(parent).await;
                }
                if fs::rename(&tmp_path, &dest).await.is_ok() {
                    cleanup.disarm();
                    self.touch_path(&dest);
                    self.evict_to_budget(Some(&dest)).await;
                }
            }
        }
    }

    async fn evict_to_budget(&self, protected: Option<&Path>) {
        let _guard = self.evict_lock.lock().await;
        let Ok(mut shards) = fs::read_dir(&self.cas_dir).await else {
            return;
        };

        let mut entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total_bytes: u64 = 0;

        while let Ok(Some(shard_entry)) = shards.next_entry().await {
            let shard_name = shard_entry.file_name();
            if shard_name.to_string_lossy().starts_with('.') {
                continue;
            }
            let shard_path = shard_entry.path();
            let Ok(mut files) = fs::read_dir(&shard_path).await else {
                continue;
            };
            while let Ok(Some(file_entry)) = files.next_entry().await {
                let path = file_entry.path();
                if let Ok(meta) = file_entry.metadata().await
                    && meta.is_file()
                {
                    let len = meta.len();
                    let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                    total_bytes = total_bytes.saturating_add(len);
                    entries.push((path, len, mtime));
                }
            }
        }

        if total_bytes <= self.max_cache_bytes {
            return;
        }

        // Oldest modified time first (LRU eviction).
        entries.sort_by_key(|(_, _, mtime)| *mtime);

        for (path, len, _) in entries {
            if total_bytes <= self.max_cache_bytes {
                break;
            }
            if protected.is_some_and(|p| p == path && len <= self.max_cache_bytes) {
                continue;
            }
            if fs::remove_file(&path).await.is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
            }
        }
    }
}
