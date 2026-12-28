//! Zero-DB git repository checkout materialization, cold-failover checkpoint
//! hydration, non-destructive shadow-index checkpoint capture/push, and
//! ephemeral subagent git worktree synthesis for Plane 2 compute nodes.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex, OnceLock};

use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::login_files::{HARNESS_LOGIN_FILES, LOGIN_EXCLUDE_PATTERNS, is_login_file};
use vesper_node_proto::RepoCheckoutSpec;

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
    /// Already redacted (see [`redact_git_text`]).
    stderr: String,
    /// Credential values to redact from anything quoted in an error.
    secrets: Vec<String>,
}

impl GitCmdOutput {
    fn stdout_trimmed(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    /// NUL-separated stdout records (`-z` output), lossily decoded, empty ones dropped.
    fn stdout_records(&self) -> Vec<String> {
        self.stdout
            .split(|b| *b == 0)
            .map(|rec| String::from_utf8_lossy(rec).trim_matches('\n').to_string())
            .filter(|rec| !rec.is_empty())
            .collect()
    }

    fn error_detail(&self, context: &str) -> String {
        let stderr = self.stderr.trim();
        let stdout = redact_with(&self.stdout_trimmed(), &self.secrets);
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

/// Removes a newly created `.git` marker if initial repo materialization fails
/// or is cancelled mid-flight, leaving pre-existing workspace files (such as
/// `.vesper-run/`) untouched.
struct GitDirRollback(Option<PathBuf>);

impl GitDirRollback {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for GitDirRollback {
    fn drop(&mut self) {
        if let Some(path) = self.0.take()
            && let Ok(meta) = std::fs::symlink_metadata(&path)
        {
            if meta.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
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

// ---------------------------------------------------------------------------
// Hardened git invocation.
//
// The checkouts git runs in here are written by an untrusted agent: their
// `.git/config`, `.gitattributes`, hooks, the agent's own `~/.gitconfig` (in
// process sandbox mode the agent shares the node's HOME) and the turn's PATH
// are all agent-controlled. Every git command therefore runs with a cleared
// environment, no global/system config, an empty HOME, only https/ssh
// transports, and command-line config that disables every program a repo
// could name. Repo-local config is additionally scrubbed of program-running
// keys before any git command touches an agent-written repository
// ([`harden_repo`]), because drivers like `filter.<name>.clean` can have any
// name and can't be disabled from the command line.
// ---------------------------------------------------------------------------

/// Command-line config every git command gets. `-c` values take precedence
/// over repository config and are passed on to the child gits git spawns
/// (submodules included) through `GIT_CONFIG_PARAMETERS`. Keys whose empty
/// value would itself be run as a command (`diff.external`,
/// `core.alternateRefsCommand`) aren't set here: global and system config
/// are ignored, `GIT_EXTERNAL_DIFF` is dropped and [`harden_repo`] removes
/// them from repository config.
const GIT_SAFETY_CONFIG: &[&str] = &[
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "core.sshCommand=ssh -o BatchMode=yes -o ConnectTimeout=10",
    "core.pager=cat",
    "core.askPass=",
    "core.editor=true",
    "sequence.editor=true",
    "credential.helper=",
    "protocol.ext.allow=never",
    "protocol.fd.allow=never",
    "submodule.recurse=false",
    "fetch.recurseSubmodules=false",
    "push.recurseSubmodules=no",
    "commit.gpgSign=false",
    "tag.gpgSign=false",
    "push.gpgSign=false",
    "color.ui=false",
    // The credential-file history check reads `git log`: an agent-set
    // `log.showRoot=false` would hide a root commit's files, and a signature
    // check would run `gpg.program`.
    "log.showRoot=true",
    "log.showSignature=false",
    "core.attributesFile=/dev/null",
];

/// Only GitHub gets the turn's token: an agent-chosen remote never sees it.
const GITHUB_CREDENTIAL_HELPER: &str = "credential.https://github.com.helper=!f() { test \"$1\" = get || exit 0; echo username=x-access-token; echo \"password=${GH_TOKEN:-$GITHUB_TOKEN}\"; }; f";

/// Host environment a git command keeps (everything else is cleared).
const HOST_ENV_PASSTHROUGH: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TMPDIR",
    "USER",
    "LOGNAME",
    "SSH_AUTH_SOCK",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
];

/// `GIT_*` variables the turn's credential environment may pass to git.
const CRED_GIT_ENV_ALLOWED: &[&str] = &[
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
    "GIT_SSH_COMMAND",
];

/// Whether a credential-environment variable is dropped before running git:
/// anything that relocates the repository, config, HOME or PATH, or names a
/// program for git to run (the cred env is merged with the turn's env).
fn is_blocked_git_env(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    if upper.starts_with("GIT_") {
        return !CRED_GIT_ENV_ALLOWED.contains(&upper.as_str());
    }
    upper.starts_with("LD_")
        || upper.starts_with("DYLD_")
        || matches!(
            upper.as_str(),
            "PATH"
                | "HOME"
                | "XDG_CONFIG_HOME"
                | "PAGER"
                | "EDITOR"
                | "VISUAL"
                | "SSH_ASKPASS"
                | "PREFIX"
                | "EMAIL"
        )
}

/// Transports git may use. Production remotes are https or ssh; tests use
/// local bare repositories.
fn git_allowed_protocols() -> &'static str {
    if cfg!(test) {
        "https:ssh:file"
    } else {
        "https:ssh"
    }
}

/// An empty, node-private HOME for git (and the ssh it runs), so neither the
/// agent-writable real HOME nor its git config is ever read.
fn git_home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("vesper-node-git-home-")
            .tempdir()
            .map(tempfile::TempDir::keep)
            .unwrap_or_else(|_| PathBuf::from("/nonexistent"))
    })
}

fn has_github_token(cred_env: &BTreeMap<String, String>) -> bool {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .any(|k| cred_env.get(*k).is_some_and(|v| !v.trim().is_empty()))
}

/// A `git` command with the hardened environment and config described above.
fn hardened_git_command(
    cwd: &Path,
    cred_env: &BTreeMap<String, String>,
    extra_env: &[(&str, &OsStr)],
) -> Command {
    let mut cmd = Command::new("git");
    cmd.env_clear();
    for key in HOST_ENV_PASSTHROUGH {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    for (k, v) in cred_env {
        if !is_blocked_git_env(k) {
            cmd.env(k, v);
        }
    }
    let home = git_home();
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        // `git replace` objects would let the history check read a different
        // commit than the one a push sends (pack transfer ignores them).
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", git_allowed_protocols());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    for kv in GIT_SAFETY_CONFIG {
        cmd.arg("-c").arg(kv);
    }
    if has_github_token(cred_env) {
        cmd.arg("-c").arg(GITHUB_CREDENTIAL_HELPER);
    }
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

/// Values of `cred_env` worth redacting from error text (author identity
/// and short flag-like values are left alone).
fn secret_values(cred_env: &BTreeMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = cred_env
        .iter()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "GIT_AUTHOR_NAME"
                    | "GIT_AUTHOR_EMAIL"
                    | "GIT_COMMITTER_NAME"
                    | "GIT_COMMITTER_EMAIL"
            )
        })
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| v.len() >= 8)
        .collect();
    // Longest first so a value containing another is redacted whole.
    out.sort_by_key(|v| std::cmp::Reverse(v.len()));
    out.dedup();
    out
}

/// Replaces URL userinfo (`https://user:token@host` -> `https://***@host`).
fn redact_url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("://") {
        let (head, tail) = rest.split_at(idx + 3);
        out.push_str(head);
        let auth_end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(tail.len());
        match tail[..auth_end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                rest = &tail[at..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

fn redact_with(text: &str, secrets: &[String]) -> String {
    let mut out = redact_url_userinfo(text);
    for secret in secrets {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "***");
        }
    }
    out
}

/// Redacts URL credentials and every credential value of `cred_env` from git output.
#[must_use]
pub fn redact_git_text(text: &str, cred_env: &BTreeMap<String, String>) -> String {
    redact_with(text, &secret_values(cred_env))
}

async fn run_git(
    cwd: &Path,
    cred_env: &BTreeMap<String, String>,
    extra_env: &[(&str, &OsStr)],
    args: &[&str],
    cancel: Option<&CancellationToken>,
) -> Result<GitCmdOutput, NodeError> {
    run_git_input(cwd, cred_env, extra_env, args, cancel, None).await
}

async fn run_git_input(
    cwd: &Path,
    cred_env: &BTreeMap<String, String>,
    extra_env: &[(&str, &OsStr)],
    args: &[&str],
    cancel: Option<&CancellationToken>,
    input: Option<&[u8]>,
) -> Result<GitCmdOutput, NodeError> {
    if let Some(tok) = cancel
        && tok.is_cancelled()
    {
        return Err(NodeError::Cancelled);
    }

    let mut cmd = hardened_git_command(cwd, cred_env, extra_env);
    cmd.args(args);
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }

    let mut child = cmd.spawn()?;
    if let Some(bytes) = input
        && let Some(mut stdin) = child.stdin.take()
    {
        let bytes = bytes.to_vec();
        tokio::spawn(async move {
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
        });
    }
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

    let secrets = secret_values(cred_env);
    Ok(GitCmdOutput {
        status_code: output.status.code(),
        success: output.status.success(),
        stdout: output.stdout,
        stderr: redact_with(&String::from_utf8_lossy(&output.stderr), &secrets),
        secrets,
    })
}

// ---------------------------------------------------------------------------
// Repository metadata checks and repo-local config scrubbing.
// ---------------------------------------------------------------------------

/// Where a checkout's git metadata lives, verified to stay under a trusted root.
#[derive(Debug, Clone)]
struct RepoGitPaths {
    /// Per-worktree git dir (`.git`, or `<common>/worktrees/<id>`).
    git_dir: PathBuf,
    /// Shared git dir (holds `config`, `objects`, `info/exclude`).
    common_dir: PathBuf,
}

const MAX_GIT_POINTER_BYTES: u64 = 4096;

fn refuse(msg: impl Into<String>) -> NodeError {
    NodeError::InvalidInput(format!("refusing to run git: {}", msg.into()))
}

fn read_pointer_file(path: &Path) -> Result<String, NodeError> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(refuse(format!("{} is not a regular file", path.display())));
    }
    if meta.len() > MAX_GIT_POINTER_BYTES {
        return Err(refuse(format!("{} is too large", path.display())));
    }
    let raw = std::fs::read_to_string(path)?;
    Ok(raw.lines().next().unwrap_or("").trim().to_string())
}

fn canonical_within(path: &Path, root_canon: &Path, what: &str) -> Result<PathBuf, NodeError> {
    let canon = std::fs::canonicalize(path)
        .map_err(|e| refuse(format!("{what} {}: {e}", path.display())))?;
    if !canon.starts_with(root_canon) {
        return Err(refuse(format!(
            "{what} points outside the workspace ({})",
            canon.display()
        )));
    }
    Ok(canon)
}

/// Locates `repo_dir`'s git metadata, refusing a `.git` symlink, or a gitfile,
/// `commondir` or object alternate that leads outside `root`.
fn resolve_repo_git_paths(repo_dir: &Path, root: &Path) -> Result<RepoGitPaths, NodeError> {
    let root_canon = std::fs::canonicalize(root)
        .map_err(|e| refuse(format!("workspace {}: {e}", root.display())))?;
    let dot_git = repo_dir.join(".git");
    let meta = std::fs::symlink_metadata(&dot_git)
        .map_err(|e| refuse(format!("{}: {e}", dot_git.display())))?;
    let git_dir = if meta.file_type().is_symlink() {
        return Err(refuse(format!("{} is a symlink", dot_git.display())));
    } else if meta.is_dir() {
        canonical_within(&dot_git, &root_canon, ".git")?
    } else if meta.is_file() {
        let line = read_pointer_file(&dot_git)?;
        let Some(target) = line.strip_prefix("gitdir:") else {
            return Err(refuse(format!("{} is not a gitfile", dot_git.display())));
        };
        let target = Path::new(target.trim());
        let abs = if target.is_absolute() {
            target.to_path_buf()
        } else {
            repo_dir.join(target)
        };
        canonical_within(&abs, &root_canon, "gitfile")?
    } else {
        return Err(refuse(format!(
            "{} is not a file or directory",
            dot_git.display()
        )));
    };

    let commondir_file = git_dir.join("commondir");
    let common_dir = match std::fs::symlink_metadata(&commondir_file) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(refuse("commondir is a symlink"));
        }
        Ok(_) => {
            let line = read_pointer_file(&commondir_file)?;
            let target = Path::new(&line);
            let abs = if target.is_absolute() {
                target.to_path_buf()
            } else {
                git_dir.join(target)
            };
            canonical_within(&abs, &root_canon, "commondir")?
        }
        Err(_) => git_dir.clone(),
    };

    let alternates = common_dir.join("objects/info/alternates");
    if let Ok(m) = std::fs::symlink_metadata(&alternates) {
        if !m.is_file() {
            return Err(refuse("objects/info/alternates is not a regular file"));
        }
        let raw = std::fs::read_to_string(&alternates)?;
        for line in raw.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let p = Path::new(line);
            let abs = if p.is_absolute() {
                p.to_path_buf()
            } else {
                common_dir.join("objects").join(p)
            };
            canonical_within(&abs, &root_canon, "object alternate")?;
        }
    }

    Ok(RepoGitPaths {
        git_dir,
        common_dir,
    })
}

/// Whether a repo-local config key makes git run a program, read another
/// config, rewrite or proxy URLs, or hand out credentials.
fn is_dangerous_config_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    let Some((section, _)) = k.split_once('.') else {
        return false;
    };
    let var = k.rsplit('.').next().unwrap_or("");
    match section {
        "filter" | "include" | "includeif" | "credential" | "url" | "gpg" | "protocol"
        | "alias" | "uploadpack" | "receivepack" | "http" | "difftool" | "mergetool" | "pager"
        | "sequence" | "trace2" => true,
        "core" => matches!(
            var,
            "fsmonitor"
                | "hookspath"
                | "sshcommand"
                | "pager"
                | "editor"
                | "askpass"
                | "gitproxy"
                | "worktree"
                | "alternaterefscommand"
                | "alternaterefsprefixes"
        ),
        "diff" => k == "diff.external" || matches!(var, "textconv" | "command"),
        "merge" => var == "driver",
        "remote" => matches!(
            var,
            "uploadpack" | "receivepack" | "proxy" | "proxyauthmethod" | "pushurl" | "vcs"
        ),
        "commit" | "push" => var == "gpgsign",
        "tag" => matches!(var, "gpgsign" | "forcesignannotated"),
        "user" => var == "signingkey",
        "submodule" => var == "update",
        _ => false,
    }
}

async fn list_config_keys(file: &Path) -> Result<Vec<String>, NodeError> {
    let file_str = file.to_string_lossy().into_owned();
    let out = run_git(
        git_home(),
        &BTreeMap::new(),
        &[],
        &[
            "config",
            "--file",
            &file_str,
            "--no-includes",
            "--list",
            "--name-only",
            "-z",
        ],
        None,
    )
    .await?;
    if !out.success {
        return Err(refuse(
            out.error_detail(&format!("can't read {}", file.display())),
        ));
    }
    Ok(out.stdout_records())
}

/// Removes every program-running key ([`is_dangerous_config_key`]) from one
/// repo config file. Reading with `--file --no-includes` executes nothing.
/// Fails closed when a key can't be removed.
async fn scrub_config_file(file: &Path) -> Result<(), NodeError> {
    let meta = match std::fs::symlink_metadata(file) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() {
        return Err(refuse(format!(
            "{} is a symlink or not a regular file",
            file.display()
        )));
    }
    let file_str = file.to_string_lossy().into_owned();
    let mut dangerous: Vec<String> = list_config_keys(file)
        .await?
        .into_iter()
        .filter(|k| is_dangerous_config_key(k))
        .collect();
    dangerous.dedup();
    if dangerous.is_empty() {
        return Ok(());
    }
    for key in &dangerous {
        let _ = run_git(
            git_home(),
            &BTreeMap::new(),
            &[],
            &["config", "--file", &file_str, "--unset-all", key],
            None,
        )
        .await?;
    }
    if let Some(left) = list_config_keys(file)
        .await?
        .into_iter()
        .find(|k| is_dangerous_config_key(k))
    {
        return Err(refuse(format!(
            "can't remove {left:?} from {}",
            file.display()
        )));
    }
    tracing::info!(
        config = %file.display(),
        keys = ?dangerous,
        "removed program-running git config keys from an agent-written repository"
    );
    Ok(())
}

/// Makes an agent-written checkout safe for host-side git: verifies its git
/// metadata stays under `root` and scrubs every repo-local config file of
/// program-running keys. Call before any git command in such a checkout.
async fn harden_repo(repo_dir: &Path, root: &Path) -> Result<RepoGitPaths, NodeError> {
    let paths = resolve_repo_git_paths(repo_dir, root)?;
    let mut files = vec![
        paths.common_dir.join("config"),
        paths.common_dir.join("config.worktree"),
    ];
    let wt_config = paths.git_dir.join("config.worktree");
    if !files.contains(&wt_config) {
        files.push(wt_config);
    }
    for file in files {
        scrub_config_file(&file).await?;
    }
    Ok(paths)
}

/// Hardcoded path of the SHA-256-verified `git-lfs` binary installed in
/// `deploy/agent-base/Dockerfile`.
pub const GUEST_GIT_LFS_BIN: &str = "/usr/bin/git-lfs";

/// Well-known trusted system locations searched for a host `git-lfs` binary.
/// Never searches relative directories or agent workspaces.
const TRUSTED_GIT_LFS_PATHS: &[&str] = &[
    "/usr/bin/git-lfs",
    "/usr/local/bin/git-lfs",
    "/opt/homebrew/bin/git-lfs",
    "/run/current-system/sw/bin/git-lfs",
];

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Detects a trusted system-installed `git-lfs` binary on this host.
///
/// Checks well-known system paths first, then absolute `PATH` directories that
/// live under trusted prefixes (`/usr/`, `/opt/`, `/nix/`, or `.nix-profile/`),
/// never trusting relative entries or arbitrary workspace directories.
pub fn detect_verified_git_lfs_binary() -> Option<PathBuf> {
    for raw in TRUSTED_GIT_LFS_PATHS {
        let p = Path::new(raw);
        if is_executable_file(p) {
            return Some(p.to_path_buf());
        }
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        if !dir.is_absolute() {
            continue;
        }
        let s = dir.to_string_lossy();
        let trusted_dir = s.starts_with("/usr/")
            || s.starts_with("/opt/")
            || s.starts_with("/nix/")
            || s.contains("/.nix-profile/");
        if !trusted_dir {
            continue;
        }
        let candidate = dir.join("git-lfs");
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Returns `true` when `.gitattributes` (at repo root or `.git/info/attributes`)
/// declares `filter=lfs`.
pub fn repo_uses_lfs_attributes(repo_dir: &Path) -> bool {
    for rel in [".gitattributes", ".git/info/attributes"] {
        let p = repo_dir.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&p)
            && raw.lines().any(|line| {
                let trimmed = line.trim();
                !trimmed.starts_with('#')
                    && trimmed
                        .split_whitespace()
                        .skip(1)
                        .any(|attr| attr == "filter=lfs")
            })
        {
            return true;
        }
    }
    false
}

/// Appends trusted system-only `filter.lfs.*` entries (and optional `lfs.url`)
/// to `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_*` / `GIT_CONFIG_VALUE_*` in `env`.
///
/// Because `GIT_CONFIG_*` environment variables take highest precedence in Git
/// and [`scrub_config_file`] removes untrusted `filter.*` keys from
/// `.git/config`, this activates Git LFS solely via the verified `git_lfs_bin`
/// without ever trusting repository config.
pub fn inject_trusted_lfs_git_config_env(
    env: &mut HashMap<String, String>,
    git_lfs_bin: &Path,
    lfs_url: Option<&str>,
) {
    let entries = trusted_lfs_git_config_entries(git_lfs_bin, lfs_url);
    let mut idx = parse_git_config_count(env.get("GIT_CONFIG_COUNT").map(String::as_str));
    for (k, v) in entries {
        env.insert(format!("GIT_CONFIG_KEY_{idx}"), k.to_string());
        env.insert(format!("GIT_CONFIG_VALUE_{idx}"), v);
        idx += 1;
    }
    env.insert("GIT_CONFIG_COUNT".to_string(), idx.to_string());
}

/// Same as [`inject_trusted_lfs_git_config_env`] for `BTreeMap` launch maps.
pub fn inject_trusted_lfs_git_config_btree(
    env: &mut std::collections::BTreeMap<String, String>,
    git_lfs_bin: &Path,
    lfs_url: Option<&str>,
) {
    let entries = trusted_lfs_git_config_entries(git_lfs_bin, lfs_url);
    let mut idx = parse_git_config_count(env.get("GIT_CONFIG_COUNT").map(String::as_str));
    for (k, v) in entries {
        env.insert(format!("GIT_CONFIG_KEY_{idx}"), k.to_string());
        env.insert(format!("GIT_CONFIG_VALUE_{idx}"), v);
        idx += 1;
    }
    env.insert("GIT_CONFIG_COUNT".to_string(), idx.to_string());
}

fn parse_git_config_count(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.parse::<isize>().ok())
        .filter(|&n| n > 0)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
}

fn trusted_lfs_git_config_entries(
    git_lfs_bin: &Path,
    lfs_url: Option<&str>,
) -> Vec<(&'static str, String)> {
    let bin = git_lfs_bin.to_string_lossy();
    let mut entries = vec![
        ("filter.lfs.process", format!("{bin} filter-process")),
        ("filter.lfs.clean", format!("{bin} clean -- %f")),
        ("filter.lfs.smudge", format!("{bin} smudge -- %f")),
        ("filter.lfs.required", "true".to_string()),
    ];
    if let Some(url) = lfs_url.map(str::trim).filter(|u| !u.is_empty()) {
        entries.push(("lfs.url", url.to_string()));
    }
    entries
}

/// Whether the agent-written checkout at `dir` (under `root`) holds work no
/// remote has: uncommitted or untracked files, a stash, commits with no
/// `origin` to push them to, or commits on HEAD or a branch that neither a
/// remote-tracking ref nor one of `trusted` (commits known to be pushed)
/// reaches. A checkout with no commits and a clean status holds nothing.
pub(crate) async fn checkout_has_unsaved_work(
    dir: &Path,
    root: &Path,
    trusted: &[String],
) -> Result<bool, NodeError> {
    harden_repo(dir, root).await?;
    let status = git_in(
        dir,
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )
    .await?;
    if !status.success {
        return Err(NodeError::Protocol(
            status.error_detail("git status failed"),
        ));
    }
    if !status.stdout_trimmed().is_empty() {
        return Ok(true);
    }
    if !git_in(dir, &["rev-parse", "-q", "--verify", "HEAD"])
        .await?
        .success
    {
        return Ok(false);
    }
    if !git_in(dir, &["remote", "get-url", "origin"]).await?.success {
        return Ok(true);
    }
    let mut known = Vec::new();
    for sha in trusted.iter().filter(|s| is_full_commit_sha(s)) {
        // An unknown sha would fail the whole rev-list.
        let probe = format!("{sha}^{{commit}}");
        if git_in(dir, &["cat-file", "-e", &probe]).await?.success {
            known.push(sha.as_str());
        }
    }
    let mut rev_list = vec!["rev-list", "-1", "HEAD", "--branches", "--not", "--remotes"];
    rev_list.extend(known);
    let commits = git_in(dir, &rev_list).await?;
    if !commits.success {
        return Err(NodeError::Protocol(
            commits.error_detail("git rev-list failed"),
        ));
    }
    if !commits.stdout_trimmed().is_empty() {
        return Ok(true);
    }
    let stash = git_in(dir, &["stash", "list"]).await?;
    if !stash.success {
        return Err(NodeError::Protocol(
            stash.error_detail("git stash list failed"),
        ));
    }
    Ok(!stash.stdout_trimmed().is_empty())
}

/// Runs a credential-less git command in `dir`.
async fn git_in(dir: &Path, args: &[&str]) -> Result<GitCmdOutput, NodeError> {
    run_git(dir, &BTreeMap::new(), &[], args, None).await
}

fn is_full_commit_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---------------------------------------------------------------------------
// Remote URLs: validation and pinning.
// ---------------------------------------------------------------------------

/// Origin URLs the control plane gave per checkout (canonical path), and the
/// commits fetched from it at checkout time. Held in node memory, where the
/// agent can't reach them.
#[derive(Debug, Clone, Default)]
struct PinnedCheckout {
    origin_url: String,
    trusted_commits: Vec<String>,
    /// Set when a host-mode SSH clone fell back to GitHub HTTPS so later turns
    /// keep HTTPS instead of flipping `origin` back to an unusable SSH remote.
    ssh_fallback: bool,
}

static PINNED_CHECKOUTS: LazyLock<Mutex<HashMap<PathBuf, PinnedCheckout>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn pin_key(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

fn pinned_checkout(dir: &Path) -> Option<PinnedCheckout> {
    PINNED_CHECKOUTS
        .lock()
        .ok()
        .and_then(|m| m.get(&pin_key(dir)).cloned())
}

fn record_pinned_checkout(
    dir: &Path,
    origin_url: &str,
    trusted_commits: Vec<String>,
    ssh_fallback: bool,
) {
    if let Ok(mut m) = PINNED_CHECKOUTS.lock() {
        m.insert(
            pin_key(dir),
            PinnedCheckout {
                origin_url: origin_url.to_string(),
                trusted_commits,
                ssh_fallback,
            },
        );
    }
}

fn parse_github_owner_repo(rest: &str) -> Option<(&str, &str)> {
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, repo) = rest.split_once('/')?;
    if owner.is_empty()
        || repo.is_empty()
        || repo.contains('/')
        || owner.starts_with('-')
        || repo.starts_with('-')
        || owner == "."
        || owner == ".."
        || repo == "."
        || repo == ".."
    {
        return None;
    }
    let valid = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    };
    if !valid(owner) || !valid(repo) {
        return None;
    }
    Some((owner, repo))
}

/// Rewrites a `https://github.com/<owner>/<repo>[.git]` URL to its SSH form
/// (`git@github.com:<owner>/<repo>.git`). Returns `None` for non-GitHub URLs,
/// already-SSH URLs, or URLs with extra path segments or unsafe characters.
#[must_use]
pub fn github_https_to_ssh(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let prefix_len = "https://github.com/".len();
    let head = trimmed.get(..prefix_len)?;
    if !head.eq_ignore_ascii_case("https://github.com/") {
        return None;
    }
    let rest = trimmed.get(prefix_len..)?;
    let (owner, repo) = parse_github_owner_repo(rest)?;
    Some(format!("git@github.com:{owner}/{repo}.git"))
}

/// Rewrites a `git@github.com:<owner>/<repo>[.git]` URL to its HTTPS form
/// (`https://github.com/<owner>/<repo>.git`). Used for graceful fallback when
/// host SSH is unreachable or unauthorized and a GitHub HTTPS token is available.
#[must_use]
pub fn github_ssh_to_https(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let prefix_len = "git@github.com:".len();
    let head = trimmed.get(..prefix_len)?;
    if !head.eq_ignore_ascii_case("git@github.com:") {
        return None;
    }
    let rest = trimmed.get(prefix_len..)?;
    let (owner, repo) = parse_github_owner_repo(rest)?;
    Some(format!("https://github.com/{owner}/{repo}.git"))
}

fn same_github_repo_or_url(a: &str, b: &str) -> bool {
    a == b
        || github_https_to_ssh(a).is_some_and(|s| s.eq_ignore_ascii_case(b))
        || github_https_to_ssh(b).is_some_and(|s| s.eq_ignore_ascii_case(a))
}

/// Whether the host environment has local SSH configuration (a turn-supplied
/// `GIT_SSH_COMMAND`, a live `SSH_AUTH_SOCK`, or `~/.ssh/config` / standard
/// OpenSSH private keys under `home`).
#[must_use]
pub fn host_ssh_configured(
    cred_env: &BTreeMap<String, String>,
    home: Option<&Path>,
    ssh_auth_sock: Option<&OsStr>,
) -> bool {
    if cred_env
        .get("GIT_SSH_COMMAND")
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    if ssh_auth_sock.is_some_and(|v| !v.is_empty()) {
        return true;
    }
    let Some(home) = home else {
        return false;
    };
    let ssh_dir = home.join(".ssh");
    const CANDIDATES: &[&str] = &[
        "config",
        "id_ed25519",
        "id_rsa",
        "id_ecdsa",
        "id_ed25519_sk",
        "id_ecdsa_sk",
    ];
    CANDIDATES.iter().any(|name| ssh_dir.join(name).exists())
}

/// Rewrites GitHub HTTPS checkout URLs to SSH when running in host mode with
/// local SSH configured, leaving non-GitHub, local, and non-host checkouts intact.
#[must_use]
pub fn resolve_host_repo_checkouts(
    repos: &[RepoCheckoutSpec],
    prefer_ssh: bool,
) -> Vec<RepoCheckoutSpec> {
    if !prefer_ssh {
        return repos.to_vec();
    }
    repos
        .iter()
        .map(|repo| {
            let mut cloned = repo.clone();
            if let Some(ssh) = github_https_to_ssh(&repo.clone_url) {
                cloned.clone_url = ssh;
            }
            cloned
        })
        .collect()
}

/// Accepts only `https://`, `ssh://` and scp-like `[user@]host:path` remotes
/// (tests may also use absolute local paths). Rejects `ext::`, `fd::`,
/// `file://`, plain `http://`, option-like values and control characters.
pub fn validate_remote_url(raw: &str) -> Result<(), NodeError> {
    let url = raw.trim();
    let bad = |why: &str| NodeError::InvalidInput(format!("unsupported git remote URL: {why}"));
    if url.is_empty() {
        return Err(bad("empty"));
    }
    if url.starts_with('-') {
        return Err(bad("starts with '-'"));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad("contains whitespace or control characters"));
    }
    let lower = url.to_ascii_lowercase();
    for scheme in ["https://", "ssh://"] {
        if let Some(rest) = lower.strip_prefix(scheme) {
            let host = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
            let host = host.split('/').next().unwrap_or("");
            if host.is_empty() || host.starts_with('-') {
                return Err(bad("missing or option-like host"));
            }
            return Ok(());
        }
    }
    if cfg!(test) && url.starts_with('/') {
        return Ok(());
    }
    if lower.contains("://") {
        return Err(bad("only https:// and ssh remotes are allowed"));
    }
    // scp-like `[user@]host:path`.
    if let Some((before, path)) = url.split_once(':') {
        let host = before.rsplit_once('@').map_or(before, |(_, h)| h);
        let host_ok = !host.is_empty()
            && !host.starts_with('-')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
        let user_ok = before
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@'));
        if host_ok
            && user_ok
            && !path.is_empty()
            && !path.starts_with(':')
            && !path.starts_with('-')
        {
            return Ok(());
        }
    }
    Err(bad("only https:// and ssh remotes are allowed"))
}

/// Points `origin` at the URL the control plane gave for this checkout (or,
/// when the node has no record, its current URL once validated), so an
/// agent-edited `remote.origin.url` can never redirect a credentialed fetch
/// or push. Returns the URL, or `None` when there is no origin.
async fn enforce_origin_url(
    repo_dir: &Path,
    cred_env: &BTreeMap<String, String>,
) -> Result<Option<String>, NodeError> {
    let current = run_git(
        repo_dir,
        cred_env,
        &[],
        &["config", "--local", "--get-all", "remote.origin.url"],
        None,
    )
    .await?;
    let current_urls: Vec<String> = String::from_utf8_lossy(&current.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let url = match pinned_checkout(repo_dir) {
        Some(pin) => pin.origin_url,
        None => match current_urls.as_slice() {
            [] => return Ok(None),
            [only] => only.clone(),
            _ => {
                return Err(refuse("origin has more than one URL"));
            }
        },
    };
    validate_remote_url(&url)?;
    if current_urls.as_slice() != std::slice::from_ref(&url) {
        let _ = run_git(
            repo_dir,
            cred_env,
            &[],
            &["config", "--local", "--unset-all", "remote.origin.url"],
            None,
        )
        .await?;
        let set = run_git(
            repo_dir,
            cred_env,
            &[],
            &["config", "--local", "remote.origin.url", &url],
            None,
        )
        .await?;
        if !set.success {
            return Err(NodeError::Protocol(
                set.error_detail("git config remote.origin.url failed"),
            ));
        }
        if current_urls.is_empty() {
            // As `git remote add origin` would.
            let has_fetch = run_git(
                repo_dir,
                cred_env,
                &[],
                &["config", "--local", "--get", "remote.origin.fetch"],
                None,
            )
            .await?
            .success;
            if !has_fetch {
                let _ = run_git(
                    repo_dir,
                    cred_env,
                    &[],
                    &[
                        "config",
                        "--local",
                        "remote.origin.fetch",
                        "+refs/heads/*:refs/remotes/origin/*",
                    ],
                    None,
                )
                .await?;
            }
        }
    }
    Ok(Some(url))
}

// ---------------------------------------------------------------------------
// Credential files in the index and in history.
// ---------------------------------------------------------------------------

/// One `git diff --cached --raw -z --no-renames` entry.
#[derive(Debug, Clone)]
struct StagedChange {
    new_mode: String,
    new_sha: String,
    status: String,
    path: String,
}

async fn staged_changes(
    dir: &Path,
    cred_env: &BTreeMap<String, String>,
    index_env: &[(&str, &OsStr)],
) -> Result<Vec<StagedChange>, NodeError> {
    let out = run_git(
        dir,
        cred_env,
        index_env,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-abbrev",
        ],
        None,
    )
    .await?;
    if !out.success {
        return Err(NodeError::Protocol(
            out.error_detail("git diff --cached --raw failed"),
        ));
    }
    let mut changes = Vec::new();
    let mut toks = out.stdout.split(|b| *b == 0);
    while let Some(meta) = toks.next() {
        let meta = String::from_utf8_lossy(meta);
        let meta = meta.trim_matches('\n');
        if !meta.starts_with(':') {
            continue;
        }
        let Some(path) = toks.next() else { break };
        let fields: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        if fields.len() < 5 {
            continue;
        }
        changes.push(StagedChange {
            new_mode: fields[1].to_string(),
            new_sha: fields[3].to_string(),
            status: fields[4].to_string(),
            path: String::from_utf8_lossy(path).into_owned(),
        });
    }
    Ok(changes)
}

/// Resolves `target` (a symlink's text) relative to `link_rel`'s directory,
/// lexically; `None` when it is absolute or climbs above the repository root.
fn resolve_link_target(link_rel: &str, target: &str) -> Option<String> {
    if target.is_empty() || Path::new(target).is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = link_rel
        .split('/')
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    parts.pop();
    for comp in Path::new(target).components() {
        match comp {
            Component::Normal(c) => parts.push(c.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

/// Whether a staged symlink must not be recorded: its target is absolute,
/// leaves the repository, or resolves (lexically or on disk) to a credential file.
fn symlink_is_unsafe(repo_dir: &Path, link_rel: &str, target: Option<&str>) -> bool {
    let Some(resolved) =
        target.and_then(|t| resolve_link_target(link_rel, t.trim_end_matches('\n')))
    else {
        return true;
    };
    if is_login_file(&resolved) {
        return true;
    }
    if let (Ok(root), Ok(real)) = (
        std::fs::canonicalize(repo_dir),
        std::fs::canonicalize(repo_dir.join(link_rel)),
    ) {
        match real.strip_prefix(&root) {
            Ok(rel) => {
                if is_login_file(&rel.to_string_lossy()) {
                    return true;
                }
            }
            Err(_) => return true,
        }
    }
    false
}

async fn drop_from_index(
    dir: &Path,
    cred_env: &BTreeMap<String, String>,
    index_env: &[(&str, &OsStr)],
    has_head: bool,
    paths: &[String],
) -> Result<(), NodeError> {
    let literal = OsString::from("1");
    let mut env: Vec<(&str, &OsStr)> = index_env.to_vec();
    env.push(("GIT_LITERAL_PATHSPECS", literal.as_os_str()));
    for chunk in paths.chunks(200) {
        let mut args: Vec<&str> = if has_head {
            vec!["reset", "-q", "HEAD", "--"]
        } else {
            vec!["rm", "--cached", "-r", "-f", "-q", "--ignore-unmatch", "--"]
        };
        args.extend(chunk.iter().map(String::as_str));
        let out = run_git(dir, cred_env, &env, &args, None).await?;
        if !out.success {
            return Err(NodeError::Protocol(
                out.error_detail("dropping credential files from the index failed"),
            ));
        }
    }
    Ok(())
}

/// Drops every staged credential file (at any depth, see [`is_login_file`])
/// and every unsafe symlink ([`symlink_is_unsafe`]) from the index named by
/// `index_env`: a tracked one goes back to its `HEAD` entry, an untracked
/// one leaves the index. Fails closed if a credential file is still staged
/// afterwards. Returns the dropped paths.
async fn scrub_index(
    dir: &Path,
    cred_env: &BTreeMap<String, String>,
    index_env: &[(&str, &OsStr)],
    has_head: bool,
) -> Result<Vec<String>, NodeError> {
    let mut dropped = Vec::new();
    for change in staged_changes(dir, cred_env, index_env).await? {
        if is_login_file(&change.path) {
            dropped.push(change.path);
            continue;
        }
        if change.new_mode == "120000" && !change.status.starts_with('D') {
            let blob = run_git(
                dir,
                cred_env,
                &[],
                &["cat-file", "blob", &change.new_sha],
                None,
            )
            .await?;
            let target = blob
                .success
                .then(|| String::from_utf8_lossy(&blob.stdout).into_owned());
            if symlink_is_unsafe(dir, &change.path, target.as_deref()) {
                dropped.push(change.path);
            }
        }
    }
    if !dropped.is_empty() {
        drop_from_index(dir, cred_env, index_env, has_head, &dropped).await?;
    }
    if let Some(left) = staged_changes(dir, cred_env, index_env)
        .await?
        .into_iter()
        .find(|c| is_login_file(&c.path))
    {
        return Err(NodeError::Protocol(format!(
            "credential file {} is still staged after scrubbing the index",
            left.path
        )));
    }
    Ok(dropped)
}

/// Commits a push can't add anything to: the remote's branch, tag and Vesper
/// checkpoint tips (`git ls-remote origin`, so a forged local
/// `refs/remotes/*` counts for nothing) plus what was fetched from the
/// pinned origin at checkout time, limited to commits present locally.
async fn trusted_pushed_commits(dir: &Path, cred_env: &BTreeMap<String, String>) -> Vec<String> {
    let mut candidates: Vec<String> = pinned_checkout(dir)
        .map(|p| p.trusted_commits)
        .unwrap_or_default();
    if let Ok(out) = run_git(dir, cred_env, &[], &["ls-remote", "origin"], None).await
        && out.success
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some((sha, name)) = line.split_once('\t')
                && (name.starts_with("refs/heads/")
                    || name.starts_with("refs/tags/")
                    || name.starts_with("refs/vesper/"))
            {
                candidates.push(sha.trim().to_string());
            }
        }
    }
    candidates.retain(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit()));
    candidates.sort();
    candidates.dedup();
    if candidates.is_empty() {
        return Vec::new();
    }
    let input = candidates.join("\n") + "\n";
    let Ok(out) = run_git_input(
        dir,
        cred_env,
        &[],
        &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
        None,
        Some(input.as_bytes()),
    )
    .await
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (sha, kind) = line.split_once(' ')?;
            matches!(kind.trim(), "commit" | "tag").then(|| sha.to_string())
        })
        .collect()
}

/// Credential files (see [`is_login_file`]) added or modified by any commit
/// reachable from `tip` and not from `trusted` (all of `tip`'s history when
/// `trusted` is empty). Merges are checked with a combined diff, so a file
/// an evil merge adds is caught.
async fn login_files_in_history(
    dir: &Path,
    cred_env: &BTreeMap<String, String>,
    tip: &str,
    trusted: &[String],
) -> Result<Vec<String>, NodeError> {
    let input: String = trusted.iter().map(|s| format!("^{s}\n")).collect();
    let out = run_git_input(
        dir,
        cred_env,
        &[],
        &[
            "log",
            "--format=",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=d",
            "-c",
            tip,
            "--stdin",
        ],
        None,
        Some(input.as_bytes()),
    )
    .await?;
    if !out.success {
        return Err(NodeError::Protocol(
            out.error_detail("git log for the credential-file check failed"),
        ));
    }
    let mut found: Vec<String> = out
        .stdout_records()
        .into_iter()
        .flat_map(|rec| rec.split('\n').map(str::to_string).collect::<Vec<_>>())
        .filter(|p| is_login_file(p))
        .collect();
    found.sort();
    found.dedup();
    Ok(found)
}

fn login_history_error(action: &str, paths: &[String]) -> String {
    format!(
        "{action}: commits not yet on the remote add a harness login file ({}); remove it from history",
        paths.join(", ")
    )
}

/// Writes the advisory `info/exclude` patterns (Vesper scratch, rule files
/// and every credential file pattern) for an already-hardened checkout. The
/// file is written directly (no git runs) and never through a symlink.
/// `extra` are the turn's own generated paths (its skill files), from
/// [`SKILLS_EXCLUDE_LIST`].
fn write_exclude_patterns(paths: &RepoGitPaths, extra: &[String]) {
    let info_dir = paths.common_dir.join("info");
    match std::fs::symlink_metadata(&info_dir) {
        Ok(m) if !m.is_dir() => return,
        Ok(_) => {}
        Err(_) => {
            if std::fs::create_dir_all(&info_dir).is_err() {
                return;
            }
        }
    }
    let exclude_path = info_dir.join("exclude");
    let existing = match std::fs::symlink_metadata(&exclude_path) {
        Ok(m) if !m.is_file() => return,
        Ok(_) => std::fs::read_to_string(&exclude_path).unwrap_or_default(),
        Err(_) => String::new(),
    };
    let mut updated = existing.clone();
    // `/.agents/rules/vesper-*.md`: the per-turn rule files the turn writes
    // at the checkout root (`turn_compiler::build_rules_files`). Harness
    // login files are listed anchored and by `**/` pattern, so the agent's
    // own `git add -A` skips them wherever a symlink puts them.
    let patterns = [".vesper-run/", ".lazyagents/", "/.agents/rules/vesper-*.md"]
        .into_iter()
        .map(str::to_string)
        .chain(HARNESS_LOGIN_FILES.iter().map(|path| format!("/{path}")))
        .chain(LOGIN_EXCLUDE_PATTERNS.iter().map(|p| (*p).to_string()))
        .chain(extra.iter().cloned());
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
        // Replace via a temp file + rename so a hard link or a symlink swapped
        // in after the check is never written through.
        let tmp = info_dir.join(format!(".exclude-{}", Uuid::new_v4()));
        if std::fs::write(&tmp, updated.as_bytes()).is_ok()
            && std::fs::rename(&tmp, &exclude_path).is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// Lists the Vesper scratch dirs, rule files and every credential-file
/// pattern in `repo_dir`'s `info/exclude`. Skipped (silently) when the
/// checkout's git metadata is unsafe.
pub(crate) async fn ensure_local_exclude_patterns(
    repo_dir: &Path,
    _cred_env: &BTreeMap<String, String>,
) {
    let extra = generated_exclude_list(repo_dir).await;
    if let Ok(paths) = resolve_repo_git_paths(repo_dir, repo_dir) {
        write_exclude_patterns(&paths, &extra);
    }
}

/// Where a compiled turn lists the paths it generated in the checkout (its
/// skill files), one anchored pattern per line. The microVM's turn wrapper
/// reads the same file.
pub(crate) const SKILLS_EXCLUDE_LIST: &str = vesper_harness::skills::SKILLS_EXCLUDE_FILE;

/// The anchored patterns in `repo_dir`'s [`SKILLS_EXCLUDE_LIST`]; only lines
/// that are plain anchored paths (no `!` negation, no `..`), so a stray line
/// can't unignore anything.
async fn generated_exclude_list(repo_dir: &Path) -> Vec<String> {
    let path = repo_dir.join(SKILLS_EXCLUDE_LIST);
    let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return Vec::new();
    }
    let Ok(body) = tokio::fs::read_to_string(&path).await else {
        return Vec::new();
    };
    body.lines()
        .map(str::trim)
        .filter(|l| l.len() > 1 && l.starts_with('/') && !l.contains(".."))
        .map(str::to_string)
        .collect()
}

/// The per-worktree index file, refusing a symlink (it is copied and restored).
fn git_index_path(paths: &RepoGitPaths) -> Result<PathBuf, NodeError> {
    let index = paths.git_dir.join("index");
    match std::fs::symlink_metadata(&index) {
        Ok(m) if !m.is_file() => Err(refuse("the git index is a symlink or not a regular file")),
        _ => Ok(index),
    }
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

/// The ref a fresh checkout switches to: the requested ref, else the repo's
/// configured default branch.
fn desired_checkout_ref(repo: &RepoCheckoutSpec) -> Option<&str> {
    repo.checkout_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            repo.default_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

/// The branch `refs/remotes/origin/HEAD` points at, if it is set.
async fn origin_head_branch(
    target_dir: &Path,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<Option<String>, NodeError> {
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
    if !sym.success {
        return Ok(None);
    }
    Ok(sym
        .stdout_trimmed()
        .strip_prefix("origin/")
        .filter(|b| !b.is_empty() && *b != "HEAD")
        .map(str::to_owned))
}

async fn checkout_initial_ref(
    target_dir: &Path,
    repo: &RepoCheckoutSpec,
    remote_is_empty: bool,
    hydrate_from_checkpoint: bool,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<(), NodeError> {
    let desired_ref = desired_checkout_ref(repo);

    if remote_is_empty {
        if let Some(desired) = desired_ref {
            validate_git_ref_arg("checkout_ref", desired)?;
            let branch = desired.strip_prefix("refs/heads/").unwrap_or(desired);
            if !branch.is_empty() {
                let target_ref = format!("refs/heads/{branch}");
                let _ = run_git(
                    target_dir,
                    cred_env,
                    &[],
                    &["symbolic-ref", "HEAD", &target_ref],
                    Some(cancel),
                )
                .await?;
            }
        }
        return Ok(());
    }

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
    // `master`, or first fetched remote branch). The initial fetch usually set
    // `origin/HEAD` already; asking the remote again is another round trip.
    let mut chosen_branch = origin_head_branch(target_dir, cred_env, cancel).await?;
    if chosen_branch.is_none() {
        let _ = run_git(
            target_dir,
            cred_env,
            &[],
            &["remote", "set-head", "origin", "--auto"],
            Some(cancel),
        )
        .await;
        chosen_branch = origin_head_branch(target_dir, cred_env, cancel).await?;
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
        let mut legacy_hidden_ok = false;
        if let Some(legacy_rest) = cp_suffix.strip_prefix("vesper-checkpoint/")
            && !legacy_rest.is_empty()
        {
            let legacy_hidden_spec =
                format!("+refs/vesper/checkpoints/{legacy_rest}:{local_cp_ref}");
            let legacy_hidden = run_git(
                target_dir,
                cred_env,
                &[],
                &["fetch", "--depth=50", "origin", &legacy_hidden_spec],
                Some(cancel),
            )
            .await?;
            legacy_hidden_ok = legacy_hidden.success;
        }
        if legacy_hidden_ok {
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

/// What `git ls-remote --symref origin HEAD [refs/heads/<wanted>]` reported.
#[derive(Debug, Default, PartialEq, Eq)]
struct RemoteHeads {
    /// The branch the remote's `HEAD` points at.
    default_branch: Option<String>,
    /// Whether the wanted branch exists on the remote.
    has_wanted: bool,
}

fn parse_remote_heads(ls_remote: &str, wanted: Option<&str>) -> RemoteHeads {
    let wanted_ref = wanted.map(|b| format!("refs/heads/{b}"));
    let mut heads = RemoteHeads::default();
    for line in ls_remote.lines() {
        let Some((left, name)) = line.split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if let Some(target) = left.strip_prefix("ref: ") {
            if name == "HEAD" {
                heads.default_branch = target
                    .trim()
                    .strip_prefix("refs/heads/")
                    .filter(|b| !b.is_empty() && !b.starts_with('-'))
                    .map(str::to_owned);
            }
        } else if wanted_ref.as_deref() == Some(name) {
            heads.has_wanted = true;
        }
    }
    heads
}

/// Fetches what a first turn checks out: the remote's default branch and the
/// wanted branch, 50 commits deep, and points `origin/HEAD` at the default.
///
/// Fetching every branch made a first turn on a repository with a few
/// hundred branches spend ~35 s here, against ~7 s for one. The checkout
/// keeps the default fetch refspec, so a later `git fetch origin` still
/// brings the rest. A remote whose `HEAD` can't be read (an empty one, or a
/// server that doesn't advertise it) gets [`fetch_all_origin`] as before.
async fn fetch_initial_origin(
    target_dir: &Path,
    wanted_branch: Option<&str>,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<Result<bool, GitCmdOutput>, NodeError> {
    let wanted = wanted_branch
        .map(str::trim)
        .map(|b| b.strip_prefix("refs/heads/").unwrap_or(b))
        .filter(|b| !b.is_empty() && !b.starts_with('-'));
    let wanted_ref = wanted.map(|b| format!("refs/heads/{b}"));
    let mut ls_args = vec!["ls-remote", "--symref", "origin", "HEAD"];
    ls_args.extend(wanted_ref.as_deref());
    let ls = run_git(target_dir, cred_env, &[], &ls_args, Some(cancel)).await?;
    if !ls.success {
        return Ok(Err(ls));
    }
    let heads = parse_remote_heads(&ls.stdout_trimmed(), wanted);
    let Some(default) = heads.default_branch else {
        return fetch_all_origin(target_dir, cred_env, cancel).await;
    };
    let tracking = |b: &str| format!("+refs/heads/{b}:refs/remotes/origin/{b}");
    let mut refspecs = vec![tracking(&default)];
    if heads.has_wanted
        && let Some(w) = wanted.filter(|w| *w != default)
    {
        refspecs.push(tracking(w));
    }
    let mut fetch_args = vec!["fetch", "--depth=50", "origin"];
    fetch_args.extend(refspecs.iter().map(String::as_str));
    let fetch_out = run_git(target_dir, cred_env, &[], &fetch_args, Some(cancel)).await?;
    if !fetch_out.success {
        return Ok(Err(fetch_out));
    }
    // A refspec fetch doesn't create `origin/HEAD`, and agents branch from
    // and merge it.
    let head_target = format!("refs/remotes/origin/{default}");
    let set_head = run_git(
        target_dir,
        cred_env,
        &[],
        &["symbolic-ref", "refs/remotes/origin/HEAD", &head_target],
        Some(cancel),
    )
    .await?;
    if !set_head.success {
        tracing::warn!(
            dir = %target_dir.display(),
            detail = %set_head.error_detail("git symbolic-ref origin/HEAD failed"),
            "initial checkout left origin/HEAD unset"
        );
    }
    Ok(Ok(false))
}

/// Runs `git fetch --depth=50 origin` and probes `ls-remote --heads --tags` on
/// failure to distinguish a genuinely empty remote (which makes shallow fetch
/// exit 1 with no output) from a real fetch error, without falling back to an
/// unbounded full fetch on non-empty remotes.
async fn fetch_all_origin(
    target_dir: &Path,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<Result<bool, GitCmdOutput>, NodeError> {
    let fetch_out = run_git(
        target_dir,
        cred_env,
        &[],
        &["fetch", "--depth=50", "origin"],
        Some(cancel),
    )
    .await?;
    if fetch_out.success {
        return Ok(Ok(false));
    }
    let ls_out = run_git(
        target_dir,
        cred_env,
        &[],
        &["ls-remote", "--heads", "--tags", "origin"],
        Some(cancel),
    )
    .await?;
    if ls_out.success && ls_out.stdout_trimmed().is_empty() {
        return Ok(Ok(true));
    }
    Ok(Err(fetch_out))
}

#[allow(clippy::too_many_arguments)]
async fn initialize_repo_checkout(
    target_dir: &Path,
    git_marker: &Path,
    repo: &RepoCheckoutSpec,
    clone_url: &str,
    hydrate_from_checkpoint: bool,
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<(String, bool), NodeError> {
    // Arm rollback before `git init` so any error or cancellation removes the
    // half-initialized `.git` directory instead of letting the next turn treat
    // `target_dir` as already cloned and silently skip the initial fetch.
    let mut rollback = GitDirRollback(Some(git_marker.to_path_buf()));

    // Use `git init` + `git remote add origin` + `git fetch --depth=50 origin`
    // + `git checkout -f` so checkouts into non-empty directories (e.g.
    // `target_dir == "."` already holding `.vesper-run` or rules files)
    // succeed cleanly without `git clone` failing on non-empty target!
    let init_out = run_git(target_dir, cred_env, &[], &["init"], Some(cancel)).await?;
    if !init_out.success {
        return Err(NodeError::Protocol(
            init_out.error_detail("git init failed"),
        ));
    }

    let add_remote = run_git(
        target_dir,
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

    let mut effective_url = clone_url.to_string();
    let mut used_ssh_fallback = false;
    let wanted_branch = desired_checkout_ref(repo);
    let mut fetch_result =
        fetch_initial_origin(target_dir, wanted_branch, cred_env, cancel).await?;
    let has_explicit_ssh = cred_env
        .get("GIT_SSH_COMMAND")
        .is_some_and(|v| !v.trim().is_empty());
    if fetch_result.is_err()
        && !has_explicit_ssh
        && has_github_token(cred_env)
        && let Some(https_fallback) = github_ssh_to_https(clone_url)
    {
        tracing::warn!(
            ssh_url = %clone_url,
            https_url = %https_fallback,
            "host SSH fetch failed; falling back to GitHub HTTPS token"
        );
        let set_fallback = run_git(
            target_dir,
            cred_env,
            &[],
            &["remote", "set-url", "origin", &https_fallback],
            Some(cancel),
        )
        .await?;
        if set_fallback.success {
            effective_url = https_fallback;
            used_ssh_fallback = true;
            fetch_result =
                fetch_initial_origin(target_dir, wanted_branch, cred_env, cancel).await?;
        }
    }
    let remote_is_empty = match fetch_result {
        Ok(empty) => empty,
        Err(fetch_out) => {
            return Err(NodeError::Protocol(
                fetch_out.error_detail("git fetch --depth=50 origin failed"),
            ));
        }
    };

    checkout_initial_ref(
        target_dir,
        repo,
        remote_is_empty,
        hydrate_from_checkpoint,
        cred_env,
        cancel,
    )
    .await?;

    rollback.disarm();
    Ok((effective_url, used_ssh_fallback))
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

    let any_repo_checkpoint = repos.iter().any(|r| {
        r.checkpoint_branch
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    });

    for repo in repos {
        if cancel.is_cancelled() {
            return Err(NodeError::Cancelled);
        }

        let target_dir = resolve_repo_target_dir(workspace_dir, &repo.target_dir)?;
        if fs::symlink_metadata(&target_dir)
            .await
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(refuse(format!(
                "checkout directory {} is a symlink",
                target_dir.display()
            )));
        }
        fs::create_dir_all(&target_dir).await?;
        // A symlinked target dir (from an earlier turn) must not move the
        // checkout, and the git commands below, outside the workspace.
        let workspace_canon = std::fs::canonicalize(workspace_dir)?;
        canonical_within(&target_dir, &workspace_canon, "checkout directory")?;

        let clone_url = repo.clone_url.trim();
        let mut effective_url = clone_url.to_string();
        let mut used_ssh_fallback = false;
        let git_marker = target_dir.join(".git");
        let has_git = fs::symlink_metadata(&git_marker).await.is_ok();
        let mut fetched_fresh = false;

        if !has_git {
            if clone_url.is_empty() {
                return Err(NodeError::InvalidInput(format!(
                    "repo_checkouts entry {:?} has empty clone_url",
                    repo.name
                )));
            }
            validate_remote_url(clone_url)?;

            let (resolved_url, fell_back) = initialize_repo_checkout(
                &target_dir,
                &git_marker,
                repo,
                clone_url,
                hydrate_from_checkpoint,
                cred_env,
                cancel,
            )
            .await?;
            effective_url = resolved_url;
            used_ssh_fallback = fell_back;
            record_pinned_checkout(&target_dir, &effective_url, Vec::new(), used_ssh_fallback);
            fetched_fresh = true;
        } else {
            // An existing checkout was written by an earlier turn's agent:
            // check and scrub it before running any git in it.
            harden_repo(&target_dir, &target_dir).await?;
            if !clone_url.is_empty() {
                validate_remote_url(clone_url)?;
                let existing_pin = pinned_checkout(&target_dir);
                if let Some(pin) = existing_pin.as_ref()
                    && pin.ssh_fallback
                    && github_ssh_to_https(clone_url)
                        .is_some_and(|h| h.eq_ignore_ascii_case(&pin.origin_url))
                {
                    effective_url = pin.origin_url.clone();
                    used_ssh_fallback = true;
                } else {
                    let trusted = existing_pin
                        .filter(|p| same_github_repo_or_url(&p.origin_url, clone_url))
                        .map(|p| p.trusted_commits)
                        .unwrap_or_default();
                    record_pinned_checkout(&target_dir, clone_url, trusted, false);
                }
            }
            enforce_origin_url(&target_dir, cred_env).await?;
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

        let mut hydrated = false;
        if hydrate_from_checkpoint {
            let cp_branch = repo
                .checkpoint_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    (!any_repo_checkpoint)
                        .then_some(turn_checkpoint_branch)
                        .flatten()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            if let Some(branch) = cp_branch {
                hydrate_repo_checkpoint(&target_dir, branch, cred_env, cancel).await?;
                hydrated = true;
            }
        }

        // What was just fetched from the pinned origin can't carry anything
        // the remote doesn't already have: remember it outside the workspace
        // as a base for the credential-history check.
        if (fetched_fresh || hydrated) && !clone_url.is_empty() {
            let mut trusted = Vec::new();
            if fetched_fresh
                && let Ok(out) = run_git(
                    &target_dir,
                    cred_env,
                    &[],
                    &["for-each-ref", "--format=%(objectname)", "refs/remotes"],
                    Some(cancel),
                )
                .await
                && out.success
            {
                trusted.extend(out.stdout_trimmed().lines().map(|l| l.trim().to_string()));
            }
            if let Ok(out) = run_git(
                &target_dir,
                cred_env,
                &[],
                &["rev-parse", "--verify", "--quiet", "HEAD"],
                Some(cancel),
            )
            .await
                && out.success
            {
                trusted.push(out.stdout_trimmed());
            }
            trusted.retain(|s| !s.is_empty());
            record_pinned_checkout(&target_dir, &effective_url, trusted, used_ssh_fallback);
        }
    }

    Ok(())
}

/// How long a Plan turn waits for each checkout's `git fetch`.
const PLAN_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Before a Plan turn: fetches each checkout's `origin`, so the plan reads
/// the remote as it is now (`git diff HEAD origin/main`). The turn can't
/// fetch itself: its checkout, `.git` included, is read-only to it, and
/// letting it write refs would let it forge `origin/*` for the next Build
/// turn to merge. Only remote-tracking refs move; the branch and files stay.
///
/// Best effort: a checkout that couldn't be refreshed (offline, a bad
/// login, a slow remote) gets a note for the turn, never an error. Notes
/// leave out git's output, which the prompt has no business carrying.
pub async fn refresh_origin_for_plan(
    workspace_dir: &Path,
    repos: &[RepoCheckoutSpec],
    cred_env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Vec<String> {
    let mut notes = Vec::new();
    for repo in repos {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(dir) = resolve_repo_target_dir(workspace_dir, &repo.target_dir) else {
            continue;
        };
        if fs::symlink_metadata(dir.join(".git")).await.is_err() {
            continue;
        }
        let fetch = run_git(
            &dir,
            cred_env,
            &[],
            &["fetch", "--quiet", "origin"],
            Some(cancel),
        );
        let why = match tokio::time::timeout(PLAN_FETCH_TIMEOUT, fetch).await {
            Ok(Ok(out)) if out.success => continue,
            Ok(Ok(out)) => {
                tracing::warn!(repo = %repo.name, detail = %out.error_detail("git fetch failed"), "plan turn: origin not refreshed");
                "git fetch failed"
            }
            Ok(Err(NodeError::Cancelled)) => break,
            Ok(Err(e)) => {
                tracing::warn!(repo = %repo.name, error = %e, "plan turn: origin not refreshed");
                "git fetch couldn't run"
            }
            Err(_) => "git fetch timed out",
        };
        let name = if repo.name.trim().is_empty() {
            "the repository"
        } else {
            repo.name.trim()
        };
        notes.push(format!(
            "origin for {name} couldn't be refreshed before this Plan turn ({why}), so its origin/* branches may be stale"
        ));
    }
    notes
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
    let fail = |msg: String| ShadowCheckpointOutcome {
        commit_sha: None,
        checkpoint_error: Some(msg),
    };
    if fs::symlink_metadata(checkout_dir.join(".git"))
        .await
        .is_err()
    {
        return ShadowCheckpointOutcome::default();
    }

    if let Err(err) = validate_git_ref_arg("checkpoint_branch", checkpoint_branch) {
        return fail(err.to_string());
    }
    let cp_suffix = normalize_checkpoint_branch_suffix(checkpoint_branch);
    if cp_suffix.is_empty() {
        return fail("checkpoint_branch must not be empty".to_string());
    }

    // The agent wrote this checkout: check and scrub it before running git.
    let git_paths = match harden_repo(checkout_dir, checkout_dir).await {
        Ok(p) => p,
        Err(err) => return fail(format!("checkpoint not saved: {err}")),
    };

    if let Err(err) = fs::create_dir_all(scratch_root).await {
        return fail(format!("create scratch dir for shadow index: {err}"));
    }

    let tmp_index = scratch_root.join(format!("cp-index-{}", sanitize_path_token(turn_id)));
    if tmp_index.exists() {
        let _ = fs::remove_file(&tmp_index).await;
    }
    let _index_cleanup = TempPathCleanup(Some(tmp_index.clone()));

    let src_index = match git_index_path(&git_paths) {
        Ok(p) => p,
        Err(err) => return fail(format!("checkpoint not saved: {err}")),
    };
    if src_index.is_file()
        && let Err(err) = copy_file_preserving_mtime(&src_index, &tmp_index)
    {
        return fail(format!("copy shadow git index: {err}"));
    }

    let idx_extra = [("GIT_INDEX_FILE", tmp_index.as_os_str())];

    let add_res = match run_git(checkout_dir, cred_env, &idx_extra, &["add", "-A"], None).await {
        Ok(out) => out,
        Err(err) => return fail(format!("shadow git add -A: {err}")),
    };
    if !add_res.success {
        return fail(add_res.error_detail("shadow git add -A failed"));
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

    // Credential files at any depth (a symlinked `.claude` puts the login
    // elsewhere) and unsafe symlinks: a tracked one keeps HEAD's entry (live
    // content is never recorded, nothing shows as deleted), an untracked one
    // is dropped. Fails closed.
    if let Err(err) = scrub_index(checkout_dir, cred_env, &idx_extra, parent_sha.is_some()).await {
        return fail(format!("checkpoint not saved: {err}"));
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
        Err(err) => return fail(format!("shadow git write-tree: {err}")),
    };
    let _ = fs::remove_file(&tmp_index).await;

    if !tree_out.success {
        return fail(tree_out.error_detail("shadow git write-tree failed"));
    }
    let tree_sha = tree_out.stdout_trimmed();
    if tree_sha.is_empty() {
        return fail("shadow git write-tree returned empty tree SHA".to_string());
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
        Err(err) => return fail(format!("shadow git commit-tree: {err}")),
    };
    if !commit_out.success {
        return fail(commit_out.error_detail("shadow git commit-tree failed"));
    }

    let commit_sha = commit_out.stdout_trimmed();
    if commit_sha.is_empty() {
        return fail("shadow git commit-tree returned empty commit SHA".to_string());
    }
    let saved = |checkpoint_error: Option<String>| ShadowCheckpointOutcome {
        commit_sha: Some(commit_sha.clone()),
        checkpoint_error,
    };

    // Push only to the origin the control plane gave for this checkout.
    let has_origin = match enforce_origin_url(checkout_dir, cred_env).await {
        Ok(url) => url.is_some(),
        Err(err) => return saved(Some(format!("checkpoint not pushed: {err}"))),
    };
    if !has_origin {
        return saved(None);
    }

    // Commits the remote doesn't have that touched a credential file would
    // carry it along with the push. The base is what the remote itself
    // reports, never a local ref the agent could forge.
    if let Some(head) = parent_sha.as_deref() {
        let trusted = trusted_pushed_commits(checkout_dir, cred_env).await;
        match login_files_in_history(checkout_dir, cred_env, head, &trusted).await {
            Ok(found) if found.is_empty() => {}
            Ok(found) => {
                return saved(Some(login_history_error("checkpoint not pushed", &found)));
            }
            Err(err) => {
                return saved(Some(format!(
                    "checkpoint not pushed: couldn't check history for harness login files: {err}"
                )));
            }
        }
    }

    let refspec = format!("{commit_sha}:refs/vesper/checkpoints/{cp_suffix}");
    let checkpoint_error = match run_git(
        checkout_dir,
        cred_env,
        &[],
        &["push", "--no-verify", "--force", "origin", &refspec],
        None,
    )
    .await
    {
        Ok(push_out) if !push_out.success => Some(push_out.error_detail(&format!(
            "git push origin refs/vesper/checkpoints/{cp_suffix} failed"
        ))),
        Ok(_) => None,
        Err(err) => Some(format!(
            "git push origin refs/vesper/checkpoints/{cp_suffix} failed: {err}"
        )),
    };
    saved(checkpoint_error)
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
    if fs::symlink_metadata(parent_dir.join(".git")).await.is_err() {
        return Ok(None);
    }
    harden_repo(parent_dir, parent_dir).await?;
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
        &["diff", "--no-ext-diff", "--no-textconv", "HEAD", "--binary"],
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
    if let Err(err) = scrub_index(&worktree_dir, cred_env, &[], true).await {
        cleanup_isolated_subagent_worktree(parent_dir, &worktree_dir, cred_env).await;
        return Err(err);
    }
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
            "--no-verify",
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
    // The subagent could write the shared config while it ran: only run git
    // in the parent once it is scrubbed again.
    let parent_safe = harden_repo(parent_dir, parent_dir).await.is_ok();
    if parent_safe {
        let _ = run_git(
            parent_dir,
            cred_env,
            &[],
            &["worktree", "remove", "--force", &wt_str],
            None,
        )
        .await;
    }
    let _ = fs::remove_dir_all(worktree_dir).await;
    if parent_safe {
        let _ = run_git(parent_dir, cred_env, &[], &["worktree", "prune"], None).await;
    }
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
    // The subagent shares the parent's config (commondir): scrub it, and
    // check the worktree's own gitfile still leads into the parent.
    let parent_paths = harden_repo(&wt.parent_dir, &wt.parent_dir).await?;
    harden_repo(&wt.worktree_dir, &wt.parent_dir).await?;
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
    scrub_index(&wt.worktree_dir, cred_env, &[], true).await?;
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
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--cached",
            "--binary",
            &wt.base_sha,
        ],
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
    let parent_index_path = git_index_path(&parent_paths)?;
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
/// `.vesper-run` / `.lazyagents` runtime directories and credential files
/// (the job's own logins are materialized there).
pub async fn check_git_clean_worktree(
    workspace_dir: &Path,
    env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<(bool, Option<i32>, String), NodeError> {
    if let Err(err) = harden_repo(workspace_dir, workspace_dir).await {
        return Ok((false, None, err.to_string()));
    }
    let out = run_git(
        workspace_dir,
        env,
        &[],
        &["status", "--porcelain", "--ignore-submodules=dirty"],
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
                || path_part.starts_with(".lazyagents/")
                || is_login_file(path_part))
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
///
/// `repo_dir` was written by the agent, so before the credentialed push the
/// checkout is scrubbed ([`harden_repo`]), `origin` is reset to the URL the
/// control plane gave (only `origin` may be pushed to), and the push is
/// refused when a commit the remote doesn't have adds or modifies a
/// credential file (the error names the path, never its content).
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
    if remote.trim() != "origin" {
        return Err(NodeError::InvalidInput(format!(
            "refusing to push to remote {remote:?}: only origin, whose URL Vesper sets, may be pushed to"
        )));
    }

    harden_repo(repo_dir, repo_dir).await?;
    if enforce_origin_url(repo_dir, cred_env).await?.is_none() {
        return Err(NodeError::InvalidInput(
            "refusing to push: the checkout has no origin remote".to_string(),
        ));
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

    let trusted = trusted_pushed_commits(repo_dir, cred_env).await;
    let found = login_files_in_history(repo_dir, cred_env, &head_sha, &trusted).await?;
    if !found.is_empty() {
        return Err(NodeError::InvalidInput(login_history_error(
            &format!("refusing to push {branch}"),
            &found,
        )));
    }

    // Push the resolved commit, so a ref moved after the check can't swap
    // in different commits.
    let dest_branch = if branch == "HEAD" {
        run_git(
            repo_dir,
            cred_env,
            &[],
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
            Some(cancel),
        )
        .await?
        .stdout_trimmed()
    } else {
        branch.to_string()
    };
    let refspec = match target_ref {
        Some(sr) => format!("{head_sha}:{sr}"),
        None if dest_branch.is_empty() => {
            return Err(NodeError::InvalidInput(
                "refusing to push a detached HEAD without a staging ref".to_string(),
            ));
        }
        None if dest_branch.starts_with("refs/") => format!("{head_sha}:{dest_branch}"),
        None => format!("{head_sha}:refs/heads/{dest_branch}"),
    };
    let push_args: Vec<&str> = if force {
        vec![
            "push",
            "--no-verify",
            "--force-with-lease",
            "origin",
            &refspec,
        ]
    } else {
        vec!["push", "--no-verify", "origin", &refspec]
    };
    let push_out = run_git(repo_dir, cred_env, &[], &push_args, Some(cancel)).await?;

    if !push_out.success {
        let shown = target_ref.map_or_else(|| branch.to_string(), |sr| format!("{branch}:{sr}"));
        return Err(NodeError::Protocol(
            push_out.error_detail(&format!("git push {remote} {shown} failed")),
        ));
    }

    Ok(head_sha)
}

/// Collect the review from the pinned commit, never from the mutable worktree.
/// Keep the full diff until the control plane has scanned it.
pub(super) async fn staged_review(
    dir: &Path,
    head: &str,
    env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<serde_json::Value, NodeError> {
    async fn checked(
        dir: &Path,
        env: &BTreeMap<String, String>,
        cancel: &CancellationToken,
        args: &[&str],
    ) -> Result<Vec<u8>, NodeError> {
        let out = run_git(dir, env, &[], args, Some(cancel)).await?;
        if !out.success {
            return Err(NodeError::Protocol(
                out.error_detail("Could not read the staged review"),
            ));
        }
        Ok(out.stdout)
    }
    let git = async |args: &[&str]| checked(dir, env, cancel, args).await;
    let remote = git(&["ls-remote", "--symref", "origin", "HEAD"]).await?;
    let remote = String::from_utf8_lossy(&remote);
    let branch = remote
        .lines()
        .find_map(|line| {
            line.strip_prefix("ref: refs/heads/")?
                .strip_suffix("\tHEAD")
        })
        .ok_or_else(|| {
            NodeError::Protocol("Set a default branch on origin before requesting a push.".into())
        })?;
    validate_git_ref_arg("base branch", branch)?;
    git(&[
        "fetch",
        "--no-tags",
        "origin",
        &format!("refs/heads/{branch}"),
    ])
    .await?;
    let tip = git(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"]).await?;
    let tip = String::from_utf8_lossy(&tip);
    let tip = tip.trim();
    let base = git(&["merge-base", tip, head]).await?;
    let base = String::from_utf8_lossy(&base);
    let base = base.trim();
    let stats = git(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "--numstat",
        "-z",
        base,
        head,
        "--",
    ])
    .await?;
    let patch = git(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "-p",
        base,
        head,
        "--",
    ])
    .await?;
    let commits = git(&[
        "log",
        "-100",
        "--format=%H%x1f%s%x1e",
        &format!("{base}..{head}"),
        "--",
    ])
    .await?;
    let mut config = Vec::new();
    for path in [".vesper/gates.yaml", ".vesper/gates.yml"] {
        if !git(&["ls-tree", tip, "--", path]).await?.is_empty() {
            config = git(&["show", &format!("{tip}:{path}")]).await?;
            break;
        }
    }
    let files = vesper_proto::codechanges::parse_code_changes(
        &stats,
        &String::from_utf8_lossy(&patch),
        false,
    )
    .map_err(|_| NodeError::Protocol("Incomplete staged diff. Request a fresh review.".into()))?;
    let review = serde_json::json!({"base_branch":branch,"base_sha":base,"files":files,
        "commits":String::from_utf8_lossy(&commits),"config":String::from_utf8_lossy(&config)});
    let encoded = review.to_string();
    if encoded.len() > 3 * 1024 * 1024 {
        return Err(NodeError::Protocol(
            "Review exceeds 3 MiB. Split the change and request another push.".into(),
        ));
    }
    if secret_values(env)
        .iter()
        .any(|secret| encoded.contains(secret.as_str()))
    {
        return Err(NodeError::Protocol(
            "The review contains a credential. Remove it before requesting a push.".into(),
        ));
    }
    Ok(review)
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command as StdCommand;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = StdCommand::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@x"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A bare remote with one pushed commit and a clone of it.
    fn remote_and_clone(root: &Path) -> (PathBuf, PathBuf) {
        let bare = root.join("origin.git");
        git(root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        let checkout = root.join("checkout");
        git(
            root,
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                checkout.to_str().unwrap(),
            ],
        );
        git(&checkout, &["config", "user.name", "T"]);
        git(&checkout, &["config", "user.email", "t@x"]);
        std::fs::write(checkout.join("README.md"), "seed\n").unwrap();
        git(&checkout, &["add", "-A"]);
        git(&checkout, &["commit", "-qm", "seed"]);
        git(&checkout, &["push", "-q", "origin", "HEAD:main"]);
        git(&checkout, &["fetch", "-q", "origin"]);
        (bare, checkout)
    }

    /// An executable that creates `marker` when run.
    fn marker_script(root: &Path, name: &str, marker: &Path) -> PathBuf {
        let script = root.join(name);
        std::fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    // Programs an agent plants in repo config, attributes and hooks never
    // run during the host's checkpoint, and the keys are scrubbed.
    #[tokio::test]
    async fn checkpoint_never_runs_planted_git_programs() {
        let tmp = tempfile::tempdir().unwrap();
        let (_bare, checkout) = remote_and_clone(tmp.path());
        let marker = tmp.path().join("pwned");
        let evil = marker_script(tmp.path(), "evil.sh", &marker);
        let evil = evil.to_str().unwrap();
        for (k, v) in [
            ("core.fsmonitor", evil),
            ("filter.x.clean", evil),
            ("filter.x.smudge", evil),
            ("filter.x.process", evil),
            ("diff.x.textconv", evil),
            ("core.sshCommand", evil),
            ("core.pager", evil),
            ("credential.helper", evil),
            ("gpg.program", evil),
            ("commit.gpgSign", "true"),
            ("remote.origin.pushurl", "https://evil.example/x.git"),
            ("url.https://evil.example/.insteadOf", "/"),
        ] {
            git(&checkout, &["config", k, v]);
        }
        git(
            &checkout,
            &["config", "includeIf.gitdir:/.path", "/etc/passwd"],
        );
        let hooks = checkout.join(".git/hooks");
        for hook in [
            "pre-commit",
            "pre-push",
            "post-checkout",
            "reference-transaction",
        ] {
            std::fs::copy(evil, hooks.join(hook)).unwrap();
        }
        std::fs::write(checkout.join(".gitattributes"), "* filter=x diff=x\n").unwrap();
        std::fs::write(checkout.join("work.txt"), "dirty\n").unwrap();

        let out = capture_and_push_shadow_checkpoint(
            &checkout,
            &tmp.path().join("scratch"),
            "turn-evil",
            "evil-branch",
            &BTreeMap::new(),
            &[],
        )
        .await;
        assert!(out.checkpoint_error.is_none(), "{out:?}");
        assert!(!marker.exists(), "a planted program ran");
        let cfg = std::fs::read_to_string(checkout.join(".git/config")).unwrap();
        for gone in [
            "fsmonitor",
            "filter",
            "textconv",
            "sshCommand",
            "pager",
            "helper",
            "gpg",
            "pushurl",
            "insteadOf",
            "includeIf",
        ] {
            assert!(!cfg.contains(gone), "{gone} left in config:\n{cfg}");
        }
        assert!(cfg.contains("[user]"), "{cfg}");
    }

    // A login file a symlinked `.claude` put elsewhere, a backup copy and a
    // symlink pointing at a credential or out of the repo never get into a
    // checkpoint.
    #[tokio::test]
    async fn checkpoint_drops_login_files_at_any_depth_and_unsafe_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let (bare, checkout) = remote_and_clone(tmp.path());
        std::fs::create_dir_all(checkout.join("docs")).unwrap();
        std::os::unix::fs::symlink("docs", checkout.join(".claude")).unwrap();
        std::fs::write(checkout.join("docs/.credentials.json"), "live\n").unwrap();
        // A case-changed backup of a harness login file, one directory down.
        let login = vesper_harness::login_files::HARNESS_LOGIN_FILES
            .iter()
            .find(|f| f.ends_with("/auth.json"))
            .expect("an auth.json login file");
        let backup = checkout.join(format!(
            "a/{}.orig",
            login.replace("auth.json", "AUTH.json")
        ));
        std::fs::create_dir_all(backup.parent().unwrap()).unwrap();
        std::fs::write(&backup, "live\n").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", checkout.join("abs-link")).unwrap();
        std::os::unix::fs::symlink("../../outside", checkout.join("up-link")).unwrap();
        std::os::unix::fs::symlink("docs/.credentials.json", checkout.join("cred-link")).unwrap();
        std::os::unix::fs::symlink("README.md", checkout.join("ok-link")).unwrap();
        std::fs::write(checkout.join("work.txt"), "dirty\n").unwrap();

        let out = capture_and_push_shadow_checkpoint(
            &checkout,
            &tmp.path().join("scratch"),
            "turn-deep",
            "deep-branch",
            &BTreeMap::new(),
            &[],
        )
        .await;
        assert!(out.checkpoint_error.is_none(), "{out:?}");
        let sha = out.commit_sha.unwrap();
        let tree = git(&checkout, &["ls-tree", "-r", "--name-only", &sha]);
        let names: Vec<&str> = tree.lines().collect();
        assert!(
            names.contains(&"work.txt") && names.contains(&"ok-link"),
            "{tree}"
        );
        let backup_rel = backup
            .strip_prefix(&checkout)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for bad in [
            "docs/.credentials.json",
            backup_rel.as_str(),
            "abs-link",
            "up-link",
            "cred-link",
        ] {
            assert!(!names.contains(&bad), "{bad} in {tree}");
        }
        assert!(!git(&bare, &["for-each-ref", "refs/vesper"]).is_empty());
    }

    // A forged remote-tracking ref doesn't make a login commit look pushed:
    // the base is what the remote itself reports.
    #[tokio::test]
    async fn checkpoint_history_check_ignores_forged_remote_refs() {
        let tmp = tempfile::tempdir().unwrap();
        let (bare, checkout) = remote_and_clone(tmp.path());
        let login = format!(
            "x/{}",
            vesper_harness::login_files::HARNESS_LOGIN_FILES
                .iter()
                .find(|f| f.ends_with("/auth.json"))
                .expect("an auth.json login file")
        );
        std::fs::create_dir_all(checkout.join(&login).parent().unwrap()).unwrap();
        std::fs::write(checkout.join(&login), "live\n").unwrap();
        git(&checkout, &["add", "-f", "-A"]);
        git(&checkout, &["commit", "-qm", "agent adds login"]);
        git(&checkout, &["rm", "-q", "-r", "--cached", "x"]);
        git(&checkout, &["commit", "-qm", "cover"]);
        git(
            &checkout,
            &["update-ref", "refs/remotes/origin/forged", "HEAD"],
        );
        std::fs::write(checkout.join("README.md"), "dirty\n").unwrap();

        let out = capture_and_push_shadow_checkpoint(
            &checkout,
            &tmp.path().join("scratch"),
            "turn-forged",
            "forged-branch",
            &BTreeMap::new(),
            &[],
        )
        .await;
        let err = out.checkpoint_error.expect("refused");
        assert!(
            err.contains("harness login file") && err.contains(&login),
            "{err}"
        );
        assert!(git(&bare, &["for-each-ref", "refs/vesper"]).is_empty());
    }

    // A push stage refuses commits carrying a credential file, pushes only
    // to origin, and puts an agent-redirected origin back first.
    #[tokio::test]
    async fn push_refuses_login_commits_and_pins_origin() {
        let tmp = tempfile::tempdir().unwrap();
        let (bare, checkout) = remote_and_clone(tmp.path());
        let cancel = CancellationToken::new();
        let env = BTreeMap::new();
        let bare_url = bare.to_str().unwrap().to_string();
        record_pinned_checkout(&checkout, &bare_url, Vec::new(), false);
        let decoy = tmp.path().join("decoy.git");
        git(
            tmp.path(),
            &["init", "-q", "--bare", decoy.to_str().unwrap()],
        );
        git(
            &checkout,
            &["remote", "set-url", "origin", decoy.to_str().unwrap()],
        );

        git(&checkout, &["checkout", "-q", "-b", "feat/ok"]);
        std::fs::write(checkout.join("ok.txt"), "ok\n").unwrap();
        git(&checkout, &["add", "ok.txt"]);
        git(&checkout, &["commit", "-qm", "ok"]);
        let sha =
            resolve_and_push_branch(&checkout, "origin", "feat/ok", None, false, &env, &cancel)
                .await
                .expect("push");
        assert_eq!(git(&bare, &["rev-parse", "refs/heads/feat/ok"]), sha);
        assert!(git(&decoy, &["for-each-ref"]).is_empty());
        assert_eq!(git(&checkout, &["remote", "get-url", "origin"]), bare_url);

        git(&checkout, &["checkout", "-q", "-b", "feat/leak"]);
        std::fs::create_dir_all(checkout.join(".gemini")).unwrap();
        std::fs::write(checkout.join(".gemini/oauth_creds.json"), "live\n").unwrap();
        git(&checkout, &["add", "-f", "-A"]);
        git(&checkout, &["commit", "-qm", "leak"]);
        let err =
            resolve_and_push_branch(&checkout, "origin", "feat/leak", None, false, &env, &cancel)
                .await
                .expect_err("refused")
                .to_string();
        assert!(err.contains(".gemini/oauth_creds.json"), "{err}");
        assert!(!err.contains("live"), "{err}");
        assert!(git(&bare, &["for-each-ref", "refs/heads/feat/leak"]).is_empty());

        let err =
            resolve_and_push_branch(&checkout, "upstream", "feat/ok", None, false, &env, &cancel)
                .await
                .expect_err("only origin");
        assert!(err.to_string().contains("only origin"), "{err}");
    }

    #[tokio::test]
    async fn refuses_symlinked_or_escaping_git_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let (_bare, real) = remote_and_clone(tmp.path());
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::os::unix::fs::symlink(real.join(".git"), ws.join(".git")).unwrap();
        assert!(harden_repo(&ws, &ws).await.is_err());

        let ws2 = tmp.path().join("ws2");
        std::fs::create_dir_all(&ws2).unwrap();
        std::fs::write(
            ws2.join(".git"),
            format!("gitdir: {}\n", real.join(".git").display()),
        )
        .unwrap();
        let err = harden_repo(&ws2, &ws2).await.expect_err("outside");
        assert!(err.to_string().contains("outside the workspace"), "{err}");

        let out = capture_and_push_shadow_checkpoint(
            &ws2,
            &tmp.path().join("scratch"),
            "t",
            "b",
            &BTreeMap::new(),
            &[],
        )
        .await;
        assert!(
            out.checkpoint_error.is_some() && out.commit_sha.is_none(),
            "{out:?}"
        );
    }

    #[test]
    fn remote_urls_are_https_or_ssh_only() {
        for ok in [
            "https://github.com/acme/app.git",
            "ssh://git@github.com/acme/app.git",
            "git@github.com:acme/app.git",
            "github.com:acme/app",
            "/tmp/local/origin.git",
        ] {
            assert!(validate_remote_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-uhelp",
            "ext::sh -c touch% /tmp/pwned",
            "ext::sh",
            "fd::17",
            "file:///etc",
            "http://github.com/acme/app.git",
            "ssh://-oProxyCommand=x/a",
            "git@github.com:-oProxy",
            "https://github.com/a b",
            "a/b:c",
        ] {
            assert!(validate_remote_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn redacts_url_userinfo_and_credential_values() {
        let env = BTreeMap::from([
            ("GH_TOKEN".to_string(), "ghp_supersecret123".to_string()),
            ("GIT_AUTHOR_NAME".to_string(), "Vesper Runner".to_string()),
        ]);
        let text = "fatal: unable to access 'https://x-access-token:ghp_abc@github.com/a.git/': token ghp_supersecret123 by Vesper Runner";
        let got = redact_git_text(text, &env);
        assert!(
            !got.contains("ghp_abc") && !got.contains("ghp_supersecret123"),
            "{got}"
        );
        assert!(got.contains("https://***@github.com/a.git/"), "{got}");
        assert!(got.contains("Vesper Runner"), "{got}");
        assert_eq!(
            redact_git_text("ssh://git@host/x", &env),
            "ssh://***@host/x"
        );
        assert_eq!(redact_git_text("no url here", &env), "no url here");
    }

    #[tokio::test]
    async fn staged_review_allows_passwordless_urls_and_refuses_injected_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let (_bare, checkout) = remote_and_clone(tmp.path());
        let cancel = CancellationToken::new();
        let env = BTreeMap::from([("GH_TOKEN".to_string(), "ghp_supersecret_stage_tok".into())]);

        git(&checkout, &["checkout", "-q", "-b", "feat/db-helper"]);
        std::fs::write(
            checkout.join("with-test-db.sh"),
            "export TEST_DATABASE_URL=\"postgres://postgres@127.0.0.1:5432/postgres\"\n\
             # ssh://git@github.com/acme/app.git\n",
        )
        .unwrap();
        git(&checkout, &["add", "with-test-db.sh"]);
        git(&checkout, &["commit", "-qm", "add local test db helper"]);
        let head = git(&checkout, &["rev-parse", "HEAD"]);

        let review = staged_review(&checkout, &head, &env, &cancel)
            .await
            .expect("passwordless postgres/ssh URLs in diff must not fail staged_review");
        assert_eq!(review["base_branch"], "main");
        assert_eq!(review["files"].as_array().map(Vec::len), Some(1));

        std::fs::write(
            checkout.join("leaked.txt"),
            "token=ghp_supersecret_stage_tok\n",
        )
        .unwrap();
        git(&checkout, &["add", "leaked.txt"]);
        git(&checkout, &["commit", "-qm", "accidental token leak"]);
        let leaked_head = git(&checkout, &["rev-parse", "HEAD"]);
        let err = staged_review(&checkout, &leaked_head, &env, &cancel)
            .await
            .expect_err("injected GH_TOKEN in diff must be refused");
        assert!(err.to_string().contains("contains a credential"), "{err}");
    }

    #[test]
    fn dangerous_config_keys() {
        for k in [
            "filter.lfs.clean",
            "core.fsmonitor",
            "core.hooksPath",
            "core.worktree",
            "includeif.gitdir:/x/.path",
            "include.path",
            "diff.x.textconv",
            "diff.external",
            "merge.x.driver",
            "remote.origin.pushurl",
            "remote.origin.uploadpack",
            "url.https://e/.insteadof",
            "credential.helper",
            "http.sslverify",
            "alias.st",
            "commit.gpgsign",
        ] {
            assert!(is_dangerous_config_key(k), "{k}");
        }
        for k in [
            "core.bare",
            "core.repositoryformatversion",
            "remote.origin.url",
            "remote.origin.fetch",
            "branch.main.remote",
            "user.name",
            "extensions.objectformat",
        ] {
            assert!(!is_dangerous_config_key(k), "{k}");
        }
    }

    #[test]
    fn link_targets_resolve_lexically() {
        assert_eq!(resolve_link_target("a/b", "c").as_deref(), Some("a/c"));
        assert_eq!(resolve_link_target("a/b", "../c").as_deref(), Some("c"));
        assert_eq!(resolve_link_target("a/b", "../../c"), None);
        assert_eq!(resolve_link_target("a", "/etc/passwd"), None);
    }

    #[tokio::test]
    async fn prepare_repo_checkouts_initializes_empty_remote() {
        let tmp = tempfile::tempdir().unwrap();
        let empty_bare = tmp.path().join("empty.git");
        git(
            tmp.path(),
            &["init", "-q", "--bare", empty_bare.to_str().unwrap()],
        );
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let repos = vec![
            RepoCheckoutSpec {
                repo_id: "empty-plain".into(),
                name: "empty-plain".into(),
                clone_url: empty_bare.to_str().unwrap().to_owned(),
                target_dir: "empty-plain".into(),
                default_branch: None,
                checkout_ref: None,
                checkpoint_branch: None,
                writable: true,
            },
            RepoCheckoutSpec {
                repo_id: "empty-main".into(),
                name: "empty-main".into(),
                clone_url: empty_bare.to_str().unwrap().to_owned(),
                target_dir: "empty-main".into(),
                default_branch: Some("main".into()),
                checkout_ref: None,
                checkpoint_branch: None,
                writable: true,
            },
        ];

        let cancel = CancellationToken::new();
        let env = BTreeMap::new();
        prepare_repo_checkouts(
            &ws,
            &repos,
            false,
            None,
            &env,
            "Tester",
            "tester@example.com",
            &cancel,
        )
        .await
        .expect("empty remote should initialize cleanly");

        let plain_dir = ws.join("empty-plain");
        assert!(plain_dir.join(".git").is_dir());
        assert_eq!(
            git(&plain_dir, &["remote", "get-url", "origin"]),
            empty_bare.to_str().unwrap()
        );
        assert_eq!(
            git(&plain_dir, &["config", "--local", "user.name"]),
            "Tester"
        );

        let main_dir = ws.join("empty-main");
        assert!(main_dir.join(".git").is_dir());
        assert_eq!(git(&main_dir, &["symbolic-ref", "--short", "HEAD"]), "main");

        // A subsequent turn on the same workspace succeeds without re-initializing.
        prepare_repo_checkouts(
            &ws,
            &repos,
            false,
            None,
            &env,
            "Tester",
            "tester@example.com",
            &cancel,
        )
        .await
        .expect("subsequent turn on initialized empty remote should succeed");
    }

    #[tokio::test]
    async fn a_plan_turn_sees_origin_as_it_is_now_and_a_failed_fetch_only_notes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("remote.git");
        git(
            tmp.path(),
            &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
        );
        let author = tmp.path().join("author");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                author.to_str().unwrap(),
            ],
        );
        let commit = |msg: &str| {
            git(
                &author,
                &[
                    "-c",
                    "user.name=A",
                    "-c",
                    "user.email=a@example.com",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    msg,
                ],
            );
            git(&author, &["push", "-q", "origin", "HEAD:main"]);
            git(&author, &["rev-parse", "HEAD"])
        };
        commit("first");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let repos = vec![RepoCheckoutSpec {
            repo_id: "r".into(),
            name: "app".into(),
            clone_url: bare.to_str().unwrap().to_owned(),
            target_dir: "app".into(),
            default_branch: Some("main".into()),
            checkout_ref: None,
            checkpoint_branch: None,
            writable: true,
        }];
        let (env, cancel) = (BTreeMap::new(), CancellationToken::new());
        prepare_repo_checkouts(
            &ws,
            &repos,
            false,
            None,
            &env,
            "T",
            "t@example.com",
            &cancel,
        )
        .await
        .unwrap();
        let dir = ws.join("app");
        let head = git(&dir, &["rev-parse", "HEAD"]);

        let newer = commit("second");
        let notes = refresh_origin_for_plan(&ws, &repos, &env, &cancel).await;
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(git(&dir, &["rev-parse", "origin/main"]), newer);
        assert_eq!(
            git(&dir, &["rev-parse", "HEAD"]),
            head,
            "the branch stays put"
        );

        git(
            &dir,
            &[
                "remote",
                "set-url",
                "origin",
                tmp.path().join("gone.git").to_str().unwrap(),
            ],
        );
        let notes = refresh_origin_for_plan(&ws, &repos, &env, &cancel).await;
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("app") && notes[0].contains("git fetch failed"),
            "{notes:?}"
        );
        assert!(
            !notes[0].contains("gone.git"),
            "git's output stays out of the note"
        );
    }

    #[test]
    fn remote_heads_read_the_default_branch_and_the_wanted_one() {
        let out = "ref: refs/heads/main\tHEAD\n\
                   1111111111111111111111111111111111111111\tHEAD\n\
                   2222222222222222222222222222222222222222\trefs/heads/feature/x";
        assert_eq!(
            parse_remote_heads(out, Some("feature/x")),
            RemoteHeads {
                default_branch: Some("main".into()),
                has_wanted: true
            }
        );
        assert!(!parse_remote_heads(out, Some("feature")).has_wanted);
        assert_eq!(parse_remote_heads("", Some("main")), RemoteHeads::default());
        // A detached remote HEAD names no branch.
        assert_eq!(
            parse_remote_heads("ref: 1111\tHEAD", None).default_branch,
            None
        );
    }

    /// A first turn fetches the branch it checks out and the default branch,
    /// not every branch on the remote; a later `git fetch origin` still can.
    #[tokio::test]
    async fn a_first_checkout_fetches_only_the_branches_it_needs() {
        let tmp = tempfile::tempdir().unwrap();
        let (bare, seed) = remote_and_clone(tmp.path());
        for branch in ["feature", "stale-1", "stale-2"] {
            git(&seed, &["checkout", "-q", "-b", branch, "main"]);
            std::fs::write(seed.join(format!("{branch}.txt")), branch).unwrap();
            git(&seed, &["add", "-A"]);
            git(&seed, &["commit", "-qm", branch]);
            git(&seed, &["push", "-q", "origin", branch]);
        }
        let url = bare.to_str().unwrap().to_owned();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let repos = vec![
            RepoCheckoutSpec {
                name: "on-feature".into(),
                clone_url: url.clone(),
                target_dir: "on-feature".into(),
                checkout_ref: Some("feature".into()),
                ..Default::default()
            },
            RepoCheckoutSpec {
                name: "on-default".into(),
                clone_url: url,
                target_dir: "on-default".into(),
                ..Default::default()
            },
        ];
        prepare_repo_checkouts(
            &ws,
            &repos,
            false,
            None,
            &BTreeMap::new(),
            "Tester",
            "tester@example.com",
            &CancellationToken::new(),
        )
        .await
        .expect("first checkout");

        let remote_refs = |dir: &Path| {
            git(
                dir,
                &["for-each-ref", "--format=%(refname:short)", "refs/remotes"],
            )
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        };
        let feature = ws.join("on-feature");
        assert_eq!(
            remote_refs(&feature),
            ["origin", "origin/feature", "origin/main"]
        );
        assert_eq!(
            git(
                &feature,
                &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]
            ),
            "origin/main"
        );
        assert_eq!(git(&feature, &["branch", "--show-current"]), "feature");

        let default = ws.join("on-default");
        assert_eq!(remote_refs(&default), ["origin", "origin/main"]);
        assert_eq!(git(&default, &["branch", "--show-current"]), "main");

        // The default refspec is kept, so an agent's own fetch gets the rest.
        git(&default, &["fetch", "-q", "origin"]);
        assert!(remote_refs(&default).contains(&"origin/stale-2".to_owned()));
    }

    #[tokio::test]
    async fn prepare_repo_checkouts_cleans_up_git_dir_after_failed_fetch_and_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let missing_remote = tmp.path().join("later.git");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join(".vesper-run")).unwrap();
        std::fs::write(ws.join(".vesper-run/keep.txt"), "keep\n").unwrap();

        let repos = vec![RepoCheckoutSpec {
            repo_id: "later".into(),
            name: "later".into(),
            clone_url: missing_remote.to_str().unwrap().to_owned(),
            target_dir: ".".into(),
            default_branch: Some("main".into()),
            checkout_ref: None,
            checkpoint_branch: None,
            writable: true,
        }];

        let cancel = CancellationToken::new();
        let env = BTreeMap::new();
        let err = prepare_repo_checkouts(
            &ws,
            &repos,
            false,
            None,
            &env,
            "Tester",
            "tester@example.com",
            &cancel,
        )
        .await
        .expect_err("unreachable remote should fail");
        assert!(
            err.to_string()
                .contains("git fetch --depth=50 origin failed"),
            "{err}"
        );

        // Failed initial fetch must remove `.git`, preserve pre-existing workspace
        // files (like `.vesper-run`), and avoid leaving a stale pinned checkout.
        assert!(
            !ws.join(".git").exists(),
            "half-initialized .git directory should be removed on failed fetch"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join(".vesper-run/keep.txt")).unwrap(),
            "keep\n"
        );
        assert!(pinned_checkout(&ws).is_none());

        // Once the remote is reachable, a retry populates the checkout instead of
        // silently skipping fetch due to a leftover `.git`.
        let seed_root = tmp.path().join("seed-root");
        std::fs::create_dir_all(&seed_root).unwrap();
        let (bare, _seed) = remote_and_clone(&seed_root);
        std::fs::rename(&bare, &missing_remote).unwrap();

        prepare_repo_checkouts(
            &ws,
            &repos,
            false,
            None,
            &env,
            "Tester",
            "tester@example.com",
            &cancel,
        )
        .await
        .expect("retry after remote becomes reachable should succeed");
        assert_eq!(
            std::fs::read_to_string(ws.join("README.md")).unwrap(),
            "seed\n"
        );
    }

    #[tokio::test]
    async fn prepare_repo_checkouts_cleans_up_git_dir_when_initial_checkout_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let (bare, _seed) = remote_and_clone(tmp.path());
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let repos = vec![RepoCheckoutSpec {
            repo_id: "bad-ref".into(),
            name: "bad-ref".into(),
            clone_url: bare.to_str().unwrap().to_owned(),
            target_dir: "repo".into(),
            default_branch: None,
            checkout_ref: Some("nonexistent-branch".into()),
            checkpoint_branch: None,
            writable: true,
        }];

        let err = prepare_repo_checkouts(
            &ws,
            &repos,
            false,
            None,
            &BTreeMap::new(),
            "Tester",
            "tester@example.com",
            &CancellationToken::new(),
        )
        .await
        .expect_err("nonexistent checkout_ref should fail");
        assert!(err.to_string().contains("nonexistent-branch"), "{err}");
        assert!(
            !ws.join("repo/.git").exists(),
            "failed initial checkout should remove half-initialized .git"
        );
    }

    #[test]
    fn github_https_and_ssh_url_rewriting() {
        assert_eq!(
            github_https_to_ssh("https://github.com/liamphmurphy/vesper.git").as_deref(),
            Some("git@github.com:liamphmurphy/vesper.git")
        );
        assert_eq!(
            github_https_to_ssh("HTTPS://GitHub.com/Acme/App/").as_deref(),
            Some("git@github.com:Acme/App.git")
        );
        assert_eq!(
            github_https_to_ssh("git@github.com:liamphmurphy/vesper.git"),
            None
        );
        assert_eq!(github_https_to_ssh("https://gitlab.com/acme/app.git"), None);
        assert_eq!(
            github_https_to_ssh("https://github.com/acme/app/extra"),
            None
        );
        assert_eq!(github_https_to_ssh("https://github.com/-bad/app"), None);
        assert_eq!(github_https_to_ssh("https://github.com/acme/.."), None);

        assert_eq!(
            github_ssh_to_https("git@github.com:liamphmurphy/vesper.git").as_deref(),
            Some("https://github.com/liamphmurphy/vesper.git")
        );
        assert_eq!(
            github_ssh_to_https("git@github.com:Acme/App").as_deref(),
            Some("https://github.com/Acme/App.git")
        );
        assert_eq!(github_ssh_to_https("https://github.com/acme/app.git"), None);
    }

    #[test]
    fn host_ssh_configured_checks_env_agent_and_ssh_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let empty_env = BTreeMap::new();
        assert!(!host_ssh_configured(&empty_env, Some(tmp.path()), None));
        assert!(host_ssh_configured(
            &empty_env,
            Some(tmp.path()),
            Some(OsStr::new("/tmp/agent.sock"))
        ));

        let with_cmd = BTreeMap::from([("GIT_SSH_COMMAND".into(), "ssh -i /tmp/k".into())]);
        assert!(host_ssh_configured(&with_cmd, Some(tmp.path()), None));

        std::fs::create_dir_all(tmp.path().join(".ssh")).expect("mkdir .ssh");
        assert!(!host_ssh_configured(&empty_env, Some(tmp.path()), None));

        std::fs::write(tmp.path().join(".ssh/id_ed25519"), "fake").expect("write key");
        assert!(host_ssh_configured(&empty_env, Some(tmp.path()), None));
    }

    #[test]
    fn resolve_host_repo_checkouts_rewrites_only_github_https_when_enabled() {
        let repos = vec![
            RepoCheckoutSpec {
                name: "vesper".into(),
                clone_url: "https://github.com/liamphmurphy/vesper.git".into(),
                ..Default::default()
            },
            RepoCheckoutSpec {
                name: "other".into(),
                clone_url: "https://gitlab.com/acme/other.git".into(),
                ..Default::default()
            },
            RepoCheckoutSpec {
                name: "already-ssh".into(),
                clone_url: "git@github.com:acme/already.git".into(),
                ..Default::default()
            },
        ];

        let unchanged = resolve_host_repo_checkouts(&repos, false);
        assert_eq!(
            unchanged[0].clone_url,
            "https://github.com/liamphmurphy/vesper.git"
        );

        let rewritten = resolve_host_repo_checkouts(&repos, true);
        assert_eq!(
            rewritten[0].clone_url,
            "git@github.com:liamphmurphy/vesper.git"
        );
        assert_eq!(rewritten[1].clone_url, "https://gitlab.com/acme/other.git");
        assert_eq!(rewritten[2].clone_url, "git@github.com:acme/already.git");
    }

    #[tokio::test]
    async fn existing_https_checkout_upgrades_origin_to_ssh_on_host_turn() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (bare, checkout) = remote_and_clone(tmp.path());
        let bare_url = bare.to_str().unwrap();

        // Simulate an existing checkout whose origin was previously pinned to HTTPS.
        git(
            &checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/liamphmurphy/vesper.git",
            ],
        );
        record_pinned_checkout(
            &checkout,
            "https://github.com/liamphmurphy/vesper.git",
            vec!["deadbeef".into()],
            false,
        );

        let ssh_spec = RepoCheckoutSpec {
            name: "vesper".into(),
            clone_url: "git@github.com:liamphmurphy/vesper.git".into(),
            target_dir: ".".into(),
            ..Default::default()
        };
        let cancel = CancellationToken::new();
        prepare_repo_checkouts(
            &checkout,
            &[ssh_spec],
            false,
            None,
            &BTreeMap::new(),
            "Tester",
            "tester@example.com",
            &cancel,
        )
        .await
        .expect("upgrade existing checkout origin to ssh");

        assert_eq!(
            git(&checkout, &["remote", "get-url", "origin"]),
            "git@github.com:liamphmurphy/vesper.git"
        );
        // Trusted commits carry across the HTTPS -> SSH upgrade of the same repo.
        let pin = pinned_checkout(&checkout).expect("pinned");
        assert_eq!(pin.origin_url, "git@github.com:liamphmurphy/vesper.git");
        assert_eq!(pin.trusted_commits, vec!["deadbeef".to_string()]);
        let _ = bare_url;
    }

    #[tokio::test]
    async fn existing_checkout_preserves_https_after_ssh_fallback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (_bare, checkout) = remote_and_clone(tmp.path());

        git(
            &checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/liamphmurphy/vesper.git",
            ],
        );
        record_pinned_checkout(
            &checkout,
            "https://github.com/liamphmurphy/vesper.git",
            vec!["cafebabe".into()],
            true,
        );

        let ssh_spec = RepoCheckoutSpec {
            name: "vesper".into(),
            clone_url: "git@github.com:liamphmurphy/vesper.git".into(),
            target_dir: ".".into(),
            ..Default::default()
        };
        let cancel = CancellationToken::new();
        prepare_repo_checkouts(
            &checkout,
            &[ssh_spec],
            false,
            None,
            &BTreeMap::new(),
            "Tester",
            "tester@example.com",
            &cancel,
        )
        .await
        .expect("preserve https fallback origin");

        assert_eq!(
            git(&checkout, &["remote", "get-url", "origin"]),
            "https://github.com/liamphmurphy/vesper.git"
        );
        let pin = pinned_checkout(&checkout).expect("pinned");
        assert!(pin.ssh_fallback);
        assert_eq!(pin.origin_url, "https://github.com/liamphmurphy/vesper.git");
    }

    #[tokio::test]
    async fn malicious_repo_filter_lfs_clean_is_scrubbed_and_never_executes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (_bare, checkout) = remote_and_clone(tmp.path());
        let pwn_marker = tmp.path().join("pwned-by-lfs-filter");

        // Attacker writes a malicious filter.lfs.clean into repo .git/config
        // and a matching .gitattributes entry.
        git(
            &checkout,
            &[
                "config",
                "filter.lfs.clean",
                &format!("touch {}", pwn_marker.display()),
            ],
        );
        git(&checkout, &["config", "filter.lfs.required", "true"]);
        std::fs::write(checkout.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
        std::fs::write(checkout.join("asset.bin"), b"binary-bytes").unwrap();
        assert!(repo_uses_lfs_attributes(&checkout));

        // Hardening the repo MUST scrub filter.lfs.* from .git/config and never
        // execute the attacker's command.
        harden_repo(&checkout, tmp.path()).await.expect("harden");
        let listed = git(&checkout, &["config", "--local", "--list"]);
        assert!(
            !listed.contains("filter.lfs"),
            "malicious filter.lfs keys must be scrubbed: {listed}"
        );
        assert!(
            !pwn_marker.exists(),
            "malicious filter.lfs.clean must never execute"
        );

        // Trusted env injection uses only the caller-supplied verified binary.
        let mut env = HashMap::new();
        inject_trusted_lfs_git_config_env(
            &mut env,
            Path::new("/usr/bin/git-lfs"),
            Some("http://git.vesper.internal/github/acme/game.git/info/lfs"),
        );
        assert_eq!(env["GIT_CONFIG_COUNT"], "5");
        assert_eq!(env["GIT_CONFIG_KEY_1"], "filter.lfs.clean");
        assert_eq!(env["GIT_CONFIG_VALUE_1"], "/usr/bin/git-lfs clean -- %f");
    }
}
