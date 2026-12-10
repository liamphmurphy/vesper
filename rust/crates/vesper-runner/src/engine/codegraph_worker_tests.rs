//! Port of `server/internal/runner/codegraph_worker_test.go`, plus unit tests
//! for path normalization, porcelain/status parsing, `git cat-file --batch`
//! parsing, framed file parsing, ripgrep argument construction, and LRU cache
//! behavior.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::future::BoxFuture;
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::engine::backend::{Backend, ExecSpec, Fake, Process, ProcessReader};
use crate::engine::outbox::OutboxFile;
use crate::engine::runner_lifecycle::{Config, Runner};
use crate::engine::videofiles::{VideoFile, VideoFilesRequest};

// ---------------------------------------------------------------------------
// Minimal Go-declaration CodeGraphEngine stand-in for worker behaviour tests

struct TestCodeGraphEngine;

#[derive(Clone)]
struct TestCodeGraphIndex {
    commit: String,
    dirty_files: usize,
    files: HashMap<String, Vec<Symbol>>,
}

fn parse_go_funcs(rel_path: &str, content: &[u8]) -> Vec<Symbol> {
    if !rel_path.ends_with(".go") {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(content).replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut syms = Vec::new();
    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        let Some(rest) = trimmed.strip_prefix("func ") else {
            continue;
        };
        let (kind, container, name_part) = if let Some(after_lparen) = rest.strip_prefix('(') {
            let Some((recv, after_recv)) = after_lparen.split_once(')') else {
                continue;
            };
            let container = recv
                .split_whitespace()
                .last()
                .unwrap_or("")
                .trim_start_matches('*')
                .to_string();
            ("method", container, after_recv.trim_start())
        } else {
            ("func", String::new(), rest.trim_start())
        };
        let name = name_part
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let mut depth: i32 = 0;
        let mut saw_open = false;
        let mut end_line = idx + 1;
        for (j, scan) in lines.iter().enumerate().skip(idx) {
            for ch in scan.chars() {
                if ch == '{' {
                    depth += 1;
                    saw_open = true;
                } else if ch == '}' {
                    depth -= 1;
                }
            }
            end_line = j + 1;
            if saw_open && depth <= 0 {
                break;
            }
        }
        let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
        syms.push(Symbol {
            name,
            kind: kind.to_string(),
            container,
            signature: String::new(),
            doc: String::new(),
            file: rel_path.to_string(),
            line: idx + 1,
            end_line,
            exported,
            language: "go".to_string(),
            implements: Vec::new(),
            methods: Vec::new(),
        });
    }
    syms
}

impl CodeGraphEngine for TestCodeGraphEngine {
    fn build_from_files(&self, commit: &str, files: &[FileEntry]) -> Arc<dyn CodeGraphIndex> {
        let mut parsed = HashMap::new();
        for f in files {
            let norm = normalize_rel_path(&f.path);
            if !supported_file(&norm) || f.content.len() > MAX_FILE_SIZE {
                continue;
            }
            let syms = parse_go_funcs(&norm, &f.content);
            parsed.insert(norm, syms);
        }
        Arc::new(TestCodeGraphIndex {
            commit: commit.to_string(),
            dirty_files: 0,
            files: parsed,
        })
    }
}

impl CodeGraphIndex for TestCodeGraphIndex {
    fn commit(&self) -> &str {
        &self.commit
    }

    fn dirty_files(&self) -> usize {
        self.dirty_files
    }

    fn with_dirty_files(&self, dirty_files: usize) -> Arc<dyn CodeGraphIndex> {
        let mut next = self.clone();
        next.dirty_files = dirty_files;
        Arc::new(next)
    }

    fn overlay(&self, dirty: &[FileEntry], deleted: &[String]) -> Arc<dyn CodeGraphIndex> {
        let mut next_files = self.files.clone();
        let mut touched: HashSet<String> = HashSet::new();
        for del in deleted {
            let norm = normalize_rel_path(del);
            if norm.is_empty() {
                continue;
            }
            next_files.remove(&norm);
            touched.insert(norm);
        }
        for f in dirty {
            let norm = normalize_rel_path(&f.path);
            if norm.is_empty() {
                continue;
            }
            touched.insert(norm.clone());
            if !supported_file(&norm) || f.content.len() > MAX_FILE_SIZE {
                next_files.remove(&norm);
                continue;
            }
            let syms = parse_go_funcs(&norm, &f.content);
            next_files.insert(norm, syms);
        }
        Arc::new(TestCodeGraphIndex {
            commit: self.commit.clone(),
            dirty_files: touched.len(),
            files: next_files,
        })
    }

    fn query_symbols(&self, _q: &SymbolsQuery) -> SymbolsResult {
        let mut symbols: Vec<Symbol> = self.files.values().flatten().cloned().collect();
        symbols.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
        SymbolsResult {
            commit: self.commit.clone(),
            dirty_files: self.dirty_files,
            cache_hit: false,
            total: symbols.len(),
            symbols,
        }
    }

    fn query_definition(&self, q: &DefinitionQuery) -> DefinitionResult {
        let mut defs = Vec::new();
        for syms in self.files.values() {
            for sym in syms {
                if sym.name == q.symbol && (q.container.is_empty() || sym.container == q.container)
                {
                    defs.push(DefinitionDetail {
                        symbol: sym.clone(),
                        members: Vec::new(),
                        implementers: Vec::new(),
                    });
                }
            }
        }
        DefinitionResult {
            commit: self.commit.clone(),
            definitions: defs,
        }
    }

    fn query_callers(&self, _q: &CallersQuery) -> CallersResult {
        CallersResult {
            commit: self.commit.clone(),
            total: 0,
            references: Vec::new(),
        }
    }

    fn query_search<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _q: &'a SearchQuery,
    ) -> BoxFuture<'a, SearchResult> {
        let commit = self.commit.clone();
        let dirty_files = self.dirty_files;
        Box::pin(async move {
            SearchResult {
                commit,
                dirty_files,
                cache_hit: false,
                model: "test".to_string(),
                total: 0,
                results: Vec::new(),
            }
        })
    }

    fn enclosing_symbol(&self, file: &str, line: usize) -> Option<EnclosingSymbolRef> {
        let norm = normalize_rel_path(file);
        let syms = self.files.get(&norm)?;
        let mut best: Option<(&Symbol, usize)> = None;
        for sym in syms {
            let end = sym.end_line.max(sym.line);
            if line < sym.line || line > end {
                continue;
            }
            let span = end - sym.line;
            if best.is_none_or(|(_, best_span)| span < best_span) {
                best = Some((sym, span));
            }
        }
        best.map(|(sym, _)| EnclosingSymbolRef {
            name: sym.name.clone(),
            kind: sym.kind.clone(),
            container: sym.container.clone(),
            line: sym.line,
            end_line: sym.end_line,
        })
    }
}

// ---------------------------------------------------------------------------
// Sandboxed backend wrappers (Go `execFallbackBackend` / `countingExecBackend`)

/// Wraps [`Fake`] while reporting `isolates() == true` so
/// `resolve_code_graph_index` and `run_code_graph_grep` exercise the sandboxed
/// `exec_in` (MicroVM) code path.
struct ExecFallbackBackend {
    inner: Arc<dyn Backend>,
    starts: Option<Arc<AtomicUsize>>,
}

impl Backend for ExecFallbackBackend {
    fn name(&self) -> &'static str {
        "sandbox-exec"
    }
    fn isolates(&self) -> bool {
        true
    }
    fn workspace_dir(&self, run_id: &str) -> String {
        self.inner.workspace_dir(run_id)
    }
    fn ensure_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        self.inner.ensure_workspace(ctx, run_id)
    }
    fn has_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>> {
        self.inner.has_workspace(ctx, run_id)
    }
    fn remove_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        self.inner.remove_workspace(ctx, run_id)
    }
    fn start<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        spec: ExecSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn Process>>> {
        if let Some(starts) = &self.starts {
            starts.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.start(ctx, run_id, spec)
    }
    fn read_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        self.inner.read_outbox(ctx, run_id)
    }
    fn remove_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, io::Result<()>> {
        self.inner.remove_outbox(ctx, run_id, names)
    }
    fn read_video_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        req: &'a VideoFilesRequest,
    ) -> BoxFuture<'a, io::Result<Vec<VideoFile>>> {
        self.inner.read_video_files(ctx, run_id, req)
    }
    fn open_workspace_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        rel: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, io::Result<(ProcessReader, u64)>> {
        self.inner.open_workspace_file(ctx, run_id, rel, limit)
    }
    fn cleanup<'a>(&'a self, ctx: &'a CancellationToken) -> BoxFuture<'a, io::Result<()>> {
        self.inner.cleanup(ctx)
    }
}

fn offline_runner(backend: Arc<dyn Backend>) -> Runner {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://offline.invalid/none")
        .expect("lazy pool");
    let mut r = Runner::new(Config::default(), pool, backend);
    r.code_graph = Some(Arc::new(TestCodeGraphEngine));
    r
}

fn init_code_graph_test_repo(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);
    for (rel, content) in files {
        let full = dir.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("mkdir parent");
        }
        std::fs::write(&full, content).expect("write file");
    }
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "initial commit"]);
}

fn assert_has_def(idx: &dyn CodeGraphIndex, sym: &str, want: usize) {
    let got = idx
        .query_definition(&DefinitionQuery {
            symbol: sym.to_string(),
            ..DefinitionQuery::default()
        })
        .definitions
        .len();
    assert_eq!(got, want, "symbol {sym:?} definitions = {got}, want {want}");
}

// ---------------------------------------------------------------------------
// Ported tests from `server/internal/runner/codegraph_worker_test.go`

#[tokio::test]
async fn code_graph_worker_dirty_cold_start_caches_clean_head() {
    for (name, fallback) in [("fake-local", false), ("sandbox-exec", true)] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake = Arc::new(Fake::new(tmp.path()));
        let ws = "cg-run";
        let root = PathBuf::from(fake.workspace_dir(ws));
        let orig_a = "package demo\n\nfunc CleanOriginal() {}\n";
        let orig_del = "package demo\n\nfunc WillBeDeleted() {}\n";
        init_code_graph_test_repo(&root, &[("a.go", orig_a), ("del.go", orig_del)]);

        // Dirty the working tree BEFORE the first (cold) codegraph query:
        // modify a.go, delete del.go, and add untracked b.go.
        std::fs::write(root.join("a.go"), "package demo\n\nfunc DirtyEdited() {}\n")
            .expect("edit a.go");
        std::fs::remove_file(root.join("del.go")).expect("remove del.go");
        std::fs::write(
            root.join("b.go"),
            "package demo\n\nfunc UntrackedNew() {}\n",
        )
        .expect("write b.go");

        let backend: Arc<dyn Backend> = if fallback {
            Arc::new(ExecFallbackBackend {
                inner: fake,
                starts: None,
            })
        } else {
            fake
        };
        let r = offline_runner(backend);
        let ctx = Ctx::new(CancellationToken::new());
        let env = HashMap::new();

        // 1. Cold query on dirty tree: must see dirty edits + untracked file,
        // omit deleted file, report dirty_files == 3, and cache the clean HEAD base.
        let (idx1, hit1) = r
            .resolve_code_graph_index(&ctx, ws, "", &env)
            .await
            .unwrap_or_else(|e| panic!("[{name}] cold dirty query: {e}"));
        assert!(!hit1, "[{name}] expected cold miss on first query");
        assert_eq!(idx1.dirty_files(), 3, "[{name}] idx1.dirty_files");
        assert_has_def(idx1.as_ref(), "DirtyEdited", 1);
        assert_has_def(idx1.as_ref(), "UntrackedNew", 1);
        assert_has_def(idx1.as_ref(), "CleanOriginal", 0);
        assert_has_def(idx1.as_ref(), "WillBeDeleted", 0);

        // 2. Second query while still dirty: must hit the clean HEAD cache and
        // apply the live overlay.
        let (idx2, hit2) = r
            .resolve_code_graph_index(&ctx, ws, "", &env)
            .await
            .unwrap_or_else(|e| panic!("[{name}] warm dirty query: {e}"));
        assert!(
            hit2,
            "[{name}] expected warm cache hit on second dirty query"
        );
        assert_eq!(idx2.dirty_files(), 3, "[{name}] idx2.dirty_files");
        assert_has_def(idx2.as_ref(), "DirtyEdited", 1);
        assert_has_def(idx2.as_ref(), "UntrackedNew", 1);
        assert_has_def(idx2.as_ref(), "CleanOriginal", 0);
        assert_has_def(idx2.as_ref(), "WillBeDeleted", 0);

        // 3. Revert working tree back to clean HEAD: must hit cache and return
        // exact clean HEAD symbols with zero leaked dirty/untracked symbols.
        std::fs::write(root.join("a.go"), orig_a).expect("restore a.go");
        std::fs::write(root.join("del.go"), orig_del).expect("restore del.go");
        std::fs::remove_file(root.join("b.go")).expect("remove b.go");

        let (idx3, hit3) = r
            .resolve_code_graph_index(&ctx, ws, "", &env)
            .await
            .unwrap_or_else(|e| panic!("[{name}] warm clean query after revert: {e}"));
        assert!(
            hit3,
            "[{name}] expected warm cache hit after reverting to HEAD"
        );
        assert_eq!(idx3.dirty_files(), 0, "[{name}] idx3.dirty_files");
        assert_has_def(idx3.as_ref(), "CleanOriginal", 1);
        assert_has_def(idx3.as_ref(), "WillBeDeleted", 1);
        assert_has_def(idx3.as_ref(), "DirtyEdited", 0);
        assert_has_def(idx3.as_ref(), "UntrackedNew", 0);
    }
}

struct MockFetcher {
    all: Vec<FileEntry>,
    read_head_err: Option<String>,
    forbid_read_head: bool,
}

impl CodeGraphFetcher for MockFetcher {
    fn read_all<'a>(&'a self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        let all = self.all.clone();
        Box::pin(async move { Ok(all) })
    }

    fn has_read_head(&self) -> bool {
        true
    }

    fn read_head<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _commit: &'a str,
        _paths: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        let forbid = self.forbid_read_head;
        let err = self.read_head_err.clone();
        Box::pin(async move {
            if forbid {
                panic!("read_head should not be called when only non-code files are dirty");
            }
            match err {
                Some(e) => Err(e),
                None => Ok(Vec::new()),
            }
        })
    }
}

#[tokio::test]
async fn resolve_code_graph_with_fetchers_read_head_fallback_and_non_code_dirty() {
    let ctx = Ctx::new(CancellationToken::new());
    let engine = TestCodeGraphEngine;
    let cache = CodeGraphCache::new(4);

    // 1. If read_head fails on a dirty cold miss, return the dirty working-tree
    // index uncached (never poisoning repoKey@commit).
    let fetcher1 = MockFetcher {
        all: vec![FileEntry {
            path: "a.go".to_string(),
            content: b"package p\nfunc DirtyOnly() {}\n".to_vec(),
        }],
        read_head_err: Some("permission denied".to_string()),
        forbid_read_head: false,
    };
    let (idx_dirty, hit) = resolve_code_graph_with_fetchers(
        &ctx,
        &engine,
        &cache,
        "r1:",
        "sha-1",
        &["a.go".to_string()],
        &[],
        &fetcher1,
    )
    .await
    .expect("fallback dirty query");
    assert!(!hit, "want hit=false");
    assert_eq!(idx_dirty.dirty_files(), 1, "want dirty=1");
    assert!(
        cache.get(&cache_key("r1:", "sha-1")).is_none(),
        "dirty cold build poisoned cache after read_head failure"
    );

    // 2. Non-code dirty files (e.g. README.md) must not block clean-base caching
    // or inflate dirty_files.
    let fetcher2 = MockFetcher {
        all: vec![FileEntry {
            path: "a.go".to_string(),
            content: b"package p\nfunc Clean() {}\n".to_vec(),
        }],
        read_head_err: None,
        forbid_read_head: true,
    };
    let (idx_clean, hit) = resolve_code_graph_with_fetchers(
        &ctx,
        &engine,
        &cache,
        "r1:",
        "sha-1",
        &["README.md".to_string()],
        &["NOTES.md".to_string()],
        &fetcher2,
    )
    .await
    .expect("non-code dirty query");
    assert!(!hit, "want hit=false");
    assert_eq!(idx_clean.dirty_files(), 0, "want dirty=0");
    assert!(
        cache.get(&cache_key("r1:", "sha-1")).is_some(),
        "expected clean base to be cached when only non-code files are dirty"
    );
}

#[tokio::test]
async fn code_graph_worker_grep_both_backends() {
    for (name, fallback) in [("fake-local", false), ("sandbox-exec", true)] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake = Arc::new(Fake::new(tmp.path()));
        let ws = "cg-grep";
        let root = PathBuf::from(fake.workspace_dir(ws));
        init_code_graph_test_repo(
            &root,
            &[
                (
                    "server/auth/cookie.go",
                    "package auth\n\ntype SessionStore struct{}\n\nfunc (s *SessionStore) RevokeCookie(id string) string {\n\treturn \"err_cookie_revoked:\" + id\n}\n",
                ),
                (
                    "server/auth/cookie_test.go",
                    "package auth\n\nfunc TestRevokeCookie() string {\n\treturn \"err_cookie_revoked:test\"\n}\n",
                ),
                (
                    "server/migrations/001.sql",
                    "-- err_cookie_revoked audit log\nCREATE TABLE audit (msg text);\n",
                ),
            ],
        );

        let starts = Arc::new(AtomicUsize::new(0));
        let backend: Arc<dyn Backend> = if fallback {
            Arc::new(ExecFallbackBackend {
                inner: fake,
                starts: Some(Arc::clone(&starts)),
            })
        } else {
            fake
        };
        let r = offline_runner(backend);
        let ctx = Ctx::new(CancellationToken::new());
        let env = HashMap::new();

        // Warm the commit index first so we can verify warm-cache grep makes only 1 guest exec.
        r.resolve_code_graph_index(&ctx, ws, "", &env)
            .await
            .unwrap_or_else(|e| panic!("[{name}] warm index: {e}"));
        starts.store(0, Ordering::SeqCst);

        let res = r
            .run_code_graph_grep(
                &ctx,
                ws,
                "",
                &GrepQuery {
                    pattern: "err_cookie_revoked".to_string(),
                    literal: true,
                    ..GrepQuery::default()
                },
                &env,
            )
            .await
            .unwrap_or_else(|e| panic!("[{name}] run_code_graph_grep: {e}"));
        if fallback {
            assert_eq!(
                starts.load(Ordering::SeqCst),
                1,
                "[{name}] warm sandboxed code_grep ran {} guest execs, want 1",
                starts.load(Ordering::SeqCst)
            );
        }
        assert_eq!(res.total, 3, "[{name}] unexpected grep total: {res:?}");
        assert_eq!(res.groups.len(), 3, "[{name}] unexpected groups: {res:?}");

        // Order: code -> config (.sql) -> test.
        let g0 = &res.groups[0];
        assert_eq!(g0.file, "server/auth/cookie.go", "[{name}] group[0].file");
        assert_eq!(
            g0.category, FILE_CATEGORY_CODE,
            "[{name}] group[0].category"
        );
        let enc = g0
            .enclosing
            .as_ref()
            .unwrap_or_else(|| panic!("[{name}] expected enclosing symbol on group[0]"));
        assert_eq!(enc.container, "SessionStore");
        assert_eq!(enc.name, "RevokeCookie");

        assert_eq!(res.groups[1].file, "server/migrations/001.sql");
        assert_eq!(res.groups[1].category, FILE_CATEGORY_CONFIG);
        assert!(res.groups[1].enclosing.is_none());

        assert_eq!(res.groups[2].file, "server/auth/cookie_test.go");
        assert_eq!(res.groups[2].category, FILE_CATEGORY_TEST);

        // Glob filter "*.sql" returns only the migration.
        let sql_res = r
            .run_code_graph_grep(
                &ctx,
                ws,
                "",
                &GrepQuery {
                    pattern: "err_cookie_revoked".to_string(),
                    glob: "*.sql".to_string(),
                    ..GrepQuery::default()
                },
                &env,
            )
            .await
            .unwrap_or_else(|e| panic!("[{name}] sql glob grep: {e}"));
        assert_eq!(
            sql_res.groups.len(),
            1,
            "[{name}] sql glob groups: {sql_res:?}"
        );
        assert_eq!(sql_res.groups[0].file, "server/migrations/001.sql");

        // Invalid regex surfaces an error instead of empty results.
        let bad = r
            .run_code_graph_grep(
                &ctx,
                ws,
                "",
                &GrepQuery {
                    pattern: "[unclosed".to_string(),
                    ..GrepQuery::default()
                },
                &env,
            )
            .await;
        assert!(bad.is_err(), "[{name}] expected error for invalid regex");
    }
}

// ---------------------------------------------------------------------------
// Additional unit tests for worker helpers & parsers

#[test]
fn path_normalization_and_supported_filtering() {
    assert_eq!(normalize_code_graph_path("  ./a/b/../c.go "), "a/c.go");
    assert_eq!(normalize_code_graph_path("a\\b\\c.rs"), "a/b/c.rs");
    assert_eq!(normalize_code_graph_path(""), "");
    assert_eq!(normalize_code_graph_path("."), "");
    assert_eq!(normalize_code_graph_path("/"), "");
    assert_eq!(normalize_code_graph_path(".."), "");
    assert_eq!(normalize_code_graph_path("../escape.go"), "");

    assert!(supported_file("src/main.rs"));
    assert!(supported_file("pkg/foo.go"));
    assert!(supported_file("app/View.swift"));
    assert!(supported_file("web/index.tsx"));
    assert!(supported_file("scripts/build.py"));
    assert!(!supported_file("README.md"));
    assert!(!supported_file("vendor/pkg/foo.go"));
    assert!(!supported_file("node_modules/pkg/index.ts"));
    assert!(!supported_file("target/debug/main.rs"));

    let filtered = filter_supported_code_graph_paths(&[
        "b.go".into(),
        "./a.rs".into(),
        "a.rs".into(),
        "README.md".into(),
        "vendor/x.go".into(),
        "../escape.go".into(),
        "bad\nname.go".into(),
    ]);
    assert_eq!(filtered, vec!["a.rs", "b.go"]);

    let merged = merge_missing_dirty_as_deleted(
        &["a.go".into(), "gone.go".into()],
        &[FileEntry {
            path: "a.go".into(),
            content: vec![],
        }],
        &["del.go".into()],
    );
    assert_eq!(merged, vec!["del.go", "gone.go"]);
}

#[test]
fn porcelain_and_status_output_parsing() {
    let raw = "abc123\n===STATUS===\n M a.go\n?? b.go\n D del.go\nR  old.go -> new.go\n M .vesper-run/tmp.go\n?? .lazyagents/state.go\n";
    let (commit, status) = parse_code_graph_status_output(raw);
    assert_eq!(commit, "abc123");
    let (dirty, deleted) = parse_git_porcelain_paths(&status);
    assert_eq!(dirty, vec!["a.go", "b.go", "new.go"]);
    assert_eq!(deleted, vec!["del.go", "old.go"]);

    let (c2, s2) = parse_code_graph_status_output("deadbeef\n");
    assert_eq!(c2, "deadbeef");
    assert_eq!(s2, "");
}

#[test]
fn git_cat_file_batch_and_framed_files_parsing() {
    let batch =
        b"sha1 blob 5\nhello\nHEAD:missing.go missing\nsha2 tree 3\nabc\nsha3 blob 3\nfoo\n";
    let paths = vec![
        "a.go".to_string(),
        "missing.go".to_string(),
        "dir".to_string(),
        "b.go".to_string(),
    ];
    let entries = parse_git_cat_file_batch(batch, &paths).expect("parse batch");
    assert_eq!(
        entries,
        vec![
            FileEntry {
                path: "a.go".into(),
                content: b"hello".to_vec(),
            },
            FileEntry {
                path: "b.go".into(),
                content: b"foo".to_vec(),
            },
        ]
    );

    assert!(parse_git_cat_file_batch(b"badheader\n", &["a.go".into()]).is_err());

    let framed = "noise line\nFILE src/a.rs\naGVsbG8=\nFILE bad.rs\n!!!notbase64!!!\nFILE src/b.rs\nd29ybGQ=\n";
    let parsed = parse_framed_code_graph_files(framed);
    assert_eq!(
        parsed,
        vec![
            FileEntry {
                path: "src/a.rs".into(),
                content: b"hello".to_vec(),
            },
            FileEntry {
                path: "src/b.rs".into(),
                content: b"world".to_vec(),
            },
        ]
    );
}

#[test]
fn ripgrep_args_and_exec_output_parsing() {
    let args = build_ripgrep_args(
        &GrepQuery {
            pattern: "foo".into(),
            literal: true,
            case_insensitive: true,
            glob: "*.rs".into(),
            ..GrepQuery::default()
        },
        "src",
    );
    let user_glob_pos = args.iter().position(|a| a == "*.rs").expect("user glob");
    let vendor_glob_pos = args
        .iter()
        .position(|a| a == "!vendor/**")
        .expect("ignored glob");
    assert!(
        user_glob_pos < vendor_glob_pos,
        "exclusions must follow positive user glob"
    );
    assert!(args.contains(&"-F".to_string()));
    assert!(args.contains(&"-i".to_string()));
    assert_eq!(args.last().map(String::as_str), Some("src"));

    let out = "abc123\n===STATUS===\n M a.go\n===ENGINE===\nrg\n===GREP===\n{\"type\":\"match\"}\n";
    let parsed = parse_code_graph_grep_exec_output(out);
    assert_eq!(parsed.commit, "abc123");
    assert_eq!(parsed.status_out, " M a.go\n");
    assert_eq!(parsed.engine, "rg");
    assert_eq!(parsed.grep_raw, "{\"type\":\"match\"}\n");
    assert_eq!(parsed.grep_err, "");

    let err_out = "abc123\n===STATUS===\n===ENGINE===\nrg\n===ERROR===\nregex parse error\n";
    let parsed_err = parse_code_graph_grep_exec_output(err_out);
    assert_eq!(parsed_err.engine, "rg");
    assert_eq!(parsed_err.grep_err, "regex parse error");
    assert_eq!(parsed_err.grep_raw, "");
}

#[test]
fn lru_cache_eviction_and_promotion() {
    let engine = TestCodeGraphEngine;
    let cache = CodeGraphCache::new(2);
    cache.put("k1", engine.build_from_files("c1", &[]));
    cache.put("k2", engine.build_from_files("c2", &[]));
    // Touch k1 so k2 becomes LRU.
    assert!(cache.get("k1").is_some());
    cache.put("k3", engine.build_from_files("c3", &[]));
    assert!(cache.get("k1").is_some());
    assert!(cache.get("k2").is_none());
    assert!(cache.get("k3").is_some());
}

#[tokio::test]
async fn resolve_code_graph_caches_dirty_overlay_until_contents_change() {
    struct DynamicDirtyFetcher {
        base_files: Vec<FileEntry>,
        dirty_content: std::sync::Mutex<Vec<u8>>,
    }
    impl CodeGraphFetcher for DynamicDirtyFetcher {
        fn read_all<'a>(&'a self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
            let files = self.base_files.clone();
            Box::pin(async move { Ok(files) })
        }
        fn has_read_files(&self) -> bool {
            true
        }
        fn read_files<'a>(
            &'a self,
            _ctx: &'a Ctx,
            paths: &'a [String],
        ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
            let content = self.dirty_content.lock().unwrap().clone();
            let out: Vec<FileEntry> = paths
                .iter()
                .map(|p| FileEntry {
                    path: p.clone(),
                    content: content.clone(),
                })
                .collect();
            Box::pin(async move { Ok(out) })
        }
    }

    let ctx = Ctx::new(CancellationToken::new());
    let engine = TestCodeGraphEngine;
    let cache = CodeGraphCache::new(4);
    let fetcher = DynamicDirtyFetcher {
        base_files: vec![FileEntry {
            path: "a.go".to_string(),
            content: b"package p\nfunc Base() {}\n".to_vec(),
        }],
        dirty_content: std::sync::Mutex::new(b"package p\nfunc DirtyV1() {}\n".to_vec()),
    };

    // Prime clean base commit in cache.
    let (_, hit0) = resolve_code_graph_with_fetchers(
        &ctx,
        &engine,
        &cache,
        "r1:",
        "sha-overlay",
        &[],
        &[],
        &fetcher,
    )
    .await
    .expect("prime base");
    assert!(!hit0);

    // First dirty query builds and caches the overlay.
    let dirty_paths = vec!["a.go".to_string()];
    let (idx1, hit1) = resolve_code_graph_with_fetchers(
        &ctx,
        &engine,
        &cache,
        "r1:",
        "sha-overlay",
        &dirty_paths,
        &[],
        &fetcher,
    )
    .await
    .expect("first dirty overlay");
    assert!(hit1);

    // Second dirty query with unchanged contents must reuse the exact same Arc.
    let (idx2, hit2) = resolve_code_graph_with_fetchers(
        &ctx,
        &engine,
        &cache,
        "r1:",
        "sha-overlay",
        &dirty_paths,
        &[],
        &fetcher,
    )
    .await
    .expect("cached dirty overlay");
    assert!(hit2);
    assert!(
        Arc::ptr_eq(&idx1, &idx2),
        "expected dirty overlay cache hit to reuse the exact Arc<dyn CodeGraphIndex>"
    );

    // Changing dirty content invalidates the cached overlay immediately.
    *fetcher.dirty_content.lock().unwrap() = b"package p\nfunc DirtyV2() {}\n".to_vec();
    let (idx3, hit3) = resolve_code_graph_with_fetchers(
        &ctx,
        &engine,
        &cache,
        "r1:",
        "sha-overlay",
        &dirty_paths,
        &[],
        &fetcher,
    )
    .await
    .expect("updated dirty overlay");
    assert!(hit3);
    assert!(
        !Arc::ptr_eq(&idx1, &idx3),
        "expected updated dirty file content to rebuild the overlay"
    );
}
