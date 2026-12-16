//! Saving a run's work before its workspace goes.
//!
//! The microVM backend pushes a chat's checkpoint from the host via
//! `Runner::push_checkpoint_on_host` (`microvm_git.rs`), with [`HostGitPusher`] available as an
//! optional test override. Checking a checkpoint against the chat's pull requests and dropping
//! those they contain go through the [`PushGitHub`] stand-in; without it checkpoints are pushed and
//! kept.
//!
//! [`HostGitPusher`]: super::push_staging::HostGitPusher
//! [`PushGitHub`]: super::push_staging::PushGitHub

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;

use vesper_harness::login_files::{HARNESS_LOGIN_FILES, LOGIN_FILE_ERE};

use super::backend::{ExecSpec, shell_quote};
use super::execution::{Ctx, cancellable, db};
use super::hold::go_duration;
use super::prepare::SSH_KEY_ENV;
use super::process::capture_process;
use super::push_staging::{
    BUNDLE_MARKER, PUSH_ROOT, bundle_script, https_url, marker_value, parse_pr_url, parse_repo,
    push_checkpoint_bundle_script,
};
use super::runner_lifecycle::{Runner, redact};
use super::runner_start::allowed_scope;
use super::subagent_worktree::last_lines;
use crate::repositories::{CHECKPOINT_REF_PREFIX, LEGACY_CHECKPOINT_PREFIX};
use crate::runs::{self, PURPOSE_CHAT};
use crate::store::checkpoints::{
    RecordRunCheckpointParams, open_chat_checkpoint_ids, record_run_checkpoint,
};
use crate::store::code_review::pushed_chat_prs_for_repo;
use crate::store::models::{ChatRepository, Run};
use crate::store::{chat as qc, repositories as qrepo, runner as qr};

/// How long a workspace script may run. A push that hangs on the network would otherwise hold its
/// caller, and a sweep or a run's start, indefinitely.
pub const SCRIPT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub const CHECKPOINT_PUSHED: &str = "vesper-checkpoint: pushed";
pub const CHECKPOINT_REMOTE_HAS: &str = "vesper-checkpoint: remote-has";
const CHECKPOINT_SHA_MARKER: &str = "vesper-checkpoint-sha ";
const CHECKPOINT_TREE_MARKER: &str = "vesper-checkpoint-tree ";
const CHECKPOINT_BRANCH_MARKER: &str = "vesper-checkpoint-branch ";
const CHECKPOINT_UNCOMMITTED_MARKER: &str = "vesper-checkpoint-uncommitted ";

/// What a checkpoint script reported about the commit it made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckpointMeta {
    pub commit_sha: String,
    pub tree_sha: String,
    pub source_branch: String,
    pub has_uncommitted: bool,
}

pub fn parse_checkpoint_meta(out: &str) -> CheckpointMeta {
    CheckpointMeta {
        commit_sha: marker_value(out, CHECKPOINT_SHA_MARKER),
        tree_sha: marker_value(out, CHECKPOINT_TREE_MARKER),
        source_branch: marker_value(out, CHECKPOINT_BRANCH_MARKER),
        has_uncommitted: marker_value(out, CHECKPOINT_UNCOMMITTED_MARKER) == "1",
    }
}

/// Where a run's unsaved work is pushed: a hidden ref, not a branch. It is
/// per run, so only that run ever writes it and a retried push may safely
/// replace an earlier attempt.
pub fn checkpoint_ref(key: &str, run_id: Uuid) -> String {
    format!("{CHECKPOINT_REF_PREFIX}{}/{run_id}", key.to_lowercase())
}

/// Sets `$commit` to the workspace's work as one commit: HEAD, or a commit of
/// the working tree on top of it when anything is uncommitted. Credential
/// files at any depth ([`is_login_file`]; a symlinked `.claude` moves the
/// login) are dropped from the scratch index, so a credential is never saved.
///
/// [`is_login_file`]: vesper_harness::login_files::is_login_file
///
/// This runs in the workspace, where the agent controls git and its refs,
/// so its checks only stop early: what is actually pushed is checked again
/// on the host by [`login_file_check_script`] in the push script, against
/// the remote's own history.
///
/// [`login_file_check_script`]: super::push_staging::login_file_check_script
pub fn checkpoint_commit_script() -> String {
    let re = shell_quote(LOGIN_FILE_ERE);
    // `reset` puts HEAD's entry back for a tracked login file, so the live
    // (materialized) content is never recorded and nothing shows as deleted;
    // an untracked one leaves the index. Paths go NUL-separated to xargs, so
    // no name escapes the match. If one is still staged afterwards (no
    // `grep -z`, an odd name), the script refuses rather than save it.
    // Unpushed history that touched a login file is refused outright: the
    // commits would carry the credential to the remote. The bare assignment
    // makes a failing `git log` stop the script (`set -e`) rather than pass.
    format!(
        "{CHECKPOINT_COMMIT_HEAD}GIT_INDEX_FILE=\"$idx\" git diff --cached --name-only --no-renames -z HEAD | {{ grep -zaiE {re} || true; }} | GIT_INDEX_FILE=\"$idx\" GIT_LITERAL_PATHSPECS=1 xargs -0r git reset -q HEAD --\n\
         staged_names=$(GIT_INDEX_FILE=\"$idx\" git -c core.quotepath=off diff --cached --name-only --no-renames HEAD)\n\
         if printf '%s\\n' \"$staged_names\" | sed 's/\"$//' | grep -qaiE {re}; then echo '{CHECKPOINT_LOGIN_IN_HISTORY}'; exit 0; fi\n\
         history_names=$(git -c core.quotepath=off log -c --no-renames --diff-filter=d --name-only --format= HEAD --not --remotes)\n\
         if printf '%s\\n' \"$history_names\" | sed 's/\"$//' | grep -qaiE {re}; then echo '{CHECKPOINT_LOGIN_IN_HISTORY}'; exit 0; fi\n\
         {CHECKPOINT_COMMIT_TAIL}"
    )
}

/// Printed (with exit 0, no commit) when a commit not yet on any remote
/// touched a harness login file, or one couldn't be kept out of the
/// checkpoint. Callers treat it as an error.
pub const CHECKPOINT_LOGIN_IN_HISTORY: &str = "vesper-checkpoint-login-in-history";

/// The error for [`CHECKPOINT_LOGIN_IN_HISTORY`].
pub fn checkpoint_login_in_history_error() -> AppError {
    AppError::internal(format!(
        "checkpoint not pushed: unpushed commits contain a harness login file (such as {}); remove it from history",
        HARNESS_LOGIN_FILES.join(", ")
    ))
}

const CHECKPOINT_COMMIT_HEAD: &str = r#"set -eu
[ -d .git ] || exit 0
git remote get-url origin >/dev/null 2>&1 || exit 0
git rev-parse -q --verify HEAD >/dev/null || exit 0
idx=$(git rev-parse --git-path vesper-checkpoint-index)
trap 'rm -f "$idx" "$idx.lock"' EXIT
rm -f "$idx.lock"
cp -p "$(git rev-parse --git-path index)" "$idx"
GIT_INDEX_FILE="$idx" git add -A -- .
"#;

const CHECKPOINT_COMMIT_TAIL: &str = r#"tree=$(GIT_INDEX_FILE="$idx" git write-tree)
commit=$(git rev-parse HEAD)
uncommitted=0
if [ "$tree" != "$(git rev-parse 'HEAD^{tree}')" ]; then
  commit=$(git commit-tree "$tree" -p HEAD -m 'Vesper checkpoint: uncommitted work from an earlier run')
  uncommitted=1
fi
branch_name=$(git symbolic-ref --quiet --short HEAD 2>/dev/null || true)
echo 'vesper-checkpoint-sha '"$commit"
echo 'vesper-checkpoint-tree '"$tree"
echo 'vesper-checkpoint-branch '"$branch_name"
echo 'vesper-checkpoint-uncommitted '"$uncommitted"
"#;

/// Pushes the workspace's unsaved work to `r#ref`: a commit of the working
/// tree on top of HEAD, built with a scratch copy of the index so the
/// checkout is left as it was. The copy keeps AGENTS.md's skip-worktree bit,
/// so Vesper's own section is not saved. Work already on a real remote branch
/// needs no checkpoint; earlier checkpoints don't count as saved, so work
/// recovered from one survives another run. It prints nothing when there is
/// nothing to save, and [`CHECKPOINT_PUSHED`] after a push.
pub fn checkpoint_script(r#ref: &str) -> String {
    let mut b = checkpoint_commit_script();
    b.push_str(&format!(
        "if [ \"$commit\" = \"$(git rev-parse HEAD)\" ] && [ -z \"$(git rev-list -1 HEAD --not --exclude='origin/{LEGACY_CHECKPOINT_PREFIX}*' --remotes)\" ]; then exit 0; fi\n"
    ));
    b.push_str(&format!(
        "if remote_heads=$(git ls-remote --heads origin 2>/dev/null) && printf '%s\\n' \"$remote_heads\" | grep -v '[[:space:]]refs/heads/{LEGACY_CHECKPOINT_PREFIX}' | grep -q \"^${{commit}}[[:space:]]\"; then echo '{CHECKPOINT_REMOTE_HAS}'; exit 0; fi\n"
    ));
    b.push_str(&format!(
        "git push --quiet --no-verify origin \"+$commit:\"{}\n",
        shell_quote(r#ref)
    ));
    b.push_str(&format!("echo '{CHECKPOINT_PUSHED}'\n"));
    b
}

/// Holds a coding chat's checkpoint commit between building it (no
/// credential) and pushing it.
pub const CHAT_CHECKPOINT_REF: &str = "refs/vesper/checkpoint";

/// Starts a `checkpoint_error` for unsaved work too big to move to the host.
/// The sweep stops retrying such a run until it has another turn (see
/// `ended_runs_with_workspace`); retrying unchanged work fails the same way.
pub const CHECKPOINT_TOO_LARGE: &str = "checkpoint too large:";

/// Lists the five largest files in the chat checkpoint's commits that aren't
/// on `origin` yet, as `<bytes> <path>` lines, biggest first.
pub fn largest_unsaved_files_script(dir: &str) -> String {
    format!(
        "set -eu\ncd {}\ngit rev-list --objects {CHAT_CHECKPOINT_REF} --not --exclude='origin/{LEGACY_CHECKPOINT_PREFIX}*' --remotes=origin \\\n  | git cat-file --batch-check='%(objecttype) %(objectsize) %(rest)' \\\n  | sed -n 's/^blob \\([0-9][0-9]*\\) \\(..*\\)$/\\1 \\2/p' | sort -rn | head -5\n",
        shell_quote(dir)
    )
}

/// The `checkpoint_error` for a bundle over `limit` bytes, naming the largest
/// files from [`largest_unsaved_files_script`]'s output.
pub fn checkpoint_too_large_reason(limit: u64, largest: &str) -> String {
    let files: Vec<String> = largest
        .lines()
        .filter_map(|l| {
            let (size, path) = l.trim().split_once(' ')?;
            let mib = size.parse::<u64>().ok()? as f64 / f64::from(1u32 << 20);
            Some(format!("{path} ({mib:.1} MiB)"))
        })
        .collect();
    let mut msg = format!(
        "{CHECKPOINT_TOO_LARGE} the unsaved work is over {} MiB, so it can't be saved. \
         The workspace is kept; remove or gitignore large files, then continue the chat",
        limit >> 20
    );
    if !files.is_empty() {
        msg.push_str(&format!(". Largest: {}", files.join(", ")));
    }
    msg
}

/// Step 1 of a coding chat's checkpoint, run with no credential: the work as
/// one commit, at [`CHAT_CHECKPOINT_REF`].
pub fn chat_checkpoint_commit_script() -> String {
    format!(
        "{}git update-ref {CHAT_CHECKPOINT_REF} \"$commit\"\n",
        checkpoint_commit_script()
    )
}

/// Lists what a chat left that no checkpoint can save: any file beyond
/// Vesper's own, when the workspace isn't a checkout with a remote.
/// `lost+found` is the ext4 root of a microVM's `/workspace` disk, not the
/// chat's: counting it kept every such workspace forever.
const CHAT_STRAY_FILES_SCRIPT: &str = r#"if [ -d .git ] && git remote get-url origin >/dev/null 2>&1 && git rev-parse -q --verify HEAD >/dev/null; then exit 0; fi
for f in * .[!.]* ..?*; do
  [ -e "$f" ] || continue
  case "$f" in AGENTS.md|CLAUDE.md|.vesper-run|.lazyagents|.claude|.codex|.agents|lost+found) ;; *) printf '%s\n' "$f" ;; esac
done"#;

/// Prefix of the error [`Runner::keep_workspace`] returns.
pub(crate) const KEPT_WORKSPACE: &str = "kept the workspace:";

/// Prints `unsaved` when the repository in `dir` holds work no checkpoint
/// saved, for a backend whose workspaces are the only copy. `pushed` says this
/// run's checkpoint was just pushed for it: that saved HEAD and the working
/// tree, so only what a checkpoint never covers is checked (commits on other
/// local branches, and the stash). Otherwise it also counts uncommitted and
/// untracked files and commits on HEAD that no remote has. A directory that
/// isn't a checkout counts as unsaved if it holds anything beyond Vesper's
/// own files. Gitignored files (a `.env.local`) are not checked.
fn unsaved_work_script(dir: &str, pushed: bool) -> String {
    let (commits, tree) = if pushed {
        ("git rev-list -1 --branches --not --remotes $h", "")
    } else {
        (
            "git rev-list -1 $h --branches --not --remotes",
            // Explicit flags: the person's gitconfig (status.showUntrackedFiles=no)
            // must not hide files from this check.
            "[ -n \"$(git status --porcelain --untracked-files=normal --ignore-submodules=none)\" ] && { echo unsaved; exit 0; }\n",
        )
    };
    format!(
        r#"set -e
[ -e {dir} ] || exit 0
cd {dir}
if [ ! -e .git ]; then
  for f in * .[!.]* ..?*; do
    [ -e "$f" ] || continue
    case "$f" in AGENTS.md|CLAUDE.md|.vesper-run|.lazyagents|.claude|.codex|.agents|lost+found) ;; *) echo unsaved; exit 0 ;; esac
  done
  exit 0
fi
h=
git rev-parse -q --verify HEAD >/dev/null && h=HEAD
{tree}c=$({commits})
[ -n "$c" ] && {{ echo unsaved; exit 0; }}
[ -n "$(git stash list)" ] && {{ echo unsaved; exit 0; }}
exit 0"#,
        dir = shell_quote(dir),
    )
}

/// A Node Link chat turn's live code review (see
/// [`Runner::watch_node_turn_code_review`]).
#[derive(Default)]
pub struct NodeTurnCodeReview {
    c: Option<super::runner_lifecycle::RunCtx>,
    cache: Option<Arc<super::code_review::CodeReviewCache>>,
    stop: Option<super::runner::StopFn>,
    sensitive: HashMap<String, String>,
    /// Where the turn started, for its reply's changes.
    code_base: Option<String>,
    repository_bases: Option<HashMap<String, String>>,
}

/// Outcome of an end-of-turn live chat checkpoint on the Node Link path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveChatCheckpoint {
    pub checkpoint_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub checkpoint_error: Option<String>,
}

impl Runner {
    /// Runs a script in a run's workspace and returns its combined output,
    /// redacted of `env`'s values. It is killed after [`SCRIPT_TIMEOUT`] or
    /// when `ctx` ends.
    pub async fn run_script(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
    ) -> Result<String, AppError> {
        self.run_script_with_timeout(ctx, run_id, name, script, env, SCRIPT_TIMEOUT)
            .await
    }

    /// [`Runner::run_script`] killed after `timeout`.
    async fn run_script_with_timeout(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, AppError> {
        match self
            .run_script_output_with_timeout(ctx, run_id, name, script, env, timeout)
            .await
        {
            (output, None) => Ok(output),
            (_, Some(err)) => Err(err),
        }
    }

    /// [`Runner::run_script`] that returns the (redacted) output with the
    /// error.
    pub async fn run_script_output(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
    ) -> (String, Option<AppError>) {
        self.run_script_output_with_timeout(ctx, run_id, name, script, env, SCRIPT_TIMEOUT)
            .await
    }

    async fn run_script_output_with_timeout(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> (String, Option<AppError>) {
        let sctx = ctx.child();
        let expired = Arc::new(AtomicBool::new(false));
        let timer = {
            let (cancel, expired) = (sctx.cancel.clone(), Arc::clone(&expired));
            tokio::spawn(async move {
                tokio::time::sleep(timeout).await;
                expired.store(true, Ordering::SeqCst);
                cancel.cancel();
            })
        };
        let r = self.run_script_in(&sctx, run_id, name, script, env).await;
        timer.abort();
        let (output, code, err) = match r {
            Ok(v) => v,
            Err(e) => return (String::new(), Some(e)),
        };
        if let Some(err) = err {
            return (output, Some(AppError::internal(err)));
        }
        if expired.load(Ordering::SeqCst) {
            let err = AppError::internal(format!(
                "{name} timed out after {}: {}",
                go_duration(timeout),
                last_lines(&output, 10)
            ));
            return (output, Some(err));
        }
        if code != 0 {
            let err = AppError::internal(format!("exit {code}: {}", last_lines(&output, 10)));
            return (output, Some(err));
        }
        (output, None)
    }

    async fn run_script_in(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
    ) -> Result<(String, i32, Option<String>), AppError> {
        let id = run_id.to_string();
        self.backend
            .ensure_workspace(&ctx.cancel, &id)
            .await
            .map_err(AppError::internal)?;
        let spec = ExecSpec {
            name: format!("{name}-{id}"),
            argv: vec!["sh".into(), "-c".into(), script.into()],
            env: env.clone(),
            ..Default::default()
        };
        let proc = self
            .backend
            .start(&ctx.cancel, &id, spec)
            .await
            .map_err(AppError::internal)?;
        let (output, code, err) = capture_process(ctx, proc.as_ref()).await;
        Ok((redact(&output, env), code, err))
    }

    /// Keeps a Node Link coding chat turn's review live while it runs, as
    /// the legacy runner's turn did with [`Runner::watch_code_review`].
    /// `sensitive` values are redacted from the stored diffs.
    pub async fn watch_node_turn_code_review(
        self: &Arc<Self>,
        cancel: &tokio_util::sync::CancellationToken,
        run_id: Uuid,
        sensitive: HashMap<String, String>,
    ) -> NodeTurnCodeReview {
        let Ok(c) = self.load(run_id).await else {
            return NodeTurnCodeReview::default();
        };
        if c.run.purpose != PURPOSE_CHAT || !allowed_scope(&c.spec, "repo:write") {
            return NodeTurnCodeReview::default();
        }
        let ctx = Ctx::new(cancel.clone());
        let code_base = self.workspace_base(&ctx, &run_id.to_string()).await;
        let repository_bases = self.chat_repository_bases(&ctx, &c).await;
        let (cache, stop) = self.watch_code_review(&ctx, &c, &sensitive).await;
        NodeTurnCodeReview {
            c: Some(c),
            cache,
            stop: Some(stop),
            sensitive,
            code_base,
            repository_bases,
        }
    }

    /// Ends a Node Link turn's live review and stores its final one, which
    /// settles the chat's earlier reviews (the legacy turn's end-of-turn
    /// `save_code_reviews`): the chat's Changes view and its reply's git ref
    /// read it.
    ///
    /// Returns the changes JSON for the turn's reply (the legacy turn's
    /// `chat_repository_code_changes`), `[]` when it failed or changed
    /// nothing.
    pub async fn settle_node_turn_code_review(
        &self,
        review: NodeTurnCodeReview,
        failed: bool,
        exit_code: i32,
    ) -> Vec<u8> {
        if let Some(stop) = review.stop {
            stop.stop().await;
        }
        let Some(c) = review.c else {
            return b"[]".to_vec();
        };
        let ctx = Ctx::new(tokio_util::sync::CancellationToken::new());
        let res = vesper_harness::core::TurnResult {
            is_error: failed,
            ..Default::default()
        };
        let changes = tokio::time::timeout(
            Duration::from_secs(120),
            self.chat_repository_code_changes(
                &ctx,
                &c,
                review.repository_bases.as_ref(),
                review.code_base.as_deref(),
                &review.sensitive,
                &res,
                exit_code,
                None,
            ),
        )
        .await
        .unwrap_or_else(|_| b"[]".to_vec());
        let _ = tokio::time::timeout(
            Duration::from_secs(120),
            self.save_code_reviews(&ctx, &c, &review.sensitive, false, review.cache.as_deref()),
        )
        .await;
        changes
    }

    /// Refreshes a coding chat's `work_branches` and checkpoints any unsaved
    /// git work on the host at the end of a Node Link turn (even when the
    /// harness exited non-zero), so work and branch state are never lost.
    pub async fn checkpoint_live_chat_turn(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
        run_id: Uuid,
    ) -> LiveChatCheckpoint {
        let ctx = Ctx::new(cancel.clone());
        let Ok(c) = self.load(run_id).await else {
            return LiveChatCheckpoint::default();
        };
        if c.run.purpose != PURPOSE_CHAT || c.chat_id.is_nil() {
            return LiveChatCheckpoint::default();
        }
        if !allowed_scope(&c.spec, "repo:write") {
            return LiveChatCheckpoint::default();
        }

        // Always record pushed/created work branches before checkpointing.
        let repo_branches = self.chat_repository_branches(&ctx, &c).await;
        if !repo_branches.is_empty() {
            for (url, branches) in &repo_branches {
                let _ = qrepo::save_repository_branches(&self.pool, branches, c.chat_id, url).await;
            }
            let _ = qrepo::refresh_chat_repository_branches(&self.pool, c.chat_id).await;
        }

        let id = run_id.to_string();
        let _unlock = self.wt_lock(&id).await;
        if let Ok(false) = self.backend.has_workspace(&ctx.cancel, &id).await {
            return LiveChatCheckpoint::default();
        }

        let Ok(repos) = cancellable(&ctx, async {
            qrepo::chat_repositories(&self.pool, c.chat_id)
                .await
                .map_err(db)
        })
        .await
        else {
            return LiveChatCheckpoint::default();
        };
        if repos.is_empty() {
            return LiveChatCheckpoint::default();
        }

        let mut env = HashMap::new();
        for (name, key) in [("git:pat", "GH_TOKEN"), ("git:ssh", SSH_KEY_ENV)] {
            let Some(secrets) = &self.secrets else {
                continue;
            };
            match secrets.reveal(c.run.workspace_id, name).await {
                Ok(v) => {
                    env.insert(key.to_string(), v);
                }
                Err(AppError::NotFound | AppError::NoSecretsKey(_)) => {}
                Err(e) => {
                    let err = self.checkpoint_failed(&ctx, &c.run, e).await;
                    return LiveChatCheckpoint {
                        checkpoint_error: Some(err.to_string()),
                        ..LiveChatCheckpoint::default()
                    };
                }
            }
        }
        let token = env.get("GH_TOKEN").cloned().unwrap_or_default();
        let mut out_cp = LiveChatCheckpoint::default();

        for repo in &repos {
            let digest = hex::encode(Sha256::digest(repo.repo_url.as_bytes()));
            let key = format!("chat/{}", digest.get(..16).unwrap_or(&digest));
            let branch = checkpoint_ref(&key, c.run.id);
            let out = match self
                .push_chat_checkpoint(&ctx, &c.run, c.chat_id, repo, &branch, &env)
                .await
            {
                Ok(out) => out,
                Err(e) => {
                    let err = self.checkpoint_failed(&ctx, &c.run, e).await;
                    out_cp.checkpoint_error = Some(err.to_string());
                    continue;
                }
            };
            if out.contains("vesper-checkpoint-absent") {
                continue;
            }
            let meta = parse_checkpoint_meta(&out);
            let mut checkpoint = None;
            if out.contains(CHECKPOINT_PUSHED) {
                checkpoint = Some(branch.clone());
                out_cp.checkpoint_branch = Some(branch.clone());
                if !meta.commit_sha.is_empty() {
                    out_cp.commit_sha = Some(meta.commit_sha.clone());
                }
                let p = RecordRunCheckpointParams {
                    workspace_id: c.run.workspace_id,
                    run_id: Some(c.run.id),
                    chat_id: Some(c.chat_id),
                    repo_url: &repo.repo_url,
                    branch: &branch,
                    commit_sha: Some(meta.commit_sha.as_str()).filter(|s| !s.is_empty()),
                    tree_sha: Some(meta.tree_sha.as_str()).filter(|s| !s.is_empty()),
                    source_branch: &meta.source_branch,
                    has_uncommitted: meta.has_uncommitted,
                };
                if let Err(e) = cancellable(&ctx, async {
                    record_run_checkpoint(&self.pool, &p).await.map_err(db)
                })
                .await
                {
                    let err = self.checkpoint_failed(&ctx, &c.run, e).await;
                    out_cp.checkpoint_error = Some(err.to_string());
                    continue;
                }
                self.event(
                    &ctx,
                    c.run.id,
                    "lifecycle",
                    json!({"state": "checkpoint_pushed", "repo": repo.repo_url, "branch": branch}),
                )
                .await;
            }
            let _ = cancellable(&ctx, async {
                qrepo::set_repository_checkpoint(
                    &self.pool,
                    c.chat_id,
                    &repo.repo_url,
                    checkpoint.as_deref(),
                )
                .await
                .map_err(db)
            })
            .await;
            if checkpoint.is_none() && !token.is_empty() {
                self.cleanup_chat_checkpoints_from_prs(
                    &ctx,
                    c.chat_id,
                    &repo.repo_url,
                    &token,
                    Some(c.run.id),
                )
                .await;
            }
        }

        if let Some(saved) = out_cp.checkpoint_branch.as_deref() {
            let _ = cancellable(&ctx, async {
                qr::set_run_checkpoint(&self.pool, Some(saved), c.run.id)
                    .await
                    .map_err(db)
            })
            .await;
        }
        out_cp
    }

    /// Saves a run's unsaved work before its workspace is given up. Runs with
    /// no repository or no repo:write have nowhere they may push, and are
    /// left alone. An error means the work is not safe: keep the workspace.
    pub async fn checkpoint(&self, ctx: &Ctx, run_id: Uuid) -> Result<(), AppError> {
        // Serialize per-workspace checkpoints so the background sweep and a
        // new chat turn cannot race on the same scratch index or bundle path.
        let id = run_id.to_string();
        let _unlock = self.wt_lock(&id).await;
        if let Ok(false) = self.backend.has_workspace(&ctx.cancel, &id).await {
            return Ok(()); // on the other backend, which saves it
        }
        let run = cancellable(ctx, async {
            qr::lock_run_no_wait(&self.pool, run_id).await.map_err(db)
        })
        .await;
        match run {
            Ok(Some(run)) => {
                if run.purpose == PURPOSE_CHAT {
                    return self.checkpoint_chat(ctx, run).await;
                }
                // Nothing checkpoints a non-chat run, and here the workspace
                // is the only copy of whatever it holds.
                if self.backend.holds_only_copy() {
                    return Err(self.keep_workspace(ctx, &run, &["."], None).await?);
                }
                Ok(())
            }
            // Where the workspace is the only copy, a run that can't be read
            // (cancelled, database down) is not proof its work is safe.
            Err(e) if self.backend.holds_only_copy() => Err(e),
            Ok(None) if self.backend.holds_only_copy() => {
                Err(AppError::internal(format!("run {run_id} not found")))
            }
            _ => Ok(()),
        }
    }

    /// Saves a chat's work before its workspace is given up: a coding chat's
    /// to a checkpoint ref. Files with nowhere to go stay on disk, and the run
    /// stops tracking them so the sweep doesn't keep retrying. An error means
    /// the workspace must not be removed. A deleted chat's goes with it.
    async fn checkpoint_chat(&self, ctx: &Ctx, run: Run) -> Result<(), AppError> {
        // A live per-turn checkpoint sets `checkpoint_at` even when a later
        // turn's work was never pushed, so it proves nothing where the
        // workspace is the only copy.
        if run.checkpoint_at.is_some() && !self.backend.holds_only_copy() {
            return Ok(());
        }
        let chat = cancellable(ctx, async {
            qc::chat_session_for_ended_run(&self.pool, Some(run.id))
                .await
                .map_err(db)
        })
        .await?;
        let Some(chat) = chat else {
            return Ok(());
        };
        let spec = runs::spec(&run).map_err(AppError::internal)?;
        let mut saved: Option<String> = None;
        let mut pushed: Vec<String> = Vec::new();
        let repos = cancellable(ctx, async {
            qrepo::chat_repositories(&self.pool, chat.id)
                .await
                .map_err(db)
        })
        .await?;
        if allowed_scope(&spec, "repo:write") {
            let mut env = HashMap::new();
            for (name, key) in [("git:pat", "GH_TOKEN"), ("git:ssh", SSH_KEY_ENV)] {
                let Some(secrets) = &self.secrets else {
                    continue;
                };
                match secrets.reveal(run.workspace_id, name).await {
                    Ok(v) => {
                        env.insert(key.to_string(), v);
                    }
                    Err(AppError::NotFound | AppError::NoSecretsKey(_)) => {}
                    Err(e) => return Err(self.checkpoint_failed(ctx, &run, e).await),
                }
            }
            let token = env.get("GH_TOKEN").cloned().unwrap_or_default();
            for repo in &repos {
                let digest = hex::encode(Sha256::digest(repo.repo_url.as_bytes()));
                let key = format!("chat/{}", digest.get(..16).unwrap_or(&digest));
                let branch = checkpoint_ref(&key, run.id);
                let out = match self
                    .push_chat_checkpoint(ctx, &run, chat.id, repo, &branch, &env)
                    .await
                {
                    Ok(out) => out,
                    Err(e) => return Err(self.checkpoint_failed(ctx, &run, e).await),
                };
                if out.contains("vesper-checkpoint-absent") {
                    continue;
                }
                let meta = parse_checkpoint_meta(&out);
                let mut checkpoint = None;
                if out.contains(CHECKPOINT_PUSHED) {
                    checkpoint = Some(branch.clone());
                    pushed.push(repo.directory.clone());
                    saved = Some(branch.clone());
                    let p = RecordRunCheckpointParams {
                        workspace_id: run.workspace_id,
                        run_id: Some(run.id),
                        chat_id: Some(chat.id),
                        repo_url: &repo.repo_url,
                        branch: &branch,
                        commit_sha: Some(meta.commit_sha.as_str()).filter(|s| !s.is_empty()),
                        tree_sha: Some(meta.tree_sha.as_str()).filter(|s| !s.is_empty()),
                        source_branch: &meta.source_branch,
                        has_uncommitted: meta.has_uncommitted,
                    };
                    let recorded = cancellable(ctx, async {
                        record_run_checkpoint(&self.pool, &p).await.map_err(db)
                    })
                    .await;
                    if let Err(e) = recorded {
                        return Err(self.checkpoint_failed(ctx, &run, e).await);
                    }
                    self.event(
                        ctx,
                        run.id,
                        "lifecycle",
                        json!({"state": "checkpoint_pushed", "repo": repo.repo_url, "branch": branch}),
                    )
                    .await;
                }
                cancellable(ctx, async {
                    qrepo::set_repository_checkpoint(
                        &self.pool,
                        chat.id,
                        &repo.repo_url,
                        checkpoint.as_deref(),
                    )
                    .await
                    .map_err(db)
                })
                .await?;
                if checkpoint.is_none() && !token.is_empty() {
                    self.cleanup_chat_checkpoints_from_prs(
                        ctx,
                        chat.id,
                        &repo.repo_url,
                        &token,
                        Some(run.id),
                    )
                    .await;
                }
            }
        }

        // Where the workspace is the only copy, prove each repository's work
        // is saved before it goes: a checkpoint saves it only when pushed.
        if self.backend.holds_only_copy() {
            let mut checks: Vec<(&str, String)> = repos
                .iter()
                .map(|r| {
                    let pushed = pushed.contains(&r.directory);
                    (
                        r.directory.as_str(),
                        unsaved_work_script(&r.directory, pushed),
                    )
                })
                .collect();
            // A checkout at the root that no repository names (an agent's own
            // `git init`) is checked too: the stray-file step below passes
            // any root checkout with a remote.
            if !repos.iter().any(|r| r.directory == ".") {
                let script = format!("[ -e .git ] || exit 0\n{}", unsaved_work_script(".", false));
                checks.push((".", script));
            }
            let mut unsaved: Vec<&str> = Vec::new();
            for (dir, script) in &checks {
                match self
                    .run_script(ctx, run.id, "vesper-chat-unsaved", script, &HashMap::new())
                    .await
                {
                    Ok(out) if out.contains("unsaved") => unsaved.push(dir),
                    Ok(_) => {}
                    Err(e) => return Err(self.checkpoint_failed(ctx, &run, e).await),
                }
            }
            if !unsaved.is_empty() {
                return Err(self.keep_workspace(ctx, &run, &unsaved, None).await?);
            }
        }

        let out = match self
            .run_script(
                ctx,
                run.id,
                "vesper-chat-files",
                CHAT_STRAY_FILES_SCRIPT,
                &HashMap::new(),
            )
            .await
        {
            Ok(out) => out,
            Err(e) => return Err(self.checkpoint_failed(ctx, &run, e).await),
        };
        let files: Vec<&str> = out.split_whitespace().collect();
        if !files.is_empty() {
            return Err(self.keep_workspace(ctx, &run, &files, None).await?);
        }
        cancellable(ctx, async {
            qr::set_run_checkpoint(&self.pool, saved.as_deref(), run.id)
                .await
                .map_err(db)
        })
        .await
    }

    /// Keeps a workspace holding `files` that can't be checkpointed: records
    /// it and stops tracking the workspace so the sweep doesn't retry. The
    /// returned error tells the caller not to remove it.
    pub(crate) async fn keep_workspace(
        &self,
        ctx: &Ctx,
        run: &Run,
        files: &[&str],
        reason: Option<&str>,
    ) -> Result<AppError, AppError> {
        let path = self.backend.workspace_dir(&run.id.to_string());
        let mut payload = json!({"state": "workspace_kept", "files": files, "path": path});
        if let Some(reason) = reason {
            payload["reason"] = reason.into();
        }
        self.event(ctx, run.id, "lifecycle", payload).await;
        cancellable(ctx, async {
            qr::set_run_workspace(&self.pool, run.id, None)
                .await
                .map_err(db)
        })
        .await?;
        Ok(AppError::internal(format!(
            "{KEPT_WORKSPACE} {} file(s) can't be checkpointed",
            files.len()
        )))
    }

    /// Keeps a workspace whose checkpoint keeps failing past the retry cap,
    /// recording the failure. For backends where it is the only copy.
    pub(crate) async fn keep_unsaved_workspace(&self, ctx: &Ctx, run_id: Uuid, cause: &AppError) {
        let run = cancellable(ctx, async {
            qr::lock_run_no_wait(&self.pool, run_id).await.map_err(db)
        })
        .await;
        if let Ok(Some(run)) = run {
            let _ = self
                .keep_workspace(ctx, &run, &["."], Some(&cause.to_string()))
                .await;
        }
    }

    /// Records why, with one timeline entry per distinct failure since the
    /// sweep retries.
    async fn checkpoint_failed(&self, ctx: &Ctx, run: &Run, cause: AppError) -> AppError {
        if ctx.is_cancelled() {
            return AppError::internal("context canceled");
        }
        let msg = cause.to_string();
        // A size failure is recorded on every attempt: the sweep only retries
        // it after a newer turn, judged by this event's time.
        if run.checkpoint_error.as_deref() != Some(msg.as_str())
            || msg.contains(CHECKPOINT_TOO_LARGE)
        {
            self.event(
                ctx,
                run.id,
                "lifecycle",
                json!({"state": "checkpoint_failed", "reason": msg}),
            )
            .await;
            let r = cancellable(ctx, async {
                qr::set_run_checkpoint_error(&self.pool, Some(&msg), run.id)
                    .await
                    .map_err(db)
            })
            .await;
            if let Err(err) = r {
                tracing::warn!(run = %run.id, %err, "record checkpoint failure");
            }
        }
        cause
    }
}

impl Runner {
    /// Whether a checkpoint's commit is already in one of the chat's pushed
    /// pull requests of `repo_url` (needs the [`PushGitHub`] stand-in;
    /// without it, never).
    ///
    /// [`PushGitHub`]: super::push_staging::PushGitHub
    async fn chat_commit_already_in_pr(
        &self,
        ctx: &Ctx,
        chat_id: Uuid,
        repo_url: &str,
        token: &str,
        meta: &CheckpointMeta,
    ) -> bool {
        if token.is_empty() || meta.commit_sha.is_empty() {
            return false;
        }
        let Some((owner, name)) = parse_repo(repo_url) else {
            return false;
        };
        let prs = match cancellable(ctx, async {
            pushed_chat_prs_for_repo(&self.pool, chat_id, repo_url)
                .await
                .map_err(db)
        })
        .await
        {
            Ok(prs) if !prs.is_empty() => prs,
            _ => return false,
        };
        let Some(gh) = &self.push_github else {
            return false;
        };
        for p in &prs {
            let Some(pr_url) = p.pr_url.as_deref().filter(|u| !u.is_empty()) else {
                continue;
            };
            let Some((po, pn, number)) = parse_pr_url(pr_url) else {
                continue;
            };
            if !po.eq_ignore_ascii_case(&owner) || !pn.eq_ignore_ascii_case(&name) {
                continue;
            }
            let pr = match gh.get_pull_request(ctx, token, &po, &pn, number).await {
                Ok(pr) if !pr.head_sha.is_empty() && (pr.state == "open" || pr.merged) => pr,
                _ => continue,
            };
            if let Ok(true) = gh
                .commit_contained_in_pr(
                    ctx,
                    token,
                    &po,
                    &pn,
                    &pr.head_sha,
                    &meta.commit_sha,
                    &meta.tree_sha,
                )
                .await
            {
                return true;
            }
        }
        false
    }

    /// Drops the chat's open checkpoints of `repo_url` that its pushed pull
    /// requests already contain, logging failures.
    async fn cleanup_chat_checkpoints_from_prs(
        &self,
        ctx: &Ctx,
        chat_id: Uuid,
        repo_url: &str,
        token: &str,
        run_id: Option<Uuid>,
    ) {
        if token.is_empty() {
            return;
        }
        match cancellable(ctx, async {
            open_chat_checkpoint_ids(&self.pool, chat_id, repo_url)
                .await
                .map_err(db)
        })
        .await
        {
            Ok(ids) if !ids.is_empty() => {}
            _ => return,
        }
        let prs = match cancellable(ctx, async {
            pushed_chat_prs_for_repo(&self.pool, chat_id, repo_url)
                .await
                .map_err(db)
        })
        .await
        {
            Ok(prs) if !prs.is_empty() => prs,
            _ => return,
        };
        let Some(gh) = &self.push_github else {
            return;
        };
        for p in &prs {
            let Some(pr_url) = p.pr_url.as_deref().filter(|u| !u.is_empty()) else {
                continue;
            };
            let Some((po, pn, number)) = parse_pr_url(pr_url) else {
                continue;
            };
            let pr = match gh.get_pull_request(ctx, token, &po, &pn, number).await {
                Ok(pr) if !pr.head_sha.is_empty() && (pr.state == "open" || pr.merged) => pr,
                _ => continue,
            };
            if let Err(err) = gh
                .cleanup_chat_checkpoints_at_pr(
                    &ctx.without_cancel(),
                    token,
                    chat_id,
                    repo_url,
                    pr_url,
                    &pr.head_ref,
                    &pr.head_sha,
                    run_id,
                    true,
                )
                .await
            {
                tracing::warn!(chat = %chat_id, %err, "cleanup chat checkpoints from PR");
            }
        }
    }

    /// Saves one checkout of a coding chat to `branch` in two steps (see
    /// [`bundle_script`]): the commit and bundle are made with no
    /// credential, and only a clean repository of ours pushes them with the
    /// token. The output says `vesper-checkpoint-absent` when there is no
    /// checkout, [`CHECKPOINT_PUSHED`] after a push, and nothing (with the
    /// commit's [`CheckpointMeta`] markers) when the work is already on the
    /// remote or in one of the chat's pull requests.
    async fn push_chat_checkpoint(
        &self,
        ctx: &Ctx,
        run: &Run,
        chat_id: Uuid,
        repo: &ChatRepository,
        branch: &str,
        env: &HashMap<String, String>,
    ) -> Result<String, AppError> {
        let token = env.get("GH_TOKEN").map(String::as_str).unwrap_or_default();
        if self.uses_host_git_auth() {
            let skip = |meta: CheckpointMeta| -> BoxFuture<'_, bool> {
                Box::pin(async move {
                    self.chat_commit_already_in_pr(ctx, chat_id, &repo.repo_url, token, &meta)
                        .await
                })
            };
            return match &self.host_git {
                Some(host) => {
                    host.push_checkpoint_on_host(
                        self,
                        ctx,
                        run.id,
                        &repo.directory,
                        branch,
                        &repo.repo_url,
                        token,
                        &skip,
                    )
                    .await
                }
                None => {
                    self.push_checkpoint_on_host(
                        ctx,
                        run.id,
                        &repo.directory,
                        branch,
                        &repo.repo_url,
                        token,
                        Some(&skip),
                    )
                    .await
                }
            };
        }
        let script = format!(
            "if [ ! -d {} ]; then echo vesper-checkpoint-absent; exit 0; fi\n(cd {}\n{})\n",
            shell_quote(&format!("{}/.git", repo.directory)),
            shell_quote(&repo.directory),
            chat_checkpoint_commit_script()
        );
        let commit_out = self
            .run_script(ctx, run.id, "vesper-checkpoint", &script, &HashMap::new())
            .await?;
        if commit_out.contains("vesper-checkpoint-absent") {
            return Ok(commit_out);
        }
        if commit_out.contains(CHECKPOINT_LOGIN_IN_HISTORY) {
            return Err(checkpoint_login_in_history_error());
        }
        let bundle = format!("{PUSH_ROOT}/checkpoint-{}.bundle", run.id);
        let bare = format!("{PUSH_ROOT}/checkpoint-{}.git", run.id);
        let r = self
            .push_chat_checkpoint_bundle(
                ctx,
                run,
                chat_id,
                repo,
                branch,
                token,
                &commit_out,
                &bundle,
                &bare,
            )
            .await;
        let cleanup = format!(
            "rm -rf {} {} {}",
            shell_quote(&bundle),
            shell_quote(&format!("{bundle}.lock")),
            shell_quote(&bare)
        );
        let _ = self
            .run_script(
                &ctx.without_cancel(),
                run.id,
                "vesper-checkpoint-cleanup",
                &cleanup,
                &HashMap::new(),
            )
            .await;
        r
    }

    #[allow(clippy::too_many_arguments)]
    async fn push_chat_checkpoint_bundle(
        &self,
        ctx: &Ctx,
        run: &Run,
        chat_id: Uuid,
        repo: &ChatRepository,
        branch: &str,
        token: &str,
        commit_out: &str,
        bundle: &str,
        bare: &str,
    ) -> Result<String, AppError> {
        let out = self
            .run_script(
                ctx,
                run.id,
                "vesper-checkpoint-bundle",
                &bundle_script(&repo.directory, CHAT_CHECKPOINT_REF, bundle),
                &HashMap::new(),
            )
            .await?;
        if !out.contains(BUNDLE_MARKER) {
            return Ok(commit_out.to_string()); // already on the remote
        }
        let meta = parse_checkpoint_meta(commit_out);
        if self
            .chat_commit_already_in_pr(ctx, chat_id, &repo.repo_url, token, &meta)
            .await
        {
            return Ok(commit_out.to_string());
        }
        // The token only ever goes to github.com; another remote gets none.
        let mut url = repo.repo_url.clone();
        let mut push_env = HashMap::new();
        if let Some(u) = https_url(&repo.repo_url) {
            url = u;
            if !token.is_empty() {
                push_env.insert("GH_TOKEN".to_string(), token.to_string());
            }
        }
        let out = self
            .run_script(
                ctx,
                run.id,
                "vesper-checkpoint-push",
                &push_checkpoint_bundle_script(bundle, bare, &url, branch, self.isolates_git()),
                &push_env,
            )
            .await?;
        if out.contains(CHECKPOINT_REMOTE_HAS) {
            return Ok(commit_out.to_string());
        }
        Ok(format!("{commit_out}\n{CHECKPOINT_PUSHED}"))
    }
}

#[cfg(test)]
#[path = "checkpoint_tests.rs"]
mod tests;
