//! A run's code changes, read with git in its workspace.
//!
//! What a coding chat turn changed is read with git run by the runner in the
//! workspace, so the repository's own config is untrusted: nothing may run a
//! program from it (external diff, textconv, fsmonitor, clean filters) and
//! the output format is pinned.
//!
//! A checkout's directory is the `git_dir` argument ("" is the workspace root), as in
//! `git_batch.rs`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt};
use vesper_harness::core::TurnResult;
use vesper_harness::login_files::is_login_file;

use super::backend::ExecSpec;
use super::codechanges::{
    CODE_CHANGE_MAX_FILES, CodeChange, apply_code_change_budget, parse_code_changes,
    untracked_change,
};
use super::execution::Ctx;
use super::git_batch::{GitBatchRequest, GitBatchResult, run_git_batch};
use super::prepare::CHAT_BRANCH_CONFIG;
use super::runner_lifecycle::{RunCtx, Runner, redact};
use super::runner_start::allowed_scope;
use crate::personas::repos::valid_work_branch;
use crate::runs::PURPOSE_CHAT;

/// Bounds the tracked files' patch; the numstat is small.
pub const CODE_DIFF_READ_LIMIT: usize = 4 << 20;
/// Bounds one untracked file's patch.
pub const CODE_UNTRACKED_READ_LIMIT: usize = 1 << 20;
pub const CODE_CHANGES_TIMEOUT: Duration = Duration::from_secs(60);

#[allow(clippy::expect_used)] // a static pattern, checked by the tests
static COMMIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{40,64}$").expect("static commit regex"));

/// Leaves out what Vesper itself writes into the workspace.
pub const CODE_CHANGE_PATHSPEC: [&str; 5] = [
    "--",
    ".",
    ":(exclude,top).vesper-run",
    ":(exclude,top).lazyagents",
    ":(exclude,top)AGENTS.md",
];

/// Reads up to `limit` bytes of `r` and drains the rest; whether it was cut.
async fn read_limited(r: Option<impl AsyncRead + Unpin>, limit: usize) -> (Vec<u8>, bool) {
    let Some(mut r) = r else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = (limit + 1).saturating_sub(out.len());
                out.extend_from_slice(buf.get(..n.min(room)).unwrap_or_default());
            }
        }
    }
    let cut = out.len() > limit;
    out.truncate(limit);
    (out, cut)
}

/// Runs `body` bounded by [`CODE_CHANGES_TIMEOUT`], cancelling what it started when time is up.
async fn with_timeout<T>(ctx: &Ctx, body: impl AsyncFnOnce(&Ctx) -> Option<T>) -> Option<T> {
    let tctx = ctx.child();
    let cancel = tctx.cancel.clone();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(CODE_CHANGES_TIMEOUT).await;
        cancel.cancel();
    });
    let r = body(&tctx).await;
    timer.abort();
    r
}

/// Lists what changed in `run_id`'s workspace (in `git_dir`) since `base` on
/// `backend`, with no run context: [`Runner::code_changes`] for executors that
/// have the backend but no database (a zero-DB microVM runner node).
pub async fn workspace_code_changes(
    cancel: &tokio_util::sync::CancellationToken,
    backend: &dyn super::backend::Backend,
    run_id: &str,
    git_dir: &str,
    base: &str,
    env: &HashMap<String, String>,
) -> Result<Vec<CodeChange>, String> {
    let req = GitBatchRequest {
        mode: "code_changes".into(),
        base: base.into(),
        pathspec: CODE_CHANGE_PATHSPEC.iter().map(|s| s.to_string()).collect(),
        diff_limit: CODE_DIFF_READ_LIMIT,
        untracked_limit: CODE_UNTRACKED_READ_LIMIT,
        max_files: CODE_CHANGE_MAX_FILES,
        ..Default::default()
    };
    let res = run_git_batch(cancel, backend, run_id, git_dir, &req)
        .await
        .map_err(|e| e.to_string())?;
    build_code_changes(&res, run_id, env)
}

/// The changes a git batch read, budgeted and redacted.
pub fn build_code_changes(
    res: &GitBatchResult,
    run_id: &str,
    env: &HashMap<String, String>,
) -> Result<Vec<CodeChange>, String> {
    if let Some(fe) = res.get("filter_err") {
        return Err(format!("git config --list: exit {}", fe.code));
    }
    let ns = res.get("numstat");
    let Some(ns) = ns.filter(|r| r.code == 0 && !r.cut) else {
        let (code, cut) = ns.map_or((0, false), |r| (r.code, r.cut));
        return Err(format!("git diff --numstat: exit {code} (cut {cut})"));
    };
    let patch = res.get("patch");
    let Some(patch) = patch.filter(|r| r.code == 0) else {
        let code = patch.map_or(0, |r| r.code);
        return Err(format!("git diff [-p --unified=3]: exit {code}"));
    };
    let mut changes =
        parse_code_changes(&ns.data, &String::from_utf8_lossy(&patch.data), patch.cut)?;
    // Credential files never reach a review, even if the workspace-side
    // script (agent-reachable) let one through.
    changes
        .retain(|c| !is_login_file(&c.path) && !c.old_path.as_deref().is_some_and(is_login_file));
    let ls = res.get("ls_others");
    if ls.is_none_or(|r| r.code != 0) {
        let code = ls.map_or(0, |r| r.code);
        return Err(format!("git ls-files: exit {code}"));
    }
    let mut seen = 0;
    for rec in &res.records {
        let Some(name) = rec.key.strip_prefix("untracked\x00") else {
            continue;
        };
        if is_login_file(name) {
            continue;
        }
        if changes.len() >= CODE_CHANGE_MAX_FILES || seen >= CODE_CHANGE_MAX_FILES {
            break;
        }
        seen += 1;
        if rec.code > 1 {
            // exit 1 only says the files differ
            tracing::warn!(run = run_id, exit = rec.code, "diff untracked file");
            continue;
        }
        changes.push(untracked_change(
            name,
            &String::from_utf8_lossy(&rec.data),
            rec.cut,
        ));
    }
    let mut changes = apply_code_change_budget(changes);
    for c in &mut changes {
        c.path = redact(&c.path, env);
        if let Some(old) = &c.old_path {
            c.old_path = Some(redact(old, env));
        }
        if let Some(p) = &c.patch {
            c.patch = Some(redact(p, env));
        }
    }
    Ok(changes)
}

impl Runner {
    /// Runs git in the run's workspace (in `git_dir`) on any backend and returns stdout (read up to
    /// `limit`; the rest is drained), whether it was cut, and the exit code.
    pub async fn git_cmd(
        &self,
        ctx: &Ctx,
        run_id: &str,
        git_dir: &str,
        env: Option<&HashMap<String, String>>,
        limit: usize,
        args: &[&str],
    ) -> io::Result<(Vec<u8>, bool, i32)> {
        let mut argv: Vec<String> = [
            "git",
            "-c",
            "core.quotepath=off",
            "-c",
            "diff.external=",
            "-c",
            "core.pager=cat",
            "-c",
            "color.ui=false",
            "-c",
            "diff.noprefix=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.sshCommand=ssh",
            "-c",
            "core.askPass=",
            "-c",
            "credential.helper=",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "submodule.recurse=false",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        argv.extend(args.iter().map(|s| s.to_string()));
        let mut e = HashMap::from([
            ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
            ("GIT_OPTIONAL_LOCKS".to_string(), "0".to_string()),
            ("GIT_CONFIG_GLOBAL".to_string(), "/dev/null".to_string()),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ]);
        if let Some(env) = env {
            e.extend(env.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let short = uuid::Uuid::new_v4().to_string();
        let spec = ExecSpec {
            name: format!("vesper-git-{run_id}-{}", short.get(..8).unwrap_or(&short)),
            argv,
            env: e,
            dir: git_dir.to_string(),
            ..Default::default()
        };
        let proc = self.backend.start(&ctx.cancel, run_id, spec).await?;
        let ((out, cut), _) = tokio::join!(
            read_limited(proc.take_stdout(), limit),
            read_limited(proc.take_stderr(), 0),
        );
        let code = proc.wait().await;
        proc.close();
        Ok((out, cut, code?))
    }

    /// The commit a coding chat's turn starts from (`None` when the
    /// repository has none yet or git fails). It is kept by the runner,
    /// never in a file the agent could edit.
    pub async fn workspace_base(&self, ctx: &Ctx, ws: &str) -> Option<String> {
        let (out, _, code) = self
            .git_cmd(
                ctx,
                ws,
                "",
                None,
                1 << 10,
                &["rev-parse", "--verify", "-q", "HEAD"],
            )
            .await
            .ok()?;
        let base = String::from_utf8_lossy(&out).trim().to_string();
        (code == 0 && COMMIT_RE.is_match(&base)).then_some(base)
    }

    /// Neutralizes the clean/process filters the repository config defines:
    /// `git diff` of the working tree would run them. Config read here is
    /// only listed, never executed; the result is passed as command-line
    /// config.
    pub async fn repo_filter_env(
        &self,
        ctx: &Ctx,
        run_id: &str,
        git_dir: &str,
    ) -> Result<HashMap<String, String>, String> {
        let (out, code, err) = match self
            .git_cmd(
                ctx,
                run_id,
                git_dir,
                None,
                1 << 20,
                &["config", "--list", "-z"],
            )
            .await
        {
            Ok((out, _, code)) => (out, code, None),
            Err(err) => (Vec::new(), -1, Some(err)),
        };
        if err.is_some() || code != 0 {
            let err = err.map_or_else(|| "<nil>".to_string(), |e| e.to_string());
            return Err(format!("git config --list: exit {code}: {err}"));
        }
        let mut keys = Vec::new();
        let mut seen = HashSet::new();
        for rec in out.split(|b| *b == 0) {
            let rec = String::from_utf8_lossy(rec);
            let key = rec.split('\n').next().unwrap_or("");
            if key.starts_with("filter.")
                && (key.ends_with(".clean")
                    || key.ends_with(".process")
                    || key.ends_with(".smudge"))
                && seen.insert(key.to_string())
            {
                keys.push(key.to_string());
            }
        }
        let mut env = HashMap::from([("GIT_CONFIG_COUNT".to_string(), keys.len().to_string())]);
        for (i, k) in keys.into_iter().enumerate() {
            env.insert(format!("GIT_CONFIG_KEY_{i}"), k);
            env.insert(format!("GIT_CONFIG_VALUE_{i}"), String::new());
        }
        Ok(env)
    }

    /// Lists what changed in the workspace (in `git_dir`) since `base`:
    /// commits and uncommitted tracked changes (the working tree against
    /// base) plus new untracked files. Secrets in `env` are redacted from the
    /// result.
    pub async fn code_changes(
        &self,
        ctx: &Ctx,
        run_id: &str,
        git_dir: &str,
        base: &str,
        env: &HashMap<String, String>,
    ) -> Result<Vec<CodeChange>, String> {
        workspace_code_changes(
            &ctx.cancel,
            self.backend.as_ref(),
            run_id,
            git_dir,
            base,
            env,
        )
        .await
    }

    /// The changes a git batch read, budgeted and redacted.
    pub fn build_code_changes(
        &self,
        res: &GitBatchResult,
        run_id: &str,
        env: &HashMap<String, String>,
    ) -> Result<Vec<CodeChange>, String> {
        build_code_changes(res, run_id, env)
    }

    /// What a finished coding chat turn changed in `git_dir`, as the JSON
    /// stored on its assistant message: `[]` when nothing changed or the
    /// changes can't be read, which is logged and never fails the turn.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_code_changes(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        git_dir: &str,
        base: &str,
        env: &HashMap<String, String>,
        res: &TurnResult,
        code: i32,
        wait_err: Option<&str>,
    ) -> Vec<u8> {
        let none = b"[]".to_vec();
        if base.is_empty() || wait_err.is_some() || code != 0 || res.is_error || res.usage_limited {
            return none;
        }
        let run_id = c.run.id.to_string();
        let result = with_timeout(ctx, async |tctx: &Ctx| {
            Some(self.code_changes(tctx, &run_id, git_dir, base, env).await)
        })
        .await
        .unwrap_or_else(|| Err("context deadline exceeded".into()));
        let err = match result {
            Ok(changes) => match serde_json::to_vec(&changes) {
                Ok(raw) if !changes.is_empty() => return raw,
                Ok(_) => return none,
                Err(e) => e.to_string(),
            },
            Err(e) => e,
        };
        tracing::warn!(run = %c.run.id, %err, "code changes");
        self.event(
            ctx,
            c.run.id,
            "lifecycle",
            json!({"state": "code_changes_failed", "detail": redact(&err, env)}),
        )
        .await;
        none
    }

    /// The branches a coding chat's pre-push hook recorded it creating (in
    /// `git_dir`) that the remote now has (a push that failed after the hook
    /// ran leaves no remote-tracking ref), oldest first. The record is in a
    /// file the agent can edit, so only names a chat may create are kept.
    /// Empty when there are none or they can't be read, which never fails
    /// the turn.
    pub async fn chat_pushed_branches(&self, ctx: &Ctx, c: &RunCtx, git_dir: &str) -> Vec<String> {
        if c.run.purpose != PURPOSE_CHAT || !allowed_scope(&c.spec, "repo:write") {
            return Vec::new();
        }
        let id = c.run.id.to_string();
        with_timeout(ctx, async |tctx: &Ctx| {
            let (out, _, code) = self
                .git_cmd(
                    tctx,
                    &id,
                    git_dir,
                    None,
                    64 << 10,
                    &["config", "--get-all", CHAT_BRANCH_CONFIG],
                )
                .await
                .ok()?;
            if code != 0 {
                return None; // 1: nothing recorded
            }
            let remote = self
                .git_cmd(
                    tctx,
                    &id,
                    git_dir,
                    None,
                    1 << 20,
                    &[
                        "for-each-ref",
                        "--format=%(refname)",
                        "refs/remotes/origin/",
                    ],
                )
                .await;
            let remote = match remote {
                Ok((remote, _, 0)) => remote,
                Ok((_, _, code)) => {
                    tracing::warn!(run = %c.run.id, exit = code, "list pushed branches");
                    return None;
                }
                Err(err) => {
                    tracing::warn!(run = %c.run.id, %err, exit = -1, "list pushed branches");
                    return None;
                }
            };
            let remote = String::from_utf8_lossy(&remote);
            let pushed: std::collections::HashSet<&str> = remote
                .split('\n')
                .map(|r| {
                    let r = r.trim();
                    r.strip_prefix("refs/remotes/origin/").unwrap_or(r)
                })
                .collect();
            let mut names: Vec<String> = Vec::new();
            for name in String::from_utf8_lossy(&out).split('\n') {
                let name = name.trim();
                if valid_work_branch(name)
                    && pushed.contains(name)
                    && !names.iter().any(|n| n == name)
                {
                    names.push(name.to_string());
                }
            }
            Some(names)
        })
        .await
        .unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "codechanges_run_tests.rs"]
mod tests;
