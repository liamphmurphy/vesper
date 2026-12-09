//! Saving a run's work before its workspace goes. Port of
//! `server/internal/runner/checkpoint.go`.
//!
//! Partial port: pushing one checkout of a coding chat (Go
//! `pushChatCheckpoint`, with `chatCommitAlreadyInPR`) and dropping
//! checkpoints a pull request already contains (Go
//! `cleanupChatCheckpointsFromPRs`) go through the [`ChatCheckpointPusher`]
//! stand-in on `Runner::chat_checkpoints`: they need `push_staging.go`'s
//! bundle scripts, `microvm_git.go`'s host-side push and the `pushreq`
//! GitHub client, none ported. Without it a coding chat with repositories
//! can't be checkpointed, so its workspace is kept (and the failure
//! recorded) rather than discarded.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::backend::{ExecSpec, shell_quote};
use super::execution::{Ctx, cancellable, db};
use super::hold::go_duration;
use super::prepare::{CHECKPOINT_RECOVERED, SSH_KEY_ENV};
use super::process::capture_process;
use super::runner_lifecycle::{Runner, redact};
use super::runner_start::allowed_scope;
use super::subagent_worktree::last_lines;
use crate::repositories::{CHECKPOINT_REF_PREFIX, LEGACY_CHECKPOINT_PREFIX};
use crate::runs::{self, PURPOSE_CHAT};
use crate::store::checkpoints::{
    RecordRunCheckpointParams, mark_checkpoint_recovered, record_run_checkpoint,
};
use crate::store::models::{ChatRepository, Run};
use crate::store::{chat as qc, repositories as qrepo, runner as qr};

/// How long a workspace script may run (Go's `ScriptTimeout`). A push that
/// hangs on the network would otherwise hold its caller, and a sweep or a
/// run's start, indefinitely.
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

/// The text after the last line starting with `marker` (Go `markerValue`,
/// `push_staging.go`, which this file shares).
fn marker_value(out: &str, marker: &str) -> String {
    let marker = marker.trim();
    let mut v = String::new();
    for line in out.split('\n') {
        if let Some(rest) = line.trim().strip_prefix(marker) {
            v = rest.trim().to_string();
        }
    }
    v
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
/// the working tree on top of it when anything is uncommitted.
pub const CHECKPOINT_COMMIT: &str = r#"set -eu
[ -d .git ] || exit 0
git remote get-url origin >/dev/null 2>&1 || exit 0
git rev-parse -q --verify HEAD >/dev/null || exit 0
idx=$(git rev-parse --git-path vesper-checkpoint-index)
trap 'rm -f "$idx" "$idx.lock"' EXIT
rm -f "$idx.lock"
cp "$(git rev-parse --git-path index)" "$idx"
GIT_INDEX_FILE="$idx" git add -A -- .
tree=$(GIT_INDEX_FILE="$idx" git write-tree)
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
    let mut b = String::from(CHECKPOINT_COMMIT);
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

/// Step 1 of a coding chat's checkpoint, run with no credential: the work as
/// one commit, at [`CHAT_CHECKPOINT_REF`].
pub fn chat_checkpoint_commit_script() -> String {
    format!("{CHECKPOINT_COMMIT}git update-ref {CHAT_CHECKPOINT_REF} \"$commit\"\n")
}

/// Lists what a chat left that no checkpoint can save: any file beyond
/// Vesper's own, when the workspace isn't a checkout with a remote.
const CHAT_STRAY_FILES_SCRIPT: &str = r#"if [ -d .git ] && git remote get-url origin >/dev/null 2>&1 && git rev-parse -q --verify HEAD >/dev/null; then exit 0; fi
for f in * .[!.]* ..?*; do
  [ -e "$f" ] || continue
  case "$f" in AGENTS.md|CLAUDE.md|.vesper-run|.lazyagents|.claude|.codex|.agents) ;; *) printf '%s\n' "$f" ;; esac
done"#;

/// Pushes a coding chat's checkouts to their checkpoint refs (a stand-in for
/// Go's `pushChatCheckpoint` and `cleanupChatCheckpointsFromPRs` until
/// `push_staging.go`, `microvm_git.go` and `pushreq` are ported).
pub trait ChatCheckpointPusher: Send + Sync {
    /// Saves one checkout to `branch`. The output says
    /// `vesper-checkpoint-absent` when there is no checkout,
    /// [`CHECKPOINT_PUSHED`] after a push, and nothing (with the commit's
    /// [`CheckpointMeta`] markers) when the work is already on the remote or
    /// in one of the chat's pull requests. `env` holds `GH_TOKEN` and the SSH
    /// key when the workspace has them.
    fn push<'a>(
        &'a self,
        ctx: &'a Ctx,
        run: &'a Run,
        chat_id: Uuid,
        repo: &'a ChatRepository,
        branch: &'a str,
        env: &'a HashMap<String, String>,
    ) -> BoxFuture<'a, Result<String, AppError>>;

    /// Drops the chat's open checkpoints of `repo_url` that its pushed pull
    /// requests already contain, logging failures.
    fn cleanup_from_prs<'a>(
        &'a self,
        ctx: &'a Ctx,
        chat_id: Uuid,
        repo_url: &'a str,
        token: &'a str,
        run_id: Uuid,
    ) -> BoxFuture<'a, ()>;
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

    /// [`Runner::run_script`] killed after `timeout` (Go tests change
    /// `ScriptTimeout`).
    async fn run_script_with_timeout(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, AppError> {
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
        let (output, code, err) = r?;
        if let Some(err) = err {
            return Err(AppError::internal(err));
        }
        if expired.load(Ordering::SeqCst) {
            return Err(AppError::internal(format!(
                "{name} timed out after {}: {}",
                go_duration(timeout),
                last_lines(&output, 10)
            )));
        }
        if code != 0 {
            return Err(AppError::internal(format!(
                "exit {code}: {}",
                last_lines(&output, 10)
            )));
        }
        Ok(output)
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
        if let Ok(Some(run)) = run
            && run.purpose == PURPOSE_CHAT
        {
            return self.checkpoint_chat(ctx, run).await;
        }
        Ok(())
    }

    /// Saves a chat's work before its workspace is given up: a coding chat's
    /// to a checkpoint ref. Files with nowhere to go stay on disk, and the run
    /// stops tracking them so the sweep doesn't keep retrying. An error means
    /// the workspace must not be removed. A deleted chat's goes with it.
    async fn checkpoint_chat(&self, ctx: &Ctx, run: Run) -> Result<(), AppError> {
        if run.checkpoint_at.is_some() {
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
                let out = match &self.chat_checkpoints {
                    Some(p) => p.push(ctx, &run, chat.id, repo, &branch, &env).await,
                    None => Err(AppError::internal(
                        "runner: pushing a chat's checkpoint is not ported yet",
                    )),
                };
                let out = match out {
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
                if checkpoint.is_none()
                    && !token.is_empty()
                    && let Some(p) = &self.chat_checkpoints
                {
                    p.cleanup_from_prs(ctx, chat.id, &repo.repo_url, &token, run.id)
                        .await;
                }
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
            let path = self.backend.workspace_dir(&run.id.to_string());
            self.event(
                ctx,
                run.id,
                "lifecycle",
                json!({"state": "workspace_kept", "files": files, "path": path}),
            )
            .await;
            cancellable(ctx, async {
                qr::set_run_workspace(&self.pool, run.id, None)
                    .await
                    .map_err(db)
            })
            .await?;
            return Err(AppError::internal(format!(
                "kept the workspace: {} file(s) can't be checkpointed",
                files.len()
            )));
        }
        cancellable(ctx, async {
            qr::set_run_checkpoint(&self.pool, saved.as_deref(), run.id)
                .await
                .map_err(db)
        })
        .await
    }

    /// Records why, with one timeline entry per distinct failure since the
    /// sweep retries.
    async fn checkpoint_failed(&self, ctx: &Ctx, run: &Run, cause: AppError) -> AppError {
        if ctx.is_cancelled() {
            return AppError::internal("context canceled");
        }
        let msg = cause.to_string();
        if run.checkpoint_error.as_deref() != Some(msg.as_str()) {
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

    /// Marks the checkpoints a chat's setup recovered (its
    /// [`CHECKPOINT_RECOVERED`] lines) as recovered by this run.
    pub async fn record_recovered_chat_checkpoints(&self, ctx: &Ctx, run_id: Uuid, output: &str) {
        if !output.contains(CHECKPOINT_RECOVERED) {
            return;
        }
        let Ok(Some(chat)) = cancellable(ctx, async {
            qc::chat_session_for_run(&self.pool, Some(run_id))
                .await
                .map_err(db)
        })
        .await
        else {
            return;
        };
        let Ok(repos) = cancellable(ctx, async {
            qrepo::chat_repositories(&self.pool, chat.id)
                .await
                .map_err(db)
        })
        .await
        else {
            return;
        };
        let prefix = format!("{CHECKPOINT_RECOVERED} ");
        for line in output.split('\n') {
            let Some(branch) = line.trim().strip_prefix(prefix.as_str()) else {
                continue;
            };
            if branch.is_empty() {
                continue;
            }
            for repo in &repos {
                if repo.checkpoint_branch.as_deref() == Some(branch) {
                    self.event(
                        ctx,
                        run_id,
                        "lifecycle",
                        json!({"state": "checkpoint_recovered", "branch": branch, "repo": repo.repo_url}),
                    )
                    .await;
                    let _ = cancellable(ctx, async {
                        mark_checkpoint_recovered(&self.pool, run_id, &repo.repo_url, branch)
                            .await
                            .map_err(db)
                    })
                    .await;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "checkpoint_tests.rs"]
mod tests;
