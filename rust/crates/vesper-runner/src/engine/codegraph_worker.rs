//! The in-turn code graph worker: claims queued `codegraph_queries` for a
//! running turn, resolves the commit-cached symbol index (with live dirty
//! working-tree overlay), runs local or sandboxed symbol-enriched grep, and
//! writes structured JSON results back to Postgres.
//!
//! Port of `server/internal/runner/codegraph_worker.go`.
//!
//! The `codegraph` package (tree-sitter/parser index, symbol queries, vector
//! cache, and embedder) is not ported into `vesper-runner` yet (`rust/vesper-codegraph`
//! is the standalone CLI sidecar binary). It joins through the narrow
//! [`CodeGraphEngine`] and [`CodeGraphIndex`] stand-in traits via
//! [`Runner::code_graph`]. Without one configured, index-backed queries
//! (`symbols`, `definition`, `callers`, `search`) fail as unconfigured, while
//! `grep` still runs and ranks/groups matches without enclosing symbols.
//!
//! All worker orchestration, commit-cache/overlay control flow
//! ([`resolve_code_graph_with_fetchers`]), path normalization, supported
//! extension filtering, `git cat-file --batch` parsing, local & guest-exec git
//! status/file/blob fetchers, ripgrep invocation & JSON parsing, fallback
//! directory scan, and grep enrichment/classification/grouping live here.

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::future::BoxFuture;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::gocompat::{go_quote, is_false, is_zero_f64};

use super::backend::sub_dir;
use super::execution::{Ctx, control};
use super::runner::StopFn;
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::ws_id;
use super::subagent_worktree::last_lines;
use crate::chatmodels::subscription::go_path_clean;
use crate::store::codegraph_queries::{
    CodegraphQuery, cancel_pending_code_graph_queries_for_run, claim_next_code_graph_query,
    complete_code_graph_query, fail_code_graph_query,
};

/// How often an idle code-graph worker polls for queued queries.
pub const CODE_GRAPH_WORKER_POLL: Duration = Duration::from_millis(20);
/// Per-query execution timeout (Go `codeGraphQueryTimeout`).
pub const CODE_GRAPH_QUERY_TIMEOUT: Duration = Duration::from_secs(25);

/// Maximum single source file size indexed (512 KiB; Go `codegraph.MaxFileSize`).
pub const MAX_FILE_SIZE: usize = 512 * 1024;
/// Maximum number of files read in a directory walk (Go `codegraph.MaxFiles`).
pub const MAX_FILES: usize = 8000;
/// Default bounded LRU capacity for commit indexes (Go `codegraph.DefaultCacheEntries`).
pub const DEFAULT_CACHE_ENTRIES: usize = 16;
/// Raw line match cap before ranking and grouping (Go `codegraph.DefaultMaxRawGrepHits`).
pub const DEFAULT_MAX_RAW_GREP_HITS: usize = 2000;

const DEFAULT_GREP_LIMIT: usize = 50;
const MAX_GREP_LIMIT: usize = 200;
const MAX_SNIPPET_CHARS: usize = 180;

/// File categories used to rank grep and search results (production code first).
pub const FILE_CATEGORY_CODE: &str = "code";
pub const FILE_CATEGORY_CONFIG: &str = "config";
pub const FILE_CATEGORY_DOC: &str = "doc";
pub const FILE_CATEGORY_TEST: &str = "test";
pub const FILE_CATEGORY_GENERATED: &str = "generated";

/// Directory names ignored when walking or indexing repositories.
pub const IGNORED_DIRS: &[&str] = &[
    "vendor",
    "node_modules",
    ".git",
    "dist",
    "build",
    ".build",
    ".vesper-run",
    ".lazyagents",
    "third_party",
    "target",
    "__pycache__",
    ".venv",
    ".gradle",
];

/// Negative glob exclusions passed to ripgrep after any positive user glob.
pub const RIPGREP_IGNORED_GLOBS: &[&str] = &[
    "!vendor/**",
    "!node_modules/**",
    "!.git/**",
    "!dist/**",
    "!build/**",
    "!.build/**",
    "!.vesper-run/**",
    "!.lazyagents/**",
    "!third_party/**",
    "!target/**",
    "!__pycache__/**",
    "!.venv/**",
    "!.gradle/**",
];

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn is_ignored_dir(name: &str) -> bool {
    IGNORED_DIRS.contains(&name)
}

// ---------------------------------------------------------------------------
// Wire / engine types matching Go `server/internal/codegraph`

/// Repository-relative path and raw file contents (Go `codegraph.FileEntry`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub content: Vec<u8>,
}

/// Structural declaration in source code (Go `codegraph.Symbol`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    pub file: String,
    pub line: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub end_line: usize,
    pub exported: bool,
    pub language: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implements: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<String>,
}

/// Call site, type reference, or conformance (Go `codegraph.Reference`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    pub file: String,
    pub line: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub caller: String,
    pub kind: String,
    pub snippet: String,
}

/// Go `codegraph.SymbolsQuery`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolsQuery {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path_prefix: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub exported_only: bool,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub limit: usize,
}

/// Go `codegraph.SymbolsResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolsResult {
    pub commit: String,
    pub dirty_files: usize,
    pub cache_hit: bool,
    pub total: usize,
    pub symbols: Vec<Symbol>,
}

/// Go `codegraph.DefinitionQuery`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefinitionQuery {
    #[serde(default)]
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path_hint: String,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub limit: usize,
}

/// Go `codegraph.DefinitionDetail`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefinitionDetail {
    #[serde(flatten)]
    pub symbol: Symbol,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<Symbol>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implementers: Vec<Symbol>,
}

/// Go `codegraph.DefinitionResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefinitionResult {
    pub commit: String,
    pub definitions: Vec<DefinitionDetail>,
}

/// Go `codegraph.CallersQuery`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallersQuery {
    #[serde(default)]
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path_prefix: String,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub limit: usize,
}

/// Go `codegraph.CallersResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallersResult {
    pub commit: String,
    pub total: usize,
    pub references: Vec<Reference>,
}

/// Go `codegraph.SearchQuery`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub query: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path_prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_tests: Option<bool>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub limit: usize,
}

/// Go `codegraph.SearchHit`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    #[serde(flatten)]
    pub symbol: Symbol,
    pub category: String,
    pub score: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub lexical_score: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub semantic_score: f64,
    pub match_reason: String,
}

/// Go `codegraph.SearchResult`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub commit: String,
    pub dirty_files: usize,
    pub cache_hit: bool,
    pub model: String,
    pub total: usize,
    pub results: Vec<SearchHit>,
}

/// Go `codegraph.GrepQuery`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrepQuery {
    #[serde(default)]
    pub pattern: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub literal: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub case_insensitive: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub glob: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_tests: Option<bool>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub limit: usize,
}

/// Tightest declaration surrounding a grep match (Go `codegraph.EnclosingSymbolRef`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnclosingSymbolRef {
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    pub line: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub end_line: usize,
}

/// One matching line inside a [`GrepGroup`] (Go `codegraph.GrepLineHit`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrepLineHit {
    pub line: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub column: usize,
    pub snippet: String,
}

/// Matching lines sharing a file and enclosing symbol (Go `codegraph.GrepGroup`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrepGroup {
    pub file: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<EnclosingSymbolRef>,
    pub matches: Vec<GrepLineHit>,
}

/// Symbol-enriched, ranked, and grouped grep results (Go `codegraph.GrepResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrepResult {
    pub commit: String,
    pub dirty_files: usize,
    pub engine: String,
    pub total: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    pub file_count: usize,
    pub groups: Vec<GrepGroup>,
}

/// Unenriched line match from ripgrep, sidecar, or fallback scanner (Go `codegraph.RawGrepHit`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawGrepHit {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

/// Parsed output of the combined sandboxed git-status + grep exec script.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrepExecOutput {
    pub commit: String,
    pub status_out: String,
    pub engine: String,
    pub grep_raw: String,
    pub grep_err: String,
}

// ---------------------------------------------------------------------------
// Stand-in traits for the unported `codegraph` package

/// An immutable repository snapshot index (Go `*codegraph.Index`).
pub trait CodeGraphIndex: Send + Sync {
    fn commit(&self) -> &str;
    fn dirty_files(&self) -> usize;
    /// Returns a copy reporting `dirty_files` (used for uncached working-tree builds).
    fn with_dirty_files(&self, dirty_files: usize) -> Arc<dyn CodeGraphIndex>;
    /// Returns a new index overlaying `dirty` files and removing `deleted` paths.
    fn overlay(&self, dirty: &[FileEntry], deleted: &[String]) -> Arc<dyn CodeGraphIndex>;
    fn query_symbols(&self, q: &SymbolsQuery) -> SymbolsResult;
    fn query_definition(&self, q: &DefinitionQuery) -> DefinitionResult;
    fn query_callers(&self, q: &CallersQuery) -> CallersResult;
    fn query_search<'a>(&'a self, ctx: &'a Ctx, q: &'a SearchQuery) -> BoxFuture<'a, SearchResult>;
    /// Optional synchronous search entry point so callers with an `Arc<dyn CodeGraphIndex>`
    /// can offload CPU-bound search work via `tokio::task::spawn_blocking`.
    fn query_search_blocking(&self, _q: &SearchQuery) -> Option<SearchResult> {
        None
    }
    /// Tightest non-package declaration enclosing `line` (1-based) in `file`.
    fn enclosing_symbol(&self, _file: &str, _line: usize) -> Option<EnclosingSymbolRef> {
        None
    }
    /// Whether `rel_path` has a language extension supported by the code-graph parser.
    fn supported_file(&self, _rel_path: &str) -> bool {
        false
    }
    /// Transitive affected test file paths within `max_depth` hops of `changed_files`.
    fn affected_tests(&self, _changed_files: &[String], _max_depth: usize) -> Vec<String> {
        Vec::new()
    }
}

/// Stand-in for Go's `codegraph` package (`BuildFromFiles`, optional sidecar
/// grep, and grep enrichment) plugged into [`Runner::code_graph`].
pub trait CodeGraphEngine: Send + Sync {
    fn build_from_files(&self, commit: &str, files: &[FileEntry]) -> Arc<dyn CodeGraphIndex>;

    /// Optional native sidecar grep hook (Go `codegraph.GrepDirSidecar`).
    /// Returns `None` when no sidecar is available, falling back to `rg` / scan.
    fn grep_dir_sidecar(
        &self,
        _root: &Path,
        _q: &GrepQuery,
        _max_raw: usize,
    ) -> Option<Result<(Vec<RawGrepHit>, bool), String>> {
        None
    }

    /// Enriches, ranks, and groups raw grep hits (Go `codegraph.EnrichGrepHits`).
    fn enrich_grep_hits(
        &self,
        idx: Option<&dyn CodeGraphIndex>,
        engine: &str,
        q: &GrepQuery,
        hits: &[RawGrepHit],
        raw_truncated: bool,
    ) -> GrepResult {
        enrich_grep_hits(idx, engine, q, hits, raw_truncated)
    }
}

// ---------------------------------------------------------------------------
// Bounded commit-keyed LRU cache (Go `codegraph.Cache`)

/// Canonical cache key for a repository and commit SHA (Go `codegraph.CacheKey`).
pub fn cache_key(repo_key: &str, commit: &str) -> String {
    format!("{repo_key}@{commit}")
}

struct LruCacheInner {
    max_entries: usize,
    /// Keys ordered from most-recently used (front) to least-recently used (back).
    order: Vec<String>,
    items: HashMap<String, Arc<dyn CodeGraphIndex>>,
    /// Latest dirty working-tree overlay per base `repo_key@commit`, keyed by
    /// SHA-256 fingerprint of sorted dirty contents and deleted paths.
    overlays: HashMap<String, ([u8; 32], Arc<dyn CodeGraphIndex>)>,
}

/// Bounded, thread-safe LRU cache of base commit indexes keyed by
/// `repo_key@commit` (Go `codegraph.Cache`).
pub struct CodeGraphCache {
    inner: Mutex<LruCacheInner>,
}

impl Default for CodeGraphCache {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_ENTRIES)
    }
}

impl CodeGraphCache {
    pub fn new(max_entries: usize) -> Self {
        let cap = if max_entries == 0 {
            DEFAULT_CACHE_ENTRIES
        } else {
            max_entries
        };
        Self {
            inner: Mutex::new(LruCacheInner {
                max_entries: cap,
                order: Vec::with_capacity(cap),
                items: HashMap::with_capacity(cap),
                overlays: HashMap::with_capacity(cap),
            }),
        }
    }

    pub fn get(&self, key: &str) -> Option<Arc<dyn CodeGraphIndex>> {
        if key.is_empty() {
            return None;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let idx = inner.items.get(key).cloned()?;
        if let Some(pos) = inner.order.iter().position(|k| k == key) {
            let k = inner.order.remove(pos);
            inner.order.insert(0, k);
        }
        Some(idx)
    }

    pub fn put(&self, key: &str, idx: Arc<dyn CodeGraphIndex>) {
        if key.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.overlays.remove(key);
        if let Some(pos) = inner.order.iter().position(|k| k == key) {
            let k = inner.order.remove(pos);
            inner.order.insert(0, k);
            inner.items.insert(key.to_string(), idx);
            return;
        }
        inner.order.insert(0, key.to_string());
        inner.items.insert(key.to_string(), idx);
        while inner.order.len() > inner.max_entries {
            if let Some(oldest) = inner.order.pop() {
                inner.items.remove(&oldest);
                inner.overlays.remove(&oldest);
            }
        }
    }

    pub fn get_overlay(
        &self,
        key: &str,
        fingerprint: &[u8; 32],
    ) -> Option<Arc<dyn CodeGraphIndex>> {
        if key.is_empty() {
            return None;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (fp, idx) = inner.overlays.get(key)?;
        if fp == fingerprint {
            Some(Arc::clone(idx))
        } else {
            None
        }
    }

    pub fn put_overlay(&self, key: &str, fingerprint: [u8; 32], idx: Arc<dyn CodeGraphIndex>) {
        if key.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.items.contains_key(key) {
            inner.overlays.insert(key.to_string(), (fingerprint, idx));
        }
    }
}

fn overlay_fingerprint(dirty: &[FileEntry], deleted: &[String]) -> [u8; 32] {
    let mut dirty_sorted: Vec<(&str, &[u8])> = dirty
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_slice()))
        .collect();
    dirty_sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));

    let mut deleted_sorted: Vec<&str> = deleted.iter().map(String::as_str).collect();
    deleted_sorted.sort_unstable();

    let mut hasher = Sha256::new();
    hasher.update(b"dirty:");
    hasher.update((dirty_sorted.len() as u64).to_le_bytes());
    for (path, content) in dirty_sorted {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update((content.len() as u64).to_le_bytes());
        hasher.update(content);
    }
    hasher.update(b"deleted:");
    hasher.update((deleted_sorted.len() as u64).to_le_bytes());
    for path in deleted_sorted {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
    }
    hasher.finalize().into()
}

// ---------------------------------------------------------------------------
// File/commit fetchers for `resolve_code_graph_with_fetchers`

/// Pluggable file and git-HEAD blob fetcher (Go `codeGraphFetchers`).
pub trait CodeGraphFetcher: Send + Sync {
    fn read_all<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<Vec<FileEntry>, String>>;

    fn has_read_files(&self) -> bool {
        false
    }

    fn read_files<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _paths: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn has_read_head(&self) -> bool {
        false
    }

    fn read_head<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _commit: &'a str,
        _paths: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        Box::pin(async { Err("read_head unavailable".to_string()) })
    }
}

struct LocalFetcher {
    root: PathBuf,
}

impl CodeGraphFetcher for LocalFetcher {
    fn read_all<'a>(&'a self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        let root = self.root.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || read_dir_files(&root))
                .await
                .map_err(|e| format!("read dir files task: {e}"))?
                .map_err(|e| e.to_string())
        })
    }

    fn has_read_files(&self) -> bool {
        true
    }

    fn read_files<'a>(
        &'a self,
        _ctx: &'a Ctx,
        paths: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        let root = self.root.clone();
        let paths = paths.to_vec();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || read_code_graph_files_local(&root, &paths))
                .await
                .map_err(|e| format!("read local files task: {e}"))
        })
    }

    fn has_read_head(&self) -> bool {
        true
    }

    fn read_head<'a>(
        &'a self,
        ctx: &'a Ctx,
        commit: &'a str,
        paths: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        Box::pin(read_commit_blobs_local(ctx, &self.root, commit, paths))
    }
}

struct ExecFetcher<'r> {
    runner: &'r Runner,
    ws: &'r str,
    dir: &'r str,
    env: &'r HashMap<String, String>,
}

impl CodeGraphFetcher for ExecFetcher<'_> {
    fn read_all<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        Box::pin(
            self.runner
                .read_all_code_graph_files_exec(ctx, self.ws, self.dir, self.env),
        )
    }

    fn has_read_files(&self) -> bool {
        true
    }

    fn read_files<'a>(
        &'a self,
        ctx: &'a Ctx,
        paths: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        Box::pin(
            self.runner
                .read_code_graph_files_exec(ctx, self.ws, self.dir, paths, self.env),
        )
    }

    fn has_read_head(&self) -> bool {
        true
    }

    fn read_head<'a>(
        &'a self,
        ctx: &'a Ctx,
        commit: &'a str,
        paths: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        Box::pin(
            self.runner
                .read_commit_blobs_exec(ctx, self.ws, self.dir, commit, paths, self.env),
        )
    }
}

// ---------------------------------------------------------------------------
// Runner worker & dispatch

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn decode_job_params<T: Default + serde::de::DeserializeOwned>(
    v: &serde_json::Value,
) -> Result<T, serde_json::Error> {
    if v.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(v.clone())
}

impl Runner {
    /// Claims queued `codegraph_queries` for the running turn, resolves the
    /// commit-cached symbol index (with live dirty working-tree overlay), and
    /// writes structured results back to Postgres. Its stop cancels remaining
    /// queued/running queries for the run.
    pub async fn start_code_graph_worker(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        env: &HashMap<String, String>,
        dir: &str,
    ) -> StopFn {
        let wctx = ctx.child();
        let handle = {
            let (r, wctx, c, env, dir) = (
                Arc::clone(self),
                wctx.clone(),
                c.clone(),
                env.clone(),
                dir.to_string(),
            );
            tokio::spawn(async move {
                loop {
                    if wctx.is_cancelled() {
                        return;
                    }
                    let claimed = tokio::select! {
                        j = claim_next_code_graph_query(&r.pool, c.run.id) => j,
                        () = wctx.cancel.cancelled() => return,
                    };
                    match claimed {
                        Ok(Some(job)) => r.run_code_graph_query(&wctx, &c, job, &env, &dir).await,
                        other => {
                            if let Err(err) = other
                                && !wctx.is_cancelled()
                            {
                                tracing::warn!(run = %c.run.id, %err, "claim codegraph query");
                            }
                            if wctx.is_cancelled() {
                                return;
                            }
                            tokio::select! {
                                () = wctx.cancel.cancelled() => return,
                                () = tokio::time::sleep(CODE_GRAPH_WORKER_POLL) => {}
                            }
                        }
                    }
                }
            })
        };

        let (r, run_id) = (Arc::clone(self), c.run.id);
        StopFn::new(move || {
            Box::pin(async move {
                wctx.cancel.cancel();
                let _ = handle.await;
                let fresh = Ctx::new(CancellationToken::new());
                if let Err(err) = control(
                    &fresh,
                    cancel_pending_code_graph_queries_for_run(&r.pool, "parent turn ended", run_id),
                )
                .await
                {
                    tracing::warn!(run = %run_id, %err, "cancel pending codegraph queries");
                }
            })
        })
    }

    async fn run_code_graph_query(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        job: CodegraphQuery,
        env: &HashMap<String, String>,
        dir: &str,
    ) {
        let qctx = ctx.child();
        let cancel_guard = CancelOnDrop(qctx.cancel.clone());
        let outcome = tokio::time::timeout(
            CODE_GRAPH_QUERY_TIMEOUT,
            self.dispatch_code_graph_query(&qctx, c, &job, env, dir),
        )
        .await;
        drop(cancel_guard);

        // Finalize with a fresh timeout at write time: cold index builds or
        // large greps can exceed CONTROL_TIMEOUT (3s), so an entry-scoped
        // context would expire before the DB write and leave codegraph_queries
        // stuck in 'running'.
        let result = match outcome {
            Ok(Ok(val)) => val,
            Ok(Err(msg)) => {
                self.fail_code_graph_query_row(job.id, &msg).await;
                return;
            }
            Err(_) => {
                self.fail_code_graph_query_row(job.id, "context deadline exceeded")
                    .await;
                return;
            }
        };

        let fresh = Ctx::new(CancellationToken::new());
        if let Err(err) = control(
            &fresh,
            complete_code_graph_query(&self.pool, &result, job.id),
        )
        .await
        {
            tracing::warn!(query = %job.id, %err, "complete codegraph query");
        }
    }

    async fn fail_code_graph_query_row(&self, query_id: Uuid, msg: &str) {
        let fresh = Ctx::new(CancellationToken::new());
        if let Err(err) = control(&fresh, fail_code_graph_query(&self.pool, msg, query_id)).await {
            tracing::warn!(query = %query_id, %err, "fail codegraph query");
        }
    }

    async fn dispatch_code_graph_query(
        &self,
        qctx: &Ctx,
        c: &RunCtx,
        job: &CodegraphQuery,
        env: &HashMap<String, String>,
        dir: &str,
    ) -> Result<serde_json::Value, String> {
        let ws = ws_id(&c.run);
        match job.op.as_str() {
            "grep" => {
                let params: GrepQuery = decode_job_params(&job.params)
                    .map_err(|e| format!("invalid grep params: {e}"))?;
                let res = self
                    .run_code_graph_grep(qctx, &ws, dir, &params, env)
                    .await?;
                serde_json::to_value(res).map_err(|e| format!("marshal codegraph result: {e}"))
            }
            "symbols" | "definition" | "callers" | "search" => {
                let (idx, cache_hit) = self.resolve_code_graph_index(qctx, &ws, dir, env).await?;
                match job.op.as_str() {
                    "symbols" => {
                        let params: SymbolsQuery = decode_job_params(&job.params)
                            .map_err(|e| format!("invalid symbols params: {e}"))?;
                        let idx_clone = Arc::clone(&idx);
                        let mut res =
                            tokio::task::spawn_blocking(move || idx_clone.query_symbols(&params))
                                .await
                                .map_err(|e| format!("codegraph symbols task failed: {e}"))?;
                        res.cache_hit = cache_hit;
                        serde_json::to_value(res)
                            .map_err(|e| format!("marshal codegraph result: {e}"))
                    }
                    "definition" => {
                        let params: DefinitionQuery = decode_job_params(&job.params)
                            .map_err(|e| format!("invalid definition params: {e}"))?;
                        let idx_clone = Arc::clone(&idx);
                        let res = tokio::task::spawn_blocking(move || {
                            idx_clone.query_definition(&params)
                        })
                        .await
                        .map_err(|e| format!("codegraph definition task failed: {e}"))?;
                        serde_json::to_value(res)
                            .map_err(|e| format!("marshal codegraph result: {e}"))
                    }
                    "callers" => {
                        let params: CallersQuery = decode_job_params(&job.params)
                            .map_err(|e| format!("invalid callers params: {e}"))?;
                        let idx_clone = Arc::clone(&idx);
                        let res =
                            tokio::task::spawn_blocking(move || idx_clone.query_callers(&params))
                                .await
                                .map_err(|e| format!("codegraph callers task failed: {e}"))?;
                        serde_json::to_value(res)
                            .map_err(|e| format!("marshal codegraph result: {e}"))
                    }
                    "search" => {
                        let params: SearchQuery = decode_job_params(&job.params)
                            .map_err(|e| format!("invalid search params: {e}"))?;
                        let idx_clone = Arc::clone(&idx);
                        let params_clone = params.clone();
                        let blocking = tokio::task::spawn_blocking(move || {
                            idx_clone.query_search_blocking(&params_clone)
                        })
                        .await
                        .map_err(|e| format!("codegraph search task failed: {e}"))?;
                        let mut res = match blocking {
                            Some(r) => r,
                            None => idx.query_search(qctx, &params).await,
                        };
                        res.cache_hit = cache_hit;
                        serde_json::to_value(res)
                            .map_err(|e| format!("marshal codegraph result: {e}"))
                    }
                    _ => Err(format!("unknown codegraph op {:?}", job.op)),
                }
            }
            other => Err(format!("unknown codegraph op {other:?}")),
        }
    }

    /// Resolves the effective symbol index for `ws`/`dir`, using host-local
    /// reads on non-isolating backends (Fake) and guest `exec_in` scripts on
    /// sandboxed backends (MicroVM).
    pub async fn resolve_code_graph_index(
        &self,
        ctx: &Ctx,
        ws: &str,
        dir: &str,
        env: &HashMap<String, String>,
    ) -> Result<(Arc<dyn CodeGraphIndex>, bool), String> {
        let Some(engine) = self.code_graph.as_ref().map(Arc::clone) else {
            return Err("codegraph engine not configured".to_string());
        };
        let repo_key = format!("{ws}:{dir}");

        if !self.backend.isolates() {
            let mut root = PathBuf::from(self.backend.workspace_dir(ws));
            if !dir.is_empty() {
                root = sub_dir(&root, dir).map_err(|e| e.to_string())?;
            }
            let (commit, dirty, deleted) = git_state_local(ctx, &root).await;
            let fetcher = LocalFetcher { root };
            return resolve_code_graph_with_engine(
                ctx,
                EngineRef::Shared(engine),
                &self.code_graph_cache,
                &repo_key,
                &commit,
                &dirty,
                &deleted,
                &fetcher,
            )
            .await;
        }

        // Universal fallback for sandboxed backends (e.g. MicroVM without host mount).
        let status_script = "git rev-parse HEAD 2>/dev/null || true\n\
echo \"===STATUS===\"\n\
git -c core.quotepath=false status --porcelain -uall 2>/dev/null || true\n";
        let name = format!("vesper-cg-status-{}", Uuid::new_v4());
        let (out, _code, err) = self
            .exec_in(ctx, ws, dir, &name, status_script, env.clone())
            .await;
        if let Some(err) = err {
            return Err(format!("codegraph git status: {err}"));
        }
        let (commit, status_out) = parse_code_graph_status_output(&out);
        let (dirty, deleted) = parse_git_porcelain_paths(&status_out);

        let fetcher = ExecFetcher {
            runner: self,
            ws,
            dir,
            env,
        };
        resolve_code_graph_with_engine(
            ctx,
            EngineRef::Shared(engine),
            &self.code_graph_cache,
            &repo_key,
            &commit,
            &dirty,
            &deleted,
            &fetcher,
        )
        .await
    }

    async fn read_all_code_graph_files_exec(
        &self,
        ctx: &Ctx,
        ws: &str,
        dir: &str,
        env: &HashMap<String, String>,
    ) -> Result<Vec<FileEntry>, String> {
        const TEMPLATE: &str = r#"python3 - <<'PY'
import base64, os, sys
ignored = {"vendor", "node_modules", ".git", "dist", "build", ".build", ".vesper-run", ".lazyagents", "third_party", "target", "__pycache__", ".venv", ".gradle"}
exts = {".go", ".swift", ".ts", ".tsx", ".js", ".jsx", ".kt", ".kts", ".py", ".rs"}
max_size = __MAX_SIZE__
max_files = __MAX_FILES__
count = 0
for root, dirs, files in os.walk("."):
    dirs[:] = [d for d in dirs if d not in ignored]
    for fn in files:
        if os.path.splitext(fn)[1].lower() not in exts:
            continue
        p = os.path.join(root, fn)
        rel = os.path.relpath(p, ".").replace("\\", "/")
        try:
            st = os.stat(p)
            if st.st_size > max_size:
                continue
            with open(p, "rb") as f:
                data = f.read(max_size + 1)
            if len(data) > max_size:
                continue
        except OSError:
            continue
        sys.stdout.write("FILE " + rel + "\n")
        sys.stdout.write(base64.b64encode(data).decode("ascii") + "\n")
        count += 1
        if count >= max_files:
            sys.exit(0)
PY
"#;
        let script = TEMPLATE
            .replace("__MAX_SIZE__", &MAX_FILE_SIZE.to_string())
            .replace("__MAX_FILES__", &MAX_FILES.to_string());
        let name = format!("vesper-cg-all-{}", Uuid::new_v4());
        let (out, code, err) = self
            .exec_in(ctx, ws, dir, &name, &script, env.clone())
            .await;
        if let Some(err) = err {
            return Err(format!("codegraph read files: {err}"));
        }
        if code != 0 {
            return Err(format!(
                "codegraph read files (exit {code}): {}",
                last_lines(out.trim(), 6)
            ));
        }
        Ok(parse_framed_code_graph_files(&out))
    }

    async fn read_code_graph_files_exec(
        &self,
        ctx: &Ctx,
        ws: &str,
        dir: &str,
        paths: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Vec<FileEntry>, String> {
        const TEMPLATE: &str = r#"python3 - <<'PY'
import base64, json, os, sys
max_size = __MAX_SIZE__
for rel in json.loads(__PATHS_JSON__):
    try:
        st = os.stat(rel)
        if not os.path.isfile(rel) or st.st_size > max_size:
            continue
        with open(rel, "rb") as f:
            data = f.read(max_size + 1)
        if len(data) > max_size:
            continue
    except OSError:
        continue
    sys.stdout.write("FILE " + rel + "\n")
    sys.stdout.write(base64.b64encode(data).decode("ascii") + "\n")
PY
"#;
        let paths_json = serde_json::to_string(paths).unwrap_or_else(|_| "[]".to_string());
        let script = TEMPLATE
            .replace("__MAX_SIZE__", &MAX_FILE_SIZE.to_string())
            .replace("__PATHS_JSON__", &go_quote(&paths_json));
        let name = format!("vesper-cg-dirty-{}", Uuid::new_v4());
        let (out, code, err) = self
            .exec_in(ctx, ws, dir, &name, &script, env.clone())
            .await;
        if let Some(err) = err {
            return Err(format!("codegraph read dirty files: {err}"));
        }
        if code != 0 {
            return Err(format!(
                "codegraph read dirty files (exit {code}): {}",
                last_lines(out.trim(), 6)
            ));
        }
        Ok(parse_framed_code_graph_files(&out))
    }

    async fn read_commit_blobs_exec(
        &self,
        ctx: &Ctx,
        ws: &str,
        dir: &str,
        commit: &str,
        paths: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Vec<FileEntry>, String> {
        if paths.is_empty() || commit.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(Serialize)]
        struct HeadReq<'a> {
            commit: &'a str,
            paths: &'a [String],
        }
        let req_json = serde_json::to_string(&HeadReq { commit, paths })
            .map_err(|e| format!("marshal commit blob request: {e}"))?;
        const TEMPLATE: &str = r#"python3 - <<'PY'
import base64, io, json, subprocess, sys
req = json.loads(__REQ_JSON__)
commit = req["commit"]
paths = req["paths"]
max_size = __MAX_SIZE__
payload = "".join(commit + ":" + p + "\n" for p in paths).encode("utf-8")
proc = subprocess.run(["git", "cat-file", "--batch"], input=payload, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
if proc.returncode != 0:
    sys.stderr.write(proc.stderr.decode("utf-8", "replace"))
    sys.exit(proc.returncode)
buf = io.BytesIO(proc.stdout)
for rel in paths:
    line = buf.readline()
    if not line:
        sys.exit(2)
    header = line.rstrip(b"\r\n").decode("utf-8", "replace")
    if header.endswith(" missing") or header.endswith(" ambiguous") or header.endswith(" invalid"):
        continue
    parts = header.split()
    if len(parts) != 3:
        sys.exit(3)
    obj_type, size = parts[1], int(parts[2])
    data = buf.read(size)
    if len(data) != size:
        sys.exit(4)
    buf.read(1)
    if obj_type != "blob" or size > max_size:
        continue
    sys.stdout.write("FILE " + rel + "\n")
    sys.stdout.write(base64.b64encode(data).decode("ascii") + "\n")
PY
"#;
        let script = TEMPLATE
            .replace("__REQ_JSON__", &go_quote(&req_json))
            .replace("__MAX_SIZE__", &MAX_FILE_SIZE.to_string());
        let name = format!("vesper-cg-head-{}", Uuid::new_v4());
        let (out, code, err) = self
            .exec_in(ctx, ws, dir, &name, &script, env.clone())
            .await;
        if let Some(err) = err {
            return Err(format!("codegraph read commit blobs: {err}"));
        }
        if code != 0 {
            return Err(format!(
                "codegraph read commit blobs (exit {code}): {}",
                last_lines(out.trim(), 6)
            ));
        }
        Ok(parse_framed_code_graph_files(&out))
    }

    /// Runs a symbol-enriched text/regex grep across `ws`/`dir` (Go
    /// `runCodeGraphGrep`).
    pub async fn run_code_graph_grep(
        &self,
        ctx: &Ctx,
        ws: &str,
        dir: &str,
        params: &GrepQuery,
        env: &HashMap<String, String>,
    ) -> Result<GrepResult, String> {
        if params.pattern.trim().is_empty() {
            return Err("pattern is required".to_string());
        }
        if !params.path_prefix.trim().is_empty()
            && normalize_code_graph_path(&params.path_prefix).is_empty()
        {
            return Err("invalid path prefix".to_string());
        }

        if !self.backend.isolates() {
            let mut root = PathBuf::from(self.backend.workspace_dir(ws));
            if !dir.is_empty() {
                root = sub_dir(&root, dir).map_err(|e| e.to_string())?;
            }
            let (hits, truncated, engine_name) =
                run_local_grep(ctx, self.code_graph.as_deref(), &root, params).await?;
            let idx = match self.resolve_code_graph_index(ctx, ws, dir, env).await {
                Ok((idx, _)) => Some(idx),
                Err(err) => {
                    tracing::warn!(%err, "codegraph grep symbol index");
                    None
                }
            };
            return Ok(self.enrich_grep(idx.as_deref(), &engine_name, params, &hits, truncated));
        }

        // Sandboxed backend (e.g. MicroVM): collect git status and rg --json
        // output in a single guest exec so warm-cache grep pays only one round-trip.
        let exec_out = self
            .run_grep_and_status_exec(ctx, ws, dir, params, env)
            .await?;
        if !exec_out.grep_err.is_empty() {
            return Err(exec_out.grep_err);
        }
        let (hits, truncated) =
            parse_ripgrep_json(exec_out.grep_raw.as_bytes(), DEFAULT_MAX_RAW_GREP_HITS);
        let (dirty, deleted) = parse_git_porcelain_paths(&exec_out.status_out);
        let idx = match self.code_graph.as_ref().map(Arc::clone) {
            Some(cg) => {
                let repo_key = format!("{ws}:{dir}");
                let fetcher = ExecFetcher {
                    runner: self,
                    ws,
                    dir,
                    env,
                };
                match resolve_code_graph_with_engine(
                    ctx,
                    EngineRef::Shared(cg),
                    &self.code_graph_cache,
                    &repo_key,
                    &exec_out.commit,
                    &dirty,
                    &deleted,
                    &fetcher,
                )
                .await
                {
                    Ok((idx, _)) => Some(idx),
                    Err(err) => {
                        tracing::warn!(%err, "codegraph grep symbol index");
                        None
                    }
                }
            }
            None => None,
        };
        Ok(self.enrich_grep(idx.as_deref(), &exec_out.engine, params, &hits, truncated))
    }

    fn enrich_grep(
        &self,
        idx: Option<&dyn CodeGraphIndex>,
        engine_name: &str,
        params: &GrepQuery,
        hits: &[RawGrepHit],
        truncated: bool,
    ) -> GrepResult {
        match self.code_graph.as_deref() {
            Some(cg) => cg.enrich_grep_hits(idx, engine_name, params, hits, truncated),
            None => enrich_grep_hits(idx, engine_name, params, hits, truncated),
        }
    }

    async fn run_grep_and_status_exec(
        &self,
        ctx: &Ctx,
        ws: &str,
        dir: &str,
        params: &GrepQuery,
        env: &HashMap<String, String>,
    ) -> Result<GrepExecOutput, String> {
        #[derive(Serialize)]
        struct GrepExecReq<'a> {
            pattern: &'a str,
            literal: bool,
            case_insensitive: bool,
            path_prefix: String,
            glob: &'a str,
            ignored_globs: &'static [&'static str],
            max_hits: usize,
            max_file_size: usize,
        }
        let req_json = serde_json::to_string(&GrepExecReq {
            pattern: &params.pattern,
            literal: params.literal,
            case_insensitive: params.case_insensitive,
            path_prefix: normalize_code_graph_path(&params.path_prefix),
            glob: params.glob.trim(),
            ignored_globs: RIPGREP_IGNORED_GLOBS,
            max_hits: DEFAULT_MAX_RAW_GREP_HITS,
            max_file_size: MAX_FILE_SIZE,
        })
        .map_err(|e| format!("marshal grep request: {e}"))?;

        const TEMPLATE: &str = r#"python3 - <<'PY'
import fnmatch, json, os, re, shutil, subprocess, sys

req = json.loads(__REQ_JSON__)

def run_git(args):
    try:
        p = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        return p.stdout if p.returncode == 0 else ""
    except OSError:
        return ""

head = run_git(["git", "rev-parse", "HEAD"]).strip()
status = run_git(["git", "-c", "core.quotepath=false", "status", "--porcelain", "-uall"])

sys.stdout.write(head + "\n===STATUS===\n" + status)
if status and not status.endswith("\n"):
    sys.stdout.write("\n")

target = "."
pp = req["path_prefix"]
if pp:
    if os.path.exists(pp):
        target = pp
    else:
        parent = os.path.dirname(pp)
        if parent and os.path.exists(parent):
            target = parent

rg = shutil.which("rg")
if rg:
    sys.stdout.write("===ENGINE===\nrg\n")
    cmd = [rg, "--json", "--line-number", "--no-heading", "--color", "never", "--max-filesize", "512K"]
    if req["glob"]:
        cmd += ["--glob", req["glob"]]
    for ig in req["ignored_globs"]:
        cmd += ["--glob", ig]
    if req["literal"]:
        cmd.append("-F")
    if req["case_insensitive"]:
        cmd.append("-i")
    cmd += ["--", req["pattern"], target]
    proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    lines = []
    match_count = 0
    cap = req["max_hits"] + 1
    assert proc.stdout is not None
    for raw in proc.stdout:
        if b'"type":"match"' in raw or b'"type": "match"' in raw:
            match_count += 1
            if match_count > cap:
                proc.terminate()
                break
            lines.append(raw.decode("utf-8", "replace"))
    stderr_bytes = proc.stderr.read() if proc.stderr is not None else b""
    rc = proc.wait()
    if rc == 2 and match_count == 0:
        sys.stdout.write("===ERROR===\n" + stderr_bytes.decode("utf-8", "replace").strip() + "\n")
        sys.exit(0)
    sys.stdout.write("===GREP===\n")
    for ln in lines:
        sys.stdout.write(ln)
    sys.exit(0)

sys.stdout.write("===ENGINE===\nscan\n")
pat = re.escape(req["pattern"]) if req["literal"] else req["pattern"]
flags = re.IGNORECASE if req["case_insensitive"] else 0
try:
    rx = re.compile(pat, flags)
except re.error as e:
    sys.stdout.write("===ERROR===\ninvalid grep pattern: " + str(e) + "\n")
    sys.exit(0)

ignored = {"vendor", "node_modules", ".git", "dist", "build", ".build", ".vesper-run", ".lazyagents", "third_party"}
max_size = req["max_file_size"]
cap = req["max_hits"] + 1
matches = []

def scan_file(full_path):
    rel = os.path.relpath(full_path, ".").replace("\\", "/")
    if req["glob"] and not fnmatch.fnmatch(os.path.basename(rel) if "/" not in req["glob"] else rel, req["glob"]):
        return
    try:
        st = os.stat(full_path)
        if not os.path.isfile(full_path) or st.st_size == 0 or st.st_size > max_size:
            return
        with open(full_path, "rb") as f:
            data = f.read(max_size + 1)
        if len(data) > max_size or b"\x00" in data[:8192]:
            return
    except OSError:
        return
    text = data.decode("utf-8", "replace")
    for idx, line in enumerate(text.splitlines(), 1):
        m = rx.search(line)
        if not m:
            continue
        matches.append(json.dumps({
            "type": "match",
            "data": {
                "path": {"text": rel},
                "lines": {"text": line},
                "line_number": idx,
                "submatches": [{"start": m.start()}],
            },
        }) + "\n")
        if len(matches) >= cap:
            return

if os.path.isfile(target):
    scan_file(target)
else:
    for root, dirs, files in os.walk(target):
        dirs[:] = sorted(d for d in dirs if d not in ignored)
        for fn in sorted(files):
            scan_file(os.path.join(root, fn))
            if len(matches) >= cap:
                break
        if len(matches) >= cap:
            break

sys.stdout.write("===GREP===\n")
for ln in matches:
    sys.stdout.write(ln)
PY
"#;
        let script = TEMPLATE.replace("__REQ_JSON__", &go_quote(&req_json));
        let name = format!("vesper-cg-grep-{}", Uuid::new_v4());
        let (out, code, err) = self
            .exec_in(ctx, ws, dir, &name, &script, env.clone())
            .await;
        if let Some(err) = err {
            return Err(format!("codegraph grep: {err}"));
        }
        if code != 0 {
            return Err(format!(
                "codegraph grep (exit {code}): {}",
                last_lines(out.trim(), 6)
            ));
        }
        Ok(parse_code_graph_grep_exec_output(&out))
    }
}

// ---------------------------------------------------------------------------
// Commit-cache & overlay resolution (Go `resolveCodeGraphWithFetchers`)

enum EngineRef<'a> {
    Borrowed(&'a dyn CodeGraphEngine),
    Shared(Arc<dyn CodeGraphEngine>),
}

impl EngineRef<'_> {
    async fn build_from_files(
        &self,
        commit: &str,
        files: Vec<FileEntry>,
    ) -> Result<Arc<dyn CodeGraphIndex>, String> {
        match self {
            Self::Shared(engine) => {
                let engine = Arc::clone(engine);
                let commit = commit.to_string();
                tokio::task::spawn_blocking(move || engine.build_from_files(&commit, &files))
                    .await
                    .map_err(|e| format!("codegraph build task failed: {e}"))
            }
            Self::Borrowed(engine) => Ok(engine.build_from_files(commit, &files)),
        }
    }
}

/// Resolves the effective index for `repo_key`@`commit` using `cache` and
/// `fetch`, reconstructing and caching the clean HEAD base on a dirty cold miss
/// so uncommitted edits never poison the commit cache.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_code_graph_with_fetchers(
    ctx: &Ctx,
    engine: &dyn CodeGraphEngine,
    cache: &CodeGraphCache,
    repo_key: &str,
    commit: &str,
    dirty: &[String],
    deleted: &[String],
    fetch: &dyn CodeGraphFetcher,
) -> Result<(Arc<dyn CodeGraphIndex>, bool), String> {
    resolve_code_graph_with_engine(
        ctx,
        EngineRef::Borrowed(engine),
        cache,
        repo_key,
        commit,
        dirty,
        deleted,
        fetch,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn resolve_code_graph_with_engine(
    ctx: &Ctx,
    engine: EngineRef<'_>,
    cache: &CodeGraphCache,
    repo_key: &str,
    commit: &str,
    dirty: &[String],
    deleted: &[String],
    fetch: &dyn CodeGraphFetcher,
) -> Result<(Arc<dyn CodeGraphIndex>, bool), String> {
    let supported_dirty = filter_supported_code_graph_paths(dirty);
    let supported_deleted = filter_supported_code_graph_paths(deleted);

    let key = if commit.is_empty() {
        String::new()
    } else {
        cache_key(repo_key, commit)
    };
    let base = if key.is_empty() {
        None
    } else {
        cache.get(&key)
    };

    if let Some(base) = base {
        if supported_dirty.is_empty() && supported_deleted.is_empty() {
            return Ok((base, true));
        }
        let dirty_entries = if !supported_dirty.is_empty() && fetch.has_read_files() {
            fetch.read_files(ctx, &supported_dirty).await?
        } else {
            Vec::new()
        };
        let overlay_deleted =
            merge_missing_dirty_as_deleted(&supported_dirty, &dirty_entries, &supported_deleted);
        let fp = overlay_fingerprint(&dirty_entries, &overlay_deleted);
        if let Some(cached) = cache.get_overlay(&key, &fp) {
            return Ok((cached, true));
        }
        let base_clone = Arc::clone(&base);
        let overlaid = tokio::task::spawn_blocking(move || {
            base_clone.overlay(&dirty_entries, &overlay_deleted)
        })
        .await
        .map_err(|e| format!("codegraph overlay task failed: {e}"))?;
        cache.put_overlay(&key, fp, Arc::clone(&overlaid));
        return Ok((overlaid, true));
    }

    let disk_entries = fetch.read_all(ctx).await?;

    if supported_dirty.is_empty() && supported_deleted.is_empty() {
        let base = engine.build_from_files(commit, disk_entries).await?;
        if !key.is_empty() {
            cache.put(&key, Arc::clone(&base));
        }
        return Ok((base, false));
    }

    // Working tree has dirty or deleted supported code files on a cold cache miss.
    // Reconstruct the clean HEAD base from disk minus changed files plus HEAD blobs
    // so the commit cache is never poisoned with uncommitted edits.
    let changed_paths = union_sorted_paths(&supported_dirty, &supported_deleted);
    let changed_set: HashSet<&str> = changed_paths.iter().map(String::as_str).collect();
    let dirty_set: HashSet<&str> = supported_dirty.iter().map(String::as_str).collect();

    if !key.is_empty()
        && fetch.has_read_head()
        && let Ok(head_entries) = fetch.read_head(ctx, commit, &changed_paths).await
    {
        let mut clean_entries = Vec::with_capacity(disk_entries.len() + head_entries.len());
        let mut dirty_entries = Vec::with_capacity(supported_dirty.len());
        let mut found_dirty: HashSet<String> = HashSet::with_capacity(supported_dirty.len());
        for e in &disk_entries {
            let norm = normalize_code_graph_path(&e.path);
            if dirty_set.contains(norm.as_str()) {
                dirty_entries.push(FileEntry {
                    path: norm.clone(),
                    content: e.content.clone(),
                });
                found_dirty.insert(norm.clone());
            }
            if !changed_set.contains(norm.as_str()) {
                clean_entries.push(FileEntry {
                    path: norm,
                    content: e.content.clone(),
                });
            }
        }
        // If a dirty file was skipped during read_all (e.g. MAX_FILES cap), read it explicitly.
        let missing_dirty: Vec<String> = supported_dirty
            .iter()
            .filter(|p| !found_dirty.contains(p.as_str()))
            .cloned()
            .collect();
        if !missing_dirty.is_empty() && fetch.has_read_files() {
            let extra = fetch.read_files(ctx, &missing_dirty).await?;
            dirty_entries.extend(extra);
        }

        clean_entries.extend(head_entries);
        let base = engine.build_from_files(commit, clean_entries).await?;
        cache.put(&key, Arc::clone(&base));
        let overlay_deleted =
            merge_missing_dirty_as_deleted(&supported_dirty, &dirty_entries, &supported_deleted);
        let fp = overlay_fingerprint(&dirty_entries, &overlay_deleted);
        let base_clone = Arc::clone(&base);
        let overlaid = tokio::task::spawn_blocking(move || {
            base_clone.overlay(&dirty_entries, &overlay_deleted)
        })
        .await
        .map_err(|e| format!("codegraph overlay task failed: {e}"))?;
        cache.put_overlay(&key, fp, Arc::clone(&overlaid));
        return Ok((overlaid, false));
    }

    // Without a clean HEAD base (no commit or git cat-file unavailable), return
    // the working-tree index uncached so we never poison the commit cache.
    let wt_idx = engine
        .build_from_files(commit, disk_entries)
        .await?
        .with_dirty_files(changed_paths.len());
    Ok((wt_idx, false))
}

// ---------------------------------------------------------------------------
// Path normalization & supported file filtering

/// Go's `path.Dir` over forward-slash paths.
fn go_path_dir(p: &str) -> String {
    let i = p.rfind('/').map_or(0, |i| i + 1);
    go_path_clean(&p[..i])
}

/// Go's `path.Base` over forward-slash paths.
fn go_path_base(p: &str) -> &str {
    if p.is_empty() {
        return ".";
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/";
    }
    t.rsplit('/').next().unwrap_or(t)
}

/// Go's `path.Ext` over forward-slash paths.
fn go_path_ext(p: &str) -> &str {
    let base = p.rsplit('/').next().unwrap_or(p);
    match base.rfind('.') {
        Some(i) => &base[i..],
        None => "",
    }
}

/// Go's `codegraph.normalizeRelPath`.
pub fn normalize_rel_path(p: &str) -> String {
    let slash = p.replace('\\', "/");
    let cleaned = go_path_clean(&slash);
    let trimmed = cleaned.strip_prefix("./").unwrap_or(&cleaned);
    if trimmed == "." {
        return String::new();
    }
    trimmed.to_string()
}

/// Go's `normalizeCodeGraphPath`: cleans slash paths and rejects empty, root,
/// or parent-escaping paths.
pub fn normalize_code_graph_path(p: &str) -> String {
    let p = p.trim().replace('\\', "/");
    if p.is_empty() {
        return String::new();
    }
    let cleaned = go_path_clean(&p);
    let cleaned = cleaned.strip_prefix("./").unwrap_or(&cleaned);
    if cleaned == "." || cleaned == "/" || cleaned.starts_with("../") || cleaned == ".." {
        return String::new();
    }
    cleaned.to_string()
}

fn language_for_path(rel_path: &str) -> &'static str {
    match go_path_ext(rel_path).to_ascii_lowercase().as_str() {
        ".go" => "go",
        ".swift" => "swift",
        ".ts" | ".tsx" => "ts",
        ".js" | ".jsx" => "js",
        ".kt" | ".kts" => "kotlin",
        ".py" => "python",
        ".rs" => "rust",
        _ => "",
    }
}

/// Reports whether `rel_path` is a supported source file outside ignored
/// directories (Go `codegraph.SupportedFile`).
pub fn supported_file(rel_path: &str) -> bool {
    let norm = normalize_rel_path(rel_path);
    if norm.is_empty() || language_for_path(&norm).is_empty() {
        return false;
    }
    !is_inside_ignored_dir(&norm)
}

fn is_inside_ignored_dir(norm: &str) -> bool {
    let parts: Vec<&str> = norm.split('/').collect();
    if parts.len() <= 1 {
        return false;
    }
    parts[..parts.len() - 1]
        .iter()
        .any(|seg| is_ignored_dir(seg))
}

/// Normalizes, filters to supported source files, deduplicates, and sorts
/// `paths` (Go `filterSupportedCodeGraphPaths`).
pub fn filter_supported_code_graph_paths(paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::with_capacity(paths.len());
    let mut out = Vec::with_capacity(paths.len());
    for raw in paths {
        let norm = normalize_code_graph_path(raw);
        if norm.is_empty() || norm.contains(['\r', '\n']) || !supported_file(&norm) {
            continue;
        }
        if seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    out.sort();
    out
}

/// Sorted deduplicated union of two path slices (Go `unionSortedPaths`).
pub fn union_sorted_paths(a: &[String], b: &[String]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::with_capacity(a.len() + b.len());
    let mut out = Vec::with_capacity(a.len() + b.len());
    for group in [a, b] {
        for p in group {
            if seen.insert(p.as_str()) {
                out.push(p.clone());
            }
        }
    }
    out.sort();
    out
}

/// Adds any `supported_dirty` path missing from `dirty_entries` into the
/// deleted set (Go `mergeMissingDirtyAsDeleted`).
pub fn merge_missing_dirty_as_deleted(
    supported_dirty: &[String],
    dirty_entries: &[FileEntry],
    supported_deleted: &[String],
) -> Vec<String> {
    if supported_dirty.is_empty() {
        return supported_deleted.to_vec();
    }
    let present: HashSet<String> = dirty_entries
        .iter()
        .map(|e| normalize_code_graph_path(&e.path))
        .collect();
    let extra: Vec<String> = supported_dirty
        .iter()
        .filter(|p| !present.contains(p.as_str()))
        .cloned()
        .collect();
    if extra.is_empty() {
        return supported_deleted.to_vec();
    }
    union_sorted_paths(supported_deleted, &extra)
}

// ---------------------------------------------------------------------------
// Local filesystem & git helpers

#[derive(Clone, Copy, PartialEq, Eq)]
enum WalkControl {
    Continue,
    Stop,
}

fn walk_dir_sorted(
    root: &Path,
    dir: &Path,
    visit: &mut impl FnMut(&Path) -> WalkControl,
) -> WalkControl {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return WalkControl::Continue;
    };
    let mut entries: Vec<std::fs::DirEntry> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            if path != root && entry.file_name().to_str().is_some_and(is_ignored_dir) {
                continue;
            }
            if walk_dir_sorted(root, &path, visit) == WalkControl::Stop {
                return WalkControl::Stop;
            }
        } else if ft.is_file() && visit(&path) == WalkControl::Stop {
            return WalkControl::Stop;
        }
    }
    WalkControl::Continue
}

/// Walks `root` and reads up to [`MAX_FILES`] supported source files, each at
/// most [`MAX_FILE_SIZE`] bytes (Go `codegraph.ReadDirFiles`).
pub fn read_dir_files(root: &Path) -> io::Result<Vec<FileEntry>> {
    let mut entries = Vec::new();
    walk_dir_sorted(root, root, &mut |full_path| {
        if entries.len() >= MAX_FILES {
            return WalkControl::Stop;
        }
        let Ok(rel) = full_path.strip_prefix(root) else {
            return WalkControl::Continue;
        };
        let norm = normalize_rel_path(&rel.to_string_lossy());
        if !supported_file(&norm) {
            return WalkControl::Continue;
        }
        let Ok(meta) = std::fs::metadata(full_path) else {
            return WalkControl::Continue;
        };
        if meta.len() > MAX_FILE_SIZE as u64 {
            return WalkControl::Continue;
        }
        let Ok(data) = std::fs::read(full_path) else {
            return WalkControl::Continue;
        };
        if data.len() > MAX_FILE_SIZE {
            return WalkControl::Continue;
        }
        entries.push(FileEntry {
            path: norm,
            content: data,
        });
        WalkControl::Continue
    });
    Ok(entries)
}

/// Reads specific workspace-relative files from `root` (Go
/// `readCodeGraphFilesLocal`).
pub fn read_code_graph_files_local(root: &Path, paths: &[String]) -> Vec<FileEntry> {
    let mut entries = Vec::with_capacity(paths.len());
    for rel in paths {
        let full = root.join(rel);
        let Ok(meta) = std::fs::metadata(&full) else {
            continue;
        };
        if meta.is_dir() || meta.len() > MAX_FILE_SIZE as u64 {
            continue;
        }
        let Ok(data) = std::fs::read(&full) else {
            continue;
        };
        if data.len() > MAX_FILE_SIZE {
            continue;
        }
        entries.push(FileEntry {
            path: rel.clone(),
            content: data,
        });
    }
    entries
}

/// Reads blobs at `commit` for `paths` via `git cat-file --batch` (Go
/// `readCommitBlobsLocal`).
pub async fn read_commit_blobs_local(
    ctx: &Ctx,
    root: &Path,
    commit: &str,
    paths: &[String],
) -> Result<Vec<FileEntry>, String> {
    if paths.is_empty() || commit.is_empty() {
        return Ok(Vec::new());
    }
    let mut stdin_buf = Vec::new();
    for p in paths {
        stdin_buf.extend_from_slice(commit.as_bytes());
        stdin_buf.push(b':');
        stdin_buf.extend_from_slice(p.as_bytes());
        stdin_buf.push(b'\n');
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("git cat-file --batch: {e}"))?;
    let stdin = child.stdin.take();
    let write_fut = async move {
        if let Some(mut s) = stdin {
            let _ = s.write_all(&stdin_buf).await;
            let _ = s.shutdown().await;
        }
    };
    let out = tokio::select! {
        (_, res) = async { tokio::join!(write_fut, child.wait_with_output()) } => {
            res.map_err(|e| format!("git cat-file --batch: {e}"))?
        }
        () = ctx.cancel.cancelled() => {
            return Err("git cat-file --batch: context canceled".to_string());
        }
    };
    if !out.status.success() {
        return Err(format!("git cat-file --batch: exit status {}", out.status));
    }
    parse_git_cat_file_batch(&out.stdout, paths)
}

/// Parses `git cat-file --batch` output for `paths` (Go `parseGitCatFileBatch`).
pub fn parse_git_cat_file_batch(raw: &[u8], paths: &[String]) -> Result<Vec<FileEntry>, String> {
    let mut cur = raw;
    let mut entries = Vec::new();
    for rel in paths {
        let Some(nl) = cur.iter().position(|&b| b == b'\n') else {
            return Err(format!("cat-file header for {rel:?}: unexpected EOF"));
        };
        let header = String::from_utf8_lossy(&cur[..nl]);
        cur = &cur[nl + 1..];
        let header = header.trim_end_matches(['\r', '\n']);
        if header.ends_with(" missing")
            || header.ends_with(" ambiguous")
            || header.ends_with(" invalid")
        {
            continue;
        }
        let fields: Vec<&str> = header.split_whitespace().collect();
        if fields.len() != 3 {
            return Err(format!("unexpected cat-file header {header:?}"));
        }
        let obj_type = fields[1];
        let size = fields[2]
            .parse::<i64>()
            .ok()
            .filter(|&s| s >= 0)
            .and_then(|s| usize::try_from(s).ok())
            .ok_or_else(|| format!("invalid cat-file size in {header:?}"))?;
        if cur.len() < size {
            if obj_type != "blob" || size > MAX_FILE_SIZE {
                return Err(format!("skip cat-file body for {rel:?}: unexpected EOF"));
            }
            return Err(format!("read cat-file body for {rel:?}: unexpected EOF"));
        }
        let body = &cur[..size];
        cur = &cur[size..];
        if obj_type == "blob" && size <= MAX_FILE_SIZE {
            entries.push(FileEntry {
                path: rel.clone(),
                content: body.to_vec(),
            });
        }
        if cur.is_empty() {
            return Err(format!("cat-file delimiter for {rel:?}: unexpected EOF"));
        }
        cur = &cur[1..];
    }
    Ok(entries)
}

/// Reads HEAD SHA and porcelain dirty/deleted paths from a local git repository
/// (Go `gitStateLocal`).
pub async fn git_state_local(ctx: &Ctx, root: &Path) -> (String, Vec<String>, Vec<String>) {
    let rev_out = {
        let child = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(child) => tokio::select! {
                res = child.wait_with_output() => res.ok(),
                () = ctx.cancel.cancelled() => return (String::new(), Vec::new(), Vec::new()),
            },
            Err(_) => None,
        }
    };
    let commit = match rev_out {
        Some(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
        _ => String::new(),
    };
    if commit.is_empty() {
        return (String::new(), Vec::new(), Vec::new());
    }

    let status_out = {
        let child = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "-c",
                "core.quotepath=false",
                "status",
                "--porcelain",
                "-uall",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(child) => tokio::select! {
                res = child.wait_with_output() => res.ok(),
                () = ctx.cancel.cancelled() => return (commit, Vec::new(), Vec::new()),
            },
            Err(_) => None,
        }
    };
    let (dirty, deleted) = match status_out {
        Some(out) if out.status.success() => {
            parse_git_porcelain_paths(&String::from_utf8_lossy(&out.stdout))
        }
        _ => (Vec::new(), Vec::new()),
    };
    (commit, dirty, deleted)
}

/// Splits the status script output into `(commit, porcelain_status)` (Go
/// `parseCodeGraphStatusOutput`).
pub fn parse_code_graph_status_output(out: &str) -> (String, String) {
    match out.split_once("===STATUS===\n") {
        Some((head, rest)) => (head.trim().to_string(), rest.to_string()),
        None => (out.trim().to_string(), String::new()),
    }
}

/// Splits `git status --porcelain -uall` output into `(dirty, deleted)` paths,
/// filtering out `.vesper-run/` and `.lazyagents/` scratch files (Go
/// `parseGitPorcelainPaths`).
pub fn parse_git_porcelain_paths(out: &str) -> (Vec<String>, Vec<String>) {
    let mut dirty = Vec::new();
    let mut deleted = Vec::new();
    for raw in out.trim_end_matches('\n').split('\n') {
        if raw.len() < 4 || !raw.is_char_boundary(3) {
            continue;
        }
        let bytes = raw.as_bytes();
        let (x, y) = (bytes[0], bytes[1]);
        let body = &raw[3..];
        if let Some((old_part, new_part)) = body.split_once(" -> ") {
            let old_path = old_part.trim_matches('"');
            let new_path = new_part.trim_matches('"');
            if !old_path.is_empty()
                && !old_path.starts_with(".vesper-run/")
                && !old_path.starts_with(".lazyagents/")
            {
                deleted.push(old_path.to_string());
            }
            if !new_path.is_empty()
                && !new_path.starts_with(".vesper-run/")
                && !new_path.starts_with(".lazyagents/")
            {
                dirty.push(new_path.to_string());
            }
            continue;
        }
        let p = body.trim_matches('"');
        if p.is_empty() || p.starts_with(".vesper-run/") || p.starts_with(".lazyagents/") {
            continue;
        }
        if x == b'D' || y == b'D' {
            deleted.push(p.to_string());
        } else {
            dirty.push(p.to_string());
        }
    }
    (dirty, deleted)
}

/// Parses `FILE <rel>\n<base64>\n` framed output from the guest Python helpers
/// (Go `parseFramedCodeGraphFiles`).
pub fn parse_framed_code_graph_files(out: &str) -> Vec<FileEntry> {
    let lines: Vec<&str> = out.split('\n').collect();
    let mut entries = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        let Some(rel) = lines[i].strip_prefix("FILE ") else {
            i += 1;
            continue;
        };
        let b64 = lines[i + 1].trim();
        i += 2;
        if let Ok(data) = BASE64_STANDARD.decode(b64) {
            entries.push(FileEntry {
                path: rel.to_string(),
                content: data,
            });
        }
    }
    entries
}

// ---------------------------------------------------------------------------
// Ripgrep execution, parsing, fallback scan, and grep enrichment

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&cand)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111) != 0
        {
            return Some(cand);
        }
    }
    None
}

/// Runs local grep via optional sidecar, `rg --json`, or pure-Rust scan
/// fallback (Go `runLocalGrep`).
pub async fn run_local_grep(
    ctx: &Ctx,
    engine: Option<&dyn CodeGraphEngine>,
    root: &Path,
    params: &GrepQuery,
) -> Result<(Vec<RawGrepHit>, bool, String), String> {
    if let Some(eng) = engine
        && let Some(res) = eng.grep_dir_sidecar(root, params, DEFAULT_MAX_RAW_GREP_HITS)
    {
        let (hits, trunc) = res?;
        return Ok((hits, trunc, "vesper-codegraph".to_string()));
    }

    let Some(rg_bin) = find_in_path("rg") else {
        let root = root.to_path_buf();
        let params = params.clone();
        let (hits, trunc) = tokio::task::spawn_blocking(move || {
            scan_dir_grep(&root, &params, DEFAULT_MAX_RAW_GREP_HITS)
        })
        .await
        .map_err(|e| format!("scan grep task: {e}"))??;
        return Ok((hits, trunc, "scan".to_string()));
    };

    let target = local_ripgrep_target(root, &params.path_prefix);
    let args = build_ripgrep_args(params, &target);
    let child = Command::new(&rg_bin)
        .args(&args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("ripgrep: {e}"))?;
    let out = tokio::select! {
        res = child.wait_with_output() => res.map_err(|e| format!("ripgrep: {e}"))?,
        () = ctx.cancel.cancelled() => return Err("context canceled".to_string()),
    };
    if !out.status.success() {
        if out.status.code() == Some(1) {
            return Ok((Vec::new(), false, "rg".to_string()));
        }
        if ctx.is_cancelled() {
            return Err("context canceled".to_string());
        }
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if msg.is_empty() {
            format!("exit status {}", out.status)
        } else {
            msg
        };
        return Err(format!("ripgrep: {msg}"));
    }
    let (hits, trunc) = parse_ripgrep_json(&out.stdout, DEFAULT_MAX_RAW_GREP_HITS);
    Ok((hits, trunc, "rg".to_string()))
}

/// Resolves the ripgrep search target directory/file under `root` for
/// `path_prefix` (Go `localRipgrepTarget`).
pub fn local_ripgrep_target(root: &Path, path_prefix: &str) -> String {
    let norm = normalize_code_graph_path(path_prefix);
    if norm.is_empty() {
        return ".".to_string();
    }
    if root.join(&norm).exists() {
        return norm;
    }
    let parent = go_path_dir(&norm);
    if parent != "." && parent != "/" && root.join(&parent).exists() {
        return parent;
    }
    ".".to_string()
}

/// Builds the CLI arguments for `rg --json` (Go `buildRipgrepArgs`).
pub fn build_ripgrep_args(params: &GrepQuery, target: &str) -> Vec<String> {
    let mut args = vec![
        "--json".to_string(),
        "--line-number".to_string(),
        "--no-heading".to_string(),
        "--color".to_string(),
        "never".to_string(),
        "--max-filesize".to_string(),
        "512K".to_string(),
    ];
    let glob = params.glob.trim();
    if !glob.is_empty() {
        args.push("--glob".to_string());
        args.push(glob.to_string());
    }
    // Place exclusions after any positive user glob so ignored dirs stay excluded.
    for &ig in RIPGREP_IGNORED_GLOBS {
        args.push("--glob".to_string());
        args.push(ig.to_string());
    }
    if params.literal {
        args.push("-F".to_string());
    }
    if params.case_insensitive {
        args.push("-i".to_string());
    }
    args.push("--".to_string());
    args.push(params.pattern.clone());
    args.push(if target.is_empty() {
        ".".to_string()
    } else {
        target.to_string()
    });
    args
}

/// Parses the framed output of [`Runner::run_grep_and_status_exec`] (Go
/// `parseCodeGraphGrepExecOutput`).
pub fn parse_code_graph_grep_exec_output(out: &str) -> GrepExecOutput {
    let Some((head, rest)) = out.split_once("===STATUS===\n") else {
        return GrepExecOutput {
            commit: out.trim().to_string(),
            ..GrepExecOutput::default()
        };
    };
    let commit = head.trim().to_string();
    let Some((status_part, after_status)) = rest.split_once("===ENGINE===\n") else {
        return GrepExecOutput {
            commit,
            status_out: rest.to_string(),
            ..GrepExecOutput::default()
        };
    };
    let status_out = status_part.to_string();
    if let Some((eng_part, err_part)) = after_status.split_once("===ERROR===\n") {
        return GrepExecOutput {
            commit,
            status_out,
            engine: eng_part.trim().to_string(),
            grep_raw: String::new(),
            grep_err: err_part.trim().to_string(),
        };
    }
    let Some((eng_part, grep_part)) = after_status.split_once("===GREP===\n") else {
        return GrepExecOutput {
            commit,
            status_out,
            engine: after_status.trim().to_string(),
            grep_raw: String::new(),
            grep_err: String::new(),
        };
    };
    GrepExecOutput {
        commit,
        status_out,
        engine: eng_part.trim().to_string(),
        grep_raw: grep_part.to_string(),
        grep_err: String::new(),
    }
}

/// Extracts [`RawGrepHit`] records from `rg --json` output (Go
/// `codegraph.ParseRipgrepJSON`).
pub fn parse_ripgrep_json(raw: &[u8], max_raw: usize) -> (Vec<RawGrepHit>, bool) {
    #[derive(Deserialize)]
    struct RgText {
        #[serde(default)]
        text: String,
    }
    #[derive(Deserialize)]
    struct RgSubmatch {
        #[serde(default)]
        start: usize,
    }
    #[derive(Deserialize)]
    struct RgData {
        #[serde(default)]
        path: Option<RgText>,
        #[serde(default)]
        lines: Option<RgText>,
        #[serde(default)]
        line_number: usize,
        #[serde(default)]
        submatches: Vec<RgSubmatch>,
    }
    #[derive(Deserialize)]
    struct RgEvent {
        #[serde(rename = "type", default)]
        typ: String,
        #[serde(default)]
        data: Option<RgData>,
    }

    let mut hits = Vec::new();
    for line in raw.split(|&b| b == b'\n') {
        let trimmed = trim_ascii_bytes(line);
        if trimmed.is_empty() || !contains_bytes(trimmed, b"\"match\"") {
            continue;
        }
        let Ok(ev) = serde_json::from_slice::<RgEvent>(trimmed) else {
            continue;
        };
        if ev.typ != "match" {
            continue;
        }
        let Some(data) = ev.data else {
            continue;
        };
        let path_text = data.path.map(|p| p.text).unwrap_or_default();
        let file = normalize_rel_path(&path_text);
        if file.is_empty() || data.line_number == 0 {
            continue;
        }
        let col = data.submatches.first().map_or(0, |s| s.start + 1);
        if max_raw > 0 && hits.len() >= max_raw {
            return (hits, true);
        }
        let text = data
            .lines
            .map(|l| l.text)
            .unwrap_or_default()
            .trim_end_matches(['\r', '\n'])
            .to_string();
        hits.push(RawGrepHit {
            file,
            line: data.line_number,
            column: col,
            text,
        });
    }
    (hits, false)
}

fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
    while let Some(&first) = s.first() {
        if first.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = s.last() {
        if last.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Categorizes a repository-relative path so production code ranks ahead of
/// configs, docs, tests, and generated/lock files (Go `codegraph.ClassifyFile`).
pub fn classify_file(rel_path: &str) -> &'static str {
    let norm = normalize_rel_path(rel_path);
    let lower = norm.to_ascii_lowercase();
    let base = go_path_base(&lower);

    // Generated code and lockfiles rank last.
    if base.ends_with(".gen.go")
        || base.ends_with(".pb.go")
        || base.ends_with(".sql.go")
        || base.ends_with("_generated.go")
        || base.ends_with(".generated.go")
        || base.ends_with(".generated.ts")
        || base.ends_with(".generated.swift")
        || matches!(
            base,
            "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "go.sum"
                | "cargo.lock"
                | "package.resolved"
        )
        || lower.contains("/generated/")
        || lower.starts_with("generated/")
    {
        return FILE_CATEGORY_GENERATED;
    }

    // Test files and fixtures.
    if base.ends_with("_test.go")
        || base.ends_with("tests.swift")
        || base.ends_with("test.swift")
        || base.ends_with(".test.ts")
        || base.ends_with(".test.tsx")
        || base.ends_with(".test.js")
        || base.ends_with(".test.jsx")
        || base.ends_with(".spec.ts")
        || base.ends_with(".spec.tsx")
        || base.ends_with(".spec.js")
        || base.ends_with(".spec.jsx")
        || base.ends_with("_test.py")
        || (base.starts_with("test_") && base.ends_with(".py"))
        || base.ends_with("test.kt")
        || base.ends_with("tests.kt")
        || lower.contains("/__tests__/")
        || lower.contains("/testdata/")
        || lower.starts_with("testdata/")
        || lower.contains("/tests/")
        || lower.starts_with("tests/")
    {
        return FILE_CATEGORY_TEST;
    }

    match go_path_ext(base) {
        ".md" | ".markdown" | ".txt" | ".rst" | ".adoc" => return FILE_CATEGORY_DOC,
        ".sql" | ".yaml" | ".yml" | ".json" | ".toml" | ".nix" | ".env" | ".ini" | ".conf"
        | ".xml" | ".plist" | ".xcconfig" | ".pbxproj" | ".mod" | ".sum" => {
            return FILE_CATEGORY_CONFIG;
        }
        _ => {}
    }
    if matches!(
        base,
        "makefile"
            | "gnumakefile"
            | "dockerfile"
            | "containerfile"
            | ".gitignore"
            | ".editorconfig"
    ) {
        return FILE_CATEGORY_CONFIG;
    }
    FILE_CATEGORY_CODE
}

fn file_category_rank(cat: &str) -> u8 {
    match cat {
        FILE_CATEGORY_CODE => 0,
        FILE_CATEGORY_CONFIG => 1,
        FILE_CATEGORY_DOC => 2,
        FILE_CATEGORY_TEST => 3,
        FILE_CATEGORY_GENERATED => 4,
        _ => 5,
    }
}

/// Reports whether `rel_path` matches a glob pattern such as `"*.sql"`,
/// `"server/**/*.go"`, or `"macos/Sources/*.swift"` (Go `codegraph.MatchGlob`).
pub fn match_glob(rel_path: &str, pattern: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return true;
    }
    let norm = normalize_rel_path(rel_path);
    let pat = pattern.replace('\\', "/");
    let pat = pat.strip_prefix("./").unwrap_or(&pat);

    let subject = if pat.contains('/') {
        norm.as_str()
    } else {
        go_path_base(&norm)
    };
    glob_to_regex(pat).is_some_and(|re| re.is_match(subject))
}

fn glob_to_regex(glob: &str) -> Option<Regex> {
    let bytes = glob.as_bytes();
    let mut out = String::with_capacity(glob.len() * 2 + 2);
    out.push('^');
    let mut i = 0;
    while i < bytes.len() {
        if glob[i..].starts_with("**/") {
            out.push_str("(?:.*/)?");
            i += 3;
        } else if glob[i..].starts_with("**") {
            out.push_str(".*");
            i += 2;
        } else if bytes[i] == b'*' {
            out.push_str("[^/]*");
            i += 1;
        } else if bytes[i] == b'?' {
            out.push_str("[^/]");
            i += 1;
        } else {
            let Some(ch) = glob[i..].chars().next() else {
                break;
            };
            let mut buf = [0u8; 4];
            out.push_str(&regex::escape(ch.encode_utf8(&mut buf)));
            i += ch.len_utf8();
        }
    }
    out.push('$');
    Regex::new(&out).ok()
}

fn normalize_path_prefix(prefix: &str) -> String {
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return String::new();
    }
    let norm = normalize_rel_path(prefix);
    norm.strip_prefix('/').unwrap_or(&norm).to_string()
}

fn has_path_prefix(file_path: &str, prefix: &str) -> bool {
    file_path == prefix || file_path.starts_with(prefix)
}

fn is_binary_bytes(data: &[u8]) -> bool {
    let check_len = data.len().min(8192);
    data[..check_len].contains(&0)
}

fn clamp_limit(limit: usize, default: usize, max: usize) -> usize {
    if limit == 0 { default } else { limit.min(max) }
}

fn clip_chars(s: &str, max: usize) -> String {
    let s = s.trim();
    if max == 0 || s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Pure-Rust text/regex directory scan fallback when `rg` is unavailable (Go
/// `codegraph.ScanDirGrep`).
pub fn scan_dir_grep(
    root: &Path,
    q: &GrepQuery,
    max_raw: usize,
) -> Result<(Vec<RawGrepHit>, bool), String> {
    if q.pattern.trim().is_empty() {
        return Err("pattern is required".to_string());
    }
    let expr = if q.literal {
        regex::escape(&q.pattern)
    } else {
        q.pattern.clone()
    };
    let re = RegexBuilder::new(&expr)
        .case_insensitive(q.case_insensitive)
        .build()
        .map_err(|e| format!("invalid grep pattern: {e}"))?;

    let path_prefix = normalize_path_prefix(&q.path_prefix);
    let include_tests = q.include_tests.unwrap_or(true);
    let mut walk_root = root.to_path_buf();
    if !path_prefix.is_empty() {
        let cand = root.join(&path_prefix);
        if let Ok(meta) = std::fs::metadata(&cand) {
            if !meta.is_dir() {
                return Ok(scan_single_file_grep(
                    root,
                    &cand,
                    &re,
                    &q.glob,
                    include_tests,
                    max_raw,
                ));
            }
            walk_root = cand;
        }
    }

    let mut hits = Vec::new();
    let mut truncated = false;
    let _ = walk_dir_sorted(root, &walk_root, &mut |full_path| {
        let Ok(rel) = full_path.strip_prefix(root) else {
            return WalkControl::Continue;
        };
        let norm = normalize_rel_path(&rel.to_string_lossy());
        if norm.is_empty() || is_inside_ignored_dir(&norm) {
            return WalkControl::Continue;
        }
        if !path_prefix.is_empty() && !has_path_prefix(&norm, &path_prefix) {
            return WalkControl::Continue;
        }
        if !q.glob.is_empty() && !match_glob(&norm, &q.glob) {
            return WalkControl::Continue;
        }
        if !include_tests && classify_file(&norm) == FILE_CATEGORY_TEST {
            return WalkControl::Continue;
        }
        let Ok(meta) = std::fs::metadata(full_path) else {
            return WalkControl::Continue;
        };
        if meta.len() == 0 || meta.len() > MAX_FILE_SIZE as u64 {
            return WalkControl::Continue;
        }
        let Ok(data) = std::fs::read(full_path) else {
            return WalkControl::Continue;
        };
        if data.len() > MAX_FILE_SIZE || is_binary_bytes(&data) {
            return WalkControl::Continue;
        }
        let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
        for (idx, line) in text.split('\n').enumerate() {
            let Some(m) = re.find(line) else {
                continue;
            };
            if max_raw > 0 && hits.len() >= max_raw {
                truncated = true;
                return WalkControl::Stop;
            }
            hits.push(RawGrepHit {
                file: norm.clone(),
                line: idx + 1,
                column: m.start() + 1,
                text: line.to_string(),
            });
        }
        WalkControl::Continue
    });
    Ok((hits, truncated))
}

fn scan_single_file_grep(
    root: &Path,
    full_path: &Path,
    re: &Regex,
    glob: &str,
    include_tests: bool,
    max_raw: usize,
) -> (Vec<RawGrepHit>, bool) {
    let Ok(rel) = full_path.strip_prefix(root) else {
        return (Vec::new(), false);
    };
    let norm = normalize_rel_path(&rel.to_string_lossy());
    if norm.is_empty() || is_inside_ignored_dir(&norm) {
        return (Vec::new(), false);
    }
    if !glob.is_empty() && !match_glob(&norm, glob) {
        return (Vec::new(), false);
    }
    if !include_tests && classify_file(&norm) == FILE_CATEGORY_TEST {
        return (Vec::new(), false);
    }
    let Ok(data) = std::fs::read(full_path) else {
        return (Vec::new(), false);
    };
    if data.len() > MAX_FILE_SIZE || is_binary_bytes(&data) {
        return (Vec::new(), false);
    }
    let mut hits = Vec::new();
    let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
    for (idx, line) in text.split('\n').enumerate() {
        let Some(m) = re.find(line) else {
            continue;
        };
        if max_raw > 0 && hits.len() >= max_raw {
            return (hits, true);
        }
        hits.push(RawGrepHit {
            file: norm.clone(),
            line: idx + 1,
            column: m.start() + 1,
            text: line.to_string(),
        });
    }
    (hits, false)
}

/// Filters, deduplicates, classifies, annotates with enclosing symbols from
/// `idx`, ranks production code first, and groups raw text matches (Go
/// `codegraph.EnrichGrepHits`).
pub fn enrich_grep_hits(
    idx: Option<&dyn CodeGraphIndex>,
    engine: &str,
    q: &GrepQuery,
    hits: &[RawGrepHit],
    raw_truncated: bool,
) -> GrepResult {
    let mut res = GrepResult {
        commit: idx.map(|i| i.commit().to_string()).unwrap_or_default(),
        dirty_files: idx.map_or(0, CodeGraphIndex::dirty_files),
        engine: engine.to_string(),
        total: 0,
        truncated: false,
        file_count: 0,
        groups: Vec::new(),
    };

    let limit = clamp_limit(q.limit, DEFAULT_GREP_LIMIT, MAX_GREP_LIMIT);
    let path_prefix = normalize_path_prefix(&q.path_prefix);
    let include_tests = q.include_tests.unwrap_or(true);

    struct EnrichedHit {
        file: String,
        line: usize,
        column: usize,
        snippet: String,
        category: &'static str,
        cat_rank: u8,
        enclosing: Option<EnclosingSymbolRef>,
        scope_key: String,
    }

    let mut seen: HashSet<(String, usize)> = HashSet::with_capacity(hits.len());
    let mut enriched: Vec<EnrichedHit> = Vec::with_capacity(hits.len());
    for h in hits {
        let norm = normalize_rel_path(&h.file);
        if norm.is_empty() || h.line == 0 || is_inside_ignored_dir(&norm) {
            continue;
        }
        if !path_prefix.is_empty() && !has_path_prefix(&norm, &path_prefix) {
            continue;
        }
        if !q.glob.is_empty() && !match_glob(&norm, &q.glob) {
            continue;
        }
        let cat = classify_file(&norm);
        if !include_tests && cat == FILE_CATEGORY_TEST {
            continue;
        }
        if !seen.insert((norm.clone(), h.line)) {
            continue;
        }

        let enclosing = idx.and_then(|i| i.enclosing_symbol(&norm, h.line));
        let scope_key = match &enclosing {
            Some(sym) => format!("{}|{}|{}|{}", sym.kind, sym.container, sym.name, sym.line),
            None => String::new(),
        };

        enriched.push(EnrichedHit {
            file: norm,
            line: h.line,
            column: h.column,
            snippet: clip_chars(&h.text, MAX_SNIPPET_CHARS),
            category: cat,
            cat_rank: file_category_rank(cat),
            enclosing,
            scope_key,
        });
    }

    enriched.sort_by(|a, b| {
        a.cat_rank
            .cmp(&b.cat_rank)
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.line.cmp(&b.line))
    });

    res.total = enriched.len();
    if enriched.len() > limit {
        enriched.truncate(limit);
        res.truncated = true;
    } else if raw_truncated {
        res.truncated = true;
    }

    let mut group_idx: HashMap<(String, String), usize> = HashMap::new();
    let mut files_seen: HashSet<String> = HashSet::new();
    for h in enriched {
        files_seen.insert(h.file.clone());
        let key = (h.file.clone(), h.scope_key);
        if let Some(&gi) = group_idx.get(&key) {
            if let Some(group) = res.groups.get_mut(gi) {
                group.matches.push(GrepLineHit {
                    line: h.line,
                    column: h.column,
                    snippet: h.snippet,
                });
            }
            continue;
        }
        group_idx.insert(key, res.groups.len());
        res.groups.push(GrepGroup {
            file: h.file,
            category: h.category.to_string(),
            enclosing: h.enclosing,
            matches: vec![GrepLineHit {
                line: h.line,
                column: h.column,
                snippet: h.snippet,
            }],
        });
    }
    res.file_count = files_seen.len();
    res
}

#[cfg(test)]
#[path = "codegraph_worker_tests.rs"]
mod tests;
