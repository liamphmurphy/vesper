//! Host-side strictly-downward pull-through package cache served to microVMs at
//! `http://cache.vesper.internal`.
//!
//! Ported from `server/internal/runner/microvm/cache.go`. Guest VMs can read
//! through host upstream fetches (`/goproxy/`, `/npm/`, `/nix/`, `/v2/`) but
//! can never push to or pollute shared host caches.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use bytes::Bytes;
use http::header::{
    ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH, WWW_AUTHENTICATE,
};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use rand::Rng as _;
use regex::Regex;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

use super::egress::INTERNAL_CACHE_HOST;

pub const CACHE_KIND_GOMOD: &str = "gomod";
pub const CACHE_KIND_NPM: &str = "npm";
pub const CACHE_KIND_NIX: &str = "nix";
pub const CACHE_KIND_OCI: &str = "oci";
pub const CACHE_KIND_CRATES: &str = "crates";
pub const CACHE_KIND_BUILD: &str = "build";
pub const CACHE_KIND_GIT: &str = "git";

/// Throttles mtime updates on immutable cache hits so LRU/age eviction
/// preserves actively used artifacts without per-hit syscall churn.
pub const DEFAULT_CACHE_HIT_TOUCH_INTERVAL: Duration = Duration::from_secs(6 * 3600);

/// Keeps unreferenced Nix cache artifacts warm across at least two bi-weekly
/// pin refreshes before eviction.
pub const DEFAULT_NIX_CACHE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// Caps the host pull-through Nix cache at 8 GiB.
pub const DEFAULT_NIX_CACHE_MAX_BYTES: u64 = 8 << 30;

/// Caps the host pull-through crates.io cache at 8 GiB.
pub const DEFAULT_CRATES_CACHE_MAX_BYTES: u64 = 8 << 30;

/// Caps the host per-repo compiled Rust build cache (`sccache`) at 12 GiB total.
pub const DEFAULT_BUILD_CACHE_MAX_BYTES: u64 = 12 << 30;

/// Caps any single repository's build cache namespace at 6 GiB.
pub const DEFAULT_BUILD_CACHE_PER_REPO_MAX_BYTES: u64 = 6 << 30;

/// Evicts unreferenced build cache objects older than 14 days.
pub const DEFAULT_BUILD_CACHE_MAX_AGE: Duration = Duration::from_secs(14 * 24 * 3600);

/// Caps the host bare git mirror cache at 10 GiB.
pub const DEFAULT_GIT_CACHE_MAX_BYTES: u64 = 10 << 30;

/// Evicts unreferenced host bare git mirrors older than 30 days.
pub const DEFAULT_GIT_CACHE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// Max single compiled artifact object accepted by the WebDAV build cache (256 MiB).
pub const MAX_BUILD_CACHE_OBJECT_BYTES: usize = 256 << 20;

/// Max XML request body accepted on WebDAV `PROPFIND` requests (64 KiB).
const MAX_BUILD_CACHE_PROPFIND_BYTES: usize = 64 << 10;

const MAX_CACHE_BODY_BYTES: usize = 512 << 20;
const MAX_BEARER_BODY_BYTES: usize = 1 << 20;
const NIX_KEY_NAME: &str = "vesper-cache-1";

static HEADER_VESPER_CACHE: HeaderName = HeaderName::from_static("x-vesper-cache");
static HEADER_DOCKER_CONTENT_DIGEST: HeaderName = HeaderName::from_static("docker-content-digest");
static HEADER_DOCKER_API_VERSION: HeaderName =
    HeaderName::from_static("docker-distribution-api-version");

/// In-process request extension marking a cache request as offline-only (local
/// disk hits only, zero upstream fetches). Because this lives in
/// `http::Extensions` rather than HTTP headers, guest VMs cannot spoof it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheOfflineOnly(pub bool);

/// Attaches the offline-only flag to an HTTP request's in-process extensions.
pub fn with_cache_offline_only<B>(
    mut req: http::Request<B>,
    offline_only: bool,
) -> http::Request<B> {
    req.extensions_mut().insert(CacheOfflineOnly(offline_only));
    req
}

/// Reports whether a request is restricted to local disk cache hits only.
pub fn is_cache_offline_only<B>(req: &http::Request<B>) -> bool {
    req.extensions()
        .get::<CacheOfflineOnly>()
        .is_some_and(|flag| flag.0)
}

/// In-process request extension scoping `/build/rust/` WebDAV objects to a
/// single attached repository. Injected strictly by [`super::egress::Egress`]
/// on the host so guest VMs can never pick or traverse into another repo's
/// compiled build cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildCacheScope {
    pub repo_key: String,
}

/// Attaches a [`BuildCacheScope`] to an HTTP request's in-process extensions.
pub fn with_build_cache_scope<B>(
    mut req: http::Request<B>,
    scope: BuildCacheScope,
) -> http::Request<B> {
    req.extensions_mut().insert(scope);
    req
}

/// Reads the host-injected [`BuildCacheScope`] from an HTTP request.
pub fn build_cache_scope_of<B>(req: &http::Request<B>) -> Option<&BuildCacheScope> {
    req.extensions().get::<BuildCacheScope>()
}

/// Computes a safe, deterministic SHA-256 hex prefix (32 hex chars) keying a
/// repository's build cache namespace on host disk.
pub fn build_cache_repo_hash(repo_url: &str) -> String {
    let normalized = repo_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..16])
}

/// Read-only EROFS drive descriptor for attaching compacted cache snapshots to
/// newly booted microVMs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErofsDrive {
    pub path: String,
    pub read_only: bool,
}

/// Alias matching Go's `DriveSpec` return type for `latest_erofs_drives`.
pub type DriveSpec = ErofsDrive;

/// Errors returned by [`CacheStore`] construction and maintenance operations.
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("microvm: cache dir is required")]
    MissingDir,
    #[error("unknown cache kind {0:?}")]
    UnknownKind(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("nix cache key: {0}")]
    NixKey(String),
    #[error("upstream cache fetch disabled while public egress is denied")]
    OfflineOnly,
    #[error("upstream HTTP error: {0}")]
    Http(String),
    #[error("oci auth: {0}")]
    OciAuth(String),
    #[error("mkfs.erofs not found in PATH")]
    MkfsNotFound,
    #[error("mkfs.erofs failed: {0}")]
    MkfsFailed(String),
}

/// Clock callback type used by [`CacheStoreConfig`] for deterministic tests.
pub type ClockFn = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// Configures host-side pull-through caches served to microVMs at
/// `http://cache.vesper.internal`.
#[derive(Clone)]
pub struct CacheStoreConfig {
    pub dir: PathBuf,
    /// Defaults to `https://proxy.golang.org`.
    pub go_upstream: String,
    /// Defaults to `https://registry.npmjs.org`.
    pub npm_upstream: String,
    /// Defaults to `https://cache.nixos.org`.
    pub nix_upstream: String,
    /// Defaults to `https://registry-1.docker.io`.
    pub oci_upstream: String,
    /// Defaults to `https://index.crates.io`.
    pub crates_index_upstream: String,
    /// Defaults to `https://static.crates.io/crates`.
    pub crates_dl_upstream: String,
    pub http_client: Option<reqwest::Client>,
    /// `None` uses [`DEFAULT_CACHE_HIT_TOUCH_INTERVAL`]; `Some(Duration::ZERO)`
    /// disables mtime touches on cache hits.
    pub hit_touch_interval: Option<Duration>,
    /// Optional clock for tests; defaults to [`SystemTime::now`].
    pub now: Option<ClockFn>,
}

impl Default for CacheStoreConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::new(),
            go_upstream: "https://proxy.golang.org".to_owned(),
            npm_upstream: "https://registry.npmjs.org".to_owned(),
            nix_upstream: "https://cache.nixos.org".to_owned(),
            oci_upstream: "https://registry-1.docker.io".to_owned(),
            crates_index_upstream: "https://index.crates.io".to_owned(),
            crates_dl_upstream: "https://static.crates.io/crates".to_owned(),
            http_client: None,
            hit_touch_interval: None,
            now: None,
        }
    }
}

impl std::fmt::Debug for CacheStoreConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheStoreConfig")
            .field("dir", &self.dir)
            .field("go_upstream", &self.go_upstream)
            .field("npm_upstream", &self.npm_upstream)
            .field("nix_upstream", &self.nix_upstream)
            .field("oci_upstream", &self.oci_upstream)
            .field("hit_touch_interval", &self.hit_touch_interval)
            .finish()
    }
}

#[derive(Debug, Default)]
struct CacheCounters {
    hits: AtomicI64,
    misses: AtomicI64,
}

/// Summarizes disk usage and pull-through hit statistics for one cache bucket
/// (`nix`, `oci`, `gomod`, `npm`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheBucketStats {
    pub kind: String,
    pub bytes: i64,
    pub objects: usize,
    pub hits: i64,
    pub misses: i64,
    pub hit_rate: f64,
    pub route_path: String,
}

/// Summarizes all host-side strictly-downward pull-through caches.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheStats {
    pub total_bytes: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nix_public_key: String,
    pub nix_closures: usize,
    pub buckets: Vec<CacheBucketStats>,
}

/// Manages immutable host-side caches, signed Nix binary cache metadata, and
/// EROFS snapshot compaction.
pub struct CacheStore {
    cfg: CacheStoreConfig,
    client: reqwest::Client,
    nix_key_name: String,
    nix_pub_key: String,
    nix_key_pair: Ed25519KeyPair,
    counters: HashMap<&'static str, CacheCounters>,
    write_mu: Mutex<()>,
    compact_mu: AsyncMutex<()>,
}

impl std::fmt::Debug for CacheStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheStore")
            .field("cfg", &self.cfg)
            .field("nix_pub_key", &self.nix_pub_key)
            .finish()
    }
}

impl CacheStore {
    /// Creates a new [`CacheStore`], initializing bucket directories and
    /// loading or generating the persistent Ed25519 Nix cache signing key.
    pub fn new(mut cfg: CacheStoreConfig) -> Result<Self, CacheError> {
        if cfg.dir.as_os_str().is_empty() {
            return Err(CacheError::MissingDir);
        }
        if cfg.go_upstream.is_empty() {
            cfg.go_upstream = "https://proxy.golang.org".to_owned();
        }
        if cfg.npm_upstream.is_empty() {
            cfg.npm_upstream = "https://registry.npmjs.org".to_owned();
        }
        if cfg.nix_upstream.is_empty() {
            cfg.nix_upstream = "https://cache.nixos.org".to_owned();
        }
        if cfg.oci_upstream.is_empty() {
            cfg.oci_upstream = "https://registry-1.docker.io".to_owned();
        }
        if cfg.crates_index_upstream.is_empty() {
            cfg.crates_index_upstream = "https://index.crates.io".to_owned();
        }
        if cfg.crates_dl_upstream.is_empty() {
            cfg.crates_dl_upstream = "https://static.crates.io/crates".to_owned();
        }
        for kind in [
            CACHE_KIND_GOMOD,
            CACHE_KIND_NPM,
            CACHE_KIND_NIX,
            CACHE_KIND_OCI,
            CACHE_KIND_CRATES,
            CACHE_KIND_BUILD,
            "erofs",
        ] {
            fs::create_dir_all(cfg.dir.join(kind))?;
        }
        let client = match cfg.http_client.clone() {
            Some(c) => c,
            None => reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .map_err(|e| CacheError::Http(e.to_string()))?,
        };
        let (nix_key_pair, nix_pub_key) = load_or_create_nix_key(&cfg.dir, NIX_KEY_NAME)?;
        let mut counters = HashMap::with_capacity(6);
        counters.insert(CACHE_KIND_NIX, CacheCounters::default());
        counters.insert(CACHE_KIND_OCI, CacheCounters::default());
        counters.insert(CACHE_KIND_GOMOD, CacheCounters::default());
        counters.insert(CACHE_KIND_NPM, CacheCounters::default());
        counters.insert(CACHE_KIND_CRATES, CacheCounters::default());
        counters.insert(CACHE_KIND_BUILD, CacheCounters::default());

        Ok(Self {
            cfg,
            client,
            nix_key_name: NIX_KEY_NAME.to_owned(),
            nix_pub_key,
            nix_key_pair,
            counters,
            write_mu: Mutex::new(()),
            compact_mu: AsyncMutex::new(()),
        })
    }

    /// Root directory holding all cache buckets on the host.
    pub fn dir(&self) -> &Path {
        &self.cfg.dir
    }

    /// Returns the Nix binary cache public key (`"vesper-cache-1:<base64>"`).
    pub fn nix_public_key(&self) -> &str {
        &self.nix_pub_key
    }

    /// Returns the effective mtime touch throttle interval for immutable hits.
    pub fn hit_touch_interval(&self) -> Duration {
        self.cfg
            .hit_touch_interval
            .unwrap_or(DEFAULT_CACHE_HIT_TOUCH_INTERVAL)
    }

    /// Builds an [`axum::Router`] serving all pull-through cache routes.
    ///
    /// Reads the in-process [`CacheOfflineOnly`] extension from each request so
    /// [`super::egress::Egress`] can enforce offline-only mode without relying
    /// on spoofable HTTP headers.
    pub fn router(self: Arc<Self>) -> Router {
        Router::new().fallback(move |req: Request| {
            let store = Arc::clone(&self);
            async move {
                let offline_only = is_cache_offline_only(&req);
                store.serve_request(req, offline_only).await
            }
        })
    }

    /// Handles a single HTTP request for pull-through caches (`/goproxy/`,
    /// `/npm/`, `/nix/`, `/v2/`, `/crates/`) or repo-scoped WebDAV build cache
    /// (`/build/rust/`).
    pub async fn serve_request(&self, req: Request, offline_only: bool) -> Response {
        let method = req.method().clone();
        let raw_path = req.uri().path().to_owned();
        if raw_path.contains("..") || raw_path.contains('\0') {
            return text_response(StatusCode::BAD_REQUEST, "invalid path\n");
        }
        let cleaned = clean_url_path(&raw_path);

        if cleaned == "/build/rust" || cleaned.starts_with("/build/rust/") {
            return self.handle_build_rust(req, &raw_path).await;
        }

        if method != Method::GET && method != Method::HEAD {
            return text_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "vesper cache is read-only from inside microVMs\n",
            );
        }

        let accept = req
            .headers()
            .get(ACCEPT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let if_none_match = req
            .headers()
            .get(IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let path_and_query = req
            .uri()
            .path_and_query()
            .map(|pq| pq.as_str().to_owned())
            .unwrap_or_else(|| raw_path.clone());

        if cleaned.starts_with("/goproxy/") {
            let rel = raw_path.strip_prefix("/goproxy").unwrap_or("");
            self.handle_goproxy(&method, rel, accept.as_deref(), offline_only)
                .await
        } else if cleaned.starts_with("/npm/") {
            let rel = raw_path.strip_prefix("/npm").unwrap_or("");
            self.handle_npm(&method, rel, accept.as_deref(), offline_only)
                .await
        } else if cleaned.starts_with("/nix/") {
            let rel = raw_path.strip_prefix("/nix").unwrap_or("");
            self.handle_nix(&method, rel, accept.as_deref(), offline_only)
                .await
        } else if cleaned.starts_with("/crates/") {
            let rel = raw_path.strip_prefix("/crates").unwrap_or("");
            self.handle_crates(&method, rel, if_none_match.as_deref(), offline_only)
                .await
        } else if cleaned == "/v2" || cleaned.starts_with("/v2/") {
            self.handle_oci(
                &method,
                &raw_path,
                &path_and_query,
                accept.as_deref(),
                offline_only,
            )
            .await
        } else {
            StatusCode::NOT_FOUND.into_response()
        }
    }

    /// Walks the host pull-through cache directories and combines disk totals
    /// with live hit/miss counters.
    pub fn stats(&self) -> CacheStats {
        const ORDER: [(&str, &str); 6] = [
            (CACHE_KIND_NIX, "/nix/"),
            (CACHE_KIND_OCI, "/v2/"),
            (CACHE_KIND_GOMOD, "/goproxy/"),
            (CACHE_KIND_NPM, "/npm/"),
            (CACHE_KIND_CRATES, "/crates/"),
            (CACHE_KIND_BUILD, "/build/rust/"),
        ];

        let mut out = CacheStats {
            total_bytes: 0,
            nix_public_key: self.nix_pub_key.clone(),
            nix_closures: 0,
            buckets: Vec::with_capacity(ORDER.len()),
        };

        for (kind, route) in ORDER {
            let mut bytes_total: i64 = 0;
            let mut obj_count: usize = 0;
            let mut nix_closures: usize = 0;
            let dir = self.cfg.dir.join(kind);
            walk_files(&dir, &mut |path, meta| {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with(".tmp-") {
                    return;
                }
                bytes_total += meta.len() as i64;
                obj_count += 1;
                if kind == CACHE_KIND_NIX && name.ends_with(".narinfo") {
                    nix_closures += 1;
                }
            });

            let (hits, misses) = match self.counters.get(kind) {
                Some(ctr) => (
                    ctr.hits.load(Ordering::Relaxed),
                    ctr.misses.load(Ordering::Relaxed),
                ),
                None => (0, 0),
            };
            let total = hits + misses;
            let hit_rate = if total > 0 {
                hits as f64 / total as f64
            } else {
                0.0
            };
            if kind == CACHE_KIND_NIX {
                out.nix_closures = nix_closures;
            }
            out.total_bytes += bytes_total;
            out.buckets.push(CacheBucketStats {
                kind: kind.to_owned(),
                bytes: bytes_total,
                objects: obj_count,
                hits,
                misses,
                hit_rate,
                route_path: route.to_owned(),
            });
        }
        out
    }

    /// Deletes cached files in `kind` (`"nix"`, `"oci"`, `"gomod"`, `"npm"`, or
    /// `""`/`"all"`) without touching the Nix signing key or EROFS snapshots.
    /// Returns `(freed_bytes, removed_files)`.
    pub fn prune(&self, kind: &str) -> Result<(i64, usize), CacheError> {
        let kinds = resolve_kinds(kind)?;
        let _guard = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut freed_bytes: i64 = 0;
        let mut removed: usize = 0;
        for k in kinds {
            let dir = self.cfg.dir.join(k);
            walk_files(&dir, &mut |_path, meta| {
                freed_bytes += meta.len() as i64;
                removed += 1;
            });
            if dir.exists() {
                fs::remove_dir_all(&dir)?;
            }
            fs::create_dir_all(&dir)?;
        }
        Ok((freed_bytes, removed))
    }

    /// Evicts cached files in `kind` older than `max_age` (when non-zero), then
    /// evicts least-recently-used files (oldest mtime first) until total size
    /// is at or below `max_bytes` (when non-zero).
    pub fn prune_lru(
        &self,
        kind: &str,
        max_age: Duration,
        max_bytes: u64,
    ) -> Result<(i64, usize), CacheError> {
        if max_age.is_zero() && max_bytes == 0 {
            return Ok((0, 0));
        }
        let kinds = resolve_kinds(kind)?;

        let _guard = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.now();
        let mut entries: Vec<LruEntry> = Vec::new();
        let mut dirs: Vec<PathBuf> = Vec::new();

        for k in kinds {
            let root = self.cfg.dir.join(k);
            collect_lru_entries(&root, &root, &mut entries, &mut dirs);
        }

        let mut freed_bytes: i64 = 0;
        let mut removed: usize = 0;
        let mut remaining: Vec<LruEntry> = Vec::with_capacity(entries.len());
        let mut remaining_bytes: u64 = 0;

        // Pass 1: age eviction.
        for e in entries {
            let age = now.duration_since(e.mod_time).unwrap_or(Duration::ZERO);
            if !max_age.is_zero() && age > max_age {
                match fs::remove_file(&e.path) {
                    Ok(()) => {
                        freed_bytes += e.size as i64;
                        removed += 1;
                        continue;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => {}
                }
            }
            remaining_bytes = remaining_bytes.saturating_add(e.size);
            remaining.push(e);
        }

        // Pass 2: LRU size cap eviction (oldest mtime first).
        if max_bytes > 0 && remaining_bytes > max_bytes {
            remaining.sort_by(|a, b| {
                a.mod_time
                    .cmp(&b.mod_time)
                    .then_with(|| a.path.cmp(&b.path))
            });
            for e in remaining {
                if remaining_bytes <= max_bytes {
                    break;
                }
                match fs::remove_file(&e.path) {
                    Ok(()) => {
                        freed_bytes += e.size as i64;
                        remaining_bytes = remaining_bytes.saturating_sub(e.size);
                        removed += 1;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        remaining_bytes = remaining_bytes.saturating_sub(e.size);
                    }
                    Err(_) => {}
                }
            }
        }

        // Best-effort cleanup of empty subdirectories deepest-first.
        if removed > 0 && !dirs.is_empty() {
            dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
            for d in dirs {
                let _ = fs::remove_dir(d);
            }
        }

        Ok((freed_bytes, removed))
    }

    /// Enforces age, per-repo byte cap, and total byte cap on the per-repo
    /// compiled build cache (`CACHE_KIND_BUILD`).
    pub fn prune_build_cache_lru(
        &self,
        max_age: Duration,
        max_total_bytes: u64,
        max_per_repo_bytes: u64,
    ) -> Result<(i64, usize), CacheError> {
        let mut total_freed: i64 = 0;
        let mut total_removed: usize = 0;

        let build_root = self.cfg.dir.join(CACHE_KIND_BUILD);
        if max_per_repo_bytes > 0
            && let Ok(rd) = fs::read_dir(&build_root)
        {
            let _guard = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
            let now = self.now();
            for entry in rd.flatten() {
                let repo_dir = entry.path();
                if !repo_dir.is_dir() {
                    continue;
                }
                let mut entries: Vec<LruEntry> = Vec::new();
                let mut dirs = Vec::new();
                collect_lru_entries(&repo_dir, &repo_dir, &mut entries, &mut dirs);
                let mut remaining = Vec::with_capacity(entries.len());
                let mut remaining_bytes: u64 = 0;
                for e in entries {
                    let age = now.duration_since(e.mod_time).unwrap_or(Duration::ZERO);
                    if !max_age.is_zero() && age > max_age && fs::remove_file(&e.path).is_ok() {
                        total_freed += e.size as i64;
                        total_removed += 1;
                        continue;
                    }
                    remaining_bytes = remaining_bytes.saturating_add(e.size);
                    remaining.push(e);
                }
                if remaining_bytes > max_per_repo_bytes {
                    remaining.sort_by(|a, b| {
                        a.mod_time
                            .cmp(&b.mod_time)
                            .then_with(|| a.path.cmp(&b.path))
                    });
                    for e in remaining {
                        if remaining_bytes <= max_per_repo_bytes {
                            break;
                        }
                        if fs::remove_file(&e.path).is_ok() {
                            total_freed += e.size as i64;
                            remaining_bytes = remaining_bytes.saturating_sub(e.size);
                            total_removed += 1;
                        }
                    }
                }
                dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
                for d in dirs {
                    let _ = fs::remove_dir(d);
                }
                let _ = fs::remove_dir(&repo_dir);
            }
        }

        let (f, r) = self.prune_lru(CACHE_KIND_BUILD, max_age, max_total_bytes)?;
        total_freed += f;
        total_removed += r;
        Ok((total_freed, total_removed))
    }

    /// Returns read-only cache EROFS drives for newly booted microVMs.
    pub fn latest_erofs_drives(&self) -> Vec<DriveSpec> {
        let erofs_dir = self.cfg.dir.join("erofs");
        let Ok(entries) = fs::read_dir(&erofs_dir) else {
            return Vec::new();
        };
        let mut latest: HashMap<&'static str, String> = HashMap::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".erofs") {
                continue;
            }
            for kind in [
                CACHE_KIND_GOMOD,
                CACHE_KIND_NPM,
                CACHE_KIND_NIX,
                CACHE_KIND_OCI,
            ] {
                let prefix = format!("cache-{kind}-");
                if name.starts_with(&prefix) {
                    let replace = latest.get(kind).is_none_or(|prev| name > *prev);
                    if replace {
                        latest.insert(kind, name.clone());
                    }
                }
            }
        }
        let mut kinds: Vec<&'static str> = latest.keys().copied().collect();
        kinds.sort_unstable();
        kinds
            .into_iter()
            .filter_map(|k| {
                latest.get(k).map(|fname| DriveSpec {
                    path: erofs_dir.join(fname).to_string_lossy().into_owned(),
                    read_only: true,
                })
            })
            .collect()
    }

    /// Packs a cache kind directory into a generation-stamped EROFS drive if
    /// `mkfs.erofs` is available on `PATH`.
    pub async fn compact_to_erofs(&self, kind: &str) -> Result<PathBuf, CacheError> {
        let _guard = self.compact_mu.lock().await;
        let mkfs = find_in_path("mkfs.erofs").ok_or(CacheError::MkfsNotFound)?;
        let src_dir = self.cfg.dir.join(kind);
        fs::metadata(&src_dir)?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let out_name = format!("cache-{kind}-{nanos}.erofs");
        let dst = self.cfg.dir.join("erofs").join(out_name);
        let tmp = PathBuf::from(format!("{}.tmp", dst.display()));
        let _ = fs::remove_file(&tmp);

        let label = format!("cache-{kind}");
        let output = tokio::process::Command::new(mkfs)
            .arg("-L")
            .arg(&label)
            .arg(&tmp)
            .arg(&src_dir)
            .output()
            .await?;
        if !output.status.success() {
            let _ = fs::remove_file(&tmp);
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Err(CacheError::MkfsFailed(combined));
        }
        if let Err(err) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            return Err(CacheError::Io(err));
        }
        Ok(dst)
    }

    fn now(&self) -> SystemTime {
        match &self.cfg.now {
            Some(clock) => clock(),
            None => SystemTime::now(),
        }
    }

    fn record_hit(&self, kind: &str) {
        if let Some(ctr) = self.counters.get(kind) {
            ctr.hits.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn record_miss(&self, kind: &str) {
        if let Some(ctr) = self.counters.get(kind) {
            ctr.misses.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn touch_hit_mtime(&self, disk_path: &Path, mod_time: SystemTime, now: SystemTime) {
        let interval = self.hit_touch_interval();
        if interval.is_zero() {
            return;
        }
        let elapsed = now.duration_since(mod_time).unwrap_or(Duration::ZERO);
        if elapsed < interval {
            return;
        }
        if let Ok(file) = OpenOptions::new().write(true).open(disk_path) {
            let _ = file.set_modified(now);
        }
    }

    fn cache_path_for(&self, kind: &str, rel: &str) -> Option<PathBuf> {
        let cleaned = clean_url_path(rel);
        if cleaned == "/" || cleaned.contains("..") {
            return None;
        }
        let trimmed = cleaned.trim_start_matches('/');
        let root = self.cfg.dir.join(kind);
        let full = root.join(trimmed);
        if !full.starts_with(&root) || full == root {
            return None;
        }
        Some(full)
    }

    fn write_atomic(&self, dst: &Path, data: &[u8]) -> Result<(), std::io::Error> {
        let _guard = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        let parent = dst.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent dir")
        })?;
        fs::create_dir_all(parent)?;
        let suffix: u64 = rand::thread_rng().r#gen();
        let tmp_path = parent.join(format!(".tmp-{suffix:016x}"));
        let write_res = (|| -> Result<(), std::io::Error> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            file.write_all(data)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                file.set_permissions(fs::Permissions::from_mode(0o644))?;
            }
            file.sync_data()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp_path, dst) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_cached_or_fetch<F>(
        &self,
        method: &Method,
        kind: &str,
        key_rel: &str,
        upstream_url: &str,
        ttl: Duration,
        accept: Option<&str>,
        offline_only: bool,
        transform: Option<F>,
    ) -> Response
    where
        F: FnOnce(Vec<u8>) -> Vec<u8>,
    {
        let Some(disk_path) = self.cache_path_for(kind, key_rel) else {
            return text_response(StatusCode::BAD_REQUEST, "bad cache key\n");
        };

        if let Ok(meta) = fs::metadata(&disk_path)
            && meta.is_file()
        {
            let now = self.now();
            let mod_time = meta.modified().unwrap_or(UNIX_EPOCH);
            let fresh =
                ttl.is_zero() || now.duration_since(mod_time).unwrap_or(Duration::ZERO) < ttl;
            if fresh {
                if ttl.is_zero() {
                    self.touch_hit_mtime(&disk_path, mod_time, now);
                }
                if let Ok(bytes) = fs::read(&disk_path) {
                    self.record_hit(kind);
                    return build_cache_response(
                        StatusCode::OK,
                        "HIT",
                        None,
                        method == Method::HEAD,
                        Bytes::from(bytes),
                    );
                }
            }
        }

        if offline_only {
            self.record_miss(kind);
            return build_offline_denied_response();
        }

        let mut req_builder = self.client.request(method.clone(), upstream_url);
        if let Some(acc) = accept {
            req_builder = req_builder.header(ACCEPT, acc);
        }
        let res = match req_builder.send().await {
            Ok(r) => r,
            Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
        };

        let status = res.status();
        let headers = res.headers().clone();
        if status != StatusCode::OK {
            let body = if *method == Method::GET {
                read_bounded_body(res, MAX_CACHE_BODY_BYTES)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            return build_raw_response(status, &headers, Bytes::from(body));
        }

        if *method == Method::HEAD {
            return build_cache_response(
                StatusCode::OK,
                "MISS",
                Some(&headers),
                true,
                Bytes::new(),
            );
        }

        let mut body = match read_bounded_body(res, MAX_CACHE_BODY_BYTES).await {
            Ok(b) => b,
            Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
        };
        if let Some(tx) = transform {
            body = tx(body);
        }
        let _ = self.write_atomic(&disk_path, &body);
        self.record_miss(kind);
        build_cache_response(
            StatusCode::OK,
            "MISS",
            Some(&headers),
            false,
            Bytes::from(body),
        )
    }

    /// Handles Cargo sparse-registry requests under `/crates/`:
    /// - `/crates/index/config.json` (rewritten `dl` pointing to host proxy)
    /// - `/crates/index/{*path}` (pull-through with ETag/`If-None-Match` + `304`)
    /// - `/crates/dl/{crate}/{version}/download` (immutable `.crate` tarballs,
    ///   SHA-256 verified against the cached sparse index `cksum` before commit)
    async fn handle_crates(
        &self,
        method: &Method,
        rel: &str,
        client_if_none_match: Option<&str>,
        offline_only: bool,
    ) -> Response {
        let cleaned = clean_url_path(rel);
        if cleaned == "/index/config.json" {
            let body = format!(
                r#"{{"dl":"http://{INTERNAL_CACHE_HOST}/crates/dl/{{crate}}/{{version}}/download","api":"https://crates.io"}}"#
            );
            let mut resp = build_cache_response(
                StatusCode::OK,
                "HIT",
                None,
                *method == Method::HEAD,
                Bytes::from(body),
            );
            resp.headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            return resp;
        }

        if let Some(index_rel) = cleaned.strip_prefix("/index/") {
            if index_rel.is_empty() || index_rel.contains("..") {
                return text_response(StatusCode::BAD_REQUEST, "invalid crates index path\n");
            }
            let key_rel = format!("/index/{index_rel}");
            let Some(disk_path) = self.cache_path_for(CACHE_KIND_CRATES, &key_rel) else {
                return text_response(StatusCode::BAD_REQUEST, "bad crates index cache key\n");
            };
            let etag_path = PathBuf::from(format!("{}.etag", disk_path.display()));
            let cached_body = fs::read(&disk_path).ok();
            let cached_etag = fs::read_to_string(&etag_path)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());

            // In offline-only mode, serve cached index directly without upstream fetch.
            if offline_only {
                if let Some(bytes) = cached_body {
                    self.record_hit(CACHE_KIND_CRATES);
                    if let (Some(want), Some(have)) = (client_if_none_match, cached_etag.as_deref())
                        && want.trim() == have
                    {
                        let mut resp = StatusCode::NOT_MODIFIED.into_response();
                        resp.headers_mut()
                            .insert(HEADER_VESPER_CACHE.clone(), HeaderValue::from_static("HIT"));
                        if let Ok(hv) = HeaderValue::from_str(have) {
                            resp.headers_mut().insert(ETAG, hv);
                        }
                        return resp;
                    }
                    let mut resp = build_cache_response(
                        StatusCode::OK,
                        "HIT",
                        None,
                        *method == Method::HEAD,
                        Bytes::from(bytes),
                    );
                    if let Some(et) = cached_etag
                        && let Ok(hv) = HeaderValue::from_str(&et)
                    {
                        resp.headers_mut().insert(ETAG, hv);
                    }
                    return resp;
                }
                self.record_miss(CACHE_KIND_CRATES);
                return build_offline_denied_response();
            }

            let upstream_url = format!(
                "{}/{}",
                self.cfg.crates_index_upstream.trim_end_matches('/'),
                index_rel
            );
            let mut rb = self.client.request(method.clone(), &upstream_url);
            if let Some(ref et) = cached_etag
                && cached_body.is_some()
            {
                rb = rb.header(IF_NONE_MATCH, et);
            }
            let res = match rb.send().await {
                Ok(r) => r,
                Err(err) => {
                    // Graceful fallback to cached index if upstream is temporarily unreachable.
                    if let Some(bytes) = cached_body {
                        self.record_hit(CACHE_KIND_CRATES);
                        return build_cache_response(
                            StatusCode::OK,
                            "HIT",
                            None,
                            *method == Method::HEAD,
                            Bytes::from(bytes),
                        );
                    }
                    return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n"));
                }
            };

            let status = res.status();
            let headers = res.headers().clone();
            if status == StatusCode::NOT_MODIFIED
                && let Some(bytes) = cached_body
            {
                let now = self.now();
                if let Ok(meta) = fs::metadata(&disk_path) {
                    let mt = meta.modified().unwrap_or(UNIX_EPOCH);
                    self.touch_hit_mtime(&disk_path, mt, now);
                }
                self.record_hit(CACHE_KIND_CRATES);
                if let (Some(want), Some(have)) = (client_if_none_match, cached_etag.as_deref())
                    && want.trim() == have
                {
                    let mut resp = StatusCode::NOT_MODIFIED.into_response();
                    resp.headers_mut()
                        .insert(HEADER_VESPER_CACHE.clone(), HeaderValue::from_static("HIT"));
                    if let Ok(hv) = HeaderValue::from_str(have) {
                        resp.headers_mut().insert(ETAG, hv);
                    }
                    return resp;
                }
                let mut resp = build_cache_response(
                    StatusCode::OK,
                    "HIT",
                    Some(&headers),
                    *method == Method::HEAD,
                    Bytes::from(bytes),
                );
                if let Some(et) = cached_etag
                    && let Ok(hv) = HeaderValue::from_str(&et)
                {
                    resp.headers_mut().insert(ETAG, hv);
                }
                return resp;
            }

            if status != StatusCode::OK {
                let body = if *method == Method::GET {
                    read_bounded_body(res, MAX_CACHE_BODY_BYTES)
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                return build_raw_response(status, &headers, Bytes::from(body));
            }
            if *method == Method::HEAD {
                return build_cache_response(
                    StatusCode::OK,
                    "MISS",
                    Some(&headers),
                    true,
                    Bytes::new(),
                );
            }
            let body = match read_bounded_body(res, MAX_CACHE_BODY_BYTES).await {
                Ok(b) => b,
                Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
            };
            let _ = self.write_atomic(&disk_path, &body);
            if let Some(et) = headers.get(ETAG).and_then(|v| v.to_str().ok()) {
                let _ = self.write_atomic(&etag_path, et.as_bytes());
            }
            self.record_miss(CACHE_KIND_CRATES);
            return build_cache_response(
                StatusCode::OK,
                "MISS",
                Some(&headers),
                false,
                Bytes::from(body),
            );
        }

        if let Some(dl_rel) = cleaned.strip_prefix("/dl/") {
            // Expect `/dl/{crate}/{version}/download`
            let parts: Vec<&str> = dl_rel.split('/').collect();
            if parts.len() != 3 || parts[2] != "download" {
                return text_response(StatusCode::BAD_REQUEST, "invalid crate download path\n");
            }
            let (crate_name, version) = (parts[0], parts[1]);
            if !is_safe_crate_segment(crate_name) || !is_safe_crate_segment(version) {
                return text_response(StatusCode::BAD_REQUEST, "invalid crate name or version\n");
            }
            let key_rel = format!("/dl/{crate_name}/{crate_name}-{version}.crate");
            let Some(disk_path) = self.cache_path_for(CACHE_KIND_CRATES, &key_rel) else {
                return text_response(StatusCode::BAD_REQUEST, "bad crate download cache key\n");
            };
            if let Ok(meta) = fs::metadata(&disk_path)
                && meta.is_file()
            {
                let now = self.now();
                let mod_time = meta.modified().unwrap_or(UNIX_EPOCH);
                self.touch_hit_mtime(&disk_path, mod_time, now);
                if let Ok(bytes) = fs::read(&disk_path) {
                    self.record_hit(CACHE_KIND_CRATES);
                    return build_cache_response(
                        StatusCode::OK,
                        "HIT",
                        None,
                        *method == Method::HEAD,
                        Bytes::from(bytes),
                    );
                }
            }
            if offline_only {
                self.record_miss(CACHE_KIND_CRATES);
                return build_offline_denied_response();
            }
            let upstream_url = format!(
                "{}/{crate_name}/{crate_name}-{version}.crate",
                self.cfg.crates_dl_upstream.trim_end_matches('/')
            );
            let res = match self
                .client
                .request(method.clone(), &upstream_url)
                .send()
                .await
            {
                Ok(r) => r,
                Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
            };
            let status = res.status();
            let headers = res.headers().clone();
            if status != StatusCode::OK {
                let body = if *method == Method::GET {
                    read_bounded_body(res, MAX_CACHE_BODY_BYTES)
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                return build_raw_response(status, &headers, Bytes::from(body));
            }
            if *method == Method::HEAD {
                return build_cache_response(
                    StatusCode::OK,
                    "MISS",
                    Some(&headers),
                    true,
                    Bytes::new(),
                );
            }
            let body = match read_bounded_body(res, MAX_CACHE_BODY_BYTES).await {
                Ok(b) => b,
                Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
            };
            // Verify SHA-256 against the cached sparse index `cksum` when known.
            if let Some(expected_cksum) = self.cached_crate_cksum(crate_name, version) {
                let actual = hex::encode(Sha256::digest(&body));
                if !actual.eq_ignore_ascii_case(&expected_cksum) {
                    return text_response(
                        StatusCode::BAD_GATEWAY,
                        format!(
                            "crate {crate_name} {version} sha256 mismatch: expected {expected_cksum}, got {actual}\n"
                        ),
                    );
                }
            }
            let _ = self.write_atomic(&disk_path, &body);
            self.record_miss(CACHE_KIND_CRATES);
            return build_cache_response(
                StatusCode::OK,
                "MISS",
                Some(&headers),
                false,
                Bytes::from(body),
            );
        }

        StatusCode::NOT_FOUND.into_response()
    }

    /// Looks up the expected `cksum` for `(crate_name, version)` from a cached
    /// sparse index file on disk, if present.
    fn cached_crate_cksum(&self, crate_name: &str, version: &str) -> Option<String> {
        let lower = crate_name.to_ascii_lowercase();
        let rel = match lower.len() {
            0 => return None,
            1 => format!("/index/1/{lower}"),
            2 => format!("/index/2/{lower}"),
            3 => format!("/index/3/{}/{lower}", &lower[..1]),
            _ => format!("/index/{}/{}/{lower}", &lower[..2], &lower[2..4]),
        };
        let path = self.cache_path_for(CACHE_KIND_CRATES, &rel)?;
        let raw = fs::read_to_string(path).ok()?;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            if v.get("vers").and_then(|x| x.as_str()) == Some(version)
                && let Some(cksum) = v.get("cksum").and_then(|x| x.as_str())
                && cksum.len() == 64
            {
                return Some(cksum.to_owned());
            }
        }
        None
    }

    /// Serves the repo-scoped WebDAV build cache (`/build/rust/{*path}`) used
    /// by `sccache` inside microVMs (`GET`, `HEAD`, `PUT`, `MKCOL`, `PROPFIND`, `DELETE`).
    async fn handle_build_rust(&self, req: Request, raw_path: &str) -> Response {
        let Some(scope) = build_cache_scope_of(&req).cloned() else {
            return text_response(
                StatusCode::FORBIDDEN,
                "vesper build cache requires a host-scoped repository\n",
            );
        };
        if !is_safe_repo_scope_key(&scope.repo_key) {
            return text_response(StatusCode::FORBIDDEN, "invalid build cache scope\n");
        }

        let has_trailing_slash = raw_path.ends_with('/');
        let rel = raw_path
            .strip_prefix("/build/rust")
            .unwrap_or("")
            .trim_matches('/');
        if !is_safe_build_cache_rel(rel) {
            return text_response(StatusCode::BAD_REQUEST, "invalid build cache key\n");
        }

        let repo_root = self.cfg.dir.join(CACHE_KIND_BUILD).join(&scope.repo_key);
        let target_path = if rel.is_empty() {
            repo_root.clone()
        } else {
            repo_root.join(rel)
        };
        if !target_path.starts_with(&repo_root) {
            return text_response(StatusCode::BAD_REQUEST, "invalid build cache key\n");
        }

        let method = req.method().clone();
        if method == Method::GET || method == Method::HEAD {
            if rel.is_empty() {
                return StatusCode::OK.into_response();
            }
            match fs::metadata(&target_path) {
                Ok(meta) if meta.is_file() => {
                    let now = self.now();
                    let mod_time = meta.modified().unwrap_or(UNIX_EPOCH);
                    self.touch_hit_mtime(&target_path, mod_time, now);
                    if method == Method::HEAD {
                        self.record_hit(CACHE_KIND_BUILD);
                        let mut resp = StatusCode::OK.into_response();
                        resp.headers_mut()
                            .insert(HEADER_VESPER_CACHE.clone(), HeaderValue::from_static("HIT"));
                        resp.headers_mut()
                            .insert(CONTENT_LENGTH, HeaderValue::from(meta.len()));
                        return resp;
                    }
                    match fs::read(&target_path) {
                        Ok(bytes) => {
                            self.record_hit(CACHE_KIND_BUILD);
                            build_cache_response(
                                StatusCode::OK,
                                "HIT",
                                None,
                                false,
                                Bytes::from(bytes),
                            )
                        }
                        Err(_) => {
                            self.record_miss(CACHE_KIND_BUILD);
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                }
                _ => {
                    self.record_miss(CACHE_KIND_BUILD);
                    StatusCode::NOT_FOUND.into_response()
                }
            }
        } else if method == Method::PUT {
            if rel.is_empty() || has_trailing_slash {
                return text_response(StatusCode::BAD_REQUEST, "missing build cache object key\n");
            }
            let body = match axum::body::to_bytes(
                req.into_body(),
                MAX_BUILD_CACHE_OBJECT_BYTES.saturating_add(1),
            )
            .await
            {
                Ok(b) if b.len() <= MAX_BUILD_CACHE_OBJECT_BYTES => b,
                Ok(_) => {
                    return text_response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "build cache object exceeds 256 MiB limit\n",
                    );
                }
                Err(err) => {
                    return text_response(
                        StatusCode::BAD_REQUEST,
                        format!("read build cache body: {err}\n"),
                    );
                }
            };
            match self.write_atomic(&target_path, &body) {
                Ok(()) => StatusCode::CREATED.into_response(),
                Err(err) => text_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("write build cache object: {err}\n"),
                ),
            }
        } else if method == Method::DELETE {
            if rel.is_empty() {
                return text_response(StatusCode::BAD_REQUEST, "cannot delete repo root\n");
            }
            match fs::remove_file(&target_path) {
                Ok(()) => StatusCode::NO_CONTENT.into_response(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    StatusCode::NOT_FOUND.into_response()
                }
                Err(err) => text_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("delete build cache object: {err}\n"),
                ),
            }
        } else if method.as_str() == "MKCOL" {
            match fs::create_dir_all(&target_path) {
                Ok(()) => StatusCode::CREATED.into_response(),
                Err(err) => text_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("mkcol build cache dir: {err}\n"),
                ),
            }
        } else if method.as_str() == "PROPFIND" {
            let depth = req
                .headers()
                .get("depth")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("0")
                .to_ascii_lowercase();
            match axum::body::to_bytes(
                req.into_body(),
                MAX_BUILD_CACHE_PROPFIND_BYTES.saturating_add(1),
            )
            .await
            {
                Ok(b) if b.len() <= MAX_BUILD_CACHE_PROPFIND_BYTES => {}
                Ok(_) => {
                    return text_response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "build cache propfind body exceeds 64 KiB limit\n",
                    );
                }
                Err(err) => {
                    return text_response(
                        StatusCode::BAD_REQUEST,
                        format!("read build cache propfind body: {err}\n"),
                    );
                }
            }
            if depth == "infinity" {
                return text_response(
                    StatusCode::FORBIDDEN,
                    "propfind depth infinity is not supported\n",
                );
            }
            if depth != "0" && depth != "1" {
                return text_response(StatusCode::BAD_REQUEST, "invalid propfind depth header\n");
            }

            let (is_dir, content_len, mtime, href) = if rel.is_empty() {
                let _ = fs::create_dir_all(&repo_root);
                let mtime = fs::metadata(&repo_root)
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                let href = if raw_path.ends_with('/') {
                    raw_path.to_owned()
                } else {
                    format!("{raw_path}/")
                };
                (true, 0, mtime, href)
            } else {
                match fs::metadata(&target_path) {
                    Ok(meta) => {
                        let is_dir = meta.is_dir();
                        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                        let href = if is_dir {
                            if raw_path.ends_with('/') {
                                raw_path.to_owned()
                            } else {
                                format!("{raw_path}/")
                            }
                        } else {
                            raw_path.trim_end_matches('/').to_owned()
                        };
                        (is_dir, meta.len(), mtime, href)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    Err(err) => {
                        return text_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("stat build cache entry: {err}\n"),
                        );
                    }
                }
            };

            let mut responses = format_webdav_propfind_entry(&href, is_dir, content_len, mtime);
            if depth == "1"
                && is_dir
                && let Ok(rd) = fs::read_dir(&target_path)
            {
                let mut children: Vec<(String, bool, u64, SystemTime)> = Vec::new();
                for entry in rd.flatten() {
                    let fname = entry.file_name();
                    let Some(name_str) = fname.to_str() else {
                        continue;
                    };
                    if name_str.starts_with(".tmp-") || !is_safe_build_cache_rel(name_str) {
                        continue;
                    }
                    let Ok(cmeta) = entry.metadata() else {
                        continue;
                    };
                    let child_is_dir = cmeta.is_dir();
                    let child_href = if child_is_dir {
                        format!("{href}{name_str}/")
                    } else {
                        format!("{href}{name_str}")
                    };
                    let child_mtime = cmeta.modified().unwrap_or(UNIX_EPOCH);
                    children.push((child_href, child_is_dir, cmeta.len(), child_mtime));
                }
                children.sort_by(|a, b| a.0.cmp(&b.0));
                for (ch_href, ch_dir, ch_len, ch_mtime) in children {
                    responses.push_str(&format_webdav_propfind_entry(
                        &ch_href, ch_dir, ch_len, ch_mtime,
                    ));
                }
            }

            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">{responses}</D:multistatus>"
            );
            Response::builder()
                .status(StatusCode::MULTI_STATUS)
                .header(CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(Body::from(xml))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        } else {
            text_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "unsupported method on build cache\n",
            )
        }
    }

    async fn handle_goproxy(
        &self,
        method: &Method,
        rel: &str,
        accept: Option<&str>,
        offline_only: bool,
    ) -> Response {
        let ttl = if rel.ends_with("/@v/list") || rel.ends_with("/@latest") {
            Duration::from_secs(5 * 60)
        } else {
            Duration::ZERO
        };
        let key_rel = if rel.ends_with("/@v/list") {
            format!("{rel}.txt")
        } else if rel.ends_with("/@latest") {
            format!("{rel}.json")
        } else {
            rel.to_owned()
        };
        let upstream = format!("{}{rel}", self.cfg.go_upstream.trim_end_matches('/'));
        self.serve_cached_or_fetch::<fn(Vec<u8>) -> Vec<u8>>(
            method,
            CACHE_KIND_GOMOD,
            &key_rel,
            &upstream,
            ttl,
            accept,
            offline_only,
            None,
        )
        .await
    }

    async fn handle_npm(
        &self,
        method: &Method,
        rel: &str,
        accept: Option<&str>,
        offline_only: bool,
    ) -> Response {
        let is_tarball = rel.ends_with(".tgz");
        let ttl = if is_tarball {
            Duration::ZERO
        } else {
            Duration::from_secs(5 * 60)
        };
        let key_rel = if is_tarball {
            rel.to_owned()
        } else {
            format!("{}/metadata.json", rel.trim_end_matches('/'))
        };
        let upstream_base = self.cfg.npm_upstream.trim_end_matches('/').to_owned();
        let upstream = format!("{upstream_base}{rel}");
        let mirror_base = format!("http://{INTERNAL_CACHE_HOST}/npm");

        if is_tarball {
            self.serve_cached_or_fetch::<fn(Vec<u8>) -> Vec<u8>>(
                method,
                CACHE_KIND_NPM,
                &key_rel,
                &upstream,
                ttl,
                accept,
                offline_only,
                None,
            )
            .await
        } else {
            self.serve_cached_or_fetch(
                method,
                CACHE_KIND_NPM,
                &key_rel,
                &upstream,
                ttl,
                accept,
                offline_only,
                Some(move |body: Vec<u8>| {
                    replace_bytes(&body, upstream_base.as_bytes(), mirror_base.as_bytes())
                }),
            )
            .await
        }
    }

    async fn handle_nix(
        &self,
        method: &Method,
        rel: &str,
        accept: Option<&str>,
        offline_only: bool,
    ) -> Response {
        if rel == "/nix-cache-info" {
            let body = if *method == Method::HEAD {
                Bytes::new()
            } else {
                Bytes::from_static(b"StoreDir: /nix/store\nWantMassQuery: 1\nPriority: 30\n")
            };
            return Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "text/x-nix-cache-info")
                .body(Body::from(body))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
        let upstream = format!("{}{rel}", self.cfg.nix_upstream.trim_end_matches('/'));
        if rel.ends_with(".narinfo") {
            self.serve_cached_or_fetch(
                method,
                CACHE_KIND_NIX,
                rel,
                &upstream,
                Duration::ZERO,
                accept,
                offline_only,
                Some(|body: Vec<u8>| self.sign_narinfo(&body)),
            )
            .await
        } else {
            self.serve_cached_or_fetch::<fn(Vec<u8>) -> Vec<u8>>(
                method,
                CACHE_KIND_NIX,
                rel,
                &upstream,
                Duration::ZERO,
                accept,
                offline_only,
                None,
            )
            .await
        }
    }

    fn sign_narinfo(&self, raw: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(raw);
        let trimmed = text.trim_end_matches('\n');
        let mut fields: HashMap<String, String> = HashMap::new();
        let mut out_lines: Vec<String> = Vec::new();
        let mut has_sig = false;
        let sig_prefix = format!("{}:", self.nix_key_name);

        for line in trimmed.split('\n') {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                fields.insert(key.to_owned(), val.to_owned());
                if key == "Sig" && val.starts_with(&sig_prefix) {
                    has_sig = true;
                }
            }
            out_lines.push(line.to_owned());
        }

        if !has_sig
            && let (Some(store_path), Some(nar_hash), Some(nar_size)) = (
                fields.get("StorePath").filter(|s| !s.is_empty()),
                fields.get("NarHash").filter(|s| !s.is_empty()),
                fields.get("NarSize").filter(|s| !s.is_empty()),
            )
        {
            let refs: Vec<String> = fields
                .get("References")
                .map(|r| {
                    r.split_whitespace()
                        .map(|item| {
                            if item.starts_with("/nix/store/") {
                                item.to_owned()
                            } else {
                                format!("/nix/store/{item}")
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let fp = format!("1;{store_path};{nar_hash};{nar_size};{}", refs.join(" "));
            let sig = self.nix_key_pair.sign(fp.as_bytes());
            out_lines.push(format!(
                "Sig: {}:{encoded}",
                self.nix_key_name,
                encoded = BASE64_STD.encode(sig.as_ref())
            ));
        }

        let mut out = out_lines.join("\n");
        out.push('\n');
        out.into_bytes()
    }

    async fn handle_oci(
        &self,
        method: &Method,
        raw_path: &str,
        path_and_query: &str,
        accept: Option<&str>,
        offline_only: bool,
    ) -> Response {
        if raw_path == "/v2" || raw_path == "/v2/" {
            return Response::builder()
                .status(StatusCode::OK)
                .header(HEADER_DOCKER_API_VERSION.clone(), "registry/2.0")
                .body(Body::empty())
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }

        if let Some(digest) = extract_oci_blob_digest(raw_path) {
            let hex_digest = digest.strip_prefix("sha256:").unwrap_or("");
            let key_rel = format!("blobs/{hex_digest}");
            let disk_path = self.cache_path_for(CACHE_KIND_OCI, &key_rel);

            if let Some(ref dp) = disk_path
                && let Ok(meta) = fs::metadata(dp)
                && meta.is_file()
            {
                let mod_time = meta.modified().unwrap_or(UNIX_EPOCH);
                self.touch_hit_mtime(dp, mod_time, self.now());
                if let Ok(bytes) = fs::read(dp) {
                    self.record_hit(CACHE_KIND_OCI);
                    let mut resp = build_cache_response(
                        StatusCode::OK,
                        "HIT",
                        None,
                        *method == Method::HEAD,
                        Bytes::from(bytes),
                    );
                    if let Ok(val) = HeaderValue::from_str(&digest) {
                        resp.headers_mut()
                            .insert(HEADER_DOCKER_CONTENT_DIGEST.clone(), val);
                    }
                    return resp;
                }
            }

            if offline_only {
                self.record_miss(CACHE_KIND_OCI);
                return build_offline_denied_response();
            }

            let upstream_url = format!("{}{raw_path}", self.cfg.oci_upstream.trim_end_matches('/'));
            let res = match self
                .do_oci_upstream(offline_only, method, &upstream_url, accept)
                .await
            {
                Ok(r) => r,
                Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
            };

            let status = res.status();
            let headers = res.headers().clone();
            if status != StatusCode::OK {
                let body = read_bounded_body(res, MAX_CACHE_BODY_BYTES)
                    .await
                    .unwrap_or_default();
                return build_raw_response(status, &headers, Bytes::from(body));
            }
            if *method == Method::HEAD {
                return build_cache_response(
                    StatusCode::OK,
                    "MISS",
                    Some(&headers),
                    true,
                    Bytes::new(),
                );
            }

            let body = match read_bounded_body(res, MAX_CACHE_BODY_BYTES).await {
                Ok(b) => b,
                Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
            };
            let actual_hex = hex::encode(Sha256::digest(&body));
            if actual_hex != hex_digest {
                return text_response(StatusCode::BAD_GATEWAY, "OCI blob digest mismatch\n");
            }
            if let Some(ref dp) = disk_path {
                let _ = self.write_atomic(dp, &body);
            }
            self.record_miss(CACHE_KIND_OCI);
            let mut resp = build_cache_response(
                StatusCode::OK,
                "MISS",
                Some(&headers),
                false,
                Bytes::from(body),
            );
            if let Ok(val) = HeaderValue::from_str(&digest) {
                resp.headers_mut()
                    .insert(HEADER_DOCKER_CONTENT_DIGEST.clone(), val);
            }
            return resp;
        }

        // Manifest / tag references proxy through (not cached immutably so tags stay fresh).
        if offline_only {
            return build_offline_denied_response();
        }
        let upstream_url = format!(
            "{}{path_and_query}",
            self.cfg.oci_upstream.trim_end_matches('/')
        );
        let res = match self
            .do_oci_upstream(offline_only, method, &upstream_url, accept)
            .await
        {
            Ok(r) => r,
            Err(err) => return text_response(StatusCode::BAD_GATEWAY, format!("{err}\n")),
        };
        let status = res.status();
        let headers = res.headers().clone();
        let body = if *method == Method::HEAD {
            Vec::new()
        } else {
            read_bounded_body(res, MAX_CACHE_BODY_BYTES)
                .await
                .unwrap_or_default()
        };
        build_raw_response(status, &headers, Bytes::from(body))
    }

    /// Sends an upstream OCI registry request with automatic Bearer
    /// `WWW-Authenticate` token exchange. Refuses immediately when
    /// `offline_only` is true as defense-in-depth.
    pub(crate) async fn do_oci_upstream(
        &self,
        offline_only: bool,
        method: &Method,
        raw_url: &str,
        accept: Option<&str>,
    ) -> Result<reqwest::Response, CacheError> {
        if offline_only {
            return Err(CacheError::OfflineOnly);
        }
        let send_with_token = |tok: Option<&str>| {
            let mut rb = self.client.request(method.clone(), raw_url);
            if let Some(acc) = accept {
                rb = rb.header(ACCEPT, acc);
            }
            if let Some(t) = tok {
                rb = rb.header(AUTHORIZATION, format!("Bearer {t}"));
            }
            rb.send()
        };

        let res = send_with_token(None)
            .await
            .map_err(|e| CacheError::Http(e.to_string()))?;
        if res.status() != StatusCode::UNAUTHORIZED {
            return Ok(res);
        }
        let www_auth = res
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        drop(res);

        let tok = fetch_bearer_token(&self.client, &www_auth).await?;
        send_with_token(Some(&tok))
            .await
            .map_err(|e| CacheError::Http(e.to_string()))
    }
}

async fn fetch_bearer_token(
    client: &reqwest::Client,
    challenge: &str,
) -> Result<String, CacheError> {
    let rest = challenge
        .strip_prefix("Bearer ")
        .ok_or_else(|| CacheError::OciAuth("unsupported auth challenge".to_owned()))?;
    let mut params: HashMap<String, String> = HashMap::new();
    for part in rest.split(',') {
        if let Some((k, v)) = part.trim().split_once('=') {
            params.insert(k.trim().to_owned(), v.trim().trim_matches('"').to_owned());
        }
    }
    let realm = params
        .get("realm")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CacheError::OciAuth("missing bearer realm".to_owned()))?;
    let mut url =
        Url::parse(realm).map_err(|e| CacheError::OciAuth(format!("invalid realm url: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        if let Some(service) = params.get("service").filter(|s| !s.is_empty()) {
            pairs.append_pair("service", service);
        }
        if let Some(scope) = params.get("scope").filter(|s| !s.is_empty()) {
            pairs.append_pair("scope", scope);
        }
    }
    let res = client
        .get(url)
        .send()
        .await
        .map_err(|e| CacheError::OciAuth(e.to_string()))?;
    if res.status() != StatusCode::OK {
        return Err(CacheError::OciAuth(format!(
            "token status {}",
            res.status().as_u16()
        )));
    }
    let body = read_bounded_body(res, MAX_BEARER_BODY_BYTES)
        .await
        .map_err(|e| CacheError::OciAuth(e.to_string()))?;
    let json: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|_| CacheError::OciAuth("invalid bearer token json".to_owned()))?;
    if let Some(tok) = json
        .get("token")
        .or_else(|| json.get("access_token"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return Ok(tok.to_owned());
    }
    Err(CacheError::OciAuth(
        "no token in bearer response".to_owned(),
    ))
}

fn load_or_create_nix_key(
    dir: &Path,
    key_name: &str,
) -> Result<(Ed25519KeyPair, String), CacheError> {
    let key_path = dir.join("nix-cache-key.ed25519");
    if let Ok(raw_text) = fs::read_to_string(&key_path)
        && let Ok(decoded) = BASE64_STD.decode(raw_text.trim())
    {
        // Go's crypto/ed25519 stores 64 bytes: seed(32) || pubkey(32).
        let loaded = if decoded.len() == 64 {
            Ed25519KeyPair::from_seed_and_public_key(&decoded[..32], &decoded[32..64]).ok()
        } else {
            Ed25519KeyPair::from_pkcs8(&decoded).ok()
        };
        if let Some(kp) = loaded {
            let pub_b64 = BASE64_STD.encode(kp.public_key().as_ref());
            return Ok((kp, format!("{key_name}:{pub_b64}")));
        }
    }

    let rng = SystemRandom::new();
    let mut seed = [0u8; 32];
    rng.fill(&mut seed)
        .map_err(|_| CacheError::NixKey("failed to generate random seed".to_owned()))?;
    let kp = Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|e| CacheError::NixKey(format!("key generation failed: {e}")))?;
    let pub_bytes = kp.public_key().as_ref();
    let mut combined = Vec::with_capacity(64);
    combined.extend_from_slice(&seed);
    combined.extend_from_slice(pub_bytes);

    let encoded = format!("{}\n", BASE64_STD.encode(&combined));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&key_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(encoded.as_bytes())?;
    }
    let pub_b64 = BASE64_STD.encode(pub_bytes);
    Ok((kp, format!("{key_name}:{pub_b64}")))
}

fn resolve_kinds(kind: &str) -> Result<Vec<&'static str>, CacheError> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "" | "all" => Ok(vec![
            CACHE_KIND_NIX,
            CACHE_KIND_OCI,
            CACHE_KIND_GOMOD,
            CACHE_KIND_NPM,
            CACHE_KIND_CRATES,
            CACHE_KIND_BUILD,
        ]),
        CACHE_KIND_NIX => Ok(vec![CACHE_KIND_NIX]),
        CACHE_KIND_OCI => Ok(vec![CACHE_KIND_OCI]),
        CACHE_KIND_GOMOD => Ok(vec![CACHE_KIND_GOMOD]),
        CACHE_KIND_NPM => Ok(vec![CACHE_KIND_NPM]),
        CACHE_KIND_CRATES => Ok(vec![CACHE_KIND_CRATES]),
        CACHE_KIND_BUILD => Ok(vec![CACHE_KIND_BUILD]),
        other => Err(CacheError::UnknownKind(other.to_owned())),
    }
}

fn is_safe_crate_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 128
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
        && seg != "."
        && seg != ".."
}

fn is_safe_repo_scope_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_safe_build_cache_rel(rel: &str) -> bool {
    if rel.is_empty() {
        return true;
    }
    if rel.len() > 512 {
        return false;
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        if !seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return false;
        }
    }
    true
}

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Formats a [`SystemTime`] as an RFC 1123 / HTTP-date UTC string
/// (e.g. `"Fri, 11 Dec 2026 06:00:00 GMT"`), required by WebDAV
/// `<D:getlastmodified>` parsers such as `opendal_service_webdav`.
fn format_http_date(t: SystemTime) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let secs = t
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    // 1970-01-01 was a Thursday (index 4).
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];

    // Howard Hinnant's civil_from_days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    let month_name = MONTHS[(month - 1) as usize];

    format!("{weekday}, {day:02} {month_name} {year:04} {hour:02}:{min:02}:{sec:02} GMT")
}

fn format_webdav_propfind_entry(
    raw_href: &str,
    is_dir: bool,
    content_len: u64,
    mtime: SystemTime,
) -> String {
    let href = xml_escape(raw_href);
    let resourcetype = if is_dir { "<D:collection/>" } else { "" };
    let last_modified = format_http_date(mtime);
    let content_length_tag = if is_dir {
        String::new()
    } else {
        format!("<D:getcontentlength>{content_len}</D:getcontentlength>")
    };
    format!(
        "<D:response><D:href>{href}</D:href><D:propstat><D:prop><D:resourcetype>{resourcetype}</D:resourcetype><D:getlastmodified>{last_modified}</D:getlastmodified>{content_length_tag}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
    )
}

fn clean_url_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", parts.join("/"))
    }
}

fn extract_oci_blob_digest(path: &str) -> Option<String> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE
        .get_or_init(|| Regex::new(r"/blobs/(sha256:[0-9a-f]{64})$").ok())
        .as_ref()?;
    re.captures(path)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_owned())
}

fn replace_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out.extend_from_slice(&haystack[i..]);
    out
}

async fn read_bounded_body(
    mut res: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, reqwest::Error> {
    let mut out = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        let remaining = limit.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        out.extend_from_slice(&chunk[..take]);
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

fn text_response(status: StatusCode, msg: impl Into<String>) -> Response {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(msg.into()))
        .unwrap_or_else(|_| status.into_response())
}

fn build_offline_denied_response() -> Response {
    Response::builder()
        .status(StatusCode::FORBIDDEN)
        .header(HEADER_VESPER_CACHE.clone(), "MISS")
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(format!("{}\n", CacheError::OfflineOnly)))
        .unwrap_or_else(|_| StatusCode::FORBIDDEN.into_response())
}

fn build_cache_response(
    status: StatusCode,
    cache_state: &'static str,
    upstream_headers: Option<&HeaderMap>,
    head_only: bool,
    body: Bytes,
) -> Response {
    let mut builder = Response::builder()
        .status(status)
        .header(HEADER_VESPER_CACHE.clone(), cache_state);
    if let Some(h) = upstream_headers {
        for key in [CONTENT_TYPE, HEADER_DOCKER_CONTENT_DIGEST.clone()] {
            if let Some(v) = h.get(&key) {
                builder = builder.header(key, v.clone());
            }
        }
        if head_only && let Some(cl) = h.get(CONTENT_LENGTH) {
            builder = builder.header(CONTENT_LENGTH, cl.clone());
        }
    }
    let payload = if head_only {
        Body::empty()
    } else {
        Body::from(body)
    };
    builder
        .body(payload)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn build_raw_response(status: StatusCode, upstream_headers: &HeaderMap, body: Bytes) -> Response {
    let mut builder = Response::builder().status(status);
    for key in [
        CONTENT_TYPE,
        HEADER_DOCKER_CONTENT_DIGEST.clone(),
        CONTENT_LENGTH,
    ] {
        if let Some(v) = upstream_headers.get(&key) {
            builder = builder.header(key, v.clone());
        }
    }
    builder
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn walk_files(dir: &Path, visit: &mut impl FnMut(&Path, &fs::Metadata)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk_files(&path, visit);
        } else if meta.is_file() {
            visit(&path, &meta);
        }
    }
}

fn collect_lru_entries<T>(root: &Path, dir: &Path, entries: &mut Vec<T>, dirs: &mut Vec<PathBuf>)
where
    T: From<(PathBuf, u64, SystemTime)>,
{
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            if path != root {
                dirs.push(path.clone());
            }
            collect_lru_entries(root, &path, entries, dirs);
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with(".tmp-") {
            continue;
        }
        let mod_time = meta.modified().unwrap_or(UNIX_EPOCH);
        entries.push(T::from((path, meta.len(), mod_time)));
    }
}

impl From<(PathBuf, u64, SystemTime)> for LruEntry {
    fn from(v: (PathBuf, u64, SystemTime)) -> Self {
        Self {
            path: v.0,
            size: v.1,
            mod_time: v.2,
        }
    }
}

struct LruEntry {
    path: PathBuf,
    size: u64,
    mod_time: SystemTime,
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Also allow explicit relative/absolute paths without PATH lookup.
    let p = Path::new(bin);
    if p.components().any(|c| matches!(c, Component::RootDir)) && p.is_file() {
        return Some(p.to_path_buf());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use http_body_util::BodyExt as _;
    use ring::signature::{ED25519, UnparsedPublicKey};
    use std::sync::atomic::AtomicUsize;
    use tokio::net::TcpListener;
    use tower::ServiceExt;

    async fn spawn_upstream(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    async fn read_resp_body(resp: Response) -> String {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn set_mtime(path: &Path, t: SystemTime) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(t).unwrap();
    }

    #[tokio::test]
    async fn pull_through_is_strictly_downward_and_verifies_nix_and_oci() {
        let go_hits = Arc::new(AtomicUsize::new(0));
        let npm_hits = Arc::new(AtomicUsize::new(0));
        let nix_hits = Arc::new(AtomicUsize::new(0));
        let oci_hits = Arc::new(AtomicUsize::new(0));

        let blob_data = b"oci-layer-bytes".to_vec();
        let blob_digest = format!("sha256:{}", hex::encode(Sha256::digest(&blob_data)));
        let bad_digest = format!("sha256:{}", hex::encode(Sha256::digest(b"different-bytes")));

        let base_url_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

        let go_hits_c = Arc::clone(&go_hits);
        let npm_hits_c = Arc::clone(&npm_hits);
        let nix_hits_c = Arc::clone(&nix_hits);
        let oci_hits_c = Arc::clone(&oci_hits);
        let base_holder_c = Arc::clone(&base_url_holder);
        let blob_data_c = blob_data.clone();
        let blob_path = format!("/v2/library/alpine/blobs/{blob_digest}");
        let bad_blob_path = format!("/v2/library/alpine/blobs/{bad_digest}");

        let upstream = Router::new()
            .route(
                "/goproxy/example.com/mod/@v/v1.0.0.info",
                get(move || {
                    let h = Arc::clone(&go_hits_c);
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        r#"{"Version":"v1.0.0"}"#
                    }
                }),
            )
            .route(
                "/npm/is-odd",
                get(move || {
                    let h = Arc::clone(&npm_hits_c);
                    let u = Arc::clone(&base_holder_c);
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        let base = u.lock().unwrap().clone();
                        format!(r#"{{"tarball":"{base}/npm/is-odd/-/is-odd-3.0.1.tgz"}}"#)
                    }
                }),
            )
            .route(
                "/nix/abc.narinfo",
                get(move || {
                    let h = Arc::clone(&nix_hits_c);
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        "StorePath: /nix/store/abc-hello\nNarHash: sha256:0000\nNarSize: 12\n"
                    }
                }),
            )
            .route(
                &blob_path,
                get(move || {
                    let h = Arc::clone(&oci_hits_c);
                    let data = blob_data_c.clone();
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        data
                    }
                }),
            )
            .route(
                &bad_blob_path,
                get(|| async { b"corrupted-payload".to_vec() }),
            );

        let base = spawn_upstream(upstream).await;
        *base_url_holder.lock().unwrap() = base.clone();

        let dir = tempfile::tempdir().unwrap();
        let cs = CacheStore::new(CacheStoreConfig {
            dir: dir.path().to_path_buf(),
            go_upstream: format!("{base}/goproxy"),
            npm_upstream: format!("{base}/npm"),
            nix_upstream: format!("{base}/nix"),
            oci_upstream: base.clone(),
            ..Default::default()
        })
        .unwrap();
        assert!(cs.nix_public_key().starts_with("vesper-cache-1:"));

        // Write methods rejected (strictly downward).
        for m in [Method::PUT, Method::POST, Method::DELETE] {
            let req = http::Request::builder()
                .method(m.clone())
                .uri(format!("http://{INTERNAL_CACHE_HOST}/goproxy/evil"))
                .body(Body::empty())
                .unwrap();
            let resp = cs.serve_request(req, false).await;
            assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
        }

        // Path traversal rejected with 400.
        let req = http::Request::builder()
            .method(Method::GET)
            .uri(format!(
                "http://{INTERNAL_CACHE_HOST}/goproxy/../../etc/passwd"
            ))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            cs.serve_request(req, false).await.status(),
            StatusCode::BAD_REQUEST
        );

        // Go proxy miss then hit.
        let req1 = http::Request::builder()
            .uri(format!(
                "http://{INTERNAL_CACHE_HOST}/goproxy/example.com/mod/@v/v1.0.0.info"
            ))
            .body(Body::empty())
            .unwrap();
        let r1 = cs.serve_request(req1, false).await;
        assert_eq!(r1.status(), StatusCode::OK);
        assert_eq!(r1.headers().get("x-vesper-cache").unwrap(), "MISS");
        assert!(read_resp_body(r1).await.contains("v1.0.0"));

        let req2 = http::Request::builder()
            .uri(format!(
                "http://{INTERNAL_CACHE_HOST}/goproxy/example.com/mod/@v/v1.0.0.info"
            ))
            .body(Body::empty())
            .unwrap();
        let r2 = cs.serve_request(req2, false).await;
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(r2.headers().get("x-vesper-cache").unwrap(), "HIT");
        assert_eq!(go_hits.load(Ordering::Relaxed), 1);

        // npm metadata rewrites tarball URL to http://cache.vesper.internal/npm/...
        let req_npm = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}/npm/is-odd"))
            .body(Body::empty())
            .unwrap();
        let r_npm = cs.serve_request(req_npm, false).await;
        assert_eq!(r_npm.status(), StatusCode::OK);
        let npm_body = read_resp_body(r_npm).await;
        assert!(npm_body.contains(&format!(
            "http://{INTERNAL_CACHE_HOST}/npm/is-odd/-/is-odd-3.0.1.tgz"
        )));
        assert_eq!(npm_hits.load(Ordering::Relaxed), 1);

        // Nix cache info & Ed25519 narinfo signature verification.
        let req_info = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}/nix/nix-cache-info"))
            .body(Body::empty())
            .unwrap();
        let r_info = cs.serve_request(req_info, false).await;
        assert_eq!(r_info.status(), StatusCode::OK);
        assert!(
            read_resp_body(r_info)
                .await
                .contains("StoreDir: /nix/store")
        );

        let req_nix = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}/nix/abc.narinfo"))
            .body(Body::empty())
            .unwrap();
        let r_nix = cs.serve_request(req_nix, false).await;
        assert_eq!(r_nix.status(), StatusCode::OK);
        let nix_body = read_resp_body(r_nix).await;
        let sig_line = nix_body
            .lines()
            .find(|l| l.starts_with("Sig: vesper-cache-1:"))
            .expect("missing Sig line");
        let sig_b64 = sig_line.trim_start_matches("Sig: vesper-cache-1:");
        let sig_bytes = BASE64_STD.decode(sig_b64).unwrap();
        let pub_b64 = cs.nix_public_key().trim_start_matches("vesper-cache-1:");
        let pub_bytes = BASE64_STD.decode(pub_b64).unwrap();
        let fp = b"1;/nix/store/abc-hello;sha256:0000;12;";
        UnparsedPublicKey::new(&ED25519, &pub_bytes)
            .verify(fp, &sig_bytes)
            .expect("ed25519 signature verification failed");
        assert_eq!(nix_hits.load(Ordering::Relaxed), 1);

        // OCI blob caches cleanly after sha256 verification.
        let req_oci = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}{blob_path}"))
            .body(Body::empty())
            .unwrap();
        let r_oci = cs.serve_request(req_oci, false).await;
        assert_eq!(r_oci.status(), StatusCode::OK);
        assert_eq!(r_oci.headers().get("x-vesper-cache").unwrap(), "MISS");
        assert_eq!(read_resp_body(r_oci).await.as_bytes(), blob_data.as_slice());

        let req_oci2 = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}{blob_path}"))
            .body(Body::empty())
            .unwrap();
        let r_oci2 = cs.serve_request(req_oci2, false).await;
        assert_eq!(r_oci2.status(), StatusCode::OK);
        assert_eq!(r_oci2.headers().get("x-vesper-cache").unwrap(), "HIT");
        assert_eq!(oci_hits.load(Ordering::Relaxed), 1);

        // OCI digest mismatch rejected with 502 Bad Gateway.
        let req_bad = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}{bad_blob_path}"))
            .body(Body::empty())
            .unwrap();
        let r_bad = cs.serve_request(req_bad, false).await;
        assert_eq!(r_bad.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn oci_bearer_token_exchange_succeeds() {
        let blob_data = b"authed-oci-blob".to_vec();
        let blob_digest = format!("sha256:{}", hex::encode(Sha256::digest(&blob_data)));
        let blob_path = format!("/v2/library/alpine/blobs/{blob_digest}");
        let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let base_c = Arc::clone(&base_holder);
        let blob_c = blob_data.clone();

        let app = Router::new()
            .route(
                "/token",
                get(|| async { r#"{"token":"secret-bearer-tok"}"# }),
            )
            .route(
                &blob_path,
                get(move |headers: HeaderMap| {
                    let base_c = Arc::clone(&base_c);
                    let blob_c = blob_c.clone();
                    async move {
                        let auth = headers
                            .get(AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth == "Bearer secret-bearer-tok" {
                            (StatusCode::OK, blob_c).into_response()
                        } else {
                            let base = base_c.lock().unwrap().clone();
                            let challenge = format!(
                                r#"Bearer realm="{base}/token",service="registry.test",scope="repository:library/alpine:pull""#
                            );
                            Response::builder()
                                .status(StatusCode::UNAUTHORIZED)
                                .header(WWW_AUTHENTICATE, challenge)
                                .body(Body::empty())
                                .unwrap()
                        }
                    }
                }),
            );

        let base = spawn_upstream(app).await;
        *base_holder.lock().unwrap() = base.clone();

        let dir = tempfile::tempdir().unwrap();
        let cs = CacheStore::new(CacheStoreConfig {
            dir: dir.path().to_path_buf(),
            oci_upstream: base,
            ..Default::default()
        })
        .unwrap();

        let req = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}{blob_path}"))
            .body(Body::empty())
            .unwrap();
        let resp = cs.serve_request(req, false).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(read_resp_body(resp).await.as_bytes(), blob_data.as_slice());
    }

    #[tokio::test]
    async fn offline_only_blocks_upstream_misses_and_serves_local_hits() {
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let blob_data = b"cached-oci-layer".to_vec();
        let cached_digest = format!("sha256:{}", hex::encode(Sha256::digest(&blob_data)));
        let uncached_digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"uncached-oci-layer"))
        );

        let hits_c = Arc::clone(&upstream_hits);
        let blob_c = blob_data.clone();
        let cached_blob_path = format!("/v2/library/alpine/blobs/{cached_digest}");
        let app = Router::new()
            .route(
                "/goproxy/example.com/mod/@v/v1.0.0.info",
                get({
                    let h = Arc::clone(&hits_c);
                    move || async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        r#"{"Version":"v1.0.0"}"#
                    }
                }),
            )
            .route(
                "/npm/is-odd",
                get({
                    let h = Arc::clone(&hits_c);
                    move || async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        r#"{"name":"is-odd"}"#
                    }
                }),
            )
            .route(
                "/nix/abc.narinfo",
                get({
                    let h = Arc::clone(&hits_c);
                    move || async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        "StorePath: /nix/store/abc-hello\nNarHash: sha256:0000\nNarSize: 12\n"
                    }
                }),
            )
            .route(
                &cached_blob_path,
                get({
                    let h = Arc::clone(&hits_c);
                    move || {
                        let b = blob_c.clone();
                        async move {
                            h.fetch_add(1, Ordering::Relaxed);
                            b
                        }
                    }
                }),
            )
            .fallback(move || {
                let h = Arc::clone(&hits_c);
                async move {
                    h.fetch_add(1, Ordering::Relaxed);
                    "upstream-ok"
                }
            });

        let base = spawn_upstream(app).await;
        let dir = tempfile::tempdir().unwrap();
        let cs = CacheStore::new(CacheStoreConfig {
            dir: dir.path().to_path_buf(),
            go_upstream: format!("{base}/goproxy"),
            npm_upstream: format!("{base}/npm"),
            nix_upstream: format!("{base}/nix"),
            oci_upstream: base.clone(),
            ..Default::default()
        })
        .unwrap();

        let populated = [
            "/goproxy/example.com/mod/@v/v1.0.0.info",
            "/npm/is-odd",
            "/nix/abc.narinfo",
            &cached_blob_path,
        ];
        for p in populated {
            let req = http::Request::builder()
                .uri(format!("http://{INTERNAL_CACHE_HOST}{p}"))
                .body(Body::empty())
                .unwrap();
            assert_eq!(cs.serve_request(req, false).await.status(), StatusCode::OK);
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 4);

        // Offline-only misses return 403 with X-Vesper-Cache: MISS and 0 upstream calls.
        upstream_hits.store(0, Ordering::Relaxed);
        let uncached_blob = format!("/v2/attacker.com/exfil/blobs/{uncached_digest}");
        let misses = [
            "/goproxy/attacker.com/exfil/@v/list",
            "/npm/@attacker/secret-payload",
            "/nix/exfil.narinfo",
            &uncached_blob,
            "/v2/attacker.com/exfil/manifests/latest",
        ];
        for method in [Method::GET, Method::HEAD] {
            for p in misses {
                let req = http::Request::builder()
                    .method(method.clone())
                    .uri(format!("http://{INTERNAL_CACHE_HOST}{p}"))
                    .body(Body::empty())
                    .unwrap();
                let resp = cs.serve_request(req, true).await;
                assert_eq!(resp.status(), StatusCode::FORBIDDEN);
                assert_eq!(resp.headers().get("x-vesper-cache").unwrap(), "MISS");
            }
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        // Offline-only local hits and static endpoints succeed with 0 upstream calls.
        for p in populated {
            let req = http::Request::builder()
                .uri(format!("http://{INTERNAL_CACHE_HOST}{p}"))
                .body(Body::empty())
                .unwrap();
            let resp = cs.serve_request(req, true).await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(resp.headers().get("x-vesper-cache").unwrap(), "HIT");
        }
        for p in ["/nix/nix-cache-info", "/v2/"] {
            let req = http::Request::builder()
                .uri(format!("http://{INTERNAL_CACHE_HOST}{p}"))
                .body(Body::empty())
                .unwrap();
            assert_eq!(cs.serve_request(req, true).await.status(), StatusCode::OK);
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        // Defense-in-depth: do_oci_upstream refuses offline-only directly.
        let err = cs
            .do_oci_upstream(
                true,
                &Method::GET,
                &format!("{base}/v2/test/manifests/latest"),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CacheError::OfflineOnly));
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn stats_and_prune_preserve_nix_key() {
        let app = Router::new()
            .route(
                "/nix/abc.narinfo",
                get(|| async {
                    "StorePath: /nix/store/abc-rustc\nNarHash: sha256:1111\nNarSize: 100\n"
                }),
            )
            .route(
                "/goproxy/example.com/mod/@v/v1.0.0.info",
                get(|| async { r#"{"Version":"v1.0.0"}"# }),
            );
        let base = spawn_upstream(app).await;
        let dir = tempfile::tempdir().unwrap();
        let cs = CacheStore::new(CacheStoreConfig {
            dir: dir.path().to_path_buf(),
            go_upstream: format!("{base}/goproxy"),
            nix_upstream: format!("{base}/nix"),
            ..Default::default()
        })
        .unwrap();
        let orig_key = cs.nix_public_key().to_owned();

        for p in [
            "/nix/abc.narinfo",
            "/nix/abc.narinfo",
            "/goproxy/example.com/mod/@v/v1.0.0.info",
        ] {
            let req = http::Request::builder()
                .uri(format!("http://{INTERNAL_CACHE_HOST}{p}"))
                .body(Body::empty())
                .unwrap();
            assert_eq!(cs.serve_request(req, false).await.status(), StatusCode::OK);
        }

        let st = cs.stats();
        assert_eq!(st.nix_closures, 1);
        assert!(st.total_bytes > 0);
        assert_eq!(st.nix_public_key, orig_key);
        let nix_bucket = st
            .buckets
            .iter()
            .find(|b| b.kind == CACHE_KIND_NIX)
            .unwrap();
        assert_eq!(nix_bucket.hits, 1);
        assert_eq!(nix_bucket.misses, 1);
        assert!((nix_bucket.hit_rate - 0.5).abs() < f64::EPSILON);

        let (freed, removed) = cs.prune(CACHE_KIND_NIX).unwrap();
        assert!(freed > 0);
        assert_eq!(removed, 1);
        assert_eq!(cs.stats().nix_closures, 0);
        assert_eq!(cs.nix_public_key(), orig_key);
        assert!(cs.prune("unknown").is_err());
    }

    #[tokio::test]
    async fn prune_lru_preserves_hot_entries_and_enforces_age_and_size_caps() {
        let app = Router::new()
            .route(
                "/nix/hot.narinfo",
                get(|| async {
                    "StorePath: /nix/store/hot-pkg\nNarHash: sha256:1111\nNarSize: 100\n"
                }),
            )
            .route(
                "/nix/warm.narinfo",
                get(|| async {
                    "StorePath: /nix/store/warm-pkg\nNarHash: sha256:2222\nNarSize: 100\n"
                }),
            )
            .route(
                "/nix/cold.narinfo",
                get(|| async {
                    "StorePath: /nix/store/cold-pkg\nNarHash: sha256:3333\nNarSize: 100\n"
                }),
            )
            .route("/nix/nar/big-old.nar", get(|| async { vec![b'a'; 200] }))
            .route("/nix/nar/big-new.nar", get(|| async { vec![b'b'; 200] }));

        let base = spawn_upstream(app).await;
        let base_now = UNIX_EPOCH + Duration::from_secs(1_796_558_400);
        let clock = Arc::new(Mutex::new(base_now));
        let clock_c = Arc::clone(&clock);

        let dir = tempfile::tempdir().unwrap();
        let cs = CacheStore::new(CacheStoreConfig {
            dir: dir.path().to_path_buf(),
            nix_upstream: format!("{base}/nix"),
            hit_touch_interval: Some(Duration::from_secs(3600)),
            now: Some(Arc::new(move || *clock_c.lock().unwrap())),
            ..Default::default()
        })
        .unwrap();

        for p in [
            "/nix/hot.narinfo",
            "/nix/warm.narinfo",
            "/nix/cold.narinfo",
            "/nix/nar/big-old.nar",
            "/nix/nar/big-new.nar",
        ] {
            let req = http::Request::builder()
                .uri(format!("http://{INTERNAL_CACHE_HOST}{p}"))
                .body(Body::empty())
                .unwrap();
            let resp = cs.serve_request(req, false).await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(resp.headers().get("x-vesper-cache").unwrap(), "MISS");
        }

        let day = Duration::from_secs(24 * 3600);
        let old_time = base_now - day * 40;
        let mid_time = base_now - day * 10;
        set_mtime(
            &dir.path().join(CACHE_KIND_NIX).join("hot.narinfo"),
            old_time,
        );
        set_mtime(
            &dir.path().join(CACHE_KIND_NIX).join("cold.narinfo"),
            old_time,
        );
        set_mtime(
            &dir.path().join(CACHE_KIND_NIX).join("warm.narinfo"),
            mid_time,
        );
        set_mtime(
            &dir.path()
                .join(CACHE_KIND_NIX)
                .join("nar")
                .join("big-old.nar"),
            mid_time,
        );
        set_mtime(
            &dir.path()
                .join(CACHE_KIND_NIX)
                .join("nar")
                .join("big-new.nar"),
            base_now - day * 2,
        );

        // Cache hit on hot.narinfo (>1h old) bumps its mtime to base_now.
        let req = http::Request::builder()
            .uri(format!("http://{INTERNAL_CACHE_HOST}/nix/hot.narinfo"))
            .body(Body::empty())
            .unwrap();
        let resp = cs.serve_request(req, false).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get("x-vesper-cache").unwrap(), "HIT");

        let hot_meta = fs::metadata(dir.path().join(CACHE_KIND_NIX).join("hot.narinfo")).unwrap();
        let hot_mtime = hot_meta.modified().unwrap();
        assert!(
            hot_mtime
                .duration_since(base_now)
                .or_else(|e| Ok::<_, ()>(e.duration()))
                .unwrap()
                < Duration::from_secs(2)
        );

        // Phase 1: age eviction (30 days) removes cold.narinfo only.
        let (freed, removed) = cs.prune_lru(CACHE_KIND_NIX, day * 30, 0).unwrap();
        assert_eq!(removed, 1);
        assert!(freed > 0);
        assert!(
            !dir.path()
                .join(CACHE_KIND_NIX)
                .join("cold.narinfo")
                .exists()
        );
        assert!(dir.path().join(CACHE_KIND_NIX).join("hot.narinfo").exists());

        // Phase 2: size cap eviction removes warm.narinfo + big-old.nar.
        let cap_bytes = hot_meta.len() + 200;
        let (freed2, removed2) = cs
            .prune_lru(CACHE_KIND_NIX, Duration::ZERO, cap_bytes)
            .unwrap();
        assert_eq!(removed2, 2);
        assert!(freed2 > 0);
        assert!(
            !dir.path()
                .join(CACHE_KIND_NIX)
                .join("nar")
                .join("big-old.nar")
                .exists()
        );
        assert!(
            !dir.path()
                .join(CACHE_KIND_NIX)
                .join("warm.narinfo")
                .exists()
        );
        assert!(
            dir.path()
                .join(CACHE_KIND_NIX)
                .join("nar")
                .join("big-new.nar")
                .exists()
        );
        assert!(dir.path().join(CACHE_KIND_NIX).join("hot.narinfo").exists());
    }

    #[tokio::test]
    async fn crates_io_sparse_index_etag_offline_and_sha256_verification() {
        use std::sync::atomic::AtomicUsize;

        let index_hits = Arc::new(AtomicUsize::new(0));
        let dl_hits = Arc::new(AtomicUsize::new(0));
        let good_crate_bytes = b"fake-tarball-content-for-demo-1.0.0".to_vec();
        let good_cksum = hex::encode(Sha256::digest(&good_crate_bytes));
        let index_line = format!(
            r#"{{"name":"demo","vers":"1.0.0","deps":[],"cksum":"{good_cksum}","features":{{}},"yanked":false}}"#
        );
        let bad_index_line = format!(
            r#"{{"name":"corrupt","vers":"1.0.0","deps":[],"cksum":"{}","features":{{}},"yanked":false}}"#,
            "0".repeat(64)
        );

        let idx_counter = Arc::clone(&index_hits);
        let dl_counter = Arc::clone(&dl_hits);
        let idx_line_clone = index_line.clone();
        let bad_line_clone = bad_index_line.clone();
        let good_bytes_clone = good_crate_bytes.clone();

        let upstream = Router::new()
            .route(
                "/de/mo/demo",
                axum::routing::get(move |headers: HeaderMap| {
                    let ctr = Arc::clone(&idx_counter);
                    let body = idx_line_clone.clone();
                    async move {
                        ctr.fetch_add(1, Ordering::SeqCst);
                        if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok())
                            == Some("\"etag-v1\"")
                        {
                            return (StatusCode::NOT_MODIFIED, [(ETAG, "\"etag-v1\"")])
                                .into_response();
                        }
                        (StatusCode::OK, [(ETAG, "\"etag-v1\"")], body).into_response()
                    }
                }),
            )
            .route(
                "/co/rr/corrupt",
                axum::routing::get(move || {
                    let body = bad_line_clone.clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/dl/demo/demo-1.0.0.crate",
                axum::routing::get(move || {
                    let ctr = Arc::clone(&dl_counter);
                    let body = good_bytes_clone.clone();
                    async move {
                        ctr.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::OK, body)
                    }
                }),
            )
            .route(
                "/dl/corrupt/corrupt-1.0.0.crate",
                axum::routing::get(|| async { (StatusCode::OK, b"tampered-bytes".to_vec()) }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, upstream).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let cs = Arc::new(
            CacheStore::new(CacheStoreConfig {
                dir: dir.path().to_path_buf(),
                crates_index_upstream: format!("http://{addr}"),
                crates_dl_upstream: format!("http://{addr}/dl"),
                ..CacheStoreConfig::default()
            })
            .unwrap(),
        );
        let router = Arc::clone(&cs).router();

        // 1. config.json rewrites dl to host proxy.
        let cfg_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/crates/index/config.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cfg_resp.status(), StatusCode::OK);
        let cfg_body = axum::body::to_bytes(cfg_resp.into_body(), 4096)
            .await
            .unwrap();
        let cfg_json: serde_json::Value = serde_json::from_slice(&cfg_body).unwrap();
        assert_eq!(
            cfg_json["dl"].as_str(),
            Some("http://cache.vesper.internal/crates/dl/{crate}/{version}/download")
        );

        // 2. First sparse index fetch -> MISS, caches body + ETag.
        let r1 = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/crates/index/de/mo/demo")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        assert_eq!(r1.headers().get(&HEADER_VESPER_CACHE).unwrap(), "MISS");

        // 3. Second sparse index fetch -> sends If-None-Match, gets 304 -> HIT!
        let r2 = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/crates/index/de/mo/demo")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(r2.headers().get(&HEADER_VESPER_CACHE).unwrap(), "HIT");
        assert_eq!(index_hits.load(Ordering::SeqCst), 2);

        // 4. Offline-only request hits cached index with zero upstream call.
        let offline_req = with_cache_offline_only(
            Request::builder()
                .uri("/crates/index/de/mo/demo")
                .body(Body::empty())
                .unwrap(),
            true,
        );
        let r3 = router.clone().oneshot(offline_req).await.unwrap();
        assert_eq!(r3.status(), StatusCode::OK);
        assert_eq!(r3.headers().get(&HEADER_VESPER_CACHE).unwrap(), "HIT");
        assert_eq!(index_hits.load(Ordering::SeqCst), 2);

        // 5. Valid .crate download passes SHA-256 verification and caches for subsequent HIT.
        let d1 = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/crates/dl/demo/1.0.0/download")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(d1.status(), StatusCode::OK);
        assert_eq!(d1.headers().get(&HEADER_VESPER_CACHE).unwrap(), "MISS");
        let d2 = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/crates/dl/demo/1.0.0/download")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(d2.status(), StatusCode::OK);
        assert_eq!(d2.headers().get(&HEADER_VESPER_CACHE).unwrap(), "HIT");
        assert_eq!(dl_hits.load(Ordering::SeqCst), 1);

        // 6. Corrupted .crate failing SHA-256 against cached index returns 502 and is NOT cached.
        let _ = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/crates/index/co/rr/corrupt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bad_dl = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/crates/dl/corrupt/1.0.0/download")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_dl.status(), StatusCode::BAD_GATEWAY);
        assert!(
            !dir.path()
                .join(CACHE_KIND_CRATES)
                .join("dl/corrupt/corrupt-1.0.0.crate")
                .exists()
        );

        srv.abort();
    }

    #[tokio::test]
    async fn build_cache_webdav_roundtrip_isolation_concurrency_and_lru() {
        let dir = tempfile::tempdir().unwrap();
        let cs = Arc::new(
            CacheStore::new(CacheStoreConfig {
                dir: dir.path().to_path_buf(),
                ..CacheStoreConfig::default()
            })
            .unwrap(),
        );
        let router = Arc::clone(&cs).router();

        // 1. Unscoped request is rejected with 403 Forbidden.
        let unscoped = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/build/rust/a/b/obj1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unscoped.status(), StatusCode::FORBIDDEN);

        let scope_a = BuildCacheScope {
            repo_key: build_cache_repo_hash("https://github.com/acme/repo-a"),
        };
        let scope_b = BuildCacheScope {
            repo_key: build_cache_repo_hash("https://github.com/acme/repo-b"),
        };

        // 2. MKCOL + PUT + HEAD + GET round-trip under repo-a.
        let mkcol = with_build_cache_scope(
            Request::builder()
                .method(Method::from_bytes(b"MKCOL").unwrap())
                .uri("/build/rust/aa/bb")
                .body(Body::empty())
                .unwrap(),
            scope_a.clone(),
        );
        assert_eq!(
            router.clone().oneshot(mkcol).await.unwrap().status(),
            StatusCode::CREATED
        );

        let put = with_build_cache_scope(
            Request::builder()
                .method(Method::PUT)
                .uri("/build/rust/aa/bb/artifact1")
                .body(Body::from(vec![0x5Au8; 1024]))
                .unwrap(),
            scope_a.clone(),
        );
        assert_eq!(
            router.clone().oneshot(put).await.unwrap().status(),
            StatusCode::CREATED
        );

        let head = with_build_cache_scope(
            Request::builder()
                .method(Method::HEAD)
                .uri("/build/rust/aa/bb/artifact1")
                .body(Body::empty())
                .unwrap(),
            scope_a.clone(),
        );
        let head_resp = router.clone().oneshot(head).await.unwrap();
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert_eq!(head_resp.headers().get(CONTENT_LENGTH).unwrap(), "1024");

        let get = with_build_cache_scope(
            Request::builder()
                .method(Method::GET)
                .uri("/build/rust/aa/bb/artifact1")
                .body(Body::empty())
                .unwrap(),
            scope_a.clone(),
        );
        let get_resp = router.clone().oneshot(get).await.unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(get_resp.into_body(), 4096)
                .await
                .unwrap()
                .len(),
            1024
        );

        // 3. Cross-repo isolation: repo-b cannot read repo-a's artifact.
        let cross = with_build_cache_scope(
            Request::builder()
                .method(Method::GET)
                .uri("/build/rust/aa/bb/artifact1")
                .body(Body::empty())
                .unwrap(),
            scope_b.clone(),
        );
        assert_eq!(
            router.clone().oneshot(cross).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );

        // 4. Path traversal rejected with 400.
        let trav = with_build_cache_scope(
            Request::builder()
                .method(Method::GET)
                .uri("/build/rust/../other/artifact1")
                .body(Body::empty())
                .unwrap(),
            scope_b.clone(),
        );
        assert_eq!(
            router.clone().oneshot(trav).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );

        // 5. Concurrent PUTs to the same key remain atomic and valid.
        let mut tasks = Vec::new();
        for i in 0..8u8 {
            let r = router.clone();
            let sc = scope_a.clone();
            tasks.push(tokio::spawn(async move {
                let req = with_build_cache_scope(
                    Request::builder()
                        .method(Method::PUT)
                        .uri("/build/rust/aa/bb/concurrent")
                        .body(Body::from(vec![i; 4096]))
                        .unwrap(),
                    sc,
                );
                r.oneshot(req).await.unwrap().status()
            }));
        }
        for t in tasks {
            assert_eq!(t.await.unwrap(), StatusCode::CREATED);
        }
        let got_conc = axum::body::to_bytes(
            router
                .clone()
                .oneshot(with_build_cache_scope(
                    Request::builder()
                        .method(Method::GET)
                        .uri("/build/rust/aa/bb/concurrent")
                        .body(Body::empty())
                        .unwrap(),
                    scope_a.clone(),
                ))
                .await
                .unwrap()
                .into_body(),
            8192,
        )
        .await
        .unwrap();
        assert_eq!(got_conc.len(), 4096);
        assert!(
            got_conc.iter().all(|&b| b == got_conc[0]),
            "atomic write must never produce torn bytes"
        );

        // 6. DELETE removes the object cleanly.
        let del = with_build_cache_scope(
            Request::builder()
                .method(Method::DELETE)
                .uri("/build/rust/aa/bb/concurrent")
                .body(Body::empty())
                .unwrap(),
            scope_a.clone(),
        );
        assert_eq!(
            router.clone().oneshot(del).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );

        // 7. Per-repo and global LRU eviction under byte cap.
        let put2 = with_build_cache_scope(
            Request::builder()
                .method(Method::PUT)
                .uri("/build/rust/aa/bb/artifact2")
                .body(Body::from(vec![0x77u8; 2048]))
                .unwrap(),
            scope_a.clone(),
        );
        assert_eq!(
            router.clone().oneshot(put2).await.unwrap().status(),
            StatusCode::CREATED
        );
        // Age artifact1 so LRU evicts it first when capping at 2200 bytes.
        let art1_path = dir
            .path()
            .join(CACHE_KIND_BUILD)
            .join(&scope_a.repo_key)
            .join("aa/bb/artifact1");
        let old_time = SystemTime::now() - Duration::from_secs(3600);
        OpenOptions::new()
            .write(true)
            .open(&art1_path)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let (freed, removed) = cs
            .prune_build_cache_lru(Duration::ZERO, 2200, 2200)
            .unwrap();
        assert_eq!(removed, 1);
        assert_eq!(freed, 1024);
        assert!(!art1_path.exists());
    }

    #[tokio::test]
    async fn build_cache_webdav_propfind_collections_files_and_http_dates() {
        assert_eq!(
            format_http_date(UNIX_EPOCH),
            "Thu, 01 Jan 1970 00:00:00 GMT"
        );
        assert_eq!(
            format_http_date(UNIX_EPOCH + Duration::from_secs(19_782 * 86_400 + 86_399)),
            "Thu, 29 Feb 2024 23:59:59 GMT"
        );
        let fixed_mtime = UNIX_EPOCH + Duration::from_secs(1_796_968_800);
        assert_eq!(
            format_http_date(fixed_mtime),
            "Fri, 11 Dec 2026 06:00:00 GMT"
        );
        assert_eq!(
            xml_escape("/build/rust/a&b<c>\"'"),
            "/build/rust/a&amp;b&lt;c&gt;&quot;&apos;"
        );

        let dir = tempfile::tempdir().unwrap();
        let cs = Arc::new(
            CacheStore::new(CacheStoreConfig {
                dir: dir.path().to_path_buf(),
                ..CacheStoreConfig::default()
            })
            .unwrap(),
        );
        let router = Arc::clone(&cs).router();
        let scope = BuildCacheScope {
            repo_key: build_cache_repo_hash("https://github.com/acme/sccache-propfind"),
        };
        let propfind = Method::from_bytes(b"PROPFIND").unwrap();
        let mkcol = Method::from_bytes(b"MKCOL").unwrap();
        let propfind_xml_req = r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:allprop/></D:propfind>"#;

        // 1. PROPFIND /build/rust/ on a brand-new repo scope auto-creates repo_root
        // and returns 207 Multi-Status with <D:collection/> and <D:getlastmodified>.
        let root_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(propfind.clone())
                    .uri("/build/rust/")
                    .header("Depth", "0")
                    .body(Body::from(propfind_xml_req))
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(root_resp.status(), StatusCode::MULTI_STATUS);
        assert_eq!(
            root_resp.headers().get(CONTENT_TYPE).unwrap(),
            "application/xml; charset=utf-8"
        );
        let root_xml = read_resp_body(root_resp).await;
        assert!(
            root_xml.contains("<D:href>/build/rust/</D:href>"),
            "{root_xml}"
        );
        assert!(
            root_xml.contains("<D:resourcetype><D:collection/></D:resourcetype>"),
            "{root_xml}"
        );
        assert!(root_xml.contains("<D:getlastmodified>"), "{root_xml}");
        assert!(root_xml.contains(" GMT</D:getlastmodified>"), "{root_xml}");
        assert!(!root_xml.contains("<D:getcontentlength>"), "{root_xml}");

        // 2. PROPFIND /build/rust/a/b when missing -> 404 Not Found.
        let missing_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(propfind.clone())
                    .uri("/build/rust/a/b")
                    .header("Depth", "0")
                    .body(Body::from(propfind_xml_req))
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);

        // 3. MKCOL /build/rust/a/b (plus idempotent trailing-slash MKCOL /build/rust/a/b/),
        // then PROPFIND /build/rust/a/b -> 207 Multi-Status with <D:collection/> and <D:getlastmodified>.
        for mk_uri in ["/build/rust/a/b", "/build/rust/a/b/"] {
            let mk_resp = router
                .clone()
                .oneshot(with_build_cache_scope(
                    Request::builder()
                        .method(mkcol.clone())
                        .uri(mk_uri)
                        .body(Body::empty())
                        .unwrap(),
                    scope.clone(),
                ))
                .await
                .unwrap();
            assert_eq!(mk_resp.status(), StatusCode::CREATED);
        }

        let dir_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(propfind.clone())
                    .uri("/build/rust/a/b")
                    .header("Depth", "0")
                    .body(Body::from(propfind_xml_req))
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(dir_resp.status(), StatusCode::MULTI_STATUS);
        let dir_xml = read_resp_body(dir_resp).await;
        assert!(
            dir_xml.contains("<D:href>/build/rust/a/b/</D:href>"),
            "{dir_xml}"
        );
        assert!(
            dir_xml.contains("<D:resourcetype><D:collection/></D:resourcetype>"),
            "{dir_xml}"
        );
        assert!(dir_xml.contains(" GMT</D:getlastmodified>"), "{dir_xml}");
        assert!(!dir_xml.contains("<D:getcontentlength>"), "{dir_xml}");

        // 4. PUT /build/rust/a/b/obj (123 bytes), then PROPFIND /build/rust/a/b/obj ->
        // 207 Multi-Status without <D:collection/>, with <D:getlastmodified> and
        // <D:getcontentlength>123</D:getcontentlength>, followed by GET returning 200 HIT.
        let payload = vec![0x42u8; 123];
        let put_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/build/rust/a/b/obj")
                    .body(Body::from(payload.clone()))
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(put_resp.status(), StatusCode::CREATED);

        let obj_disk_path = dir
            .path()
            .join(CACHE_KIND_BUILD)
            .join(&scope.repo_key)
            .join("a/b/obj");
        set_mtime(&obj_disk_path, fixed_mtime);

        let file_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(propfind.clone())
                    .uri("/build/rust/a/b/obj")
                    .header("Depth", "0")
                    .body(Body::from(propfind_xml_req))
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(file_resp.status(), StatusCode::MULTI_STATUS);
        let file_xml = read_resp_body(file_resp).await;
        assert!(
            file_xml.contains("<D:href>/build/rust/a/b/obj</D:href>"),
            "{file_xml}"
        );
        assert!(
            file_xml.contains("<D:resourcetype></D:resourcetype>"),
            "{file_xml}"
        );
        assert!(!file_xml.contains("<D:collection/>"), "{file_xml}");
        assert!(
            file_xml
                .contains("<D:getlastmodified>Fri, 11 Dec 2026 06:00:00 GMT</D:getlastmodified>"),
            "{file_xml}"
        );
        assert!(
            file_xml.contains("<D:getcontentlength>123</D:getcontentlength>"),
            "{file_xml}"
        );

        let get_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(Method::GET)
                    .uri("/build/rust/a/b/obj")
                    .body(Body::empty())
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);
        assert_eq!(get_resp.headers().get(&HEADER_VESPER_CACHE).unwrap(), "HIT");
        let get_bytes = axum::body::to_bytes(get_resp.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(get_bytes.as_ref(), payload.as_slice());

        // 5. Depth: 1 includes direct children; Depth: infinity is rejected (403);
        // oversized PROPFIND body (> 64 KiB) returns 413 Payload Too Large.
        let depth1_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(propfind.clone())
                    .uri("/build/rust/a/b/")
                    .header("Depth", "1")
                    .body(Body::empty())
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(depth1_resp.status(), StatusCode::MULTI_STATUS);
        let depth1_xml = read_resp_body(depth1_resp).await;
        assert!(depth1_xml.contains("<D:href>/build/rust/a/b/</D:href>"));
        assert!(depth1_xml.contains("<D:href>/build/rust/a/b/obj</D:href>"));

        let inf_resp = router
            .clone()
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(propfind.clone())
                    .uri("/build/rust/")
                    .header("Depth", "infinity")
                    .body(Body::empty())
                    .unwrap(),
                scope.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(inf_resp.status(), StatusCode::FORBIDDEN);

        let huge_resp = router
            .oneshot(with_build_cache_scope(
                Request::builder()
                    .method(propfind)
                    .uri("/build/rust/")
                    .body(Body::from(vec![b'x'; MAX_BUILD_CACHE_PROPFIND_BYTES + 1]))
                    .unwrap(),
                scope,
            ))
            .await
            .unwrap();
        assert_eq!(huge_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn build_cache_webdav_roundtrips_real_sccache_when_installed() {
        let sccache_ok = std::process::Command::new("sccache")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        let rustc_ok = std::process::Command::new("rustc")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !sccache_ok || !rustc_ok {
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let cs = Arc::new(
            CacheStore::new(CacheStoreConfig {
                dir: dir.path().to_path_buf(),
                ..CacheStoreConfig::default()
            })
            .unwrap(),
        );
        let scope = BuildCacheScope {
            repo_key: build_cache_repo_hash("https://github.com/acme/sccache-live-roundtrip"),
        };
        let app = Arc::clone(&cs).router().layer(axum::Extension(scope));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let uds_path = dir.path().join("sccache.sock");
        let endpoint = format!("http://{addr}/build/rust/");
        let src_file = dir.path().join("lib.rs");
        std::fs::write(
            &src_file,
            "pub fn sccache_webdav_probe(x: i32) -> i32 { x.wrapping_mul(7).wrapping_add(3) }\n",
        )
        .unwrap();
        let out1 = dir.path().join("out1");
        let out2 = dir.path().join("out2");
        std::fs::create_dir_all(&out1).unwrap();
        std::fs::create_dir_all(&out2).unwrap();

        let run_sccache = |args: &[&str]| -> std::process::Output {
            let mut cmd = std::process::Command::new("sccache");
            cmd.args(args)
                .env("SCCACHE_SERVER_UDS", &uds_path)
                .env("SCCACHE_WEBDAV_ENDPOINT", &endpoint)
                .env("SCCACHE_IDLE_TIMEOUT", "60")
                .env("CARGO_INCREMENTAL", "0")
                .env("NO_PROXY", "127.0.0.1,localhost")
                .env_remove("HTTP_PROXY")
                .env_remove("http_proxy")
                .env_remove("SCCACHE_DIR")
                .env_remove("SCCACHE_SERVER_PORT");
            cmd.output().expect("spawn sccache")
        };

        let c1 = run_sccache(&[
            "rustc",
            "--edition=2021",
            "--crate-name=probe",
            "--crate-type=lib",
            "--emit=dep-info,metadata,link",
            "-C",
            "metadata=1",
            src_file.to_str().unwrap(),
            "--out-dir",
            out1.to_str().unwrap(),
        ]);
        assert!(
            c1.status.success(),
            "first sccache compile failed: {}",
            String::from_utf8_lossy(&c1.stderr)
        );

        let c2 = run_sccache(&[
            "rustc",
            "--edition=2021",
            "--crate-name=probe",
            "--crate-type=lib",
            "--emit=dep-info,metadata,link",
            "-C",
            "metadata=1",
            src_file.to_str().unwrap(),
            "--out-dir",
            out2.to_str().unwrap(),
        ]);
        assert!(
            c2.status.success(),
            "second sccache compile failed: {}",
            String::from_utf8_lossy(&c2.stderr)
        );

        let stats_out = run_sccache(&["--show-stats"]);
        let _ = run_sccache(&["--stop-server"]);
        srv.abort();

        assert!(stats_out.status.success());
        let stats = String::from_utf8_lossy(&stats_out.stdout);
        let stat_val = |label: &str| -> u64 {
            stats
                .lines()
                .find_map(|line| {
                    let rest = line.trim().strip_prefix(label)?;
                    if !rest.starts_with(char::is_whitespace) {
                        return None;
                    }
                    rest.split_whitespace().next()?.parse::<u64>().ok()
                })
                .unwrap_or_else(|| panic!("missing {label:?} in sccache stats:\n{stats}"))
        };

        assert!(
            !stats.to_ascii_lowercase().contains("read only"),
            "sccache degraded to read-only WebDAV mode:\n{stats}"
        );
        assert_eq!(
            stat_val("Cache write errors"),
            0,
            "sccache had WebDAV write errors:\n{stats}"
        );
        assert_eq!(
            stat_val("Cache errors"),
            0,
            "sccache had WebDAV errors:\n{stats}"
        );
        assert_eq!(
            stat_val("Cache misses"),
            1,
            "expected first compile to miss cache once:\n{stats}"
        );
        assert_eq!(
            stat_val("Compilations"),
            1,
            "expected exactly one real compilation:\n{stats}"
        );
        assert_eq!(
            stat_val("Cache hits"),
            1,
            "expected second compile to hit WebDAV cache:\n{stats}"
        );
    }
}
