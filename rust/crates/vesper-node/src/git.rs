//! Zero-DB git repository checkout materialization, cold-failover checkpoint
//! hydration, non-destructive shadow-index checkpoint capture/push, and
//! ephemeral subagent git worktree synthesis for Plane 2 compute nodes.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::fs;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::login_files::HARNESS_LOGIN_FILES;
use vesper_proto::runner_node::RepoCheckoutSpec;

use crate::credentials::validate_safe_relative_path;
use crate::error::NodeError;

/// Default git author/committer display name when none is supplied in credentials.
pub const DEFAULT_GIT_AUTHOR_NAME: &str = "Vesper Runner";

/// Default git author/committer email when none is supplied in credentials.
pub const DEFAULT_GIT_AUTHOR_EMAIL: &str = "runner@vesper.local";

/// Result of post-turn non-destructive shadow-index checkpoint capture and push.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShadowCheckpointOutcome {
    pub commit_sha: Option<String>,
    pub checkpoint_error: Option<String>,
}

/// Prepared ephemeral detached git worktree for an isolated mid-turn subagent.
#[derive(Debug, Clone)]
pub struct IsolatedSubagentWorktree {
    pub parent_dir: PathBuf,
    pub worktree_dir: PathBuf,
    pub base_sha: String,
}

/// Outcome of synthesizing an isolated subagent worktree's net diff back into
/// the parent workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentWorktreeMergeOutcome {
    /// `"clean"`, `"applied"`, or `"conflict"`.
    pub merge_status: String,
    pub conflict_files: Vec<String>,
}

struct GitCmdOutput {
    status_code: Option<i32>,
    success: bool,
    stdout: Vec<u8>,
    stderr: String,
}

impl GitCmdOutput {
    fn stdout_trimmed(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    fn error_detail(&self, context: &str) -> String {
        let stderr = self.stderr.trim();
        let stdout = self.stdout_trimmed();
        let code = self
            .status_code
            .map_or_else(|| "signal".to_string(), |c| c.to_string());
        if !stderr.is_empty() {
            format!("{context} (exit {code}): {stderr}")
        } else if !stdout.is_empty() {
            format!("{context} (exit {code}): {stdout}")
        } else {
            format!("{context} (exit {code})")
        }
    }
}

struct TempPathCleanup(Option<PathBuf>);

impl Drop for TempPathCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Resolves `RepoCheckoutSpec.target_dir` under `workspace_dir`.
///
/// `""` or `"."` maps directly to `workspace_dir`; all other paths are validated
/// via [`validate_safe_relative_path`] so checkouts can never escape `workspace_dir`.
pub fn resolve_repo_target_dir(
    workspace_dir: &Path,
    raw_target_dir: &str,
) -> Result<PathBuf, NodeError> {
    let trimmed = raw_target_dir.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(workspace_dir.to_path_buf());
    }
    let rel = validate_safe_relative_path(trimmed)?;
    Ok(workspace_dir.join(rel))
}

/// Strips any leading `/`, `refs/vesper/checkpoints/`, or trailing `/` from a
/// checkpoint branch identifier so refspecs never double-prefix `refs/vesper/checkpoints/`.
#[must_use]
pub fn normalize_checkpoint_branch_suffix(raw: &str) -> &str {
    let trimmed = raw.trim().trim_matches('/');
    trimmed
        .strip_prefix("refs/vesper/checkpoints/")
        .unwrap_or(trimmed)
}

fn sanitize_path_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().max(4));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "turn".to_string()
    } else {
        out
    }
}

fn validate_git_ref_arg(label: &str, value: &str) -> Result<(), NodeError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(NodeError::InvalidInput(format!(
            "{label} must not be empty"
        )));
    }
    if trimmed.starts_with('-') {
        return Err(NodeError::InvalidInput(format!(
            "{label} must not start with '-': {trimmed:?}"
        )));
    }
    Ok(())
}

async fn run_git(
    cwd: &Path,
    cred_env: &BTreeMap<String, String>,
    extra_env: &[(&str, &OsStr)],
    args: &[&str],
    cancel: Option<&CancellationToken>,
) -> Result<GitCmdOutput, NodeError> {
    if let Some(tok) = cancel
        && tok.is_cancelled()
    {
        return Err(NodeError::Cancelled);
    }

    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .envs(cred_env)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    let child = cmd.spawn()?;
    let output = if let Some(tok) = cancel {
        tokio::select! {
            () = tok.cancelled() => {
                return Err(NodeError::Cancelled);
            }
            res = child.wait_with_output() => res?,
        }
    } else {
        child.wait_with_output().await?
    };

    Ok(GitCmdOutput {
        status_code: output.status.code(),
        success: output.status.success(),
        stdout: output.stdout,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// True when a commit reachable from `head` and on no remote touched a harness login file.
async fn unpushed_login_history(
    checkout_dir: &Path,
    cred_env: &BTreeMap<String, String>,
    head: &str,
) -> bool {
    let mut args = vec!["rev-list", "-1", head, "--not", "--remotes", "--"];
    args.extend(HARNESS_LOGIN_FILES);
    run_git(checkout_dir, cred_env, &[], &args, None)
        .await
        .is_ok_and(|o| !o.success || !o.stdout_trimmed().is_empty())
}

pub(crate) async fn ensure_local_exclude_patterns(
    repo_dir: &Path,
    cred_env: &BTreeMap<String, String>,
) {
    let Ok(out) = run_git(
        repo_dir,
        cred_env,
        &[],
        &["rev-parse", "--git-path", "info/exclude"],
        None,
    )
    .await
    else {
        return;
    };
    if !out.success {
        return;
    }
    let rel_or_abs = out.stdout_trimmed();
    if rel_or_abs.is_empty() {
        return;
    }
    let exclude_path = {
        let p = Path::new(&rel_or_abs);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            repo_dir.join(p)
        }
    };
    if let Some(parent) = exclude_path.parent() {
        let _ = fs::create_dir_all(parent).await;
    }
    let existing = fs::read_to_string(&exclude_path).await.unwrap_or_default();
    let mut updated = existing.clone();
    // `/.agents/rules/vesper-*.md`: the per-turn rule files the turn writes
    // at the checkout root (`turn_compiler::build_rules_files`).
    // Harness login files are anchored at the root so `git add -A` never takes them.
    let login_patterns = HARNESS_LOGIN_FILES.iter().map(|path| format!("/{path}"));
    let patterns = [".vesper-run/", ".lazyagents/", "/.agents/rules/vesper-*.md"]
        .into_iter()
        .map(str::to_string)
        .chain(login_patterns);
    for pattern in patterns {
        let already_listed = updated.lines().any(|line| line.trim() == pattern);
        if !already_listed {
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&pattern);
            updated.push('\n');
        }
    }
    if updated != existing {
        let _ = fs::write(&exclude_path, updated.as_bytes()).await;
    }
}

async fn resolve_git_index_path(repo_dir: &Path, cred_env: &BTreeMap<String, String>) -> PathBuf {
    if let Ok(out) = run_git(
        repo_dir,
        cred_env,
        &[],
        &["rev-parse", "--git-path", "index"],
        None,
    )
    .await
        && out.success
    {
        let raw = out.stdout_trimmed();
        if !raw.is_empty() {
            let candidate = Path::new(&raw);
            return if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                repo_dir.join(candidate)
            };
        }
    }
    repo_dir.join(".git").join("index")
}

fn copy_file_preserving_mtime(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    let meta = std::fs::metadata(src)?;
    std::fs::copy(src, dst)?;
    let _ = std::fs::set_permissions(dst, meta.permissions());
    if let Ok(mtime) = meta.modified()
        && let Ok(dst_file) = std::fs::OpenOptions::new().write(true).open(dst)
    {
        let _ = dst_file.set_modified(mtime);
    }
    Ok(())
}

async fn checkout_initial_ref(
    target_dir: &Path,
    repo: &RepoCheckoutSpec,
    hydrate_from_checkpoint: bool,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<(), NodeError> {
    let desired_ref = repo
        .checkout_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            repo.default_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    if let Some(desired) = desired_ref {
        validate_git_ref_arg("checkout_ref", desired)?;
        let remote_branch_ref = format!("refs/remotes/origin/{desired}");
        let has_remote_branch = run_git(
            target_dir,
            cred_env,
            &[],
            &["show-ref", "--verify", "--quiet", &remote_branch_ref],
            Some(cancel),
        )
        .await?
        .success;

        if has_remote_branch {
            let co = run_git(
                target_dir,
                cred_env,
                &[],
                &["checkout", "-f", "-B", desired, &remote_branch_ref],
                Some(cancel),
            )
            .await?;
            if !co.success && !hydrate_from_checkpoint {
                return Err(NodeError::Protocol(
                    co.error_detail(&format!("git checkout {desired} failed")),
                ));
            }
            return Ok(());
        }

        let explicit_fetch = run_git(
            target_dir,
            cred_env,
            &[],
            &["fetch", "--depth=50", "origin", desired],
            Some(cancel),
        )
        .await?;
        if explicit_fetch.success {
            let co = run_git(
                target_dir,
                cred_env,
                &[],
                &["checkout", "-f", "FETCH_HEAD"],
                Some(cancel),
            )
            .await?;
            if !co.success && !hydrate_from_checkpoint {
                return Err(NodeError::Protocol(co.error_detail(&format!(
                    "git checkout FETCH_HEAD for {desired} failed"
                ))));
            }
            return Ok(());
        }

        let direct_co = run_git(
            target_dir,
            cred_env,
            &[],
            &["checkout", "-f", desired],
            Some(cancel),
        )
        .await?;
        if !direct_co.success && !hydrate_from_checkpoint {
            return Err(NodeError::Protocol(
                direct_co.error_detail(&format!("git checkout {desired} failed")),
            ));
        }
        return Ok(());
    }

    // No explicit ref provided: detect remote default branch (`origin/HEAD`, `main`,
    // `master`, or first fetched remote branch).
    let _ = run_git(
        target_dir,
        cred_env,
        &[],
        &["remote", "set-head", "origin", "--auto"],
        Some(cancel),
    )
    .await;

    let mut chosen_branch: Option<String> = None;
    let sym = run_git(
        target_dir,
        cred_env,
        &[],
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
        Some(cancel),
    )
    .await?;
    if sym.success {
        let short = sym.stdout_trimmed();
        if let Some(b) = short.strip_prefix("origin/")
            && !b.is_empty()
            && b != "HEAD"
        {
            chosen_branch = Some(b.to_string());
        }
    }

    if chosen_branch.is_none() {
        for candidate in ["main", "master"] {
            let candidate_ref = format!("refs/remotes/origin/{candidate}");
            let exists = run_git(
                target_dir,
                cred_env,
                &[],
                &["show-ref", "--verify", "--quiet", &candidate_ref],
                Some(cancel),
            )
            .await?
            .success;
            if exists {
                chosen_branch = Some(candidate.to_string());
                break;
            }
        }
    }

    if chosen_branch.is_none() {
        let refs_out = run_git(
            target_dir,
            cred_env,
            &[],
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=3)",
                "refs/remotes/origin",
            ],
            Some(cancel),
        )
        .await?;
        if refs_out.success {
            for line in refs_out.stdout_trimmed().lines() {
                let b = line.trim();
                if !b.is_empty() && b != "HEAD" {
                    chosen_branch = Some(b.to_string());
                    break;
                }
            }
        }
    }

    if let Some(branch) = chosen_branch {
        let remote_ref = format!("refs/remotes/origin/{branch}");
        let co = run_git(
            target_dir,
            cred_env,
            &[],
            &["checkout", "-f", "-B", &branch, &remote_ref],
            Some(cancel),
        )
        .await?;
        if !co.success && !hydrate_from_checkpoint {
            return Err(NodeError::Protocol(
                co.error_detail(&format!("git checkout {branch} failed")),
            ));
        }
        return Ok(());
    }

    let has_fetch_head = run_git(
        target_dir,
        cred_env,
        &[],
        &["rev-parse", "--verify", "--quiet", "FETCH_HEAD"],
        Some(cancel),
    )
    .await?
    .success;
    if has_fetch_head {
        let co = run_git(
            target_dir,
            cred_env,
            &[],
            &["checkout", "-f", "FETCH_HEAD"],
            Some(cancel),
        )
        .await?;
        if !co.success && !hydrate_from_checkpoint {
            return Err(NodeError::Protocol(
                co.error_detail("git checkout FETCH_HEAD failed"),
            ));
        }
    }

    Ok(())
}

async fn hydrate_repo_checkpoint(
    target_dir: &Path,
    raw_checkpoint_branch: &str,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<(), NodeError> {
    validate_git_ref_arg("checkpoint_branch", raw_checkpoint_branch)?;
    let cp_suffix = normalize_checkpoint_branch_suffix(raw_checkpoint_branch);
    if cp_suffix.is_empty() {
        return Err(NodeError::InvalidInput(
            "checkpoint_branch must not be empty".into(),
        ));
    }

    let local_cp_ref = format!("refs/remotes/vesper-cp/{cp_suffix}");
    let primary_refspec = format!("+refs/vesper/checkpoints/{cp_suffix}:{local_cp_ref}");

    let primary_fetch = run_git(
        target_dir,
        cred_env,
        &[],
        &["fetch", "--depth=50", "origin", &primary_refspec],
        Some(cancel),
    )
    .await?;

    let target_ref = if primary_fetch.success {
        local_cp_ref
    } else {
        let fallback_branch_spec = format!("+refs/heads/{cp_suffix}:{local_cp_ref}");
        let fallback_heads = run_git(
            target_dir,
            cred_env,
            &[],
            &["fetch", "--depth=50", "origin", &fallback_branch_spec],
            Some(cancel),
        )
        .await?;
        if fallback_heads.success {
            local_cp_ref
        } else {
            let fallback_plain = run_git(
                target_dir,
                cred_env,
                &[],
                &[
                    "fetch",
                    "--depth=50",
                    "origin",
                    raw_checkpoint_branch.trim(),
                ],
                Some(cancel),
            )
            .await?;
            if !fallback_plain.success {
                return Err(NodeError::Protocol(fallback_plain.error_detail(&format!(
                    "failed to fetch checkpoint {raw_checkpoint_branch:?} from origin (primary: {})",
                    primary_fetch.stderr.trim()
                ))));
            }
            "FETCH_HEAD".to_string()
        }
    };

    let co = run_git(
        target_dir,
        cred_env,
        &[],
        &["checkout", "-f", &target_ref],
        Some(cancel),
    )
    .await?;
    if !co.success {
        return Err(NodeError::Protocol(
            co.error_detail(&format!("git checkout -f {target_ref} failed")),
        ));
    }

    let reset = run_git(
        target_dir,
        cred_env,
        &[],
        &["reset", "--hard", &target_ref],
        Some(cancel),
    )
    .await?;
    if !reset.success {
        return Err(NodeError::Protocol(
            reset.error_detail(&format!("git reset --hard {target_ref} failed")),
        ));
    }

    Ok(())
}

/// Materializes all `repo_checkouts` into `workspace_dir`, configures repo-local
/// git author identity, and hydrates uncommitted working-tree state from
/// `refs/vesper/checkpoints/<branch>` on `origin` when `hydrate_from_checkpoint` is `true`.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_repo_checkouts(
    workspace_dir: &Path,
    repos: &[RepoCheckoutSpec],
    hydrate_from_checkpoint: bool,
    turn_checkpoint_branch: Option<&str>,
    cred_env: &BTreeMap<String, String>,
    git_author_name: &str,
    git_author_email: &str,
    cancel: &CancellationToken,
) -> Result<(), NodeError> {
    let author_name = if git_author_name.trim().is_empty() {
        DEFAULT_GIT_AUTHOR_NAME
    } else {
        git_author_name.trim()
    };
    let author_email = if git_author_email.trim().is_empty() {
        DEFAULT_GIT_AUTHOR_EMAIL
    } else {
        git_author_email.trim()
    };

    for repo in repos {
        if cancel.is_cancelled() {
            return Err(NodeError::Cancelled);
        }

        let target_dir = resolve_repo_target_dir(workspace_dir, &repo.target_dir)?;
        fs::create_dir_all(&target_dir).await?;

        let clone_url = repo.clone_url.trim();
        let git_marker = target_dir.join(".git");
        let has_git = fs::metadata(&git_marker).await.is_ok();

        if !has_git {
            if clone_url.is_empty() {
                return Err(NodeError::InvalidInput(format!(
                    "repo_checkouts entry {:?} has empty clone_url",
                    repo.name
                )));
            }
            validate_git_ref_arg("clone_url", clone_url)?;

            // Use `git init` + `git remote add origin` + `git fetch --depth=50 origin`
            // + `git checkout -f` so checkouts into non-empty directories (e.g.
            // `target_dir == "."` already holding `.vesper-run` or rules files)
            // succeed cleanly without `git clone` failing on non-empty target!
            let init_out = run_git(&target_dir, cred_env, &[], &["init"], Some(cancel)).await?;
            if !init_out.success {
                return Err(NodeError::Protocol(
                    init_out.error_detail("git init failed"),
                ));
            }

            let add_remote = run_git(
                &target_dir,
                cred_env,
                &[],
                &["remote", "add", "origin", clone_url],
                Some(cancel),
            )
            .await?;
            if !add_remote.success {
                return Err(NodeError::Protocol(
                    add_remote.error_detail("git remote add origin failed"),
                ));
            }

            let fetch_out = run_git(
                &target_dir,
                cred_env,
                &[],
                &["fetch", "--depth=50", "origin"],
                Some(cancel),
            )
            .await?;
            if !fetch_out.success {
                return Err(NodeError::Protocol(
                    fetch_out.error_detail("git fetch --depth=50 origin failed"),
                ));
            }

            checkout_initial_ref(&target_dir, repo, hydrate_from_checkpoint, cred_env, cancel)
                .await?;
        } else if !clone_url.is_empty() {
            validate_git_ref_arg("clone_url", clone_url)?;
            let current_origin = run_git(
                &target_dir,
                cred_env,
                &[],
                &["remote", "get-url", "origin"],
                Some(cancel),
            )
            .await?;
            if current_origin.success {
                if current_origin.stdout_trimmed() != clone_url {
                    let set_url = run_git(
                        &target_dir,
                        cred_env,
                        &[],
                        &["remote", "set-url", "origin", clone_url],
                        Some(cancel),
                    )
                    .await?;
                    if !set_url.success {
                        return Err(NodeError::Protocol(
                            set_url.error_detail("git remote set-url origin failed"),
                        ));
                    }
                }
            } else {
                let add_origin = run_git(
                    &target_dir,
                    cred_env,
                    &[],
                    &["remote", "add", "origin", clone_url],
                    Some(cancel),
                )
                .await?;
                if !add_origin.success {
                    return Err(NodeError::Protocol(
                        add_origin.error_detail("git remote add origin failed"),
                    ));
                }
            }
        }

        let set_name = run_git(
            &target_dir,
            cred_env,
            &[],
            &["config", "--local", "user.name", author_name],
            Some(cancel),
        )
        .await?;
        if !set_name.success {
            return Err(NodeError::Protocol(
                set_name.error_detail("git config user.name failed"),
            ));
        }

        let set_email = run_git(
            &target_dir,
            cred_env,
            &[],
            &["config", "--local", "user.email", author_email],
            Some(cancel),
        )
        .await?;
        if !set_email.success {
            return Err(NodeError::Protocol(
                set_email.error_detail("git config user.email failed"),
            ));
        }

        ensure_local_exclude_patterns(&target_dir, cred_env).await;

        if hydrate_from_checkpoint {
            let cp_branch = repo
                .checkpoint_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    turn_checkpoint_branch
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            if let Some(branch) = cp_branch {
                hydrate_repo_checkpoint(&target_dir, branch, cred_env, cancel).await?;
            }
        }
    }

    Ok(())
}

/// Captures the entire dirty working tree in `checkout_dir` into a commit object
/// using a temporary shadow `GIT_INDEX_FILE` under `scratch_root` without touching
/// the user's `HEAD` or `.git/index`, and force-pushes `<commit_sha>:refs/vesper/checkpoints/<branch>`
/// to `origin` when configured.
///
/// Push errors (or capture errors) are returned inside [`ShadowCheckpointOutcome::checkpoint_error`]
/// rather than failing the turn.
pub async fn capture_and_push_shadow_checkpoint(
    checkout_dir: &Path,
    scratch_root: &Path,
    turn_id: &str,
    checkpoint_branch: &str,
    cred_env: &BTreeMap<String, String>,
    excluded_abs_paths: &[PathBuf],
) -> ShadowCheckpointOutcome {
    if fs::metadata(checkout_dir.join(".git")).await.is_err() {
        return ShadowCheckpointOutcome::default();
    }

    if let Err(err) = validate_git_ref_arg("checkpoint_branch", checkpoint_branch) {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some(err.to_string()),
        };
    }
    let cp_suffix = normalize_checkpoint_branch_suffix(checkpoint_branch);
    if cp_suffix.is_empty() {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some("checkpoint_branch must not be empty".to_string()),
        };
    }

    if let Err(err) = fs::create_dir_all(scratch_root).await {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some(format!("create scratch dir for shadow index: {err}")),
        };
    }

    let tmp_index = scratch_root.join(format!("cp-index-{}", sanitize_path_token(turn_id)));
    if tmp_index.exists() {
        let _ = fs::remove_file(&tmp_index).await;
    }
    let _index_cleanup = TempPathCleanup(Some(tmp_index.clone()));

    let src_index = resolve_git_index_path(checkout_dir, cred_env).await;
    if src_index.is_file()
        && let Err(err) = copy_file_preserving_mtime(&src_index, &tmp_index)
    {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some(format!("copy shadow git index: {err}")),
        };
    }

    let idx_extra = [("GIT_INDEX_FILE", tmp_index.as_os_str())];

    let add_res = match run_git(checkout_dir, cred_env, &idx_extra, &["add", "-A"], None).await {
        Ok(out) => out,
        Err(err) => {
            return ShadowCheckpointOutcome {
                commit_sha: None,
                checkpoint_error: Some(format!("shadow git add -A: {err}")),
            };
        }
    };
    if !add_res.success {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some(add_res.error_detail("shadow git add -A failed")),
        };
    }

    let parent_sha = run_git(
        checkout_dir,
        cred_env,
        &[],
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        None,
    )
    .await
    .ok()
    .filter(|o| o.success)
    .map(|o| o.stdout_trimmed())
    .filter(|s| !s.is_empty());

    // Never leak ephemeral runtime scratch or materialized turn secret files into checkpoints.
    let _ = run_git(
        checkout_dir,
        cred_env,
        &idx_extra,
        &[
            "rm",
            "--cached",
            "-r",
            "-f",
            "--ignore-unmatch",
            "--",
            ".vesper-run",
            ".lazyagents",
        ],
        None,
    )
    .await;

    // Harness login files: `reset` restores HEAD's entry for a tracked one (live
    // content is never recorded, nothing shows as deleted) and drops an untracked one.
    if parent_sha.is_some() {
        let mut reset_args = vec!["reset", "-q", "HEAD", "--"];
        reset_args.extend(HARNESS_LOGIN_FILES);
        let _ = run_git(checkout_dir, cred_env, &idx_extra, &reset_args, None).await;
    } else {
        let mut rm_args = vec!["rm", "--cached", "-f", "--ignore-unmatch", "--"];
        rm_args.extend(HARNESS_LOGIN_FILES);
        let _ = run_git(checkout_dir, cred_env, &idx_extra, &rm_args, None).await;
    }

    for secret_path in excluded_abs_paths {
        if let Ok(rel) = secret_path.strip_prefix(checkout_dir)
            && let Some(rel_str) = rel.to_str()
            && !rel_str.is_empty()
        {
            let _ = run_git(
                checkout_dir,
                cred_env,
                &idx_extra,
                &["rm", "--cached", "-f", "--ignore-unmatch", "--", rel_str],
                None,
            )
            .await;
        }
    }

    let tree_out = match run_git(checkout_dir, cred_env, &idx_extra, &["write-tree"], None).await {
        Ok(out) => out,
        Err(err) => {
            return ShadowCheckpointOutcome {
                commit_sha: None,
                checkpoint_error: Some(format!("shadow git write-tree: {err}")),
            };
        }
    };
    let _ = fs::remove_file(&tmp_index).await;

    if !tree_out.success {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some(tree_out.error_detail("shadow git write-tree failed")),
        };
    }
    let tree_sha = tree_out.stdout_trimmed();
    if tree_sha.is_empty() {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some("shadow git write-tree returned empty tree SHA".to_string()),
        };
    }

    let mut commit_env = cred_env.clone();
    commit_env
        .entry("GIT_AUTHOR_NAME".to_string())
        .or_insert_with(|| DEFAULT_GIT_AUTHOR_NAME.to_string());
    commit_env
        .entry("GIT_COMMITTER_NAME".to_string())
        .or_insert_with(|| DEFAULT_GIT_AUTHOR_NAME.to_string());
    commit_env
        .entry("GIT_AUTHOR_EMAIL".to_string())
        .or_insert_with(|| DEFAULT_GIT_AUTHOR_EMAIL.to_string());
    commit_env
        .entry("GIT_COMMITTER_EMAIL".to_string())
        .or_insert_with(|| DEFAULT_GIT_AUTHOR_EMAIL.to_string());

    let msg = format!("vesper checkpoint ({turn_id})");
    let commit_out = if let Some(ref p_sha) = parent_sha {
        run_git(
            checkout_dir,
            &commit_env,
            &[],
            &["commit-tree", &tree_sha, "-p", p_sha, "-m", &msg],
            None,
        )
        .await
    } else {
        run_git(
            checkout_dir,
            &commit_env,
            &[],
            &["commit-tree", &tree_sha, "-m", &msg],
            None,
        )
        .await
    };

    let commit_out = match commit_out {
        Ok(out) => out,
        Err(err) => {
            return ShadowCheckpointOutcome {
                commit_sha: None,
                checkpoint_error: Some(format!("shadow git commit-tree: {err}")),
            };
        }
    };
    if !commit_out.success {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some(commit_out.error_detail("shadow git commit-tree failed")),
        };
    }

    let commit_sha = commit_out.stdout_trimmed();
    if commit_sha.is_empty() {
        return ShadowCheckpointOutcome {
            commit_sha: None,
            checkpoint_error: Some("shadow git commit-tree returned empty commit SHA".to_string()),
        };
    }

    let has_origin = run_git(
        checkout_dir,
        cred_env,
        &[],
        &["remote", "get-url", "origin"],
        None,
    )
    .await
    .is_ok_and(|o| o.success && !o.stdout_trimmed().is_empty());

    // Commits not on any remote that touched a login file would carry the
    // credential along with the push.
    let login_in_history = match parent_sha.as_deref() {
        Some(head) if has_origin => unpushed_login_history(checkout_dir, cred_env, head).await,
        _ => false,
    };

    let mut checkpoint_error = None;
    if login_in_history {
        checkpoint_error = Some(format!(
            "checkpoint not pushed: unpushed commits contain a harness login file ({}); remove it from history",
            HARNESS_LOGIN_FILES.join(", ")
        ));
    } else if has_origin {
        let refspec = format!("{commit_sha}:refs/vesper/checkpoints/{cp_suffix}");
        match run_git(
            checkout_dir,
            cred_env,
            &[],
            &["push", "--force", "origin", &refspec],
            None,
        )
        .await
        {
            Ok(push_out) if !push_out.success => {
                checkpoint_error = Some(push_out.error_detail(&format!(
                    "git push origin refs/vesper/checkpoints/{cp_suffix} failed"
                )));
            }
            Ok(_) => {}
            Err(err) => {
                checkpoint_error = Some(format!(
                    "git push origin refs/vesper/checkpoints/{cp_suffix} failed: {err}"
                ));
            }
        }
    }

    ShadowCheckpointOutcome {
        commit_sha: Some(commit_sha),
        checkpoint_error,
    }
}

/// Creates an ephemeral detached git worktree under `scratch_root` carrying any
/// dirty tracked edits from `parent_dir`, returning `Ok(None)` if `parent_dir`
/// has no `.git` or no `HEAD` commit yet.
pub async fn prepare_isolated_subagent_worktree(
    parent_dir: &Path,
    scratch_root: &Path,
    job_id: &str,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<Option<IsolatedSubagentWorktree>, NodeError> {
    if fs::metadata(parent_dir.join(".git")).await.is_err() {
        return Ok(None);
    }
    let has_head = run_git(
        parent_dir,
        cred_env,
        &[],
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        Some(cancel),
    )
    .await?
    .success;
    if !has_head {
        return Ok(None);
    }

    ensure_local_exclude_patterns(parent_dir, cred_env).await;

    let wt_parent = scratch_root.join("subagent-worktrees");
    fs::create_dir_all(&wt_parent).await?;
    let unique_tag = format!("{}-{}", sanitize_path_token(job_id), Uuid::new_v4());
    let worktree_dir = wt_parent.join(&unique_tag);

    let _ = run_git(
        parent_dir,
        cred_env,
        &[],
        &["worktree", "prune"],
        Some(cancel),
    )
    .await;

    let wt_str = worktree_dir.to_string_lossy().into_owned();
    let add_wt = run_git(
        parent_dir,
        cred_env,
        &[],
        &["worktree", "add", "--detach", "-q", &wt_str, "HEAD"],
        Some(cancel),
    )
    .await?;
    if !add_wt.success {
        return Err(NodeError::Protocol(
            add_wt.error_detail("git worktree add --detach failed"),
        ));
    }

    // Carry over uncommitted tracked edits from parent_dir into the detached worktree
    // and snapshot a local baseline commit inside the worktree.
    let parent_diff = run_git(
        parent_dir,
        cred_env,
        &[],
        &["diff", "HEAD", "--binary"],
        Some(cancel),
    )
    .await?;
    if parent_diff.success && !parent_diff.stdout.is_empty() {
        let base_patch = wt_parent.join(format!(".base-{unique_tag}.patch"));
        let _patch_cleanup = TempPathCleanup(Some(base_patch.clone()));
        fs::write(&base_patch, &parent_diff.stdout).await?;
        let base_patch_str = base_patch.to_string_lossy().into_owned();
        let _ = run_git(
            &worktree_dir,
            cred_env,
            &[],
            &["apply", "--whitespace=nowarn", &base_patch_str],
            Some(cancel),
        )
        .await;
    }

    let _ = run_git(&worktree_dir, cred_env, &[], &["add", "-A"], Some(cancel)).await;
    let _ = run_git(
        &worktree_dir,
        cred_env,
        &[],
        &[
            "rm",
            "--cached",
            "-r",
            "-f",
            "--ignore-unmatch",
            "--",
            ".vesper-run",
            ".lazyagents",
        ],
        Some(cancel),
    )
    .await;
    let commit_base = run_git(
        &worktree_dir,
        cred_env,
        &[],
        &[
            "-c",
            "user.name=Vesper",
            "-c",
            "user.email=vesper@local",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "vesper-subagent-base",
        ],
        Some(cancel),
    )
    .await?;
    if !commit_base.success {
        cleanup_isolated_subagent_worktree(parent_dir, &worktree_dir, cred_env).await;
        return Err(NodeError::Protocol(
            commit_base.error_detail("subagent baseline commit failed"),
        ));
    }

    let head_out = run_git(
        &worktree_dir,
        cred_env,
        &[],
        &["rev-parse", "HEAD"],
        Some(cancel),
    )
    .await?;
    if !head_out.success {
        cleanup_isolated_subagent_worktree(parent_dir, &worktree_dir, cred_env).await;
        return Err(NodeError::Protocol(
            head_out.error_detail("subagent baseline rev-parse HEAD failed"),
        ));
    }

    Ok(Some(IsolatedSubagentWorktree {
        parent_dir: parent_dir.to_path_buf(),
        worktree_dir,
        base_sha: head_out.stdout_trimmed(),
    }))
}

/// Removes an ephemeral subagent git worktree and prunes git's worktree metadata.
pub async fn cleanup_isolated_subagent_worktree(
    parent_dir: &Path,
    worktree_dir: &Path,
    cred_env: &BTreeMap<String, String>,
) {
    let wt_str = worktree_dir.to_string_lossy().into_owned();
    let _ = run_git(
        parent_dir,
        cred_env,
        &[],
        &["worktree", "remove", "--force", &wt_str],
        None,
    )
    .await;
    let _ = fs::remove_dir_all(worktree_dir).await;
    let _ = run_git(parent_dir, cred_env, &[], &["worktree", "prune"], None).await;
}

/// Captures `git diff --binary` from `wt.worktree_dir` against `wt.base_sha`,
/// applies it back into `wt.parent_dir` using `git apply --3way`, restores
/// `wt.parent_dir` cleanly while recording `conflict_files` if 3-way apply
/// encounters conflicting hunks, and removes `wt.worktree_dir`.
pub async fn synthesize_and_cleanup_subagent_worktree(
    wt: &IsolatedSubagentWorktree,
    scratch_root: &Path,
    cred_env: &BTreeMap<String, String>,
    excluded_abs_paths: &[PathBuf],
) -> Result<SubagentWorktreeMergeOutcome, NodeError> {
    let synth_res =
        synthesize_subagent_worktree_inner(wt, scratch_root, cred_env, excluded_abs_paths).await;
    cleanup_isolated_subagent_worktree(&wt.parent_dir, &wt.worktree_dir, cred_env).await;
    synth_res
}

async fn synthesize_subagent_worktree_inner(
    wt: &IsolatedSubagentWorktree,
    scratch_root: &Path,
    cred_env: &BTreeMap<String, String>,
    excluded_abs_paths: &[PathBuf],
) -> Result<SubagentWorktreeMergeOutcome, NodeError> {
    let _ = run_git(&wt.worktree_dir, cred_env, &[], &["add", "-A"], None).await;
    let _ = run_git(
        &wt.worktree_dir,
        cred_env,
        &[],
        &[
            "rm",
            "--cached",
            "-r",
            "-f",
            "--ignore-unmatch",
            "--",
            ".vesper-run",
            ".lazyagents",
        ],
        None,
    )
    .await;
    for secret_path in excluded_abs_paths {
        if let Ok(rel) = secret_path.strip_prefix(&wt.worktree_dir)
            && let Some(rel_str) = rel.to_str()
            && !rel_str.is_empty()
        {
            let _ = run_git(
                &wt.worktree_dir,
                cred_env,
                &[],
                &["rm", "--cached", "-f", "--ignore-unmatch", "--", rel_str],
                None,
            )
            .await;
        }
    }

    let names_out = run_git(
        &wt.worktree_dir,
        cred_env,
        &[],
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--cached",
            "--name-only",
            &wt.base_sha,
        ],
        None,
    )
    .await?;
    let touched_files: Vec<String> = names_out
        .stdout_trimmed()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    let diff_out = run_git(
        &wt.worktree_dir,
        cred_env,
        &[],
        &["diff", "--cached", "--binary", &wt.base_sha],
        None,
    )
    .await?;
    if !diff_out.success {
        return Err(NodeError::Protocol(
            diff_out.error_detail("subagent git diff --binary failed"),
        ));
    }

    if diff_out.stdout.is_empty() {
        return Ok(SubagentWorktreeMergeOutcome {
            merge_status: "clean".to_string(),
            conflict_files: Vec::new(),
        });
    }

    fs::create_dir_all(scratch_root).await?;
    let patch_path = scratch_root.join(format!("subagent-diff-{}.patch", Uuid::new_v4()));
    let _patch_cleanup = TempPathCleanup(Some(patch_path.clone()));
    fs::write(&patch_path, &diff_out.stdout).await?;
    let patch_str = patch_path.to_string_lossy().into_owned();

    // Backup parent index and touched files before 3-way apply so a conflict
    // restores parent workspace verbatim without leaving conflict markers or unmerged index stages.
    let parent_index_path = resolve_git_index_path(&wt.parent_dir, cred_env).await;
    let index_backup = if parent_index_path.is_file() {
        let bak = scratch_root.join(format!("subagent-idx-bak-{}", Uuid::new_v4()));
        copy_file_preserving_mtime(&parent_index_path, &bak)?;
        Some(bak)
    } else {
        None
    };
    let _idx_bak_cleanup = TempPathCleanup(index_backup.clone());

    let mut file_backups: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    for rel_raw in &touched_files {
        if let Ok(rel) = validate_safe_relative_path(rel_raw) {
            let abs = wt.parent_dir.join(&rel);
            let prior = fs::read(&abs).await.ok();
            file_backups.push((abs, prior));
        }
    }

    // Fast path: clean direct apply if hunks match current parent working tree.
    let direct_check = run_git(
        &wt.parent_dir,
        cred_env,
        &[],
        &["apply", "--check", "--whitespace=nowarn", &patch_str],
        None,
    )
    .await?;
    if direct_check.success {
        let direct_apply = run_git(
            &wt.parent_dir,
            cred_env,
            &[],
            &["apply", "--whitespace=nowarn", &patch_str],
            None,
        )
        .await?;
        if direct_apply.success {
            return Ok(SubagentWorktreeMergeOutcome {
                merge_status: "applied".to_string(),
                conflict_files: Vec::new(),
            });
        }
    }

    // Stage parent's current working-tree state for touched files into index so
    // `git apply --3way` can 3-way merge against unstaged parent edits too, then
    // restore the original parent index afterward.
    for rel_raw in &touched_files {
        if let Ok(rel) = validate_safe_relative_path(rel_raw)
            && wt.parent_dir.join(&rel).exists()
        {
            let _ = run_git(&wt.parent_dir, cred_env, &[], &["add", "--", rel_raw], None).await;
        }
    }

    let three_way = run_git(
        &wt.parent_dir,
        cred_env,
        &[],
        &["apply", "--3way", "--whitespace=nowarn", &patch_str],
        None,
    )
    .await?;

    let restore_parent_index = || {
        if let Some(ref bak) = index_backup {
            let _ = copy_file_preserving_mtime(bak, &parent_index_path);
        } else {
            let _ = std::fs::remove_file(&parent_index_path);
        }
    };

    if three_way.success {
        restore_parent_index();
        return Ok(SubagentWorktreeMergeOutcome {
            merge_status: "applied".to_string(),
            conflict_files: Vec::new(),
        });
    }

    // Collect unmerged conflict file paths before restoring index & files.
    let unmerged_out = run_git(
        &wt.parent_dir,
        cred_env,
        &[],
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-only",
            "--diff-filter=U",
        ],
        None,
    )
    .await?;
    let mut conflict_files: Vec<String> = unmerged_out
        .stdout_trimmed()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if conflict_files.is_empty() {
        conflict_files = touched_files;
    }

    restore_parent_index();
    for (abs_path, prior_bytes) in file_backups {
        match prior_bytes {
            Some(bytes) => {
                if let Some(parent) = abs_path.parent() {
                    let _ = fs::create_dir_all(parent).await;
                }
                let _ = fs::write(&abs_path, &bytes).await;
            }
            None => {
                let _ = fs::remove_file(&abs_path).await;
            }
        }
    }

    Ok(SubagentWorktreeMergeOutcome {
        merge_status: "conflict".to_string(),
        conflict_files,
    })
}

/// Checks `git status --porcelain` in `workspace_dir`, ignoring ephemeral
/// `.vesper-run` / `.lazyagents` runtime directories.
pub async fn check_git_clean_worktree(
    workspace_dir: &Path,
    env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<(bool, Option<i32>, String), NodeError> {
    let out = run_git(
        workspace_dir,
        env,
        &[],
        &["status", "--porcelain"],
        Some(cancel),
    )
    .await?;
    if !out.success {
        return Ok((
            false,
            out.status_code,
            out.error_detail("git status --porcelain failed"),
        ));
    }

    let raw = String::from_utf8_lossy(&out.stdout);
    let dirty_lines: Vec<&str> = raw
        .lines()
        .filter(|line| {
            if line.len() < 4 {
                return !line.trim().is_empty();
            }
            let path_part = line[3..].trim().trim_matches('"');
            !(path_part == ".vesper-run"
                || path_part.starts_with(".vesper-run/")
                || path_part == ".lazyagents"
                || path_part.starts_with(".lazyagents/"))
        })
        .collect();

    if dirty_lines.is_empty() {
        Ok((true, Some(0), String::new()))
    } else {
        Ok((false, Some(1), dirty_lines.join("\n")))
    }
}

/// Resolves `git rev-parse <branch>` and pushes `<branch>` to `<remote>` inside
/// `repo_dir` using the caller's materialized credential environment.
pub async fn resolve_and_push_branch(
    repo_dir: &Path,
    remote: &str,
    branch: &str,
    staging_ref: Option<&str>,
    force: bool,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<String, NodeError> {
    validate_git_ref_arg("remote", remote)?;
    validate_git_ref_arg("branch", branch)?;
    let target_ref = staging_ref.map(str::trim).filter(|s| !s.is_empty());
    if let Some(sr) = target_ref {
        validate_git_ref_arg("staging_ref", sr)?;
    }

    let rev = run_git(
        repo_dir,
        cred_env,
        &[],
        &["rev-parse", "--verify", branch],
        Some(cancel),
    )
    .await?;
    if !rev.success {
        return Err(NodeError::Protocol(
            rev.error_detail(&format!("git rev-parse {branch} failed")),
        ));
    }
    let head_sha = rev.stdout_trimmed();
    if head_sha.is_empty() {
        return Err(NodeError::Protocol(format!(
            "git rev-parse {branch} returned empty SHA"
        )));
    }

    let refspec = match target_ref {
        Some(sr) => format!("{branch}:{sr}"),
        None => branch.to_string(),
    };
    let push_out = if force {
        run_git(
            repo_dir,
            cred_env,
            &[],
            &["push", "--force-with-lease", remote, &refspec],
            Some(cancel),
        )
        .await?
    } else {
        run_git(
            repo_dir,
            cred_env,
            &[],
            &["push", remote, &refspec],
            Some(cancel),
        )
        .await?
    };

    if !push_out.success {
        return Err(NodeError::Protocol(
            push_out.error_detail(&format!("git push {remote} {refspec} failed")),
        ));
    }

    Ok(head_sha)
}
