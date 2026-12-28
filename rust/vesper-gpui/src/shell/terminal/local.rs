//! Local authority comes from a folder the person selected. An OSC title,
//! repository URL, run path or worktree entry is never itself a grant.
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Command,
};
use vesper_terminal::{HostShell, Launch, Program};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Folder {
    pub path: PathBuf,
    pub space: Option<String>,
}

pub(super) fn checked(path: &Path, roots: &[Folder]) -> Result<PathBuf, String> {
    let real = path.canonicalize().map_err(|_| {
        format!(
            "{} is unavailable. Choose the folder again.",
            path.display()
        )
    })?;
    if !path.is_absolute()
        || !roots.iter().any(|r| {
            real.starts_with(&r.path) && r.path.canonicalize().ok().as_ref() == Some(&r.path)
        })
    {
        return Err(
            "Outside your chosen folders. Choose the checkout in Open folder first.".into(),
        );
    }
    Ok(real)
}

pub(super) fn checkout(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("Choose an absolute directory path.".into());
    }
    let real = path.canonicalize().map_err(|_| {
        format!(
            "{} isn’t available on this Mac. It may live on a remote runner or have been cleaned up.",
            path.display()
        )
    })?;
    if !real.is_dir() || real.parent().is_none() {
        return Err("Choose a readable directory below the filesystem root.".into());
    }
    Ok(real)
}

pub(super) fn worktrees(root: &Path) -> Vec<(String, PathBuf)> {
    if !root.join(".git").exists() {
        return vec![];
    }
    let Ok(output) = Command::new("/usr/bin/git")
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "core.fsmonitor=false",
            "worktree",
            "list",
            "--porcelain",
            "-z",
        ])
        .output()
    else {
        return vec![];
    };
    if !output.status.success() {
        return vec![];
    }
    let mut rows = vec![];
    let mut path = None;
    let mut branch = "detached HEAD";
    let text = String::from_utf8_lossy(&output.stdout);
    for part in text.split('\0') {
        if let Some(p) = part.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        }
        if let Some(b) = part.strip_prefix("branch refs/heads/") {
            branch = b;
        }
        if part.is_empty()
            && let Some(p) = path.take()
        {
            rows.push((
                format!(
                    "{} · {branch}",
                    root.file_name().unwrap_or_default().to_string_lossy()
                ),
                p,
            ));
            branch = "detached HEAD";
        }
    }
    rows
}

pub(super) fn host() -> Result<HostShell, String> {
    HostShell::current().map_err(|e| e.to_string())
}

pub(super) fn editor(
    host: &HostShell,
    selection: &str,
    roots: &[Folder],
) -> Result<Launch, String> {
    let line = selection.trim();
    if line.is_empty() || line.chars().any(char::is_control) {
        return Err("Select a local file path, optionally followed by a line number.".into());
    }
    let (name, number) = line
        .rsplit_once(':')
        .and_then(|(name, n)| {
            n.parse::<u32>()
                .ok()
                .filter(|i| *i > 0)
                .map(|n| (name, Some(n)))
        })
        .unwrap_or((line, None));
    let path = checked(&host.cwd.join(name), roots)?;
    if !path.is_file() {
        return Err("The selection is not a local file.".into());
    }
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let mut argv = editor
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let executable = argv
        .first()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .ok_or("Set VISUAL or EDITOR first.")?;
    let file = path.to_str().ok_or("Unsupported file name")?.to_owned();
    match (number, executable) {
        (Some(n), "code" | "codium" | "cursor") => {
            argv.extend(["--goto".into(), format!("{file}:{n}")]);
        }
        (Some(n), "vi" | "vim" | "nvim" | "nano" | "emacs" | "emacsclient") => {
            argv.extend([format!("+{n}"), file]);
        }
        _ => argv.push(file),
    }
    Ok(Launch::Local(
        host.clone(),
        Program::Editor { argv, lazy: false },
    ))
}

const MARKER: &str = ".vesper-isolated";
pub(super) fn lazy_path(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("vesper-lazyvim")
}

pub(super) fn installed(path: &Path) -> bool {
    !path.is_symlink() && path.join(MARKER).is_file() && path.join("init.lua").is_file()
}

/// Never overwrite a configuration. Removal parks the whole directory, including edits.
pub(super) fn lazy_setup(path: &Path, remove: bool) -> Result<String, String> {
    let base = path.parent().ok_or("Invalid config directory")?;
    if remove {
        if !installed(path) {
            return Err("This configuration is not managed by Vesper.".into());
        }
        let backup = base.join(format!("vesper-lazyvim-backup-{}", uuid::Uuid::new_v4()));
        std::fs::rename(path, &backup).map_err(|e| e.to_string())?;
        return Ok(format!(
            "Removed profile. Your configuration is at {}",
            backup.display()
        ));
    }
    if path.try_exists().unwrap_or(true) || path.is_symlink() {
        return Err("Configuration already exists. Nothing changed.".into());
    }
    std::fs::create_dir_all(base).map_err(|e| e.to_string())?;
    let tmp = tempfile::tempdir_in(base).map_err(|e| e.to_string())?;
    let checkout = tmp.path().join("starter");
    let status = Command::new("/usr/bin/git")
        .args([
            "clone",
            "--depth=1",
            "https://github.com/LazyVim/starter.git",
        ])
        .arg(&checkout)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| e.to_string())?;
    if !status.status.success() || !checkout.join("init.lua").is_file() {
        return Err("Could not download the LazyVim starter. Check Git and network access.".into());
    }
    std::fs::remove_dir_all(checkout.join(".git")).map_err(|e| e.to_string())?;
    std::fs::write(checkout.join(MARKER), b"1").map_err(|e| e.to_string())?;
    if path.try_exists().unwrap_or(true) {
        return Err("Configuration appeared during setup. Nothing changed.".into());
    }
    std::fs::rename(&checkout, path).map_err(|e| e.to_string())?;
    Ok("LazyVim is ready. Select it to start Neovim.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_targets_keep_dirty_worktrees_and_reject_escapes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("checkout");
        std::fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("/usr/bin/git")
                .current_dir(&repo)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .args(["init", "-q", "-b", "sample"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(repo.join("draft"), "unsaved").unwrap();
        let roots = [Folder {
            path: repo.clone(),
            space: None,
        }];
        assert_eq!(
            worktrees(&repo),
            [("checkout · sample".into(), repo.clone())]
        );
        assert_eq!(checked(&repo, &roots).unwrap(), repo);
        assert!(checked(&repo.join("missing"), &roots).is_err());
        assert_eq!(checkout(&repo).unwrap(), repo);
        assert!(checkout(&repo.join("missing")).is_err());
        assert!(checkout(Path::new("relative/path")).is_err());
        assert!(checkout(Path::new("/")).is_err());
        std::os::unix::fs::symlink(&root, repo.join("escape")).unwrap();
        assert!(checked(&repo.join("escape"), &roots).is_err());
        assert_eq!(
            std::fs::read_to_string(repo.join("draft")).unwrap(),
            "unsaved"
        );
    }
    #[test]
    fn terminal_targets_isolate_lazyvim_and_preserve_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("vesper-lazyvim");
        std::fs::create_dir(&config).unwrap();
        std::fs::write(config.join("init.lua"), "-- custom").unwrap();
        assert!(lazy_setup(&config, true).is_err());
        assert!(lazy_setup(&config, false).is_err());
        std::fs::write(config.join(MARKER), "1").unwrap();
        assert!(installed(&config));
        lazy_setup(&config, true).unwrap();
        assert!(!config.exists());
        let backup = tmp
            .path()
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read_to_string(backup.join("init.lua")).unwrap(),
            "-- custom"
        );
    }
}
