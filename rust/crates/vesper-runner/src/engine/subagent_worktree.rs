//! Ephemeral git worktrees for delegated helper runs.
//!
//! Ported from `server/internal/runner/subagent_worktree.go`: the paths, the
//! shell scripts and the parsing of what the scripts print, and the
//! [`Runner`] methods that run them under the workspace's worktree lock.

use std::collections::HashMap;
use std::time::Duration;

use uuid::Uuid;
use vesper_core::error::AppError;

use super::backend::shell_quote;
use super::execution::Ctx;
use super::runner_lifecycle::Runner;

pub const SUBAGENT_WORKTREES_REL_DIR: &str = ".vesper-run/subagent-worktrees";
pub const MAX_SUBAGENT_DIFF_PATCH_BYTES: usize = 64 * 1024;
pub const SUBAGENT_WORKTREE_PREP_TIMEOUT: Duration = Duration::from_secs(30);
pub const SUBAGENT_WORKTREE_SYNTH_TIMEOUT: Duration = Duration::from_secs(30);
pub const SUBAGENT_WORKTREE_CLEANUP_TIMEOUT: Duration = Duration::from_secs(15);

/// What synthesizing a helper's worktree back into its parent produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentSynthResult {
    /// `clean`, `applied` or `conflict`.
    pub merge_status: String,
    pub files_changed: i32,
    pub lines_added: i32,
    pub lines_removed: i32,
    pub conflict_files: Vec<String>,
    pub diff_patch: String,
}

/// Where a job's worktree lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWorktreePaths {
    /// Path relative to the workspace root.
    pub rel_dir: String,
    /// Path relative to the parent directory.
    pub sub_path: String,
}

/// The paths of job `job_id`'s worktree under `parent_dir` ("" = the root).
pub fn subagent_worktree_paths(parent_dir: &str, job_id: &str) -> SubagentWorktreePaths {
    let sub_path = format!("{SUBAGENT_WORKTREES_REL_DIR}/{job_id}");
    let rel_dir = if parent_dir.is_empty() {
        sub_path.clone()
    } else {
        format!("{}/{sub_path}", parent_dir.trim_end_matches('/'))
    };
    SubagentWorktreePaths { rel_dir, sub_path }
}

/// The script creating an ephemeral detached git worktree under
/// `.vesper-run/subagent-worktrees/<job id>` carrying any uncommitted tracked
/// edits from the parent directory and recording a detached baseline commit.
/// It prints `NOT_GIT` or `NO_HEAD` when the parent can't have one, else
/// `BASE_SHA <sha>` (see [`parse_prepare_output`]).
pub fn prepare_subagent_worktree_script(job_id: &str) -> String {
    let sub_path = format!("{SUBAGENT_WORKTREES_REL_DIR}/{job_id}");
    let patch = format!("{SUBAGENT_WORKTREES_REL_DIR}/.base-{job_id}.patch");
    PREPARE_TEMPLATE
        .replace("@WTDIR@", &shell_quote(SUBAGENT_WORKTREES_REL_DIR))
        .replace("@SUB@", &shell_quote(&sub_path))
        .replace("@PATCH@", &shell_quote(&patch))
}

/// The script removing a job's worktree after it has been synthesized.
pub fn cleanup_subagent_worktree_script(sub_path: &str) -> String {
    let q = shell_quote(sub_path);
    format!(
        "git worktree remove --force {q} >/dev/null 2>&1 || true\nrm -rf {q}\ngit worktree prune >/dev/null 2>&1 || true\n"
    )
}

/// The script computing the helper's net diff against `base_sha` in its
/// ephemeral worktree and applying it back into the parent directory. Clean
/// direct patches apply via `git apply`; overlapping-file changes fall back to
/// 3-way merge (`git apply --3way`). If a 3-way merge has conflicting hunks,
/// the parent directory and its index are restored verbatim (preserving any
/// sibling helper's edits) and the conflict file list plus clipped unified
/// diff are printed (see [`parse_subagent_synth_output`]).
pub fn synthesize_subagent_worktree_script(sub_path: &str, base_sha: &str, job_id: &str) -> String {
    let prefix = format!("{SUBAGENT_WORKTREES_REL_DIR}/.synth-{job_id}");
    SYNTH_TEMPLATE
        .replace("@SUB@", &shell_quote(sub_path))
        .replace("@BASE@", &shell_quote(base_sha))
        .replace("@PREFIX@", &shell_quote(&prefix))
        .replace("@MAXDIFF@", &MAX_SUBAGENT_DIFF_PATCH_BYTES.to_string())
}

/// Reads what the prepare script printed: `Ok(None)` when the parent isn't a
/// git worktree (or has no HEAD yet) so the helper runs in the parent
/// directory, else the baseline commit SHA.
pub fn parse_prepare_output(out: &str) -> Result<Option<String>, String> {
    let mut base_sha = String::new();
    for line in out.split('\n') {
        let trimmed = line.trim();
        if trimmed == "NOT_GIT" || trimmed == "NO_HEAD" {
            return Ok(None);
        }
        if let Some(sha) = trimmed.strip_prefix("BASE_SHA ") {
            base_sha = sha.trim().to_string();
        }
    }
    if base_sha.is_empty() {
        return Err("prepare subagent worktree: missing baseline commit SHA".to_string());
    }
    Ok(Some(base_sha))
}

/// The last `n` lines of `s` (`lastLines` in `runner_lifecycle.go`).
pub fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.trim_end_matches('\n').split('\n').collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

/// Parses the synthesize script's output.
pub fn parse_subagent_synth_output(out: &str) -> SubagentSynthResult {
    let mut res = SubagentSynthResult::default();

    let numstat_block = extract_delimited(out, "===NUMSTAT===", "===END_NUMSTAT===");
    let mut touched_files: Vec<String> = Vec::new();
    for line in numstat_block.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.splitn(3, '\t').collect();
        if parts.len() < 3 {
            continue;
        }
        res.files_changed += 1;
        if let Ok(added) = parts[0].parse::<i64>() {
            res.lines_added = res.lines_added.wrapping_add(added as i32);
        }
        if let Ok(removed) = parts[1].parse::<i64>() {
            res.lines_removed = res.lines_removed.wrapping_add(removed as i32);
        }
        let p = parts[2].trim();
        if !p.is_empty() {
            touched_files.push(p.to_string());
        }
    }

    const STATUS: &str = "===STATUS===\n";
    if let Some(idx) = out.find(STATUS) {
        let rest = &out[idx + STATUS.len()..];
        res.merge_status = match rest.find('\n') {
            Some(nl) => rest[..nl].trim().to_string(),
            None => rest.trim().to_string(),
        };
    }
    if res.merge_status.is_empty() {
        res.merge_status = if res.files_changed == 0 {
            "clean"
        } else {
            "applied"
        }
        .to_string();
    }

    if res.merge_status == "conflict" {
        let conflicts_block = extract_delimited(out, "===CONFLICTS===", "===END_CONFLICTS===");
        for line in conflicts_block.split('\n') {
            let f = line.trim();
            if !f.is_empty() {
                res.conflict_files.push(f.to_string());
            }
        }
        if res.conflict_files.is_empty() && !touched_files.is_empty() {
            res.conflict_files = touched_files;
        }
        let diff_block = extract_delimited(out, "===DIFF===", "===END_DIFF===");
        res.diff_patch = diff_block.trim_end_matches('\n').to_string();
    }

    res
}

/// The text between `start_marker` (on its own line) and `end_marker`; the
/// rest of `s` when the end marker is missing, and "" without a start marker.
pub fn extract_delimited(s: &str, start_marker: &str, end_marker: &str) -> String {
    let Some(start) = s.find(&format!("{start_marker}\n")) else {
        return String::new();
    };
    let body = &s[start + start_marker.len() + 1..];
    match body.find(end_marker) {
        Some(end) => body[..end].to_string(),
        None => body.to_string(),
    }
}

const PREPARE_TEMPLATE: &str = r####"set -eu
if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  echo "NOT_GIT"
  exit 0
fi
if ! git rev-parse -q --verify HEAD >/dev/null 2>&1; then
  echo "NO_HEAD"
  exit 0
fi
gdir=$(git rev-parse --git-common-dir)
mkdir -p "$gdir/info"
if [ ! -f "$gdir/info/exclude" ] || ! grep -qxF '.vesper-run/' "$gdir/info/exclude"; then
  printf '\n.vesper-run/\n' >> "$gdir/info/exclude"
fi
if ! grep -qxF '.lazyagents/' "$gdir/info/exclude"; then
  printf '.lazyagents/\n' >> "$gdir/info/exclude"
fi
mkdir -p @WTDIR@
git worktree prune >/dev/null 2>&1 || true
rm -rf @SUB@
git worktree add --detach -q @SUB@ HEAD
parent_abs=$(pwd)
patch_file="$parent_abs/"@PATCH@
trap 'rm -f "$patch_file"' EXIT
git diff HEAD --binary > "$patch_file"
cd @SUB@
if [ -s "$patch_file" ]; then
  git apply --whitespace=nowarn "$patch_file"
fi
git -c user.name=Vesper -c user.email=vesper@local add -A
git -c user.name=Vesper -c user.email=vesper@local reset -q -- .vesper-run .lazyagents 2>/dev/null || true
git -c user.name=Vesper -c user.email=vesper@local commit -q --allow-empty -m 'vesper-subagent-base'
echo "BASE_SHA $(git rev-parse HEAD)"
"####;

const SYNTH_TEMPLATE: &str = r####"set -eu
parent_abs=$(pwd)
prefix="$parent_abs/"@PREFIX@
patch_file="${prefix}.patch"
text_patch="${prefix}.diff"
numstat_file="${prefix}.numstat"
files_file="${prefix}.files"
bak_dir="${prefix}.bak"
trap 'rm -rf "$patch_file" "$text_patch" "$numstat_file" "$files_file" "$bak_dir"' EXIT

(
  cd @SUB@
  git add -A
  git reset -q -- .vesper-run .lazyagents 2>/dev/null || true
  git -c core.quotepath=false diff --cached --numstat @BASE@ > "$numstat_file"
  git -c core.quotepath=false diff --cached --name-only @BASE@ > "$files_file"
  git diff --cached --binary @BASE@ > "$patch_file"
  git diff --cached @BASE@ > "$text_patch"
)

echo "===NUMSTAT==="
cat "$numstat_file"
echo "===END_NUMSTAT==="

if [ ! -s "$patch_file" ]; then
  echo "===STATUS==="
  echo "clean"
  exit 0
fi

if git apply --check --whitespace=nowarn "$patch_file" >/dev/null 2>&1; then
  git apply --whitespace=nowarn "$patch_file"
  echo "===STATUS==="
  echo "applied"
  exit 0
fi

# Backup parent git index and touched working-tree files before attempting 3-way merge
# so a conflict restores parentDir cleanly without dropping sibling helpers' edits.
mkdir -p "$bak_dir/files"
git_dir=$(git rev-parse --git-dir)
had_index=0
if [ -f "$git_dir/index" ]; then
  cp -p "$git_dir/index" "$bak_dir/index.bak"
  had_index=1
fi
: > "$bak_dir/new_files"
while IFS= read -r f; do
  [ -z "$f" ] && continue
  if [ -e "$f" ] || [ -L "$f" ]; then
    mkdir -p "$bak_dir/files/$(dirname "$f")"
    cp -a "$f" "$bak_dir/files/$f"
  else
    printf '%s\n' "$f" >> "$bak_dir/new_files"
  fi
done < "$files_file"

restore_index() {
  if [ "$had_index" -eq 1 ]; then
    cp -p "$bak_dir/index.bak" "$git_dir/index"
  else
    rm -f "$git_dir/index"
  fi
}

if git apply --3way --whitespace=nowarn "$patch_file" >/dev/null 2>&1; then
  restore_index
  echo "===STATUS==="
  echo "applied"
  exit 0
fi

conflicts=$(git -c core.quotepath=false diff --name-only --diff-filter=U 2>/dev/null || true)
restore_index
while IFS= read -r f; do
  [ -z "$f" ] && continue
  if [ -e "$bak_dir/files/$f" ] || [ -L "$bak_dir/files/$f" ]; then
    mkdir -p "$(dirname "$f")"
    cp -a "$bak_dir/files/$f" "$f"
  fi
done < "$files_file"
while IFS= read -r f; do
  [ -z "$f" ] && continue
  rm -rf "$f"
done < "$bak_dir/new_files"

echo "===STATUS==="
echo "conflict"
echo "===CONFLICTS==="
printf '%s\n' "$conflicts"
echo "===END_CONFLICTS==="
echo "===DIFF==="
head -c @MAXDIFF@ "$text_patch"
echo ""
echo "===END_DIFF==="
"####;

/// A helper's ephemeral worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWorktree {
    /// Path relative to the workspace root.
    pub rel_dir: String,
    /// Path relative to the parent directory.
    pub sub_path: String,
    pub base_sha: String,
}

/// `ctx` with a deadline (Go `context.WithTimeout`): the returned context is
/// cancelled once `d` passes; the timer stops when the guard drops.
fn with_timeout(ctx: &Ctx, d: Duration) -> (Ctx, tokio::task::AbortHandle) {
    let tctx = ctx.child();
    let cancel = tctx.cancel.clone();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(d).await;
        cancel.cancel();
    });
    (tctx, timer.abort_handle())
}

impl Runner {
    /// Creates an ephemeral detached git worktree under
    /// `.vesper-run/subagent-worktrees/<job id>` carrying any uncommitted
    /// tracked edits from `parent_dir` and recording a detached baseline
    /// commit. `None` when `parent_dir` is not a git worktree (or has no
    /// HEAD commit yet): the helper runs in `parent_dir` instead.
    pub async fn prepare_subagent_worktree(
        &self,
        ctx: &Ctx,
        ws: &str,
        parent_dir: &str,
        job_id: Uuid,
        env: &HashMap<String, String>,
    ) -> Result<Option<SubagentWorktree>, AppError> {
        let _unlock = self.wt_lock(ws).await;
        let id = job_id.to_string();
        let paths = subagent_worktree_paths(parent_dir, &id);
        let script = prepare_subagent_worktree_script(&id);
        let (pctx, timer) = with_timeout(ctx, SUBAGENT_WORKTREE_PREP_TIMEOUT);
        let (out, code, err) = self
            .exec_in(
                &pctx,
                ws,
                parent_dir,
                &format!("vesper-subwt-prep-{id}"),
                &script,
                env.clone(),
            )
            .await;
        timer.abort();
        if let Some(err) = err {
            return Err(AppError::internal(format!(
                "prepare subagent worktree: {err}"
            )));
        }
        if code != 0 {
            return Err(AppError::internal(format!(
                "prepare subagent worktree (exit {code}): {}",
                last_lines(out.trim(), 8)
            )));
        }
        let Some(base_sha) = parse_prepare_output(&out).map_err(AppError::internal)? else {
            return Ok(None);
        };
        Ok(Some(SubagentWorktree {
            rel_dir: paths.rel_dir,
            sub_path: paths.sub_path,
            base_sha,
        }))
    }

    /// Removes a helper's worktree (Go's `subagentWorktree.cleanup`).
    pub async fn cleanup_subagent_worktree(
        &self,
        ws: &str,
        parent_dir: &str,
        job_id: Uuid,
        wt: &SubagentWorktree,
        env: &HashMap<String, String>,
    ) {
        let _unlock = self.wt_lock(ws).await;
        let (cctx, timer) = with_timeout(&Ctx::default(), SUBAGENT_WORKTREE_CLEANUP_TIMEOUT);
        let script = cleanup_subagent_worktree_script(&wt.sub_path);
        let name = format!("vesper-subwt-clean-{job_id}");
        let (_, _, err) = self
            .exec_in(&cctx, ws, parent_dir, &name, &script, env.clone())
            .await;
        timer.abort();
        if let Some(err) = err {
            tracing::debug!(job = %job_id, %err, "cleanup subagent worktree");
        }
    }

    /// Computes the helper's net diff against `base_sha` in its ephemeral
    /// worktree and applies it back into `parent_dir` (see
    /// [`synthesize_subagent_worktree_script`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn synthesize_subagent_worktree(
        &self,
        ctx: &Ctx,
        ws: &str,
        parent_dir: &str,
        sub_path: &str,
        base_sha: &str,
        job_id: Uuid,
        env: &HashMap<String, String>,
    ) -> Result<SubagentSynthResult, AppError> {
        let _unlock = self.wt_lock(ws).await;
        let id = job_id.to_string();
        let script = synthesize_subagent_worktree_script(sub_path, base_sha, &id);
        let (sctx, timer) = with_timeout(ctx, SUBAGENT_WORKTREE_SYNTH_TIMEOUT);
        let (out, code, err) = self
            .exec_in(
                &sctx,
                ws,
                parent_dir,
                &format!("vesper-subwt-synth-{id}"),
                &script,
                env.clone(),
            )
            .await;
        timer.abort();
        if let Some(err) = err {
            return Err(AppError::internal(format!(
                "synthesize subagent worktree: {err}"
            )));
        }
        if code != 0 {
            return Err(AppError::internal(format!(
                "synthesize subagent worktree (exit {code}): {}",
                last_lines(out.trim(), 8)
            )));
        }
        Ok(parse_subagent_synth_output(&out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn paths_follow_the_parent_directory() {
        let p = subagent_worktree_paths("", "j1");
        assert_eq!(p.sub_path, ".vesper-run/subagent-worktrees/j1");
        assert_eq!(p.rel_dir, p.sub_path);
        let p = subagent_worktree_paths("repo", "j1");
        assert_eq!(p.rel_dir, "repo/.vesper-run/subagent-worktrees/j1");
    }

    #[test]
    fn parses_prepare_output() {
        assert_eq!(parse_prepare_output("NOT_GIT\n"), Ok(None));
        assert_eq!(parse_prepare_output("x\nNO_HEAD"), Ok(None));
        assert_eq!(
            parse_prepare_output("noise\nBASE_SHA abc123\n"),
            Ok(Some("abc123".into()))
        );
        assert!(parse_prepare_output("noise").is_err());
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc");
    }

    #[test]
    fn parses_synth_output() {
        let applied =
            "===NUMSTAT===\n3\t1\ta.txt\n-\t-\timg.png\n===END_NUMSTAT===\n===STATUS===\napplied\n";
        let r = parse_subagent_synth_output(applied);
        assert_eq!(
            (
                r.merge_status.as_str(),
                r.files_changed,
                r.lines_added,
                r.lines_removed
            ),
            ("applied", 2, 3, 1)
        );
        assert!(r.conflict_files.is_empty() && r.diff_patch.is_empty());

        assert_eq!(
            parse_subagent_synth_output("===NUMSTAT===\n===END_NUMSTAT===\n").merge_status,
            "clean"
        );
        assert_eq!(
            parse_subagent_synth_output("===NUMSTAT===\n1\t0\tx\n===END_NUMSTAT===\n").merge_status,
            "applied"
        );

        let conflict = "===NUMSTAT===\n1\t1\ta.txt\n===END_NUMSTAT===\n===STATUS===\nconflict\n===CONFLICTS===\n\n===END_CONFLICTS===\n===DIFF===\n@@ diff\n\n===END_DIFF===\n";
        let r = parse_subagent_synth_output(conflict);
        assert_eq!(r.merge_status, "conflict");
        assert_eq!(r.conflict_files, vec!["a.txt".to_string()]);
        assert_eq!(r.diff_patch, "@@ diff");
        assert_eq!(
            extract_delimited("===A===\nbody", "===A===", "===B==="),
            "body"
        );
        assert_eq!(extract_delimited("none", "===A===", "===B==="), "");
    }

    fn git(dir: &Path, args: &[&str]) {
        let o = Command::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    fn sh(dir: &Path, script: &str) -> (i32, String) {
        let o = Command::new("sh")
            .args(["-c", script])
            .current_dir(dir)
            .output()
            .expect("sh");
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).into_owned(),
        )
    }

    #[test]
    fn prepare_edit_synthesize_cleanup_round_trip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        let (code, out) = sh(dir, &prepare_subagent_worktree_script("j1"));
        assert_eq!((code, parse_prepare_output(&out)), (0, Ok(None)));

        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\n").expect("write");
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "init"]);
        std::fs::write(dir.join("a.txt"), "one\nparent\n").expect("write"); // uncommitted edit

        let paths = subagent_worktree_paths("", "j1");
        let (code, out) = sh(dir, &prepare_subagent_worktree_script("j1"));
        assert_eq!(code, 0, "{out}");
        let base = parse_prepare_output(&out).expect("prepare").expect("git");
        let wt = dir.join(&paths.sub_path);
        assert_eq!(
            std::fs::read_to_string(wt.join("a.txt")).expect("read"),
            "one\nparent\n"
        );

        std::fs::write(wt.join("b.txt"), "helper\n").expect("write");
        let (code, out) = sh(
            dir,
            &synthesize_subagent_worktree_script(&paths.sub_path, &base, "j1"),
        );
        assert_eq!(code, 0, "{out}");
        let r = parse_subagent_synth_output(&out);
        assert_eq!(
            (r.merge_status.as_str(), r.files_changed, r.lines_added),
            ("applied", 1, 1)
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).expect("read"),
            "helper\n"
        );

        let (code, _) = sh(dir, &cleanup_subagent_worktree_script(&paths.sub_path));
        assert_eq!(code, 0);
        assert!(!wt.exists());
    }
}
