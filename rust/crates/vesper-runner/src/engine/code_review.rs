//! Code reviews and push credentials of coding chats. Port of
//! `server/internal/runner/code_review.go`.
//!
//! A coding chat's Code dock shows each repository's branch against the
//! default branch, committed and uncommitted, while the persona works and
//! after the workspace is gone. The runner reads it with the same git it
//! reports a turn's changes with (`codechanges_run.rs`) and keeps the latest
//! in `chat_code_reviews`.
//!
//! Go reads the checkout's directory from the context (`inRepository`); here
//! it is a `git_dir` argument ("" is the workspace root).
//!
//! Go's `CodeReviewInterval` is a variable tests may change; here it is the
//! constant [`CODE_REVIEW_INTERVAL`].

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use vesper_core::error::AppError;

use super::codechanges::{
    CODE_CHANGE_MAX_FILES, CODE_REVIEW_MAX_FILE_BYTES, CODE_REVIEW_MAX_TREE_FILES,
    CODE_REVIEW_MAX_TREE_TOTAL_BYTES, CODE_REVIEW_OVERSIZE_FILE_BYTES, CodeChange, CodeReviewFile,
    apply_code_tree_budget_with_changed,
};
use super::codechanges_run::{
    CODE_CHANGE_PATHSPEC, CODE_CHANGES_TIMEOUT, CODE_DIFF_READ_LIMIT, CODE_UNTRACKED_READ_LIMIT,
};
use super::execution::{Ctx, cancellable, db};
use super::git_batch::{GitBatchRequest, GitBatchResult, GitSignatureEntry, run_git_batch};
use super::prepare::{SSH_DIR_ENV, SSH_KEY_ENV, env_name};
use super::runner::StopFn;
use super::runner_lifecycle::{RunCtx, Runner, redact};
use super::runner_start::allowed_scope;
use crate::runs::PURPOSE_CHAT;
use crate::store::code_review::{
    UpsertChatCodeReviewParams, set_chat_code_reviews_settled, upsert_chat_code_review,
};
use crate::store::{chat as qc, repositories as qrepo};

/// How often a running turn's workspace is checked for changes to show live
/// in the Live Turn Workbench.
pub const CODE_REVIEW_INTERVAL: Duration = Duration::from_secs(2);

/// Bounds the commits a review lists.
const REVIEW_COMMIT_LIMIT: usize = 100;

/// One commit a request ships or a review lists, as the card shows it (Go
/// `pushreq.Commit`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
}

/// Whether `s` is a full commit id (Go's `commitRe`, `^[0-9a-f]{40,64}$`).
pub fn is_commit(s: &str) -> bool {
    (40..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One repository's review, as stored.
#[derive(Debug, Default)]
struct ReviewSnapshot {
    branch: String,
    base: String,
    head: String,
    commits: Vec<Commit>,
    files: Vec<CodeChange>,
    dirty: bool,
    tree: Vec<CodeReviewFile>,
    tree_truncated: bool,
}

/// HEAD's blobs, kept across ticks while HEAD stays put.
#[derive(Debug, Default)]
struct HeadBlobs {
    size: HashMap<String, i64>,
    is_blob: HashSet<String>,
    data: HashMap<String, Vec<u8>>,
}

/// Caches HEAD tree blobs across live code-review ticks within a turn (keyed
/// by HEAD SHA) and skips redundant JSONB writes when the serialized tree is
/// unchanged.
#[derive(Debug, Default)]
pub struct RepoReviewCache {
    head: String,
    blobs: HeadBlobs,
    has_saved_tree: bool,
    saved_tree_json: Vec<u8>,
    saved_tree_trunc: bool,
}

/// A turn's review caches, one per repository.
#[derive(Debug, Default)]
pub struct CodeReviewCache {
    repos: Mutex<HashMap<String, Arc<tokio::sync::Mutex<RepoReviewCache>>>>,
}

impl CodeReviewCache {
    fn repo(&self, repo_url: &str) -> Arc<tokio::sync::Mutex<RepoReviewCache>> {
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(repos.entry(repo_url.to_string()).or_default())
    }
}

/// Parses `git log --format=%H%x1f%s%x1e` output.
pub fn parse_commit_list(out: &[u8]) -> Vec<Commit> {
    let mut commits = Vec::new();
    for rec in out.split(|b| *b == 0x1e) {
        let rec = String::from_utf8_lossy(rec);
        let Some((sha, subject)) = rec.trim().split_once('\x1f') else {
            continue;
        };
        if is_commit(sha) && commits.len() < REVIEW_COMMIT_LIMIT {
            commits.push(Commit {
                sha: sha.to_string(),
                subject: subject.to_string(),
            });
        }
    }
    commits
}

fn is_workspace_excluded(p: &str) -> bool {
    p.is_empty()
        || p == "AGENTS.md"
        || p == ".vesper-run"
        || p.starts_with(".vesper-run/")
        || p == ".lazyagents"
        || p.starts_with(".lazyagents/")
}

/// The lines a patch adds, without their `+`.
fn extract_added_content(patch: &str) -> String {
    let mut b = String::new();
    let mut first = true;
    for line in patch.split('\n') {
        if line.starts_with("@@") || line.starts_with('\\') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('+') {
            if !first {
                b.push('\n');
            }
            first = false;
            b.push_str(rest);
        }
    }
    b
}

/// One entry of a tar archive: its name and data (a symlink's target).
struct TarEntry {
    name: String,
    data: Vec<u8>,
}

/// A NUL-terminated header field.
fn tar_str(b: &[u8]) -> String {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(b.get(..end).unwrap_or_default()).into_owned()
}

/// A numeric header field: octal text, or base-256 when the high bit is set.
fn tar_num(b: &[u8]) -> Option<u64> {
    if b.first().is_some_and(|c| c & 0x80 != 0) {
        let mut n: u64 = 0;
        for (i, c) in b.iter().enumerate() {
            let c = if i == 0 { c & 0x7f } else { *c };
            n = n.checked_mul(256)?.checked_add(u64::from(c))?;
        }
        return Some(n);
    }
    let s = tar_str(b);
    let s = s.trim_matches(|c: char| c == ' ' || c == '\0');
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

/// The `key=value` records of a PAX extended header.
fn pax_records(body: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut rest = body;
    while !rest.is_empty() {
        let Some(sp) = rest.iter().position(|c| *c == b' ') else {
            break;
        };
        let Some(len) = std::str::from_utf8(rest.get(..sp).unwrap_or_default())
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
        else {
            break;
        };
        let (Some(rec), Some(next)) = (rest.get(sp + 1..len), rest.get(len..)) else {
            break;
        };
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(eq) = rec.iter().position(|c| *c == b'=') {
            let k = String::from_utf8_lossy(rec.get(..eq).unwrap_or_default()).into_owned();
            let v = String::from_utf8_lossy(rec.get(eq + 1..).unwrap_or_default()).into_owned();
            out.insert(k, v);
        }
        rest = next;
    }
    out
}

/// Reads the files and symlinks of a tar archive (as `git archive` writes
/// it), each file's data cut at `limit` bytes. Like Go's `tar.Reader` loop,
/// it stops at the first malformed header.
fn read_tar(data: &[u8], limit: usize) -> Vec<TarEntry> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let (mut long_name, mut long_link): (Option<String>, Option<String>) = (None, None);
    let mut pax: HashMap<String, String> = HashMap::new();
    while let Some(h) = pos.checked_add(512).and_then(|end| data.get(pos..end)) {
        if h.iter().all(|c| *c == 0) {
            break;
        }
        let Some(mut size) = h.get(124..136).and_then(tar_num) else {
            break;
        };
        if let Some(s) = pax.get("size").and_then(|s| s.parse::<u64>().ok()) {
            size = s;
        }
        let Ok(size) = usize::try_from(size) else {
            break;
        };
        let typ = h.get(156).copied().unwrap_or(0);
        let start = pos.saturating_add(512);
        let body = data
            .get(start..start.saturating_add(size).min(data.len()))
            .unwrap_or_default();
        pos = start.saturating_add(size.div_ceil(512).saturating_mul(512));
        match typ {
            b'x' => {
                pax = pax_records(body);
                continue;
            }
            b'g' => continue,
            b'L' => {
                long_name = Some(tar_str(body));
                continue;
            }
            b'K' => {
                long_link = Some(tar_str(body));
                continue;
            }
            _ => {}
        }
        let pax_now = std::mem::take(&mut pax);
        let ustar_name = {
            let name = tar_str(h.get(0..100).unwrap_or_default());
            let prefix = if h.get(257..262) == Some(b"ustar") {
                tar_str(h.get(345..500).unwrap_or_default())
            } else {
                String::new()
            };
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };
        let name = pax_now
            .get("path")
            .cloned()
            .or(long_name.take())
            .unwrap_or(ustar_name);
        let link = pax_now
            .get("linkpath")
            .cloned()
            .or(long_link.take())
            .unwrap_or_else(|| tar_str(h.get(157..257).unwrap_or_default()));
        if typ == b'5' {
            continue; // a directory
        }
        let name = name.strip_prefix("./").unwrap_or(&name).to_string();
        if typ == b'2' {
            out.push(TarEntry {
                name,
                data: link.into_bytes(),
            });
            continue;
        }
        out.push(TarEntry {
            name,
            data: body
                .get(..body.len().min(limit))
                .unwrap_or_default()
                .to_vec(),
        });
    }
    out
}

impl Runner {
    /// One trimmed line of git output, "" when the command fails.
    pub async fn git_line(&self, ctx: &Ctx, run_id: &str, git_dir: &str, args: &[&str]) -> String {
        match self
            .git_cmd(ctx, run_id, git_dir, None, 4 << 10, args)
            .await
        {
            Ok((out, _, 0)) => String::from_utf8_lossy(&out).trim().to_string(),
            _ => String::new(),
        }
    }

    /// `git log base..head`, newest first.
    pub async fn commit_list(
        &self,
        ctx: &Ctx,
        run_id: &str,
        git_dir: &str,
        base: &str,
        head: &str,
    ) -> Vec<Commit> {
        if base == head {
            return Vec::new();
        }
        let range = format!("{base}..{head}");
        match self
            .git_cmd(
                ctx,
                run_id,
                git_dir,
                None,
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

    /// Reads one checkout's review in a single workspace process call. `Ok(None)`
    /// when the repository has no commit yet; an error comes with what was
    /// read so far, which is not saved.
    async fn snapshot(
        &self,
        ctx: &Ctx,
        run_id: &str,
        git_dir: &str,
        env: &HashMap<String, String>,
        cache: Option<&mut RepoReviewCache>,
    ) -> Result<Option<ReviewSnapshot>, String> {
        let cached_head = cache.as_ref().map(|c| c.head.clone()).unwrap_or_default();
        let req = GitBatchRequest {
            mode: "snapshot".into(),
            cached_head,
            pathspec: CODE_CHANGE_PATHSPEC.iter().map(|s| s.to_string()).collect(),
            diff_limit: CODE_DIFF_READ_LIMIT,
            untracked_limit: CODE_UNTRACKED_READ_LIMIT,
            max_files: CODE_CHANGE_MAX_FILES,
            max_tree_files: CODE_REVIEW_MAX_TREE_FILES,
            max_file_bytes: CODE_REVIEW_MAX_FILE_BYTES,
            oversize_file_bytes: CODE_REVIEW_OVERSIZE_FILE_BYTES,
            max_tree_total_bytes: CODE_REVIEW_MAX_TREE_TOTAL_BYTES,
            ..Default::default()
        };
        let res = run_git_batch(&ctx.cancel, self.backend.as_ref(), run_id, git_dir, &req)
            .await
            .map_err(|e| e.to_string())?;
        let head_rec = res.get("head");
        let head = head_rec
            .map(|r| String::from_utf8_lossy(&r.data).trim().to_string())
            .unwrap_or_default();
        if head_rec.is_none_or(|r| r.code != 0) || !is_commit(&head) {
            return Ok(None);
        }
        let text = |key: &str| {
            res.get(key)
                .map(|r| String::from_utf8_lossy(&r.data).trim().to_string())
                .unwrap_or_default()
        };
        let mut base = text("base");
        if !is_commit(&base) {
            base = head.clone();
        }
        let commits = match res.get("commits") {
            Some(cr) if cr.code == 0 => parse_commit_list(&cr.data),
            _ => Vec::new(),
        };
        let mut s = ReviewSnapshot {
            branch: text("branch"),
            head: head.clone(),
            base,
            commits,
            ..Default::default()
        };
        s.files = self.build_code_changes(&res, run_id, env)?;
        if res.get("filter_err").is_some() {
            return Ok(Some(s));
        }
        s.dirty = res
            .get("status")
            .is_some_and(|r| r.code == 0 && !r.data.is_empty());
        let (tree, truncated) = self
            .branch_tree(ctx, run_id, git_dir, &res, &head, &s.files, env, cache)
            .await;
        s.tree = tree;
        s.tree_truncated = truncated;
        Ok(Some(s))
    }

    /// Reads the full non-ignored, non-excluded file tree for the checkout's
    /// current branch state along with bounded text contents for viewing.
    #[allow(clippy::too_many_arguments)]
    async fn branch_tree(
        &self,
        ctx: &Ctx,
        run_id: &str,
        git_dir: &str,
        res: &GitBatchResult,
        head: &str,
        files: &[CodeChange],
        env: &HashMap<String, String>,
        cache: Option<&mut RepoReviewCache>,
    ) -> (Vec<CodeReviewFile>, bool) {
        let Some(ls) = res.get("ls_tree_files").filter(|r| r.code == 0) else {
            return (Vec::new(), false);
        };
        let mut deleted: HashSet<String> = HashSet::new();
        if let Some(del) = res.get("ls_deleted") {
            for rec in del.data.split(|b| *b == 0) {
                if !rec.is_empty() {
                    deleted.insert(String::from_utf8_lossy(rec).into_owned());
                }
            }
        }
        let mut changed_by_path: HashMap<String, &CodeChange> = HashMap::new();
        for ch in files {
            if ch.status == "deleted" {
                deleted.insert(ch.path.clone());
                continue;
            }
            if ch.status == "renamed"
                && let Some(old) = &ch.old_path
            {
                deleted.insert(old.clone());
            }
            changed_by_path.insert(ch.path.clone(), ch);
        }

        let mut path_set: HashSet<String> = HashSet::new();
        for rec in ls.data.split(|b| *b == 0) {
            let p = String::from_utf8_lossy(rec).into_owned();
            if is_workspace_excluded(&p) || deleted.contains(&p) {
                continue;
            }
            path_set.insert(p);
        }
        for p in changed_by_path.keys() {
            if is_workspace_excluded(p) || deleted.contains(p) {
                continue;
            }
            path_set.insert(p.clone());
        }
        let mut paths: Vec<String> = path_set.into_iter().collect();
        paths.sort();
        let mut tree_truncated = false;
        if paths.len() > CODE_REVIEW_MAX_TREE_FILES {
            paths.truncate(CODE_REVIEW_MAX_TREE_FILES);
            tree_truncated = true;
        }

        let oversize = usize::try_from(CODE_REVIEW_OVERSIZE_FILE_BYTES).unwrap_or(usize::MAX);
        let mut local: HeadBlobs;
        let blobs: &mut HeadBlobs = match cache {
            Some(rc) if rc.head == head && !head.is_empty() => {
                // If a previously unarchived unchanged file in a large repo
                // became dirty on the same HEAD, populate it lazily so tree
                // contents stay complete.
                let mut filter_env: Option<HashMap<String, String>> = None;
                for p in &paths {
                    let Some(ch) = changed_by_path.get(p) else {
                        continue;
                    };
                    if ch.binary
                        || !rc.blobs.is_blob.contains(p)
                        || rc.blobs.size.get(p).copied().unwrap_or(0)
                            > CODE_REVIEW_OVERSIZE_FILE_BYTES
                        || rc.blobs.data.contains_key(p)
                    {
                        continue;
                    }
                    if filter_env.is_none() {
                        filter_env = Some(
                            self.repo_filter_env(ctx, run_id, git_dir)
                                .await
                                .unwrap_or_default(),
                        );
                    }
                    let spec = format!("HEAD:{p}");
                    if let Ok((raw, _, 0)) = self
                        .git_cmd(
                            ctx,
                            run_id,
                            git_dir,
                            filter_env.as_ref(),
                            oversize + 1,
                            &["show", &spec],
                        )
                        .await
                    {
                        rc.blobs.data.insert(p.clone(), raw);
                    }
                }
                &mut rc.blobs
            }
            cache => {
                let mut b = HeadBlobs::default();
                if let Some(tree) = res.get("ls_tree").filter(|r| r.code == 0) {
                    for rec in tree.data.split(|c| *c == 0) {
                        if rec.is_empty() {
                            continue;
                        }
                        let rec = String::from_utf8_lossy(rec);
                        let Some((meta, p)) = rec.split_once('\t') else {
                            continue;
                        };
                        if is_workspace_excluded(p) {
                            continue;
                        }
                        let fields: Vec<&str> = meta.split_whitespace().collect();
                        if fields.len() < 4 {
                            continue;
                        }
                        if fields.get(1) == Some(&"blob") {
                            b.is_blob.insert(p.to_string());
                            if let Some(n) = fields.get(3).and_then(|n| n.parse::<i64>().ok()) {
                                b.size.insert(p.to_string(), n);
                            }
                        }
                    }
                }
                for rec in &res.records {
                    if rec.key.starts_with("tar\x00") {
                        for entry in read_tar(&rec.data, oversize + 1) {
                            b.data.insert(entry.name, entry.data);
                        }
                    } else if let Some(name) = rec.key.strip_prefix("show\x00") {
                        b.data.insert(name.to_string(), rec.data.clone());
                    }
                }
                match cache {
                    Some(rc) => {
                        rc.head = head.to_string();
                        rc.blobs = b;
                        &mut rc.blobs
                    }
                    None => {
                        local = b;
                        &mut local
                    }
                }
            }
        };

        let mut entries = Vec::with_capacity(paths.len());
        let mut budget_changed: HashSet<String> = HashSet::new();
        for p in &paths {
            let redacted_path = redact(p, env);
            let ch = changed_by_path.get(p);
            if ch.is_some() {
                budget_changed.insert(redacted_path.clone());
            }
            let mut f = CodeReviewFile {
                path: redacted_path,
                size: blobs.size.get(p).copied().unwrap_or(0),
                binary: ch.is_some_and(|c| c.binary),
                ..Default::default()
            };
            if blobs.is_blob.contains(p) {
                if f.size > CODE_REVIEW_OVERSIZE_FILE_BYTES {
                    f.truncated = true;
                } else if let Some(raw) = blobs.data.get(p) {
                    if raw.contains(&0) {
                        f.binary = true;
                    } else if !f.binary {
                        if f.size == 0 {
                            f.size = i64::try_from(raw.len()).unwrap_or(i64::MAX);
                        }
                        f.content = Some(redact(&String::from_utf8_lossy(raw), env));
                    }
                }
            } else if let Some(ch) = ch
                && !f.binary
            {
                if let Some(patch) = &ch.patch {
                    let s = redact(&extract_added_content(patch), env);
                    f.size = i64::try_from(s.len()).unwrap_or(i64::MAX);
                    f.content = Some(s);
                } else if ch.truncated {
                    f.truncated = true;
                }
            }
            entries.push(f);
        }
        let (out, budget_truncated) = apply_code_tree_budget_with_changed(entries, &budget_changed);
        (out, tree_truncated || budget_truncated)
    }

    /// Reads and stores the review of every checkout the chat has. Failures
    /// are logged and never fail the turn. `live` marks a review taken while
    /// the turn runs; a final one settles the chat's earlier reviews first.
    pub async fn save_code_reviews(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        sensitive: &HashMap<String, String>,
        live: bool,
        cache: Option<&CodeReviewCache>,
    ) {
        let Ok(Some(chat)) = cancellable(ctx, async {
            qc::chat_session_for_run(&self.pool, Some(c.run.id))
                .await
                .map_err(db)
        })
        .await
        else {
            return;
        };
        if !live
            && let Err(err) = cancellable(ctx, async {
                set_chat_code_reviews_settled(&self.pool, chat.id)
                    .await
                    .map_err(db)
            })
            .await
        {
            tracing::warn!(run = %c.run.id, %err, "settle code reviews");
        }
        let Ok(repos) = cancellable(ctx, async {
            qrepo::chat_repositories(&self.pool, chat.id)
                .await
                .map_err(db)
        })
        .await
        else {
            return;
        };
        let tctx = ctx.child();
        let timer = {
            let cancel = tctx.cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(CODE_CHANGES_TIMEOUT).await;
                cancel.cancel();
            })
        };
        let run_id = c.run.id.to_string();
        for repo in &repos {
            let rc = cache.map(|cache| cache.repo(&repo.repo_url));
            let mut guard = match &rc {
                Some(rc) => Some(rc.lock().await),
                None => None,
            };
            let snap = self
                .snapshot(
                    &tctx,
                    &run_id,
                    &repo.directory,
                    sensitive,
                    guard.as_deref_mut(),
                )
                .await;
            let s = match snap {
                Ok(Some(s)) => s,
                Ok(None) => continue,
                Err(err) => {
                    tracing::warn!(run = %c.run.id, repo = %repo.repo_url, %err, "code review");
                    continue;
                }
            };
            let commits = serde_json::to_value(&s.commits).unwrap_or(Value::Null);
            let files = serde_json::to_value(&s.files).unwrap_or(Value::Null);
            let tree = serde_json::to_vec(&s.tree).unwrap_or_default();
            let tree_changed = guard.as_ref().is_none_or(|rc| {
                !rc.has_saved_tree
                    || tree != rc.saved_tree_json
                    || s.tree_truncated != rc.saved_tree_trunc
            });
            let tree_arg = if tree_changed {
                serde_json::from_slice::<Value>(&tree).ok()
            } else {
                None
            };
            let p = UpsertChatCodeReviewParams {
                chat_id: chat.id,
                repo_url: repo.repo_url.clone(),
                branch: Some(s.branch.clone()).filter(|b| !b.is_empty()),
                base_sha: Some(s.base.clone()),
                head_sha: Some(s.head.clone()),
                commits,
                files,
                dirty: s.dirty,
                live,
                tree_truncated: s.tree_truncated,
                tree: tree_arg,
            };
            if let Err(err) = cancellable(ctx, async {
                upsert_chat_code_review(&self.pool, &p).await.map_err(db)
            })
            .await
            {
                tracing::warn!(run = %c.run.id, %err, "save code review");
                continue;
            }
            if let Some(rc) = guard.as_deref_mut()
                && tree_changed
            {
                rc.has_saved_tree = true;
                rc.saved_tree_json = tree;
                rc.saved_tree_trunc = s.tree_truncated;
            }
        }
        timer.abort();
    }

    /// Changes whenever a checkout's commits, files or diff sizes do; the
    /// watcher refreshes the review only then. All checkouts are inspected
    /// in a single workspace process call.
    async fn review_signature(&self, ctx: &Ctx, c: &RunCtx) -> String {
        let Ok(Some(chat)) = cancellable(ctx, async {
            qc::chat_session_for_run(&self.pool, Some(c.run.id))
                .await
                .map_err(db)
        })
        .await
        else {
            return String::new();
        };
        let repos = match cancellable(ctx, async {
            qrepo::chat_repositories(&self.pool, chat.id)
                .await
                .map_err(db)
        })
        .await
        {
            Ok(repos) if !repos.is_empty() => repos,
            _ => return String::new(),
        };
        let req = GitBatchRequest {
            mode: "signature".into(),
            pathspec: CODE_CHANGE_PATHSPEC.iter().map(|s| s.to_string()).collect(),
            repos: repos
                .iter()
                .map(|r| GitSignatureEntry {
                    dir: r.directory.clone(),
                })
                .collect(),
            ..Default::default()
        };
        let Ok(res) = run_git_batch(
            &ctx.cancel,
            self.backend.as_ref(),
            &c.run.id.to_string(),
            "",
            &req,
        )
        .await
        else {
            return String::new();
        };
        let mut b = Vec::new();
        for (i, repo) in repos.iter().enumerate() {
            let st = res.get(&format!("sig\x00{i}\x00status"));
            let ns = res.get(&format!("sig\x00{i}\x00numstat"));
            if st.is_none() && ns.is_none() {
                continue;
            }
            b.extend_from_slice(repo.repo_url.as_bytes());
            b.extend_from_slice(st.map(|r| r.data.as_slice()).unwrap_or_default());
            b.extend_from_slice(ns.map(|r| r.data.as_slice()).unwrap_or_default());
        }
        String::from_utf8_lossy(&b).into_owned()
    }

    /// Keeps a coding chat's review live while its turn runs, and returns a
    /// turn-scoped cache and a stop that waits for the watcher to finish.
    pub async fn watch_code_review(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        sensitive: &HashMap<String, String>,
    ) -> (Option<Arc<CodeReviewCache>>, StopFn) {
        if c.run.purpose != PURPOSE_CHAT || !allowed_scope(&c.spec, "repo:write") {
            return (None, StopFn::noop());
        }
        let cache = Arc::new(CodeReviewCache::default());
        let wctx = ctx.child();
        let task = {
            let (r, c, env, cache, wctx) = (
                Arc::clone(self),
                c.clone(),
                sensitive.clone(),
                Arc::clone(&cache),
                wctx.clone(),
            );
            tokio::spawn(async move {
                let mut t = tokio::time::interval_at(
                    tokio::time::Instant::now() + CODE_REVIEW_INTERVAL,
                    CODE_REVIEW_INTERVAL,
                );
                t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let mut last = r.review_signature(&wctx, &c).await;
                loop {
                    tokio::select! {
                        () = wctx.cancel.cancelled() => return,
                        _ = t.tick() => {}
                    }
                    let sig = r.review_signature(&wctx, &c).await;
                    if sig == last || wctx.is_cancelled() {
                        continue;
                    }
                    last = sig;
                    r.save_code_reviews(&wctx, &c, &env, true, Some(&cache))
                        .await;
                }
            })
        };
        let stop = StopFn::new(move || {
            Box::pin(async move {
                wctx.cancel.cancel();
                let _ = task.await;
            })
        });
        (Some(cache), stop)
    }

    /// A coding chat turn's environment without anything that can push:
    /// personas ask with request_push and the runner ships what the person
    /// approves. Setup, checkpoints and staging still get the credentials, in
    /// their own containers. Never fails (Go returns no error).
    pub fn without_push_credentials(
        &self,
        env: &HashMap<String, String>,
    ) -> Result<HashMap<String, String>, AppError> {
        let mut out = env.clone();
        for k in [
            "GH_TOKEN".to_string(),
            "GITHUB_TOKEN".to_string(),
            env_name("git:pat"),
            SSH_KEY_ENV.to_string(),
        ] {
            out.remove(&k);
        }
        out.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
        Ok(out)
    }

    /// The workspace's GitHub token for the run's project, "" when none.
    pub async fn git_token(&self, c: &RunCtx) -> Result<String, AppError> {
        let Some(secrets) = &self.secrets else {
            return Ok(String::new());
        };
        match secrets.reveal(c.run.workspace_id, "git:pat").await {
            Ok(v) => Ok(v),
            Err(AppError::NotFound | AppError::NoSecretsKey(_)) => Ok(String::new()),
            Err(e) => Err(e),
        }
    }

    /// Ends the git part of a coding chat's setup: what follows (the
    /// repository's dependency installs, which run its own scripts) and the
    /// turn itself get no credential that can push. The SSH key file is
    /// removed too, as the turn shares the home volume it was written to.
    /// Never fails (Go returns no error).
    pub fn chat_setup_credentials_done(&self, c: &RunCtx) -> Result<String, AppError> {
        if c.run.purpose != PURPOSE_CHAT || !allowed_scope(&c.spec, "repo:write") {
            return Ok(String::new());
        }
        Ok(format!(
            "rm -f \"${{{SSH_DIR_ENV}:-$PWD/.vesper-run/ssh}}/id\"\nunset GH_TOKEN GITHUB_TOKEN {} {SSH_KEY_ENV}\nexport GIT_TERMINAL_PROMPT=0\n",
            env_name("git:pat")
        ))
    }
}

#[cfg(test)]
#[path = "code_review_tests.rs"]
mod tests;
