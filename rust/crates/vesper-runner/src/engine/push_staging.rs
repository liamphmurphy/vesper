//! Push requests a coding chat stages.
//!
//! Everything Vesper pushes for a coding chat leaves the persona's checkout
//! in two steps, so the token never meets anything the persona controls. The
//! checkout's config, hooks, filters and the home volume's git config are the
//! persona's to edit, and any process sharing a container with the token can
//! read it from /proc. So:
//!   1. [`bundle_script`] runs with no credential: it bundles the commits the
//!      remote doesn't have yet (persona-controlled git may run here, with
//!      nothing to steal);
//!   2. [`push_bundle_script`] runs in a fresh container with the token: a
//!      new bare repository with only our config (global and system config
//!      ignored) fetches the bundle's prerequisites from GitHub, takes the
//!      bundle and pushes to the repository's https URL, never to a remote
//!      the checkout names.
//!
//! Two domains it calls aren't ported, each behind a
//! stand-in on [`Runner`] (without one the feature is off, never faked):
//! - [`PushGitHub`] (`Runner::push_github`), the GitHub client of push requests,
//!   `Ship`/`Finish` and checkpoint cleanup: without it nothing auto-ships
//!   (a staged request waits for the person), an existing draft pull
//!   request isn't promoted, and checkpoints aren't checked against or
//!   dropped for pull requests.
//! - [`HostGitPusher`] (`Runner::host_git`): optional override for
//!   `microvm_git.rs` (`Runner::stage_on_host`, `Runner::push_checkpoint_on_host`),
//!   which is used by default on the microVM backend.
//!
//! The pure helpers of `pushreq` this file needs (`ParseRepo`, `HTTPSURL`,
//! `ParsePRURL`, `StagingBranch`, `CheckpointRefs`) are ported here.

use std::collections::HashMap;
use std::sync::LazyLock;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::backend::shell_quote;
use super::checkpoint::CheckpointMeta;
use super::code_review::{Commit, is_commit};
use super::codechanges::{CodeChange, apply_code_change_budget, parse_code_changes};
use super::codechanges_run::CODE_DIFF_READ_LIMIT;
use super::execution::{Ctx, cancellable, db};
use super::pr_gates::{PR_GATE_MAX_FILE_BYTES, PushGateBase, gate_report_blocks_auto_ship};
use super::runner_lifecycle::{RunCtx, Runner, redact};
use crate::repositories::{CHECKPOINT_REF_PREFIX, LEGACY_CHECKPOINT_PREFIX};
use crate::store::code_review::{
    FinishPushRequestParams, SetPushRequestStagedParams, claim_staged_push_request,
    finish_push_request, get_repository_push_policy, set_push_request_staged,
    staging_push_requests,
};
use crate::store::models::PushRequest;
use crate::store::{chat as qc, repositories as qrepo};

pub const STAGED_MARKER: &str = "vesper-staged ";
pub const BASE_MARKER: &str = "vesper-base ";
pub const TARGET_TIP_MARKER: &str = "vesper-target-tip ";
pub const BASE_CURRENT_MARKER: &str = "vesper-current-base ";
pub const BUNDLE_MARKER: &str = "vesper-bundled";
/// Printed when the staged commits change `.github/workflows/`; such a push
/// waits for the person's approval.
pub const WORKFLOWS_MARKER: &str = "vesper-workflows-changed";
pub const PUSH_ROOT: &str = ".vesper-run/push";
pub const BUNDLE_REF_NAME: &str = "refs/vesper/push";

/// The refs the runner stages reviewed commits on, under the hidden namespace Vesper already pushes
/// checkpoints to.
pub static STAGING_PREFIX: LazyLock<String> =
    LazyLock::new(|| format!("{CHECKPOINT_REF_PREFIX}push/"));

/// Where request `id`'s commit waits for the person.
pub fn staging_branch(id: Uuid) -> String {
    format!("{}{id}", *STAGING_PREFIX)
}

/// Where a stored checkpoint or staging name may be on the remote, most likely first.
pub fn checkpoint_refs(name: &str) -> Vec<String> {
    if name.starts_with("refs/") {
        return vec![name.to_string()];
    }
    let mut refs = vec![format!("refs/heads/{name}")];
    if let Some(rest) = name.strip_prefix(LEGACY_CHECKPOINT_PREFIX) {
        refs.push(format!("{CHECKPOINT_REF_PREFIX}{rest}"));
    }
    refs
}

#[allow(clippy::expect_used)] // static patterns, checked by the tests
static REPO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?$")
        .expect("static repo regex")
});

#[allow(clippy::expect_used)]
static PR_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/pull/(\d+)(?:[/?#].*)?$")
        .expect("static pull request regex")
});

/// Owner and name of a github.com repository URL, https or SSH; `None` for any other host.
pub fn parse_repo(repo_url: &str) -> Option<(String, String)> {
    let m = REPO_RE.captures(repo_url.trim())?;
    Some((
        m.get(1)?.as_str().to_string(),
        m.get(2)?.as_str().to_string(),
    ))
}

/// The https form of a github.com repository URL, the only one the runner pushes to with a token.
pub fn https_url(repo_url: &str) -> Option<String> {
    let (owner, name) = parse_repo(repo_url)?;
    Some(format!("https://github.com/{owner}/{name}.git"))
}

/// The SSH form of a github.com repository URL, preferred on host-mode
/// workspaces so git uses the person's local SSH key instead of an HTTPS token.
pub fn ssh_url(repo_url: &str) -> Option<String> {
    let (owner, name) = parse_repo(repo_url)?;
    Some(format!("git@github.com:{owner}/{name}.git"))
}

/// Owner, name and number of a GitHub pull request URL.
pub fn parse_pr_url(raw: &str) -> Option<(String, String, i64)> {
    let m = PR_URL_RE.captures(raw.trim())?;
    let n: i64 = m.get(3)?.as_str().parse().ok()?;
    if n <= 0 || n > i64::from(i32::MAX) {
        return None;
    }
    Some((
        m.get(1)?.as_str().to_string(),
        m.get(2)?.as_str().to_string(),
        n,
    ))
}

/// A request's bare repository, inside the workspace so the git reads that
/// follow (each its own process) can find it.
pub fn stage_dir(id: &str) -> String {
    format!("{PUSH_ROOT}/{id}.git")
}

pub fn bundle_path(id: &str) -> String {
    format!("{PUSH_ROOT}/{id}.bundle")
}

/// Guest/workspace path holding the JSON manifest of newly introduced Git LFS
/// pointer objects extracted during bundling (credential-free).
pub fn lfs_manifest_path(id: &str) -> String {
    format!("{PUSH_ROOT}/{id}.lfs.json")
}

/// Bundles `rev` (a ref or commit in the checkout at `dir`) as
/// [`BUNDLE_REF_NAME`], leaving out what origin already has (except Vesper's
/// own checkpoints, which aren't the branch's history). It prints
/// [`BUNDLE_MARKER`] once the bundle is written, nothing when `rev` adds
/// nothing.
pub fn bundle_script(dir: &str, rev: &str, bundle: &str) -> String {
    bundle_script_with_lfs(dir, rev, bundle, None)
}

/// Like [`bundle_script`], also inspecting newly introduced commits for Git LFS
/// v1 pointer blobs, verifying their local `.git/lfs/objects/<aa>/<bb>/<oid>`
/// payload size and SHA-256 digest, and writing the manifest JSON to
/// `lfs_manifest` (when `Some`).
pub fn bundle_script_with_lfs(
    dir: &str,
    rev: &str,
    bundle: &str,
    lfs_manifest: Option<&str>,
) -> String {
    let mut b = String::from("set -eu\nroot=\"$PWD\"\n");
    b.push_str(&format!("cd {}\n", shell_quote(dir)));
    b.push_str(&format!(
        "commit=$(git rev-parse --verify -q {}) || {{ echo \"vesper: no {} in the checkout\" >&2; exit 3; }}\n",
        shell_quote(&format!("{rev}^{{commit}}")),
        rev.replace('\'', "")
    ));
    b.push_str(&format!("git update-ref {BUNDLE_REF_NAME} \"$commit\"\n"));
    b.push_str(&format!(
        "mkdir -p \"$root/{PUSH_ROOT}\" && rm -f \"$root/\"{} \"$root/\"{}\n",
        shell_quote(bundle),
        shell_quote(&format!("{bundle}.lock"))
    ));
    if let Some(manifest) = lfs_manifest {
        b.push_str(&format!("rm -f \"$root/\"{}\n", shell_quote(manifest)));
    }
    b.push_str(&format!(
        "if [ -n \"$(git rev-list -1 {BUNDLE_REF_NAME} --not --exclude='origin/{LEGACY_CHECKPOINT_PREFIX}*' --remotes=origin)\" ]; then\n"
    ));
    b.push_str(&format!(
        "  git bundle create -q \"$root/\"{} {BUNDLE_REF_NAME} --not --exclude='origin/{LEGACY_CHECKPOINT_PREFIX}*' --remotes=origin\n",
        shell_quote(bundle)
    ));
    if let Some(manifest) = lfs_manifest {
        b.push_str(&format!(
            "  git_common=\"$(git rev-parse --git-common-dir)\"\n\
             \x20 manifest=\"$root/\"{}\n\
             \x20 printf '[' > \"$manifest\"\n\
             \x20 first=1\n\
             \x20 seen_oids=' '\n\
             \x20 git rev-list --objects {BUNDLE_REF_NAME} --not --exclude='origin/{LEGACY_CHECKPOINT_PREFIX}*' --remotes=origin \\\n\
             \x20   | git cat-file --batch-check='%(objecttype) %(objectsize) %(objectname) %(rest)' \\\n\
             \x20   | while IFS= read -r line; do\n\
             \x20       case \"$line\" in\n\
             \x20         'blob '*) ;;\n\
             \x20         *) continue ;;\n\
             \x20       esac\n\
             \x20       rest=\"${{line#blob }}\"\n\
             \x20       bsize=\"${{rest%% *}}\"\n\
             \x20       rest=\"${{rest#* }}\"\n\
             \x20       bobj=\"${{rest%% *}}\"\n\
             \x20       bpath=\"${{rest#* }}\"\n\
             \x20       [ \"$bobj\" = \"$bpath\" ] && bpath=''\n\
             \x20       [ \"$bsize\" -le 1024 ] 2>/dev/null || continue\n\
             \x20       hdr=\"$(git cat-file blob \"$bobj\" 2>/dev/null | tr -d '\\0' | head -n 1 | tr -d '\\r')\"\n\
             \x20       [ \"$hdr\" = 'version https://git-lfs.github.com/spec/v1' ] || continue\n\
             \x20       content=\"$(git cat-file blob \"$bobj\" 2>/dev/null | tr -d '\\0')\"\n\
             \x20       lfs_oid=\"$(printf '%s\\n' \"$content\" | sed -n 's/^oid sha256:\\([0-9a-f]\\{{64\\}}\\)$/\\1/p' | tr -d '\\r' | head -n 1)\"\n\
             \x20       lfs_size=\"$(printf '%s\\n' \"$content\" | sed -n 's/^size \\([0-9][0-9]*\\)$/\\1/p' | tr -d '\\r' | head -n 1)\"\n\
             \x20       [ -n \"$lfs_oid\" ] && [ -n \"$lfs_size\" ] || continue\n\
             \x20       case \"$seen_oids\" in\n\
             \x20         *\" $lfs_oid \"*) continue ;;\n\
             \x20       esac\n\
             \x20       seen_oids=\"$seen_oids$lfs_oid \"\n\
             \x20       d1=\"$(printf '%s' \"$lfs_oid\" | cut -c1-2)\"\n\
             \x20       d2=\"$(printf '%s' \"$lfs_oid\" | cut -c3-4)\"\n\
             \x20       obj_file=\"$git_common/lfs/objects/$d1/$d2/$lfs_oid\"\n\
             \x20       if [ ! -f \"$obj_file\" ]; then\n\
             \x20         echo \"vesper: missing local Git LFS object $lfs_oid for $bpath; fetch or re-add the asset\" >&2\n\
             \x20         exit 8\n\
             \x20       fi\n\
             \x20       actual_size=\"$(wc -c < \"$obj_file\" | tr -d '[:space:]')\"\n\
             \x20       if [ \"$actual_size\" != \"$lfs_size\" ]; then\n\
             \x20         echo \"vesper: Git LFS object $lfs_oid size mismatch (got $actual_size, expected $lfs_size)\" >&2\n\
             \x20         exit 8\n\
             \x20       fi\n\
             \x20       if command -v sha256sum >/dev/null 2>&1; then\n\
             \x20         actual_oid=\"$(sha256sum \"$obj_file\" | awk '{{print $1}}')\"\n\
             \x20       else\n\
             \x20         actual_oid=\"$(shasum -a 256 \"$obj_file\" | awk '{{print $1}}')\"\n\
             \x20       fi\n\
             \x20       if [ \"$actual_oid\" != \"$lfs_oid\" ]; then\n\
             \x20         echo \"vesper: Git LFS object $lfs_oid failed SHA-256 verification\" >&2\n\
             \x20         exit 8\n\
             \x20       fi\n\
             \x20       esc_path=\"$(printf '%s' \"$bpath\" | sed 's/\\\\/\\\\\\\\/g; s/\"/\\\\\"/g')\"\n\
             \x20       if [ \"$first\" -eq 0 ]; then printf ',' >> \"$manifest\"; fi\n\
             \x20       first=0\n\
             \x20       printf '{{\"oid\":\"%s\",\"size\":%s,\"path\":\"%s\"}}' \"$lfs_oid\" \"$lfs_size\" \"$esc_path\" >> \"$manifest\"\n\
             \x20     done\n\
             \x20 printf ']\\n' >> \"$manifest\"\n",
            shell_quote(manifest)
        ));
    }
    b.push_str(&format!("  echo {BUNDLE_MARKER}\nfi\n"));
    b.push_str(&format!("git update-ref -d {BUNDLE_REF_NAME}\n"));
    b
}

/// Step 2: into a new bare repository at `bare` (removed first), fetch the
/// bundle's prerequisites shallowly from `url`, take the bundle's commit as
/// `refs/heads/stage`, and push it to `dest` (a full ref; a bare name is a
/// branch). It prints [`BASE_MARKER`] with the newest prerequisite, where the
/// pushed commits leave the remote's history. When `base` is set it also
/// reads the remote's default branch and prints [`STAGED_MARKER`] with its
/// name.
pub fn push_bundle_script(
    bundle: &str,
    bare: &str,
    url: &str,
    dest: &str,
    base: bool,
    isolate: bool,
) -> String {
    push_bundle_script_with(bundle, bare, url, dest, base, false, isolate)
}

/// [`push_bundle_script`] for checkpoints: before pushing, it skips if any
/// non-checkpoint branch on `url` already points at the staged commit.
pub fn push_checkpoint_bundle_script(
    bundle: &str,
    bare: &str,
    url: &str,
    dest: &str,
    isolate: bool,
) -> String {
    push_bundle_script_with(bundle, bare, url, dest, false, true, isolate)
}

fn push_bundle_script_with(
    bundle: &str,
    bare: &str,
    url: &str,
    dest: &str,
    base: bool,
    skip_if_remote_has: bool,
    isolate: bool,
) -> String {
    let mut b = String::from("set -eu\nexport GIT_TERMINAL_PROMPT=0\n");
    if isolate {
        b.push_str(ISOLATED_GIT_CONFIG);
    }
    b.push_str(HARDENED_GIT_ENV);
    b.push_str("helper='!f() { echo username=x-access-token; echo \"password=$GH_TOKEN\"; }; f'\n");
    b.push_str(&format!(
        "bundle=\"$PWD\"/{}\nb={}\nurl={}\n",
        shell_quote(bundle),
        shell_quote(bare),
        shell_quote(url)
    ));
    b.push_str("rm -rf \"$b\" && mkdir -p \"$(dirname \"$b\")\" && git init -q --bare \"$b\" && cd \"$b\"\n");
    b.push_str("git config credential.helper \"$helper\"\n");
    // The header ends at the first blank line; prerequisites are "-<sha> <subject>".
    b.push_str(
        "prereqs=$(sed '/^$/q' \"$bundle\" | sed -n 's/^-\\([0-9a-f]\\{40,64\\}\\).*/\\1/p')\n",
    );
    b.push_str("for p in $prereqs; do git fetch -q --no-tags --depth=1 \"$url\" \"$p\" || { echo \"vesper: GitHub no longer has $p, which this work builds on\" >&2; exit 5; }; done\n");
    b.push_str(&format!(
        "git fetch -q --no-tags \"$bundle\" \"+{BUNDLE_REF_NAME}:refs/heads/stage\"\n"
    ));
    // A branch that creates or modifies GitHub Actions workflows runs them
    // on push. A hidden ref (under CHECKPOINT_REF_PREFIX) runs none, so those
    // commits may wait there for the person; the marker tells staging to
    // hold the request for approval. Any other destination is refused before
    // objects leave the host. Use combined diff (`-c`) so clean merges of an
    // updated base branch that touched workflows are not falsely blamed on
    // this branch, while evil merges editing workflows are still caught.
    let dst_ref = checkpoint_refs(dest).swap_remove(0);
    b.push_str("if [ -n \"$prereqs\" ]; then wf_changed=$(git log -c --name-only --pretty=format: refs/heads/stage --not $prereqs -- '.github/workflows' '.github/workflows/*'); else wf_changed=$(git ls-tree -r --name-only refs/heads/stage -- '.github/workflows'); fi\n");
    if dst_ref.starts_with(CHECKPOINT_REF_PREFIX) {
        b.push_str(&format!(
            "if [ -n \"$wf_changed\" ]; then echo \"{WORKFLOWS_MARKER}\"; fi\n"
        ));
    } else {
        b.push_str("if [ -n \"$wf_changed\" ]; then echo \"vesper: refusing to push unapproved .github/workflows/ changes to a GitHub branch before human review\" >&2; exit 6; fi\n");
    }
    b.push_str(&login_file_check_script());
    b.push_str(&format!(
        "if [ -n \"$prereqs\" ]; then echo \"{BASE_MARKER}$(git log -1 --no-walk=sorted --format=%H $prereqs)\"; fi\n"
    ));
    if base {
        b.push_str("sym=$(git ls-remote --symref \"$url\" HEAD)\n");
        b.push_str(
            "def=$(printf '%s\\n' \"$sym\" | sed -n 's|^ref: refs/heads/\\(.*\\)\tHEAD$|\\1|p')\n",
        );
        b.push_str("[ -n \"$def\" ] || { echo \"vesper: can't read the repository's default branch\" >&2; exit 4; }\n");
        b.push_str(&format!("echo \"{STAGED_MARKER}$def\"\n"));
        b.push_str("tip=$(printf '%s\\n' \"$sym\" | sed -n 's|^\\([0-9a-f]\\{40,64\\}\\)\tHEAD$|\\1|p' | head -n 1)\n");
        b.push_str(&format!(
            "if [ -n \"$tip\" ]; then echo \"{TARGET_TIP_MARKER}$tip\"; if [ \"$tip\" = \"$(git rev-parse refs/heads/stage)\" ] || (git cat-file -e \"$tip^{{commit}}\" 2>/dev/null && git merge-base --is-ancestor \"$tip\" refs/heads/stage 2>/dev/null); then echo \"{BASE_CURRENT_MARKER}1\"; else echo \"{BASE_CURRENT_MARKER}0\"; fi; fi\n"
        ));
    }
    if skip_if_remote_has {
        b.push_str("stage_sha=$(git rev-parse refs/heads/stage)\n");
        b.push_str(&format!(
            "if remote_heads=$(git ls-remote --heads \"$url\" 2>/dev/null) && printf '%s\\n' \"$remote_heads\" | grep -v '[[:space:]]refs/heads/{LEGACY_CHECKPOINT_PREFIX}' | grep -q \"^${{stage_sha}}[[:space:]]\"; then echo '{}'; exit 0; fi\n",
            super::checkpoint::CHECKPOINT_REMOTE_HAS
        ));
    }
    b.push_str(&format!(
        "git push -q --no-verify \"$url\" {}\n",
        shell_quote(&format!("+refs/heads/stage:{dst_ref}"))
    ));
    b
}

/// Exit code of a push script that refused to push a credential file.
pub const LOGIN_FILE_PUSH_EXIT: i32 = 7;

/// Refuses (exit [`LOGIN_FILE_PUSH_EXIT`], naming the path, never its content)
/// when a commit the push carries adds or modifies a credential file at any
/// depth ([`vesper_harness::login_files::is_login_file`]). It runs on the
/// host, in the fresh bare repository: the commits checked are those after
/// the bundle's prerequisites, which were just fetched from the remote
/// itself, so nothing the agent controls (its refs, its git) decides what
/// counts as already pushed. Without prerequisites the whole history is new
/// and is checked. Merges are checked with a combined diff (`-c`), so a file
/// an evil merge adds is caught. A failing `git log` stops the script.
pub fn login_file_check_script() -> String {
    let re = shell_quote(vesper_harness::login_files::LOGIN_FILE_ERE);
    format!(
        "if [ -n \"$prereqs\" ]; then login_names=$(git -c core.quotepath=off log -c --no-renames --diff-filter=d --name-only --format= refs/heads/stage --not $prereqs); else login_names=$(git -c core.quotepath=off log -c --no-renames --diff-filter=d --name-only --format= refs/heads/stage); fi\n\
         login_hit=$(printf '%s\\n' \"$login_names\" | sed 's/\"$//' | {{ grep -aiE {re} || true; }} | head -n 1)\n\
         if [ -n \"$login_hit\" ]; then echo \"vesper: refusing to push: a commit adds or modifies a harness login file ($login_hit); remove it from history\" >&2; exit {LOGIN_FILE_PUSH_EXIT}; fi\n"
    )
}

/// Transports and program-running config a push script's git may not use
/// (the repository's own config is fresh, but this holds even if not).
pub const HARDENED_GIT_ENV: &str = "export GIT_ALLOW_PROTOCOL=https:ssh:file GIT_NO_REPLACE_OBJECTS=1\ngit() { command git -c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.sshCommand='ssh -o BatchMode=yes -o ConnectTimeout=10' -c protocol.ext.allow=never -c core.askPass= -c push.recurseSubmodules=no -c submodule.recurse=false -c commit.gpgSign=false -c tag.gpgSign=false -c log.showRoot=true -c log.showSignature=false \"$@\"; }\n";

/// Ignores the home volume's and the image's git config, which the persona
/// can write on the microVM backend. The fake backend's is the runner host's
/// own (tests rewrite URLs with it), so it is left alone there.
pub const ISOLATED_GIT_CONFIG: &str =
    "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 HOME=/tmp\n";

/// The text after the last line starting with `marker`.
pub fn marker_value(out: &str, marker: &str) -> String {
    let marker = marker.trim();
    let mut v = String::new();
    for line in out.split('\n') {
        if let Some(rest) = line.trim().strip_prefix(marker)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            v = rest.trim().to_string();
        }
    }
    v
}

/// Parses [`TARGET_TIP_MARKER`] and [`BASE_CURRENT_MARKER`] emitted by
/// [`push_bundle_script`] into `(target_tip_sha, head_contains_target_tip)`.
pub fn parse_target_tip_markers(out: &str) -> (String, Option<bool>) {
    let tip = marker_value(out, TARGET_TIP_MARKER);
    if !is_commit(&tip) {
        return (String::new(), None);
    }
    let current = match marker_value(out, BASE_CURRENT_MARKER).as_str() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    };
    (tip, current)
}

/// Summarizes a failed push script's output, keeping the remote rejection
/// lines that precede git's generic "failed to push some refs" line.
pub fn push_error_detail(out: &str, err: Option<&str>) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for raw in out.trim().split('\n') {
        let l = raw.trim();
        if l.is_empty()
            || l.starts_with(STAGED_MARKER)
            || l.starts_with(BASE_MARKER)
            || l.starts_with(TARGET_TIP_MARKER)
            || l.starts_with(BASE_CURRENT_MARKER)
        {
            continue;
        }
        lines.push(l.strip_prefix("vesper: ").unwrap_or(l));
    }
    if lines.is_empty() {
        return err.unwrap_or("no output").to_string();
    }
    const MAX_LINES: usize = 6;
    if lines.len() > MAX_LINES {
        lines.drain(..lines.len() - MAX_LINES);
    }
    let detail = lines.join("\n");
    const MAX_BYTES: usize = 600;
    if detail.len() > MAX_BYTES {
        let mut start = detail.len() - (MAX_BYTES - 3);
        while !detail.is_char_boundary(start) {
            start += 1;
        }
        return format!("...{}", detail.get(start..).unwrap_or_default());
    }
    detail
}

/// The most useful line of a failed script's output.
pub fn last_line(out: &str, err: Option<&str>) -> String {
    for l in out.trim().split('\n').rev() {
        let l = l.trim();
        if !l.is_empty() {
            return l.strip_prefix("vesper: ").unwrap_or(l).to_string();
        }
    }
    err.unwrap_or("no output").to_string()
}

/// The pull request fields the runner reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitHubPullRequest {
    pub state: String,
    pub merged: bool,
    pub draft: bool,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub base_sha: String,
}

/// GitHub as push staging and chat checkpoints use it: a stand-in for
/// the push-request package (its REST client against `Cfg.GitHubAPIURL`, `Ship`,
/// `Finish` and checkpoint cleanup) until that is ported. Every call gets
/// the workspace's token; implementations must never log or return it.
pub trait PushGitHub: Send + Sync {
    /// The open pull request whose head is `branch`, if any
    /// (`GitHub.OpenPullRequest`).
    fn open_pull_request<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        owner: &'a str,
        name: &'a str,
        branch: &'a str,
    ) -> BoxFuture<'a, Result<Option<GitHubPullRequest>, AppError>>;

    /// A pull request by number (`GitHub.GetPullRequest`).
    fn get_pull_request<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        owner: &'a str,
        name: &'a str,
        number: i64,
    ) -> BoxFuture<'a, Result<GitHubPullRequest, AppError>>;

    /// Whether a pull request headed at `pr_head_sha` already contains a
    /// checkpoint's commit or tree (`pushreq.CommitContainedInPR`).
    #[allow(clippy::too_many_arguments)]
    fn commit_contained_in_pr<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        owner: &'a str,
        name: &'a str,
        pr_head_sha: &'a str,
        commit_sha: &'a str,
        tree_sha: &'a str,
    ) -> BoxFuture<'a, Result<bool, AppError>>;

    /// Ships a claimed request (`pushreq.Ship`) and records the outcome
    /// (`pushreq.Finish`, never cancelled). Returns what `Finish` stored and
    /// whether shipping itself succeeded.
    fn ship_and_finish<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        claimed: &'a PushRequest,
    ) -> BoxFuture<'a, (Result<PushRequest, AppError>, bool)>;

    /// Drops the chat checkpoints a shipped request's pull request contains
    /// (`pushreq.CleanupChatCheckpoints`).
    fn cleanup_chat_checkpoints<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        done: &'a PushRequest,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Drops the chat's checkpoints of `repo_url` that the pull request at
    /// `pr_url` contains (`pushreq.CleanupChatCheckpointsAtPR`).
    #[allow(clippy::too_many_arguments)]
    fn cleanup_chat_checkpoints_at_pr<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        chat_id: Uuid,
        repo_url: &'a str,
        pr_url: &'a str,
        pr_branch: &'a str,
        pr_head_sha: &'a str,
        run_id: Option<Uuid>,
        skip_checked: bool,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Pushes from the runner's host instead of the workspace: a stand-in for
/// `microvm_git.rs` (`stage_on_host`, `push_checkpoint_on_host`), which the
/// microVM backend uses by default.
pub trait HostGitPusher: Send + Sync {
    /// Stages a push request; an error is the reason the request fails, already free of the token.
    #[allow(clippy::too_many_arguments)]
    fn stage_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        c: &'a RunCtx,
        req: &'a PushRequest,
        dir: &'a str,
        repo_url: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<PushRequest, String>>;

    /// Saves one checkout to `branch`, with the output `push_chat_checkpoint` documents; `skip`
    /// says whether a commit is already in one of the chat's pull requests.
    #[allow(clippy::too_many_arguments)]
    fn push_checkpoint_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        run_id: Uuid,
        dir: &'a str,
        branch: &'a str,
        repo_url: &'a str,
        token: &'a str,
        skip: &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
    ) -> BoxFuture<'a, Result<String, AppError>>;
}

/// A staged change's base tree, read with git in the workspace.
struct WorkspaceBaseTree<'r> {
    runner: &'r Runner,
    run_id: String,
    git_dir: String,
    base: String,
    target_tip_sha: String,
    head_contains_target_tip: Option<bool>,
}

impl PushGateBase for WorkspaceBaseTree<'_> {
    fn target_tip_status(&self) -> (String, Option<bool>) {
        (self.target_tip_sha.clone(), self.head_contains_target_tip)
    }

    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let spec = format!("{}:{rel_path}", self.base);
            match self
                .runner
                .git_cmd(
                    ctx,
                    &self.run_id,
                    &self.git_dir,
                    None,
                    PR_GATE_MAX_FILE_BYTES,
                    &["show", &spec],
                )
                .await
            {
                Ok((b, _, 0)) => Some(b),
                _ => None,
            }
        })
    }

    fn list_base_paths<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            match self
                .runner
                .git_cmd(
                    ctx,
                    &self.run_id,
                    &self.git_dir,
                    None,
                    512 << 10,
                    &["ls-tree", "-r", "--name-only", &self.base],
                )
                .await
            {
                Ok((b, _, 0)) => String::from_utf8_lossy(&b)
                    .split('\n')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            }
        })
    }
}

/// Redacts secrets from every parsed diff patch and returns both the
/// UI-budgeted slice (capped for push card payloads) and the complete
/// uncapped slice (used by PR quality gates, so a large change never
/// silently drops files).
pub fn redact_and_budget_code_changes(
    input: Vec<CodeChange>,
    env: &HashMap<String, String>,
) -> (Vec<CodeChange>, Vec<CodeChange>) {
    let mut all = input;
    for c in &mut all {
        if let Some(p) = &c.patch {
            c.patch = Some(redact(p, env));
        }
    }
    let display = apply_code_change_budget(all.clone());
    (display, all)
}

/// Result of staging a single push request through [`Runner::stage_push_request_for_node`].
#[derive(Debug, Clone)]
pub struct NodePushStageOutcome {
    pub branch: String,
    pub head_sha: Option<String>,
    pub state: String,
    pub pr_url: Option<String>,
    pub error: Option<String>,
    pub already_settled: bool,
}

impl Runner {
    /// Whether this runner's scripts must ignore global git config.
    pub fn isolates_git(&self) -> bool {
        self.backend.isolates()
    }

    /// Whether git that needs credentials runs on the host rather than in the workspace.
    pub fn uses_host_git_auth(&self) -> bool {
        self.backend.name() == "microvm"
    }

    /// Whether this runner operates directly on host-mode workspaces and should
    /// prefer the person's local SSH key for GitHub git operations (with HTTPS
    /// token fallback if SSH is unavailable).
    pub fn prefers_host_ssh(&self) -> bool {
        self.backend.name() == "host"
    }

    /// Runs a workspace bundle push (`push_bundle_script` or
    /// `push_checkpoint_bundle_script`), preferring SSH on host-mode workspaces
    /// so git uses the person's local SSH key, and falling back to HTTPS +
    /// `GH_TOKEN` if host SSH fails (except on Vesper policy refusals).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_workspace_bundle_push(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        script_name: &str,
        bundle: &str,
        bare: &str,
        url: &str,
        dest: &str,
        base: bool,
        skip_if_remote_has: bool,
        token: &str,
    ) -> (String, Option<String>) {
        if self.prefers_host_ssh()
            && let Some(ssh) = ssh_url(url)
        {
            let ssh_env = HashMap::new();
            let script = push_bundle_script_with(
                bundle,
                bare,
                &ssh,
                dest,
                base,
                skip_if_remote_has,
                self.isolates_git(),
            );
            let (out, err) = self
                .run_script_output(ctx, run_id, script_name, &script, &ssh_env)
                .await;
            let Some(err) = err else {
                return (out, None);
            };
            if out.contains("vesper: refusing to push") || token.is_empty() {
                return (out, Some(err.to_string()));
            }
            tracing::warn!(
                %run_id,
                ssh_url = %ssh,
                https_url = %url,
                "host SSH bundle push failed; falling back to GitHub HTTPS token"
            );
        }

        let mut token_env = HashMap::new();
        if !token.is_empty() {
            token_env.insert("GH_TOKEN".to_string(), token.to_string());
        }
        let script = push_bundle_script_with(
            bundle,
            bare,
            url,
            dest,
            base,
            skip_if_remote_has,
            self.isolates_git(),
        );
        let (out, err) = self
            .run_script_output(ctx, run_id, script_name, &script, &token_env)
            .await;
        let redacted_out = redact(&out, &token_env);
        let redacted_err = err.map(|e| redact(&e.to_string(), &token_env));
        (redacted_out, redacted_err)
    }

    /// Stages a single `push_requests` row for a Node Link `TurnJobKind::PushStage`
    /// job, performing host-side git staging on microVM backends, evaluating PR
    /// quality gates (reusing `pr_gate_cache` when provided), and auto-shipping
    /// when enabled and gates pass.
    pub async fn stage_push_request_for_node(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
        run_id: Uuid,
        push_request_id: Uuid,
        pr_gate_cache: Option<std::sync::Arc<super::pr_gates::PrGateTier2Cache>>,
        turn_env: Option<std::sync::Arc<super::services::TurnEnvironment>>,
    ) -> Result<NodePushStageOutcome, String> {
        let ctx = Ctx::new(cancel.clone());
        let mut c = self.load(run_id).await.map_err(|e| e.to_string())?;
        c.pr_gate_cache = pr_gate_cache;
        c.turn_env = turn_env;
        let chat = cancellable(&ctx, async {
            qc::chat_session_for_run(&self.pool, Some(c.run.id))
                .await
                .map_err(db)
        })
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "chat session not found for run".to_string())?;

        let reqs = cancellable(&ctx, async {
            staging_push_requests(&self.pool, chat.id).await.map_err(db)
        })
        .await
        .map_err(|e| e.to_string())?;
        let Some(req) = reqs.into_iter().find(|r| r.id == push_request_id) else {
            return Ok(NodePushStageOutcome {
                branch: String::new(),
                head_sha: None,
                state: "already_settled".to_string(),
                pr_url: None,
                error: None,
                already_settled: true,
            });
        };
        let repos = cancellable(&ctx, async {
            qrepo::chat_repositories(&self.pool, chat.id)
                .await
                .map_err(db)
        })
        .await
        .map_err(|e| e.to_string())?;
        let token_res = self.git_token(&c).await;
        let token = match &token_res {
            Err(err) => {
                let msg = format!("Couldn't read the GitHub token: {err}");
                self.fail_push_request(&ctx, &req, &msg).await;
                return Ok(NodePushStageOutcome {
                    branch: req.branch,
                    head_sha: None,
                    state: "failed".to_string(),
                    pr_url: None,
                    error: Some(msg),
                    already_settled: true,
                });
            }
            Ok(t) if t.is_empty() => {
                let msg = "No GitHub token: add git:pat in Settings → Connections & secrets, then ask again.".to_string();
                self.fail_push_request(&ctx, &req, &msg).await;
                return Ok(NodePushStageOutcome {
                    branch: req.branch,
                    head_sha: None,
                    state: "failed".to_string(),
                    pr_url: None,
                    error: Some(msg),
                    already_settled: true,
                });
            }
            Ok(t) => t.as_str(),
        };
        let dir = repos
            .iter()
            .rfind(|r| r.repo_url == req.repo_url)
            .map(|r| r.directory.clone())
            .unwrap_or_default();
        let url = https_url(&req.repo_url);
        let Some(url) = url.filter(|_| !dir.is_empty()) else {
            let msg =
                "Vesper only pushes github.com repositories attached to this chat.".to_string();
            self.fail_push_request(&ctx, &req, &msg).await;
            return Ok(NodePushStageOutcome {
                branch: req.branch,
                head_sha: None,
                state: "failed".to_string(),
                pr_url: None,
                error: Some(msg),
                already_settled: true,
            });
        };
        let staged = match self.stage(&ctx, &c, &req, &dir, &url, token).await {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(id = %req.id, branch = %req.branch, %err, "stage push request");
                self.fail_push_request(&ctx, &req, &err).await;
                return Ok(NodePushStageOutcome {
                    branch: req.branch,
                    head_sha: None,
                    state: "failed".to_string(),
                    pr_url: None,
                    error: Some(err),
                    already_settled: true,
                });
            }
        };
        self.event(
            &ctx,
            c.run.id,
            "lifecycle",
            json!({"state": "push_staged", "request": req.id, "branch": req.branch}),
        )
        .await;
        let auto_shipped = self.auto_ship(&ctx, &staged, token).await;
        let latest = crate::store::code_review::get_push_request(
            &self.pool,
            staged.id,
            staged.workspace_id,
            staged.user_id,
        )
        .await
        .ok()
        .flatten()
        .unwrap_or(staged);
        Ok(NodePushStageOutcome {
            branch: latest.branch,
            head_sha: latest.head_sha,
            state: if auto_shipped {
                latest.state
            } else {
                "pending".to_string()
            },
            pr_url: latest.pr_url,
            error: latest.error,
            already_settled: true,
        })
    }

    async fn fail_push_request(&self, ctx: &Ctx, req: &PushRequest, msg: &str) {
        let p = FinishPushRequestParams {
            id: req.id,
            state: "failed",
            error: Some(msg),
            ..Default::default()
        };
        let r = cancellable(ctx, async {
            match finish_push_request(&self.pool, &p).await {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(db(sqlx::Error::RowNotFound)),
                Err(e) => Err(db(e)),
            }
        })
        .await;
        if let Err(err) = r {
            tracing::warn!(id = %req.id, %err, "fail push request");
        }
    }

    /// Bundles the branch without the token, pushes it to the request's
    /// staging ref from a clean repository, and records the commits and diff
    /// the card shows. An error is why the request fails, free of the token.
    async fn stage(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        url: &str,
        token: &str,
    ) -> Result<PushRequest, String> {
        if self.uses_host_git_auth() {
            return match &self.host_git {
                Some(h) => h.stage_on_host(self, ctx, c, req, dir, url, token).await,
                None => self.stage_on_host(ctx, c, req, dir, url, token).await,
            };
        }
        let id = req.id.to_string();
        let r = self.stage_in_workspace(ctx, c, req, dir, url, token).await;
        let cleanup = format!(
            "rm -rf {} {} {}",
            shell_quote(&stage_dir(&id)),
            shell_quote(&bundle_path(&id)),
            shell_quote(&lfs_manifest_path(&id))
        );
        let _ = self
            .run_script(
                &ctx.without_cancel(),
                c.run.id,
                "vesper-push-cleanup",
                &cleanup,
                &HashMap::new(),
            )
            .await;
        r
    }

    async fn stage_in_workspace(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        url: &str,
        token: &str,
    ) -> Result<PushRequest, String> {
        let id = req.id.to_string();
        let run_id = c.run.id.to_string();
        let staging = staging_branch(req.id);
        let lfs_manifest = lfs_manifest_path(&id);
        let (out, err) = self
            .run_script_output(
                ctx,
                c.run.id,
                "vesper-push-bundle",
                &bundle_script_with_lfs(
                    dir,
                    &format!("refs/heads/{}", req.branch),
                    &bundle_path(&id),
                    Some(&lfs_manifest),
                ),
                &HashMap::new(),
            )
            .await;
        if let Some(err) = err {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                last_line(&out, Some(&err.to_string()))
            ));
        }
        if !out.contains(BUNDLE_MARKER) {
            if let Some(promoted) = self
                .stage_existing_draft_promotion(ctx, c, req, dir, token)
                .await?
            {
                return Ok(promoted);
            }
            return Err(format!(
                "{} has no commits GitHub doesn't already have. Commit the work, then ask again.",
                req.branch
            ));
        }
        let staged_lfs = self
            .stage_lfs_objects_from_workspace(ctx, c, req, dir, &lfs_manifest)
            .await?;
        let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
        let (redacted_out, err) = self
            .run_workspace_bundle_push(
                ctx,
                c.run.id,
                "vesper-push-stage",
                &bundle_path(&id),
                &stage_dir(&id),
                url,
                &staging,
                true,
                false,
                token,
            )
            .await;
        if let Some(err) = err {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                push_error_detail(&redacted_out, Some(&err))
            ));
        }
        let out = redacted_out;
        let base_branch = marker_value(&out, STAGED_MARKER);
        let base = marker_value(&out, BASE_MARKER);
        if base_branch.is_empty() {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                push_error_detail(&out, None)
            ));
        }
        if base_branch == req.branch {
            return Err(format!(
                "{} is the default branch; push a work branch instead.",
                req.branch
            ));
        }
        let sdir = stage_dir(&id);
        let head = self
            .git_line(
                ctx,
                &run_id,
                &sdir,
                &["rev-parse", "--verify", "-q", "refs/heads/stage"],
            )
            .await;
        if !is_commit(&head) || !is_commit(&base) {
            return Err(format!(
                "{} shares no history with the repository on GitHub.",
                req.branch
            ));
        }
        let commits = self.commit_list(ctx, &run_id, &sdir, &base, &head).await;
        let (display, all) = match self
            .commit_changes(ctx, &run_id, &sdir, &base, &head, &token_env)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(id = %id, %err, "staged diff");
                (Vec::new(), Vec::new())
            }
        };
        let (target_tip_sha, mut head_contains_target_tip) = parse_target_tip_markers(&out);
        if head_contains_target_tip == Some(false) && is_commit(&target_tip_sha) {
            let ws_git_dir = if dir == "." { "" } else { dir };
            if let Ok((_, _, 0)) = self
                .git_cmd(
                    ctx,
                    &run_id,
                    ws_git_dir,
                    None,
                    1024,
                    &["merge-base", "--is-ancestor", &target_tip_sha, &head],
                )
                .await
            {
                head_contains_target_tip = Some(true);
            }
        }
        let tree = WorkspaceBaseTree {
            runner: self,
            run_id: run_id.clone(),
            git_dir: sdir.clone(),
            base: base.clone(),
            target_tip_sha,
            head_contains_target_tip,
        };
        let gate_report = self
            .evaluate_push_gates(
                ctx,
                c,
                req,
                dir,
                &base_branch,
                &base,
                &head,
                token,
                &all,
                out.contains(WORKFLOWS_MARKER),
                &tree,
            )
            .await;
        self.set_staged(
            ctx,
            req,
            &base_branch,
            &base,
            &head,
            Some(&staging),
            &commits,
            &display,
            gate_report,
            Some(serde_json::to_value(&staged_lfs).unwrap_or_else(|_| json!([]))),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn set_staged(
        &self,
        ctx: &Ctx,
        req: &PushRequest,
        base_branch: &str,
        base: &str,
        head: &str,
        staging: Option<&str>,
        commits: &[Commit],
        files: &[CodeChange],
        gate_report: Option<Value>,
        lfs_objects: Option<Value>,
    ) -> Result<PushRequest, String> {
        let p = SetPushRequestStagedParams {
            id: req.id,
            base_branch: Some(base_branch),
            base_sha: Some(base),
            head_sha: Some(head),
            staging_ref: staging,
            commits: serde_json::to_value(commits).unwrap_or(Value::Null),
            files: serde_json::to_value(files).unwrap_or(Value::Null),
            gate_report,
            lfs_objects,
        };
        match cancellable(ctx, async {
            set_push_request_staged(&self.pool, &p).await.map_err(db)
        })
        .await
        {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(sqlx::Error::RowNotFound.to_string()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Handles a non-draft request_push whose branch tip is already on
    /// GitHub as an open draft PR (for example after a draft push followed
    /// by git fetch), staging it for gate evaluation and ready-for-review
    /// promotion without requiring an extra empty commit. `Ok(None)` when it
    /// isn't one.
    async fn stage_existing_draft_promotion(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        token: &str,
    ) -> Result<Option<PushRequest>, String> {
        if req.draft {
            return Ok(None);
        }
        let Some((owner, name)) = parse_repo(&req.repo_url) else {
            return Ok(None);
        };
        let Some(gh) = &self.push_github else {
            return Ok(None); // the pushreq stand-in is off
        };
        let run_id = c.run.id.to_string();
        let branch_ref = format!("refs/heads/{}", req.branch);
        let head = self
            .git_line(
                ctx,
                &run_id,
                dir,
                &["rev-parse", "--verify", "-q", &branch_ref],
            )
            .await;
        if !is_commit(&head) {
            return Ok(None);
        }
        let pr = match gh
            .open_pull_request(ctx, token, &owner, &name, &req.branch)
            .await
        {
            Ok(Some(pr)) if pr.draft && pr.head_sha == head => pr,
            _ => return Ok(None),
        };
        let mut base_branch = pr.base_ref.trim().to_string();
        if base_branch.is_empty() {
            let sym = self
                .git_line(
                    ctx,
                    &run_id,
                    dir,
                    &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"],
                )
                .await;
            if !sym.is_empty() {
                base_branch = sym
                    .strip_prefix("refs/remotes/origin/")
                    .unwrap_or(&sym)
                    .to_string();
            }
        }
        if base_branch.is_empty() || base_branch == req.branch {
            return Ok(None);
        }
        let origin_base = format!("origin/{base_branch}");
        let mut base = self
            .git_line(ctx, &run_id, dir, &["merge-base", &origin_base, &head])
            .await;
        if !is_commit(&base) && is_commit(&pr.base_sha) {
            base = pr.base_sha.clone();
        }
        if !is_commit(&base) {
            return Ok(None);
        }
        let commits = self.commit_list(ctx, &run_id, dir, &base, &head).await;
        let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
        let (display, all) = match self
            .commit_changes(ctx, &run_id, dir, &base, &head, &token_env)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(id = %req.id, %err, "draft promotion diff");
                (Vec::new(), Vec::new())
            }
        };
        let tree = WorkspaceBaseTree {
            runner: self,
            run_id: run_id.clone(),
            git_dir: dir.to_string(),
            base: base.clone(),
            target_tip_sha: String::new(),
            head_contains_target_tip: None,
        };
        let gate_report = self
            .evaluate_push_gates(
                ctx,
                c,
                req,
                dir,
                &base_branch,
                &base,
                &head,
                token,
                &all,
                false,
                &tree,
            )
            .await;
        self.set_staged(
            ctx,
            req,
            &base_branch,
            &base,
            &head,
            None,
            &commits,
            &display,
            gate_report,
            None,
        )
        .await
        .map(Some)
    }

    /// The diff between two commits of a repository the runner made (no
    /// working tree, no untrusted config): budgeted for display, and whole.
    pub async fn commit_changes(
        &self,
        ctx: &Ctx,
        run_id: &str,
        git_dir: &str,
        from: &str,
        to: &str,
        env: &HashMap<String, String>,
    ) -> Result<(Vec<CodeChange>, Vec<CodeChange>), String> {
        let args = |mode: &[&'static str]| -> Vec<String> {
            let mut a: Vec<String> = [
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "-M",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ]
            .iter()
            .chain(mode)
            .map(|s| s.to_string())
            .collect();
            a.extend([from.to_string(), to.to_string(), "--".to_string()]);
            a
        };
        let numstat_args = args(&["--numstat", "-z"]);
        let numstat_args: Vec<&str> = numstat_args.iter().map(String::as_str).collect();
        let (numstat, cut, code, err) = match self
            .git_cmd(ctx, run_id, git_dir, None, 1 << 20, &numstat_args)
            .await
        {
            Ok((out, cut, code)) => (out, cut, code, None),
            Err(e) => (Vec::new(), false, 0, Some(e.to_string())),
        };
        if err.is_some() || code != 0 || cut {
            return Err(format!(
                "git diff --numstat: exit {code}: {}",
                err.as_deref().unwrap_or("<nil>")
            ));
        }
        let patch_args = args(&["-p", "--unified=3"]);
        let patch_args: Vec<&str> = patch_args.iter().map(String::as_str).collect();
        let (patch, patch_cut, code, err) = match self
            .git_cmd(
                ctx,
                run_id,
                git_dir,
                None,
                CODE_DIFF_READ_LIMIT,
                &patch_args,
            )
            .await
        {
            Ok((out, cut, code)) => (out, cut, code, None),
            Err(e) => (Vec::new(), false, 0, Some(e.to_string())),
        };
        if err.is_some() || code != 0 {
            return Err(format!(
                "git diff -p: exit {code}: {}",
                err.as_deref().unwrap_or("<nil>")
            ));
        }
        let changes = parse_code_changes(&numstat, &String::from_utf8_lossy(&patch), patch_cut)?;
        Ok(redact_and_budget_code_changes(changes, env))
    }

    /// Ships a staged request at once when the person always allows its
    /// repository, unless PR quality gates failed or `.vesper/gates.yaml`
    /// was modified. Returns true when the request was claimed for
    /// auto-shipping (no longer pending). Without the [`PushGitHub`]
    /// stand-in nothing auto-ships: the request waits for the person.
    async fn auto_ship(&self, ctx: &Ctx, req: &PushRequest, token: &str) -> bool {
        let blocks = gate_report_blocks_auto_ship(req.gate_report.as_ref());
        if blocks {
            tracing::info!(id = %req.id, branch = %req.branch, "skip auto-ship due to PR quality gates");
            return false;
        }
        let Some(gh) = &self.push_github else {
            return false;
        };
        match cancellable(ctx, async {
            get_repository_push_policy(&self.pool, req.user_id, &req.repo_url)
                .await
                .map_err(db)
        })
        .await
        {
            Ok(Some(p)) if p.auto_push => {}
            _ => return false,
        }
        let Ok(Some(claimed)) = cancellable(ctx, async {
            claim_staged_push_request(&self.pool, req.id)
                .await
                .map_err(db)
        })
        .await
        else {
            return false;
        };
        let (done, shipped) = gh.ship_and_finish(ctx, token, &claimed).await;
        let done = match done {
            Ok(d) => d,
            Err(err) => {
                tracing::warn!(id = %req.id, %err, "finish push request");
                return true;
            }
        };
        if shipped
            && done.state == "pushed"
            && done.pr_url.as_deref().is_some_and(|u| !u.is_empty())
            && let Err(err) = gh
                .cleanup_chat_checkpoints(&ctx.without_cancel(), token, &done)
                .await
        {
            tracing::warn!(push_request = %done.id, %err, "cleanup chat checkpoints");
        }
        true
    }
}

#[cfg(test)]
#[path = "push_staging_tests.rs"]
mod tests;
