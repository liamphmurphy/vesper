//! Host-side CodeGraph Explorer: watched local repository registry, bounded
//! commit-keyed LRU index cache with dirty working-tree overlay, git HEAD/diff
//! helpers, and all 5 query methods (`packages` / `package_deps`,
//! `blast_radius`, `dead_symbols`, `symbols`, `definition`).
//!
//! Port of `server/internal/codegraph/explorer.go` and the host cache resolver
//! in `server/internal/codegraph/index.go`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::analysis::{
    BlastRadiusRequest, BlastRadiusResult, DeadSymbolsRequest, DeadSymbolsResult,
    PackageGraphResult, SymbolTreeResult,
};
use super::index::Index;
use crate::engine::codegraph_worker::{
    DEFAULT_CACHE_ENTRIES, FileEntry, MAX_FILE_SIZE, SymbolsQuery, SymbolsResult, cache_key,
    normalize_rel_path, supported_file,
};

pub const REPO_SOURCE_WATCHED: &str = "watched";
pub const REPO_SOURCE_WORKSPACE: &str = "workspace";

const GIT_TIMEOUT: Duration = Duration::from_secs(5);

/// A local repository root indexed by the CodeGraph Explorer (Go `codegraph.WatchedRepo`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedRepo {
    pub id: String,
    pub source: String,
    pub name: String,
    pub local_path: String,
    pub default_branch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub current_branch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub commit: String,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub file_count: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub symbol_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_indexed_at: Option<DateTime<Utc>>,
}

/// Request payload to register a local repository directory (Go `codegraph.AddRepoInput`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddRepoInput {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub local_path: String,
    #[serde(default)]
    pub default_branch: String,
}

/// Request payload for `Explorer::blast_radius` (mirrors `POST /api/v1/codegraph/blast-radius`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplorerBlastRadiusRequest {
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub symbol: String,
    #[serde(default)]
    pub container: String,
    #[serde(default)]
    pub git_base: String,
    #[serde(default)]
    pub max_depth: usize,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

// ---------------------------------------------------------------------------
// Bounded commit-keyed LRU cache for concrete `Index` snapshots

struct IndexCacheInner {
    max_entries: usize,
    order: Vec<String>,
    items: HashMap<String, Arc<Index>>,
}

/// Bounded, thread-safe LRU cache of base commit [`Index`] snapshots keyed by
/// `repo_key@commit` (Go `codegraph.Cache`).
pub struct IndexCache {
    inner: Mutex<IndexCacheInner>,
}

impl Default for IndexCache {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_ENTRIES)
    }
}

impl IndexCache {
    pub fn new(max_entries: usize) -> Self {
        let cap = if max_entries == 0 {
            DEFAULT_CACHE_ENTRIES
        } else {
            max_entries
        };
        Self {
            inner: Mutex::new(IndexCacheInner {
                max_entries: cap,
                order: Vec::with_capacity(cap),
                items: HashMap::with_capacity(cap),
            }),
        }
    }

    pub fn get(&self, key: &str) -> Option<Arc<Index>> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let idx = g.items.get(key).cloned()?;
        if let Some(pos) = g.order.iter().position(|k| k == key) {
            let k = g.order.remove(pos);
            g.order.insert(0, k);
        }
        Some(idx)
    }

    pub fn put(&self, key: &str, idx: Arc<Index>) {
        if key.is_empty() {
            return;
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = g.order.iter().position(|k| k == key) {
            g.order.remove(pos);
        }
        g.order.insert(0, key.to_string());
        g.items.insert(key.to_string(), idx);
        while g.order.len() > g.max_entries {
            if let Some(oldest) = g.order.pop() {
                g.items.remove(&oldest);
            }
        }
    }

    /// Resolves the effective [`Index`] for a repository directory at `commit`,
    /// applying any dirty or deleted working-tree files on top of the cached
    /// base commit index (Go `Cache.ResolveDir`).
    pub fn resolve_dir(
        &self,
        repo_key: &str,
        root: &Path,
        commit: &str,
        dirty_paths: &[String],
        deleted_paths: &[String],
    ) -> io::Result<(Arc<Index>, bool)> {
        let key = if commit.is_empty() {
            String::new()
        } else {
            cache_key(repo_key, commit)
        };
        let mut base = if !key.is_empty() {
            self.get(&key)
        } else {
            None
        };
        let cache_hit = base.is_some();

        if base.is_none() {
            let built = Index::build_from_dir(root, commit)?;
            if dirty_paths.is_empty() && deleted_paths.is_empty() {
                let arc = Arc::new(built);
                if !key.is_empty() {
                    self.put(&key, Arc::clone(&arc));
                }
                return Ok((arc, false));
            }
            let dirty_count = count_unique_rel_paths(dirty_paths, deleted_paths);
            let with_dirty = Arc::new(built.clone_with_dirty_files(dirty_count));
            return Ok((with_dirty, false));
        }

        let Some(base_idx) = base.take() else {
            return Err(io::Error::other("codegraph cache invariant violated"));
        };

        if dirty_paths.is_empty() && deleted_paths.is_empty() {
            return Ok((base_idx, cache_hit));
        }

        let mut dirty_entries: Vec<FileEntry> = Vec::with_capacity(dirty_paths.len());
        let mut all_deleted: Vec<String> = deleted_paths.to_vec();

        for p in dirty_paths {
            let norm = normalize_rel_path(p);
            if norm.is_empty() {
                continue;
            }
            let full_path = root.join(&norm);
            let meta = match std::fs::metadata(&full_path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    all_deleted.push(norm);
                    continue;
                }
                Err(_) => continue,
            };
            if meta.is_dir() || meta.len() as usize > MAX_FILE_SIZE {
                all_deleted.push(norm);
                continue;
            }
            let Ok(data) = std::fs::read(&full_path) else {
                continue;
            };
            dirty_entries.push(FileEntry {
                path: norm,
                content: data,
            });
        }

        let overlaid = Arc::new(base_idx.overlay(&dirty_entries, &all_deleted));
        Ok((overlaid, cache_hit))
    }
}

fn count_unique_rel_paths(a: &[String], b: &[String]) -> usize {
    let mut seen: HashSet<String> = HashSet::new();
    for p in a.iter().chain(b.iter()) {
        let norm = normalize_rel_path(p);
        if !norm.is_empty() {
            seen.insert(norm);
        }
    }
    seen.len()
}

// ---------------------------------------------------------------------------
// Explorer

/// Host-side CodeGraph Explorer managing watched local repository roots,
/// commit-cached CodeGraph indexes, and git diff inspection
/// (Go `codegraph.Explorer`).
pub struct Explorer {
    pool: Option<PgPool>,
    default_repo_path: Option<PathBuf>,
    cache: Arc<IndexCache>,
}

impl Explorer {
    pub fn new(pool: Option<PgPool>, default_repo_path: Option<PathBuf>) -> Self {
        Self {
            pool,
            default_repo_path,
            cache: Arc::new(IndexCache::default()),
        }
    }

    /// Returns user-watched local repos plus the auto-detected active workspace git repo.
    pub async fn list_repos(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<WatchedRepo>, AppError> {
        let mut out: Vec<WatchedRepo> = Vec::with_capacity(4);
        let mut seen_paths: HashSet<String> = HashSet::new();

        if let Some(pool) = &self.pool {
            #[derive(sqlx::FromRow)]
            struct Row {
                id: Uuid,
                name: String,
                local_path: String,
                default_branch: String,
                last_commit: String,
                last_indexed_at: Option<DateTime<Utc>>,
            }

            let rows: Vec<Row> = sqlx::query_as(
                "SELECT id, name, local_path, default_branch, last_commit, last_indexed_at \
                 FROM codegraph_watched_repos \
                 WHERE workspace_id = $1 AND user_id = $2 \
                 ORDER BY name ASC",
            )
            .bind(ws_id)
            .bind(user_id)
            .fetch_all(pool)
            .await
            .map_err(AppError::internal)?;

            for row in rows {
                let mut r = WatchedRepo {
                    id: row.id.to_string(),
                    source: REPO_SOURCE_WATCHED.to_string(),
                    name: row.name,
                    local_path: row.local_path,
                    default_branch: row.default_branch,
                    current_branch: String::new(),
                    commit: row.last_commit,
                    file_count: 0,
                    symbol_count: 0,
                    last_indexed_at: row.last_indexed_at,
                };
                let (branch, commit) = git_head_info(Path::new(&r.local_path)).await;
                if !commit.is_empty() {
                    r.current_branch = branch;
                    r.commit = commit;
                }
                seen_paths.insert(clean_path_str(&r.local_path));
                out.push(r);
            }
        }

        if let Some(auto) = self.detect_workspace_repo().await {
            let clean = clean_path_str(&auto.local_path);
            if !seen_paths.contains(&clean) {
                out.insert(0, auto);
            }
        }

        Ok(out)
    }

    /// Validates and stores a watched local repository checkout.
    pub async fn add_repo(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        input: AddRepoInput,
    ) -> Result<WatchedRepo, AppError> {
        let Some(pool) = &self.pool else {
            return Err(AppError::conflict(
                "codegraph repository storage is unavailable",
            ));
        };
        let raw_path = input.local_path.trim();
        if raw_path.is_empty() {
            return Err(AppError::invalid("local_path", "is required"));
        }
        let path = Path::new(raw_path);
        if !path.is_absolute() {
            return Err(AppError::invalid(
                "local_path",
                "must be an absolute directory path",
            ));
        }
        let clean_path = clean_path_str(raw_path);
        let clean_path_ref = Path::new(&clean_path);
        match tokio::fs::metadata(clean_path_ref).await {
            Ok(m) if m.is_dir() => {}
            _ => {
                return Err(AppError::invalid(
                    "local_path",
                    "directory does not exist or is not accessible",
                ));
            }
        }

        let name = {
            let trimmed = input.name.trim();
            if trimmed.is_empty() {
                clean_path_ref
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&clean_path)
                    .to_string()
            } else {
                trimmed.to_string()
            }
        };
        let default_branch = {
            let trimmed = input.default_branch.trim();
            if trimmed.is_empty() {
                detect_default_branch(clean_path_ref).await
            } else {
                trimmed.to_string()
            }
        };
        let (branch, commit) = git_head_info(clean_path_ref).await;

        let (id, last_indexed_at): (Uuid, Option<DateTime<Utc>>) = sqlx::query_as(
            "INSERT INTO codegraph_watched_repos (workspace_id, user_id, name, local_path, default_branch, last_commit) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (workspace_id, user_id, local_path) \
             DO UPDATE SET name = EXCLUDED.name, default_branch = EXCLUDED.default_branch, \
                           last_commit = EXCLUDED.last_commit, updated_at = now() \
             RETURNING id, last_indexed_at",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(&name)
        .bind(&clean_path)
        .bind(&default_branch)
        .bind(&commit)
        .fetch_one(pool)
        .await
        .map_err(AppError::internal)?;

        Ok(WatchedRepo {
            id: id.to_string(),
            source: REPO_SOURCE_WATCHED.to_string(),
            name,
            local_path: clean_path,
            default_branch,
            current_branch: branch,
            commit,
            file_count: 0,
            symbol_count: 0,
            last_indexed_at,
        })
    }

    /// Deletes a watched local repository by ID.
    pub async fn delete_repo(&self, ws_id: Uuid, user_id: Uuid, id: Uuid) -> Result<(), AppError> {
        let Some(pool) = &self.pool else {
            return Err(AppError::conflict(
                "codegraph repository storage is unavailable",
            ));
        };
        let res = sqlx::query(
            "DELETE FROM codegraph_watched_repos WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws_id)
        .bind(user_id)
        .execute(pool)
        .await
        .map_err(AppError::internal)?;

        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// Resolves `repo_key` (watched repo UUID, `"workspace"`, name, path, or empty
    /// for first available) and returns the live commit-cached + dirty-overlaid [`Index`].
    pub async fn resolve_index(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        repo_key: &str,
    ) -> Result<(Arc<Index>, WatchedRepo), AppError> {
        let repos = self.list_repos(ws_id, user_id).await?;
        if repos.is_empty() {
            return Err(AppError::conflict(
                "no local repositories available; add a local repo path in CodeGraph Explorer",
            ));
        }
        let key = repo_key.trim();
        let mut chosen = if key.is_empty() {
            repos.into_iter().next().ok_or_else(|| {
                AppError::conflict(
                    "no local repositories available; add a local repo path in CodeGraph Explorer",
                )
            })?
        } else {
            let key_clean = clean_path_str(key);
            repos
                .into_iter()
                .find(|r| {
                    r.id == key
                        || r.name.eq_ignore_ascii_case(key)
                        || clean_path_str(&r.local_path) == key_clean
                })
                .ok_or_else(AppError::not_found)?
        };

        let repo_path = PathBuf::from(&chosen.local_path);
        let (branch, commit) = git_head_info(&repo_path).await;
        if !branch.is_empty() {
            chosen.current_branch = branch;
        }
        if !commit.is_empty() {
            chosen.commit = commit.clone();
        }
        let (dirty, deleted) = git_dirty_files(&repo_path).await;

        let cache = Arc::clone(&self.cache);
        let repo_key_str = chosen.local_path.clone();
        let root_for_task = repo_path.clone();
        let commit_for_task = commit.clone();
        let repo_name = chosen.name.clone();

        let idx = tokio::task::spawn_blocking(move || -> io::Result<Arc<Index>> {
            if !commit_for_task.is_empty() {
                let (idx, _) = cache.resolve_dir(
                    &repo_key_str,
                    &root_for_task,
                    &commit_for_task,
                    &dirty,
                    &deleted,
                )?;
                Ok(idx)
            } else {
                let built = Index::build_from_dir(&root_for_task, "working-tree")?;
                Ok(Arc::new(built))
            }
        })
        .await
        .map_err(|e| AppError::internal(io::Error::other(format!("index {repo_name}: {e}"))))?
        .map_err(|e| AppError::internal(io::Error::other(format!("index {repo_name}: {e}"))))?;

        let now = Utc::now();
        chosen.file_count = idx.file_count();
        chosen.symbol_count = idx.symbol_count();
        chosen.last_indexed_at = Some(now);

        if chosen.source == REPO_SOURCE_WATCHED
            && let Some(pool) = &self.pool
            && let Ok(id) = Uuid::parse_str(&chosen.id)
        {
            let _ = sqlx::query(
                "UPDATE codegraph_watched_repos \
                 SET last_commit = $1, last_indexed_at = $2, updated_at = now() \
                 WHERE id = $3 AND workspace_id = $4 AND user_id = $5",
            )
            .bind(&chosen.commit)
            .bind(now)
            .bind(id)
            .bind(ws_id)
            .bind(user_id)
            .execute(pool)
            .await;
        }

        Ok((idx, chosen))
    }

    // -----------------------------------------------------------------------
    // 5 high-level Explorer query methods (used by both vesper-http & vesper-mcp)

    /// 1. Interactive Package Dependency & Circular Dependency Graph.
    pub async fn packages(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        repo_key: &str,
        prefix: &str,
    ) -> Result<(WatchedRepo, PackageGraphResult), AppError> {
        let (idx, repo) = self.resolve_index(ws_id, user_id, repo_key).await?;
        let graph = idx.package_graph(prefix);
        Ok((repo, graph))
    }

    /// Alias matching the MCP tool name `codegraph_package_deps`.
    pub async fn package_deps(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        repo_key: &str,
        prefix: &str,
    ) -> Result<(WatchedRepo, PackageGraphResult), AppError> {
        self.packages(ws_id, user_id, repo_key, prefix).await
    }

    /// 2. Transitive Blast-Radius Analysis (by `changed_files`, `symbol`, or live `git_base` diff).
    pub async fn blast_radius(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        req: ExplorerBlastRadiusRequest,
    ) -> Result<(WatchedRepo, BlastRadiusResult), AppError> {
        let (idx, repo) = self.resolve_index(ws_id, user_id, &req.repo).await?;
        let mut changed = req.changed_files;
        if changed.is_empty() && req.symbol.trim().is_empty() {
            let base = if req.git_base.trim().is_empty() {
                repo.default_branch.as_str()
            } else {
                req.git_base.trim()
            };
            changed = git_changed_files(Path::new(&repo.local_path), base).await?;
        }
        let res = idx.blast_radius(&BlastRadiusRequest {
            changed_files: changed,
            symbol: req.symbol,
            container: req.container,
            max_depth: req.max_depth,
        });
        Ok((repo, res))
    }

    /// 3. Dead Exported Symbols Scanner.
    pub async fn dead_symbols(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        repo_key: &str,
        req: DeadSymbolsRequest,
    ) -> Result<(WatchedRepo, DeadSymbolsResult), AppError> {
        let (idx, repo) = self.resolve_index(ws_id, user_id, repo_key).await?;
        let res = idx.dead_symbols(&req);
        Ok((repo, res))
    }

    /// 4. Structural Symbol Search.
    pub async fn symbols(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        repo_key: &str,
        req: SymbolsQuery,
    ) -> Result<(WatchedRepo, SymbolsResult), AppError> {
        let (idx, repo) = self.resolve_index(ws_id, user_id, repo_key).await?;
        let res = idx.query_symbols(&req);
        Ok((repo, res))
    }

    /// 5. Symbol Definition + Members + Implementers + File-Grouped Callers Tree.
    pub async fn definition(
        &self,
        ws_id: Uuid,
        user_id: Uuid,
        repo_key: &str,
        symbol: &str,
        container: &str,
        path_hint: &str,
    ) -> Result<(WatchedRepo, SymbolTreeResult), AppError> {
        let sym = symbol.trim();
        if sym.is_empty() {
            return Err(AppError::invalid("symbol", "is required"));
        }
        let (idx, repo) = self.resolve_index(ws_id, user_id, repo_key).await?;
        let tree = idx.symbol_tree(sym, container, path_hint);
        Ok((repo, tree))
    }

    async fn detect_workspace_repo(&self) -> Option<WatchedRepo> {
        let root = match &self.default_repo_path {
            Some(p) if !p.as_os_str().is_empty() => p.clone(),
            _ => {
                let cwd = std::env::current_dir().ok()?;
                let top = run_git(&cwd, &["rev-parse", "--show-toplevel"])
                    .await
                    .ok()?;
                let trimmed = top.trim();
                if trimmed.is_empty() {
                    return None;
                }
                PathBuf::from(trimmed)
            }
        };
        let meta = tokio::fs::metadata(&root).await.ok()?;
        if !meta.is_dir() {
            return None;
        }
        let (branch, commit) = git_head_info(&root).await;
        let default_branch = detect_default_branch(&root).await;
        let clean = clean_path_str(&root.to_string_lossy());
        let name = root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&clean)
            .to_string();
        Some(WatchedRepo {
            id: REPO_SOURCE_WORKSPACE.to_string(),
            source: REPO_SOURCE_WORKSPACE.to_string(),
            name,
            local_path: clean,
            default_branch,
            current_branch: branch,
            commit,
            file_count: 0,
            symbol_count: 0,
            last_indexed_at: None,
        })
    }
}

/// Returns deduplicated changed source paths between `base_ref` and `HEAD`
/// combined with current working-tree modifications (Go `codegraph.GitChangedFiles`).
pub async fn git_changed_files(repo_path: &Path, base_ref: &str) -> Result<Vec<String>, AppError> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut add = |p: &str| {
        let norm = normalize_rel_path(p);
        if norm.is_empty() || !supported_file(&norm) {
            return;
        }
        if seen.insert(norm.clone()) {
            out.push(norm);
        }
    };

    let base = base_ref.trim();
    if !base.is_empty() {
        if base.starts_with('-') {
            return Err(AppError::invalid("git_base", "invalid git ref"));
        }
        let three_dot = format!("{base}...HEAD");
        if let Ok(raw) = run_git(repo_path, &["diff", "--name-only", &three_dot]).await {
            for line in raw.lines() {
                add(line);
            }
        } else if let Ok(raw) = run_git(repo_path, &["diff", "--name-only", base]).await {
            for line in raw.lines() {
                add(line);
            }
        }
    }

    let (dirty, _) = git_dirty_files(repo_path).await;
    for p in dirty {
        add(&p);
    }
    Ok(out)
}

async fn git_head_info(dir: &Path) -> (String, String) {
    let Ok(c) = run_git(dir, &["rev-parse", "HEAD"]).await else {
        return (String::new(), String::new());
    };
    let mut commit = c.trim().to_string();
    if commit.len() > 12 {
        commit.truncate(12);
    }
    let branch = run_git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .map(|b| b.trim().to_string())
        .unwrap_or_default();
    (branch, commit)
}

async fn detect_default_branch(dir: &Path) -> String {
    if let Ok(out) = run_git(
        dir,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
    {
        let trimmed = out.trim();
        let s = trimmed.strip_prefix("origin/").unwrap_or(trimmed).trim();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    for cand in ["main", "master"] {
        if run_git(dir, &["rev-parse", "--verify", "--quiet", cand])
            .await
            .is_ok()
        {
            return cand.to_string();
        }
    }
    "main".to_string()
}

async fn git_dirty_files(dir: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(raw) = run_git(dir, &["status", "--porcelain"]).await else {
        return (Vec::new(), Vec::new());
    };
    let mut dirty = Vec::new();
    let mut deleted = Vec::new();
    for line in raw.lines() {
        if line.len() < 4 {
            continue;
        }
        let xy = &line[..2];
        let mut path_part = line[3..].trim();
        if let Some(idx) = path_part.find(" -> ") {
            path_part = path_part[idx + 4..].trim();
        }
        path_part = path_part.trim_matches('"');
        if path_part.is_empty() || !supported_file(path_part) {
            continue;
        }
        if xy.contains('D') {
            deleted.push(path_part.to_string());
        } else {
            dirty.push(path_part.to_string());
        }
    }
    (dirty, deleted)
}

async fn run_git(dir: &Path, args: &[&str]) -> io::Result<String> {
    let fut = tokio::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output();
    let out = tokio::time::timeout(GIT_TIMEOUT, fut)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "git command timed out"))??;
    if !out.status.success() {
        return Err(io::Error::other(format!("git exited {}", out.status)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn clean_path_str(raw: &str) -> String {
    let mut out = PathBuf::new();
    for comp in Path::new(raw).components() {
        out.push(comp);
    }
    out.to_string_lossy().into_owned()
}
