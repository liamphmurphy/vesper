//! A microVM runner node enrolled with a remote control plane: `vesper runner
//! connect` with `RUNNER_BACKEND=microvm`, which is how the Mac app
//! contributes this Mac's microVMs to a remote Vesper server.
//!
//! In `vesper app`, the executor hands a turn's test environment, code review,
//! checkpoint and PR gate jobs to the embedded control service, a `Runner` on
//! the app's own database. A zero-DB node has no database. Like the process
//! executor on every other remote node, it reads the turn's code changes and
//! pushes its checkpoint itself and reports them in the turn's events and
//! settlement, which `persist_turn_completion` stores.
//!
//! Pushes never run in the VM: its git credentials stay on the host
//! (`host_only_env`), and its `origin` fetches through the read-only
//! microVM git proxy, which refuses `git-receive-pack`. As in
//! `Runner::stage_on_host` and `Runner::push_checkpoint_on_host`, the guest
//! bundles the commits with no credential, the bundle is copied to a private
//! host directory, and this host pushes it to the repository the control
//! plane named.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use vesper_harness::login_files::is_login_file;
use vesper_node::turn_code::TurnCode;
use vesper_node::{
    MAX_GATE_CHECK_OUTPUT_BYTES, PrGateJobPayload, PushStageJobPayload, deferred_gate_receipt,
    gate_check_deferral, not_applicable_gate_receipt, zeroize_bundle, zeroize_string,
};
use vesper_node_proto::{PreparedTurnSpec, TurnJobKind, TurnJobRequest, TurnJobResult};
use vesper_runner::engine::backend::{Backend, ExecSpec, shell_quote};
use vesper_runner::engine::checkpoint::{
    CHAT_CHECKPOINT_REF, CHECKPOINT_LOGIN_IN_HISTORY, CHECKPOINT_REMOTE_HAS,
    chat_checkpoint_commit_script, checkpoint_login_in_history_error, checkpoint_too_large_reason,
    largest_unsaved_files_script, parse_checkpoint_meta,
};
use vesper_runner::engine::codechanges::apply_code_change_budget;
use vesper_runner::engine::codechanges_run::workspace_code_changes;
use vesper_runner::engine::execution::Ctx;
use vesper_runner::engine::microvm_git::{
    HostTempDir, MAX_HOST_BUNDLE_BYTES, copy_guest_file_to_host, run_host_push_script,
};
use vesper_runner::engine::prepare::{CHAT_BRANCH_CONFIG, SSH_KEY_ENV};
use vesper_runner::engine::push_staging::{
    BUNDLE_MARKER, PUSH_ROOT, bundle_path, bundle_script, https_url, push_bundle_script,
    push_checkpoint_bundle_script, push_error_detail,
};
use vesper_runner::engine::runner_lifecycle::redact;

use super::MicroVmNodeTurnExecutor;

/// Git config key a checkout's starting commit is recorded under, shared with
/// `vesper_node::turn_code` and the legacy setup script.
const BASE_CONFIG: &str = "vesper.base";
/// Bounds each git step run in the VM at the end of a turn.
const GIT_STEP_TIMEOUT_SECS: u64 = 120;
/// Default per-stream capture cap for [`exec_capture`].
const DEFAULT_EXEC_CAPTURE_BYTES: u64 = 64 * 1024;
/// Maximum serialized review JSON accepted from a staged push (matches
/// `vesper_node::git::staged_review`).
const MAX_STAGED_REVIEW_BYTES: usize = 3 * 1024 * 1024;
/// Stdout cap for [`push_stage_review_script`]: must comfortably hold any diff
/// whose serialized review stays within [`MAX_STAGED_REVIEW_BYTES`] (plus
/// markers, numstat, commit list, and gate config) while keeping memory bounded.
const PUSH_STAGE_REVIEW_STDOUT_BYTES: u64 = 4 * 1024 * 1024;
const REMOTE_REFS_MARKER: &str = "--vesper-remote-refs--";
const RECORDED_BRANCHES_MARKER: &str = "--vesper-recorded-branches--";
const PUSH_HEAD_MARKER: &str = "--vesper-push-head--";
const REVIEW_BASE_BRANCH_MARKER: &str = "--vesper-review-base-branch--";
const REVIEW_BASE_SHA_MARKER: &str = "--vesper-review-base-sha--";
const REVIEW_STATS_MARKER: &str = "--vesper-review-stats--";
const REVIEW_PATCH_MARKER: &str = "--vesper-review-patch--";
const REVIEW_COMMITS_MARKER: &str = "--vesper-review-commits--";
const REVIEW_CONFIG_MARKER: &str = "--vesper-review-config--";
const REVIEW_END_MARKER: &str = "--vesper-review-end--";

/// The checkpoint a zero-DB turn pushed, or why it couldn't.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ZeroDbCheckpoint {
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    pub error: Option<String>,
}

/// A checkout's directory relative to the run workspace (`""` for its root),
/// or `None` for a target that would leave it.
pub(super) fn checkout_dir(target: &str) -> Option<String> {
    let t = target.trim();
    if t.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for part in t.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

/// The checkpoint branch a turn saves to: the spec's, else its primary
/// checkout's (as the process executor resolves it).
pub(super) fn effective_checkpoint_branch(spec: &PreparedTurnSpec) -> Option<String> {
    spec.checkpoint_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            spec.repo_checkouts
                .first()
                .and_then(|r| r.checkpoint_branch.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned)
}

/// The hidden ref a checkpoint branch is pushed to on `origin`, the one
/// `microvm_checkpoint_hydrate_script` and the process executor use. `None`
/// for a name git would refuse or read as an option.
pub(super) fn checkpoint_push_ref(branch: &str) -> Option<String> {
    let suffix = vesper_node::git::normalize_checkpoint_branch_suffix(branch);
    let valid = !suffix.is_empty()
        && !suffix.starts_with('-')
        && !suffix.contains("..")
        && !suffix.contains("//")
        && !suffix.ends_with(".lock")
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'));
    valid.then(|| format!("refs/vesper/checkpoints/{suffix}"))
}

/// Records the checkout's current commit as `vesper.base` the first time a
/// turn sees it (an existing value is kept), so the turn's changes are read
/// against where the chat started.
fn record_base_script(dir: &str) -> String {
    format!(
        "cd -- {} 2>/dev/null || exit 0\n[ -d .git ] || exit 0\n\
         git config --get {BASE_CONFIG} >/dev/null 2>&1 && exit 0\n\
         head=$(git rev-parse -q --verify HEAD 2>/dev/null) || exit 0\n\
         git config {BASE_CONFIG} \"$head\"\n",
        shell_quote(if dir.is_empty() { "." } else { dir })
    )
}

/// Prints the checkout's base, its `origin` remote-tracking refs and the work
/// branches the chat recorded, split by markers.
fn checkout_state_script(dir: &str) -> String {
    format!(
        "cd -- {} 2>/dev/null || exit 0\n[ -d .git ] || exit 0\n\
         git config --get {BASE_CONFIG} 2>/dev/null || true\n\
         echo '{REMOTE_REFS_MARKER}'\n\
         git for-each-ref --format='%(refname)' refs/remotes/origin/ 2>/dev/null || true\n\
         echo '{RECORDED_BRANCHES_MARKER}'\n\
         git config --get-all {CHAT_BRANCH_CONFIG} 2>/dev/null || true\n",
        shell_quote(if dir.is_empty() { "." } else { dir })
    )
}

/// Builds the checkout's work (HEAD plus anything uncommitted, as one commit
/// from a scratch index) at `CHAT_CHECKPOINT_REF`, with no credential,
/// refusing work that carries a harness login file. Prints nothing when `dir`
/// isn't a checkout with an `origin`.
fn checkpoint_commit_step_script(dir: &str) -> String {
    format!(
        "cd -- {} 2>/dev/null || exit 0\n{}",
        shell_quote(dir_or_dot(dir)),
        chat_checkpoint_commit_script()
    )
}

/// `dir` as a path the guest scripts can `cd` into (`.` for the workspace root).
fn dir_or_dot(dir: &str) -> &str {
    if dir.is_empty() { "." } else { dir }
}

/// What [`checkout_state_script`] printed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct CheckoutState {
    pub base: Option<String>,
    /// Recorded work branches `origin` has, oldest first, deduplicated.
    pub pushed: Vec<String>,
}

pub(super) fn parse_checkout_state(out: &str) -> CheckoutState {
    let (head, rest) = out.split_once(REMOTE_REFS_MARKER).unwrap_or((out, ""));
    let (remote, recorded) = rest
        .split_once(RECORDED_BRANCHES_MARKER)
        .unwrap_or((rest, ""));
    let base = head
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .filter(|b| (40..=64).contains(&b.len()) && b.bytes().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase);
    let remote: HashSet<&str> = remote
        .lines()
        .map(str::trim)
        .filter_map(|r| r.strip_prefix("refs/remotes/origin/"))
        .collect();
    let mut seen = HashSet::new();
    let pushed = recorded
        .lines()
        .map(str::trim)
        .filter(|n| !n.is_empty() && remote.contains(n) && seen.insert(*n))
        .map(ToOwned::to_owned)
        .collect();
    CheckoutState { base, pushed }
}

/// Secret values as the env map the runner's `redact` takes.
fn redact_env(sensitive: &[String]) -> HashMap<String, String> {
    sensitive
        .iter()
        .filter(|v| v.len() >= 6)
        .enumerate()
        .map(|(i, v)| (format!("SECRET_{i}"), v.clone()))
        .collect()
}

fn validate_git_ref(label: &str, value: &str) -> Result<(), String> {
    let v = value.trim();
    if v.is_empty()
        || v.starts_with('-')
        || v.contains("..")
        || v.contains("//")
        || v.ends_with(".lock")
        || v.bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(format!("invalid {label}: {value:?}"));
    }
    Ok(())
}

/// Filters `git status --porcelain` lines, ignoring Vesper runtime directories
/// and harness login files (mirroring `vesper_node::git::check_git_clean_worktree`).
pub(super) fn filter_dirty_worktree_lines(raw: &str) -> Vec<&str> {
    raw.lines()
        .filter(|line| {
            if line.len() < 4 {
                return !line.trim().is_empty();
            }
            let path_part = line[3..].trim().trim_matches('"');
            !(path_part == ".vesper-run"
                || path_part.starts_with(".vesper-run/")
                || path_part == ".lazyagents"
                || path_part.starts_with(".lazyagents/")
                || is_login_file(path_part))
        })
        .collect()
}

/// Builds the guest-VM script that resolves `branch` and prints its commit
/// and the staged review (base branch and commit, diff, commits and the base
/// branch's gate config), delimited by markers. It pushes nothing: reading
/// `origin` works through the VM's read-only git proxy.
pub(super) fn push_stage_review_script(dir: &str, branch: &str) -> String {
    format!(
        "set -eu\n\
         cd -- {}\n\
         git remote get-url origin >/dev/null 2>&1 || {{ echo 'refusing to push: the checkout has no origin remote' >&2; exit 2; }}\n\
         head_sha=$(git rev-parse --verify {})\n\
         [ -n \"$head_sha\" ] || {{ echo 'git rev-parse returned empty SHA' >&2; exit 2; }}\n\
         printf '%s\\n%s\\n' '{PUSH_HEAD_MARKER}' \"$head_sha\"\n\
         base_branch=$(git ls-remote --symref origin HEAD | sed -n 's|^ref: refs/heads/\\(.*\\)\\tHEAD$|\\1|p' | head -n 1)\n\
         [ -n \"$base_branch\" ] || {{ echo 'Set a default branch on origin before requesting a push.' >&2; exit 3; }}\n\
         git fetch --no-tags origin \"refs/heads/$base_branch\"\n\
         tip=$(git rev-parse --verify 'FETCH_HEAD^{{commit}}')\n\
         base_sha=$(git merge-base \"$tip\" \"$head_sha\")\n\
         printf '%s\\n%s\\n' '{REVIEW_BASE_BRANCH_MARKER}' \"$base_branch\"\n\
         printf '%s\\n%s\\n' '{REVIEW_BASE_SHA_MARKER}' \"$base_sha\"\n\
         printf '%s\\n' '{REVIEW_STATS_MARKER}'\n\
         git diff --no-ext-diff --no-textconv -M --numstat -z \"$base_sha\" \"$head_sha\" --\n\
         printf '\\n%s\\n' '{REVIEW_PATCH_MARKER}'\n\
         git diff --no-ext-diff --no-textconv -M -p \"$base_sha\" \"$head_sha\" --\n\
         printf '\\n%s\\n' '{REVIEW_COMMITS_MARKER}'\n\
         git log -100 --format='%H%x1f%s%x1e' \"$base_sha..$head_sha\" --\n\
         printf '\\n%s\\n' '{REVIEW_CONFIG_MARKER}'\n\
         if [ -n \"$(git ls-tree \"$tip\" -- .vesper/gates.yaml)\" ]; then\n\
           git show \"$tip:.vesper/gates.yaml\"\n\
         elif [ -n \"$(git ls-tree \"$tip\" -- .vesper/gates.yml)\" ]; then\n\
           git show \"$tip:.vesper/gates.yml\"\n\
         fi\n\
         printf '\\n%s\\n' '{REVIEW_END_MARKER}'\n",
        shell_quote(dir_or_dot(dir)),
        shell_quote(branch),
    )
}

fn between_markers<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let start_line = format!("{start}\n");
    let (_, rest) = text.split_once(&start_line)?;
    let (body, _) = rest.split_once(end)?;
    Some(body)
}

/// Parses stdout from [`push_stage_review_script`] into `(head_sha, review)`.
pub(super) fn parse_push_stage_output(out: &str) -> Result<(String, serde_json::Value), String> {
    let (_, after_head) = out
        .split_once(&format!("{PUSH_HEAD_MARKER}\n"))
        .ok_or_else(|| "push stage output missing head SHA".to_string())?;
    let head_sha = after_head
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| "push stage returned empty head SHA".to_string())?
        .to_string();
    let base_branch = between_markers(out, REVIEW_BASE_BRANCH_MARKER, REVIEW_BASE_SHA_MARKER)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "staged review missing base branch".to_string())?;
    let base_sha = between_markers(out, REVIEW_BASE_SHA_MARKER, REVIEW_STATS_MARKER)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "staged review missing base SHA".to_string())?;
    let stats = between_markers(out, REVIEW_STATS_MARKER, REVIEW_PATCH_MARKER)
        .ok_or_else(|| "staged review missing diff stats".to_string())?
        .trim_end_matches('\n')
        .as_bytes();
    let patch = between_markers(out, REVIEW_PATCH_MARKER, REVIEW_COMMITS_MARKER)
        .ok_or_else(|| "staged review missing diff patch".to_string())?
        .trim_end_matches('\n');
    let commits = between_markers(out, REVIEW_COMMITS_MARKER, REVIEW_CONFIG_MARKER)
        .ok_or_else(|| "staged review missing commits".to_string())?
        .trim_end_matches('\n');
    let config = between_markers(out, REVIEW_CONFIG_MARKER, REVIEW_END_MARKER)
        .ok_or_else(|| "staged review missing gate config".to_string())?
        .trim_end_matches('\n');
    let files = vesper_runner::engine::codechanges::parse_code_changes(stats, patch, false)
        .map_err(|_| "Incomplete staged diff. Request a fresh review.".to_string())?;
    let review = serde_json::json!({
        "base_branch": base_branch,
        "base_sha": base_sha,
        "files": files,
        "commits": commits,
        "config": config,
    });
    if review.to_string().len() > MAX_STAGED_REVIEW_BYTES {
        return Err("Review exceeds 3 MiB. Split the change and request another push.".to_string());
    }
    Ok((head_sha, review))
}

fn gate_fail_result(req: &TurnJobRequest, error: String) -> TurnJobResult {
    TurnJobResult {
        job_id: req.job_id.clone(),
        run_id: req.run_id.clone(),
        kind: TurnJobKind::PrGate,
        ok: false,
        result: serde_json::Value::Null,
        error: Some(error),
    }
}

fn push_fail_result(req: &TurnJobRequest, error: String) -> TurnJobResult {
    TurnJobResult {
        job_id: req.job_id.clone(),
        run_id: req.run_id.clone(),
        kind: TurnJobKind::PushStage,
        ok: false,
        result: serde_json::Value::Null,
        error: Some(error),
    }
}

/// Builds the guest-VM environment and sensitive redaction list for a zero-DB
/// `PushStage` job, including `SSH_KEY_ENV` when an SSH private key was brokered.
fn build_push_stage_git_env(
    payload_env: BTreeMap<String, String>,
    creds: &vesper_node_proto::PreparedCredentialBundle,
) -> (HashMap<String, String>, Vec<String>) {
    let mut git_env: HashMap<String, String> = payload_env.into_iter().collect();
    for (k, v) in &creds.env {
        git_env.insert(k.clone(), v.clone());
    }
    if let Some(ssh_key) = creds
        .ssh_private_key
        .as_ref()
        .filter(|s| !s.trim().is_empty())
    {
        git_env.insert(SSH_KEY_ENV.to_string(), ssh_key.clone());
    }
    vesper_node::GitAuthor::from_bundle(creds).apply_env(&mut git_env);

    let mut sensitive: Vec<String> = creds.env.values().cloned().collect();
    if let Some(ref key) = creds.ssh_private_key {
        sensitive.push(key.clone());
    }
    (git_env, sensitive)
}

/// What a command run in a run's workspace printed, streams kept apart.
pub(super) struct ExecCapture {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
}

impl ExecCapture {
    /// stdout followed by stderr, as a person reading the log would want them.
    pub fn combined(self) -> String {
        let mut out = self.stdout;
        if !self.stderr.trim().is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&self.stderr);
        }
        out
    }
}

/// Runs `spec` in `run_id`'s workspace on `backend`, reading at most 64 KiB of
/// each stream. A timeout kills it and reports exit code 124.
pub(super) async fn exec_capture(
    backend: &dyn Backend,
    cancel: &CancellationToken,
    run_id: &str,
    spec: ExecSpec,
    timeout_secs: Option<u64>,
) -> Result<ExecCapture, vesper_node::NodeError> {
    exec_capture_with_limits(
        backend,
        cancel,
        run_id,
        spec,
        timeout_secs,
        DEFAULT_EXEC_CAPTURE_BYTES,
        DEFAULT_EXEC_CAPTURE_BYTES,
    )
    .await
}

/// Runs `spec` in `run_id`'s workspace on `backend`, reading at most
/// `stdout_limit` bytes of stdout and `stderr_limit` bytes of stderr. A
/// timeout kills it and reports exit code 124.
async fn exec_capture_with_limits(
    backend: &dyn Backend,
    cancel: &CancellationToken,
    run_id: &str,
    spec: ExecSpec,
    timeout_secs: Option<u64>,
    stdout_limit: u64,
    stderr_limit: u64,
) -> Result<ExecCapture, vesper_node::NodeError> {
    use tokio::io::AsyncReadExt as _;

    let proc = backend
        .start(cancel, run_id, spec)
        .await
        .map_err(vesper_node::NodeError::Io)?;
    let read = |r: Option<Box<dyn tokio::io::AsyncRead + Send + Unpin>>, limit: u64| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(r) = r {
                let _ = r.take(limit.saturating_add(1)).read_to_end(&mut buf).await;
            }
            let truncated = (buf.len() as u64) > limit;
            if truncated {
                buf.truncate(limit as usize);
            }
            (String::from_utf8_lossy(&buf).into_owned(), truncated)
        })
    };
    let out_task = read(proc.take_stdout(), stdout_limit);
    let err_task = read(proc.take_stderr(), stderr_limit);

    let timeout = timeout_secs
        .filter(|&s| s > 0)
        .map_or(Duration::MAX, Duration::from_secs);
    let code = tokio::select! {
        () = cancel.cancelled() => {
            let _ = proc.kill();
            proc.close();
            return Err(vesper_node::NodeError::Cancelled);
        }
        () = tokio::time::sleep(timeout) => {
            let _ = proc.kill();
            proc.close();
            124
        }
        res = proc.wait() => res.map_err(vesper_node::NodeError::Io)?,
    };
    proc.close();
    let (stdout, stdout_truncated) = out_task.await.unwrap_or_default();
    let (stderr, _) = err_task.await.unwrap_or_default();
    Ok(ExecCapture {
        code,
        stdout,
        stderr,
        stdout_truncated,
    })
}

/// Runs a git `script` in the run's workspace with `env`, bounded by
/// [`GIT_STEP_TIMEOUT_SECS`], returning its exit code and combined output.
async fn git_step_on(
    backend: &dyn Backend,
    cancel: &CancellationToken,
    run_id: &str,
    name: &str,
    script: String,
    env: HashMap<String, String>,
) -> Result<(i32, String), String> {
    exec_capture(
        backend,
        cancel,
        run_id,
        ExecSpec {
            name: name.to_string(),
            argv: vec!["sh".to_string(), "-c".to_string(), script],
            env,
            dir: String::new(),
            files: HashMap::new(),
            networks: Vec::new(),
        },
        Some(GIT_STEP_TIMEOUT_SECS),
    )
    .await
    .map(|out| (out.code, out.combined()))
    .map_err(|e| e.to_string())
}

/// Where this host pushes `repo_url`, and with which token: GitHub over
/// HTTPS with the turn's token, any other URL as given, with none (the token
/// is only ever sent to github.com).
fn host_push_target(repo_url: &str, git_env: &HashMap<String, String>) -> (String, String) {
    match https_url(repo_url) {
        Some(url) => {
            let token = ["GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"]
                .iter()
                .filter_map(|k| git_env.get(*k))
                .find(|v| !v.trim().is_empty())
                .cloned()
                .unwrap_or_default();
            (url, token)
        }
        None => (repo_url.trim().to_string(), String::new()),
    }
}

/// Why a guest bundle couldn't be pushed from the host.
#[derive(Debug)]
enum HostPushError {
    /// The bundle is over [`MAX_HOST_BUNDLE_BYTES`].
    TooLarge,
    Failed(String),
}

/// Copies `guest_bundle` out of the run's workspace into a private (`0700`)
/// host directory and runs the push script `script(bundle, bare)` builds
/// there, passing `token` only as `GH_TOKEN`. Returns the script's output.
async fn push_guest_bundle_from_host(
    backend: &dyn Backend,
    cancel: &CancellationToken,
    run_id: &str,
    guest_bundle: &str,
    token: &str,
    script: impl FnOnce(&str, &str) -> String,
) -> Result<String, HostPushError> {
    let host_tmp =
        HostTempDir::new("vesper-node-push-").map_err(|e| HostPushError::Failed(e.to_string()))?;
    let host_bundle = host_tmp.path().join("push.bundle");
    copy_guest_file_to_host(
        cancel,
        backend,
        run_id,
        guest_bundle,
        &host_bundle,
        MAX_HOST_BUNDLE_BYTES,
    )
    .await
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::FileTooLarge {
            HostPushError::TooLarge
        } else {
            HostPushError::Failed(format!("read the bundle: {e}"))
        }
    })?;
    let script = script("push.bundle", "stage.git");
    let ctx = Ctx::new(cancel.clone());
    match run_host_push_script(&ctx, &script, &host_bundle, token).await {
        (out, None) => Ok(out),
        (out, Some(err)) => Err(HostPushError::Failed(push_error_detail(&out, Some(&err)))),
    }
}

/// Removes a guest bundle (and git's lock beside it), whatever happened.
async fn remove_guest_bundle(backend: &dyn Backend, run_id: &str, guest_bundle: &str) {
    let script = format!(
        "rm -f {} {}",
        shell_quote(guest_bundle),
        shell_quote(&format!("{guest_bundle}.lock"))
    );
    let _ = git_step_on(
        backend,
        &CancellationToken::new(),
        run_id,
        "vesper-push-cleanup",
        script,
        HashMap::new(),
    )
    .await;
}

/// Saves a zero-DB main turn's primary checkout to its checkpoint ref:
/// builds the work as one commit and bundles it in the guest with no
/// credential, then pushes the bundle from this host to the checkout's
/// repository. `git_env` is the turn's environment: the guest gets it for git
/// identity (the backend keeps its credentials out of the VM) and this host
/// takes the token from it. Failures land in `error`; the turn is never
/// failed.
pub(super) async fn push_zero_db_checkpoint_on(
    backend: &dyn Backend,
    cancel: &CancellationToken,
    spec: &PreparedTurnSpec,
    git_env: HashMap<String, String>,
    sensitive: &[String],
) -> ZeroDbCheckpoint {
    let branch = effective_checkpoint_branch(spec);
    let mut out = ZeroDbCheckpoint {
        branch: branch.clone(),
        ..ZeroDbCheckpoint::default()
    };
    let Some(branch) = branch else {
        return out;
    };
    let Some(push_ref) = checkpoint_push_ref(&branch) else {
        out.error = Some(format!(
            "checkpoint not saved: invalid checkpoint branch {branch:?}"
        ));
        return out;
    };
    // Only a checkout the control plane cloned has a repository to save to.
    let Some(primary) = spec.repo_checkouts.first() else {
        return out;
    };
    let Some(dir) = checkout_dir(&primary.target_dir) else {
        return out;
    };
    let env = redact_env(sensitive);
    let fail = |msg: String| Some(format!("checkpoint not saved: {}", redact(&msg, &env)));
    let run_id = spec.run_id.as_str();

    let commit_out = match git_step_on(
        backend,
        cancel,
        run_id,
        "vesper-checkpoint",
        checkpoint_commit_step_script(&dir),
        git_env.clone(),
    )
    .await
    {
        Ok((0, text)) => text,
        Ok((code, text)) => {
            out.error = fail(format!(
                "building the commit exited {code}: {}",
                text.trim()
            ));
            return out;
        }
        Err(err) => {
            out.error = fail(err);
            return out;
        }
    };
    if commit_out.contains(CHECKPOINT_LOGIN_IN_HISTORY) {
        out.error = Some(checkpoint_login_in_history_error().to_string());
        return out;
    }
    let meta = parse_checkpoint_meta(&commit_out);
    if meta.commit_sha.is_empty() {
        // Not a checkout with an origin: nothing to save.
        return out;
    }

    let guest_bundle = format!("{PUSH_ROOT}/checkpoint-{run_id}.bundle");
    let bundled = git_step_on(
        backend,
        cancel,
        run_id,
        "vesper-checkpoint-bundle",
        bundle_script(dir_or_dot(&dir), CHAT_CHECKPOINT_REF, &guest_bundle),
        HashMap::new(),
    )
    .await;
    let result = match bundled {
        // Everything is already on origin: there is nothing new to save.
        Ok((0, text)) if !text.contains(BUNDLE_MARKER) => Ok(None),
        Ok((0, _)) => {
            let (url, token) = host_push_target(&primary.clone_url, &git_env);
            push_guest_bundle_from_host(
                backend,
                cancel,
                run_id,
                &guest_bundle,
                &token,
                |b, bare| push_checkpoint_bundle_script(b, bare, &url, &push_ref, true),
            )
            .await
            .map(|pushed| (!pushed.contains(CHECKPOINT_REMOTE_HAS)).then_some(()))
        }
        Ok((code, text)) => Err(HostPushError::Failed(format!(
            "bundling exited {code}: {}",
            text.trim()
        ))),
        Err(err) => Err(HostPushError::Failed(err)),
    };
    let result = match result {
        Err(HostPushError::TooLarge) => {
            let largest = git_step_on(
                backend,
                cancel,
                run_id,
                "vesper-checkpoint-largest",
                largest_unsaved_files_script(dir_or_dot(&dir)),
                HashMap::new(),
            )
            .await
            .map(|(_, text)| text)
            .unwrap_or_default();
            Err(checkpoint_too_large_reason(MAX_HOST_BUNDLE_BYTES, &largest))
        }
        Err(HostPushError::Failed(msg)) => Err(format!("checkpoint not saved: {msg}")),
        Ok(pushed) => Ok(pushed),
    };
    remove_guest_bundle(backend, run_id, &guest_bundle).await;
    match result {
        Ok(Some(())) => out.commit_sha = Some(meta.commit_sha),
        // A branch on origin already holds this commit (or origin has all of
        // it): the hydrate script finds the work without a new checkpoint.
        Ok(None) => {}
        Err(msg) => out.error = Some(redact(&msg, &env)),
    }
    out
}

/// The argv a gate command or capability probe runs as in the guest. Not a
/// login shell (`sh -lc`, as on host nodes, where it loads the person's
/// toolchains): the image's Debian `/etc/profile` resets a non-root `PATH`,
/// dropping the run's Nix profile (`~/.nix-profile/bin`), so `cargo` and the
/// rest of the space's packages went missing. The backend's `PATH` already
/// has everything the agent's own turn had.
fn guest_shell_argv(command: &str) -> Vec<String> {
    vec!["sh".to_string(), "-c".to_string(), command.to_string()]
}

const GATE_CONFIG_MARKER: &str = "--vesper-gate-config--";
const GATE_CHANGED_MARKER: &str = "--vesper-gate-changed--";
const GATE_END_MARKER: &str = "--vesper-gate-end--";

/// Prints the base branch's `.vesper/gates.yaml` and the paths the checkout
/// changes from where it left that branch (committed, uncommitted and
/// untracked), between markers. The base is `origin`'s default branch,
/// fetched when the proxy can, else the clone's own `origin/HEAD`. Prints
/// nothing it can't work out.
fn gate_context_script(dir: &str) -> String {
    format!(
        "cd -- {} 2>/dev/null || exit 0\n\
         [ -d .git ] || exit 0\n\
         tip=\n\
         base_branch=$(git ls-remote --symref origin HEAD 2>/dev/null | sed -n 's|^ref: refs/heads/\\(.*\\)\\tHEAD$|\\1|p' | head -n 1)\n\
         if [ -n \"$base_branch\" ] && git fetch -q --no-tags origin \"refs/heads/$base_branch\" 2>/dev/null; then\n\
           tip=$(git rev-parse -q --verify 'FETCH_HEAD^{{commit}}' || true)\n\
         fi\n\
         [ -n \"$tip\" ] || tip=$(git rev-parse -q --verify 'refs/remotes/origin/HEAD^{{commit}}' || true)\n\
         [ -n \"$tip\" ] || exit 0\n\
         echo '{GATE_CONFIG_MARKER}'\n\
         if [ -n \"$(git ls-tree \"$tip\" -- .vesper/gates.yaml)\" ]; then\n\
           git show \"$tip:.vesper/gates.yaml\"\n\
         elif [ -n \"$(git ls-tree \"$tip\" -- .vesper/gates.yml)\" ]; then\n\
           git show \"$tip:.vesper/gates.yml\"\n\
         fi\n\
         echo '{GATE_CHANGED_MARKER}'\n\
         base=$(git merge-base \"$tip\" HEAD) || exit 0\n\
         git -c core.quotepath=off diff --name-only \"$base\" --\n\
         git -c core.quotepath=off ls-files --others --exclude-standard\n\
         echo '{GATE_END_MARKER}'\n",
        shell_quote(dir)
    )
}

/// What [`gate_context_script`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct GateContext {
    /// The base branch's gate config, when it has one.
    pub base_config: Option<String>,
    /// The paths the checkout changes from its base; `None` when unknown, so
    /// every check runs.
    pub changed: Option<Vec<String>>,
}

impl GateContext {
    /// Why `check` doesn't apply to this change, when its `skip_if_only` or
    /// `when_changed` paths rule it out (as `command_matches_changed` decides
    /// for the control plane's gates).
    fn not_applicable(&self, check: &vesper_node::PrGateCheckSpec) -> Option<String> {
        let changed = self.changed.as_deref()?;
        let cmd = vesper_runner::prgates::config::CommandSpec {
            skip_if_only: check.skip_if_only.clone(),
            when_changed: check.when_changed.clone(),
            ..Default::default()
        };
        (!vesper_runner::prgates::config::command_matches_changed(&cmd, changed))
            .then(|| "the change touches none of the paths it checks".to_string())
    }
}

pub(super) fn parse_gate_context(out: &str) -> GateContext {
    let Some((_, after_config)) = out.split_once(&format!("{GATE_CONFIG_MARKER}\n")) else {
        return GateContext::default();
    };
    let (config, after_changed) = after_config
        .split_once(&format!("{GATE_CHANGED_MARKER}\n"))
        .unwrap_or((after_config, ""));
    let config = config.trim_end_matches('\n');
    let changed = after_changed.split_once(GATE_END_MARKER).map(|(paths, _)| {
        let mut seen = HashSet::new();
        paths
            .lines()
            .map(str::trim)
            .filter(|p| !p.is_empty() && seen.insert(*p))
            .map(ToOwned::to_owned)
            .collect()
    });
    GateContext {
        base_config: (!config.trim().is_empty()).then(|| config.to_string()),
        changed,
    }
}

/// Executes a zero-DB `PrGate` job inside the run's guest VM, mirroring
/// `ProcessTurnExecutor::execute_pr_gate_job`.
pub(super) async fn execute_pr_gate_job_on(
    backend: &dyn Backend,
    req: TurnJobRequest,
    cancel: CancellationToken,
) -> TurnJobResult {
    let payload: PrGateJobPayload = match serde_json::from_value(req.payload.clone()) {
        Ok(p) => p,
        Err(err) => {
            return gate_fail_result(&req, format!("invalid pr_gate job payload: {err}"));
        }
    };

    let repo_dir = match payload
        .directory
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty() && *d != ".")
    {
        Some(dir) => match checkout_dir(dir) {
            Some(d) => d,
            None => {
                return gate_fail_result(
                    &req,
                    format!("unsafe gate directory outside workspace: {dir:?}"),
                );
            }
        },
        None => String::new(),
    };

    let sensitive: Vec<String> = payload.env.values().cloned().collect();
    let redact_map = redact_env(&sensitive);
    let gate_env: HashMap<String, String> = payload.env.into_iter().collect();

    // Inference runs on the control plane; the guest only supplies the files.
    if payload.op.as_deref() == Some("infer") {
        let cd_target = if repo_dir.is_empty() { "." } else { &repo_dir };
        let script = format!(
            "cd -- {} || exit 1\npython3 -c {}\n",
            shell_quote(cd_target),
            shell_quote(&vesper_node::infer_scan::scan_script())
        );
        return match git_step_on(
            backend,
            &cancel,
            &req.run_id,
            "vesper-pr-gate-infer",
            script,
            HashMap::new(),
        )
        .await
        {
            Ok((0, out)) => {
                match out
                    .trim()
                    .lines()
                    .next_back()
                    .and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                    .filter(|v| v.get("infer_files").is_some())
                {
                    Some(result) => TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: true,
                        result,
                        error: None,
                    },
                    None => gate_fail_result(&req, "infer scan returned no files".into()),
                }
            }
            Ok((code, out)) => gate_fail_result(
                &req,
                format!(
                    "infer scan exited {code}: {}",
                    redact(out.trim(), &redact_map)
                ),
            ),
            Err(err) => gate_fail_result(&req, redact(&err, &redact_map)),
        };
    }

    let cd_target = if repo_dir.is_empty() { "." } else { &repo_dir };
    let context = match git_step_on(
        backend,
        &cancel,
        &req.run_id,
        "vesper-pr-gate-context",
        gate_context_script(cd_target),
        HashMap::new(),
    )
    .await
    {
        Ok((0, out)) => parse_gate_context(&out),
        Ok(_) | Err(_) => GateContext::default(),
    };
    let checks = if payload.checks.is_empty() {
        // The base branch's gates, never the branch's own copy: a branch
        // could otherwise weaken the gates it is checked against.
        context
            .base_config
            .as_deref()
            .and_then(|raw| vesper_runner::prgates::config::parse_yaml(raw.as_bytes()).ok())
            .map(|cfg| {
                crate::workers::gate_checks_from_config(&cfg, &payload.disabled_gates, None)
                    .into_iter()
                    .filter_map(|c| serde_json::from_value(c).ok())
                    .collect()
            })
            .unwrap_or_default()
    } else {
        payload.checks
    };

    let mut receipts = Vec::new();
    let mut failed_names = Vec::new();
    let mut probed = HashMap::new();

    if payload.clean_worktree {
        let started = Instant::now();
        let script = format!(
            "cd -- {} && git status --porcelain --ignore-submodules=dirty",
            shell_quote(cd_target)
        );
        let spec = ExecSpec {
            name: "vesper-pr-gate-clean".to_string(),
            argv: vec!["sh".to_string(), "-c".to_string(), script],
            env: gate_env.clone(),
            dir: String::new(),
            files: HashMap::new(),
            networks: Vec::new(),
        };
        match exec_capture(
            backend,
            &cancel,
            &req.run_id,
            spec,
            Some(GIT_STEP_TIMEOUT_SECS),
        )
        .await
        {
            Ok(out) => {
                let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                let code = out.code;
                // Only stdout is porcelain: git warns on stderr (an unreadable
                // `lost+found/` at the VM disk's root, say) on a clean tree.
                let dirty: Vec<String> = if code == 0 {
                    filter_dirty_worktree_lines(&out.stdout)
                        .into_iter()
                        .map(ToOwned::to_owned)
                        .collect()
                } else {
                    Vec::new()
                };
                let passed = code == 0 && dirty.is_empty();
                if !passed {
                    failed_names.push("clean_worktree".to_string());
                }
                let output = if code == 0 {
                    dirty.join("\n")
                } else {
                    redact(out.combined().trim(), &redact_map)
                };
                receipts.push(serde_json::json!({
                    "name": "clean_worktree",
                    "passed": passed,
                    "exit_code": code,
                    "duration_ms": duration_ms,
                    "output": output,
                }));
            }
            Err(err) => {
                if cancel.is_cancelled() {
                    return gate_fail_result(&req, "cancelled".to_string());
                }
                return gate_fail_result(&req, redact(&err.to_string(), &redact_map));
            }
        }
    }

    for check in checks {
        if cancel.is_cancelled() {
            return gate_fail_result(&req, "cancelled".to_string());
        }
        if let Some(reason) = context.not_applicable(&check) {
            receipts.push(not_applicable_gate_receipt(&check, &reason));
            continue;
        }
        let deferral = gate_check_deferral(&check, &mut probed, |script| {
            let spec = ExecSpec {
                name: format!("vesper-pr-gate-probe-{}", req.job_id),
                argv: guest_shell_argv(script),
                env: gate_env.clone(),
                dir: repo_dir.clone(),
                files: HashMap::new(),
                networks: Vec::new(),
            };
            let (cancel, run_id) = (&cancel, &req.run_id);
            async move {
                match exec_capture(backend, cancel, run_id, spec, Some(15)).await {
                    Ok(out) => (Some(out.code), out.combined()),
                    Err(_) => (None, String::new()),
                }
            }
        })
        .await;
        if let Some(reason) = deferral {
            receipts.push(deferred_gate_receipt(&check, &reason));
            continue;
        }
        let started = Instant::now();
        let timeout_secs = check
            .timeout_secs
            .or(payload.timeout_secs)
            .filter(|&s| s > 0);
        let spec = ExecSpec {
            name: format!("vesper-pr-gate-{}", req.job_id),
            argv: guest_shell_argv(&check.command),
            env: gate_env.clone(),
            dir: repo_dir.clone(),
            files: HashMap::new(),
            networks: Vec::new(),
        };
        match exec_capture(backend, &cancel, &req.run_id, spec, timeout_secs)
            .await
            .map(|out| (out.code, out.combined()))
        {
            Ok((code, out)) => {
                let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                let passed = code == 0;
                if !passed {
                    failed_names.push(check.name.clone());
                }
                let mut combined = redact(&out, &redact_map);
                if combined.len() > MAX_GATE_CHECK_OUTPUT_BYTES {
                    combined.truncate(combined.floor_char_boundary(MAX_GATE_CHECK_OUTPUT_BYTES));
                }
                receipts.push(serde_json::json!({
                    "name": check.name,
                    "command": check.command,
                    "passed": passed,
                    "exit_code": code,
                    "duration_ms": duration_ms,
                    "output": if code == 124 && combined.trim().is_empty() {
                        "check timed out".to_string()
                    } else {
                        combined.trim().to_string()
                    },
                }));
            }
            Err(_) if cancel.is_cancelled() => {
                return gate_fail_result(&req, "cancelled".to_string());
            }
            Err(err) => {
                let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                failed_names.push(check.name.clone());
                receipts.push(serde_json::json!({
                    "name": check.name,
                    "command": check.command,
                    "passed": false,
                    "exit_code": serde_json::Value::Null,
                    "duration_ms": duration_ms,
                    "output": redact(&err.to_string(), &redact_map),
                }));
            }
        }
    }

    let all_passed = failed_names.is_empty();
    let error = (!all_passed).then(|| format!("PR gates failed: {}", failed_names.join(", ")));
    TurnJobResult {
        job_id: req.job_id,
        run_id: req.run_id,
        kind: TurnJobKind::PrGate,
        ok: all_passed,
        result: serde_json::json!({
            "passed": all_passed,
            "checks": receipts,
        }),
        error,
    }
}

/// Executes a zero-DB `PushStage` job: reads the branch's commit and staged
/// review in the guest, bundles the commits there with no credential, and
/// pushes the bundle from this host to the request's staging ref on the
/// repository the control plane named (never the guest's `origin`, which
/// the agent can rewrite).
pub(super) async fn execute_push_stage_job_on(
    backend: &dyn Backend,
    req: TurnJobRequest,
    cancel: CancellationToken,
) -> TurnJobResult {
    let mut payload: PushStageJobPayload = match serde_json::from_value(req.payload.clone()) {
        Ok(p) => p,
        Err(err) => {
            return push_fail_result(&req, format!("invalid push_stage job payload: {err}"));
        }
    };
    let refuse = |payload: &mut PushStageJobPayload, err: String| {
        zeroize_bundle(&mut payload.credentials);
        push_fail_result(&req, err)
    };

    let branch = payload.branch.trim().to_string();
    if let Err(err) = validate_git_ref("branch", &branch) {
        return refuse(&mut payload, err);
    }
    let remote = payload
        .remote
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("origin")
        .to_string();
    if remote != "origin" {
        return refuse(
            &mut payload,
            format!("refusing to push to remote {remote:?}: only origin may be pushed to"),
        );
    }
    // The control plane always stages on a hidden ref, which runs no CI and
    // which the host push script may replace.
    let Some(staging_ref) = payload
        .staging_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return refuse(
            &mut payload,
            "refusing to push: a microVM push needs a staging ref".to_string(),
        );
    };
    if let Err(err) = validate_git_ref("staging_ref", &staging_ref) {
        return refuse(&mut payload, err);
    }
    let Some(repo_url) = payload
        .repo_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return refuse(
            &mut payload,
            "refusing to push: the push request names no repository (update the Vesper server)"
                .to_string(),
        );
    };
    let target_dir = payload.target_dir.take();
    let repo_dir = match target_dir
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty() && *d != ".")
    {
        Some(dir) => match checkout_dir(dir) {
            Some(d) => d,
            None => {
                return refuse(
                    &mut payload,
                    format!("unsafe target_dir outside workspace: {dir:?}"),
                );
            }
        },
        None => String::new(),
    };

    let (mut git_env, sensitive) =
        build_push_stage_git_env(std::mem::take(&mut payload.env), &payload.credentials);
    let redact_map = redact_env(&sensitive);
    zeroize_bundle(&mut payload.credentials);
    let (url, mut token) = host_push_target(&repo_url, &git_env);
    let run_id = req.run_id.clone();
    let guest_bundle = bundle_path(
        &uuid::Uuid::parse_str(req.job_id.trim())
            .map_or_else(|_| "push".to_string(), |id| id.to_string()),
    );

    let staged = stage_push(
        backend,
        &cancel,
        &run_id,
        &repo_dir,
        &branch,
        &staging_ref,
        &url,
        &token,
        &guest_bundle,
        git_env.clone(),
    )
    .await;
    remove_guest_bundle(backend, &run_id, &guest_bundle).await;
    for value in git_env.values_mut() {
        zeroize_string(value);
    }
    zeroize_string(&mut token);

    let (head_sha, review) = match staged {
        Ok(v) => v,
        Err(_) if cancel.is_cancelled() => {
            return push_fail_result(&req, "cancelled".to_string());
        }
        Err(err) => return push_fail_result(&req, redact(&err, &redact_map)),
    };
    let encoded_review = review.to_string();
    if redact(&encoded_review, &redact_map) != encoded_review {
        return push_fail_result(
            &req,
            "The review contains a credential. Remove it before requesting a push.".to_string(),
        );
    }
    TurnJobResult {
        job_id: req.job_id,
        run_id: req.run_id,
        kind: TurnJobKind::PushStage,
        ok: true,
        result: serde_json::json!({
            "branch": branch,
            "head_sha": head_sha,
            "review": review,
        }),
        error: None,
    }
}

/// The steps of [`execute_push_stage_job_on`] that touch git, returning the
/// staged commit and its review.
#[allow(clippy::too_many_arguments)]
async fn stage_push(
    backend: &dyn Backend,
    cancel: &CancellationToken,
    run_id: &str,
    repo_dir: &str,
    branch: &str,
    staging_ref: &str,
    url: &str,
    token: &str,
    guest_bundle: &str,
    git_env: HashMap<String, String>,
) -> Result<(String, serde_json::Value), String> {
    // The review reads origin, so the guest gets the turn's environment: the
    // backend routes its fetches through the read-only proxy and keeps the
    // credentials out of the VM. Its stdout carries the full unified diff, so
    // it uses a 4 MiB stdout cap instead of `exec_capture`'s 64 KiB default.
    let review_out = exec_capture_with_limits(
        backend,
        cancel,
        run_id,
        ExecSpec {
            name: "vesper-push-stage".to_string(),
            argv: vec![
                "sh".to_string(),
                "-c".to_string(),
                push_stage_review_script(repo_dir, branch),
            ],
            env: git_env,
            dir: String::new(),
            files: HashMap::new(),
            networks: Vec::new(),
        },
        Some(GIT_STEP_TIMEOUT_SECS),
        PUSH_STAGE_REVIEW_STDOUT_BYTES,
        DEFAULT_EXEC_CAPTURE_BYTES,
    )
    .await
    .map_err(|e| e.to_string())?;
    if review_out.stdout_truncated {
        return Err("Review exceeds 3 MiB. Split the change and request another push.".to_string());
    }
    if review_out.code != 0 {
        let detail = if !review_out.stderr.trim().is_empty() {
            review_out.stderr.trim()
        } else {
            review_out.stdout.trim()
        };
        return Err(format!(
            "Couldn't stage {branch} (exit {}): {detail}",
            review_out.code
        ));
    }
    let (head_sha, review) = parse_push_stage_output(&review_out.stdout)?;

    let (code, text) = git_step_on(
        backend,
        cancel,
        run_id,
        "vesper-push-bundle",
        bundle_script(dir_or_dot(repo_dir), &head_sha, guest_bundle),
        HashMap::new(),
    )
    .await?;
    if code != 0 {
        return Err(format!(
            "Couldn't stage {branch}: bundling exited {code}: {}",
            text.trim()
        ));
    }
    if !text.contains(BUNDLE_MARKER) {
        return Err(format!(
            "{branch} has no commits GitHub doesn't already have. Commit the work, then ask again."
        ));
    }
    push_guest_bundle_from_host(backend, cancel, run_id, guest_bundle, token, |b, bare| {
        push_bundle_script(b, bare, url, staging_ref, false, true)
    })
    .await
    .map_err(|err| match err {
        HostPushError::TooLarge => format!(
            "Couldn't stage {branch}: its commits are over {} MiB",
            MAX_HOST_BUNDLE_BYTES >> 20
        ),
        HostPushError::Failed(msg) => format!("Couldn't stage {branch}: {msg}"),
    })?;
    Ok((head_sha, review))
}

impl MicroVmNodeTurnExecutor {
    /// Whether this executor runs on a zero-DB node (no embedded control service).
    pub(super) fn zero_db(&self) -> bool {
        self.control.is_none()
    }

    async fn git_step(
        &self,
        cancel: &CancellationToken,
        run_id: &str,
        name: &str,
        script: String,
        env: HashMap<String, String>,
    ) -> Result<(i32, String), String> {
        git_step_on(self.mv.as_ref(), cancel, run_id, name, script, env).await
    }

    /// Records each checkout's base before a zero-DB main turn runs.
    pub(super) async fn record_checkout_bases(
        &self,
        cancel: &CancellationToken,
        spec: &PreparedTurnSpec,
    ) {
        for checkout in &spec.repo_checkouts {
            let Some(dir) = checkout_dir(&checkout.target_dir) else {
                continue;
            };
            let script = record_base_script(&dir);
            match self
                .git_step(
                    cancel,
                    &spec.run_id,
                    "vesper-record-base",
                    script,
                    HashMap::new(),
                )
                .await
            {
                Ok((0, _)) => {}
                Ok((code, _)) => {
                    tracing::warn!(repo = %checkout.clone_url, code, "record checkout base");
                }
                Err(err) => {
                    tracing::warn!(repo = %checkout.clone_url, %err, "record checkout base")
                }
            }
        }
    }

    /// The changes and pushed work branches of a zero-DB main turn's
    /// checkouts. `read_changes` is false for a failed turn (its changes are
    /// not reported, as on the process executor). Never fails the turn.
    pub(super) async fn collect_turn_code(
        &self,
        cancel: &CancellationToken,
        spec: &PreparedTurnSpec,
        read_changes: bool,
        sensitive: &[String],
    ) -> TurnCode {
        let env = redact_env(sensitive);
        let mut all = Vec::new();
        let mut branches: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for checkout in &spec.repo_checkouts {
            let Some(dir) = checkout_dir(&checkout.target_dir) else {
                continue;
            };
            let out = match self
                .git_step(
                    cancel,
                    &spec.run_id,
                    "vesper-turn-code",
                    checkout_state_script(&dir),
                    HashMap::new(),
                )
                .await
            {
                Ok((0, out)) => out,
                Ok((code, _)) => {
                    tracing::warn!(repo = %checkout.clone_url, code, "turn code: checkout state");
                    continue;
                }
                Err(err) => {
                    tracing::warn!(repo = %checkout.clone_url, %err, "turn code: checkout state");
                    continue;
                }
            };
            let state = parse_checkout_state(&out);
            if read_changes && let Some(base) = &state.base {
                match workspace_code_changes(
                    cancel,
                    self.mv.as_ref(),
                    &spec.run_id,
                    &dir,
                    base,
                    &env,
                )
                .await
                {
                    Ok(mut changes) => {
                        for c in &mut changes {
                            c.repository = checkout.clone_url.clone();
                        }
                        all.extend(changes);
                    }
                    Err(err) => {
                        tracing::warn!(repo = %checkout.clone_url, %err, "turn code: code changes");
                    }
                }
            }
            if !state.pushed.is_empty() {
                branches
                    .entry(checkout.clone_url.clone())
                    .or_default()
                    .extend(state.pushed);
            }
        }
        TurnCode {
            changes: apply_code_change_budget(all),
            branches,
        }
    }

    /// Saves a zero-DB main turn's checkpoint (see [`push_zero_db_checkpoint_on`]).
    pub(super) async fn push_zero_db_checkpoint(
        &self,
        cancel: &CancellationToken,
        spec: &PreparedTurnSpec,
        git_env: HashMap<String, String>,
        sensitive: &[String],
    ) -> ZeroDbCheckpoint {
        push_zero_db_checkpoint_on(self.mv.as_ref(), cancel, spec, git_env, sensitive).await
    }

    /// Executes a zero-DB `PrGate` job (see [`execute_pr_gate_job_on`]).
    pub(super) async fn execute_pr_gate_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
    ) -> TurnJobResult {
        execute_pr_gate_job_on(self.mv.as_ref(), req, cancel).await
    }

    /// Executes a zero-DB `PushStage` job (see [`execute_push_stage_job_on`]).
    pub(super) async fn execute_push_stage_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
    ) -> TurnJobResult {
        execute_push_stage_job_on(self.mv.as_ref(), req, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_node_proto::RepoCheckoutSpec;

    #[test]
    fn checkout_dir_stays_inside_the_workspace() {
        assert_eq!(checkout_dir("").as_deref(), Some(""));
        assert_eq!(checkout_dir(".").as_deref(), Some(""));
        assert_eq!(checkout_dir("./app/").as_deref(), Some("app"));
        assert_eq!(checkout_dir("a//b/./c").as_deref(), Some("a/b/c"));
        assert_eq!(checkout_dir("/etc"), None);
        assert_eq!(checkout_dir("a/../../b"), None);
        assert_eq!(checkout_dir(".."), None);
    }

    #[test]
    fn checkpoint_branch_prefers_the_spec_then_the_primary_checkout() {
        let mut spec = PreparedTurnSpec {
            repo_checkouts: vec![RepoCheckoutSpec {
                checkpoint_branch: Some(" repo-cp ".into()),
                ..RepoCheckoutSpec::default()
            }],
            ..PreparedTurnSpec::default()
        };
        assert_eq!(
            effective_checkpoint_branch(&spec).as_deref(),
            Some("repo-cp")
        );
        spec.checkpoint_branch = Some("chat-cp".into());
        assert_eq!(
            effective_checkpoint_branch(&spec).as_deref(),
            Some("chat-cp")
        );
        spec.checkpoint_branch = Some("  ".into());
        spec.repo_checkouts.clear();
        assert_eq!(effective_checkpoint_branch(&spec), None);
    }

    #[test]
    fn checkpoint_push_ref_matches_the_hydrate_ref_and_refuses_bad_names() {
        assert_eq!(
            checkpoint_push_ref("chat/abc/123").as_deref(),
            Some("refs/vesper/checkpoints/chat/abc/123")
        );
        assert_eq!(
            checkpoint_push_ref("refs/vesper/checkpoints/x").as_deref(),
            Some("refs/vesper/checkpoints/x")
        );
        for bad in ["", "-x", "a..b", "a b", "a;rm", "x.lock", "a//b", "$(id)"] {
            assert_eq!(checkpoint_push_ref(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn checkout_state_parses_base_and_pushed_branches() {
        let base = "a".repeat(40);
        let out = format!(
            "{base}\n{REMOTE_REFS_MARKER}\nrefs/remotes/origin/main\nrefs/remotes/origin/feat/x\n\
             {RECORDED_BRANCHES_MARKER}\nfeat/x\nfeat/unpushed\nfeat/x\n"
        );
        assert_eq!(
            parse_checkout_state(&out),
            CheckoutState {
                base: Some(base),
                pushed: vec!["feat/x".to_string()],
            }
        );
        // Not a checkout (the script exits before printing anything).
        assert_eq!(parse_checkout_state(""), CheckoutState::default());
        // A base that isn't a commit id is ignored.
        let out = format!("not-a-sha\n{REMOTE_REFS_MARKER}\n{RECORDED_BRANCHES_MARKER}\n");
        assert_eq!(parse_checkout_state(&out).base, None);
    }

    fn sh_in(dir: &std::path::Path, script: &str) -> String {
        let out = std::process::Command::new("sh")
            .args(["-c", script])
            .current_dir(dir)
            .envs(author_env())
            .output()
            .expect("run sh");
        assert!(
            out.status.success(),
            "{script} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn author_env() -> HashMap<String, String> {
        [
            ("GIT_AUTHOR_NAME", "Tester"),
            ("GIT_AUTHOR_EMAIL", "test@example.com"),
            ("GIT_COMMITTER_NAME", "Tester"),
            ("GIT_COMMITTER_EMAIL", "test@example.com"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    /// A bare `origin` beside a fake-backend run workspace holding a clone of
    /// it at `app/`. Like a microVM checkout, whose `origin` is the read-only
    /// microVM git proxy, the clone can fetch from `origin` but
    /// never push to it: its push URL leads nowhere. Returns the backend, the
    /// run id, the workspace's `app` directory and `origin`'s path.
    fn guest_checkout(
        root: &std::path::Path,
    ) -> (
        vesper_runner::engine::backend::Fake,
        String,
        std::path::PathBuf,
        String,
    ) {
        let origin = root.join("origin.git");
        sh_in(
            root,
            "git init -q --bare origin.git && git -C origin.git symbolic-ref HEAD refs/heads/main && \
             git init -q -b main seed0 && cd seed0 && echo one > a.txt && git add a.txt && \
             git commit -qm one && git push -q ../origin.git main",
        );
        guest_checkout_from(root, &origin.to_string_lossy())
    }

    /// [`guest_checkout`] of an existing `origin`, in a new run workspace.
    fn guest_checkout_from(
        root: &std::path::Path,
        origin: &str,
    ) -> (
        vesper_runner::engine::backend::Fake,
        String,
        std::path::PathBuf,
        String,
    ) {
        let fake = vesper_runner::engine::backend::Fake::new(root.join("runs"));
        let run_id = uuid::Uuid::new_v4().to_string();
        let ws = std::path::PathBuf::from(fake.workspace_dir(&run_id));
        std::fs::create_dir_all(&ws).expect("workspace");
        sh_in(
            &ws,
            &format!(
                "git clone -q {origin} app && cd app && git config remote.origin.pushurl {blocked}",
                origin = shell_quote(origin),
                blocked = shell_quote(&root.join("read-only-proxy").to_string_lossy()),
            ),
        );
        let app = ws.join("app");
        // The guest can't push, as behind the proxy.
        sh_in(
            &app,
            "if git push -q origin HEAD:refs/heads/probe 2>/dev/null; then exit 1; fi",
        );
        (fake, run_id, app, origin.to_string())
    }

    /// Records the base once and reports it with the pushed work branches.
    #[test]
    fn scripts_record_base_and_report_state() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        sh_in(
            root,
            "git init -q --bare origin.git && git -C origin.git symbolic-ref HEAD refs/heads/main",
        );
        sh_in(
            root,
            "git init -q -b main app && cd app && echo one > a.txt && git add a.txt && \
             git commit -qm one && git remote add origin ../origin.git && git push -q origin main",
        );
        let first = sh_in(root, "git -C app rev-parse HEAD").trim().to_string();

        sh_in(root, &record_base_script("app"));
        sh_in(root, "cd app && echo two >> a.txt && git commit -qam two");
        // An existing base is kept.
        sh_in(root, &record_base_script("app"));
        sh_in(
            root,
            "cd app && git checkout -qb feat/x && git push -q origin feat/x",
        );
        sh_in(
            root,
            &format!(
                "cd app && git config --add {CHAT_BRANCH_CONFIG} feat/x && git config --add {CHAT_BRANCH_CONFIG} feat/never-pushed"
            ),
        );

        let state = parse_checkout_state(&sh_in(root, &checkout_state_script("app")));
        assert_eq!(state.base.as_deref(), Some(first.as_str()));
        assert_eq!(state.pushed, vec!["feat/x".to_string()]);
    }

    fn checkpoint_spec(run_id: &str, origin: &str, target_dir: &str) -> PreparedTurnSpec {
        PreparedTurnSpec {
            run_id: run_id.to_string(),
            checkpoint_branch: Some("chat/abc".into()),
            repo_checkouts: vec![RepoCheckoutSpec {
                clone_url: origin.to_string(),
                target_dir: target_dir.to_string(),
                ..RepoCheckoutSpec::default()
            }],
            ..PreparedTurnSpec::default()
        }
    }

    /// A zero-DB turn's committed and uncommitted work reaches the hidden
    /// checkpoint ref the next turn hydrates from, though the guest's
    /// `origin` refuses pushes: the bundle is pushed from the host.
    #[tokio::test]
    async fn zero_db_checkpoint_pushes_the_work_from_the_host() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (fake, run_id, app, origin) = guest_checkout(tmp.path());
        sh_in(
            &app,
            "git checkout -qb fix/x && echo two >> a.txt && git commit -qam two && echo wip > b.txt",
        );
        let committed = sh_in(&app, "git rev-parse HEAD").trim().to_string();
        let cancel = CancellationToken::new();

        let cp = push_zero_db_checkpoint_on(
            &fake,
            &cancel,
            &checkpoint_spec(&run_id, &origin, "app"),
            author_env(),
            &[],
        )
        .await;
        assert_eq!(cp.error, None);
        assert_eq!(cp.branch.as_deref(), Some("chat/abc"));
        let saved = sh_in(
            tmp.path(),
            "git -C origin.git rev-parse refs/vesper/checkpoints/chat/abc",
        );
        assert_eq!(Some(saved.trim()), cp.commit_sha.as_deref());
        // The checkpoint holds the uncommitted file on top of the commit.
        let parent = sh_in(
            tmp.path(),
            "git -C origin.git rev-parse refs/vesper/checkpoints/chat/abc^",
        );
        assert_eq!(parent.trim(), committed);
        sh_in(
            tmp.path(),
            "git -C origin.git cat-file -e refs/vesper/checkpoints/chat/abc:b.txt",
        );
        // The checkout is untouched and the guest bundle is gone.
        assert_eq!(sh_in(&app, "git status --porcelain").trim(), "?? b.txt");
        assert!(
            !app.parent()
                .unwrap()
                .join(PUSH_ROOT)
                .join(format!("checkpoint-{run_id}.bundle"))
                .exists()
        );

        // A missing checkout is skipped quietly.
        let cp = push_zero_db_checkpoint_on(
            &fake,
            &cancel,
            &checkpoint_spec(&run_id, &origin, "missing"),
            author_env(),
            &[],
        )
        .await;
        assert_eq!((cp.commit_sha, cp.error), (None, None));
    }

    /// A checkpoint that can't be pushed says why instead of passing quietly.
    #[tokio::test]
    async fn zero_db_checkpoint_reports_a_failed_push() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (fake, run_id, app, _) = guest_checkout(tmp.path());
        sh_in(&app, "echo wip > b.txt");
        let gone = tmp.path().join("gone.git").to_string_lossy().into_owned();
        let cp = push_zero_db_checkpoint_on(
            &fake,
            &CancellationToken::new(),
            &checkpoint_spec(&run_id, &gone, "app"),
            author_env(),
            &[],
        )
        .await;
        assert_eq!(cp.commit_sha, None);
        let err = cp.error.expect("a failed push is reported");
        assert!(err.starts_with("checkpoint not saved:"), "{err}");
    }

    #[test]
    fn filter_dirty_worktree_lines_ignores_runtime_and_login_files() {
        let raw = "?? .vesper-run/tmp\n?? .lazyagents/state\n M .claude.json\n M src/main.rs\n";
        assert_eq!(filter_dirty_worktree_lines(raw), vec![" M src/main.rs"]);
        assert!(filter_dirty_worktree_lines("?? .vesper-run/a\n").is_empty());
    }

    #[test]
    fn validate_git_ref_accepts_normal_refs_and_rejects_bad_ones() {
        assert!(validate_git_ref("branch", "feat/microvm-remote").is_ok());
        assert!(validate_git_ref("staging_ref", "refs/vesper/staging/abc").is_ok());
        for bad in ["", "-x", "a..b", "a//b", "a.lock", "a b", "a\nb"] {
            assert!(validate_git_ref("branch", bad).is_err(), "{bad:?}");
        }
    }

    fn push_stage_request(run_id: &str, payload: serde_json::Value) -> TurnJobRequest {
        TurnJobRequest {
            job_id: uuid::Uuid::new_v4().to_string(),
            run_id: run_id.to_string(),
            turn_id: None,
            kind: TurnJobKind::PushStage,
            isolation: String::new(),
            payload,
        }
    }

    /// `request_push` from a zero-DB microVM stages the branch on the
    /// request's hidden ref and returns its review, though the guest's
    /// `origin` refuses pushes: the commits are bundled in the guest and
    /// pushed from the host to the repository the control plane named.
    #[tokio::test]
    async fn zero_db_push_stage_pushes_from_the_host_and_collects_the_review() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (fake, run_id, app, origin) = guest_checkout(tmp.path());
        sh_in(
            &app,
            "git checkout -qb feat/stage && echo two >> a.txt && git commit -qam two",
        );
        let head = sh_in(&app, "git rev-parse feat/stage").trim().to_string();
        let staging_ref = "refs/vesper/checkpoints/push/job-1";
        let payload = serde_json::json!({
            "repo_url": origin,
            "branch": "feat/stage",
            "remote": "origin",
            "target_dir": "app",
            "staging_ref": staging_ref,
            "env": author_env(),
        });

        let res = execute_push_stage_job_on(
            &fake,
            push_stage_request(&run_id, payload.clone()),
            CancellationToken::new(),
        )
        .await;
        assert!(res.ok, "{:?}", res.error);
        assert_eq!(res.result["head_sha"], head);
        let review = &res.result["review"];
        assert_eq!(review["base_branch"], "main");
        assert_eq!(review["files"].as_array().map(Vec::len), Some(1));
        assert!(
            review["commits"]
                .as_str()
                .is_some_and(|c| c.contains(&head))
        );
        let staged = sh_in(
            tmp.path(),
            &format!("git -C origin.git rev-parse {staging_ref}"),
        );
        assert_eq!(staged.trim(), head);
        let push_root = app.parent().unwrap().join(PUSH_ROOT);
        let left: Vec<_> = std::fs::read_dir(&push_root)
            .map(|d| d.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "guest bundles left behind: {left:?}");

        // A request without a repository or a staging ref is refused rather
        // than pushed wherever the guest's `origin` points.
        for missing in ["repo_url", "staging_ref"] {
            let mut p = payload.clone();
            p.as_object_mut().unwrap().remove(missing);
            let res = execute_push_stage_job_on(
                &fake,
                push_stage_request(&run_id, p),
                CancellationToken::new(),
            )
            .await;
            assert!(!res.ok, "{missing}");
            assert!(
                res.error
                    .unwrap_or_default()
                    .starts_with("refusing to push")
            );
        }

        // Nothing new to push says so.
        sh_in(&app, "git checkout -q main");
        let mut p = payload;
        p["branch"] = "main".into();
        let res = execute_push_stage_job_on(
            &fake,
            push_stage_request(&run_id, p),
            CancellationToken::new(),
        )
        .await;
        assert!(!res.ok);
        assert!(
            res.error
                .unwrap_or_default()
                .contains("no commits GitHub doesn't already have")
        );
    }

    /// Regression test: staging a branch whose unified diff exceeds the 64 KiB
    /// default `exec_capture` cap (but stays within the 3 MiB review ceiling)
    /// must not truncate stdout mid-patch with `staged review missing diff patch`.
    #[tokio::test]
    async fn zero_db_push_stage_handles_diffs_over_64_kib() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (fake, run_id, app, origin) = guest_checkout(tmp.path());
        sh_in(&app, "git checkout -qb feat/large-diff");
        // Write ~240 KiB of text across two files so the unified diff easily
        // exceeds 64 KiB while staying well under the 3 MiB review limit.
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n";
        let big_body = line.repeat(2_000);
        std::fs::write(app.join("large_a.txt"), &big_body).expect("write large_a");
        std::fs::write(app.join("large_b.txt"), &big_body).expect("write large_b");
        sh_in(
            &app,
            "git add large_a.txt large_b.txt && git commit -qm 'add large files'",
        );
        let head = sh_in(&app, "git rev-parse feat/large-diff")
            .trim()
            .to_string();
        let staging_ref = "refs/vesper/checkpoints/push/job-large";
        let payload = serde_json::json!({
            "repo_url": origin,
            "branch": "feat/large-diff",
            "remote": "origin",
            "target_dir": "app",
            "staging_ref": staging_ref,
            "env": author_env(),
        });

        let res = execute_push_stage_job_on(
            &fake,
            push_stage_request(&run_id, payload),
            CancellationToken::new(),
        )
        .await;
        assert!(
            res.ok,
            "expected large diff to stage cleanly, got: {:?}",
            res.error
        );
        assert_eq!(res.result["head_sha"], head);
        let review = &res.result["review"];
        assert_eq!(review["base_branch"], "main");
        let files = review["files"].as_array().expect("files array");
        assert_eq!(files.len(), 2);
        assert!(
            review["commits"]
                .as_str()
                .is_some_and(|c| c.contains(&head))
        );
        let staged = sh_in(
            tmp.path(),
            &format!("git -C origin.git rev-parse {staging_ref}"),
        );
        assert_eq!(staged.trim(), head);
    }

    /// A diff whose stdout exceeds [`PUSH_STAGE_REVIEW_STDOUT_BYTES`] (4 MiB)
    /// reports the review-size ceiling cleanly instead of failing with SIGPIPE
    /// or `staged review missing diff patch`.
    #[tokio::test]
    async fn zero_db_push_stage_rejects_diffs_over_stdout_cap_cleanly() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (fake, run_id, app, origin) = guest_checkout(tmp.path());
        sh_in(&app, "git checkout -qb feat/huge-diff");
        // Write ~4.5 MiB so stdout crosses PUSH_STAGE_REVIEW_STDOUT_BYTES.
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n";
        let huge_body = line.repeat(74_000);
        std::fs::write(app.join("huge.txt"), &huge_body).expect("write huge.txt");
        sh_in(&app, "git add huge.txt && git commit -qm 'add huge file'");
        let payload = serde_json::json!({
            "repo_url": origin,
            "branch": "feat/huge-diff",
            "remote": "origin",
            "target_dir": "app",
            "staging_ref": "refs/vesper/checkpoints/push/job-huge",
            "env": author_env(),
        });

        let res = execute_push_stage_job_on(
            &fake,
            push_stage_request(&run_id, payload),
            CancellationToken::new(),
        )
        .await;
        assert!(!res.ok);
        assert_eq!(
            res.error.as_deref(),
            Some("Review exceeds 3 MiB. Split the change and request another push.")
        );
    }

    fn gate_request(run_id: &str, payload: serde_json::Value) -> TurnJobRequest {
        TurnJobRequest {
            job_id: uuid::Uuid::new_v4().to_string(),
            run_id: run_id.to_string(),
            turn_id: None,
            kind: TurnJobKind::PrGate,
            isolation: String::new(),
            payload,
        }
    }

    fn receipt<'a>(res: &'a TurnJobResult, name: &str) -> &'a serde_json::Value {
        res.result["checks"]
            .as_array()
            .and_then(|c| c.iter().find(|r| r["name"] == name))
            .unwrap_or_else(|| panic!("no {name} receipt in {}", res.result))
    }

    /// git's warnings on stderr aren't dirty files: the microVM disk's root
    /// `lost+found/` can't be read, and `git status` says so on every run.
    #[tokio::test]
    async fn clean_worktree_ignores_git_warnings_on_stderr() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let (fake, run_id, app, _) = guest_checkout(tmp.path());
        let lost = app.join("lost+found");
        std::fs::create_dir(&lost).unwrap();
        std::fs::set_permissions(&lost, std::fs::Permissions::from_mode(0o000)).unwrap();
        let warned = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&app)
            .output()
            .unwrap();
        let payload =
            serde_json::json!({ "op": "run", "directory": "app", "clean_worktree": true });
        let res = execute_pr_gate_job_on(
            &fake,
            gate_request(&run_id, payload),
            CancellationToken::new(),
        )
        .await;
        std::fs::set_permissions(&lost, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            String::from_utf8_lossy(&warned.stderr).contains("lost+found"),
            "the repro needs git to warn on stderr"
        );
        assert_eq!(
            receipt(&res, "clean_worktree")["passed"],
            true,
            "{}",
            res.result
        );
        assert!(res.ok);

        // A real change still fails it.
        sh_in(&app, "echo dirty >> a.txt");
        let payload =
            serde_json::json!({ "op": "run", "directory": "app", "clean_worktree": true });
        let res = execute_pr_gate_job_on(
            &fake,
            gate_request(&run_id, payload),
            CancellationToken::new(),
        )
        .await;
        let clean = receipt(&res, "clean_worktree");
        assert_eq!(clean["passed"], false);
        assert_eq!(clean["output"], " M a.txt");
    }

    /// Gate commands keep the PATH the turn had. A login shell re-reads
    /// `/etc/profile`, which on the guest image resets a non-root PATH and
    /// drops the run's Nix profile (`cargo: command not found`); here a
    /// profile that does the same stands in for it.
    #[tokio::test]
    async fn gate_commands_keep_the_turn_path() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let (fake, run_id, _, _) = guest_checkout(tmp.path());
        let home = tmp.path().join("home");
        let tools = tmp.path().join("nix-profile-bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(home.join(".profile"), "PATH=/usr/bin:/bin\nexport PATH\n").unwrap();
        std::fs::write(
            home.join(".bash_profile"),
            "PATH=/usr/bin:/bin\nexport PATH\n",
        )
        .unwrap();
        let tool = tools.join("vesper-gate-tool");
        std::fs::write(&tool, "#!/bin/sh\necho tool-ran\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:/usr/bin:/bin", tools.display());
        let payload = serde_json::json!({
            "op": "run",
            "directory": "app",
            "env": { "HOME": home, "PATH": path },
            "checks": [{ "name": "uses-tool", "command": "vesper-gate-tool" }],
        });
        let res = execute_pr_gate_job_on(
            &fake,
            gate_request(&run_id, payload),
            CancellationToken::new(),
        )
        .await;
        let check = receipt(&res, "uses-tool");
        assert_eq!(check["passed"], true, "{check}");
        assert_eq!(check["output"], "tool-ran");
    }

    /// A check whose `skip_if_only` paths cover the whole change doesn't run,
    /// whether it came from the control plane or the base branch's
    /// `.vesper/gates.yaml`. A branch's own edits to that file don't count.
    #[tokio::test]
    async fn gates_skip_checks_the_change_does_not_touch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (_, _, _, origin) = guest_checkout(tmp.path());
        // The base branch's gates, pushed from a scratch clone.
        sh_in(
            tmp.path(),
            &format!(
                "git clone -q {origin} seed && cd seed && mkdir -p .vesper && cat > .vesper/gates.yaml <<'YAML'
version: 2
paths:
  server-only:
    - \"server/**\"
checks:
  - id: mac-build
    gate: build
    run: echo mac-ran
    skip_if_only: [server-only]
  - id: server-tests
    gate: tests
    run: echo server-ran
YAML
git add -A && git commit -qm gates && git push -q origin main",
                origin = shell_quote(&origin)
            ),
        );
        let (fake, run_id, app, _) = guest_checkout_from(tmp.path(), &origin);
        sh_in(
            &app,
            "git checkout -qb feat/server && mkdir server && echo x > server/main.rs && \
             git add -A && git commit -qm server",
        );
        let res = execute_pr_gate_job_on(
            &fake,
            gate_request(
                &run_id,
                serde_json::json!({ "op": "run", "directory": "app" }),
            ),
            CancellationToken::new(),
        )
        .await;
        assert!(res.ok, "{}", res.result);
        let mac = receipt(&res, "mac-build");
        assert_eq!(mac["status"], "skipped", "{mac}");
        assert_eq!(mac["outcome"], "not_applicable");
        assert_eq!(receipt(&res, "server-tests")["output"], "server-ran");

        // The control plane's checks carry the globs and skip the same way.
        let payload = serde_json::json!({
            "op": "run",
            "directory": "app",
            "checks": [
                { "name": "mac-build", "command": "echo mac-ran", "skip_if_only": ["server/**"] },
                { "name": "everything", "command": "echo ran", "skip_if_only": ["docs/**"] },
            ],
        });
        let res = execute_pr_gate_job_on(
            &fake,
            gate_request(&run_id, payload),
            CancellationToken::new(),
        )
        .await;
        assert_eq!(receipt(&res, "mac-build")["status"], "skipped");
        assert_eq!(receipt(&res, "everything")["output"], "ran");

        // Weakening the gates on the branch changes nothing: the base's apply,
        // and the change now touches more than server code, so mac-build runs.
        sh_in(
            &app,
            "printf 'version: 2\\nchecks: []\\n' > .vesper/gates.yaml && git commit -qam weaken",
        );
        let res = execute_pr_gate_job_on(
            &fake,
            gate_request(
                &run_id,
                serde_json::json!({ "op": "run", "directory": "app" }),
            ),
            CancellationToken::new(),
        )
        .await;
        assert_eq!(
            receipt(&res, "mac-build")["output"],
            "mac-ran",
            "{}",
            res.result
        );
        assert_eq!(receipt(&res, "server-tests")["output"], "server-ran");
    }

    #[test]
    fn gate_context_parses_config_and_changed_paths() {
        let out = format!(
            "{GATE_CONFIG_MARKER}\nversion: 2\n{GATE_CHANGED_MARKER}\na.rs\nb/c.rs\na.rs\n{GATE_END_MARKER}\n"
        );
        assert_eq!(
            parse_gate_context(&out),
            GateContext {
                base_config: Some("version: 2".into()),
                changed: Some(vec!["a.rs".into(), "b/c.rs".into()]),
            }
        );
        // No base: nothing known, so every check runs.
        assert_eq!(parse_gate_context(""), GateContext::default());
        // A base without gates whose diff couldn't be read.
        let out = format!("{GATE_CONFIG_MARKER}\n{GATE_CHANGED_MARKER}\n");
        assert_eq!(parse_gate_context(&out), GateContext::default());
    }

    #[test]
    fn host_push_target_sends_the_token_only_to_github() {
        let env = HashMap::from([("GITHUB_TOKEN".to_string(), "test-token".to_string())]);
        assert_eq!(
            host_push_target("git@github.com:acme/app.git", &env),
            (
                "https://github.com/acme/app.git".to_string(),
                "test-token".to_string()
            )
        );
        assert_eq!(
            host_push_target(" https://git.example.com/acme/app.git ", &env),
            (
                "https://git.example.com/acme/app.git".to_string(),
                String::new()
            )
        );
    }

    #[test]
    fn remote_infer_scan_covers_every_candidate_glob() {
        let expected: Vec<String> = vesper_runner::prgates::infer::CANDIDATE_GLOBS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(vesper_node::infer_scan::candidate_globs(), expected);
    }

    #[test]
    fn push_stage_git_env_propagates_ssh_private_key_and_author() {
        let mut creds = vesper_node_proto::PreparedCredentialBundle::default();
        creds.env.insert("GH_TOKEN".into(), "ghp_secret123".into());
        creds.ssh_private_key = Some("-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n".into());
        creds.git_author_name = Some("Judy".into());
        creds.git_author_email = Some("judy@vesper.test".into());

        let (git_env, sensitive) = build_push_stage_git_env(BTreeMap::new(), &creds);
        assert_eq!(
            git_env.get(SSH_KEY_ENV).map(String::as_str),
            creds.ssh_private_key.as_deref()
        );
        assert_eq!(
            git_env.get("GIT_AUTHOR_NAME").map(String::as_str),
            Some("Judy")
        );
        assert_eq!(
            git_env.get("GIT_COMMITTER_EMAIL").map(String::as_str),
            Some("judy@vesper.test")
        );
        assert!(sensitive.iter().any(|s| s.contains("OPENSSH PRIVATE KEY")));
        assert!(sensitive.iter().any(|s| s == "ghp_secret123"));
    }
}
