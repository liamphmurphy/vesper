//! Live bidirectional worktree sync between a local checkout (macOS, Linux,
//! Windows) and a chat run's microVM workspace over the Step Into Run `/sync/*`
//! HTTP endpoints.
//!
//! Designed to be general-purpose (IDEs, Godot/Bevy/LÖVE, mobile simulators,
//! audio/GPU tools) while keeping heavy caches and large binary assets out of
//! microVM clones via default ignores, `.vesperignore`, and `max_file_bytes`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::header::{AUTHORIZATION, COOKIE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Default per-file size cap (16 MiB), matching `vesper-guest-proto`'s
/// `MAX_FRAME_SIZE`.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 16 << 20;

/// Maximum aggregate raw bytes sent in a single `POST /sync/write` batch.
pub const MAX_WRITE_BATCH_BYTES: usize = 8 << 20;

/// Name of the local state file stored in the synced directory (always ignored
/// by the sync engine).
pub const SYNC_STATE_FILENAME: &str = ".vesper-sync-state.json";

/// Name of the optional per-repo ignore file read from the local worktree root.
pub const VESPERIGNORE_FILENAME: &str = ".vesperignore";

/// Always-ignored paths that must never cross the sync boundary.
pub const RESERVED_IGNORES: &[&str] = &[
    ".git",
    ".vesper-run",
    ".lazyagents",
    SYNC_STATE_FILENAME,
    ".DS_Store",
    "Thumbs.db",
];

/// Default heavy build/editor cache ignores (can be disabled via
/// `use_default_ignores = false`).
pub const DEFAULT_CACHE_IGNORES: &[&str] = &[
    "target",
    "node_modules",
    ".godot/imported",
    ".godot/shader_cache",
    "Library",
    "Temp",
    "Obj",
    "DerivedData",
    ".build",
    "__pycache__",
];

/// One file or directory entry returned by `GET /sync/manifest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeEntry {
    pub rel: String,
    pub is_dir: bool,
    pub size: i64,
    pub mode: u32,
    pub mod_time_unix_ns: i64,
}

/// Response body for `GET /sync/manifest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeManifest {
    pub work_dir: String,
    pub entries: Vec<WorktreeEntry>,
}

/// One file payload in `POST /sync/write`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeFileWritePayload {
    pub rel: String,
    pub data_b64: String,
    #[serde(default)]
    pub mode: u32,
}

/// Request body for `POST /sync/write`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFilesRequest {
    pub files: Vec<WorktreeFileWritePayload>,
}

/// Request body for `POST /sync/delete`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletePathsRequest {
    pub paths: Vec<String>,
}

/// Sync direction for a worktree sync session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncDirection {
    #[default]
    Both,
    Pull,
    Push,
}

/// Conflict resolution policy when both local and remote changed since the
/// last synced baseline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictPolicy {
    /// Keep the local file intact and write the remote version beside it as
    /// `<stem>.remote-conflict.<ext>` so neither edit is lost.
    #[default]
    KeepBoth,
    /// Overwrite the remote microVM file with the local version.
    Local,
    /// Overwrite the local file with the remote microVM version.
    Remote,
}

/// Configuration for a single or continuous worktree sync run.
#[derive(Debug, Clone)]
pub struct SyncConfig {
    pub direction: SyncDirection,
    pub conflict: ConflictPolicy,
    pub max_file_bytes: u64,
    pub use_default_ignores: bool,
    pub extra_ignores: Vec<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            direction: SyncDirection::Both,
            conflict: ConflictPolicy::KeepBoth,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            use_default_ignores: true,
            extra_ignores: Vec::new(),
        }
    }
}

/// Summary of one sync pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub pulled: usize,
    pub pushed: usize,
    pub deleted_local: usize,
    pub deleted_remote: usize,
    pub conflicts: usize,
    pub skipped_large: usize,
}

impl SyncStats {
    pub fn has_changes(&self) -> bool {
        self.pulled > 0
            || self.pushed > 0
            || self.deleted_local > 0
            || self.deleted_remote > 0
            || self.conflicts > 0
    }
}

/// Errors produced by worktree sync planning, validation, or HTTP transport.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("invalid relative path: {0}")]
    InvalidPath(String),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("server returned {status}: {body}")]
    Server { status: u16, body: String },
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("base64 decode error: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("{0}")]
    Other(String),
}

/// Validates and normalizes a workspace-relative path to POSIX `/` separators.
/// Rejects absolute paths, `..` traversal, Windows drive prefixes, NUL bytes,
/// empty paths, and reserved metadata paths (`.git`, `.vesper-run`, etc.).
pub fn normalize_rel_path(raw: &str) -> Result<String, SyncError> {
    if raw.contains('\0') {
        return Err(SyncError::InvalidPath(raw.to_string()));
    }
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Err(SyncError::InvalidPath(raw.to_string()));
    }
    // Reject Windows drive-letter prefixes like `C:/foo` or `C:foo`.
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(SyncError::InvalidPath(raw.to_string()));
    }

    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(SyncError::InvalidPath(raw.to_string()));
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err(SyncError::InvalidPath(raw.to_string()));
    }
    if parts
        .iter()
        .any(|p| matches!(*p, ".git" | ".vesper-run" | ".lazyagents"))
    {
        return Err(SyncError::InvalidPath(raw.to_string()));
    }
    Ok(parts.join("/"))
}

/// Simple OS-agnostic ignore matcher supporting directory prefixes, exact
/// segment names, and `*` / `?` / `**` globs.
#[derive(Debug, Clone, Default)]
pub struct IgnoreRules {
    patterns: Vec<String>,
}

impl IgnoreRules {
    pub fn build(use_default_ignores: bool, vesperignore_text: Option<&str>, extra: &[String]) -> Self {
        let mut patterns = Vec::new();
        for p in RESERVED_IGNORES {
            patterns.push((*p).to_string());
        }
        if use_default_ignores {
            for p in DEFAULT_CACHE_IGNORES {
                patterns.push((*p).to_string());
            }
        }
        if let Some(text) = vesperignore_text {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                patterns.push(line.replace('\\', "/"));
            }
        }
        for p in extra {
            let p = p.trim();
            if !p.is_empty() {
                patterns.push(p.replace('\\', "/"));
            }
        }
        Self { patterns }
    }

    /// Loads `.vesperignore` from `local_dir` if present and merges it with
    /// reserved, default cache, and CLI ignore rules.
    pub fn from_dir(local_dir: &Path, cfg: &SyncConfig) -> Self {
        let ignore_path = local_dir.join(VESPERIGNORE_FILENAME);
        let text = fs::read_to_string(ignore_path).ok();
        Self::build(cfg.use_default_ignores, text.as_deref(), &cfg.extra_ignores)
    }

    /// Returns `true` if `rel` (normalized POSIX relative path) should be
    /// ignored by worktree sync.
    pub fn is_ignored(&self, rel: &str) -> bool {
        let rel = rel.trim_start_matches("./").trim_end_matches('/');
        if rel.is_empty() {
            return true;
        }
        // Always ignore conflict sidecars generated by KeepBoth so they don't
        // ping-pong back to the remote.
        if rel.contains(".remote-conflict.") || rel.ends_with(".remote-conflict") {
            return true;
        }
        for pat in &self.patterns {
            if pattern_matches(pat, rel) {
                return true;
            }
        }
        false
    }
}

fn pattern_matches(raw_pat: &str, rel: &str) -> bool {
    let pat = raw_pat.trim_start_matches('/').trim_end_matches('/');
    if pat.is_empty() {
        return false;
    }
    if !pat.contains('/') {
        // Match against any single path segment (e.g. `target`, `*.tmp`, `.DS_Store`).
        return rel.split('/').any(|seg| glob_match(pat, seg));
    }
    // Path pattern: match exact path, any descendant under it, or full glob.
    if rel == pat || rel.starts_with(&format!("{pat}/")) {
        return true;
    }
    glob_match(pat, rel)
}

/// Lightweight glob matcher supporting `*` (non-`/`), `**` (any chars incl.
/// `/`), and `?` (single non-`/`).
fn glob_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_slice(&p, &t)
}

fn glob_match_slice(p: &[char], t: &[char]) -> bool {
    let mut pi = 0;
    let mut ti = 0;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0;
    let mut star_double = false;

    while ti < t.len() {
        if pi + 1 < p.len() && p[pi] == '*' && p[pi + 1] == '*' {
            // Collapse consecutive `*` and optional following `/`.
            while pi < p.len() && p[pi] == '*' {
                pi += 1;
            }
            if pi < p.len() && p[pi] == '/' {
                // `**/` can match zero or more directories.
                if glob_match_slice(&p[pi + 1..], &t[ti..]) {
                    return true;
                }
            }
            star_pi = Some(pi);
            star_ti = ti;
            star_double = true;
            continue;
        }
        if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi + 1);
            star_ti = ti;
            star_double = false;
            pi += 1;
            continue;
        }
        if pi < p.len() && ((p[pi] == '?' && t[ti] != '/') || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
            continue;
        }
        if let Some(sp) = star_pi {
            if !star_double && t[star_ti] == '/' {
                return false;
            }
            star_ti += 1;
            ti = star_ti;
            pi = sp;
            continue;
        }
        return false;
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Snapshot metadata for one local file discovered during a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFileMeta {
    pub rel: String,
    pub size: u64,
    pub mode: u32,
    pub mod_time_unix_ns: i64,
    pub sha256: String,
}

/// Persisted baseline entry for one file from the last completed sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineEntry {
    pub local_size: u64,
    pub local_mtime_ns: i64,
    pub local_sha256: String,
    pub remote_size: i64,
    pub remote_mtime_ns: i64,
}

/// Persisted state file `.vesper-sync-state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub files: BTreeMap<String, BaselineEntry>,
}

impl SyncState {
    pub fn load(local_dir: &Path) -> Self {
        let path = local_dir.join(SYNC_STATE_FILENAME);
        match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, local_dir: &Path) -> Result<(), SyncError> {
        let path = local_dir.join(SYNC_STATE_FILENAME);
        let tmp = local_dir.join(format!("{SYNC_STATE_FILENAME}.tmp"));
        let data = serde_json::to_vec_pretty(self)?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// Planned action for a single relative path in one sync tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    Pull(String),
    Push(String),
    DeleteLocal(String),
    DeleteRemote(String),
    Conflict(String),
}

/// Pure 3-way sync planner comparing `local`, `remote`, and `baseline`.
pub fn plan_sync(
    local: &BTreeMap<String, LocalFileMeta>,
    remote: &BTreeMap<String, WorktreeEntry>,
    baseline: &SyncState,
    direction: SyncDirection,
    conflict_policy: ConflictPolicy,
) -> Vec<SyncAction> {
    let mut all_paths = BTreeSet::new();
    all_paths.extend(local.keys().cloned());
    all_paths.extend(remote.keys().cloned());
    all_paths.extend(baseline.files.keys().cloned());

    let allow_pull = matches!(direction, SyncDirection::Both | SyncDirection::Pull);
    let allow_push = matches!(direction, SyncDirection::Both | SyncDirection::Push);

    let mut actions = Vec::new();
    for rel in all_paths {
        let loc = local.get(&rel);
        let rem = remote.get(&rel);
        let base = baseline.files.get(&rel);

        match (loc, rem, base) {
            (Some(l), Some(r), Some(b)) => {
                let local_changed = l.size != b.local_size || l.sha256 != b.local_sha256;
                let remote_changed =
                    r.size != b.remote_size || r.mod_time_unix_ns != b.remote_mtime_ns;
                match (local_changed, remote_changed) {
                    (false, false) => {}
                    (true, false) if allow_push => actions.push(SyncAction::Push(rel)),
                    (false, true) if allow_pull => actions.push(SyncAction::Pull(rel)),
                    (true, true) => match (conflict_policy, allow_pull, allow_push) {
                        (ConflictPolicy::Local, _, true) => actions.push(SyncAction::Push(rel)),
                        (ConflictPolicy::Remote, true, _) => actions.push(SyncAction::Pull(rel)),
                        (ConflictPolicy::KeepBoth, true, _) => {
                            actions.push(SyncAction::Conflict(rel));
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            // Brand new on both sides with no prior baseline.
            (Some(_), Some(_), None) => match (conflict_policy, allow_pull, allow_push) {
                (ConflictPolicy::Local, _, true) => actions.push(SyncAction::Push(rel)),
                (ConflictPolicy::Remote, true, _) => actions.push(SyncAction::Pull(rel)),
                (ConflictPolicy::KeepBoth, true, _) => actions.push(SyncAction::Conflict(rel)),
                _ => {}
            },
            // Only on local.
            (Some(l), None, Some(b)) => {
                let local_changed = l.size != b.local_size || l.sha256 != b.local_sha256;
                if local_changed {
                    if allow_push {
                        actions.push(SyncAction::Push(rel));
                    }
                } else if allow_pull {
                    actions.push(SyncAction::DeleteLocal(rel));
                }
            }
            (Some(_), None, None) => {
                if allow_push {
                    actions.push(SyncAction::Push(rel));
                }
            }
            // Only on remote.
            (None, Some(r), Some(b)) => {
                let remote_changed =
                    r.size != b.remote_size || r.mod_time_unix_ns != b.remote_mtime_ns;
                if remote_changed {
                    if allow_pull {
                        actions.push(SyncAction::Pull(rel));
                    }
                } else if allow_push {
                    actions.push(SyncAction::DeleteRemote(rel));
                }
            }
            (None, Some(_), None) => {
                if allow_pull {
                    actions.push(SyncAction::Pull(rel));
                }
            }
            // Deleted on both sides: will simply be dropped from baseline.
            (None, None, Some(_)) | (None, None, None) => {}
        }
    }
    actions
}

/// Scans `local_dir` recursively, returning file metadata keyed by normalized
/// relative path plus the count of files skipped for exceeding `max_file_bytes`.
pub fn scan_local_dir(
    local_dir: &Path,
    ignores: &IgnoreRules,
    max_file_bytes: u64,
) -> Result<(BTreeMap<String, LocalFileMeta>, usize), SyncError> {
    let mut out = BTreeMap::new();
    let mut skipped_large = 0usize;
    if !local_dir.exists() {
        return Ok((out, 0));
    }
    scan_dir_rec(local_dir, local_dir, ignores, max_file_bytes, &mut out, &mut skipped_large)?;
    Ok((out, skipped_large))
}

fn scan_dir_rec(
    root: &Path,
    dir: &Path,
    ignores: &IgnoreRules,
    max_file_bytes: u64,
    out: &mut BTreeMap<String, LocalFileMeta>,
    skipped_large: &mut usize,
) -> Result<(), SyncError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let abs = entry.path();
        let Ok(rel_os) = abs.strip_prefix(root) else {
            continue;
        };
        let rel_str = path_to_posix(rel_os);
        if ignores.is_ignored(&rel_str) {
            continue;
        }
        if ft.is_dir() {
            scan_dir_rec(root, &abs, ignores, max_file_bytes, out, skipped_large)?;
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let Ok(rel) = normalize_rel_path(&rel_str) else {
            continue;
        };
        let md = entry.metadata()?;
        let size = md.len();
        if max_file_bytes > 0 && size > max_file_bytes {
            *skipped_large += 1;
            continue;
        }
        let bytes = fs::read(&abs)?;
        let sha256 = sha256_hex(&bytes);
        let mod_time_unix_ns = system_time_ns(md.modified().ok());
        let mode = file_mode_bits(&md);
        out.insert(
            rel.clone(),
            LocalFileMeta {
                rel,
                size,
                mode,
                mod_time_unix_ns,
                sha256,
            },
        );
    }
    Ok(())
}

fn path_to_posix(p: &Path) -> String {
    let mut parts = Vec::new();
    for c in p.components() {
        if let Component::Normal(os) = c {
            parts.push(os.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn system_time_ns(t: Option<SystemTime>) -> i64 {
    t.and_then(|st| st.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_nanos()).ok())
        .unwrap_or(0)
}

#[cfg(unix)]
fn file_mode_bits(md: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    md.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn file_mode_bits(_md: &fs::Metadata) -> u32 {
    0o644
}

#[cfg(unix)]
fn apply_mode_bits(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let bits = mode & 0o777;
    if bits != 0 {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(bits));
    }
}

#[cfg(not(unix))]
fn apply_mode_bits(_path: &Path, _mode: u32) {}

/// Builds the conflict sidecar path (`foo/bar.gd` -> `foo/bar.remote-conflict.gd`).
pub fn conflict_sidecar_rel(rel: &str) -> String {
    match rel.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/{}", conflict_sidecar_name(name)),
        None => conflict_sidecar_name(rel),
    }
}

fn conflict_sidecar_name(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}.remote-conflict.{ext}"),
        _ => format!("{name}.remote-conflict"),
    }
}

fn write_local_atomic(local_dir: &Path, rel: &str, data: &[u8], mode: u32) -> Result<PathBuf, SyncError> {
    let rel = normalize_rel_path(rel)?;
    let target = local_dir.join(&rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = target.with_extension("vesper-sync-tmp");
    fs::write(&tmp, data)?;
    apply_mode_bits(&tmp, mode);
    fs::rename(&tmp, &target)?;
    Ok(target)
}

/// HTTP client talking to a chat run's `/sync/*` endpoints (and optionally
/// discovering `terminal_url` via `/api/v1/chats/{id}/dev-session`).
#[derive(Clone)]
pub struct WorktreeSyncClient {
    http: reqwest::Client,
    base_url: String,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DevSessionResp {
    #[serde(default)]
    state: String,
    #[serde(default)]
    terminal_url: String,
    #[serde(default)]
    error: String,
}

impl WorktreeSyncClient {
    pub fn new(base_url: impl Into<String>, token: Option<String>) -> Result<Self, SyncError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?;
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Ok(Self {
            http,
            base_url,
            token: token.filter(|t| !t.trim().is_empty()),
        })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(tok) = &self.token {
            req.header(AUTHORIZATION, format!("Bearer {tok}"))
                .header(COOKIE, format!("vesper_session={tok}"))
        } else {
            req
        }
    }

    /// Queries `GET /api/v1/chats/{chat_id}/dev-session` to resolve the
    /// attached `terminal_url`. When `auto_attach` is `true` and the session is
    /// not attached yet, calls `POST /api/v1/chats/{chat_id}/dev-session/attach`
    /// and polls up to 15 seconds until attached.
    pub async fn discover_dev_session_url(
        api_url: &str,
        chat_id: &str,
        token: Option<&str>,
        auto_attach: bool,
    ) -> Result<String, SyncError> {
        let client = Self::new(api_url, token.map(ToOwned::to_owned))?;
        let get_url = format!("{}/api/v1/chats/{chat_id}/dev-session", client.base_url);
        let sess = client.get_json::<DevSessionResp>(&get_url).await?;
        if sess.state == "attached" && !sess.terminal_url.is_empty() {
            return Ok(sess.terminal_url);
        }
        if !auto_attach {
            return Err(SyncError::Other(format!(
                "chat dev-session is '{}' (pass --attach or attach Step Into Run first)",
                sess.state
            )));
        }
        let attach_url = format!(
            "{}/api/v1/chats/{chat_id}/dev-session/attach",
            client.base_url
        );
        let resp = client
            .apply_auth(client.http.post(&attach_url).json(&serde_json::json!({})))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let body = resp.text().await.unwrap_or_default();
            return Err(SyncError::Server { status, body });
        }
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let s = client.get_json::<DevSessionResp>(&get_url).await?;
            if s.state == "attached" && !s.terminal_url.is_empty() {
                return Ok(s.terminal_url);
            }
            if s.state == "error" {
                return Err(SyncError::Other(format!(
                    "dev-session attach failed: {}",
                    s.error
                )));
            }
        }
        Err(SyncError::Other(
            "timed out waiting for chat dev-session to attach".to_string(),
        ))
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, SyncError> {
        let resp = self.apply_auth(self.http.get(url)).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(SyncError::Server {
                status: status.as_u16(),
                body,
            });
        }
        Ok(resp.json::<T>().await?)
    }

    pub async fn fetch_manifest(&self) -> Result<WorktreeManifest, SyncError> {
        let url = format!("{}/sync/manifest", self.base_url);
        self.get_json(&url).await
    }

    pub async fn read_file(&self, rel: &str) -> Result<Vec<u8>, SyncError> {
        let rel = normalize_rel_path(rel)?;
        let encoded =
            percent_encoding::utf8_percent_encode(&rel, percent_encoding::NON_ALPHANUMERIC);
        let url = format!("{}/sync/file?path={encoded}", self.base_url);
        let resp = self.apply_auth(self.http.get(&url)).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(SyncError::Server {
                status: status.as_u16(),
                body,
            });
        }
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn write_files(&self, files: Vec<WorktreeFileWritePayload>) -> Result<(), SyncError> {
        if files.is_empty() {
            return Ok(());
        }
        let url = format!("{}/sync/write", self.base_url);
        let resp = self
            .apply_auth(self.http.post(&url).json(&WriteFilesRequest { files }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(SyncError::Server {
                status: status.as_u16(),
                body,
            });
        }
        Ok(())
    }

    pub async fn delete_paths(&self, paths: Vec<String>) -> Result<(), SyncError> {
        if paths.is_empty() {
            return Ok(());
        }
        let url = format!("{}/sync/delete", self.base_url);
        let resp = self
            .apply_auth(self.http.post(&url).json(&DeletePathsRequest { paths }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(SyncError::Server {
                status: status.as_u16(),
                body,
            });
        }
        Ok(())
    }

    /// Runs a single bidirectional sync pass between `local_dir` and the remote
    /// microVM worktree, updating `state` in place and persisting it to disk.
    pub async fn sync_once(
        &self,
        local_dir: &Path,
        state: &mut SyncState,
        cfg: &SyncConfig,
    ) -> Result<SyncStats, SyncError> {
        fs::create_dir_all(local_dir)?;
        let ignores = IgnoreRules::from_dir(local_dir, cfg);
        let (local_files, mut skipped_large) =
            scan_local_dir(local_dir, &ignores, cfg.max_file_bytes)?;
        let manifest = self.fetch_manifest().await?;

        let mut remote_files = BTreeMap::new();
        for entry in manifest.entries {
            if entry.is_dir {
                continue;
            }
            let Ok(rel) = normalize_rel_path(&entry.rel) else {
                continue;
            };
            if ignores.is_ignored(&rel) {
                continue;
            }
            if cfg.max_file_bytes > 0
                && u64::try_from(entry.size).unwrap_or(0) > cfg.max_file_bytes
            {
                skipped_large += 1;
                continue;
            }
            remote_files.insert(rel.clone(), WorktreeEntry { rel, ..entry });
        }

        let actions = plan_sync(
            &local_files,
            &remote_files,
            state,
            cfg.direction,
            cfg.conflict,
        );

        let mut stats = SyncStats {
            skipped_large,
            ..SyncStats::default()
        };
        let mut push_batch = Vec::new();
        let mut push_batch_bytes = 0usize;
        let mut delete_remote_paths = Vec::new();

        for action in actions {
            match action {
                SyncAction::Pull(rel) => {
                    let bytes = self.read_file(&rel).await?;
                    let mode = remote_files.get(&rel).map_or(0o644, |e| e.mode);
                    write_local_atomic(local_dir, &rel, &bytes, mode)?;
                    stats.pulled += 1;
                }
                SyncAction::Push(rel) => {
                    let abs = local_dir.join(&rel);
                    let bytes = fs::read(&abs)?;
                    let mode = local_files.get(&rel).map_or(0o644, |m| m.mode);
                    if !push_batch.is_empty() && push_batch_bytes + bytes.len() > MAX_WRITE_BATCH_BYTES
                    {
                        self.write_files(std::mem::take(&mut push_batch)).await?;
                        push_batch_bytes = 0;
                    }
                    push_batch_bytes += bytes.len();
                    push_batch.push(WorktreeFileWritePayload {
                        rel,
                        data_b64: BASE64.encode(&bytes),
                        mode,
                    });
                    stats.pushed += 1;
                }
                SyncAction::DeleteLocal(rel) => {
                    let abs = local_dir.join(&rel);
                    if abs.exists() {
                        let _ = fs::remove_file(&abs);
                    }
                    stats.deleted_local += 1;
                }
                SyncAction::DeleteRemote(rel) => {
                    delete_remote_paths.push(rel);
                    stats.deleted_remote += 1;
                }
                SyncAction::Conflict(rel) => {
                    // Check if bytes are actually identical (e.g. initial sync on
                    // two matching checkouts); if identical, no conflict file!
                    let remote_bytes = self.read_file(&rel).await?;
                    let local_sha = local_files
                        .get(&rel)
                        .map(|m| m.sha256.as_str())
                        .unwrap_or("");
                    if sha256_hex(&remote_bytes) != local_sha {
                        let sidecar = conflict_sidecar_rel(&rel);
                        let mode = remote_files.get(&rel).map_or(0o644, |e| e.mode);
                        write_local_atomic(local_dir, &sidecar, &remote_bytes, mode)?;
                        stats.conflicts += 1;
                    }
                }
            }
        }

        if !push_batch.is_empty() {
            self.write_files(push_batch).await?;
        }
        if !delete_remote_paths.is_empty() {
            self.delete_paths(delete_remote_paths).await?;
        }

        // Refresh baseline from post-sync state so the next tick sees clean
        // mtimes/hashes on both sides.
        let (post_local, _) = scan_local_dir(local_dir, &ignores, cfg.max_file_bytes)?;
        let post_manifest = if stats.pushed > 0 || stats.deleted_remote > 0 {
            self.fetch_manifest().await?
        } else {
            manifest
        };
        let mut post_remote = BTreeMap::new();
        for entry in post_manifest.entries {
            if entry.is_dir {
                continue;
            }
            if let Ok(rel) = normalize_rel_path(&entry.rel)
                && !ignores.is_ignored(&rel)
            {
                post_remote.insert(rel, entry);
            }
        }

        let mut next_files = BTreeMap::new();
        for (rel, l) in &post_local {
            if let Some(r) = post_remote.get(rel) {
                next_files.insert(
                    rel.clone(),
                    BaselineEntry {
                        local_size: l.size,
                        local_mtime_ns: l.mod_time_unix_ns,
                        local_sha256: l.sha256.clone(),
                        remote_size: r.size,
                        remote_mtime_ns: r.mod_time_unix_ns,
                    },
                );
            }
        }
        state.files = next_files;
        state.save(local_dir)?;

        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_rel_path_accepts_posix_and_windows_separators() {
        assert_eq!(normalize_rel_path("src/main.rs").unwrap(), "src/main.rs");
        assert_eq!(normalize_rel_path("src\\player\\move.gd").unwrap(), "src/player/move.gd");
        assert_eq!(normalize_rel_path("./scenes/level1.tscn").unwrap(), "scenes/level1.tscn");
    }

    #[test]
    fn normalize_rel_path_rejects_traversal_and_reserved() {
        for bad in [
            "",
            ".",
            "/",
            "/etc/passwd",
            "../secret",
            "src/../../etc/passwd",
            "C:/Windows/System32",
            "C:foo.txt",
            ".git/HEAD",
            "sub/.git/config",
            ".vesper-run/token",
            "foo\0bar",
        ] {
            assert!(
                normalize_rel_path(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn ignore_rules_cover_defaults_vesperignore_and_conflicts() {
        let rules = IgnoreRules::build(
            true,
            Some("# comment\nassets/raw/**\n*.wav\n"),
            &["exports".to_string()],
        );
        assert!(rules.is_ignored(".git/config"));
        assert!(rules.is_ignored("target/debug/game"));
        assert!(rules.is_ignored(".godot/imported/hero.ctex"));
        assert!(rules.is_ignored("assets/raw/textures/4k.png"));
        assert!(rules.is_ignored("audio/boom.wav"));
        assert!(rules.is_ignored("exports/win64/game.exe"));
        assert!(rules.is_ignored("src/player.remote-conflict.gd"));
        assert!(!rules.is_ignored("src/player.gd"));
        assert!(!rules.is_ignored("scenes/main.tscn"));
    }

    #[test]
    fn plan_sync_handles_bidirectional_add_modify_delete_and_conflicts() {
        let mk_local = |rel: &str, sha: &str| LocalFileMeta {
            rel: rel.into(),
            size: 10,
            mode: 0o644,
            mod_time_unix_ns: 100,
            sha256: sha.into(),
        };
        let mk_remote = |rel: &str, mtime: i64| WorktreeEntry {
            rel: rel.into(),
            is_dir: false,
            size: 10,
            mode: 0o644,
            mod_time_unix_ns: mtime,
        };

        let mut local = BTreeMap::new();
        local.insert("only_local.rs".into(), mk_local("only_local.rs", "a"));
        local.insert("local_edit.rs".into(), mk_local("local_edit.rs", "new"));
        local.insert("remote_edit.rs".into(), mk_local("remote_edit.rs", "base"));
        local.insert("conflict.rs".into(), mk_local("conflict.rs", "loc_new"));
        local.insert("deleted_remote.rs".into(), mk_local("deleted_remote.rs", "base"));

        let mut remote = BTreeMap::new();
        remote.insert("only_remote.rs".into(), mk_remote("only_remote.rs", 200));
        remote.insert("local_edit.rs".into(), mk_remote("local_edit.rs", 100));
        remote.insert("remote_edit.rs".into(), mk_remote("remote_edit.rs", 200));
        remote.insert("conflict.rs".into(), mk_remote("conflict.rs", 200));
        remote.insert("deleted_local.rs".into(), mk_remote("deleted_local.rs", 100));

        let mut baseline = SyncState::default();
        for name in [
            "local_edit.rs",
            "remote_edit.rs",
            "conflict.rs",
            "deleted_remote.rs",
            "deleted_local.rs",
        ] {
            baseline.files.insert(
                name.into(),
                BaselineEntry {
                    local_size: 10,
                    local_mtime_ns: 100,
                    local_sha256: "base".into(),
                    remote_size: 10,
                    remote_mtime_ns: 100,
                },
            );
        }

        let actions = plan_sync(
            &local,
            &remote,
            &baseline,
            SyncDirection::Both,
            ConflictPolicy::KeepBoth,
        );
        assert!(actions.contains(&SyncAction::Push("only_local.rs".into())));
        assert!(actions.contains(&SyncAction::Pull("only_remote.rs".into())));
        assert!(actions.contains(&SyncAction::Push("local_edit.rs".into())));
        assert!(actions.contains(&SyncAction::Pull("remote_edit.rs".into())));
        assert!(actions.contains(&SyncAction::Conflict("conflict.rs".into())));
        assert!(actions.contains(&SyncAction::DeleteLocal("deleted_remote.rs".into())));
        assert!(actions.contains(&SyncAction::DeleteRemote("deleted_local.rs".into())));

        // Conflict policy: Local wins pushes instead of Conflict.
        let local_wins = plan_sync(
            &local,
            &remote,
            &baseline,
            SyncDirection::Both,
            ConflictPolicy::Local,
        );
        assert!(local_wins.contains(&SyncAction::Push("conflict.rs".into())));

        // Pull-only direction never pushes or deletes remote.
        let pull_only = plan_sync(
            &local,
            &remote,
            &baseline,
            SyncDirection::Pull,
            ConflictPolicy::Remote,
        );
        assert!(pull_only.iter().all(|a| matches!(
            a,
            SyncAction::Pull(_) | SyncAction::DeleteLocal(_)
        )));
    }

    #[test]
    fn conflict_sidecar_preserves_extension() {
        assert_eq!(
            conflict_sidecar_rel("scripts/player.gd"),
            "scripts/player.remote-conflict.gd"
        );
        assert_eq!(conflict_sidecar_rel("Makefile"), "Makefile.remote-conflict");
    }
}
