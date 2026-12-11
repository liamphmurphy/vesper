//! OS-agnostic 3-way bidirectional worktree sync engine and HTTP client.
//!
//! Mirrors a Step Into Run microVM worktree (served over `/sync/*` on the
//! chat dev session port) to a local directory on macOS, Linux, or Windows.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// Default maximum single-file size synced in either direction (16 MiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 16 << 20;
/// Hidden local state file storing the 3-way sync baseline.
pub const SYNC_STATE_FILE: &str = ".vesper-sync-state.json";
/// Optional per-repo ignore file (gitignore-style patterns).
pub const VESPER_IGNORE_FILE: &str = ".vesperignore";

const RESERVED_DIRS: &[&str] = &[".git", ".vesper-run", ".lazyagents"];

const DEFAULT_IGNORE_PATTERNS: &[&str] = &[
    ".git/",
    ".vesper-run/",
    ".lazyagents/",
    ".vesper-sync-state.json",
    "target/",
    "node_modules/",
    ".godot/imported/",
    ".godot/shader_cache/",
    "Library/",
    ".DS_Store",
];

/// Conflict resolution policy when both local and remote changed since baseline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictPolicy {
    /// Save the local version as `<stem>.sync-conflict-<ts><ext>` and pull remote.
    #[default]
    KeepBoth,
    /// Push the local version and overwrite remote.
    Local,
    /// Pull the remote version and overwrite local.
    Remote,
}

impl std::str::FromStr for ConflictPolicy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "keep-both" | "keep_both" | "both" => Ok(Self::KeepBoth),
            "local" => Ok(Self::Local),
            "remote" => Ok(Self::Remote),
            other => Err(format!(
                "invalid conflict policy '{other}' (expected keep-both, local, or remote)"
            )),
        }
    }
}

/// Normalizes a relative path across Windows/POSIX and rejects unsafe paths.
pub fn normalize_rel_path(raw: &str) -> Result<String, &'static str> {
    if raw.is_empty() {
        return Err("empty path");
    }
    if raw.bytes().any(|b| b == 0) {
        return Err("path contains NUL byte");
    }
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./");
    if trimmed.is_empty() {
        return Err("empty path");
    }
    if trimmed.starts_with('/') {
        return Err("absolute path not allowed");
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("Windows drive prefix not allowed");
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("invalid or traversal path segment");
        }
        parts.push(seg);
    }
    if let Some(first) = parts.first()
        && RESERVED_DIRS.contains(first)
    {
        return Err("reserved metadata directory");
    }
    Ok(parts.join("/"))
}

/// Matcher combining default cache ignores with optional `.vesperignore` rules.
#[derive(Debug, Clone)]
pub struct IgnoreMatcher {
    rules: Vec<IgnoreRule>,
}

#[derive(Debug, Clone)]
struct IgnoreRule {
    pattern: String,
    dir_only: bool,
    anchored: bool,
    negated: bool,
}

impl IgnoreMatcher {
    /// Builds a matcher with default cache ignores plus optional `.vesperignore` text.
    pub fn from_vesperignore(extra: Option<&str>) -> Self {
        let mut rules = Vec::new();
        for pat in DEFAULT_IGNORE_PATTERNS {
            if let Some(r) = parse_ignore_line(pat) {
                rules.push(r);
            }
        }
        if let Some(text) = extra {
            for line in text.lines() {
                if let Some(r) = parse_ignore_line(line) {
                    rules.push(r);
                }
            }
        }
        Self { rules }
    }

    /// Loads `.vesperignore` from `root` if present, combined with defaults.
    pub fn load(root: &Path) -> Self {
        let text = fs::read_to_string(root.join(VESPER_IGNORE_FILE)).ok();
        Self::from_vesperignore(text.as_deref())
    }

    /// Returns true when `rel_path` (forward-slash relative) should be ignored.
    pub fn is_ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        let rel = rel_path.trim_start_matches('/');
        if rel == SYNC_STATE_FILE {
            return true;
        }
        if let Some(first) = rel.split('/').next()
            && RESERVED_DIRS.contains(&first)
        {
            return true;
        }
        let mut ignored = false;
        for rule in &self.rules {
            if rule_matches(rule, rel, is_dir) {
                ignored = !rule.negated;
            }
        }
        ignored
    }
}

fn parse_ignore_line(raw: &str) -> Option<IgnoreRule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (negated, rest) = if let Some(r) = trimmed.strip_prefix('!') {
        (true, r)
    } else {
        (false, trimmed)
    };
    let dir_only = rest.ends_with('/');
    let rest = rest.trim_end_matches('/');
    let (anchored, pat) = if let Some(r) = rest.strip_prefix('/') {
        (true, r)
    } else {
        (rest.contains('/'), rest)
    };
    if pat.is_empty() {
        return None;
    }
    Some(IgnoreRule {
        pattern: pat.to_string(),
        dir_only,
        anchored,
        negated,
    })
}

fn rule_matches(rule: &IgnoreRule, rel: &str, is_dir: bool) -> bool {
    // If a rule targets a directory (e.g. `target/` or `.godot/imported/`),
    // match both the directory itself and any file nested underneath it.
    if rule.dir_only {
        if is_dir && match_path(rule, rel) {
            return true;
        }
        let mut prefix = String::new();
        let segs: Vec<&str> = rel.split('/').collect();
        for (i, seg) in segs.iter().enumerate() {
            if i + 1 == segs.len() && !is_dir {
                break;
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(seg);
            if match_path(rule, &prefix) {
                return true;
            }
        }
        return false;
    }
    match_path(rule, rel)
}

fn match_path(rule: &IgnoreRule, rel: &str) -> bool {
    if rule.anchored {
        glob_match(&rule.pattern, rel)
    } else {
        let base = rel.rsplit('/').next().unwrap_or(rel);
        glob_match(&rule.pattern, base) || glob_match(&rule.pattern, rel)
    }
}

/// Simple `*`, `?`, `**` glob matcher over forward-slash paths.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_slice(&p, &t)
}

fn glob_match_slice(p: &[char], t: &[char]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p.len() >= 2 && p[0] == '*' && p[1] == '*' {
        let mut next_p = &p[2..];
        if next_p.first() == Some(&'/') {
            next_p = &next_p[1..];
        }
        if glob_match_slice(next_p, t) {
            return true;
        }
        if !t.is_empty() {
            return glob_match_slice(p, &t[1..]);
        }
        return false;
    }
    if p[0] == '*' {
        if glob_match_slice(&p[1..], t) {
            return true;
        }
        if !t.is_empty() && t[0] != '/' {
            return glob_match_slice(p, &t[1..]);
        }
        return false;
    }
    if p[0] == '?' {
        return !t.is_empty() && t[0] != '/' && glob_match_slice(&p[1..], &t[1..]);
    }
    !t.is_empty() && p[0] == t[0] && glob_match_slice(&p[1..], &t[1..])
}

/// Metadata for a single file on either side of the sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMeta {
    pub path: String,
    pub size: u64,
    pub mode: u32,
    pub mod_time_unix_ns: i64,
}

/// Persisted 3-way baseline entry for one synced relative path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineEntry {
    pub sha256: String,
    pub size: u64,
    pub local_mtime_ns: i64,
    pub remote_mtime_ns: i64,
}

/// Persisted baseline state written to `.vesper-sync-state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub version: u32,
    pub entries: BTreeMap<String, BaselineEntry>,
}

impl SyncState {
    pub fn load(root: &Path) -> Self {
        let path = root.join(SYNC_STATE_FILE);
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Self {
                version: 1,
                entries: BTreeMap::new(),
            })
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        let path = root.join(SYNC_STATE_FILE);
        let tmp = root.join(format!("{SYNC_STATE_FILE}.tmp"));
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| io::Error::other(format!("serialize sync state: {e}")))?;
        fs::write(&tmp, json)?;
        fs::rename(&tmp, &path)
    }
}

/// One action planned by the 3-way reconciler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    Upload {
        path: String,
    },
    Download {
        path: String,
    },
    DeleteRemote {
        path: String,
    },
    DeleteLocal {
        path: String,
    },
    Conflict {
        path: String,
        policy: ConflictPolicy,
    },
}

/// Pure 3-way planner comparing local files, remote files, and the last baseline.
///
/// A side is considered changed relative to `baseline` when its size or mtime
/// differs from the recorded baseline values.
pub fn plan_sync(
    local: &BTreeMap<String, FileMeta>,
    remote: &BTreeMap<String, FileMeta>,
    baseline: &BTreeMap<String, BaselineEntry>,
    policy: ConflictPolicy,
) -> Vec<SyncAction> {
    let mut paths = BTreeSet::new();
    paths.extend(local.keys().cloned());
    paths.extend(remote.keys().cloned());
    paths.extend(baseline.keys().cloned());

    let mut actions = Vec::new();
    for path in paths {
        let loc = local.get(&path);
        let rem = remote.get(&path);
        let base = baseline.get(&path);

        match (loc, rem, base) {
            (Some(_), None, None) => actions.push(SyncAction::Upload { path }),
            (None, Some(_), None) => actions.push(SyncAction::Download { path }),
            (None, None, Some(_)) | (None, None, None) => {}
            (Some(l), None, Some(b)) => {
                let local_changed = l.size != b.size || l.mod_time_unix_ns != b.local_mtime_ns;
                if local_changed {
                    actions.push(SyncAction::Conflict { path, policy });
                } else {
                    actions.push(SyncAction::DeleteLocal { path });
                }
            }
            (None, Some(r), Some(b)) => {
                let remote_changed = r.size != b.size || r.mod_time_unix_ns != b.remote_mtime_ns;
                if remote_changed {
                    actions.push(SyncAction::Conflict { path, policy });
                } else {
                    actions.push(SyncAction::DeleteRemote { path });
                }
            }
            (Some(l), Some(r), None) => {
                // Both created independently without a baseline: resolve via conflict policy.
                if l.size == r.size && l.mod_time_unix_ns == r.mod_time_unix_ns {
                    continue;
                }
                actions.push(SyncAction::Conflict { path, policy });
            }
            (Some(l), Some(r), Some(b)) => {
                let local_changed = l.size != b.size || l.mod_time_unix_ns != b.local_mtime_ns;
                let remote_changed = r.size != b.size || r.mod_time_unix_ns != b.remote_mtime_ns;
                match (local_changed, remote_changed) {
                    (false, false) => {}
                    (true, false) => actions.push(SyncAction::Upload { path }),
                    (false, true) => actions.push(SyncAction::Download { path }),
                    (true, true) => actions.push(SyncAction::Conflict { path, policy }),
                }
            }
        }
    }
    actions
}

/// Computes the conflict copy path `<stem>.sync-conflict-<ts><ext>`.
pub fn conflict_copy_path(rel_path: &str, unix_secs: i64) -> String {
    let (dir, name) = match rel_path.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, rel_path),
    };
    let copy_name = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}.sync-conflict-{unix_secs}.{ext}"),
        _ => format!("{name}.sync-conflict-{unix_secs}"),
    };
    match dir {
        Some(d) => format!("{d}/{copy_name}"),
        None => copy_name,
    }
}

/// Computes SHA-256 hex digest of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Walks a local directory, applying ignore rules and `max_file_bytes` cap.
pub fn scan_local_dir(
    root: &Path,
    matcher: &IgnoreMatcher,
    max_file_bytes: u64,
) -> io::Result<BTreeMap<String, FileMeta>> {
    let mut out = BTreeMap::new();
    if !root.exists() {
        return Ok(out);
    }
    scan_dir_rec(root, root, matcher, max_file_bytes, &mut out)?;
    Ok(out)
}

fn scan_dir_rec(
    root: &Path,
    cur: &Path,
    matcher: &IgnoreMatcher,
    max_file_bytes: u64,
    out: &mut BTreeMap<String, FileMeta>,
) -> io::Result<()> {
    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel_os) = path.strip_prefix(root) else {
            continue;
        };
        let rel_raw = rel_os.to_string_lossy();
        let Ok(rel) = normalize_rel_path(&rel_raw) else {
            continue;
        };
        if meta.is_dir() {
            if matcher.is_ignored(&rel, true) {
                continue;
            }
            scan_dir_rec(root, &path, matcher, max_file_bytes, out)?;
        } else if meta.is_file() {
            if matcher.is_ignored(&rel, false) || meta.len() > max_file_bytes {
                continue;
            }
            let mtime_ns = system_time_to_ns(meta.modified().unwrap_or(UNIX_EPOCH));
            let mode = file_mode(&meta);
            out.insert(
                rel.clone(),
                FileMeta {
                    path: rel,
                    size: meta.len(),
                    mode,
                    mod_time_unix_ns: mtime_ns,
                },
            );
        }
    }
    Ok(())
}

fn system_time_to_ns(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn file_mode(_meta: &fs::Metadata) -> u32 {
    0o644
}

#[derive(Debug, Deserialize)]
struct RemoteManifestResp {
    files: Vec<FileMeta>,
}

#[derive(Debug, Serialize)]
struct RemoteWriteItem {
    path: String,
    data_base64: String,
    mode: u32,
}

#[derive(Debug, Serialize)]
struct RemoteWriteReq {
    files: Vec<RemoteWriteItem>,
}

#[derive(Debug, Serialize)]
struct RemoteDeleteReq {
    paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ChatDevSessionResp {
    state: String,
    port: Option<u16>,
}

/// Summary of one `sync_once` pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPassReport {
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted_remote: usize,
    pub deleted_local: usize,
    pub conflicts: usize,
}

/// Configuration for running `WorktreeSyncClient`.
#[derive(Debug, Clone)]
pub struct WorktreeSyncConfig {
    pub local_dir: PathBuf,
    pub base_url: String,
    pub token: Option<String>,
    pub conflict_policy: ConflictPolicy,
    pub max_file_bytes: u64,
}

/// HTTP client talking to `/sync/*` on a Step Into Run dev session port.
#[derive(Clone)]
pub struct WorktreeSyncClient {
    http: reqwest::Client,
    cfg: WorktreeSyncConfig,
}

impl WorktreeSyncClient {
    pub fn new(cfg: WorktreeSyncConfig) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("build http client: {e}"))?;
        Ok(Self { http, cfg })
    }

    /// Resolves a chat's Step Into Run dev session base URL (`http(s)://host:port`)
    /// from the Vesper API, optionally triggering `/attach` first.
    pub async fn resolve_chat_dev_url(
        api_url: &str,
        chat_id: &str,
        token: Option<&str>,
        attach: bool,
    ) -> Result<String, String> {
        let api_base = api_url.trim_end_matches('/');
        let parsed = Url::parse(api_base).map_err(|e| format!("invalid --api-url: {e}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "api-url missing host".to_string())?;
        let scheme = parsed.scheme();

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("build http client: {e}"))?;

        let add_auth = |req: reqwest::RequestBuilder| -> reqwest::RequestBuilder {
            if let Some(t) = token.filter(|t| !t.is_empty()) {
                req.bearer_auth(t)
            } else {
                req
            }
        };

        if attach {
            let attach_url = format!("{api_base}/api/v1/chats/{chat_id}/dev-session/attach");
            let resp = add_auth(http.post(&attach_url))
                .send()
                .await
                .map_err(|e| format!("attach chat dev session: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "attach chat dev session failed: HTTP {}",
                    resp.status()
                ));
            }
        }

        let session_url = format!("{api_base}/api/v1/chats/{chat_id}/dev-session");
        let max_attempts = if attach { 20 } else { 1 };
        for attempt in 0..max_attempts {
            let resp = add_auth(http.get(&session_url))
                .send()
                .await
                .map_err(|e| format!("fetch chat dev session: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "fetch chat dev session failed: HTTP {}",
                    resp.status()
                ));
            }
            let session: ChatDevSessionResp = resp
                .json()
                .await
                .map_err(|e| format!("decode chat dev session: {e}"))?;
            if session.state == "attached"
                && let Some(port) = session.port
            {
                let host_fmt = if host.contains(':') && !host.starts_with('[') {
                    format!("[{host}]")
                } else {
                    host.to_string()
                };
                return Ok(format!("{scheme}://{host_fmt}:{port}"));
            }
            if attempt + 1 < max_attempts {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        Err(
            "chat dev session is not attached yet (pass --attach or attach via Step Into Run)"
                .to_string(),
        )
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(t) = self.cfg.token.as_deref().filter(|t| !t.is_empty()) {
            req.bearer_auth(t)
        } else {
            req
        }
    }

    async fn fetch_remote_manifest(&self) -> Result<BTreeMap<String, FileMeta>, String> {
        let url = format!("{}/sync/manifest", self.cfg.base_url.trim_end_matches('/'));
        let resp = self
            .auth(self.http.get(&url))
            .send()
            .await
            .map_err(|e| format!("GET /sync/manifest: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("GET /sync/manifest failed: HTTP {}", resp.status()));
        }
        let body: RemoteManifestResp = resp
            .json()
            .await
            .map_err(|e| format!("decode /sync/manifest: {e}"))?;
        let mut map = BTreeMap::new();
        for f in body.files {
            if let Ok(clean) = normalize_rel_path(&f.path)
                && f.size <= self.cfg.max_file_bytes
            {
                map.insert(clean.clone(), FileMeta { path: clean, ..f });
            }
        }
        Ok(map)
    }

    async fn fetch_remote_file(&self, rel: &str) -> Result<Option<Vec<u8>>, String> {
        let mut url = Url::parse(&format!(
            "{}/sync/file",
            self.cfg.base_url.trim_end_matches('/')
        ))
        .map_err(|e| format!("invalid base url: {e}"))?;
        url.query_pairs_mut().append_pair("path", rel);
        let resp = self
            .auth(self.http.get(url))
            .send()
            .await
            .map_err(|e| format!("GET /sync/file?path={rel}: {e}"))?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!(
                "GET /sync/file?path={rel} failed: HTTP {}",
                resp.status()
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("read /sync/file body for {rel}: {e}"))?;
        Ok(Some(bytes.to_vec()))
    }

    async fn write_remote_batch(&self, items: Vec<RemoteWriteItem>) -> Result<(), String> {
        if items.is_empty() {
            return Ok(());
        }
        let url = format!("{}/sync/write", self.cfg.base_url.trim_end_matches('/'));
        let resp = self
            .auth(self.http.post(&url))
            .json(&RemoteWriteReq { files: items })
            .send()
            .await
            .map_err(|e| format!("POST /sync/write: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("POST /sync/write failed: HTTP {}", resp.status()));
        }
        Ok(())
    }

    async fn delete_remote_batch(&self, paths: Vec<String>) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let url = format!("{}/sync/delete", self.cfg.base_url.trim_end_matches('/'));
        let resp = self
            .auth(self.http.post(&url))
            .json(&RemoteDeleteReq { paths })
            .send()
            .await
            .map_err(|e| format!("POST /sync/delete: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("POST /sync/delete failed: HTTP {}", resp.status()));
        }
        Ok(())
    }

    /// Runs one complete 3-way sync pass between `local_dir` and the remote `/sync/*` endpoint.
    pub async fn sync_once(&self) -> Result<SyncPassReport, String> {
        fs::create_dir_all(&self.cfg.local_dir).map_err(|e| format!("create local dir: {e}"))?;

        let matcher = IgnoreMatcher::load(&self.cfg.local_dir);
        let mut state = SyncState::load(&self.cfg.local_dir);

        let local = scan_local_dir(&self.cfg.local_dir, &matcher, self.cfg.max_file_bytes)
            .map_err(|e| format!("scan local dir: {e}"))?;
        let mut remote = self.fetch_remote_manifest().await?;
        remote.retain(|path, _| !matcher.is_ignored(path, false));

        let actions = plan_sync(&local, &remote, &state.entries, self.cfg.conflict_policy);
        let mut report = SyncPassReport::default();

        let mut uploads: Vec<RemoteWriteItem> = Vec::new();
        let mut remote_deletes: Vec<String> = Vec::new();
        let mut downloads: Vec<String> = Vec::new();
        let mut local_deletes: Vec<String> = Vec::new();

        for action in actions {
            match action {
                SyncAction::Upload { path } => {
                    if let Ok(bytes) = fs::read(self.cfg.local_dir.join(&path)) {
                        let mode = local.get(&path).map(|m| m.mode).unwrap_or(0o644);
                        uploads.push(RemoteWriteItem {
                            path,
                            data_base64: BASE64.encode(&bytes),
                            mode,
                        });
                    }
                }
                SyncAction::Download { path } => downloads.push(path),
                SyncAction::DeleteRemote { path } => remote_deletes.push(path),
                SyncAction::DeleteLocal { path } => local_deletes.push(path),
                SyncAction::Conflict { path, policy } => {
                    let local_bytes = fs::read(self.cfg.local_dir.join(&path)).ok();
                    let remote_bytes = self.fetch_remote_file(&path).await?;
                    // If both sides converged to identical bytes, no conflict!
                    if let (Some(lb), Some(rb)) = (&local_bytes, &remote_bytes)
                        && sha256_hex(lb) == sha256_hex(rb)
                    {
                        continue;
                    }
                    report.conflicts += 1;
                    match policy {
                        ConflictPolicy::Local => {
                            if let Some(lb) = local_bytes {
                                let mode = local.get(&path).map(|m| m.mode).unwrap_or(0o644);
                                uploads.push(RemoteWriteItem {
                                    path,
                                    data_base64: BASE64.encode(&lb),
                                    mode,
                                });
                            } else {
                                remote_deletes.push(path);
                            }
                        }
                        ConflictPolicy::Remote => {
                            if let Some(rb) = remote_bytes {
                                write_local_file(&self.cfg.local_dir, &path, &rb)
                                    .map_err(|e| format!("write {path}: {e}"))?;
                                report.downloaded += 1;
                            } else {
                                local_deletes.push(path);
                            }
                        }
                        ConflictPolicy::KeepBoth => {
                            let now_secs = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0);
                            if let Some(lb) = local_bytes {
                                let copy_rel = conflict_copy_path(&path, now_secs);
                                write_local_file(&self.cfg.local_dir, &copy_rel, &lb)
                                    .map_err(|e| format!("write conflict copy {copy_rel}: {e}"))?;
                                uploads.push(RemoteWriteItem {
                                    path: copy_rel,
                                    data_base64: BASE64.encode(&lb),
                                    mode: 0o644,
                                });
                            }
                            if let Some(rb) = remote_bytes {
                                write_local_file(&self.cfg.local_dir, &path, &rb)
                                    .map_err(|e| format!("write {path}: {e}"))?;
                                report.downloaded += 1;
                            } else {
                                local_deletes.push(path);
                            }
                        }
                    }
                }
            }
        }

        if !uploads.is_empty() {
            report.uploaded += uploads.len();
            self.write_remote_batch(uploads).await?;
        }
        if !remote_deletes.is_empty() {
            report.deleted_remote += remote_deletes.len();
            self.delete_remote_batch(remote_deletes).await?;
        }
        for path in downloads {
            if let Some(bytes) = self.fetch_remote_file(&path).await? {
                write_local_file(&self.cfg.local_dir, &path, &bytes)
                    .map_err(|e| format!("write {path}: {e}"))?;
                report.downloaded += 1;
            }
        }
        for path in local_deletes {
            let full = self.cfg.local_dir.join(&path);
            if full.exists() {
                fs::remove_file(&full).map_err(|e| format!("remove {path}: {e}"))?;
                report.deleted_local += 1;
            }
        }

        // Refresh both sides and persist updated baseline.
        let post_local = scan_local_dir(&self.cfg.local_dir, &matcher, self.cfg.max_file_bytes)
            .map_err(|e| format!("rescan local dir: {e}"))?;
        let mut post_remote = self.fetch_remote_manifest().await?;
        post_remote.retain(|path, _| !matcher.is_ignored(path, false));

        let mut next_entries = BTreeMap::new();
        for (path, loc_meta) in &post_local {
            if let Some(rem_meta) = post_remote.get(path)
                && let Ok(bytes) = fs::read(self.cfg.local_dir.join(path))
            {
                next_entries.insert(
                    path.clone(),
                    BaselineEntry {
                        sha256: sha256_hex(&bytes),
                        size: loc_meta.size,
                        local_mtime_ns: loc_meta.mod_time_unix_ns,
                        remote_mtime_ns: rem_meta.mod_time_unix_ns,
                    },
                );
            }
        }
        state.version = 1;
        state.entries = next_entries;
        state
            .save(&self.cfg.local_dir)
            .map_err(|e| format!("save sync state: {e}"))?;

        Ok(report)
    }
}

fn write_local_file(root: &Path, rel: &str, bytes: &[u8]) -> io::Result<()> {
    let clean =
        normalize_rel_path(rel).map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    let full = root.join(clean);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(full, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths_and_rejects_traversal() {
        assert_eq!(normalize_rel_path("src\\main.rs").unwrap(), "src/main.rs");
        assert_eq!(normalize_rel_path("./a/b.txt").unwrap(), "a/b.txt");
        assert!(normalize_rel_path("").is_err());
        assert!(normalize_rel_path("/abs/path").is_err());
        assert!(normalize_rel_path("../escape").is_err());
        assert!(normalize_rel_path("C:\\windows\\file").is_err());
        assert!(normalize_rel_path("bad\0name").is_err());
        assert!(normalize_rel_path(".git/HEAD").is_err());
        assert!(normalize_rel_path(".vesper-run/env").is_err());
        assert!(normalize_rel_path(".lazyagents/meta").is_err());
    }

    #[test]
    fn ignore_matcher_handles_defaults_and_vesperignore() {
        let m = IgnoreMatcher::from_vesperignore(Some(
            "# comment\n*.tmp\nassets/raw/\n!assets/raw/keep.png\n",
        ));
        assert!(m.is_ignored("target/debug/app", false));
        assert!(m.is_ignored("node_modules/pkg/index.js", false));
        assert!(m.is_ignored(".godot/imported/a.ctex", false));
        assert!(m.is_ignored(".vesper-sync-state.json", false));
        assert!(m.is_ignored("scratch.tmp", false));
        assert!(m.is_ignored("assets/raw/big.psd", false));
        assert!(!m.is_ignored("assets/raw/keep.png", false));
        assert!(!m.is_ignored("src/lib.rs", false));
    }

    fn meta(path: &str, size: u64, mtime: i64) -> FileMeta {
        FileMeta {
            path: path.into(),
            size,
            mode: 0o644,
            mod_time_unix_ns: mtime,
        }
    }

    #[test]
    fn plans_three_way_creates_updates_deletes_and_conflicts() {
        let mut local = BTreeMap::new();
        let mut remote = BTreeMap::new();
        let mut base = BTreeMap::new();

        // 1. Local create -> Upload
        local.insert("new_local.txt".into(), meta("new_local.txt", 10, 100));
        // 2. Remote create -> Download
        remote.insert("new_remote.txt".into(), meta("new_remote.txt", 20, 200));
        // 3. Local edit only -> Upload
        local.insert("edit_local.txt".into(), meta("edit_local.txt", 15, 300));
        remote.insert("edit_local.txt".into(), meta("edit_local.txt", 10, 100));
        base.insert(
            "edit_local.txt".into(),
            BaselineEntry {
                sha256: "a".into(),
                size: 10,
                local_mtime_ns: 100,
                remote_mtime_ns: 100,
            },
        );
        // 4. Remote delete only -> DeleteLocal
        local.insert("del_remote.txt".into(), meta("del_remote.txt", 10, 100));
        base.insert(
            "del_remote.txt".into(),
            BaselineEntry {
                sha256: "b".into(),
                size: 10,
                local_mtime_ns: 100,
                remote_mtime_ns: 100,
            },
        );
        // 5. Local delete only -> DeleteRemote
        remote.insert("del_local.txt".into(), meta("del_local.txt", 10, 100));
        base.insert(
            "del_local.txt".into(),
            BaselineEntry {
                sha256: "c".into(),
                size: 10,
                local_mtime_ns: 100,
                remote_mtime_ns: 100,
            },
        );
        // 6. Both edited -> Conflict
        local.insert("both.txt".into(), meta("both.txt", 11, 200));
        remote.insert("both.txt".into(), meta("both.txt", 12, 300));
        base.insert(
            "both.txt".into(),
            BaselineEntry {
                sha256: "d".into(),
                size: 10,
                local_mtime_ns: 100,
                remote_mtime_ns: 100,
            },
        );

        let plan = plan_sync(&local, &remote, &base, ConflictPolicy::KeepBoth);
        assert!(plan.contains(&SyncAction::Upload {
            path: "new_local.txt".into()
        }));
        assert!(plan.contains(&SyncAction::Download {
            path: "new_remote.txt".into()
        }));
        assert!(plan.contains(&SyncAction::Upload {
            path: "edit_local.txt".into()
        }));
        assert!(plan.contains(&SyncAction::DeleteLocal {
            path: "del_remote.txt".into()
        }));
        assert!(plan.contains(&SyncAction::DeleteRemote {
            path: "del_local.txt".into()
        }));
        assert!(plan.contains(&SyncAction::Conflict {
            path: "both.txt".into(),
            policy: ConflictPolicy::KeepBoth,
        }));
    }

    #[test]
    fn formats_conflict_copy_paths() {
        assert_eq!(
            conflict_copy_path("src/main.rs", 1700),
            "src/main.sync-conflict-1700.rs"
        );
        assert_eq!(
            conflict_copy_path("Makefile", 1700),
            "Makefile.sync-conflict-1700"
        );
    }
}
