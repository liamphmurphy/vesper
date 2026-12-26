//! A microVM runner node enrolled with a remote control plane: `vesper runner
//! connect` with `RUNNER_BACKEND=microvm`, which is how the Mac app
//! contributes this Mac's microVMs to a remote Vesper server.
//!
//! In `vesper app`, the executor hands a turn's test environment, code review,
//! checkpoint and PR gate jobs to the embedded control service, a `Runner` on
//! the app's own database. A zero-DB node has no database. Like the process
//! executor on every other remote node, it reads the turn's code changes and
//! pushes its checkpoint itself (inside the run's VM here) and reports them
//! in the turn's events and settlement, which `persist_turn_completion` stores.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use tokio_util::sync::CancellationToken;
use vesper_harness::login_files::is_login_file;
use vesper_node::turn_code::TurnCode;
use vesper_node::{
    MAX_GATE_CHECK_OUTPUT_BYTES, PrGateJobPayload, PushStageJobPayload, deferred_gate_receipt,
    gate_check_deferral, parse_checks_from_gates_yaml_filtered, zeroize_bundle, zeroize_string,
};
use vesper_node_proto::{PreparedTurnSpec, TurnJobKind, TurnJobRequest, TurnJobResult};
use vesper_runner::engine::backend::{ExecSpec, shell_quote};
use vesper_runner::engine::checkpoint::{
    CHECKPOINT_LOGIN_IN_HISTORY, CHECKPOINT_PUSHED, checkpoint_commit_script,
    checkpoint_login_in_history_error, parse_checkpoint_meta,
};
use vesper_runner::engine::codechanges::apply_code_change_budget;
use vesper_runner::engine::codechanges_run::workspace_code_changes;
use vesper_runner::engine::prepare::{CHAT_BRANCH_CONFIG, SSH_KEY_ENV};
use vesper_runner::engine::runner_lifecycle::redact;

use super::MicroVmNodeTurnExecutor;

/// Git config key a checkout's starting commit is recorded under, shared with
/// `vesper_node::turn_code` and the legacy setup script.
const BASE_CONFIG: &str = "vesper.base";
/// Bounds each git step run in the VM at the end of a turn.
const GIT_STEP_TIMEOUT_SECS: u64 = 120;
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

/// Pushes the checkout's work (HEAD plus anything uncommitted, as one commit
/// built from a scratch index) to `push_ref`, refusing work that carries a
/// harness login file.
fn checkpoint_push_script(dir: &str, push_ref: &str) -> String {
    format!(
        "cd -- {} 2>/dev/null || exit 0\n{}git push --quiet --no-verify origin \"+$commit:\"{}\necho '{CHECKPOINT_PUSHED}'\n",
        shell_quote(if dir.is_empty() { "." } else { dir }),
        checkpoint_commit_script(),
        shell_quote(push_ref)
    )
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

/// Builds the guest-VM script that resolves `branch`, pushes it to `origin`
/// (optionally to `staging_ref` with `--force-with-lease` when `force` is set),
/// and optionally prints the staged review fields delimited by markers.
pub(super) fn push_stage_script(
    dir: &str,
    branch: &str,
    staging_ref: Option<&str>,
    force: bool,
) -> String {
    let cd_target = if dir.is_empty() { "." } else { dir };
    let target_ref = staging_ref.map(str::trim).filter(|s| !s.is_empty());
    let push_flags = if force {
        "--no-verify --force-with-lease"
    } else {
        "--no-verify"
    };
    let mut script = format!(
        "set -eu\n\
         cd -- {}\n\
         git remote get-url origin >/dev/null 2>&1 || {{ echo 'refusing to push: the checkout has no origin remote' >&2; exit 2; }}\n\
         head_sha=$(git rev-parse --verify {})\n\
         [ -n \"$head_sha\" ] || {{ echo 'git rev-parse returned empty SHA' >&2; exit 2; }}\n",
        shell_quote(cd_target),
        shell_quote(branch),
    );
    match target_ref {
        Some(sr) => {
            script.push_str(&format!(
                "refspec=\"${{head_sha}}:{sr}\"\n\
                 git push {push_flags} origin \"$refspec\"\n\
                 printf '%s\\n%s\\n' '{PUSH_HEAD_MARKER}' \"$head_sha\"\n"
            ));
        }
        None => {
            script.push_str(&format!(
                "if [ {} = 'HEAD' ]; then\n\
                   dest=$(git symbolic-ref --quiet --short HEAD) || {{ echo 'refusing to push a detached HEAD without a staging ref' >&2; exit 2; }}\n\
                 else\n\
                   dest={}\n\
                 fi\n\
                 case \"$dest\" in refs/*) refspec=\"${{head_sha}}:$dest\" ;; *) refspec=\"${{head_sha}}:refs/heads/$dest\" ;; esac\n\
                 git push {push_flags} origin \"$refspec\"\n\
                 printf '%s\\n%s\\n' '{PUSH_HEAD_MARKER}' \"$head_sha\"\n",
                shell_quote(branch),
                shell_quote(branch),
            ));
        }
    }
    if target_ref.is_some() {
        script.push_str(&format!(
            "base_branch=$(git ls-remote --symref origin HEAD | sed -n 's|^ref: refs/heads/\\(.*\\)\\tHEAD$|\\1|p' | head -n 1)\n\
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
             printf '\\n%s\\n' '{REVIEW_END_MARKER}'\n"
        ));
    }
    script
}

fn between_markers<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let start_line = format!("{start}\n");
    let (_, rest) = text.split_once(&start_line)?;
    let (body, _) = rest.split_once(end)?;
    Some(body)
}

/// Parses stdout from [`push_stage_script`] into `(head_sha, review)`.
pub(super) fn parse_push_stage_output(
    out: &str,
    collect_review: bool,
) -> Result<(String, serde_json::Value), String> {
    let (_, after_head) = out
        .split_once(&format!("{PUSH_HEAD_MARKER}\n"))
        .ok_or_else(|| "push stage output missing head SHA".to_string())?;
    let head_sha = after_head
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| "push stage returned empty head SHA".to_string())?
        .to_string();
    if !collect_review {
        return Ok((head_sha, serde_json::Value::Null));
    }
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
    if review.to_string().len() > 3 * 1024 * 1024 {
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
        self.run_exec_capture(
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
        .map_err(|e| e.to_string())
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

    /// Pushes a zero-DB main turn's primary checkout to its checkpoint ref,
    /// with the turn's git credentials (`git_env`). Failures land in
    /// `error`; the turn is never failed.
    pub(super) async fn push_zero_db_checkpoint(
        &self,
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
        let dir = match spec.repo_checkouts.first() {
            Some(primary) => match checkout_dir(&primary.target_dir) {
                Some(d) => d,
                None => return out,
            },
            None => String::new(),
        };
        let env = redact_env(sensitive);
        match self
            .git_step(
                cancel,
                &spec.run_id,
                "vesper-checkpoint",
                checkpoint_push_script(&dir, &push_ref),
                git_env,
            )
            .await
        {
            Ok((0, text)) => {
                if text.contains(CHECKPOINT_LOGIN_IN_HISTORY) {
                    out.error = Some(checkpoint_login_in_history_error().to_string());
                } else if text.contains(CHECKPOINT_PUSHED) {
                    let meta = parse_checkpoint_meta(&text);
                    if !meta.commit_sha.is_empty() {
                        out.commit_sha = Some(meta.commit_sha);
                    }
                }
            }
            Ok((code, text)) => {
                out.error = Some(format!(
                    "checkpoint push exited {code}: {}",
                    redact(text.trim(), &env)
                ));
            }
            Err(err) => out.error = Some(redact(&err, &env)),
        }
        out
    }

    /// Executes a zero-DB `PrGate` job inside the run's guest VM, mirroring
    /// `ProcessTurnExecutor::execute_pr_gate_job`.
    pub(super) async fn execute_pr_gate_job(
        &self,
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
            return match self
                .git_step(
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

        let checks = if payload.checks.is_empty() {
            let cd_target = if repo_dir.is_empty() { "." } else { &repo_dir };
            let read_script = format!(
                "cd -- {} 2>/dev/null || exit 0\n\
                 if [ -f .vesper/gates.yaml ]; then cat .vesper/gates.yaml\n\
                 elif [ -f .vesper/gates.yml ]; then cat .vesper/gates.yml\n\
                 fi\n",
                shell_quote(cd_target)
            );
            match self
                .git_step(
                    &cancel,
                    &req.run_id,
                    "vesper-pr-gate-config",
                    read_script,
                    HashMap::new(),
                )
                .await
            {
                Ok((0, raw)) => {
                    parse_checks_from_gates_yaml_filtered(&raw, &payload.disabled_gates)
                }
                Ok(_) | Err(_) => Vec::new(),
            }
        } else {
            payload.checks
        };

        let mut receipts = Vec::new();
        let mut failed_names = Vec::new();
        let mut probed = HashMap::new();

        if payload.clean_worktree {
            let started = Instant::now();
            let cd_target = if repo_dir.is_empty() { "." } else { &repo_dir };
            let script = format!(
                "cd -- {} && git status --porcelain --ignore-submodules=dirty",
                shell_quote(cd_target)
            );
            match self
                .git_step(
                    &cancel,
                    &req.run_id,
                    "vesper-pr-gate-clean",
                    script,
                    gate_env.clone(),
                )
                .await
            {
                Ok((code, out)) => {
                    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                    let dirty = if code == 0 {
                        filter_dirty_worktree_lines(&out)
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
                        redact(out.trim(), &redact_map)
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
                    return gate_fail_result(&req, redact(&err, &redact_map));
                }
            }
        }

        for check in checks {
            if cancel.is_cancelled() {
                return gate_fail_result(&req, "cancelled".to_string());
            }
            let deferral = gate_check_deferral(&check, &mut probed, |script| {
                let spec = ExecSpec {
                    name: format!("vesper-pr-gate-probe-{}", req.job_id),
                    argv: vec!["sh".to_string(), "-lc".to_string(), script.to_string()],
                    env: gate_env.clone(),
                    dir: repo_dir.clone(),
                    files: HashMap::new(),
                    networks: Vec::new(),
                };
                let (cancel, run_id) = (&cancel, &req.run_id);
                async move {
                    match self.run_exec_capture(cancel, run_id, spec, Some(15)).await {
                        Ok((code, out)) => (Some(code), out),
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
                argv: vec!["sh".to_string(), "-lc".to_string(), check.command.clone()],
                env: gate_env.clone(),
                dir: repo_dir.clone(),
                files: HashMap::new(),
                networks: Vec::new(),
            };
            match self
                .run_exec_capture(&cancel, &req.run_id, spec, timeout_secs)
                .await
            {
                Ok((code, out)) => {
                    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                    let passed = code == 0;
                    if !passed {
                        failed_names.push(check.name.clone());
                    }
                    let mut combined = redact(&out, &redact_map);
                    if combined.len() > MAX_GATE_CHECK_OUTPUT_BYTES {
                        combined
                            .truncate(combined.floor_char_boundary(MAX_GATE_CHECK_OUTPUT_BYTES));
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

    /// Executes a zero-DB `PushStage` job inside the run's guest VM, mirroring
    /// `ProcessTurnExecutor::execute_push_stage_job`.
    pub(super) async fn execute_push_stage_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
    ) -> TurnJobResult {
        let mut payload: PushStageJobPayload = match serde_json::from_value(req.payload.clone()) {
            Ok(p) => p,
            Err(err) => {
                return push_fail_result(&req, format!("invalid push_stage job payload: {err}"));
            }
        };

        let branch = payload.branch.trim().to_string();
        if let Err(err) = validate_git_ref("branch", &branch) {
            zeroize_bundle(&mut payload.credentials);
            return push_fail_result(&req, err);
        }

        let remote = payload
            .remote
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("origin")
            .to_string();
        if remote != "origin" {
            zeroize_bundle(&mut payload.credentials);
            return push_fail_result(
                &req,
                format!("refusing to push to remote {remote:?}: only origin may be pushed to"),
            );
        }

        let staging_ref = payload
            .staging_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref sr) = staging_ref
            && let Err(err) = validate_git_ref("staging_ref", sr)
        {
            zeroize_bundle(&mut payload.credentials);
            return push_fail_result(&req, err);
        }

        let repo_dir = match payload
            .target_dir
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != ".")
        {
            Some(dir) => match checkout_dir(dir) {
                Some(d) => d,
                None => {
                    zeroize_bundle(&mut payload.credentials);
                    return push_fail_result(
                        &req,
                        format!("unsafe target_dir outside workspace: {dir:?}"),
                    );
                }
            },
            None => String::new(),
        };

        let (mut git_env, sensitive) = build_push_stage_git_env(payload.env, &payload.credentials);
        let redact_map = redact_env(&sensitive);
        zeroize_bundle(&mut payload.credentials);

        let script = push_stage_script(&repo_dir, &branch, staging_ref.as_deref(), payload.force);
        let step_res = self
            .git_step(
                &cancel,
                &req.run_id,
                "vesper-push-stage",
                script,
                git_env.clone(),
            )
            .await;
        for value in git_env.values_mut() {
            zeroize_string(value);
        }

        let (code, text) = match step_res {
            Ok(pair) => pair,
            Err(err) => {
                if cancel.is_cancelled() {
                    return push_fail_result(&req, "cancelled".to_string());
                }
                return push_fail_result(&req, redact(&err, &redact_map));
            }
        };
        if code != 0 {
            return push_fail_result(
                &req,
                format!(
                    "git push {remote} {branch} failed (exit {code}): {}",
                    redact(text.trim(), &redact_map)
                ),
            );
        }

        let (head_sha, review) = match parse_push_stage_output(&text, staging_ref.is_some()) {
            Ok(parsed) => parsed,
            Err(err) => return push_fail_result(&req, err),
        };
        let encoded_review = review.to_string();
        if staging_ref.is_some() && redact(&encoded_review, &redact_map) != encoded_review {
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

    /// Runs the generated scripts against a real repository and a bare
    /// `origin`: the base is recorded once, the state script reports it with
    /// the pushed work branches, and the checkpoint lands on the hidden ref
    /// the hydrate script fetches.
    #[test]
    fn scripts_record_base_report_state_and_push_checkpoint() {
        use std::path::Path;
        use std::process::Command;

        fn sh(dir: &Path, script: &str) -> (bool, String) {
            let out = Command::new("sh")
                .args(["-c", script])
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("run sh");
            (
                out.status.success(),
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            )
        }
        fn ok(dir: &Path, script: &str) -> String {
            let (success, out) = sh(dir, script);
            assert!(success, "{script} failed:\n{out}");
            out
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        ok(
            root,
            "git init -q --bare origin.git && git -C origin.git symbolic-ref HEAD refs/heads/main",
        );
        ok(
            root,
            "git init -q -b main app && cd app && echo one > a.txt && git add a.txt && \
             git commit -qm one && git remote add origin ../origin.git && git push -q origin main",
        );
        let first = ok(root, "git -C app rev-parse HEAD").trim().to_string();

        ok(root, &record_base_script("app"));
        ok(root, "cd app && echo two >> a.txt && git commit -qam two");
        // An existing base is kept.
        ok(root, &record_base_script("app"));
        ok(
            root,
            "cd app && git checkout -qb feat/x && git push -q origin feat/x",
        );
        ok(
            root,
            &format!(
                "cd app && git config --add {CHAT_BRANCH_CONFIG} feat/x && git config --add {CHAT_BRANCH_CONFIG} feat/never-pushed"
            ),
        );

        let state = parse_checkout_state(&ok(root, &checkout_state_script("app")));
        assert_eq!(state.base.as_deref(), Some(first.as_str()));
        assert_eq!(state.pushed, vec!["feat/x".to_string()]);

        // Uncommitted work is saved without touching the checkout's index.
        ok(root, "cd app && echo wip > b.txt");
        let out = ok(
            root,
            &checkpoint_push_script("app", "refs/vesper/checkpoints/chat/t1"),
        );
        assert!(out.contains(CHECKPOINT_PUSHED), "{out}");
        let meta = parse_checkpoint_meta(&out);
        assert!(meta.has_uncommitted);
        let pushed = ok(
            root,
            "git -C origin.git rev-parse refs/vesper/checkpoints/chat/t1",
        );
        assert_eq!(pushed.trim(), meta.commit_sha);
        let status = ok(root, "git -C app status --porcelain");
        assert_eq!(status.trim(), "?? b.txt");

        // A missing checkout is skipped quietly.
        let out = ok(
            root,
            &checkpoint_push_script("missing", "refs/vesper/checkpoints/x"),
        );
        assert!(!out.contains(CHECKPOINT_PUSHED));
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

    #[test]
    fn push_stage_script_pushes_branch_and_collects_staged_review() {
        use std::path::Path;
        use std::process::Command;

        fn ok(dir: &Path, script: &str) -> String {
            let out = Command::new("sh")
                .args(["-c", script])
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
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

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        ok(
            root,
            "git init -q --bare origin.git && git -C origin.git symbolic-ref HEAD refs/heads/main",
        );
        ok(
            root,
            "git init -q -b main app && cd app && echo one > a.txt && git add a.txt && \
             git commit -qm one && git remote add origin ../origin.git && git push -q origin main",
        );
        ok(
            root,
            "cd app && git checkout -qb feat/stage && echo two >> a.txt && git commit -qam two",
        );
        let expected_sha = ok(root, "git -C app rev-parse feat/stage")
            .trim()
            .to_string();

        // Direct push without staging_ref returns null review.
        let out = ok(root, &push_stage_script("app", "feat/stage", None, false));
        let (head, review) = parse_push_stage_output(&out, false).expect("parse direct push");
        assert_eq!(head, expected_sha);
        assert!(review.is_null());
        assert_eq!(
            ok(root, "git -C origin.git rev-parse refs/heads/feat/stage").trim(),
            expected_sha
        );

        // Staged push collects base_branch, base_sha, files, and commits.
        let staging_ref = "refs/vesper/staging/job-1";
        let out = ok(
            root,
            &push_stage_script("app", "feat/stage", Some(staging_ref), false),
        );
        let (head, review) = parse_push_stage_output(&out, true).expect("parse staged push");
        assert_eq!(head, expected_sha);
        assert_eq!(
            ok(root, &format!("git -C origin.git rev-parse {staging_ref}")).trim(),
            expected_sha
        );
        assert_eq!(review["base_branch"], "main");
        assert_eq!(review["files"].as_array().map(Vec::len), Some(1));
        assert!(
            review["commits"]
                .as_str()
                .is_some_and(|c| c.contains(&expected_sha))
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
