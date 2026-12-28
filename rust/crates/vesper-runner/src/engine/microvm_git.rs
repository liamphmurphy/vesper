//! Host-side git plumbing for microVM runs: the read-only smart-HTTP upload
//! proxy, git `insteadOf` rewriting, bounded guest-to-host bundle copy, host
//! push/checkpoint execution, and host-side bare-repo inspection.
//!
//!
//! Security boundary:
//! - Git credentials (`git:pat`, SSH deploy keys) stay on the host and never
//!   enter the microVM process environment.
//! - Guest fetches go through [`new_git_upload_proxy`] (`http://git.vesper.internal/github/...`),
//!   which strictly allows only read-only `git-upload-pack` (`GET .../info/refs?service=git-upload-pack`
//!   and `POST .../git-upload-pack`), rejects path traversal / percent-encoded
//!   dots or slashes / `git-receive-pack` / unexpected query parameters, strips
//!   any guest `Authorization` header, and injects Basic `x-access-token` auth
//!   on the host.
//! - Pushes and chat checkpoints bundle commits inside the guest with zero
//!   credentials, stream the bundle out to a private `0700` host temp directory
//!   (`0600` file, bounded by [`MAX_HOST_BUNDLE_BYTES`]), and execute the push
//!   from the host in an isolated bare repository with `GH_TOKEN` passed via
//!   environment only and redacted from all output and errors.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::header::HeaderValue;
use http::{HeaderMap, Method, StatusCode};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::backend::{Backend, shell_quote};
use super::checkpoint::{
    CHAT_CHECKPOINT_REF, CHECKPOINT_LOGIN_IN_HISTORY, CHECKPOINT_PUSHED, CHECKPOINT_REMOTE_HAS,
    CheckpointMeta, chat_checkpoint_commit_script, checkpoint_login_in_history_error,
    checkpoint_too_large_reason, largest_unsaved_files_script, parse_checkpoint_meta,
};
use super::code_review::{Commit, is_commit, parse_commit_list};
use super::codechanges::{CodeChange, parse_code_changes};
use super::codechanges_run::CODE_DIFF_READ_LIMIT;
use super::disk::disk_usage;
use super::execution::{Ctx, cancellable, db};
use super::microvm_backend::{GitProxy, MicroVm, path_clean, path_join, proxy_client};
use super::pr_gates::{PR_GATE_MAX_FILE_BYTES, PushGateBase, split_non_empty_lines};
use super::push_staging::{
    BASE_MARKER, BUNDLE_MARKER, HostGitPusher, PUSH_ROOT, STAGED_MARKER, WORKFLOWS_MARKER,
    bundle_path, bundle_script, bundle_script_with_lfs, https_url, last_line, lfs_manifest_path,
    marker_value, parse_repo, parse_target_tip_markers, push_bundle_script,
    push_checkpoint_bundle_script, push_error_detail, redact_and_budget_code_changes, stage_dir,
    staging_branch,
};
use super::runner_lifecycle::{RunCtx, Runner, redact};
use super::subagent_worktree::last_lines;
use crate::microvm::{CACHE_KIND_GIT, CacheBucketStats, INTERNAL_GIT_HOST};
use crate::store::code_review::{SetPushRequestStagedParams, set_push_request_staged};
use crate::store::models::PushRequest;

/// Maximum bundle size streamed from a guest workspace to the host (256 MiB).
pub const MAX_HOST_BUNDLE_BYTES: u64 = 256 << 20;

/// Maximum request body buffered for a `POST .../git-upload-pack` negotiation
/// request (64 MiB). Responses (the packfile) are streamed directly.
const MAX_UPLOAD_PACK_REQUEST_BYTES: usize = 64 << 20;

/// Implemented by backends whose isolation boundary keeps `git:pat` on the host rather than inside
/// run VMs.
pub trait HostGitBackend: Send + Sync {
    fn host_git_only(&self) -> bool;
}

impl HostGitBackend for MicroVm {
    fn host_git_only(&self) -> bool {
        true
    }
}

/// Concrete [`GitProxy`] implementation backed by [`new_git_upload_proxy_with_stores`]
/// and [`rewrite_git_instead_of_env`].
#[derive(Clone, Default)]
pub struct GitUploadProxy {
    mirror: Option<Arc<GitMirrorStore>>,
    lfs_cache: Option<Arc<super::lfs_cache::LfsCacheStore>>,
}

impl GitUploadProxy {
    /// Creates a proxy backed by a shared host bare [`GitMirrorStore`].
    pub fn with_mirror(mirror: Option<Arc<GitMirrorStore>>) -> Self {
        Self {
            mirror,
            lfs_cache: None,
        }
    }

    /// Creates a proxy backed by both a shared host bare [`GitMirrorStore`] and
    /// a pull-through [`super::lfs_cache::LfsCacheStore`].
    pub fn with_stores(
        mirror: Option<Arc<GitMirrorStore>>,
        lfs_cache: Option<Arc<super::lfs_cache::LfsCacheStore>>,
    ) -> Self {
        Self { mirror, lfs_cache }
    }
}

impl GitProxy for GitUploadProxy {
    fn upload_proxy(&self, upstream_base: &str, pat: &str) -> Router {
        new_git_upload_proxy_with_stores(
            upstream_base,
            pat,
            self.mirror.clone(),
            self.lfs_cache.clone(),
        )
    }

    fn rewrite_instead_of_env(&self, env: &mut HashMap<String, String>, from: &str) {
        rewrite_git_instead_of_env(env, from);
    }
}

/// Concrete [`HostGitPusher`] implementation delegating to
/// [`Runner::stage_on_host`] and [`Runner::push_checkpoint_on_host`].
#[derive(Debug, Clone, Copy, Default)]
pub struct HostGit;

impl HostGitPusher for HostGit {
    fn stage_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        c: &'a RunCtx,
        req: &'a PushRequest,
        dir: &'a str,
        repo_url: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<PushRequest, String>> {
        Box::pin(runner.stage_on_host(ctx, c, req, dir, repo_url, token))
    }

    fn push_checkpoint_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        run_id: Uuid,
        dir: &'a str,
        branch: &'a str,
        repo_url: &'a str,
        token: &'a str,
        skip: &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(runner.push_checkpoint_on_host(
            ctx,
            run_id,
            dir,
            branch,
            repo_url,
            token,
            Some(skip),
        ))
    }
}

impl HostGitPusher for MicroVm {
    fn stage_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        c: &'a RunCtx,
        req: &'a PushRequest,
        dir: &'a str,
        repo_url: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<PushRequest, String>> {
        Box::pin(runner.stage_on_host(ctx, c, req, dir, repo_url, token))
    }

    fn push_checkpoint_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        run_id: Uuid,
        dir: &'a str,
        branch: &'a str,
        repo_url: &'a str,
        token: &'a str,
        skip: &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(runner.push_checkpoint_on_host(
            ctx,
            run_id,
            dir,
            branch,
            repo_url,
            token,
            Some(skip),
        ))
    }
}

/// Default freshness window for coalescing upstream ref checks for identical
/// `(repo, auth_fingerprint)` callers (e.g., parallel subagents sharing a token).
pub const DEFAULT_GIT_MIRROR_FRESHNESS: Duration = Duration::from_secs(10);

/// Number of mirror fetches between periodic `git gc --auto --quiet` runs.
const GIT_MIRROR_GC_INTERVAL: u32 = 16;

/// Marker file inside each bare mirror directory touched on cache hits/fetches
/// for LRU eviction.
const GIT_MIRROR_ACCESS_FILE: &str = ".vesper-last-access";

/// Maximum body read for an upstream `/info/refs` probe (16 MiB).
const MAX_INFO_REFS_PROBE_BYTES: usize = 16 << 20;

type SingleflightLocks = StdMutex<HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>>;

/// Host-side bare git mirror store backing `http://git.vesper.internal/github/...`.
///
/// Layout: `<root>/<host-hash-16hex>/<owner>/<repo>.git`.
///
/// Security invariants:
/// - Credentials are never written into `.git/config` or remote URLs; fetches
///   receive auth solely via transient `-c http.extraheader=Authorization: ...`.
/// - Freshness and singleflight coalescing are keyed by
///   `(mirror_key, auth_fingerprint)` where `auth_fingerprint = SHA-256(auth_header)`
///   (or `"anon"`). A caller with a different token (or no token) never rides
///   another caller's freshness window and must pass an upstream auth check
///   before any refs or packfiles are served from the mirror.
pub struct GitMirrorStore {
    root: PathBuf,
    freshness: Duration,
    hits: AtomicI64,
    misses: AtomicI64,
    /// Serializes mutating operations (`clone`/`fetch`/`gc`/removal) per mirror.
    repo_locks: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Coalesces concurrent upstream probes/fetches per `(mirror_key, auth_fp)`.
    singleflight: SingleflightLocks,
    /// Last time `(mirror_key, auth_fp)` passed an upstream auth+ref check.
    auth_fresh: StdMutex<HashMap<(String, String), Instant>>,
    /// SHA-256 of the last verified upstream v1 `info/refs` body per mirror.
    refs_hashes: StdMutex<HashMap<String, [u8; 32]>>,
    /// Counter per mirror for periodic `git gc --auto --quiet`.
    fetches_since_gc: StdMutex<HashMap<String, u32>>,
}

impl GitMirrorStore {
    /// Creates a bare git mirror store rooted at `root` with the default 10 s
    /// per-`(repo, auth)` freshness window.
    pub fn new(root: PathBuf) -> Arc<Self> {
        Self::with_freshness(root, DEFAULT_GIT_MIRROR_FRESHNESS)
    }

    /// Creates a bare git mirror store with a custom freshness window (useful
    /// in tests).
    pub fn with_freshness(root: PathBuf, freshness: Duration) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&root);
        Arc::new(Self {
            root,
            freshness,
            hits: AtomicI64::new(0),
            misses: AtomicI64::new(0),
            repo_locks: StdMutex::new(HashMap::new()),
            singleflight: StdMutex::new(HashMap::new()),
            auth_fresh: StdMutex::new(HashMap::new()),
            refs_hashes: StdMutex::new(HashMap::new()),
            fetches_since_gc: StdMutex::new(HashMap::new()),
        })
    }

    /// Returns the store's root directory (`<cache_dir>/git`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn repo_lock(&self, mirror_key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = self.repo_locks.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            guard
                .entry(mirror_key.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    fn singleflight_lock(&self, mirror_key: &str, auth_fp: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = self.singleflight.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            guard
                .entry((mirror_key.to_string(), auth_fp.to_string()))
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    fn is_fresh(&self, mirror_key: &str, auth_fp: &str, mirror_dir: &Path) -> bool {
        if self.freshness.is_zero() || !mirror_dir.join("HEAD").is_file() {
            return false;
        }
        let guard = self.auth_fresh.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&(mirror_key.to_string(), auth_fp.to_string()))
            .is_some_and(|t| t.elapsed() < self.freshness)
    }

    fn mark_fresh(&self, mirror_key: &str, auth_fp: &str) {
        let mut guard = self.auth_fresh.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(
            (mirror_key.to_string(), auth_fp.to_string()),
            Instant::now(),
        );
    }

    fn invalidate_mirror_state(&self, mirror_key: &str) {
        self.auth_fresh
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(mk, _), _| mk != mirror_key);
        self.refs_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mirror_key);
        self.fetches_since_gc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mirror_key);
    }

    /// Resolves `(mirror_key, on_disk_path)` for `(upstream_base, owner, repo)`.
    /// Returns `None` if `owner` or `repo` fails strict character validation.
    pub fn resolve_mirror(
        &self,
        upstream_base: &Url,
        owner: &str,
        repo: &str,
    ) -> Option<(String, PathBuf)> {
        let clean_owner = validate_git_segment(owner)?;
        let bare_repo = repo.strip_suffix(".git").unwrap_or(repo);
        let clean_repo = validate_git_segment(bare_repo)?;
        let host_hash = upstream_host_hash(upstream_base);
        let mirror_key = format!("{host_hash}/{clean_owner}/{clean_repo}.git");
        let dir = self
            .root
            .join(&host_hash)
            .join(clean_owner)
            .join(format!("{clean_repo}.git"));
        Some((mirror_key, dir))
    }

    /// Computes live disk usage and hit/miss counters for the git mirror bucket.
    pub fn stats(&self) -> CacheBucketStats {
        let mirrors = self.list_mirrors();
        let mut bytes: i64 = 0;
        for m in &mirrors {
            bytes = bytes.saturating_add(i64::try_from(m.allocated_bytes).unwrap_or(i64::MAX));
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
            kind: CACHE_KIND_GIT.to_string(),
            bytes,
            objects: mirrors.len(),
            hits,
            misses,
            hit_rate,
            route_path: format!("http://{INTERNAL_GIT_HOST}/github/"),
        }
    }

    /// Deletes every bare mirror under `self.root`, returning `(freed_bytes, removed_mirrors)`.
    pub fn prune_all(&self) -> io::Result<(i64, usize)> {
        let mirrors = self.list_mirrors();
        let mut freed: i64 = 0;
        let mut removed: usize = 0;
        for m in mirrors {
            let lock = self.repo_lock(&m.key);
            let Ok(_guard) = lock.try_lock() else {
                continue;
            };
            if std::fs::remove_dir_all(&m.path).is_ok() {
                freed = freed.saturating_add(i64::try_from(m.allocated_bytes).unwrap_or(i64::MAX));
                removed += 1;
                self.invalidate_mirror_state(&m.key);
            }
        }
        prune_empty_parents(&self.root);
        Ok((freed, removed))
    }

    /// Evicts mirrors older than `max_age` (when non-zero), then oldest-accessed
    /// mirrors until total physical bytes are at or below `max_bytes` (when non-zero).
    pub fn prune_lru(&self, max_age: Duration, max_bytes: u64) -> io::Result<(i64, usize)> {
        if max_age.is_zero() && max_bytes == 0 {
            return Ok((0, 0));
        }
        let now = SystemTime::now();
        let mirrors = self.list_mirrors();
        let mut freed: i64 = 0;
        let mut removed: usize = 0;
        let mut remaining: Vec<MirrorDiskEntry> = Vec::with_capacity(mirrors.len());
        let mut remaining_bytes: u64 = 0;

        for m in mirrors {
            let age = now.duration_since(m.last_access).unwrap_or(Duration::ZERO);
            if !max_age.is_zero() && age > max_age {
                let lock = self.repo_lock(&m.key);
                if let Ok(_guard) = lock.try_lock()
                    && std::fs::remove_dir_all(&m.path).is_ok()
                {
                    freed =
                        freed.saturating_add(i64::try_from(m.allocated_bytes).unwrap_or(i64::MAX));
                    removed += 1;
                    self.invalidate_mirror_state(&m.key);
                    continue;
                }
            }
            remaining_bytes = remaining_bytes.saturating_add(m.allocated_bytes);
            remaining.push(m);
        }

        if max_bytes > 0 && remaining_bytes > max_bytes {
            remaining.sort_by(|a, b| a.last_access.cmp(&b.last_access).then(a.key.cmp(&b.key)));
            for m in remaining {
                if remaining_bytes <= max_bytes {
                    break;
                }
                let lock = self.repo_lock(&m.key);
                let Ok(_guard) = lock.try_lock() else {
                    continue;
                };
                if std::fs::remove_dir_all(&m.path).is_ok() {
                    freed =
                        freed.saturating_add(i64::try_from(m.allocated_bytes).unwrap_or(i64::MAX));
                    remaining_bytes = remaining_bytes.saturating_sub(m.allocated_bytes);
                    removed += 1;
                    self.invalidate_mirror_state(&m.key);
                }
            }
        }
        prune_empty_parents(&self.root);
        Ok((freed, removed))
    }

    fn list_mirrors(&self) -> Vec<MirrorDiskEntry> {
        let mut out = Vec::new();
        let Ok(hosts) = std::fs::read_dir(&self.root) else {
            return out;
        };
        for host_ent in hosts.flatten() {
            let host_path = host_ent.path();
            if !host_path.is_dir() {
                continue;
            }
            let host_name = host_ent.file_name().to_string_lossy().into_owned();
            let Ok(owners) = std::fs::read_dir(&host_path) else {
                continue;
            };
            for owner_ent in owners.flatten() {
                let owner_path = owner_ent.path();
                if !owner_path.is_dir() {
                    continue;
                }
                let owner_name = owner_ent.file_name().to_string_lossy().into_owned();
                let Ok(repos) = std::fs::read_dir(&owner_path) else {
                    continue;
                };
                for repo_ent in repos.flatten() {
                    let repo_path = repo_ent.path();
                    if !repo_path.is_dir() {
                        continue;
                    }
                    let repo_name = repo_ent.file_name().to_string_lossy().into_owned();
                    if !repo_name.ends_with(".git") {
                        continue;
                    }
                    let usage = disk_usage(&repo_path).unwrap_or_default();
                    let access_path = repo_path.join(GIT_MIRROR_ACCESS_FILE);
                    let last_access = std::fs::metadata(&access_path)
                        .or_else(|_| std::fs::metadata(&repo_path))
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    out.push(MirrorDiskEntry {
                        key: format!("{host_name}/{owner_name}/{repo_name}"),
                        path: repo_path,
                        allocated_bytes: usage.allocated_bytes,
                        last_access,
                    });
                }
            }
        }
        out
    }

    /// Ensures the bare mirror for `(owner, repo)` is authorized for the
    /// caller's token and up to date within `self.freshness`.
    async fn ensure_mirror_for_caller(
        &self,
        state: &UploadProxyState,
        owner: &str,
        repo_path_seg: &str,
    ) -> MirrorPrepOutcome {
        let Some((mirror_key, mirror_dir)) =
            self.resolve_mirror(&state.target, owner, repo_path_seg)
        else {
            return MirrorPrepOutcome::FallbackToProxy;
        };
        let auth_fp = auth_fingerprint(state.auth_header.as_ref());

        // Fast path: this exact `(mirror_key, auth_fp)` passed upstream check recently.
        if self.is_fresh(&mirror_key, &auth_fp, &mirror_dir) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            touch_mirror_access(&mirror_dir);
            return MirrorPrepOutcome::Ready(mirror_dir);
        }

        // Coalesce concurrent requests sharing the SAME `(mirror_key, auth_fp)`.
        let sf_lock = self.singleflight_lock(&mirror_key, &auth_fp);
        let _sf_guard = sf_lock.lock().await;

        // Re-check after acquiring singleflight: another task with the same
        // token may have just verified and refreshed the mirror.
        if self.is_fresh(&mirror_key, &auth_fp, &mirror_dir) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            touch_mirror_access(&mirror_dir);
            return MirrorPrepOutcome::Ready(mirror_dir);
        }

        // Always verify upstream auth (and fetch current ref advertisement) with
        // this caller's credentials before touching or serving the mirror.
        let upstream_repo_url = build_upstream_repo_url(&state.target, owner, repo_path_seg);
        let mut probe_url = upstream_repo_url.clone();
        let repo_path = probe_url.path().trim_end_matches('/').to_string();
        probe_url.set_path(&format!("{repo_path}/info/refs"));
        probe_url.set_query(Some("service=git-upload-pack"));

        let mut rb = state
            .client
            .get(probe_url)
            .header(http::header::HOST, state.target_host.clone());
        if let Some(auth) = &state.auth_header {
            rb = rb.header(http::header::AUTHORIZATION, auth.clone());
        }
        let probe_resp = match rb.send().await {
            Ok(r) => r,
            Err(_) => {
                return MirrorPrepOutcome::UpstreamError(proxy_error(
                    StatusCode::BAD_GATEWAY,
                    "vesper git proxy: upstream error",
                ));
            }
        };
        let status = probe_resp.status();
        if status != StatusCode::OK {
            // Propagate 401/403/404/5xx verbatim: never leak cached data on
            // auth failure or missing repository.
            let mut out = Response::builder().status(status);
            for (k, v) in probe_resp.headers() {
                if matches!(
                    k.as_str(),
                    "connection" | "keep-alive" | "transfer-encoding"
                ) {
                    continue;
                }
                out = out.header(k, v);
            }
            let body_bytes = probe_resp.bytes().await.unwrap_or_default();
            let resp = out
                .body(Body::from(body_bytes))
                .unwrap_or_else(|_| status.into_response());
            return MirrorPrepOutcome::UpstreamError(resp);
        }
        let probe_bytes = match probe_resp.bytes().await {
            Ok(b) if b.len() <= MAX_INFO_REFS_PROBE_BYTES => b,
            _ => return MirrorPrepOutcome::FallbackToProxy,
        };
        let refs_hash: [u8; 32] = Sha256::digest(&probe_bytes).into();

        // Serialize writers per mirror while checking whether upstream refs changed.
        let repo_lock = self.repo_lock(&mirror_key);
        let _repo_guard = repo_lock.lock().await;

        let already_synced = mirror_dir.join("HEAD").is_file()
            && self
                .refs_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mirror_key)
                .is_some_and(|h| *h == refs_hash);

        if already_synced {
            self.hits.fetch_add(1, Ordering::Relaxed);
            touch_mirror_access(&mirror_dir);
            self.mark_fresh(&mirror_key, &auth_fp);
            return MirrorPrepOutcome::Ready(mirror_dir);
        }

        // Populate or incrementally update the bare mirror using transient
        // `-c http.extraheader` (never written into `.git/config`).
        let auth_str = state.auth_header.as_ref().and_then(|v| v.to_str().ok());
        let sync_res = sync_bare_mirror(&mirror_dir, upstream_repo_url.as_str(), auth_str).await;
        match sync_res {
            Ok(()) => {
                self.refs_hashes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(mirror_key.clone(), refs_hash);
                touch_mirror_access(&mirror_dir);
                self.misses.fetch_add(1, Ordering::Relaxed);
                self.mark_fresh(&mirror_key, &auth_fp);
                let run_gc = {
                    let mut counts = self
                        .fetches_since_gc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let c = counts.entry(mirror_key.clone()).or_insert(0);
                    *c += 1;
                    if *c >= GIT_MIRROR_GC_INTERVAL {
                        *c = 0;
                        true
                    } else {
                        false
                    }
                };
                if run_gc {
                    let _ = run_mirror_git_gc(&mirror_dir).await;
                }
                MirrorPrepOutcome::Ready(mirror_dir)
            }
            Err(err) => {
                tracing::debug!(mirror = %mirror_key, %err, "bare git mirror sync failed; falling back to upstream proxy");
                MirrorPrepOutcome::FallbackToProxy
            }
        }
    }
}

enum MirrorPrepOutcome {
    Ready(PathBuf),
    UpstreamError(Response),
    FallbackToProxy,
}

struct MirrorDiskEntry {
    key: String,
    path: PathBuf,
    allocated_bytes: u64,
    last_access: SystemTime,
}

fn validate_git_segment(seg: &str) -> Option<&str> {
    if seg.is_empty()
        || seg == "."
        || seg == ".."
        || seg.starts_with('-')
        || seg.len() > 200
        || !seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return None;
    }
    Some(seg)
}

fn upstream_host_hash(url: &Url) -> String {
    let normalized = url.as_str().trim_end_matches('/').to_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    hex::encode(&digest[..8])
}

fn auth_fingerprint(auth: Option<&HeaderValue>) -> String {
    match auth {
        Some(v) => hex::encode(Sha256::digest(v.as_bytes())),
        None => "anon".to_string(),
    }
}

fn parse_github_repo_path<'a>(decoded_path: &'a str, suffix: &str) -> Option<(&'a str, &'a str)> {
    let rest = decoded_path
        .strip_prefix("/github/")?
        .strip_suffix(suffix)?;
    let (owner, repo) = rest.split_once('/')?;
    if repo.contains('/') {
        return None;
    }
    validate_git_segment(owner)?;
    let bare_repo = repo.strip_suffix(".git").unwrap_or(repo);
    validate_git_segment(bare_repo)?;
    Some((owner, repo))
}

fn build_upstream_repo_url(target: &Url, owner: &str, repo: &str) -> Url {
    let mut u = target.clone();
    let base = u.path().trim_end_matches('/').to_string();
    u.set_path(&format!("{base}/{owner}/{repo}"));
    u.set_query(None);
    u
}

fn touch_mirror_access(mirror_dir: &Path) {
    let marker = mirror_dir.join(GIT_MIRROR_ACCESS_FILE);
    let _ = std::fs::write(&marker, b"1");
}

fn prune_empty_parents(root: &Path) {
    let Ok(hosts) = std::fs::read_dir(root) else {
        return;
    };
    for host_ent in hosts.flatten() {
        let host_path = host_ent.path();
        if !host_path.is_dir() {
            continue;
        }
        if let Ok(owners) = std::fs::read_dir(&host_path) {
            for owner_ent in owners.flatten() {
                let owner_path = owner_ent.path();
                if owner_path.is_dir() {
                    let _ = std::fs::remove_dir(&owner_path);
                }
            }
        }
        let _ = std::fs::remove_dir(&host_path);
    }
}

/// Command-line config every host-side git command gets: no repository
/// (or guest-supplied) setting may run a program or pick a transport.
pub(crate) const HOST_GIT_SAFETY_ARGS: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.sshCommand=ssh",
    "-c",
    "core.pager=cat",
    "-c",
    "core.askPass=",
    "-c",
    "credential.helper=",
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "protocol.fd.allow=never",
    "-c",
    "submodule.recurse=false",
    "-c",
    "push.recurseSubmodules=no",
    "-c",
    "commit.gpgSign=false",
    "-c",
    "tag.gpgSign=false",
    "-c",
    "log.showRoot=true",
    "-c",
    "log.showSignature=false",
];

fn clean_git_command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("git");
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", std::env::temp_dir())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(HOST_GIT_SAFETY_ARGS)
        .kill_on_drop(true);
    cmd
}

async fn sync_bare_mirror(
    mirror_dir: &Path,
    upstream_url: &str,
    auth_header: Option<&str>,
) -> io::Result<()> {
    if let Some(parent) = mirror_dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if mirror_dir.join("HEAD").is_file() {
        let mut cmd = clean_git_command();
        cmd.arg("-C").arg(mirror_dir);
        if let Some(auth) = auth_header {
            cmd.args(["-c", &format!("http.extraheader=Authorization: {auth}")]);
        }
        cmd.args([
            "fetch",
            "--prune",
            "--quiet",
            upstream_url,
            "+refs/*:refs/*",
        ]);
        let out = cmd.output().await?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "git mirror fetch exited with {:?}",
                out.status.code()
            )));
        }
        return Ok(());
    }

    // Clone into a sibling temp dir first, then atomically rename into place so
    // concurrent readers never observe a half-initialized bare repository.
    let tmp_name = format!(
        ".tmp-{}-{}",
        mirror_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("repo.git"),
        Uuid::new_v4().simple()
    );
    let tmp_dir = mirror_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);
    let mut cmd = clean_git_command();
    if let Some(auth) = auth_header {
        cmd.args(["-c", &format!("http.extraheader=Authorization: {auth}")]);
    }
    cmd.args(["clone", "--mirror", "--quiet", upstream_url])
        .arg(&tmp_dir);
    let out = cmd.output().await?;
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(io::Error::other(format!(
            "git mirror clone exited with {:?}",
            out.status.code()
        )));
    }
    // Remove remote.origin.url (redundant and guarantees no URL/config drift).
    let mut cfg_clean = clean_git_command();
    let _ = cfg_clean
        .arg("-C")
        .arg(&tmp_dir)
        .args(["config", "--unset-all", "http.extraheader"])
        .output()
        .await;

    if mirror_dir.exists() {
        let _ = std::fs::remove_dir_all(mirror_dir);
    }
    if let Err(err) = std::fs::rename(&tmp_dir, mirror_dir) {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(err);
    }
    Ok(())
}

async fn run_mirror_git_gc(mirror_dir: &Path) -> io::Result<()> {
    let mut cmd = clean_git_command();
    cmd.arg("-C")
        .arg(mirror_dir)
        .args(["gc", "--auto", "--quiet"]);
    let _ = cmd.output().await?;
    Ok(())
}

async fn serve_mirror_info_refs(
    mirror_dir: &Path,
    git_protocol: Option<&str>,
) -> io::Result<Response> {
    let mut cmd = clean_git_command();
    if let Some(proto) = git_protocol
        && !proto.is_empty()
    {
        cmd.env("GIT_PROTOCOL", proto);
    }
    cmd.args(["upload-pack", "--stateless-rpc", "--advertise-refs"])
        .arg(mirror_dir);
    let out = cmd.output().await?;
    if !out.status.success() {
        return Err(io::Error::other("git upload-pack --advertise-refs failed"));
    }
    let preamble = b"001e# service=git-upload-pack\n0000";
    let mut body = Vec::with_capacity(preamble.len() + out.stdout.len());
    body.extend_from_slice(preamble);
    body.extend_from_slice(&out.stdout);
    Response::builder()
        .status(StatusCode::OK)
        .header(
            http::header::CONTENT_TYPE,
            "application/x-git-upload-pack-advertisement",
        )
        .header(http::header::CACHE_CONTROL, "no-cache")
        .body(Body::from(body))
        .map_err(io::Error::other)
}

async fn serve_mirror_upload_pack(
    mirror_dir: &Path,
    git_protocol: Option<&str>,
    req_body: &[u8],
) -> io::Result<Option<Response>> {
    let mut cmd = clean_git_command();
    if let Some(proto) = git_protocol
        && !proto.is_empty()
    {
        cmd.env("GIT_PROTOCOL", proto);
    }
    cmd.args(["upload-pack", "--stateless-rpc"])
        .arg(mirror_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(req_body).await?;
        let _ = stdin.shutdown().await;
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        // E.g. rare unadvertised SHA request not present in the bare mirror:
        // signal caller to fall back transparently to upstream proxy.
        return Ok(None);
    }
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header(
            http::header::CONTENT_TYPE,
            "application/x-git-upload-pack-result",
        )
        .header(http::header::CACHE_CONTROL, "no-cache")
        .body(Body::from(out.stdout))
        .map_err(io::Error::other)?;
    Ok(Some(resp))
}

/// Internal state for [`new_git_upload_proxy`]. Intentionally does not derive
/// `Debug` so the injected auth header can never be accidentally logged.
struct UploadProxyState {
    client: reqwest::Client,
    target: Url,
    target_host: HeaderValue,
    auth_header: Option<HeaderValue>,
    mirror: Option<Arc<GitMirrorStore>>,
    lfs_cache: Option<Arc<super::lfs_cache::LfsCacheStore>>,
}

fn proxy_error(status: StatusCode, msg: &'static str) -> Response {
    (status, format!("{msg}\n")).into_response()
}

fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn bad_gateway_router() -> Router {
    Router::new()
        .fallback(|| async { proxy_error(StatusCode::BAD_GATEWAY, "invalid upstream git URL") })
}

/// Returns an HTTP router mapped at `http://git.vesper.internal` allowing
/// read-only smart-HTTP `git-upload-pack` fetches with host-injected PAT while
/// rejecting `git-receive-pack` pushes, path traversal, and unrelated paths.
pub fn new_git_upload_proxy(github_base_url: &str, token: &str) -> Router {
    new_git_upload_proxy_with_stores(github_base_url, token, None, None)
}

/// Like [`new_git_upload_proxy`], optionally backed by a shared host bare
/// [`GitMirrorStore`] so repeated clones and parallel subagent fetches serve
/// objects locally with auth-safe refresh coalescing.
pub fn new_git_upload_proxy_with_mirror(
    github_base_url: &str,
    token: &str,
    mirror: Option<Arc<GitMirrorStore>>,
) -> Router {
    new_git_upload_proxy_with_stores(github_base_url, token, mirror, None)
}

/// Like [`new_git_upload_proxy_with_mirror`], also enabling the strictly
/// read-only Git LFS batch proxy and pull-through object cache backed by
/// `lfs_cache`.
pub fn new_git_upload_proxy_with_stores(
    github_base_url: &str,
    token: &str,
    mirror: Option<Arc<GitMirrorStore>>,
    lfs_cache: Option<Arc<super::lfs_cache::LfsCacheStore>>,
) -> Router {
    let base = if github_base_url.is_empty() {
        "https://github.com"
    } else {
        github_base_url
    };
    let trimmed = base.trim_end_matches('/');
    let Ok(target) = Url::parse(trimmed) else {
        return bad_gateway_router();
    };
    let Some(host_str) = target.host_str().filter(|h| !h.is_empty()) else {
        return bad_gateway_router();
    };
    if !matches!(target.scheme(), "http" | "https") {
        return bad_gateway_router();
    }
    let target_host_str = match target.port() {
        Some(port) => format!("{host_str}:{port}"),
        None => host_str.to_string(),
    };
    let Ok(target_host) = HeaderValue::from_str(&target_host_str) else {
        return bad_gateway_router();
    };
    let auth_header = if token.is_empty() {
        None
    } else {
        let encoded = STANDARD.encode(format!("x-access-token:{token}"));
        HeaderValue::from_str(&format!("Basic {encoded}")).ok()
    };
    let client = proxy_client(!is_loopback_url(&target));
    let state = Arc::new(UploadProxyState {
        client,
        target,
        target_host,
        auth_header,
        mirror,
        lfs_cache,
    });
    Router::new().fallback(move |req: Request| {
        let state = Arc::clone(&state);
        async move { handle_git_upload_proxy(state, req).await }
    })
}

fn parse_lfs_cache_path(decoded_path: &str) -> Option<(&str, &str, &str)> {
    let rest = decoded_path.strip_prefix("/lfs-cache/")?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let oid = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    validate_git_segment(owner)?;
    let bare_repo = repo.strip_suffix(".git").unwrap_or(repo);
    validate_git_segment(bare_repo)?;
    if !vesper_core::lfs::is_valid_lfs_oid(oid) {
        return None;
    }
    Some((owner, bare_repo, oid))
}

async fn handle_git_upload_proxy(state: Arc<UploadProxyState>, req: Request) -> Response {
    // `req.uri().path()` is the raw (still percent-encoded) URI path.
    let raw_path = req.uri().path();
    let raw_lower = raw_path.to_ascii_lowercase();
    if raw_lower.contains("%2e") || raw_lower.contains("%2f") {
        return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
    }
    let Ok(decoded) = percent_encoding::percent_decode_str(raw_path).decode_utf8() else {
        return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
    };
    let p = decoded.as_ref();
    if raw_path.contains("..")
        || p.contains("..")
        || p.contains('\0')
        || path_clean(raw_path) != raw_path
        || path_clean(p) != p
    {
        return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
    }

    // Read-only LFS pull-through cache download route:
    // `GET /lfs-cache/{owner}/{repo}/{oid}`
    if raw_path.starts_with("/lfs-cache/") {
        if *req.method() != Method::GET || req.uri().query().is_some_and(|q| !q.is_empty()) {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: only GET allowed on /lfs-cache/",
            );
        }
        let Some((owner, bare_repo, oid)) = parse_lfs_cache_path(p) else {
            return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
        };
        let Some(lfs_cache) = &state.lfs_cache else {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: LFS cache unavailable",
            );
        };
        let host_hash = upstream_host_hash(&state.target);
        let mirror_key = format!("{host_hash}/{owner}/{bare_repo}.git");
        let auth_fp = auth_fingerprint(state.auth_header.as_ref());
        return lfs_cache
            .serve_cached_or_fetch(
                &state.client,
                &mirror_key,
                &auth_fp,
                oid,
                state.auth_header.is_some(),
            )
            .await;
    }

    if !raw_path.starts_with("/github/") || !p.starts_with("/github/") {
        return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
    }

    // Read-only Git LFS Batch API proxy:
    // `POST /github/{owner}/{repo}[.git]/info/lfs/objects/batch`
    if p.ends_with("/info/lfs/objects/batch") {
        if *req.method() != Method::POST || req.uri().query().is_some_and(|q| !q.is_empty()) {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: only POST allowed on LFS batch endpoint",
            );
        }
        let Some((owner, repo_seg)) = parse_github_repo_path(p, "/info/lfs/objects/batch") else {
            return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
        };
        let Some(lfs_cache) = &state.lfs_cache else {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: LFS proxy unavailable",
            );
        };
        let owner = owner.to_owned();
        let bare_repo = repo_seg.strip_suffix(".git").unwrap_or(repo_seg).to_owned();
        let Ok(body_bytes) = axum::body::to_bytes(
            req.into_body(),
            super::lfs_cache::MAX_LFS_BATCH_REQUEST_BYTES,
        )
        .await
        else {
            return proxy_error(
                StatusCode::BAD_REQUEST,
                "vesper git proxy: invalid LFS batch request body",
            );
        };
        let host_hash = upstream_host_hash(&state.target);
        let mirror_key = format!("{host_hash}/{owner}/{bare_repo}.git");
        let auth_fp = auth_fingerprint(state.auth_header.as_ref());
        return super::lfs_cache::handle_lfs_batch_proxy(
            &state.client,
            &state.target,
            &state.target_host,
            state.auth_header.as_ref(),
            lfs_cache,
            &mirror_key,
            &auth_fp,
            &owner,
            &bare_repo,
            body_bytes,
        )
        .await;
    }

    let raw_query = req.uri().query().unwrap_or("");
    let mut services: Vec<String> = Vec::new();
    let mut has_other_params = false;
    if !raw_query.is_empty() {
        for (k, v) in url::form_urlencoded::parse(raw_query.as_bytes()) {
            if k == "service" {
                services.push(v.into_owned());
            } else {
                has_other_params = true;
            }
        }
    }
    for svc in &services {
        if svc == "git-receive-pack" {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: push disabled from microVM (host-side push only)",
            );
        }
    }
    if p.ends_with("/git-receive-pack") {
        return proxy_error(
            StatusCode::FORBIDDEN,
            "vesper git proxy: push disabled from microVM (host-side push only)",
        );
    }

    let has_semicolon = raw_query.contains(';');
    if p.ends_with("/info/refs") {
        if *req.method() != Method::GET
            || services.len() != 1
            || services.first().map(String::as_str) != Some("git-upload-pack")
            || has_other_params
            || has_semicolon
        {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: only git-upload-pack allowed",
            );
        }
        let decoded_path = p.to_owned();
        if let Some(mirror) = &state.mirror
            && let Some((owner, repo)) = parse_github_repo_path(&decoded_path, "/info/refs")
        {
            let git_protocol = req
                .headers()
                .get("git-protocol")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            match mirror.ensure_mirror_for_caller(&state, owner, repo).await {
                MirrorPrepOutcome::Ready(mirror_dir) => {
                    if let Ok(resp) =
                        serve_mirror_info_refs(&mirror_dir, git_protocol.as_deref()).await
                    {
                        return resp;
                    }
                }
                MirrorPrepOutcome::UpstreamError(resp) => return resp,
                MirrorPrepOutcome::FallbackToProxy => {}
            }
        }
        return forward_git_upload_request(&state, req, &decoded_path).await;
    }

    if p.ends_with("/git-upload-pack") && *req.method() == Method::POST {
        if !services.is_empty() {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: unexpected service query parameter",
            );
        }
        if has_other_params || has_semicolon || !raw_query.is_empty() {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: unexpected query parameter",
            );
        }
        let decoded_path = p.to_owned();
        if let Some(mirror) = &state.mirror
            && let Some((owner, repo)) = parse_github_repo_path(&decoded_path, "/git-upload-pack")
        {
            let (parts, body) = req.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, MAX_UPLOAD_PACK_REQUEST_BYTES).await else {
                return proxy_error(
                    StatusCode::BAD_GATEWAY,
                    "vesper git proxy: invalid request body",
                );
            };
            let git_protocol = parts
                .headers
                .get("git-protocol")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            match mirror.ensure_mirror_for_caller(&state, owner, repo).await {
                MirrorPrepOutcome::Ready(mirror_dir) => {
                    if let Ok(Some(resp)) =
                        serve_mirror_upload_pack(&mirror_dir, git_protocol.as_deref(), &bytes).await
                    {
                        return resp;
                    }
                    // Rare-SHA fallback: forward to upstream after caller auth succeeded.
                    return forward_git_upload_parts(
                        &state,
                        parts.method,
                        &parts.headers,
                        bytes,
                        &decoded_path,
                    )
                    .await;
                }
                MirrorPrepOutcome::UpstreamError(resp) => return resp,
                MirrorPrepOutcome::FallbackToProxy => {
                    return forward_git_upload_parts(
                        &state,
                        parts.method,
                        &parts.headers,
                        bytes,
                        &decoded_path,
                    )
                    .await;
                }
            }
        }
        return forward_git_upload_request(&state, req, &decoded_path).await;
    }

    proxy_error(
        StatusCode::FORBIDDEN,
        "vesper git proxy: unsupported git endpoint",
    )
}

async fn forward_git_upload_request(
    state: &UploadProxyState,
    req: Request,
    decoded_path: &str,
) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MAX_UPLOAD_PACK_REQUEST_BYTES).await else {
        return proxy_error(
            StatusCode::BAD_GATEWAY,
            "vesper git proxy: invalid request body",
        );
    };
    forward_git_upload_parts(state, parts.method, &parts.headers, bytes, decoded_path).await
}

async fn forward_git_upload_parts(
    state: &UploadProxyState,
    method: Method,
    headers: &HeaderMap,
    bytes: Bytes,
    decoded_path: &str,
) -> Response {
    let cleaned = path_clean(decoded_path);
    let clean_path = cleaned.strip_prefix("/github").unwrap_or(&cleaned);
    let mut upstream_url = state.target.clone();
    let base = upstream_url.path().trim_end_matches('/').to_string();
    upstream_url.set_path(&format!("{base}{clean_path}"));
    if clean_path.ends_with("/info/refs") {
        upstream_url.set_query(Some("service=git-upload-pack"));
    } else {
        upstream_url.set_query(None);
    }

    let mut rb = state.client.request(method, upstream_url).body(bytes);
    for (k, v) in headers {
        // Strip Host, any guest-supplied Authorization, and hop-by-hop headers.
        if matches!(
            k.as_str(),
            "host"
                | "authorization"
                | "content-length"
                | "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "proxy-connection"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
        ) {
            continue;
        }
        rb = rb.header(k, v);
    }
    rb = rb.header(http::header::HOST, state.target_host.clone());
    if let Some(auth) = &state.auth_header {
        rb = rb.header(http::header::AUTHORIZATION, auth.clone());
    }

    match rb.send().await {
        Ok(resp) => {
            let mut out = Response::builder().status(resp.status());
            for (k, v) in resp.headers() {
                if matches!(
                    k.as_str(),
                    "connection" | "keep-alive" | "transfer-encoding"
                ) {
                    continue;
                }
                out = out.header(k, v);
            }
            out.body(Body::from_stream(resp.bytes_stream()))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(_) => proxy_error(StatusCode::BAD_GATEWAY, "vesper git proxy: upstream error"),
    }
}

/// Appends `url.http://git.vesper.internal/github/.insteadOf` entries to `GIT_CONFIG_*` in `env` so
/// HTTPS and SSH github.com remotes fetch through the host upload proxy.
pub fn rewrite_git_instead_of_env(env: &mut HashMap<String, String>, rewrite_from: &str) {
    let mut from_https = if rewrite_from.is_empty() {
        "https://github.com/".to_string()
    } else {
        rewrite_from.to_string()
    };
    if !from_https.ends_with('/') {
        from_https.push('/');
    }
    let mut idx: usize = env
        .get("GIT_CONFIG_COUNT")
        .and_then(|raw| raw.parse::<isize>().ok())
        .filter(|&n| n > 0)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    // SSH remotes on github.com go through the proxy too: the VM has no
    // SSH key (pushes happen on the host, over HTTPS with the PAT).
    let key = format!("url.http://{INTERNAL_GIT_HOST}/github/.insteadOf");
    for from in [
        from_https.as_str(),
        "git@github.com:",
        "ssh://git@github.com/",
        "ssh://git@github.com:22/",
    ] {
        env.insert(format!("GIT_CONFIG_KEY_{idx}"), key.clone());
        env.insert(format!("GIT_CONFIG_VALUE_{idx}"), from.to_string());
        idx += 1;
    }
    env.insert("GIT_CONFIG_COUNT".to_string(), idx.to_string());
}

/// Hardcoded path of the SHA-256-verified `git-lfs` binary in `agent-base`.
pub const MICROVM_GIT_LFS_BIN: &str = "/usr/bin/git-lfs";

/// Appends trusted system-only `filter.lfs.*` entries (and optional `lfs.url`
/// pointing at `http://git.vesper.internal/github/{owner}/{repo}.git/info/lfs`)
/// into `GIT_CONFIG_*` inside `env`.
///
/// Untrusted repository `.git/config` files are still scrubbed of `filter.*`;
/// Git only invokes `filter.lfs.*` when `.gitattributes` declares `filter=lfs`.
/// When `lfs_mode == "disabled"`, nothing is injected.
pub fn inject_microvm_lfs_git_config_env(
    env: &mut HashMap<String, String>,
    lfs_mode: &str,
    primary_repo_url: Option<&str>,
) {
    if lfs_mode.trim().eq_ignore_ascii_case("disabled") {
        return;
    }
    let mut idx: usize = env
        .get("GIT_CONFIG_COUNT")
        .and_then(|raw| raw.parse::<isize>().ok())
        .filter(|&n| n > 0)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    let mut entries = vec![
        (
            "filter.lfs.process",
            format!("{MICROVM_GIT_LFS_BIN} filter-process"),
        ),
        (
            "filter.lfs.clean",
            format!("{MICROVM_GIT_LFS_BIN} clean -- %f"),
        ),
        (
            "filter.lfs.smudge",
            format!("{MICROVM_GIT_LFS_BIN} smudge -- %f"),
        ),
        ("filter.lfs.required", "true".to_string()),
    ];
    if let Some(repo_url) = primary_repo_url
        && let Some((owner, repo)) = parse_repo(repo_url)
    {
        entries.push((
            "lfs.url",
            format!("http://{INTERNAL_GIT_HOST}/github/{owner}/{repo}.git/info/lfs"),
        ));
    }
    for (k, v) in entries {
        env.insert(format!("GIT_CONFIG_KEY_{idx}"), k.to_string());
        env.insert(format!("GIT_CONFIG_VALUE_{idx}"), v);
        idx += 1;
    }
    env.insert("GIT_CONFIG_COUNT".to_string(), idx.to_string());
}

/// Streams a regular file from a guest workspace to `dst_path` on the host with `0600` permissions,
/// enforcing `limit` both before and during streaming.
pub async fn copy_guest_file_to_host(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    rel: &str,
    dst_path: &Path,
    limit: u64,
) -> io::Result<()> {
    let (mut reader, size) = b.open_workspace_file(ctx, run_id, rel, limit).await?;
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{rel} is larger than {} MiB", limit >> 20),
        ));
    }
    let mut opts = tokio::fs::OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(dst_path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(dst_path, std::fs::Permissions::from_mode(0o600)).await?;
    }
    let copy_res: io::Result<()> = async {
        let mut limited = AsyncReadExt::take(&mut reader, limit.saturating_add(1));
        let copied = tokio::select! {
            biased;
            () = ctx.cancelled() => {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "context canceled"));
            }
            res = tokio::io::copy(&mut limited, &mut file) => res?,
        };
        if copied > limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("{rel} exceeds limit of {limit} bytes"),
            ));
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(err) = copy_res {
        let _ = tokio::fs::remove_file(dst_path).await;
        return Err(err);
    }
    Ok(())
}

/// Private host-side temporary directory (`0700`) removed on drop.
pub struct HostTempDir {
    path: PathBuf,
}

impl HostTempDir {
    pub fn new(prefix: &str) -> io::Result<Self> {
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let candidate = base.join(format!("{prefix}{}", Uuid::new_v4()));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create unique temp dir",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for HostTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Runs `push_bundle_script` on the host against `bundle_host_path`, passing `token` only via
/// `GH_TOKEN` and redacting it from combined output and errors.
#[allow(clippy::too_many_arguments)]
pub async fn run_host_push_bundle(
    ctx: &Ctx,
    bundle_host_path: &Path,
    bare_host_path: &Path,
    url: &str,
    dest_branch: &str,
    token: &str,
    base: bool,
) -> (String, Option<String>) {
    let bundle_name = bundle_host_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("push.bundle");
    let bare_name = bare_host_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("stage.git");
    let script = push_bundle_script(bundle_name, bare_name, url, dest_branch, base, true);
    run_host_push_script(ctx, &script, bundle_host_path, token).await
}

/// Runs a host push shell script in `bundle_host_path`'s directory with a minimal environment
/// (`PATH`, `HOME`, `TMPDIR`, `GH_TOKEN`), redacting `GH_TOKEN` from both the combined output and
/// any returned error string.
pub async fn run_host_push_script(
    ctx: &Ctx,
    script: &str,
    bundle_host_path: &Path,
    token: &str,
) -> (String, Option<String>) {
    let host_dir = bundle_host_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(script)
        .current_dir(host_dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", host_dir)
        .env("TMPDIR", host_dir)
        .env("GH_TOKEN", token)
        .kill_on_drop(true);
    let output = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => {
            return (String::new(), Some("context canceled".to_string()));
        }
        res = cmd.output() => res,
    };
    match output {
        Ok(out) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            if !out.stderr.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&String::from_utf8_lossy(&out.stderr));
            }
            let redacted = redact(&combined, &token_env);
            if out.status.success() {
                (redacted, None)
            } else {
                let code = out.status.code().unwrap_or(-1);
                let tail = last_lines(&redacted, 10);
                let err_msg = if tail.is_empty() {
                    format!("exit {code}")
                } else {
                    format!("exit {code}: {tail}")
                };
                (redacted, Some(redact(&err_msg, &token_env)))
            }
        }
        Err(e) => (String::new(), Some(redact(&e.to_string(), &token_env))),
    }
}

/// Runs git on the host against a bare repository with hooks and global/system config disabled,
/// returning `(stdout, cut, exit_code)`.
pub async fn host_git_cmd(
    ctx: &Ctx,
    bare_dir: &Path,
    limit: usize,
    args: &[&str],
) -> io::Result<(Vec<u8>, bool, i32)> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(bare_dir)
        .args(HOST_GIT_SAFETY_ARGS)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", std::env::temp_dir())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    let output = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "context canceled"));
        }
        res = cmd.output() => res?,
    };
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        return Ok((output.stdout, false, code));
    }
    let mut out = output.stdout;
    let mut cut = false;
    if limit > 0 && out.len() > limit {
        out.truncate(limit);
        cut = true;
    }
    Ok((out, cut, 0))
}

/// Runs git on the host bare repo and returns its trimmed stdout, or `""` on failure.
pub async fn host_git_line(ctx: &Ctx, bare_dir: &Path, args: &[&str]) -> String {
    match host_git_cmd(ctx, bare_dir, 0, args).await {
        Ok((out, _, 0)) => String::from_utf8_lossy(&out).trim().to_string(),
        _ => String::new(),
    }
}

/// Lists commits in `base.head` from a host bare repo, newest first.
pub async fn host_commit_list(ctx: &Ctx, bare_dir: &Path, base: &str, head: &str) -> Vec<Commit> {
    if base == head {
        return Vec::new();
    }
    let range = format!("{base}..{head}");
    match host_git_cmd(
        ctx,
        bare_dir,
        1 << 20,
        &[
            "log",
            "--no-color",
            "--format=%H%x1f%s%x1e",
            "-n",
            "100",
            &range,
        ],
    )
    .await
    {
        Ok((out, _, 0)) => parse_commit_list(&out),
        _ => Vec::new(),
    }
}

/// Computes redacted display-budgeted and complete code changes between `from` and `to` in a host
/// bare repo.
pub async fn host_commit_changes(
    ctx: &Ctx,
    bare_dir: &Path,
    from: &str,
    to: &str,
    env: &HashMap<String, String>,
) -> Result<(Vec<CodeChange>, Vec<CodeChange>), String> {
    let numstat_args = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--numstat",
        "-z",
        from,
        to,
        "--",
    ];
    let (numstat, cut, code, err) = match host_git_cmd(ctx, bare_dir, 1 << 20, &numstat_args).await
    {
        Ok((out, cut, code)) => (out, cut, code, None),
        Err(e) => (Vec::new(), false, -1, Some(e.to_string())),
    };
    if err.is_some() || code != 0 || cut {
        return Err(format!(
            "git diff --numstat: exit {code}: {}",
            err.as_deref().unwrap_or("<nil>")
        ));
    }
    let patch_args = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-p",
        "--unified=3",
        from,
        to,
        "--",
    ];
    let (patch, patch_cut, code, err) =
        match host_git_cmd(ctx, bare_dir, CODE_DIFF_READ_LIMIT, &patch_args).await {
            Ok((out, cut, code)) => (out, cut, code, None),
            Err(e) => (Vec::new(), false, -1, Some(e.to_string())),
        };
    if err.is_some() || code != 0 {
        return Err(format!(
            "git diff -p: exit {code}: {}",
            err.as_deref().unwrap_or("<nil>")
        ));
    }
    let changes = parse_code_changes(&numstat, &String::from_utf8_lossy(&patch), patch_cut)?;
    Ok(redact_and_budget_code_changes(changes, env))
}

/// Joins `dir` and `suffix` with `/` separators, normalizing `""` and `"."`.
pub fn path_or_dot(dir: &str, suffix: &str) -> String {
    if dir.is_empty() || dir == "." {
        if suffix.is_empty() {
            return ".".to_string();
        }
        return suffix.to_string();
    }
    if suffix.is_empty() {
        return dir.to_string();
    }
    path_join(dir, suffix)
}

/// A staged change's base tree, read from the host's bare staging repository.
struct HostBaseTree {
    bare_dir: PathBuf,
    base: String,
    target_tip_sha: String,
    head_contains_target_tip: Option<bool>,
}

impl PushGateBase for HostBaseTree {
    fn target_tip_status(&self) -> (String, Option<bool>) {
        (self.target_tip_sha.clone(), self.head_contains_target_tip)
    }

    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let spec = format!("{}:{rel_path}", self.base);
            match host_git_cmd(
                ctx,
                &self.bare_dir,
                PR_GATE_MAX_FILE_BYTES,
                &["show", &spec],
            )
            .await
            {
                Ok((b, _, 0)) => Some(b),
                _ => None,
            }
        })
    }

    fn list_base_paths<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            match host_git_cmd(
                ctx,
                &self.bare_dir,
                512 << 10,
                &["ls-tree", "-r", "--name-only", &self.base],
            )
            .await
            {
                Ok((b, _, 0)) => split_non_empty_lines(&b),
                _ => Vec::new(),
            }
        })
    }
}

/// A staged change's base tree, read from the workspace (used when promoting an
/// already-pushed draft PR with no new bundle commits).
struct WorkspaceBaseTreeHost<'r> {
    runner: &'r Runner,
    run_id: String,
    git_dir: String,
    base: String,
}

impl PushGateBase for WorkspaceBaseTreeHost<'_> {
    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let spec = format!("{}:{rel_path}", self.base);
            match self
                .runner
                .git_cmd(
                    ctx,
                    &self.run_id,
                    &self.git_dir,
                    None,
                    PR_GATE_MAX_FILE_BYTES,
                    &["show", &spec],
                )
                .await
            {
                Ok((b, _, 0)) => Some(b),
                _ => None,
            }
        })
    }

    fn list_base_paths<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            match self
                .runner
                .git_cmd(
                    ctx,
                    &self.run_id,
                    &self.git_dir,
                    None,
                    512 << 10,
                    &["ls-tree", "-r", "--name-only", &self.base],
                )
                .await
            {
                Ok((b, _, 0)) => split_non_empty_lines(&b),
                _ => Vec::new(),
            }
        })
    }
}

async fn cleanup_partial_lfs(blobs: &dyn super::runner_lifecycle::Blobs, keys: &[String]) {
    for key in keys {
        let _ = blobs
            .delete(vesper_core::config::BLOB_LFS_STAGING_BUCKET, key)
            .await;
    }
}

impl Runner {
    /// Stages a push request from the host: bundles the branch in the guest with no credentials,
    /// copies the bundle to a private host directory, pushes to the staging ref from the host with
    /// `GH_TOKEN`, inspects commits/diff/PR gates on the host bare repo, and records the staged
    /// push request.
    #[allow(clippy::too_many_arguments)]
    pub async fn stage_on_host(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        repo_url: &str,
        token: &str,
    ) -> Result<PushRequest, String> {
        let id = req.id.to_string();
        let guest_bundle = bundle_path(&id);
        let guest_lfs_manifest = lfs_manifest_path(&id);
        let res = self
            .stage_on_host_inner(
                ctx,
                c,
                req,
                dir,
                repo_url,
                token,
                &id,
                &guest_bundle,
                &guest_lfs_manifest,
            )
            .await;
        let cleanup = format!(
            "rm -rf {} {} {}",
            shell_quote(&stage_dir(&id)),
            shell_quote(&guest_bundle),
            shell_quote(&guest_lfs_manifest)
        );
        let _ = self
            .run_script(
                &ctx.without_cancel(),
                c.run.id,
                "vesper-push-cleanup",
                &cleanup,
                &HashMap::new(),
            )
            .await;
        res
    }

    /// Reads the credential-free LFS manifest produced inside the workspace,
    /// streams each referenced `.git/lfs/objects/<aa>/<bb>/<oid>` file to the
    /// host, re-verifies its SHA-256 digest and size against server caps, and
    /// stores the verified bytes in Vesper's `lfs-staging` blob bucket (never
    /// uploading to GitHub until push approval / auto-ship).
    pub(super) async fn stage_lfs_objects_from_workspace(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        guest_lfs_manifest: &str,
    ) -> Result<Vec<vesper_core::lfs::StagedLfsObject>, String> {
        use std::collections::HashSet;
        use vesper_core::config::BLOB_LFS_STAGING_BUCKET;
        use vesper_core::lfs::{
            GuestLfsObject, MAX_LFS_OBJECT_BYTES, MAX_LFS_PUSH_TOTAL_BYTES, StagedLfsObject,
            is_valid_lfs_oid,
        };

        const MAX_LFS_MANIFEST_BYTES: u64 = 4 << 20;
        let host_tmp = HostTempDir::new("vesper-lfs-stage-").map_err(|e| e.to_string())?;
        let host_manifest = host_tmp.path().join("lfs.json");
        if let Err(err) = copy_guest_file_to_host(
            &ctx.cancel,
            self.backend.as_ref(),
            &c.run.id.to_string(),
            guest_lfs_manifest,
            &host_manifest,
            MAX_LFS_MANIFEST_BYTES,
        )
        .await
        {
            if err.kind() == io::ErrorKind::NotFound {
                return Ok(Vec::new());
            }
            return Err(format!("read staged LFS manifest: {err}"));
        }
        let raw_manifest = tokio::fs::read(&host_manifest)
            .await
            .map_err(|e| format!("read staged LFS manifest: {e}"))?;
        if raw_manifest.is_empty() {
            return Ok(Vec::new());
        }
        let entries: Vec<GuestLfsObject> = serde_json::from_slice(&raw_manifest)
            .map_err(|e| format!("parse staged LFS manifest: {e}"))?;
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let Some(blobs) = &self.blobs else {
            return Err(
                "This push includes Git LFS objects, but blob storage is not configured on this server."
                    .to_string(),
            );
        };

        let mut staged: Vec<StagedLfsObject> = Vec::with_capacity(entries.len());
        let mut uploaded_keys: Vec<String> = Vec::new();
        let mut seen_oids: HashSet<String> = HashSet::new();
        let mut total_bytes: u64 = 0;

        for entry in entries {
            if !is_valid_lfs_oid(&entry.oid) {
                cleanup_partial_lfs(blobs.as_ref(), &uploaded_keys).await;
                return Err(format!(
                    "Invalid Git LFS object id {:?} in staged manifest.",
                    entry.oid
                ));
            }
            if entry.size > MAX_LFS_OBJECT_BYTES {
                cleanup_partial_lfs(blobs.as_ref(), &uploaded_keys).await;
                return Err(format!(
                    "Git LFS object {} ({}) exceeds the {} MiB per-object staging limit.",
                    entry.path,
                    vesper_core::lfs::format_lfs_size(entry.size),
                    MAX_LFS_OBJECT_BYTES >> 20
                ));
            }
            let blob_key = format!("{}/{}", req.id, entry.oid);
            if seen_oids.insert(entry.oid.clone()) {
                total_bytes = total_bytes.saturating_add(entry.size);
                if total_bytes > MAX_LFS_PUSH_TOTAL_BYTES {
                    cleanup_partial_lfs(blobs.as_ref(), &uploaded_keys).await;
                    return Err(format!(
                        "Staged Git LFS objects exceed the {} GiB per-push limit.",
                        MAX_LFS_PUSH_TOTAL_BYTES >> 30
                    ));
                }
                let rel_obj = format!(
                    ".git/lfs/objects/{}/{}/{}",
                    &entry.oid[0..2],
                    &entry.oid[2..4],
                    entry.oid
                );
                let guest_obj_rel = if dir == "." || dir.is_empty() {
                    rel_obj
                } else {
                    path_join(dir, &rel_obj)
                };
                let host_obj_path = host_tmp.path().join(format!("{}.bin", entry.oid));
                if let Err(err) = copy_guest_file_to_host(
                    &ctx.cancel,
                    self.backend.as_ref(),
                    &c.run.id.to_string(),
                    &guest_obj_rel,
                    &host_obj_path,
                    entry.size.min(MAX_LFS_OBJECT_BYTES),
                )
                .await
                {
                    cleanup_partial_lfs(blobs.as_ref(), &uploaded_keys).await;
                    return Err(format!(
                        "Failed to read Git LFS object {} ({}): {err}",
                        entry.oid, entry.path
                    ));
                }
                let bytes = match tokio::fs::read(&host_obj_path).await {
                    Ok(b) => b,
                    Err(err) => {
                        cleanup_partial_lfs(blobs.as_ref(), &uploaded_keys).await;
                        return Err(format!(
                            "Failed to read host temp LFS object {}: {err}",
                            entry.oid
                        ));
                    }
                };
                let actual_oid = hex::encode(Sha256::digest(&bytes));
                if actual_oid != entry.oid || bytes.len() as u64 != entry.size {
                    cleanup_partial_lfs(blobs.as_ref(), &uploaded_keys).await;
                    return Err(format!(
                        "Git LFS object {} ({}) failed host SHA-256 verification.",
                        entry.oid, entry.path
                    ));
                }
                if let Err(err) = blobs
                    .put(
                        BLOB_LFS_STAGING_BUCKET,
                        &blob_key,
                        bytes,
                        "application/octet-stream",
                    )
                    .await
                {
                    cleanup_partial_lfs(blobs.as_ref(), &uploaded_keys).await;
                    return Err(format!(
                        "Failed to stage Git LFS object {} in Vesper blob store: {err}",
                        entry.oid
                    ));
                }
                uploaded_keys.push(blob_key.clone());
            }
            staged.push(StagedLfsObject {
                oid: entry.oid,
                size: entry.size,
                path: entry.path,
                blob_key,
            });
        }
        Ok(staged)
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_on_host_inner(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        repo_url: &str,
        token: &str,
        id: &str,
        guest_bundle: &str,
        guest_lfs_manifest: &str,
    ) -> Result<PushRequest, String> {
        let staging = staging_branch(req.id);
        let (out, err) = self
            .run_script_output(
                ctx,
                c.run.id,
                "vesper-push-bundle",
                &bundle_script_with_lfs(
                    dir,
                    &format!("refs/heads/{}", req.branch),
                    guest_bundle,
                    Some(guest_lfs_manifest),
                ),
                &HashMap::new(),
            )
            .await;
        if let Some(err) = err {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                last_line(&out, Some(&err.to_string()))
            ));
        }
        if !out.contains(BUNDLE_MARKER) {
            if let Some(promoted) = self
                .stage_existing_draft_promotion_host(ctx, c, req, dir, token)
                .await?
            {
                return Ok(promoted);
            }
            return Err(format!(
                "{} has no commits GitHub doesn't already have. Commit the work, then ask again.",
                req.branch
            ));
        }

        let eff_bundle_bytes = crate::store::chat::resolve_effective_run_resources(
            &self.pool,
            c.run.id,
            vesper_core::space_resources::server_default_desktop_overlay_gb(),
        )
        .await
        .max_host_bundle_bytes;
        let host_tmp = HostTempDir::new("vesper-stage-").map_err(|e| e.to_string())?;
        let host_bundle = host_tmp.path().join("push.bundle");
        copy_guest_file_to_host(
            &ctx.cancel,
            self.backend.as_ref(),
            &c.run.id.to_string(),
            guest_bundle,
            &host_bundle,
            eff_bundle_bytes,
        )
        .await
        .map_err(|e| format!("read staged bundle: {e}"))?;

        let staged_lfs = self
            .stage_lfs_objects_from_workspace(ctx, c, req, dir, guest_lfs_manifest)
            .await?;

        let host_bare = host_tmp.path().join("stage.git");
        let (out, err) = run_host_push_bundle(
            ctx,
            &host_bundle,
            &host_bare,
            repo_url,
            &staging,
            token,
            true,
        )
        .await;
        if let Some(err) = err {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                push_error_detail(&out, Some(&err))
            ));
        }
        let base_branch = marker_value(&out, STAGED_MARKER);
        let base = marker_value(&out, BASE_MARKER);
        if base_branch.is_empty() {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                push_error_detail(&out, None)
            ));
        }
        if base_branch == req.branch {
            return Err(format!(
                "{} is the default branch; push a work branch instead.",
                req.branch
            ));
        }

        let head = host_git_line(
            ctx,
            &host_bare,
            &["rev-parse", "--verify", "-q", "refs/heads/stage"],
        )
        .await;
        if !is_commit(&head) || !is_commit(&base) {
            return Err(format!(
                "{} shares no history with the repository on GitHub.",
                req.branch
            ));
        }
        let commits = host_commit_list(ctx, &host_bare, &base, &head).await;
        let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
        let (display_files, all_files) =
            match host_commit_changes(ctx, &host_bare, &base, &head, &token_env).await {
                Ok(v) => v,
                Err(err) => {
                    tracing::warn!(id = %id, %err, "staged diff");
                    (Vec::new(), Vec::new())
                }
            };
        let (target_tip_sha, mut head_contains_target_tip) = parse_target_tip_markers(&out);
        if head_contains_target_tip == Some(false) && is_commit(&target_tip_sha) {
            let ws_git_dir = if dir == "." { "" } else { dir };
            if let Ok((_, _, 0)) = self
                .git_cmd(
                    ctx,
                    &c.run.id.to_string(),
                    ws_git_dir,
                    None,
                    1024,
                    &["merge-base", "--is-ancestor", &target_tip_sha, &head],
                )
                .await
            {
                head_contains_target_tip = Some(true);
            }
        }
        let tree = HostBaseTree {
            bare_dir: host_bare,
            base: base.clone(),
            target_tip_sha,
            head_contains_target_tip,
        };
        let gate_report = self
            .evaluate_push_gates(
                ctx,
                c,
                req,
                dir,
                &base_branch,
                &base,
                &head,
                token,
                &all_files,
                out.contains(WORKFLOWS_MARKER),
                &tree,
            )
            .await;
        self.set_staged_host(
            ctx,
            req,
            &base_branch,
            &base,
            &head,
            Some(&staging),
            &commits,
            &display_files,
            gate_report,
            Some(serde_json::to_value(&staged_lfs).unwrap_or_else(|_| serde_json::json!([]))),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn set_staged_host(
        &self,
        ctx: &Ctx,
        req: &PushRequest,
        base_branch: &str,
        base: &str,
        head: &str,
        staging: Option<&str>,
        commits: &[Commit],
        files: &[CodeChange],
        gate_report: Option<Value>,
        lfs_objects: Option<Value>,
    ) -> Result<PushRequest, String> {
        let p = SetPushRequestStagedParams {
            id: req.id,
            base_branch: Some(base_branch),
            base_sha: Some(base),
            head_sha: Some(head),
            staging_ref: staging,
            commits: serde_json::to_value(commits).unwrap_or(Value::Null),
            files: serde_json::to_value(files).unwrap_or(Value::Null),
            gate_report,
            lfs_objects,
        };
        match cancellable(ctx, async {
            set_push_request_staged(&self.pool, &p).await.map_err(db)
        })
        .await
        {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(sqlx::Error::RowNotFound.to_string()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Promotes a non-draft push request whose branch tip is already on GitHub
    /// as an open draft PR (mirrors `push_staging::Runner::stage_existing_draft_promotion`).
    async fn stage_existing_draft_promotion_host(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        token: &str,
    ) -> Result<Option<PushRequest>, String> {
        if req.draft {
            return Ok(None);
        }
        let Some((owner, name)) = parse_repo(&req.repo_url) else {
            return Ok(None);
        };
        let Some(gh) = &self.push_github else {
            return Ok(None);
        };
        let run_id = c.run.id.to_string();
        let branch_ref = format!("refs/heads/{}", req.branch);
        let head = self
            .git_line(
                ctx,
                &run_id,
                dir,
                &["rev-parse", "--verify", "-q", &branch_ref],
            )
            .await;
        if !is_commit(&head) {
            return Ok(None);
        }
        let pr = match gh
            .open_pull_request(ctx, token, &owner, &name, &req.branch)
            .await
        {
            Ok(Some(pr)) if pr.draft && pr.head_sha == head => pr,
            _ => return Ok(None),
        };
        let mut base_branch = pr.base_ref.trim().to_string();
        if base_branch.is_empty() {
            let sym = self
                .git_line(
                    ctx,
                    &run_id,
                    dir,
                    &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"],
                )
                .await;
            if !sym.is_empty() {
                base_branch = sym
                    .strip_prefix("refs/remotes/origin/")
                    .unwrap_or(&sym)
                    .to_string();
            }
        }
        if base_branch.is_empty() || base_branch == req.branch {
            return Ok(None);
        }
        let origin_base = format!("origin/{base_branch}");
        let mut base = self
            .git_line(ctx, &run_id, dir, &["merge-base", &origin_base, &head])
            .await;
        if !is_commit(&base) && is_commit(&pr.base_sha) {
            base = pr.base_sha.clone();
        }
        if !is_commit(&base) {
            return Ok(None);
        }
        let commits = self.commit_list(ctx, &run_id, dir, &base, &head).await;
        let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
        let (display, all) = match self
            .commit_changes(ctx, &run_id, dir, &base, &head, &token_env)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(id = %req.id, %err, "draft promotion diff");
                (Vec::new(), Vec::new())
            }
        };
        let tree = WorkspaceBaseTreeHost {
            runner: self,
            run_id,
            git_dir: dir.to_string(),
            base: base.clone(),
        };
        let gate_report = self
            .evaluate_push_gates(
                ctx,
                c,
                req,
                dir,
                &base_branch,
                &base,
                &head,
                token,
                &all,
                false,
                &tree,
            )
            .await;
        self.set_staged_host(
            ctx,
            req,
            &base_branch,
            &base,
            &head,
            None,
            &commits,
            &display,
            gate_report,
            None,
        )
        .await
        .map(Some)
    }

    /// Saves one checkout of a coding chat to `branch` from the host: builds the checkpoint commit
    /// and bundle inside the guest with no credentials, copies the bundle to a private host temp
    /// dir, and pushes from the host (injecting `token` only for `github.com` URLs).
    #[allow(clippy::too_many_arguments)]
    pub async fn push_checkpoint_on_host<'a>(
        &'a self,
        ctx: &'a Ctx,
        run_id: Uuid,
        dir: &'a str,
        branch: &'a str,
        repo_url: &'a str,
        token: &'a str,
        skip_if_contained: Option<
            &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
        >,
    ) -> Result<String, AppError> {
        let run_id_str = run_id.to_string();
        let commit_script = format!(
            "if [ ! -d {} ]; then echo vesper-checkpoint-absent; exit 0; fi\n(cd {}\n{})\n",
            shell_quote(&path_or_dot(dir, ".git")),
            shell_quote(&path_or_dot(dir, "")),
            chat_checkpoint_commit_script()
        );
        let commit_out = self
            .run_script(
                ctx,
                run_id,
                "vesper-checkpoint",
                &commit_script,
                &HashMap::new(),
            )
            .await?;
        if commit_out.contains("vesper-checkpoint-absent") {
            return Ok(commit_out);
        }
        if commit_out.contains(CHECKPOINT_LOGIN_IN_HISTORY) {
            return Err(checkpoint_login_in_history_error());
        }

        let guest_bundle = format!("{PUSH_ROOT}/checkpoint-{run_id_str}.bundle");
        let res = self
            .push_checkpoint_on_host_inner(
                ctx,
                run_id,
                &run_id_str,
                dir,
                branch,
                repo_url,
                token,
                &commit_out,
                &guest_bundle,
                skip_if_contained,
            )
            .await;
        let cleanup = format!(
            "rm -f {} {}",
            shell_quote(&guest_bundle),
            shell_quote(&format!("{guest_bundle}.lock"))
        );
        let _ = self
            .run_script(
                &ctx.without_cancel(),
                run_id,
                "vesper-checkpoint-cleanup",
                &cleanup,
                &HashMap::new(),
            )
            .await;
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn push_checkpoint_on_host_inner<'a>(
        &'a self,
        ctx: &'a Ctx,
        run_id: Uuid,
        run_id_str: &str,
        dir: &str,
        branch: &str,
        repo_url: &str,
        token: &str,
        commit_out: &str,
        guest_bundle: &str,
        skip_if_contained: Option<
            &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
        >,
    ) -> Result<String, AppError> {
        let out = self
            .run_script(
                ctx,
                run_id,
                "vesper-checkpoint-bundle",
                &bundle_script(&path_or_dot(dir, ""), CHAT_CHECKPOINT_REF, guest_bundle),
                &HashMap::new(),
            )
            .await?;
        if !out.contains(BUNDLE_MARKER) {
            return Ok(commit_out.to_string());
        }
        let meta = parse_checkpoint_meta(commit_out);
        if let Some(skip) = skip_if_contained
            && skip(meta).await
        {
            return Ok(commit_out.to_string());
        }

        let eff_bundle_bytes = crate::store::chat::resolve_effective_run_resources(
            &self.pool,
            run_id,
            vesper_core::space_resources::server_default_desktop_overlay_gb(),
        )
        .await
        .max_host_bundle_bytes;
        let host_tmp = HostTempDir::new("vesper-ckpt-").map_err(AppError::internal)?;
        let host_bundle = host_tmp.path().join("push.bundle");
        if let Err(e) = copy_guest_file_to_host(
            &ctx.cancel,
            self.backend.as_ref(),
            run_id_str,
            guest_bundle,
            &host_bundle,
            eff_bundle_bytes,
        )
        .await
        {
            if e.kind() != io::ErrorKind::FileTooLarge {
                return Err(AppError::internal(format!("read checkpoint bundle: {e}")));
            }
            // Retrying can't help until the work changes: say what is big so
            // the person can decide (see CHECKPOINT_TOO_LARGE).
            let largest = self
                .run_script(
                    ctx,
                    run_id,
                    "vesper-checkpoint-largest",
                    &largest_unsaved_files_script(&path_or_dot(dir, "")),
                    &HashMap::new(),
                )
                .await
                .unwrap_or_default();
            return Err(AppError::internal(checkpoint_too_large_reason(
                eff_bundle_bytes,
                &largest,
            )));
        }

        let (push_url, push_tok) = match https_url(repo_url) {
            Some(u) => (u, token),
            None => (repo_url.to_string(), ""),
        };
        let host_bare = host_tmp.path().join("ckpt.git");
        let bare_name = host_bare
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("ckpt.git");
        let script =
            push_checkpoint_bundle_script("push.bundle", bare_name, &push_url, branch, true);
        let (push_out, err) = run_host_push_script(ctx, &script, &host_bundle, push_tok).await;
        if let Some(err) = err {
            return Err(AppError::internal(err));
        }
        if push_out.contains(CHECKPOINT_REMOTE_HAS) {
            return Ok(commit_out.to_string());
        }
        Ok(format!("{commit_out}\n{CHECKPOINT_PUSHED}"))
    }
}

#[cfg(test)]
#[path = "microvm_git_tests.rs"]
mod tests;
