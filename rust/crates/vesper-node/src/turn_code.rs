//! What a finished coding turn leaves behind in its repository checkouts: the
//! code changes since each checkout's base, and the work branches it pushed.
//!
//! This is the node-side port of the legacy runner's reads
//! (`vesper-runner/src/engine/codechanges_run.rs`, the `code_changes` mode of
//! `git_batch.rs`, and `chat_repositories.rs::chat_repository_code_changes`),
//! for executors that run git on the node itself. The repository is written
//! by the agent, so its config is untrusted: nothing here may run a program
//! from it (external diff, textconv, fsmonitor, clean filters, hooks).
//!
//! The control plane validates branch names; nothing is filtered here.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use vesper_harness::login_files::is_login_file;
use vesper_proto::codechanges::{
    CODE_CHANGE_MAX_FILES, CodeChange, apply_code_change_budget, parse_code_changes,
    untracked_change,
};
use vesper_proto::runner_node::{
    RepoCheckoutSpec, RunnerTurnEvent, TURN_CODE_CHANGES_STATE, TURN_REPOSITORY_BRANCHES_STATE,
};

use crate::git::resolve_repo_target_dir;
use crate::turn_common::TurnRedactor;

/// Git config key the checkout's setup records its starting commit under
/// (`git config vesper.base`, see `vesper-runner-base`'s `repositories/setup.rs`).
const BASE_CONFIG: &str = "vesper.base";
/// Git config key listing the work branches a chat created (`BRANCH_CONFIG` in
/// `vesper-runner-base/src/repositories/setup.rs`; vesper-node can't depend on it).
const BRANCH_CONFIG: &str = "vesper.branch";

/// Bounds the tracked files' patch; the numstat is small.
const DIFF_READ_LIMIT: usize = 4 << 20;
/// Bounds one untracked file's patch.
const UNTRACKED_READ_LIMIT: usize = 1 << 20;
/// Bounds all git work for one checkout.
const CHECKOUT_TIMEOUT: Duration = Duration::from_secs(60);

/// Leaves out what Vesper itself writes into the workspace.
const PATHSPEC: [&str; 5] = [
    "--",
    ".",
    ":(exclude,top).vesper-run",
    ":(exclude,top).lazyagents",
    ":(exclude,top)AGENTS.md",
];

/// What a turn changed and pushed, across its checkouts.
#[derive(Debug, Default)]
pub struct TurnCode {
    pub changes: Vec<CodeChange>,
    /// Work branches the turn pushed, by repository URL.
    pub branches: BTreeMap<String, Vec<String>>,
}

impl TurnCode {
    /// The lifecycle events reporting it (none for what is empty).
    pub fn events(&self) -> Vec<RunnerTurnEvent> {
        let mut out = Vec::new();
        if !self.changes.is_empty() {
            out.push(RunnerTurnEvent::RunEvent {
                event_type: "lifecycle".into(),
                payload: serde_json::json!({
                    "state": TURN_CODE_CHANGES_STATE,
                    "changes": self.changes,
                }),
            });
        }
        if !self.branches.is_empty() {
            out.push(RunnerTurnEvent::RunEvent {
                event_type: "lifecycle".into(),
                payload: serde_json::json!({
                    "state": TURN_REPOSITORY_BRANCHES_STATE,
                    "branches": self.branches,
                }),
            });
        }
        out
    }
}

/// Records each fresh checkout's current commit as `vesper.base`, as the
/// legacy setup script did once after cloning; an existing value is kept.
pub async fn record_bases(workspace_dir: &Path, checkouts: &[RepoCheckoutSpec]) {
    for checkout in checkouts {
        let Ok(dir) = resolve_repo_target_dir(workspace_dir, &checkout.target_dir) else {
            continue;
        };
        let work = async {
            if base_of(&dir).await.is_some() {
                return;
            }
            let Some(head) =
                git(&dir, &[], &["rev-parse", "--verify", "-q", "HEAD"], 1 << 10).await
            else {
                return;
            };
            let head = String::from_utf8_lossy(&head.data).trim().to_string();
            if head.is_empty() || head.len() > 64 {
                return;
            }
            git(&dir, &[], &["config", BASE_CONFIG, &head], 1 << 10).await;
        };
        if tokio::time::timeout(CHECKOUT_TIMEOUT, work).await.is_err() {
            tracing::warn!(repo = %checkout.clone_url, "record checkout base timed out");
        }
    }
}

/// Reads the changes and pushed branches of every checkout. `read_changes` is
/// false for a turn that failed (its changes are not reported, as before).
/// Failures are logged and never fail the turn.
pub async fn collect(
    workspace_dir: &Path,
    checkouts: &[RepoCheckoutSpec],
    read_changes: bool,
    redactor: &TurnRedactor,
) -> TurnCode {
    let mut out = TurnCode::default();
    let mut all: Vec<CodeChange> = Vec::new();
    for checkout in checkouts {
        let dir = match resolve_repo_target_dir(workspace_dir, &checkout.target_dir) {
            Ok(d) => d,
            Err(err) => {
                tracing::warn!(repo = %checkout.clone_url, %err, "turn code: checkout dir");
                continue;
            }
        };
        let repo_url = checkout.clone_url.clone();
        let read = async {
            let mut changes = Vec::new();
            if read_changes {
                match code_changes(&dir, redactor).await {
                    Ok(c) => changes = c,
                    Err(err) => {
                        tracing::warn!(repo = %repo_url, %err, "turn code: code changes");
                    }
                }
            }
            (changes, pushed_branches(&dir).await)
        };
        let Ok((mut changes, branches)) = tokio::time::timeout(CHECKOUT_TIMEOUT, read).await else {
            tracing::warn!(repo = %repo_url, "turn code: timed out");
            continue;
        };
        for c in &mut changes {
            c.repository = repo_url.clone();
        }
        all.extend(changes);
        if !branches.is_empty() {
            out.branches.entry(repo_url).or_default().extend(branches);
        }
    }
    out.changes = apply_code_change_budget(all);
    out
}

fn is_commit(s: &str) -> bool {
    (40..=64).contains(&s.len()) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The checkout's recorded base commit (`git config --get vesper.base`).
async fn base_of(dir: &Path) -> Option<String> {
    let out = git(dir, &[], &["config", "--get", BASE_CONFIG], 1024).await?;
    let base = String::from_utf8_lossy(&out.data).trim().to_string();
    (out.code == 0 && is_commit(&base)).then_some(base)
}

/// Work branches the chat recorded (`git config --get-all vesper.branch`)
/// that the remote now has (`refs/remotes/origin/`: a push that failed after
/// the hook ran leaves no remote-tracking ref), oldest first, deduplicated.
/// Mirrors `Runner::chat_pushed_branches` minus `valid_work_branch`.
async fn pushed_branches(dir: &Path) -> Vec<String> {
    let Some(recorded) = git(dir, &[], &["config", "--get-all", BRANCH_CONFIG], 64 << 10).await
    else {
        return Vec::new();
    };
    if recorded.code != 0 {
        return Vec::new(); // 1: nothing recorded
    }
    let Some(remote) = git(
        dir,
        &[],
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/remotes/origin/",
        ],
        1 << 20,
    )
    .await
    else {
        return Vec::new();
    };
    if remote.code != 0 {
        tracing::warn!(exit = remote.code, "turn code: list pushed branches");
        return Vec::new();
    }
    let remote = String::from_utf8_lossy(&remote.data);
    let pushed: HashSet<&str> = remote
        .split('\n')
        .map(|r| {
            let r = r.trim();
            r.strip_prefix("refs/remotes/origin/").unwrap_or(r)
        })
        .collect();
    let mut names: Vec<String> = Vec::new();
    for name in String::from_utf8_lossy(&recorded.data).split('\n') {
        let name = name.trim();
        if !name.is_empty() && pushed.contains(name) && !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// What changed in `dir` since its base: commits and uncommitted tracked
/// changes (the working tree against base) plus new untracked files, as the
/// `code_changes` mode of the legacy git batch read them. `[]` without a base.
async fn code_changes(dir: &Path, redactor: &TurnRedactor) -> Result<Vec<CodeChange>, String> {
    let Some(base) = base_of(dir).await else {
        return Ok(Vec::new());
    };
    // Clean/process/smudge filters from the repository's config would run on
    // a working-tree diff: neutralize each one on the command line.
    let filter_env = filter_env(dir).await?;
    let env = filter_env.as_slice();

    let diff = |extra: &[&str]| -> Vec<String> {
        let mut a: Vec<String> = [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ]
        .map(String::from)
        .to_vec();
        a.extend(extra.iter().map(|s| s.to_string()));
        a.push(base.clone());
        a
    };

    // Credential files are never diffed, whatever .gitignore says: name them
    // first and exclude them from the pathspec.
    let names = git_owned(
        dir,
        env,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-only",
            "-z",
            &base,
        ]
        .into_iter()
        .map(String::from)
        .chain(PATHSPEC.iter().map(|s| s.to_string()))
        .collect::<Vec<_>>(),
        1 << 20,
    )
    .await
    .ok_or("git diff --name-only: spawn failed")?;
    if names.code != 0 {
        return Err(format!("git diff --name-only: exit {}", names.code));
    }
    let mut pathspec: Vec<String> = PATHSPEC.iter().map(|s| s.to_string()).collect();
    let mut login: Vec<String> = names
        .data
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .filter(|p| is_login_file(p))
        .collect();
    login.sort();
    login.dedup();
    pathspec.extend(login.iter().map(|p| format!(":(exclude,literal){p}")));

    let mut numstat_args = diff(&["--numstat", "-z"]);
    numstat_args.extend(pathspec.iter().cloned());
    let numstat = git_owned(dir, env, &numstat_args, 1 << 20)
        .await
        .ok_or("git diff --numstat: spawn failed")?;
    if numstat.code != 0 || numstat.cut {
        return Err(format!(
            "git diff --numstat: exit {} (cut {})",
            numstat.code, numstat.cut
        ));
    }
    let mut patch_args = diff(&["-p", "--unified=3"]);
    patch_args.extend(pathspec.iter().cloned());
    let patch = git_owned(dir, env, &patch_args, DIFF_READ_LIMIT)
        .await
        .ok_or("git diff -p: spawn failed")?;
    if patch.code != 0 {
        return Err(format!("git diff [-p --unified=3]: exit {}", patch.code));
    }
    let mut changes = parse_code_changes(
        &numstat.data,
        &String::from_utf8_lossy(&patch.data),
        patch.cut,
    )?;
    changes
        .retain(|c| !is_login_file(&c.path) && !c.old_path.as_deref().is_some_and(is_login_file));

    // The untracked listing runs without the filter env, as in the batch.
    let others = git(
        dir,
        &[],
        &["ls-files", "--others", "--exclude-standard", "-z"],
        1 << 20,
    )
    .await
    .ok_or("git ls-files: spawn failed")?;
    if others.code != 0 {
        return Err(format!("git ls-files: exit {}", others.code));
    }
    let tracked = changes.len();
    let mut seen = 0;
    for raw in others.data.split(|b| *b == 0) {
        let name = String::from_utf8_lossy(raw).into_owned();
        if name.is_empty()
            || name == "AGENTS.md"
            || name.starts_with(".vesper-run/")
            || name.starts_with(".lazyagents/")
            || is_login_file(&name)
        {
            continue;
        }
        // A symlink would show its target's content (a login file, or a file
        // outside the checkout): never follow one.
        if std::fs::symlink_metadata(dir.join(&name)).is_ok_and(|m| m.file_type().is_symlink()) {
            continue;
        }
        if tracked + seen >= CODE_CHANGE_MAX_FILES || seen >= CODE_CHANGE_MAX_FILES {
            break;
        }
        seen += 1;
        let args: Vec<String> = [
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=3",
            "--",
            "/dev/null",
        ]
        .map(String::from)
        .into_iter()
        .chain([name.clone()])
        .collect();
        let Some(out) = git_owned(dir, env, &args, UNTRACKED_READ_LIMIT).await else {
            continue;
        };
        if out.code > 1 {
            // exit 1 only says the files differ
            tracing::warn!(exit = out.code, "turn code: diff untracked file");
            continue;
        }
        changes.push(untracked_change(
            &name,
            &String::from_utf8_lossy(&out.data),
            out.cut,
        ));
    }

    let mut changes = apply_code_change_budget(changes);
    for c in &mut changes {
        c.path = redactor.redact(&c.path);
        if let Some(old) = &c.old_path {
            c.old_path = Some(redactor.redact(old));
        }
        if let Some(p) = &c.patch {
            c.patch = Some(redactor.redact(p));
        }
    }
    Ok(changes)
}

/// `GIT_CONFIG_COUNT/KEY/VALUE` env blanking every `filter.*.{clean,process,smudge}`
/// the checkout's config defines. The config is only listed, never executed.
async fn filter_env(dir: &Path) -> Result<Vec<(String, String)>, String> {
    let out = git(dir, &[], &["config", "--list", "-z"], 1 << 20)
        .await
        .ok_or("git config --list: spawn failed")?;
    if out.code != 0 {
        return Err(format!("git config --list: exit {}", out.code));
    }
    let mut keys: Vec<String> = Vec::new();
    for rec in out.data.split(|b| *b == 0) {
        let rec = String::from_utf8_lossy(rec);
        let key = rec.split('\n').next().unwrap_or("");
        if key.starts_with("filter.")
            && (key.ends_with(".clean") || key.ends_with(".process") || key.ends_with(".smudge"))
            && !keys.iter().any(|k| k == key)
        {
            keys.push(key.to_string());
        }
    }
    let mut env = vec![("GIT_CONFIG_COUNT".to_string(), keys.len().to_string())];
    for (i, k) in keys.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), k));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), String::new()));
    }
    Ok(env)
}

struct GitOut {
    data: Vec<u8>,
    cut: bool,
    code: i32,
}

async fn git(dir: &Path, env: &[(String, String)], args: &[&str], limit: usize) -> Option<GitOut> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    git_owned(dir, env, &owned, limit).await
}

/// Runs git in `dir` with the untrusted-config hardening of the legacy
/// `git_cmd` and batch script; stdout is read up to `limit` and the rest
/// drained. `None` when git can't be run (logged).
async fn git_owned(
    dir: &Path,
    env: &[(String, String)],
    args: &[String],
    limit: usize,
) -> Option<GitOut> {
    let mut cmd = Command::new("git");
    for c in [
        "core.quotepath=off",
        "diff.external=",
        "core.pager=cat",
        "color.ui=false",
        "diff.noprefix=false",
        "core.fsmonitor=false",
        "core.hooksPath=/dev/null",
        "core.sshCommand=ssh",
        "core.askPass=",
        "credential.helper=",
        "protocol.ext.allow=never",
        "submodule.recurse=false",
    ] {
        cmd.arg("-c").arg(c);
    }
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(%err, "turn code: spawn git");
            return None;
        }
    };
    let (data, cut) = read_limited(child.stdout.take(), limit).await;
    let code = match child.wait().await {
        Ok(s) => s.code().unwrap_or(-1),
        Err(err) => {
            tracing::warn!(%err, "turn code: wait git");
            return None;
        }
    };
    Some(GitOut { data, cut, code })
}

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

#[cfg(test)]
#[path = "turn_code_tests.rs"]
mod tests;
