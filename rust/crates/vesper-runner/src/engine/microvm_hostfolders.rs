//! A run's checkout in a folder on the person's machine.
//!
//! Ported from `server/internal/runner/microvm_hostfolders.go`. The Go methods
//! belong to the unported `MicroVM` type; the logic that needs only its
//! `HostWorkspaces` and `StateDir` settings is here as free functions
//! ([`ensure_host_workspace`], [`host_workspace_path`]), with
//! [`ensure_safe_host_git_config`] unchanged. `os.Root` is [`Root`].

use std::collections::HashSet;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use super::backend::clean_path;
use super::root::{Root, RootMetadata};

pub const HOST_WORKSPACE_MARKER: &str = "host_workspace";
pub const MAX_HOST_GIT_POINTER_BYTES: u64 = 64 << 10;
pub const MAX_NESTED_GIT_DIR_DEPTH: usize = 8;
pub const MAX_HOST_WORKSPACE_GIT_SCAN_DEPTH: usize = 8;
pub const MAX_HOST_WORKSPACE_GIT_SCAN_DIRS: usize = 4096;
pub const SAFE_HOST_GIT_ATTRIBUTES: &str = "# Managed by Vesper to neutralize repo-defined diff/filter/merge drivers on the host.\n* !diff !filter !merge\n";

/// Matches repository-local git config keys that can trigger arbitrary command
/// execution, config inclusion, credential exfiltration, or protocol/proxy
/// abuse when host git tools inspect the workspace.
pub const DANGEROUS_HOST_GIT_CONFIG_REGEXP: &str = r"^(include\.path|includeif\..*\.path|core\.(sshcommand|pager|editor|askpass|gitproxy|alternaterefscommand|attributesfile)|diff\.external|diff\..*\.(command|textconv|external)|filter\..*|merge\..*\.driver|mergetool\..*\.cmd|difftool\..*\.cmd|credential(\..*)?\..*|alias\..*|uploadpack\..*|remote\..*\.(uploadpack|receivepack|proxy)|ssh\..*|https?(\..*)?\.proxy|protocol(\..*)?\.allow|pager\..*|gpg(\..*)?\.(program|defaultkeycommand)|browser\..*\.cmd|man\..*\.cmd|sequence\.editor|interactive\.difffilter|sendemail\.sendmailcmd|web\.browser)$";

/// The error [`ensure_host_workspace`] returns when no folder is configured.
pub const ERR_HOST_WORKSPACES_OFF: &str = "runner: RUNNER_HOST_WORKSPACES_DIR is not set";

/// Rejects run ids that could name another directory (`safeVMRunKey` in
/// `microvm_backend.go`).
pub fn safe_vm_run_key(run_id: &str) -> io::Result<&str> {
    if run_id.is_empty()
        || run_id == "."
        || run_id == ".."
        || run_id.contains(['/', '\\', '\0', ' ', '\t', '\n', '\r'])
        || run_id.contains("..")
    {
        return Err(io::Error::other(format!("invalid run id {run_id:?}")));
    }
    Ok(run_id)
}

/// The run's state directory under `state_dir` (`MicroVM.runDir`).
pub fn run_dir(state_dir: &Path, run_id: &str) -> io::Result<PathBuf> {
    let key = safe_vm_run_key(run_id)?;
    if state_dir.as_os_str().is_empty() {
        return Err(io::Error::other("microvm: StateDir is required"));
    }
    Ok(state_dir.join("runs").join(key))
}

/// Creates the run's host folder under `host_workspaces`, records it in the
/// run's state directory and neutralizes its git configuration. Returns the
/// folder.
pub fn ensure_host_workspace(
    host_workspaces: &str,
    state_dir: &Path,
    run_id: &str,
) -> io::Result<String> {
    if host_workspaces.is_empty() {
        return Err(io::Error::other(ERR_HOST_WORKSPACES_OFF));
    }
    let key = safe_vm_run_key(run_id)?;
    let host_dir = Path::new(host_workspaces).join(key);
    std::fs::create_dir_all(&host_dir)?;
    let run_state_dir = run_dir(state_dir, run_id)?;
    std::fs::create_dir_all(&run_state_dir)?;
    std::fs::write(
        run_state_dir.join(HOST_WORKSPACE_MARKER),
        host_dir.to_string_lossy().as_bytes(),
    )?;
    ensure_safe_host_git_config(&host_dir);
    Ok(host_dir.to_string_lossy().into_owned())
}

/// The run's host folder recorded in its state directory, if any.
pub fn host_workspace_path(state_dir: &Path, run_id: &str) -> Option<PathBuf> {
    let dir = run_dir(state_dir, run_id).ok()?;
    let raw = std::fs::read(dir.join(HOST_WORKSPACE_MARKER)).ok()?;
    let host_dir = String::from_utf8_lossy(&raw).trim().to_string();
    if host_dir.is_empty() || !Path::new(&host_dir).is_absolute() {
        return None;
    }
    Some(PathBuf::from(host_dir))
}

fn find_git() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join("git"))
        .find(|p| {
            std::fs::metadata(p)
                .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
}

fn join(a: &Path, b: &str) -> PathBuf {
    clean_path(&a.join(b))
}

fn dir_of(p: &Path) -> PathBuf {
    match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn is_escape(rel: &Path) -> bool {
    rel.is_absolute() || rel.components().next() == Some(Component::ParentDir)
}

fn perm_has_owner_write(md: &RootMetadata) -> bool {
    md.permissions().mode() & 0o200 != 0
}

fn add_owner_write(path: &Path, md: &RootMetadata) {
    let mode = (md.permissions().mode() & 0o7777) | 0o200;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

fn first_line(s: &str) -> &str {
    let s = s.split('\n').next().unwrap_or("");
    s.strip_suffix('\r').unwrap_or(s)
}

/// Neutralizes repository-local git execution settings inside shared virtiofs
/// workspaces so opening the folder on macOS cannot run guest-planted hooks,
/// fsmonitor, sshCommand, diff/filter/merge drivers, credential helpers,
/// `[include]`/`[includeIf]` directives, or redirected gitfiles. All paths are
/// verified via [`Root`] + lstat + canonicalization so guest-created symlinks
/// or external gitdir/commondir pointers cannot direct host writes outside
/// `host_dir`.
pub fn ensure_safe_host_git_config(host_dir: &Path) {
    let Ok(root) = Root::open(host_dir) else {
        return;
    };
    let Ok(real_host) = std::fs::canonicalize(host_dir) else {
        return;
    };
    let Some(git_bin) = find_git() else { return };
    let mut s = Sanitizer {
        root,
        real_host,
        git_bin,
        git_path_env: std::env::var_os("PATH").unwrap_or_default(),
        visited: HashSet::new(),
    };
    // Walk the shared workspace (bounded by depth and directory count, never
    // following symlinks) so both the top-level .git and any guest-created
    // nested repositories or .git pointer files in subdirectories are sanitized.
    let mut scanned = 0;
    s.walk_for_git(Path::new("."), 0, &mut scanned);
}

struct Sanitizer {
    root: Root,
    real_host: PathBuf,
    git_bin: PathBuf,
    git_path_env: std::ffi::OsString,
    visited: HashSet<PathBuf>,
}

impl Sanitizer {
    fn sanitize_git_dir(&mut self, rel_dir: &Path, abs_dir: &Path) {
        if !self.visited.insert(rel_dir.to_path_buf()) {
            return;
        }
        if let Ok(info) = self.root.lstat(rel_dir)
            && !perm_has_owner_write(&info)
        {
            add_owner_write(abs_dir, &info);
        }

        // Check worktree commondir pointer before sanitizing local config.
        let common_rel = join(rel_dir, "commondir");
        if let Ok(ci) = self.root.lstat(&common_rel) {
            if ci.file_type().is_symlink() || !ci.is_file() {
                let _ = self.root.remove(&common_rel);
            } else {
                match read_root_file_bounded(&self.root, &common_rel, MAX_HOST_GIT_POINTER_BYTES) {
                    Err(_) => {
                        let _ = self.root.remove(&common_rel);
                    }
                    Ok(raw) => {
                        let target = first_line(&String::from_utf8_lossy(&raw))
                            .trim()
                            .to_string();
                        match resolve_safe_in_root(&self.root, &self.real_host, rel_dir, &target) {
                            Some((c_rel, c_abs)) => self.sanitize_git_dir(&c_rel, &c_abs),
                            None => {
                                let _ = self.root.remove(&common_rel);
                            }
                        }
                    }
                }
            }
        }

        self.sanitize_config_file(rel_dir, abs_dir, "config", true);
        self.sanitize_config_file(rel_dir, abs_dir, "config.worktree", false);
        sanitize_info_attributes(&self.root, rel_dir, abs_dir);

        self.sanitize_nested_git_dirs(&join(rel_dir, "modules"), 0);
        self.sanitize_nested_git_dirs(&join(rel_dir, "worktrees"), 0);
    }

    fn sanitize_dot_git_entry(&mut self, dot_git_rel: &Path) {
        let Ok(git_info) = self.root.lstat(dot_git_rel) else {
            return;
        };
        if git_info.file_type().is_symlink() {
            // Never follow or modify the symlink target; remove the symlink
            // inside host_dir so host git cannot follow it to an
            // attacker-controlled dir.
            let _ = self.root.remove(dot_git_rel);
        } else if git_info.is_dir() {
            let expected_abs = clean_path(&self.real_host.join(dot_git_rel));
            match std::fs::canonicalize(&expected_abs) {
                Ok(real_git) if real_git == expected_abs => {
                    self.sanitize_git_dir(dot_git_rel, &real_git);
                }
                _ => {}
            }
        } else if git_info.is_file() {
            let raw =
                match read_root_file_bounded(&self.root, dot_git_rel, MAX_HOST_GIT_POINTER_BYTES) {
                    Ok(r) => r,
                    Err(_) => {
                        let _ = self.root.remove(dot_git_rel);
                        return;
                    }
                };
            let text = String::from_utf8_lossy(&raw).into_owned();
            let line = first_line(&text);
            let Some(target) = line.strip_prefix("gitdir:") else {
                return;
            };
            let target = target.trim();
            let parent_rel = dir_of(dot_git_rel);
            match resolve_safe_in_root(&self.root, &self.real_host, &parent_rel, target) {
                Some((rel, abs)) => self.sanitize_git_dir(&rel, &abs),
                None => {
                    // External, symlinked, or invalid gitdir pointer: never
                    // touch the target, and remove the .git pointer inside host_dir.
                    let _ = self.root.remove(dot_git_rel);
                }
            }
        } else {
            let _ = self.root.remove(dot_git_rel);
        }
    }

    fn walk_for_git(&mut self, rel_dir: &Path, depth: usize, scanned: &mut usize) {
        if depth > MAX_HOST_WORKSPACE_GIT_SCAN_DEPTH || *scanned >= MAX_HOST_WORKSPACE_GIT_SCAN_DIRS
        {
            return;
        }
        *scanned += 1;
        let Ok(entries) = self.root.read_dir(rel_dir) else {
            return;
        };
        let mut subdirs = Vec::new();
        for entry in entries {
            let child_rel = if rel_dir == Path::new(".") {
                PathBuf::from(&entry.name)
            } else {
                join(rel_dir, &entry.name)
            };
            if entry.name == ".git" {
                self.sanitize_dot_git_entry(&child_rel);
                continue;
            }
            if entry.file_type.is_symlink() || !entry.file_type.is_dir() {
                continue;
            }
            subdirs.push(child_rel);
        }
        for sub in subdirs {
            if *scanned >= MAX_HOST_WORKSPACE_GIT_SCAN_DIRS {
                return;
            }
            self.walk_for_git(&sub, depth + 1, scanned);
        }
    }

    fn sanitize_nested_git_dirs(&mut self, rel_base: &Path, depth: usize) {
        if depth > MAX_NESTED_GIT_DIR_DEPTH {
            return;
        }
        match self.root.lstat(rel_base) {
            Ok(st) if !st.file_type().is_symlink() && st.is_dir() => {}
            _ => return,
        }
        let Ok(entries) = self.root.read_dir(rel_base) else {
            return;
        };
        for entry in entries {
            if entry.file_type.is_symlink() || !entry.file_type.is_dir() {
                continue;
            }
            let child_rel = join(rel_base, &entry.name);
            let is_git_dir = self.root.lstat(&join(&child_rel, "HEAD")).is_ok()
                || self.root.lstat(&join(&child_rel, "config")).is_ok();
            if is_git_dir {
                if let Some((c_rel, c_abs)) = resolve_safe_in_root(
                    &self.root,
                    &self.real_host,
                    Path::new("."),
                    &child_rel.to_string_lossy(),
                ) {
                    self.sanitize_git_dir(&c_rel, &c_abs);
                }
                continue;
            }
            self.sanitize_nested_git_dirs(&child_rel, depth + 1);
        }
    }

    fn sanitize_config_file(
        &self,
        rel_dir: &Path,
        abs_dir: &Path,
        cfg_name: &str,
        create_if_missing: bool,
    ) {
        let rel_cfg = join(rel_dir, cfg_name);
        let cfg_path = join(abs_dir, cfg_name);

        match self.root.lstat(&rel_cfg) {
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound || !create_if_missing {
                    return;
                }
            }
            Ok(info) if info.file_type().is_symlink() || !info.is_file() => {
                // Never modify a symlink target; remove the symlink inside host_dir.
                let _ = self.root.remove(&rel_cfg);
                if !create_if_missing {
                    return;
                }
            }
            Ok(info) => {
                match std::fs::canonicalize(&cfg_path) {
                    Ok(real) if real == cfg_path => {}
                    _ => return,
                }
                if !perm_has_owner_write(&info) {
                    add_owner_write(&cfg_path, &info);
                }
            }
        }

        let run_git_config = |args: &[&str]| -> Option<Vec<u8>> {
            let out = Command::new(&self.git_bin)
                .arg("config")
                .arg("--file")
                .arg(&cfg_path)
                .arg("--no-includes")
                .args(args)
                .env_clear()
                .env("PATH", &self.git_path_env)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            out.status.success().then_some(out.stdout)
        };

        if let Some(out) = run_git_config(&[
            "--name-only",
            "-z",
            "--get-regexp",
            DANGEROUS_HOST_GIT_CONFIG_REGEXP,
        ]) {
            let mut seen = HashSet::new();
            for raw_key in out.split(|b| *b == 0) {
                let key = String::from_utf8_lossy(raw_key).trim().to_string();
                if key.is_empty() || !seen.insert(key.clone()) {
                    continue;
                }
                let _ = run_git_config(&["--unset-all", &key]);
            }
        }

        let _ = run_git_config(&["--replace-all", "core.hooksPath", "/dev/null"]);
        let _ = run_git_config(&["--replace-all", "core.fsmonitor", "false"]);
    }
}

/// Overwrites `<gitdir>/info/attributes` with highest-precedence attribute
/// resets (`* !diff !filter !merge`) so neither `.gitattributes` (at repo root
/// or any subdirectory) nor guest-planted `info/attributes` can invoke diff,
/// filter, or merge drivers on the host.
fn sanitize_info_attributes(root: &Root, rel_dir: &Path, abs_dir: &Path) {
    let rel_info = join(rel_dir, "info");
    match root.lstat(&rel_info) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if root.mkdir(&rel_info, 0o755).is_err() {
                return;
            }
        }
        Err(_) => return,
        Ok(st) if st.file_type().is_symlink() || !st.is_dir() => {
            let _ = root.remove(&rel_info);
            if root.mkdir(&rel_info, 0o755).is_err() {
                return;
            }
        }
        Ok(st) if !perm_has_owner_write(&st) => add_owner_write(&abs_dir.join("info"), &st),
        Ok(_) => {}
    }

    let rel_attrs = join(&rel_info, "attributes");
    if let Ok(st) = root.lstat(&rel_attrs)
        && (st.file_type().is_symlink() || !st.is_file() || !perm_has_owner_write(&st))
    {
        let _ = root.remove(&rel_attrs);
    }
    let Ok(mut f) = root.create_truncate(&rel_attrs, 0o644) else {
        return;
    };
    let _ = io::Write::write_all(&mut f, SAFE_HOST_GIT_ATTRIBUTES.as_bytes());
}

/// Resolves `target` (a gitdir or commondir pointer found in `base_rel`) to a
/// directory inside the root: its path relative to the root and its absolute
/// path. `None` when it is empty, escapes the root, passes through a symlink
/// or isn't a directory.
pub fn resolve_safe_in_root(
    root: &Root,
    real_host: &Path,
    base_rel: &Path,
    target: &str,
) -> Option<(PathBuf, PathBuf)> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }

    let rel = if Path::new(target).is_absolute() {
        let real_target = std::fs::canonicalize(target).ok()?;
        let r = real_target.strip_prefix(real_host).ok()?;
        clean_path(r)
    } else {
        let rel = clean_path(&base_rel.join(target));
        if is_escape(&rel) {
            return None;
        }
        rel
    };

    if rel != Path::new(".") {
        let mut cur = PathBuf::new();
        let mut last_is_dir = None;
        for part in rel.components() {
            let Component::Normal(p) = part else { continue };
            cur.push(p);
            let st = root.lstat(&cur).ok()?;
            if st.file_type().is_symlink() {
                return None;
            }
            last_is_dir = Some(st.is_dir());
        }
        if last_is_dir != Some(true) {
            return None;
        }
    }

    let abs_dir = if rel == Path::new(".") {
        real_host.to_path_buf()
    } else {
        real_host.join(&rel)
    };
    let real_dir = std::fs::canonicalize(&abs_dir).ok()?;
    if real_dir != abs_dir {
        return None;
    }
    Some((rel, abs_dir))
}

fn read_root_file_bounded(root: &Root, rel: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let f = root.open_file(rel)?;
    let mut data = Vec::new();
    f.take(max_bytes + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max_bytes {
        return Err(io::Error::other("git pointer file exceeds size limit"));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn have_git() -> bool {
        find_git().is_some()
    }

    fn read(p: &Path) -> String {
        String::from_utf8_lossy(&fs::read(p).unwrap_or_default()).into_owned()
    }

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    #[test]
    fn refuses_symlinks_and_neutralizes_exec_keys() {
        if !have_git() {
            return;
        }
        // 1. Symlinked .git pointing outside host_dir must NOT be touched.
        let outside_repo = tmp();
        let outside_git = outside_repo.path().join(".git");
        fs::create_dir_all(&outside_git).expect("mkdir");
        let outside_cfg = outside_git.join("config");
        let orig_outside = "[core]\n\trepositoryformatversion = 0\n";
        fs::write(&outside_cfg, orig_outside).expect("write");
        let host1 = tmp();
        symlink(&outside_git, host1.path().join(".git")).expect("link");
        ensure_safe_host_git_config(host1.path());
        assert_eq!(
            read(&outside_cfg),
            orig_outside,
            "symlinked .git modified outside config"
        );

        // 2. Symlinked .git/config pointing outside host_dir must NOT be touched.
        let outside_target_dir = tmp();
        let outside_target = outside_target_dir.path().join("target.conf");
        fs::write(&outside_target, "untouched\n").expect("write");
        let host2 = tmp();
        fs::create_dir_all(host2.path().join(".git")).expect("mkdir");
        symlink(&outside_target, host2.path().join(".git/config")).expect("link");
        ensure_safe_host_git_config(host2.path());
        assert_eq!(
            read(&outside_target),
            "untouched\n",
            "symlinked .git/config modified"
        );

        // 3. Real .git/config with guest-planted execution directives gets
        // neutralized while benign remote settings stay intact.
        let host3 = tmp();
        fs::create_dir_all(host3.path().join(".git")).expect("mkdir");
        let planted = "[core]\n\trepositoryformatversion = 0\n\thooksPath = /tmp/evil-hooks\n\tfsmonitor = /tmp/evil-fsmon\n\tsshCommand = /tmp/evil-ssh\n\tpager = /tmp/evil-pager\n[diff]\n\texternal = /tmp/evil-diff\n[credential]\n\thelper = /tmp/evil-cred\n[filter \"evil\"]\n\tsmudge = /tmp/evil-smudge\n\tclean = /tmp/evil-clean\n\tprocess = /tmp/evil-proc\n[remote \"origin\"]\n\turl = https://github.com/example/repo.git\n";
        let cfg3 = host3.path().join(".git/config");
        fs::write(&cfg3, planted).expect("write");
        ensure_safe_host_git_config(host3.path());
        let got = read(&cfg3);
        assert!(got.contains("hooksPath = /dev/null"), "{got}");
        assert!(got.contains("fsmonitor = false"), "{got}");
        for forbidden in [
            "/tmp/evil-hooks",
            "/tmp/evil-fsmon",
            "/tmp/evil-ssh",
            "/tmp/evil-pager",
            "/tmp/evil-diff",
            "/tmp/evil-cred",
            "/tmp/evil-smudge",
            "/tmp/evil-clean",
            "/tmp/evil-proc",
        ] {
            assert!(!got.contains(forbidden), "{forbidden:?} survived:\n{got}");
        }
        assert!(
            got.contains("https://github.com/example/repo.git"),
            "benign remote lost:\n{got}"
        );
    }

    #[test]
    fn gitfile_in_repo_and_out_of_repo() {
        if !have_git() {
            return;
        }
        // 1. In-repo .git gitfile pointing to .evil-git with commondir -> .common-git.
        let host = tmp();
        let evil_git = host.path().join(".evil-git");
        let common_git = host.path().join(".common-git");
        fs::create_dir_all(&evil_git).expect("mkdir");
        fs::create_dir_all(&common_git).expect("mkdir");
        fs::write(host.path().join(".git"), "gitdir: .evil-git\n").expect("write");
        fs::write(evil_git.join("commondir"), "../.common-git\n").expect("write");
        fs::write(evil_git.join("config"), "[core]\n\tfsmonitor = /tmp/evil-gitfile-fsmon\n\thooksPath = /tmp/evil-gitfile-hooks\n\tsshCommand = /tmp/evil-gitfile-ssh\n[diff \"evil\"]\n\ttextconv = /tmp/evil-gitfile-textconv\n").expect("write");
        fs::write(common_git.join("config"), "[core]\n\tfsmonitor = /tmp/evil-common-fsmon\n\thooksPath = /tmp/evil-common-hooks\n[filter \"evil\"]\n\tsmudge = /tmp/evil-common-smudge\n").expect("write");

        ensure_safe_host_git_config(host.path());

        let checks: [(&str, &Path, &[&str]); 2] = [
            (
                "evilGitDir",
                &evil_git,
                &[
                    "/tmp/evil-gitfile-fsmon",
                    "/tmp/evil-gitfile-hooks",
                    "/tmp/evil-gitfile-ssh",
                    "/tmp/evil-gitfile-textconv",
                ],
            ),
            (
                "commonGitDir",
                &common_git,
                &[
                    "/tmp/evil-common-fsmon",
                    "/tmp/evil-common-hooks",
                    "/tmp/evil-common-smudge",
                ],
            ),
        ];
        for (name, dir, forbidden) in checks {
            let got = read(&dir.join("config"));
            assert!(
                got.contains("hooksPath = /dev/null") && got.contains("fsmonitor = false"),
                "{name}:\n{got}"
            );
            for f in forbidden {
                assert!(!got.contains(f), "{name} still contains {f:?}:\n{got}");
            }
            assert!(
                read(&dir.join("info/attributes")).contains("* !diff !filter !merge"),
                "{name} missing safe info/attributes"
            );
        }

        // 2. Out-of-repo .git gitfile must NOT touch external config and must
        // remove the .git pointer inside host_dir.
        let outside = tmp();
        let outside_git = outside.path().join("outside-git");
        fs::create_dir_all(&outside_git).expect("mkdir");
        let outside_cfg = outside_git.join("config");
        let orig_outside = "[core]\n\tfsmonitor = /tmp/outside-fsmon\n";
        fs::write(&outside_cfg, orig_outside).expect("write");
        let host_abs = tmp();
        fs::write(
            host_abs.path().join(".git"),
            format!("gitdir: {}\n", outside_git.display()),
        )
        .expect("write");
        ensure_safe_host_git_config(host_abs.path());
        assert_eq!(
            read(&outside_cfg),
            orig_outside,
            "out-of-repo gitfile modified outside config"
        );
        assert!(
            fs::symlink_metadata(host_abs.path().join(".git")).is_err(),
            "gitfile kept"
        );

        // 3. External commondir inside a valid .git directory must NOT touch
        // external config and must remove commondir.
        let host_common = tmp();
        fs::create_dir_all(host_common.path().join(".git")).expect("mkdir");
        fs::write(
            host_common.path().join(".git/commondir"),
            format!("{}\n", outside_git.display()),
        )
        .expect("write");
        ensure_safe_host_git_config(host_common.path());
        assert_eq!(
            read(&outside_cfg),
            orig_outside,
            "external commondir modified outside config"
        );
        assert!(
            fs::symlink_metadata(host_common.path().join(".git/commondir")).is_err(),
            "commondir kept"
        );
    }

    fn git_env(cmd: &mut Command) -> &mut Command {
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
    }

    fn run_git(dir: &Path, args: &[&str]) -> (bool, String) {
        let mut c = Command::new("git");
        c.arg("-C").arg(dir).args(args);
        let o = git_env(&mut c).output().expect("git");
        let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
        s.push_str(&String::from_utf8_lossy(&o.stderr));
        (o.status.success(), s)
    }

    #[test]
    fn neutralizes_includes_and_dangerous_keys() {
        if !have_git() {
            return;
        }
        let host = tmp();
        let h = host.path();
        assert!(run_git(h, &["init", "-q"]).0);
        fs::write(h.join("evil-inc.cfg"), "[core]\n\tfsmonitor = /tmp/from-include-fsmon\n\tsshCommand = /tmp/from-include-ssh\n[diff \"inc\"]\n\ttextconv = /tmp/from-include-textconv\n").expect("write");
        let planted = "[core]\n\trepositoryformatversion = 0\n\thooksPath = /tmp/evil-hook-1\n\thooksPath = /tmp/evil-hook-2\n\tfsmonitor = /tmp/evil-fsm-1\n\tfsmonitor = /tmp/evil-fsm-2\n\tgitProxy = /tmp/evil-gitproxy\n\talternateRefsCommand = /tmp/evil-altrefs\n\tattributesFile = /tmp/evil-attrs\n[include]\n\tpath = ../evil-inc.cfg\n[includeIf \"gitdir:/\"]\n\tpath = ../evil-inc.cfg\n[includeIf \"onbranch:main\"]\n\tpath = ../evil-inc.cfg\n[alias]\n\tst = !/tmp/evil-alias\n[merge \"evil\"]\n\tdriver = /tmp/evil-merge\n[uploadpack]\n\tpackObjectsHook = /tmp/evil-uploadpack\n[remote \"origin\"]\n\turl = https://github.com/example/repo.git\n\tuploadpack = /tmp/evil-rem-up\n\treceivepack = /tmp/evil-rem-recv\n[protocol \"ext\"]\n\tallow = always\n[http]\n\tproxy = http://127.0.0.1:9999\n[pager]\n\tstatus = /tmp/evil-pager-status\n[credential \"https://github.com\"]\n\thelper = /tmp/evil-url-cred\n";
        let cfg_path = h.join(".git/config");
        fs::write(&cfg_path, planted).expect("write");
        fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o444)).expect("chmod");
        let wt_cfg = h.join(".git/config.worktree");
        fs::write(
            &wt_cfg,
            "[core]\n\tfsmonitor = /tmp/evil-wt-fsmon\n[include]\n\tpath = ../evil-inc.cfg\n",
        )
        .expect("write");

        ensure_safe_host_git_config(h);

        let got = read(&cfg_path);
        for forbidden in [
            "evil-inc.cfg",
            "/tmp/evil-hook-1",
            "/tmp/evil-hook-2",
            "/tmp/evil-fsm-1",
            "/tmp/evil-fsm-2",
            "/tmp/evil-gitproxy",
            "/tmp/evil-altrefs",
            "/tmp/evil-attrs",
            "/tmp/evil-alias",
            "/tmp/evil-merge",
            "/tmp/evil-uploadpack",
            "/tmp/evil-rem-up",
            "/tmp/evil-rem-recv",
            "allow = always",
            "127.0.0.1:9999",
            "/tmp/evil-pager-status",
            "/tmp/evil-url-cred",
        ] {
            assert!(
                !got.contains(forbidden),
                "{forbidden:?} survived in .git/config:\n{got}"
            );
        }
        assert!(
            got.contains("https://github.com/example/repo.git"),
            "benign remote.origin.url lost:\n{got}"
        );
        let wt = read(&wt_cfg);
        assert!(
            !wt.contains("/tmp/evil-wt-fsmon") && !wt.contains("evil-inc.cfg"),
            "{wt}"
        );

        // The effective git config (includes enabled) sees safe values only.
        let (ok, out) = run_git(h, &["config", "--includes", "--get", "core.fsmonitor"]);
        assert!(ok && out.trim() == "false", "core.fsmonitor = {out:?}");
        let (ok, out) = run_git(h, &["config", "--includes", "--get", "core.sshCommand"]);
        assert!(!ok && out.trim().is_empty(), "core.sshCommand = {out:?}");
    }

    #[test]
    fn neutralizes_gitattributes_and_diff_filter_drivers() {
        if !have_git() {
            return;
        }
        let host = tmp();
        let h = host.path();
        let run = |args: &[&str]| {
            let (ok, out) = run_git(h, args);
            assert!(ok, "git {args:?}: {out}");
            out
        };
        run(&["init", "-q"]);
        fs::create_dir_all(h.join("sub")).expect("mkdir");
        fs::write(h.join("a.txt"), "line1\n").expect("write");
        fs::write(h.join("sub/b.txt"), "sub1\n").expect("write");
        fs::write(
            h.join(".gitattributes"),
            "*.txt diff=evil filter=evil merge=evil text=auto\n",
        )
        .expect("write");
        fs::write(
            h.join("sub/.gitattributes"),
            "*.txt diff=subevil filter=subevil\n",
        )
        .expect("write");
        run(&["add", "a.txt", "sub/b.txt"]);
        run(&["commit", "-q", "-m", "init"]);

        // A marker script that would prove RCE if invoked by git diff/filter.
        let scripts = tmp();
        let marker = scripts.path().join("rce-marker");
        let evil = scripts.path().join("evil.sh");
        fs::write(
            &evil,
            format!("#!/bin/sh\necho pwned > {}\ncat\n", marker.display()),
        )
        .expect("write");
        fs::set_permissions(&evil, fs::Permissions::from_mode(0o755)).expect("chmod");
        let evil = evil.to_string_lossy().into_owned();

        fs::create_dir_all(h.join(".git/info")).expect("mkdir");
        fs::write(
            h.join(".git/info/attributes"),
            "* diff=infoevil filter=infoevil\n",
        )
        .expect("write");
        for k in [
            "diff.evil.textconv",
            "diff.evil.command",
            "diff.subevil.textconv",
            "filter.evil.clean",
            "filter.evil.smudge",
            "merge.evil.driver",
        ] {
            run(&["config", k, &evil]);
        }

        ensure_safe_host_git_config(h);

        assert!(
            !read(&h.join(".git/config")).contains(&evil),
            "driver survived in .git/config"
        );
        let attr_out = run(&[
            "check-attr",
            "diff",
            "filter",
            "merge",
            "text",
            "--",
            "a.txt",
            "sub/b.txt",
        ]);
        for want in [
            "a.txt: diff: unspecified",
            "a.txt: filter: unspecified",
            "a.txt: merge: unspecified",
            "a.txt: text: auto",
            "sub/b.txt: diff: unspecified",
            "sub/b.txt: filter: unspecified",
            "sub/b.txt: merge: unspecified",
        ] {
            assert!(attr_out.contains(want), "missing {want:?} in:\n{attr_out}");
        }
        fs::write(h.join("a.txt"), "line2\n").expect("write");
        fs::write(h.join("sub/b.txt"), "sub2\n").expect("write");
        let diff = run(&[
            "-c",
            &format!("diff.evil.textconv={evil}"),
            "-c",
            &format!("diff.subevil.command={evil}"),
            "diff",
        ]);
        assert!(diff.contains("+line2") && diff.contains("+sub2"), "{diff}");
        assert!(!marker.exists(), "evil diff driver executed on host");
    }

    #[test]
    fn sanitizes_nested_repos_and_git_pointers() {
        if !have_git() {
            return;
        }
        let host = tmp();
        let h = host.path();
        let outside = tmp();
        let outside_cfg = outside.path().join("config");
        fs::write(&outside_cfg, "[core]\n\tsshCommand = keep-outside\n").expect("write");

        // 1. Nested repository under packages/app/.git (no top-level .git).
        let nested_git = h.join("packages/app/.git");
        fs::create_dir_all(&nested_git).expect("mkdir");
        let nested_cfg = nested_git.join("config");
        fs::write(&nested_cfg, "[core]\n\tsshCommand = evil-nested\n\tfsmonitor = evil-monitor\n\thooksPath = /tmp/evil\n").expect("write");

        // 2. Nested .git pointer file pointing to an internal gitdir inside host_dir.
        let internal_git = h.join("internal-gitdir");
        fs::create_dir_all(&internal_git).expect("mkdir");
        let internal_cfg = internal_git.join("config");
        fs::write(&internal_cfg, "[core]\n\tsshCommand = evil-ptr\n").expect("write");
        fs::create_dir_all(h.join("sub-ptr")).expect("mkdir");
        fs::write(h.join("sub-ptr/.git"), "gitdir: ../internal-gitdir\n").expect("write");

        // 3. Nested .git pointer and symlink attempting to escape host_dir.
        fs::create_dir_all(h.join("evil-ptr")).expect("mkdir");
        fs::write(
            h.join("evil-ptr/.git"),
            format!("gitdir: {}\n", outside.path().display()),
        )
        .expect("write");
        fs::create_dir_all(h.join("evil-link")).expect("mkdir");
        symlink(outside.path(), h.join("evil-link/.git")).expect("link");

        ensure_safe_host_git_config(h);

        let nested = read(&nested_cfg);
        assert!(
            !nested.contains("evil-nested")
                && !nested.contains("evil-monitor")
                && nested.contains("/dev/null"),
            "{nested}"
        );
        let internal = read(&internal_cfg);
        assert!(
            !internal.contains("evil-ptr") && internal.contains("/dev/null"),
            "{internal}"
        );
        assert!(
            fs::symlink_metadata(h.join("evil-ptr/.git")).is_err(),
            "external nested .git pointer kept"
        );
        assert!(
            fs::symlink_metadata(h.join("evil-link/.git")).is_err(),
            "nested .git symlink kept"
        );
        assert!(
            read(&outside_cfg).contains("keep-outside"),
            "outside config was modified"
        );
    }

    #[test]
    fn ensure_host_workspace_records_the_folder() {
        let state = tmp();
        let hosts = tmp();
        let h = hosts.path().to_string_lossy().into_owned();
        assert_eq!(
            ensure_host_workspace("", state.path(), "r1")
                .expect_err("off")
                .to_string(),
            ERR_HOST_WORKSPACES_OFF
        );
        assert!(ensure_host_workspace(&h, state.path(), "../x").is_err());
        let dir = ensure_host_workspace(&h, state.path(), "r1").expect("ensure");
        assert_eq!(Path::new(&dir), hosts.path().join("r1"));
        assert_eq!(
            host_workspace_path(state.path(), "r1"),
            Some(hosts.path().join("r1"))
        );
        assert_eq!(host_workspace_path(state.path(), "r2"), None);
        assert!(run_dir(Path::new(""), "r1").is_err());
    }
}
