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

use tokio_util::sync::CancellationToken;
use vesper_node::turn_code::TurnCode;
use vesper_node_proto::{PreparedTurnSpec, TurnJobRequest, TurnJobResult};
use vesper_runner::engine::backend::{ExecSpec, shell_quote};
use vesper_runner::engine::checkpoint::{
    CHECKPOINT_LOGIN_IN_HISTORY, CHECKPOINT_PUSHED, checkpoint_commit_script,
    checkpoint_login_in_history_error, parse_checkpoint_meta,
};
use vesper_runner::engine::codechanges::apply_code_change_budget;
use vesper_runner::engine::codechanges_run::workspace_code_changes;
use vesper_runner::engine::prepare::CHAT_BRANCH_CONFIG;
use vesper_runner::engine::runner_lifecycle::redact;

use super::MicroVmNodeTurnExecutor;

/// Git config key a checkout's starting commit is recorded under, shared with
/// `vesper_node::turn_code` and the legacy setup script.
const BASE_CONFIG: &str = "vesper.base";
/// Bounds each git step run in the VM at the end of a turn.
const GIT_STEP_TIMEOUT_SECS: u64 = 120;
const REMOTE_REFS_MARKER: &str = "--vesper-remote-refs--";
const RECORDED_BRANCHES_MARKER: &str = "--vesper-recorded-branches--";

/// The error a zero-DB microVM node returns for PR gate and push staging jobs.
pub(super) const ZERO_DB_JOB_UNSUPPORTED: &str = "PR gates and push staging don't run on a \
     remote microVM runner yet. Switch this chat to Host to run them on this Mac, or push \
     from the turn with git";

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

pub(super) fn unsupported_job(req: TurnJobRequest) -> TurnJobResult {
    TurnJobResult {
        job_id: req.job_id,
        run_id: req.run_id,
        kind: req.kind,
        ok: false,
        result: serde_json::Value::Null,
        error: Some(ZERO_DB_JOB_UNSUPPORTED.to_string()),
    }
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
}
