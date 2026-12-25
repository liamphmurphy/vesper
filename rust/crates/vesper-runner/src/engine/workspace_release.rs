//! The check a microVM node runs inside an ended run's workspace before it
//! frees it ([`NodeJobKind::WorkspaceRelease`]): only a process in the VM can
//! see its `/workspace` disk.
//!
//! Process nodes run the same check on the host in Rust
//! (`vesper_node::unsaved_work`); both skip Vesper's own entries
//! ([`VESPER_WORKSPACE_ENTRIES`]).
//!
//! [`NodeJobKind::WorkspaceRelease`]: vesper_node_proto::NodeJobKind::WorkspaceRelease

use std::io;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use vesper_node_proto::VESPER_WORKSPACE_ENTRIES;

use super::backend::{Backend, ExecSpec};
use super::execution::Ctx;
use super::process::capture_process;
use super::push_staging::HARDENED_GIT_ENV;

/// Prefix of each line [`release_check_script`] prints.
pub const UNSAVED_MARKER: &str = "vesper-unsaved ";

/// How long the check may run.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

fn is_commit_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The `case` pattern matching Vesper's own top-level entries.
fn vesper_entries_pattern() -> String {
    VESPER_WORKSPACE_ENTRIES.join("|")
}

/// Prints [`UNSAVED_MARKER`]`<path>` for each place in the workspace (the
/// working directory) holding work that exists nowhere else, nothing when it
/// can go. A checkout counts when it has uncommitted or untracked files, a
/// stash, commits with no `origin`, or commits on HEAD or a branch that no
/// remote ref and none of `trusted` (commits Vesper pushed) reaches. When the
/// root isn't a checkout, each top-level entry that isn't Vesper's own and
/// holds no checkout counts too.
#[must_use]
pub fn release_check_script(trusted: &[String]) -> String {
    let shas: Vec<&str> = trusted
        .iter()
        .map(String::as_str)
        .filter(|s| is_commit_sha(s))
        .collect();
    format!(
        r#"set -u
{HARDENED_GIT_ENV}trusted='{shas}'
unsaved() {{
  (
    label=${{1#./}}
    cd "$1" || {{ echo "{UNSAVED_MARKER}$label"; exit 0; }}
    st=$(git status --porcelain --untracked-files=normal --ignore-submodules=none 2>/dev/null) || st=failed
    [ -n "$st" ] && {{ echo "{UNSAVED_MARKER}$label"; exit 0; }}
    git rev-parse -q --verify HEAD >/dev/null 2>&1 || exit 0
    git remote get-url origin >/dev/null 2>&1 || {{ echo "{UNSAVED_MARKER}$label"; exit 0; }}
    k=
    for s in $trusted; do git cat-file -e "$s^{{commit}}" 2>/dev/null && k="$k $s"; done
    c=$(git rev-list -1 HEAD --branches --not --remotes $k 2>/dev/null) || c=failed
    [ -n "$c" ] && {{ echo "{UNSAVED_MARKER}$label"; exit 0; }}
    [ -n "$(git stash list 2>/dev/null)" ] && echo "{UNSAVED_MARKER}$label"
    exit 0
  )
}}
if [ -e .git ]; then unsaved .; exit 0; fi
for f in * .[!.]* ..?*; do
  [ -e "$f" ] || continue
  case "$f" in {entries}) continue ;; esac
  if [ -d "$f" ] && [ ! -L "$f" ]; then
    repos=$(find "./$f" -maxdepth 3 -name .git -prune -print 2>/dev/null)
    if [ -n "$repos" ]; then
      printf '%s\n' "$repos" | while IFS= read -r g; do unsaved "${{g%/.git}}"; done
      continue
    fi
  fi
  echo "{UNSAVED_MARKER}$f"
done
exit 0
"#,
        shas = shas.join(" "),
        entries = vesper_entries_pattern(),
    )
}

/// The places [`release_check_script`]'s output names.
#[must_use]
pub fn parse_unsaved(out: &str) -> Vec<String> {
    let mut places: Vec<String> = out
        .lines()
        .filter_map(|l| l.strip_prefix(UNSAVED_MARKER))
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    places.sort();
    places.dedup();
    places
}

/// Runs `script` with `sh -c` in `run_id`'s workspace on `backend` and
/// returns its output; a non-zero exit or a timeout is an error.
pub async fn run_in_workspace(
    backend: &dyn Backend,
    cancel: &CancellationToken,
    run_id: &str,
    name: &str,
    script: String,
) -> io::Result<String> {
    let ctx = Ctx::new(cancel.child_token());
    let spec = ExecSpec {
        name: format!("{name}-{run_id}"),
        argv: vec!["sh".into(), "-c".into(), script],
        ..Default::default()
    };
    let proc = backend.start(&ctx.cancel, run_id, spec).await?;
    let captured = tokio::time::timeout(SCRIPT_TIMEOUT, capture_process(&ctx, proc.as_ref())).await;
    let Ok((output, code, err)) = captured else {
        ctx.cancel.cancel();
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{name} timed out"),
        ));
    };
    if let Some(err) = err {
        return Err(io::Error::other(format!("{name}: {err}")));
    }
    if code != 0 {
        return Err(io::Error::other(format!("{name} exited {code}")));
    }
    Ok(output)
}

#[cfg(test)]
#[path = "workspace_release_tests.rs"]
mod tests;
