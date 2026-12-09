//! Port of `server/internal/devworkspace`.
//!
//! Shell script builders, Nix flake rendering, repo directory resolution,
//! and validation helpers for persistent developer workspaces.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The Nix profile inside the persistent `/home/node` volume where the dev
/// workspace installs its editor and toolchain packages.
pub const PROFILE_PATH: &str = "/home/node/.local/share/vesper-dev/profile";

const SYNC_CONCURRENCY: usize = 12;

const GITHUB_HOST_KEYS: &str = "\
github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl
github.com ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEmKSENjQEezOmxkZMy7opKgwFB9nkt5YRrYMjNuG5N87uRgg6CLrbo5wAdT/y6v0mKV0U2w0WZ2YB/++Tpockg=
";

/// Embedded default files in lexicographical order of their `defaults/...`
/// relative path, matching Go's `//go:embed all:defaults` + `sort.Strings`.
const DEFAULT_FILES: &[(&str, &[u8])] = &[
    (
        "defaults/bashrc",
        include_bytes!("../../../../../server/internal/devworkspace/defaults/bashrc"),
    ),
    (
        "defaults/flake.nix",
        include_bytes!("../../../../../server/internal/devworkspace/defaults/flake.nix"),
    ),
    (
        "defaults/nvim/init.lua",
        include_bytes!("../../../../../server/internal/devworkspace/defaults/nvim/init.lua"),
    ),
    (
        "defaults/nvim/lua/config/lazy.lua",
        include_bytes!(
            "../../../../../server/internal/devworkspace/defaults/nvim/lua/config/lazy.lua"
        ),
    ),
    (
        "defaults/nvim/lua/config/options.lua",
        include_bytes!(
            "../../../../../server/internal/devworkspace/defaults/nvim/lua/config/options.lua"
        ),
    ),
    (
        "defaults/nvim/lua/plugins/init.lua",
        include_bytes!(
            "../../../../../server/internal/devworkspace/defaults/nvim/lua/plugins/init.lua"
        ),
    ),
    (
        "defaults/profile",
        include_bytes!("../../../../../server/internal/devworkspace/defaults/profile"),
    ),
    (
        "defaults/tmux.conf",
        include_bytes!("../../../../../server/internal/devworkspace/defaults/tmux.conf"),
    ),
    (
        "defaults/zshenv",
        include_bytes!("../../../../../server/internal/devworkspace/defaults/zshenv"),
    ),
    (
        "defaults/zshrc",
        include_bytes!("../../../../../server/internal/devworkspace/defaults/zshrc"),
    ),
];

fn read_default_file(path: &str) -> Option<&'static [u8]> {
    DEFAULT_FILES
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, data)| *data)
}

/// Validation errors returned by `devworkspace` helpers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DevWorkspaceError {
    #[error("package name cannot be empty")]
    EmptyPackageName,
    #[error("invalid nixpkgs package name {0:?}")]
    InvalidPackageName(String),
    #[error("branch cannot be empty")]
    EmptyBranchName,
    #[error("invalid branch name {0:?}")]
    InvalidBranchName(String),
}

/// One repository configured to be auto-cloned into `/workspace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSpec {
    pub repo_url: String,
    pub directory: String,
}

/// Returns a deterministic 16-hex-char hash of the embedded default Nix + LazyVim
/// files so Vesper only rebuilds the Nix profile when its defaults change.
pub fn config_hash() -> String {
    let mut h = Sha256::new();
    for (p, b) in DEFAULT_FILES {
        h.update(p.as_bytes());
        h.update([0]);
        h.update(b);
        h.update([0]);
    }
    let digest = hex::encode(h.finalize());
    digest.chars().take(16).collect()
}

/// Assigns collision-free `/workspace/<dir>` folder names for a list of
/// repository URLs.
pub fn derive_repo_dirs<S: AsRef<str>>(urls: &[S]) -> Vec<RepoSpec> {
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(urls.len());
    for raw in urls {
        let u = raw.as_ref().trim();
        if u.is_empty() {
            continue;
        }
        let trimmed = u
            .strip_suffix('/')
            .unwrap_or(u)
            .strip_suffix(".git")
            .unwrap_or_else(|| u.strip_suffix('/').unwrap_or(u));
        let mut base = sanitize_dir_name(posix_base(trimmed));
        if base.is_empty() || base == "." || base == ".." {
            base = "repo".to_owned();
        }
        let mut dir = base.clone();
        if used.contains_key(&dir) {
            let mut i = 2usize;
            loop {
                let cand = format!("{base}-{i}");
                if !used.contains_key(&cand) {
                    dir = cand;
                    break;
                }
                i += 1;
            }
        }
        *used.entry(dir.clone()).or_insert(0) += 1;
        out.push(RepoSpec {
            repo_url: u.to_owned(),
            directory: dir,
        });
    }
    out
}

fn posix_base(p: &str) -> &str {
    if p.is_empty() {
        return ".";
    }
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    match trimmed.rfind('/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn posix_dir(p: &str) -> &str {
    match p.rfind('/') {
        None => ".",
        Some(0) => "/",
        Some(idx) => {
            let parent = p[..idx].trim_end_matches('/');
            if parent.is_empty() { "/" } else { parent }
        }
    }
}

fn sanitize_dir_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect()
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn write_content(b: &mut String, data: &[u8], dest_path: &str) {
    let _ = writeln!(b, "mkdir -p {}", shell_quote(posix_dir(dest_path)));
    let _ = writeln!(
        b,
        "printf '%s' {} | base64 -d > {}",
        shell_quote(&BASE64_STD.encode(data)),
        shell_quote(dest_path)
    );
}

fn write_embedded_file(b: &mut String, embed_path: &str, dest_path: &str) {
    if let Some(data) = read_default_file(embed_path) {
        write_content(b, data, dest_path);
    }
}

fn valid_tmux_prefix(p: &str) -> &str {
    match p {
        "C-a" | "C-b" | "C-Space" | "C-s" => p,
        _ => "C-b",
    }
}

/// Writes `~/.zshenv` (preserving Nix PATH and ZSH), `~/.zshrc`, `~/.tmux.conf`
/// (reloading a running tmux server), and `~/.gitconfig` (removing it when cleared).
pub fn write_shell_config_script(
    custom_zshrc: &str,
    tmux_prefix: &str,
    custom_tmux_conf: &str,
    custom_gitconfig: &str,
) -> String {
    let mut b = String::new();
    b.push_str("set -eu\n");
    write_embedded_file(&mut b, "defaults/zshenv", "/home/node/.zshenv");
    if !custom_zshrc.trim().is_empty() {
        write_content(&mut b, custom_zshrc.as_bytes(), "/home/node/.zshrc");
    } else {
        write_embedded_file(&mut b, "defaults/zshrc", "/home/node/.zshrc");
    }
    if !custom_tmux_conf.trim().is_empty() {
        write_content(&mut b, custom_tmux_conf.as_bytes(), "/home/node/.tmux.conf");
    } else {
        let mut tmux_conf = read_default_file("defaults/tmux.conf")
            .unwrap_or_default()
            .to_vec();
        let prefix = valid_tmux_prefix(tmux_prefix);
        if prefix != "C-b" {
            let suffix =
                format!("\nunbind C-b\nset -g prefix {prefix}\nbind {prefix} send-prefix\n");
            tmux_conf.extend_from_slice(suffix.as_bytes());
        }
        write_content(&mut b, &tmux_conf, "/home/node/.tmux.conf");
    }
    if !custom_gitconfig.trim().is_empty() {
        write_content(&mut b, custom_gitconfig.as_bytes(), "/home/node/.gitconfig");
    } else {
        b.push_str("rm -f /home/node/.gitconfig\n");
    }
    b.push_str("tmux source-file /home/node/.tmux.conf >/dev/null 2>&1 || true\n");
    b
}

/// Checks that a user-supplied nixpkgs attribute name is safe to interpolate
/// into `flake.nix`.
pub fn validate_nix_package(raw: &str) -> Result<String, DevWorkspaceError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(DevWorkspaceError::EmptyPackageName);
    }
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    if !first_ok || !rest_ok || name.contains("..") || name.ends_with('.') {
        return Err(DevWorkspaceError::InvalidPackageName(raw.to_owned()));
    }
    Ok(name.to_owned())
}

/// Returns the stamp hash for the embedded defaults plus any extra nixpkgs
/// packages, so adding or removing a package invalidates the stamp.
pub fn env_hash<S: AsRef<str>>(extra_packages: &[S]) -> String {
    let mut h = Sha256::new();
    h.update(config_hash().as_bytes());
    for p in extra_packages {
        h.update([0]);
        h.update(p.as_ref().as_bytes());
    }
    let digest = hex::encode(h.finalize());
    digest.chars().take(16).collect()
}

/// Returns `defaults/flake.nix` with any validated `extra_packages` appended to
/// the `buildEnv` paths using `nixpkgs.lib.attrByPath`.
pub fn render_flake_nix<S: AsRef<str>>(extra_packages: &[S]) -> String {
    let base = read_default_file("defaults/flake.nix")
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or_default();
    if extra_packages.is_empty() {
        return base.to_owned();
    }
    let mut extra = String::new();
    for p in extra_packages {
        let p = p.as_ref();
        let _ = writeln!(
            extra,
            "          ] ++ [\n            (nixpkgs.lib.attrByPath (nixpkgs.lib.splitString \".\" {p:?}) (throw \"unknown nixpkgs package: {p}\") pkgs)"
        );
    }
    let replacement = format!(
        "{}          ];",
        extra.strip_prefix("          ] ++ ").unwrap_or(&extra)
    );
    base.replacen("          ];", &replacement, 1)
}

/// Returns a shell script that writes the default Nix flake (including any
/// `extra_packages`), LazyVim config, and shell/tmux/git config into
/// `/home/node`, then installs the Nix profile if the env hash changed or
/// `force_rebuild` is true.
pub fn setup_nix_script<S: AsRef<str>>(
    force_rebuild: bool,
    custom_zshrc: &str,
    tmux_prefix: &str,
    custom_tmux_conf: &str,
    custom_gitconfig: &str,
    extra_packages: &[S],
) -> String {
    let hash = env_hash(extra_packages);
    let mut b = String::new();
    b.push_str("set -eu\n");
    b.push_str("mkdir -p /home/node/.local/share/vesper-dev /home/node/.config/vesper-dev /home/node/.config/nvim/lua/config /home/node/.config/nvim/lua/plugins\n");
    write_content(
        &mut b,
        render_flake_nix(extra_packages).as_bytes(),
        "/home/node/.config/vesper-dev/flake.nix",
    );
    write_embedded_file(&mut b, "defaults/profile", "/home/node/.profile");
    write_embedded_file(&mut b, "defaults/bashrc", "/home/node/.bashrc");
    b.push_str(&write_shell_config_script(
        custom_zshrc,
        tmux_prefix,
        custom_tmux_conf,
        custom_gitconfig,
    ));
    write_embedded_file(
        &mut b,
        "defaults/nvim/init.lua",
        "/home/node/.config/nvim/init.lua",
    );
    write_embedded_file(
        &mut b,
        "defaults/nvim/lua/config/lazy.lua",
        "/home/node/.config/nvim/lua/config/lazy.lua",
    );
    write_embedded_file(
        &mut b,
        "defaults/nvim/lua/config/options.lua",
        "/home/node/.config/nvim/lua/config/options.lua",
    );
    write_embedded_file(
        &mut b,
        "defaults/nvim/lua/plugins/init.lua",
        "/home/node/.config/nvim/lua/plugins/init.lua",
    );

    let stamp = "/home/node/.local/share/vesper-dev/env.hash";
    let lock_file = "/home/node/.config/vesper-dev/flake.lock";
    if force_rebuild {
        let _ = writeln!(b, "rm -f {} {}", shell_quote(stamp), shell_quote(lock_file));
    }
    let nvim_bin = format!("{PROFILE_PATH}/bin/nvim");
    let _ = writeln!(
        b,
        "if [ ! -e {} ] || [ \"$(cat {} 2>/dev/null || true)\" != {} ]; then",
        shell_quote(&nvim_bin),
        shell_quote(stamp),
        shell_quote(&hash)
    );
    let _ = writeln!(b, "  rm -rf {}", shell_quote(PROFILE_PATH));
    let _ = writeln!(
        b,
        "  nix profile install --profile {} path:/home/node/.config/vesper-dev#default </dev/null",
        shell_quote(PROFILE_PATH)
    );
    let _ = writeln!(
        b,
        "  printf '%s\\n' {} > {}",
        shell_quote(&hash),
        shell_quote(stamp)
    );
    b.push_str("fi\n");
    b.push_str("uname -m\n");
    b
}

/// Normalizes a git repository URL to lower-cased `host/owner/repo` without
/// scheme, userinfo, trailing slash, or `.git` suffix.
pub fn normalize_repo_url(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let s = s.strip_suffix('/').unwrap_or(s);
    let s = s.strip_suffix(".git").unwrap_or(s);
    let s = s.to_lowercase();
    for prefix in ["https://", "http://", "ssh://"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            if let Some(at) = rest.find('@') {
                let slash = rest.find('/');
                if slash.is_none() || slash.is_some_and(|sl| at < sl) {
                    return rest[at + 1..].to_owned();
                }
            }
            return rest.to_owned();
        }
    }
    if let Some(rest) = s.strip_prefix("git@") {
        return rest.replacen(':', "/", 1);
    }
    s
}

/// Returns the configured `/workspace/<dir>` for `repo_url` when it matches one
/// of `repos`, or derives a collision-free directory name.
pub fn resolve_repo_dir(repos: &[RepoSpec], repo_url: &str) -> String {
    let want = normalize_repo_url(repo_url);
    let mut used: HashSet<String> = HashSet::with_capacity(repos.len());
    for r in repos {
        used.insert(r.directory.clone());
        if !want.is_empty() && normalize_repo_url(&r.repo_url) == want && !r.directory.is_empty() {
            return r.directory.clone();
        }
    }
    let derived = derive_repo_dirs(&[repo_url]);
    let base = derived
        .first()
        .map(|d| d.directory.as_str())
        .filter(|d| !d.is_empty())
        .unwrap_or("repo");
    let mut dir = base.to_owned();
    let mut i = 2usize;
    while used.contains(&dir) {
        dir = format!("{base}-{i}");
        i += 1;
    }
    dir
}

/// Checks that `raw` is a safe git branch name.
pub fn validate_branch_name(raw: &str) -> Result<String, DevWorkspaceError> {
    let b = raw.trim();
    if b.is_empty() {
        return Err(DevWorkspaceError::EmptyBranchName);
    }
    if b.starts_with('-')
        || b.starts_with('/')
        || b.ends_with('/')
        || b.ends_with('.')
        || b.ends_with(".lock")
    {
        return Err(DevWorkspaceError::InvalidBranchName(raw.to_owned()));
    }
    if b.contains("..") || b.contains("//") || b.contains("@{") || b.contains("/.") {
        return Err(DevWorkspaceError::InvalidBranchName(raw.to_owned()));
    }
    for c in b.chars() {
        if (c as u32) <= 0x20
            || c == '\u{7f}'
            || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        {
            return Err(DevWorkspaceError::InvalidBranchName(raw.to_owned()));
        }
    }
    Ok(b.to_owned())
}

fn write_credential_helper_prelude(b: &mut String) {
    b.push_str(
        r#"export GIT_TERMINAL_PROMPT=0
helper=""
cleanup_helper() { [ -n "$helper" ] && rm -f "$helper"; }
trap cleanup_helper EXIT
ssh_key="${VESPER_SSH_KEY:-${LAZYAGENTS_SSH_KEY:-}}"
if [ -n "$ssh_key" ]; then
  mkdir -p /home/node/.ssh
  chmod 700 /home/node/.ssh
  (umask 077; printf '%s\n' "$ssh_key" > /home/node/.ssh/id_vesper)
  cat > /home/node/.ssh/known_hosts <<'VESPER_KNOWN_HOSTS'
"#,
    );
    b.push_str(GITHUB_HOST_KEYS);
    b.push_str(
        r#"VESPER_KNOWN_HOSTS
  rm -f /home/node/.ssh/cm-*
  (umask 077; cat > /home/node/.ssh/config <<'VESPER_SSH_CFG'
Host github.com
  HostName github.com
  User git
  IdentityFile /home/node/.ssh/id_vesper
  IdentitiesOnly yes
  UserKnownHostsFile /home/node/.ssh/known_hosts
  StrictHostKeyChecking yes
  ConnectTimeout 10
  ServerAliveInterval 15
  ServerAliveCountMax 2
VESPER_SSH_CFG
)
  mkdir -p /home/node/.config/git
  git config --file /home/node/.config/git/config url."git@github.com:".insteadOf "https://github.com/"
  export GIT_SSH_COMMAND="ssh -o BatchMode=yes"
else
  rm -f /home/node/.ssh/id_vesper
  git config --file /home/node/.config/git/config --unset-all url."git@github.com:".insteadOf 2>/dev/null || true
fi
if [ -n "${GH_TOKEN:-}" ]; then
  helper=$(mktemp)
  chmod 700 "$helper"
  printf '#!/bin/sh\necho "username=x-access-token"\necho "password=%s"\n' "$GH_TOKEN" > "$helper"
fi
export helper
git_net() {
  if [ -n "${helper:-}" ]; then
    git -c credential.helper= -c "credential.helper=$helper" "$@" </dev/null
  else
    git "$@" </dev/null
  fi
}
"#,
    );
}

fn write_git_config_author(b: &mut String, dest_expr: &str, user_name: &str, user_email: &str) {
    if !user_name.is_empty() {
        let _ = writeln!(
            b,
            "    if ! git -C {dest_expr} config user.name >/dev/null 2>&1; then git -C {dest_expr} config user.name {}; fi",
            shell_quote(user_name)
        );
    }
    if !user_email.is_empty() {
        let _ = writeln!(
            b,
            "    if ! git -C {dest_expr} config user.email >/dev/null 2>&1; then git -C {dest_expr} config user.email {}; fi",
            shell_quote(user_email)
        );
    }
}

/// Returns a shell script that ensures missing repositories are cloned into
/// `/workspace/<directory>` without storing HTTPS tokens on disk.
pub fn sync_repos_script(repos: &[RepoSpec], user_name: &str, user_email: &str) -> String {
    let mut b = String::new();
    b.push_str("set -eu\numask 022\n");
    b.push_str("mkdir -p /workspace\n");
    if repos.is_empty() {
        return b;
    }
    write_credential_helper_prelude(&mut b);
    b.push_str("fail_log=$(mktemp)\n");
    b.push_str("sync_one=$(mktemp)\n");
    b.push_str("missing_list=$(mktemp)\n");
    b.push_str("export fail_log\n");
    b.push_str("cleanup_sync() {\n  cleanup_helper\n  rm -f \"$fail_log\" \"$sync_one\" \"$missing_list\"\n}\n");
    b.push_str("trap cleanup_sync EXIT\n");
    b.push_str("while IFS= read -r url && IFS= read -r dest; do\n");
    b.push_str("  if [ ! -d \"$dest/.git\" ]; then\n");
    b.push_str("    printf '%s\\n%s\\n' \"$url\" \"$dest\" >> \"$missing_list\"\n");
    b.push_str("  fi\n");
    b.push_str("done <<'VESPER_REPOS'\n");
    for r in repos {
        let _ = writeln!(b, "{}\n/workspace/{}", r.repo_url, r.directory);
    }
    b.push_str("VESPER_REPOS\n");
    b.push_str("if [ -s \"$missing_list\" ]; then\n");
    b.push_str("  cat > \"$sync_one\" <<'VESPER_SYNC_ONE'\n");
    b.push_str("#!/bin/sh\nset -eu\numask 022\n");
    b.push_str("git_net() {\n  if [ -n \"${helper:-}\" ]; then\n    git -c credential.helper= -c \"credential.helper=$helper\" \"$@\" </dev/null\n  else\n    git \"$@\" </dev/null\n  fi\n}\n");
    b.push_str("url=\"$1\"\ndest=\"$2\"\n");
    b.push_str("if [ ! -d \"$dest/.git\" ]; then\n");
    b.push_str("  if ! err=$(git_net clone --quiet -- \"$url\" \"$dest\" 2>&1); then\n");
    b.push_str("    printf '%s\\n' \"$dest ($url): $err\" >> \"$fail_log\"\n");
    b.push_str("    exit 0\n");
    b.push_str("  fi\n");
    write_git_config_author(&mut b, "\"$dest\"", user_name, user_email);
    b.push_str("fi\n");
    b.push_str("VESPER_SYNC_ONE\n");
    let _ = writeln!(
        b,
        "  tr '\\n' '\\0' < \"$missing_list\" | xargs -0 -P {SYNC_CONCURRENCY} -n 2 sh \"$sync_one\""
    );
    b.push_str("fi\n");
    b.push_str("if [ -s \"$fail_log\" ]; then\n");
    b.push_str("  cat \"$fail_log\" >&2\n");
    b.push_str("  exit 1\n");
    b.push_str("fi\n");
    b
}

/// Returns a shell script that ensures `repo_url` is cloned in `/workspace`,
/// safely fetches and checks out `branch` (refusing to clobber uncommitted
/// changes), and opens or focuses a tmux window in that repository.
pub fn open_branch_script(
    repos: &[RepoSpec],
    repo_url: &str,
    branch: &str,
    pr_number: i32,
    user_name: &str,
    user_email: &str,
) -> String {
    let dir = resolve_repo_dir(repos, repo_url);
    let alt_dir = format!("{dir}-pr");
    let norm_target = normalize_repo_url(repo_url);
    let mut win_name = sanitize_dir_name(&dir);
    if win_name.is_empty() {
        win_name = "repo".to_owned();
    }

    let mut b = String::new();
    b.push_str("set -eu\numask 022\n");
    b.push_str("mkdir -p /workspace\n");
    write_credential_helper_prelude(&mut b);
    b.push_str(
        r#"norm_url() {
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | sed -E 's#^ssh://git@([^/]+)/#\1/#; s#^https?://([^@/]+@)?([^/]+)/#\2/#; s#^git@([^:]+):(.*)$#\1/\2#; s#\.git$##; s#/+$##'
}
"#,
    );
    let _ = writeln!(b, "dest={}", shell_quote(&format!("/workspace/{dir}")));
    let _ = writeln!(b, "target_norm={}", shell_quote(&norm_target));
    b.push_str("if [ -d \"$dest/.git\" ]; then\n");
    b.push_str("  cur_norm=$(norm_url \"$(git -C \"$dest\" remote get-url origin 2>/dev/null || true)\")\n");
    b.push_str("  if [ -n \"$cur_norm\" ] && [ \"$cur_norm\" != \"$target_norm\" ]; then\n");
    let _ = writeln!(
        b,
        "    dest={}",
        shell_quote(&format!("/workspace/{alt_dir}"))
    );
    b.push_str("  fi\n");
    b.push_str("fi\n");

    b.push_str("if [ ! -d \"$dest/.git\" ]; then\n");
    let _ = writeln!(
        b,
        "  git_net clone --quiet -- {} \"$dest\"",
        shell_quote(repo_url)
    );
    write_git_config_author(&mut b, "\"$dest\"", user_name, user_email);
    b.push_str("fi\n");

    let _ = writeln!(b, "branch={}", shell_quote(branch));
    if pr_number > 0 {
        let _ = writeln!(
            b,
            "git_net -C \"$dest\" fetch --quiet origin -- \"+refs/heads/$branch:refs/remotes/origin/$branch\" 2>/dev/null || git_net -C \"$dest\" fetch --quiet origin -- \"+refs/pull/{pr_number}/head:refs/remotes/origin/$branch\""
        );
    } else {
        b.push_str("git_net -C \"$dest\" fetch --quiet origin -- \"+refs/heads/$branch:refs/remotes/origin/$branch\"\n");
    }

    let zsh_path = shell_quote(&format!("{PROFILE_PATH}/bin/zsh"));
    let q_win = shell_quote(&win_name);
    let _ = write!(
        b,
        r#"cur_branch=$(git -C "$dest" symbolic-ref --short HEAD 2>/dev/null || true)
dirty=$(git -C "$dest" status --porcelain)
if [ "$cur_branch" = "$branch" ]; then
  head_sha=$(git -C "$dest" rev-parse HEAD)
  remote_sha=$(git -C "$dest" rev-parse "refs/remotes/origin/$branch")
  if [ "$head_sha" != "$remote_sha" ]; then
    if git -C "$dest" merge-base --is-ancestor "$head_sha" "$remote_sha"; then
      git -C "$dest" merge --ff-only --quiet "refs/remotes/origin/$branch"
    else
      printf '%s\n' "Local branch '$branch' in $dest has diverged from origin/$branch." >&2
      exit 1
    fi
  fi
else
  if [ -n "$dirty" ]; then
    printf '%s\n' "$dest has uncommitted changes on ${{cur_branch:-HEAD}}; commit or stash them before switching to $branch." >&2
    exit 1
  fi
  if git -C "$dest" show-ref --verify --quiet "refs/heads/$branch"; then
    git -C "$dest" checkout --quiet "$branch"
    git -C "$dest" merge --ff-only --quiet "refs/remotes/origin/$branch"
  else
    git -C "$dest" checkout --quiet -b "$branch" --track "refs/remotes/origin/$branch"
  fi
fi
export TERM=xterm-256color COLORTERM=truecolor
if [ -x {zsh_path} ]; then
  export SHELL={zsh_path}
fi
pane_cmd='if command -v nvim >/dev/null 2>&1; then nvim .; fi; if command -v zsh >/dev/null 2>&1; then exec zsh; else exec bash; fi'
if command -v tmux >/dev/null 2>&1; then
  if tmux has-session -t dev 2>/dev/null; then
    tmux new-window -t dev -n {q_win} -c "$dest" "$pane_cmd"
  else
    tmux new-session -d -s dev -n {q_win} -c "$dest" "$pane_cmd"
  fi
fi
"#
    );
    b
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn config_hash_deterministic() {
        let h1 = config_hash();
        let h2 = config_hash();
        assert_eq!(h1.len(), 16);
        assert_eq!(h1, h2);
    }

    #[test]
    fn derive_repo_dirs_disambiguates() {
        let got = derive_repo_dirs(&[
            "https://github.com/liamphmurphy/vesper.git",
            "https://github.com/other/vesper",
            "https://github.com/liamphmurphy/os-setup",
        ]);
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].directory, "vesper");
        assert_eq!(got[1].directory, "vesper-2");
        assert_eq!(got[2].directory, "os-setup");

        let many: Vec<String> = (0..12)
            .map(|i| format!("https://github.com/org{}/shared", (b'a' + i) as char))
            .collect();
        let many_dirs = derive_repo_dirs(&many);
        assert_eq!(many_dirs[9].directory, "shared-10");
        assert_eq!(many_dirs[11].directory, "shared-12");
    }

    #[test]
    fn setup_nix_script_embeds_defaults_and_force_rebuild() {
        let s = setup_nix_script(false, "", "C-b", "", "", &[] as &[&str]);
        for want in [
            "/home/node/.config/vesper-dev/flake.nix",
            "/home/node/.config/nvim/init.lua",
            "/home/node/.tmux.conf",
            "/home/node/.zshenv",
            "/home/node/.zshrc",
            "/home/node/.bashrc",
            "/home/node/.profile",
            "rm -f /home/node/.gitconfig",
            "nix profile install --profile",
        ] {
            assert!(s.contains(want), "setup_nix_script missing {want:?}");
        }

        let rebuild = setup_nix_script(true, "", "C-b", "", "", &[] as &[&str]);
        assert!(rebuild.contains(
            "rm -f '/home/node/.local/share/vesper-dev/env.hash' '/home/node/.config/vesper-dev/flake.lock'"
        ));

        let custom = write_shell_config_script(
            "export FOO=bar\n",
            "C-a",
            "set -g mouse on\n",
            "[user]\n\tname = Liam\n",
        );
        assert!(custom.contains("/home/node/.zshenv"));
        assert!(custom.contains("ZXhwb3J0IEZPTz1iYXIK"));
        assert!(custom.contains("c2V0IC1nIG1vdXNlIG9uCg=="));
        assert!(custom.contains("/home/node/.gitconfig"));
        assert!(custom.contains("W3VzZXJdCgluYW1lID0gTGlhbQo="));
        assert!(custom.contains("tmux source-file"));
    }

    #[test]
    fn validate_nix_package_and_render_flake() {
        for good in ["bat", "eza", "python312Packages.pytest", "gcc_multi"] {
            assert!(
                validate_nix_package(good).is_ok(),
                "validate_nix_package({good:?}) failed"
            );
        }
        for bad in ["", "bat; rm -rf /", "a b", "../foo", "pkgs.\"x\""] {
            assert!(
                validate_nix_package(bad).is_err(),
                "validate_nix_package({bad:?}) should fail"
            );
        }
        assert_ne!(env_hash(&[] as &[&str]), env_hash(&["bat"]));
        let rendered = render_flake_nix(&["bat", "python3Packages.ipython"]);
        assert!(rendered.contains("\"bat\""));
        assert!(rendered.contains("\"python3Packages.ipython\""));
    }

    #[test]
    fn sync_repos_script_clones_without_storing_tokens() {
        let s = sync_repos_script(
            &[RepoSpec {
                repo_url: "https://github.com/liamphmurphy/vesper.git".to_owned(),
                directory: "vesper".to_owned(),
            }],
            "Liam",
            "liam@example.com",
        );
        assert!(s.contains("clone --quiet -- \"$url\" \"$dest\""));
        assert!(s.contains("https://github.com/liamphmurphy/vesper.git\n/workspace/vesper\n"));
        assert!(!s.contains("fetch --quiet"));
        assert!(s.contains("if [ -s \"$missing_list\" ]; then"));
        assert!(s.contains("VESPER_SSH_KEY"));
        assert!(s.contains("LAZYAGENTS_SSH_KEY"));
        assert!(s.contains("ConnectTimeout 10"));
        assert!(s.contains("ServerAliveInterval 15"));
        assert!(s.contains("rm -f /home/node/.ssh/cm-*"));
        assert!(s.contains(
            r#"git config --file /home/node/.config/git/config url."git@github.com:".insteadOf"#
        ));
        assert!(!s.contains("ControlMaster"));
        assert!(s.contains("GIT_TERMINAL_PROMPT=0"));
        assert!(s.contains("</dev/null"));
        assert!(!s.contains("credential.helper store"));
    }

    #[test]
    fn default_shell_configs_override_other_writable_dir_colors() {
        let zshenv = std::str::from_utf8(read_default_file("defaults/zshenv").expect("zshenv"))
            .expect("utf8");
        assert!(zshenv.contains("umask 022"));

        let zshrc =
            std::str::from_utf8(read_default_file("defaults/zshrc").expect("zshrc")).expect("utf8");
        let omz_idx = zshrc.find("oh-my-zsh.sh").expect("omz");
        let ls_idx = zshrc.find("ow=01;34:tw=01;34:").expect("ls_colors");
        assert!(ls_idx > omz_idx);

        let bashrc = std::str::from_utf8(read_default_file("defaults/bashrc").expect("bashrc"))
            .expect("utf8");
        assert!(bashrc.contains("umask 022"));
        assert!(bashrc.contains("ow=01;34:tw=01;34:"));

        let sync_script = sync_repos_script(
            &[RepoSpec {
                repo_url: "https://github.com/liamphmurphy/vesper.git".to_owned(),
                directory: "vesper".to_owned(),
            }],
            "Liam",
            "liam@example.com",
        );
        assert!(sync_script.contains("umask 022"));
        let branch_script = open_branch_script(
            &[],
            "https://github.com/liamphmurphy/vesper.git",
            "main",
            0,
            "Liam",
            "liam@example.com",
        );
        assert!(branch_script.contains("umask 022"));
    }

    #[test]
    fn sync_repos_script_batches_waves_and_valid_sh() {
        let repos: Vec<RepoSpec> = (0..15)
            .map(|i| RepoSpec {
                repo_url: format!("https://github.com/org/repo-{}", (b'a' + i) as char),
                directory: format!("repo-{}", (b'a' + i) as char),
            })
            .collect();
        let s = sync_repos_script(&repos, "Liam", "liam@example.com");
        assert!(s.contains("xargs -0 -P 12 -n 2 sh \"$sync_one\""));
        assert!(s.contains("if [ -s \"$fail_log\" ]; then"));

        if let Ok(mut child) = Command::new("sh")
            .arg("-n")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(s.as_bytes()).expect("write stdin");
            }
            let out = child.wait_with_output().expect("wait sh -n");
            assert!(
                out.status.success(),
                "sh -n failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn validate_branch_name_cases() {
        for good in ["feat/open-pr", "fix-123", "release/v1.2.3", "user_topic"] {
            let got = validate_branch_name(&format!("  {good} ")).expect("valid branch");
            assert_eq!(got, good);
        }
        for bad in [
            "",
            " ",
            "-rf",
            "a..b",
            "a b",
            "feat~1",
            "feat:bar",
            "/leading",
            "trailing/",
            "a.lock",
            "a//b",
            "a@{0}",
        ] {
            assert!(
                validate_branch_name(bad).is_err(),
                "validate_branch_name({bad:?}) should fail"
            );
        }
    }

    #[test]
    fn resolve_repo_dir_cases() {
        let repos = vec![
            RepoSpec {
                repo_url: "https://github.com/liamphmurphy/vesper.git".to_owned(),
                directory: "vesper".to_owned(),
            },
            RepoSpec {
                repo_url: "https://github.com/other/app.git".to_owned(),
                directory: "app".to_owned(),
            },
        ];
        assert_eq!(
            resolve_repo_dir(&repos, "git@github.com:LiamPHMurphy/Vesper"),
            "vesper"
        );
        assert_eq!(
            resolve_repo_dir(&repos, "https://github.com/another/app.git"),
            "app-2"
        );
        assert_eq!(
            resolve_repo_dir(&repos, "https://github.com/acme/new-repo.git"),
            "new-repo"
        );
    }

    #[test]
    fn open_branch_script_cases() {
        let repos = vec![RepoSpec {
            repo_url: "https://github.com/liamphmurphy/vesper.git".to_owned(),
            directory: "vesper".to_owned(),
        }];
        let s = open_branch_script(
            &repos,
            "https://github.com/liamphmurphy/vesper.git",
            "feat/my-pr",
            42,
            "Liam",
            "liam@example.com",
        );
        for want in [
            "dest='/workspace/vesper'",
            "+refs/heads/$branch:refs/remotes/origin/$branch",
            "+refs/pull/42/head:refs/remotes/origin/$branch",
            "has uncommitted changes",
            "tmux new-window -t dev -n 'vesper' -c \"$dest\"",
            "tmux new-session -d -s dev -n 'vesper' -c \"$dest\"",
        ] {
            assert!(s.contains(want), "open_branch_script missing {want:?}");
        }
        assert!(!s.contains("credential.helper store"));
    }
}
