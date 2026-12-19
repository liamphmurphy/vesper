//! Storage a process node looks after itself: the build output of idle
//! workspaces, the workspaces of ended runs the control plane releases
//! ([`NodeJobKind::WorkspaceRelease`]), and the disk figures its heartbeat
//! reports so the scheduler stops placing new runs on a full disk.
//!
//! A workspace is the only copy of anything its agent didn't push, so it is
//! removed only when [`unsaved_work`] finds nothing. Build output (see
//! [`BUILD_OUTPUT_DIRS`]) is never anyone's work: it can go from any idle
//! workspace, which is what keeps a kept workspace from costing tens of GB.
//!
//! [`NodeJobKind::WorkspaceRelease`]: vesper_node_proto::NodeJobKind::WorkspaceRelease

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use tokio_util::sync::CancellationToken;
use vesper_node_proto::{
    BUILD_OUTPUT_DIRS, NodeDiskStats, NodeJobRequest, NodeJobResult, VESPER_WORKSPACE_ENTRIES,
    WorkspaceReleaseOutcome, WorkspaceReleaseRequest,
};

use crate::error::NodeError;
use crate::git::{harden_repo, run_git};
use crate::jobs::{BoxNodeFuture, NodeJobContext, NodeJobHandler};

/// How deep under a workspace build output is looked for (`rust/vesper-gpui/target`
/// is three levels down).
const BUILD_OUTPUT_SCAN_DEPTH: usize = 6;

/// How deep under a workspace checkouts are looked for.
const CHECKOUT_SCAN_DEPTH: usize = 3;

/// A workspace idle this long loses its build output even when the disk has
/// room: a chat idle for a day has ended, or is a leftover nothing will
/// sweep (a run from before a node changed control planes).
pub const DEFAULT_IDLE_RECLAIM_AFTER: Duration = Duration::from_secs(24 * 3600);

/// How often the janitor refreshes the disk figures it reports.
const DISK_STATS_INTERVAL: Duration = Duration::from_secs(60);

/// How often the janitor looks for build output to reclaim.
const RECLAIM_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Runs with a turn executing on this node, counted per run.
#[derive(Debug, Clone, Default)]
pub struct ActiveRuns(Arc<Mutex<BTreeMap<String, usize>>>);

impl ActiveRuns {
    /// Marks `run_id` active until the guard drops.
    #[must_use]
    pub fn enter(&self, run_id: &str) -> ActiveRunGuard {
        *self.lock().entry(run_id.to_owned()).or_default() += 1;
        ActiveRunGuard {
            runs: self.clone(),
            run_id: run_id.to_owned(),
        }
    }

    #[must_use]
    pub fn is_active(&self, run_id: &str) -> bool {
        self.lock().contains_key(run_id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, usize>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Keeps a run in [`ActiveRuns`] while it lives.
pub struct ActiveRunGuard {
    runs: ActiveRuns,
    run_id: String,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        let mut runs = self.runs.lock();
        if let Some(n) = runs.get_mut(&self.run_id) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                runs.remove(&self.run_id);
            }
        }
    }
}

/// The disk figures a node reports in its heartbeat, refreshed by
/// [`run_storage_janitor`].
pub type SharedDiskStats = Arc<RwLock<NodeDiskStats>>;

/// Total and available bytes of the filesystem holding `path`.
pub fn filesystem_disk_stats(path: &Path) -> std::io::Result<NodeDiskStats> {
    let st = rustix::fs::statvfs(path)?;
    let unit = st.f_frsize.max(1);
    Ok(NodeDiskStats {
        total_bytes: st.f_blocks.saturating_mul(unit),
        available_bytes: st.f_bavail.saturating_mul(unit),
        ..NodeDiskStats::default()
    })
}

/// Free space below which the janitor reclaims build output from idle
/// workspaces, oldest first: a tenth of the disk, at least 20 GiB, at most a
/// quarter of it. `RUNNER_RECLAIM_BELOW_FREE_GB` overrides it.
#[must_use]
pub fn reclaim_below_free_bytes(total_bytes: u64) -> u64 {
    if let Some(gb) = std::env::var("RUNNER_RECLAIM_BELOW_FREE_GB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        return gb.saturating_mul(1 << 30);
    }
    (total_bytes / 10).max(20 << 30).min(total_bytes / 4)
}

/// Bytes `path` occupies on disk (allocated blocks, not apparent size),
/// without following symlinks.
#[must_use]
pub fn allocated_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        total = total.saturating_add(block_bytes(&meta));
        if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(&p)
        {
            stack.extend(entries.flatten().map(|e| e.path()));
        }
    }
    total
}

#[cfg(unix)]
fn block_bytes(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().saturating_mul(512)
}

#[cfg(not(unix))]
fn block_bytes(meta: &std::fs::Metadata) -> u64 {
    meta.len()
}

/// What [`reclaim_build_output`] removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReclaimOutcome {
    pub freed_bytes: u64,
    /// Removed directories, relative to the workspace.
    pub removed: Vec<String>,
}

/// Directories under `workspace` that look like build output: named as in
/// [`BUILD_OUTPUT_DIRS`] with their manifest beside them. Symlinks and `.git`
/// are never entered.
fn build_output_candidates(workspace: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(workspace.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name == ".git" {
                continue;
            }
            let path = entry.path();
            let is_output = BUILD_OUTPUT_DIRS.iter().any(|(dir_name, manifest)| {
                *dir_name == name
                    && std::fs::symlink_metadata(dir.join(manifest)).is_ok_and(|m| m.is_file())
            });
            if is_output {
                out.push(path);
            } else if depth + 1 < BUILD_OUTPUT_SCAN_DEPTH {
                stack.push((path, depth + 1));
            }
        }
    }
    out.sort();
    out
}

/// The nearest directory at or above `dir`, inside `workspace`, holding a
/// `.git` entry.
fn enclosing_checkout(dir: &Path, workspace: &Path) -> Option<PathBuf> {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if !d.starts_with(workspace) {
            return None;
        }
        if std::fs::symlink_metadata(d.join(".git")).is_ok_and(|m| !m.file_type().is_symlink()) {
            return Some(d.to_path_buf());
        }
        if d == workspace {
            return None;
        }
        cur = d.parent();
    }
    None
}

/// Removes the build output under `workspace`: each [`BUILD_OUTPUT_DIRS`]
/// directory beside its manifest that its git checkout ignores and tracks
/// nothing in. Anything outside a checkout is left alone.
pub async fn reclaim_build_output(workspace: &Path) -> ReclaimOutcome {
    let ws = workspace.to_path_buf();
    let candidates = tokio::task::spawn_blocking(move || build_output_candidates(&ws))
        .await
        .unwrap_or_default();
    let env = BTreeMap::new();
    let mut outcome = ReclaimOutcome::default();
    for dir in candidates {
        let (Some(parent), Some(name)) = (dir.parent(), dir.file_name().and_then(|n| n.to_str()))
        else {
            continue;
        };
        let Some(checkout) = enclosing_checkout(parent, workspace) else {
            continue;
        };
        if harden_repo(&checkout, workspace).await.is_err() {
            continue;
        }
        let ignored = run_git(parent, &env, &[], &["check-ignore", "-q", "--", name], None)
            .await
            .is_ok_and(|o| o.success);
        if !ignored {
            continue;
        }
        let untracked = run_git(parent, &env, &[], &["ls-files", "-z", "--", name], None)
            .await
            .is_ok_and(|o| o.success && o.stdout.is_empty());
        if !untracked {
            continue;
        }
        let path = dir.clone();
        let freed = tokio::task::spawn_blocking(move || {
            let bytes = allocated_bytes(&path);
            std::fs::remove_dir_all(&path).map(|()| bytes)
        })
        .await;
        match freed {
            Ok(Ok(bytes)) => {
                outcome.freed_bytes = outcome.freed_bytes.saturating_add(bytes);
                outcome.removed.push(relative_label(&dir, workspace));
            }
            Ok(Err(err)) => {
                tracing::warn!(dir = %dir.display(), %err, "remove build output");
            }
            Err(err) => tracing::warn!(%err, "join build output removal"),
        }
    }
    outcome
}

fn relative_label(path: &Path, workspace: &Path) -> String {
    match path.strip_prefix(workspace) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.display().to_string(),
        _ => ".".to_string(),
    }
}

/// Checkouts under `workspace` (depth [`CHECKOUT_SCAN_DEPTH`]), the root
/// first when it is one. A checkout's own subdirectories aren't searched:
/// its status covers them, submodules included.
fn find_checkouts(workspace: &Path) -> Vec<PathBuf> {
    let is_checkout = |d: &Path| {
        std::fs::symlink_metadata(d.join(".git")).is_ok_and(|m| !m.file_type().is_symlink())
    };
    if is_checkout(workspace) {
        return vec![workspace.to_path_buf()];
    }
    let mut out = Vec::new();
    let mut stack = vec![(workspace.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let path = entry.path();
            if is_checkout(&path) {
                out.push(path);
            } else if depth + 1 < CHECKOUT_SCAN_DEPTH {
                stack.push((path, depth + 1));
            }
        }
    }
    out.sort();
    out
}

fn is_commit_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether the checkout at `dir` holds work no remote has: uncommitted or
/// untracked files, commits on a branch or HEAD that neither a remote ref nor
/// one of `trusted` (commits known to have been pushed) reaches, a stash, or
/// commits with no `origin` to push them to.
async fn checkout_unsaved(dir: &Path, trusted: &[String]) -> Result<bool, NodeError> {
    let env = BTreeMap::new();
    let status = run_git(
        dir,
        &env,
        &[],
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
        None,
    )
    .await?;
    if !status.success {
        return Err(NodeError::Protocol(status.error_detail("git status failed")));
    }
    if !status.stdout_trimmed().is_empty() {
        return Ok(true);
    }
    let has_head = run_git(dir, &env, &[], &["rev-parse", "-q", "--verify", "HEAD"], None)
        .await?
        .success;
    if !has_head {
        return Ok(false);
    }
    if !run_git(dir, &env, &[], &["remote", "get-url", "origin"], None)
        .await?
        .success
    {
        return Ok(true);
    }
    let mut known = Vec::new();
    for sha in trusted.iter().filter(|s| is_commit_sha(s)) {
        let probe = format!("{sha}^{{commit}}");
        if run_git(dir, &env, &[], &["cat-file", "-e", &probe], None)
            .await?
            .success
        {
            known.push(sha.as_str());
        }
    }
    let mut args = vec!["rev-list", "-1", "HEAD", "--branches", "--not", "--remotes"];
    args.extend(known);
    let commits = run_git(dir, &env, &[], &args, None).await?;
    if !commits.success {
        return Err(NodeError::Protocol(
            commits.error_detail("git rev-list failed"),
        ));
    }
    if !commits.stdout_trimmed().is_empty() {
        return Ok(true);
    }
    let stash = run_git(dir, &env, &[], &["stash", "list"], None).await?;
    Ok(!stash.stdout_trimmed().is_empty())
}

/// Places in `workspace` holding work that exists nowhere else, relative to
/// it (`.` for a root checkout). Empty means the workspace can go.
///
/// Every checkout is checked with [`checkout_unsaved`]. When the root isn't a
/// checkout, any other top-level entry counts too, except
/// Vesper's own ([`VESPER_WORKSPACE_ENTRIES`]). Gitignored files (a
/// `.env.local`) are not checked, as with the control plane's checkpoints.
pub async fn unsaved_work(workspace: &Path, trusted: &[String]) -> Result<Vec<String>, NodeError> {
    let ws = workspace.to_path_buf();
    let checkouts = tokio::task::spawn_blocking(move || find_checkouts(&ws))
        .await
        .map_err(|e| NodeError::Protocol(format!("scan workspace: {e}")))?;
    let mut unsaved = Vec::new();
    for dir in &checkouts {
        harden_repo(dir, workspace).await?;
        if checkout_unsaved(dir, trusted).await? {
            unsaved.push(relative_label(dir, workspace));
        }
    }
    // A root checkout's status already covers everything beside it.
    if checkouts.first().is_some_and(|d| d == workspace) {
        return Ok(unsaved);
    }
    let tops: Vec<String> = checkouts
        .iter()
        .filter_map(|d| d.strip_prefix(workspace).ok())
        .filter_map(|rel| rel.components().next())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let mut entries = std::fs::read_dir(workspace)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !VESPER_WORKSPACE_ENTRIES.contains(&name.as_str()))
        .filter(|name| !tops.contains(name))
        .collect::<Vec<_>>();
    entries.sort();
    unsaved.extend(entries);
    Ok(unsaved)
}

/// Node-side [`NodeJobHandler`] for `WorkspaceRelease` on process nodes,
/// whose workspaces live under `workspaces_dir/<run_id>`.
pub struct ProcessWorkspaceReleaseHandler {
    workspaces_dir: PathBuf,
    active: ActiveRuns,
}

impl ProcessWorkspaceReleaseHandler {
    #[must_use]
    pub fn new(workspaces_dir: impl Into<PathBuf>, active: ActiveRuns) -> Self {
        Self {
            workspaces_dir: workspaces_dir.into(),
            active,
        }
    }
}

/// Releases `run_id`'s workspace under `workspaces_dir`: removes it when
/// [`unsaved_work`] finds nothing, else keeps it and drops its build output.
pub async fn release_workspace(
    workspaces_dir: &Path,
    active: &ActiveRuns,
    req: &WorkspaceReleaseRequest,
) -> Result<WorkspaceReleaseOutcome, NodeError> {
    let run_id = uuid::Uuid::parse_str(req.run_id.trim())
        .map_err(|_| NodeError::InvalidInput("workspace_release: invalid run_id".into()))?
        .to_string();
    if active.is_active(&run_id) {
        return Err(NodeError::InvalidInput(
            "workspace_release: the run has a turn on this node".into(),
        ));
    }
    let dir = workspaces_dir.join(&run_id);
    let meta = match std::fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WorkspaceReleaseOutcome {
                missing: true,
                ..WorkspaceReleaseOutcome::default()
            });
        }
        Err(err) => return Err(err.into()),
    };
    if !meta.is_dir() {
        return Err(NodeError::InvalidInput(format!(
            "workspace_release: {} is not a directory",
            dir.display()
        )));
    }
    let kept = unsaved_work(&dir, &req.trusted_commits).await?;
    if kept.is_empty() {
        let path = dir.clone();
        let freed = tokio::task::spawn_blocking(move || {
            let bytes = allocated_bytes(&path);
            std::fs::remove_dir_all(&path).map(|()| bytes)
        })
        .await
        .map_err(|e| NodeError::Protocol(format!("remove workspace: {e}")))??;
        return Ok(WorkspaceReleaseOutcome {
            removed: true,
            freed_bytes: freed,
            ..WorkspaceReleaseOutcome::default()
        });
    }
    let reclaimed = reclaim_build_output(&dir).await;
    Ok(WorkspaceReleaseOutcome {
        kept,
        reclaimed_bytes: reclaimed.freed_bytes,
        ..WorkspaceReleaseOutcome::default()
    })
}

impl NodeJobHandler for ProcessWorkspaceReleaseHandler {
    fn handle(&self, _ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let workspaces_dir = self.workspaces_dir.clone();
        let active = self.active.clone();
        Box::pin(async move {
            let parsed: Result<WorkspaceReleaseRequest, _> =
                serde_json::from_value(req.payload.clone());
            let res = match parsed {
                Ok(payload) => release_workspace(&workspaces_dir, &active, &payload)
                    .await
                    .map_err(|e| e.to_string()),
                Err(err) => Err(format!("workspace_release: bad payload: {err}")),
            };
            match res {
                Ok(outcome) => NodeJobResult {
                    job_id: req.job_id,
                    kind: req.kind,
                    ok: true,
                    output: serde_json::to_value(&outcome).unwrap_or_default(),
                    error: None,
                },
                Err(msg) => NodeJobResult {
                    job_id: req.job_id,
                    kind: req.kind,
                    ok: false,
                    output: serde_json::Value::Null,
                    error: Some(msg),
                },
            }
        })
    }
}

/// When a workspace was last used: the newest of its directory, its
/// checkout's config (rewritten as every turn prepares it) and index.
fn last_activity(dir: &Path) -> SystemTime {
    [
        dir.to_path_buf(),
        dir.join(".git"),
        dir.join(".git/config"),
        dir.join(".git/index"),
        dir.join(".git/logs/HEAD"),
    ]
    .iter()
    .filter_map(|p| std::fs::symlink_metadata(p).ok()?.modified().ok())
    .max()
    .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// What the janitor watches.
#[derive(Debug, Clone)]
pub struct StorageJanitorConfig {
    /// The node's data directory; its filesystem's figures are reported.
    pub data_dir: PathBuf,
    /// Where the node's per-run workspaces live. `None` for a node whose
    /// workspaces it can't reach from here (a microVM node's live in VM
    /// disks): it only reports disk figures.
    pub workspaces_dir: Option<PathBuf>,
    pub active: ActiveRuns,
    pub stats: SharedDiskStats,
    pub idle_reclaim_after: Duration,
}

/// One janitor pass over `cfg.workspaces_dir`: drops the build output of
/// every idle workspace unused for `idle_reclaim_after`, then, while free
/// space is under [`reclaim_below_free_bytes`], of the least recently used
/// idle workspaces. Never touches a run with a turn on this node.
pub async fn reclaim_pass(cfg: &StorageJanitorConfig) -> u64 {
    let Some(workspaces_dir) = cfg.workspaces_dir.clone() else {
        return 0;
    };
    let scan = workspaces_dir.clone();
    let mut dirs: Vec<(SystemTime, PathBuf)> = tokio::task::spawn_blocking(move || {
        std::fs::read_dir(&scan)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .filter(|e| {
                        e.file_name()
                            .to_str()
                            .is_some_and(|n| uuid::Uuid::parse_str(n).is_ok())
                    })
                    .map(|e| (last_activity(&e.path()), e.path()))
                    .collect()
            })
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    dirs.sort();
    let now = SystemTime::now();
    let mut freed_total = 0u64;
    let mut done = Vec::new();
    for (at, dir) in &dirs {
        let idle = now.duration_since(*at).unwrap_or_default();
        let run_id = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if idle < cfg.idle_reclaim_after || cfg.active.is_active(run_id) {
            continue;
        }
        let out = reclaim_build_output(dir).await;
        if out.freed_bytes > 0 {
            tracing::info!(run = run_id, freed_bytes = out.freed_bytes, dirs = ?out.removed,
                "reclaimed build output from an idle workspace");
        }
        freed_total = freed_total.saturating_add(out.freed_bytes);
        done.push(dir.clone());
    }
    for (_, dir) in &dirs {
        if done.contains(dir) {
            continue;
        }
        let Ok(stats) = filesystem_disk_stats(&cfg.data_dir) else {
            break;
        };
        if stats.available_bytes >= reclaim_below_free_bytes(stats.total_bytes) {
            break;
        }
        let run_id = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if cfg.active.is_active(run_id) {
            continue;
        }
        let out = reclaim_build_output(dir).await;
        if out.freed_bytes > 0 {
            tracing::info!(run = run_id, freed_bytes = out.freed_bytes, dirs = ?out.removed,
                available_bytes = stats.available_bytes,
                "low disk: reclaimed build output from an idle workspace");
        }
        freed_total = freed_total.saturating_add(out.freed_bytes);
    }
    freed_total
}

fn refresh_disk_stats(cfg: &StorageJanitorConfig) {
    match filesystem_disk_stats(&cfg.data_dir) {
        Ok(stats) => {
            *cfg.stats
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stats;
        }
        Err(err) => tracing::debug!(%err, "read node disk stats"),
    }
}

/// Keeps `cfg.stats` current and runs [`reclaim_pass`] every ten minutes
/// until `cancel` fires.
pub async fn run_storage_janitor(cfg: StorageJanitorConfig, cancel: CancellationToken) {
    refresh_disk_stats(&cfg);
    let mut stats_tick = tokio::time::interval(DISK_STATS_INTERVAL);
    stats_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reclaim_tick = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(120),
        RECLAIM_INTERVAL,
    );
    reclaim_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = stats_tick.tick() => refresh_disk_stats(&cfg),
            _ = reclaim_tick.tick() => {
                if reclaim_pass(&cfg).await > 0 {
                    refresh_disk_stats(&cfg);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
