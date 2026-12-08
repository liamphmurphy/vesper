//! A port of Go's `os.Root` (Go 1.26, Unix) for the operations the agent uses
//! on guest-writable trees: Open, Remove and RemoveAll.
//!
//! The agent runs as root while turns run as uid 1000 and can plant symlinks
//! in /workspace, /home/node and /tmp. `os.Root` resolves every path one
//! component at a time with `O_NOFOLLOW`, follows a symlink only by
//! re-resolving its target inside the root, and fails with "path escapes
//! from parent" when a target (absolute or via `..`) leaves the root. The
//! resolution and error values are ported step for step so the host sees the
//! same results and error text as from the Go agent.

use std::fs::File;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

use super::goerr::OsError;
use super::sys;

/// Go's `rootMaxSymlinks`.
const MAX_SYMLINKS: usize = 8;

pub fn path_escapes() -> OsError {
    OsError::msg("path escapes from parent")
}

/// What one resolution step reports back to [`Root::do_in_root`].
enum StepErr {
    /// The component is a symlink with this target; resolve it in the root.
    Symlink(String),
    Os(OsError),
}

impl From<OsError> for StepErr {
    fn from(e: OsError) -> StepErr {
        StepErr::Os(e)
    }
}

/// An open directory that confines path resolution beneath it.
pub struct Root {
    fd: OwnedFd,
    name: String,
}

impl Root {
    /// `os.OpenRoot`.
    pub fn open(name: &str) -> Result<Root, OsError> {
        let fd = sys::openat(libc::AT_FDCWD, name, libc::O_CLOEXEC, 0)
            .map_err(|e| OsError::path("open", name, OsError::Errno(e)))?;
        let st = sys::fstat(fd.as_raw_fd())
            .map_err(|e| OsError::path("open", name, OsError::Errno(e)))?;
        if !sys::is_dir(&st) {
            return Err(OsError::path("open", name, OsError::msg("not a directory")));
        }
        Ok(Root {
            fd,
            name: name.to_owned(),
        })
    }

    /// Go's `joinPath(root.Name(), name)`: the name an opened file reports.
    pub fn join_name(&self, name: &str) -> String {
        if self.name.ends_with('/') {
            format!("{}{name}", self.name)
        } else {
            format!("{}/{name}", self.name)
        }
    }

    /// `Root.OpenFile(name, flags, 0)`. Returns the file and its name (for
    /// later read/seek errors).
    pub fn open_file(&self, name: &str, flags: libc::c_int) -> Result<(File, String), OsError> {
        let fd = self
            .do_in_root(name, |parent, n| {
                sys::openat(parent, n, libc::O_NOFOLLOW | libc::O_CLOEXEC | flags, 0).map_err(|e| {
                    let create_excl =
                        flags & (libc::O_CREAT | libc::O_EXCL) == (libc::O_CREAT | libc::O_EXCL);
                    if !create_excl && (is_no_follow_err(e) || e == libc::ENOTDIR) {
                        check_symlink(parent, n, e)
                    } else {
                        StepErr::Os(OsError::Errno(e))
                    }
                })
            })
            .map_err(|e| OsError::path("openat", name, e))?;
        Ok((File::from(fd), self.join_name(name)))
    }

    /// `Root.Remove`.
    pub fn remove(&self, name: &str) -> Result<(), OsError> {
        self.do_in_root(name, |parent, n| {
            removeat(parent, n).map_err(|e| StepErr::Os(OsError::Errno(e)))
        })
        .map_err(|e| OsError::path("removeat", name, e))
    }

    /// `Root.RemoveAll`.
    pub fn remove_all(&self, name: &str) -> Result<(), OsError> {
        let name = name.trim_end_matches('/');
        if ends_with_dot(name) {
            return Err(OsError::path(
                "RemoveAll",
                name,
                OsError::Errno(libc::EINVAL),
            ));
        }
        match self.do_in_root(name, |parent, n| {
            remove_all_from(parent, n).map_err(StepErr::Os)
        }) {
            Ok(()) => Ok(()),
            Err(e) if e.is_not_exist() => Ok(()),
            Err(e) => Err(OsError::path("RemoveAll", name, e.underlying().clone())),
        }
    }

    /// Go's `doInRoot` with no flags: resolves every component of `name` but
    /// the last beneath the root, then runs `f` on (parent dir, last name).
    fn do_in_root<T>(
        &self,
        name: &str,
        mut f: impl FnMut(RawFd, &str) -> Result<T, StepErr>,
    ) -> Result<T, OsError> {
        const MAX_STEPS: usize = 255;
        const MAX_RESTARTS: usize = 8;

        let (mut parts, mut ends_in_slash) = split_path_in_root(name, &[], &[])?;
        // None means "at the root itself".
        let mut cur: Option<OwnedFd> = None;
        let (mut i, mut steps, mut restarts, mut symlinks) = (0usize, 0usize, 0usize, 0usize);
        loop {
            steps += 1;
            if steps > MAX_STEPS && restarts > MAX_RESTARTS {
                return Err(OsError::Errno(libc::ENAMETOOLONG));
            }

            if parts[i] == ".." {
                // Rewrite the path without the components ".." removes and
                // start over from the root: openat(dir, "..") could leave the
                // root if dir was moved meanwhile.
                restarts += 1;
                let mut end = i + 1;
                while end < parts.len() && parts[end] == ".." {
                    end += 1;
                }
                let count = end - i;
                if count > i {
                    return Err(path_escapes());
                }
                parts.drain(i - count..end);
                if parts.is_empty() {
                    parts.push(".".to_owned());
                }
                i = 0;
                cur = None;
                continue;
            }

            let dirfd = cur.as_ref().map_or(self.fd.as_raw_fd(), AsRawFd::as_raw_fd);
            let err = if i == parts.len() - 1 {
                let mut pre = Ok(());
                if ends_in_slash {
                    let st = sys::fstatat(dirfd, &parts[i], libc::AT_SYMLINK_NOFOLLOW)
                        .map_err(OsError::Errno)?;
                    if sys::is_symlink(&st) {
                        pre = Err(check_symlink(dirfd, &parts[i], libc::ENOTDIR));
                    } else if !sys::is_dir(&st) {
                        return Err(OsError::Errno(libc::ENOTDIR));
                    }
                }
                match pre.and_then(|()| f(dirfd, &parts[i])) {
                    Ok(v) => return Ok(v),
                    Err(e) => e,
                }
            } else {
                match root_open_dir(dirfd, &parts[i]) {
                    Ok(fd) => {
                        cur = Some(fd);
                        i += 1;
                        continue;
                    }
                    Err(e) => e,
                }
            };

            match err {
                StepErr::Symlink(target) => {
                    symlinks += 1;
                    if symlinks > MAX_SYMLINKS {
                        return Err(OsError::Errno(libc::ELOOP));
                    }
                    let last_part = i == parts.len() - 1;
                    let (new_parts, new_slash) =
                        split_path_in_root(&target, &parts[..i], &parts[i + 1..])?;
                    if last_part && new_slash {
                        ends_in_slash = true;
                    }
                    if new_parts.len() < i || new_parts[..i] != parts[..i] {
                        // A component already traversed changed: restart.
                        i = 0;
                        cur = None;
                    }
                    parts = new_parts;
                }
                StepErr::Os(OsError::Path { op, err, .. }) => {
                    return Err(OsError::Path {
                        op,
                        path: parts[..=i].join("/"),
                        err,
                    });
                }
                StepErr::Os(e) => return Err(e),
            }
        }
    }
}

/// Go's `splitPathInRoot`.
fn split_path_in_root(
    s: &str,
    prefix: &[String],
    suffix: &[String],
) -> Result<(Vec<String>, bool), OsError> {
    if s.is_empty() {
        return Err(OsError::msg("empty path"));
    }
    if s.starts_with('/') {
        return Err(path_escapes());
    }
    let b = s.as_bytes();
    let mut parts: Vec<String> = prefix.to_vec();
    let mut ends_in_slash = false;
    let (mut i, mut j) = (0usize, 1usize);
    loop {
        if j < b.len() && b[j] != b'/' {
            j += 1;
            continue;
        }
        parts.push(s[i..j].to_owned());
        let part_end = j;
        while j < b.len() && b[j] == b'/' {
            j += 1;
        }
        if j == b.len() {
            if part_end < b.len() {
                ends_in_slash = true;
            }
            break;
        }
        if parts.last().is_some_and(|p| p == ".") {
            parts.pop();
        }
        i = j;
    }
    if !suffix.is_empty() && parts.last().is_some_and(|p| p == ".") {
        parts.pop();
    }
    parts.extend_from_slice(suffix);
    Ok((parts, ends_in_slash))
}

fn is_no_follow_err(e: sys::Errno) -> bool {
    e == libc::ELOOP || e == libc::EMLINK
}

/// Go's `checkSymlink`: the link's target if `name` is a symlink, else the
/// original error.
fn check_symlink(parent: RawFd, name: &str, orig: sys::Errno) -> StepErr {
    match sys::readlinkat(parent, name) {
        Ok(target) => StepErr::Symlink(target),
        Err(_) => StepErr::Os(OsError::Errno(orig)),
    }
}

/// Go's `rootOpenDir`.
fn root_open_dir(parent: RawFd, name: &str) -> Result<OwnedFd, StepErr> {
    sys::openat(
        parent,
        name,
        libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_DIRECTORY,
        0,
    )
    .map_err(|e| {
        if is_no_follow_err(e) || e == libc::ENOTDIR {
            check_symlink(parent, name, e)
        } else if e == libc::ENOTSUP || e == libc::EOPNOTSUPP {
            StepErr::Os(OsError::Errno(libc::ENOTDIR))
        } else {
            StepErr::Os(OsError::Errno(e))
        }
    })
}

/// Go's `removeat`: unlink, else rmdir, reporting the more useful error.
fn removeat(fd: RawFd, name: &str) -> Result<(), sys::Errno> {
    let e = match sys::unlinkat(fd, name, 0) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    match sys::unlinkat(fd, name, libc::AT_REMOVEDIR) {
        Ok(()) => Ok(()),
        Err(e1) if e1 != libc::ENOTDIR => Err(e1),
        Err(_) => Err(e),
    }
}

/// Go's `endsWithDot`.
pub fn ends_with_dot(path: &str) -> bool {
    path == "." || path.ends_with("/.")
}

/// Go's `removeAllFrom`: removes `base` in `parent` and, without following
/// symlinks, everything beneath it.
pub fn remove_all_from(parent: RawFd, base: &str) -> Result<(), OsError> {
    let u_err = match sys::unlinkat(parent, base, 0) {
        Ok(()) | Err(libc::ENOENT) => return Ok(()),
        Err(e) => e,
    };
    // EISDIR: a directory to empty first. EPERM/EACCES: no write permission
    // on parent, but it may still be a directory whose contents can go.
    if u_err != libc::EISDIR && u_err != libc::EPERM && u_err != libc::EACCES {
        return Err(OsError::path("unlinkat", base, OsError::Errno(u_err)));
    }

    let mut recurse_err: Option<OsError> = None;
    match root_open_dir(parent, base) {
        Err(StepErr::Os(e)) if e.is_not_exist() => return Ok(()),
        Err(StepErr::Os(OsError::Errno(libc::ENOTDIR))) => {
            return Err(OsError::path("unlinkat", base, OsError::Errno(u_err)));
        }
        Err(StepErr::Symlink(_)) => {
            recurse_err = Some(OsError::path("openfdat", base, OsError::Errno(u_err)));
        }
        Err(StepErr::Os(e)) => {
            recurse_err = Some(OsError::path("openfdat", base, e));
        }
        Ok(dir) => {
            let names = match sys::read_dir_names(&dir) {
                Ok(n) => n,
                Err(libc::ENOENT) => return Ok(()),
                Err(e) => {
                    return Err(OsError::path("readdirnames", base, OsError::Errno(e)));
                }
            };
            for name in names {
                let name = name.to_string_lossy().into_owned();
                if let Err(mut e) = remove_all_from(dir.as_raw_fd(), &name) {
                    if let OsError::Path { path, .. } = &mut e {
                        *path = format!("{base}/{path}");
                    }
                    recurse_err.get_or_insert(e);
                }
            }
        }
    }

    match sys::unlinkat(parent, base, libc::AT_REMOVEDIR) {
        Ok(()) | Err(libc::ENOENT) => Ok(()),
        Err(e) => {
            Err(recurse_err.unwrap_or_else(|| OsError::path("unlinkat", base, OsError::Errno(e))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_path_in_root_matches_go() {
        let (p, slash) = split_path_in_root("a//./b/", &[], &[]).unwrap();
        assert_eq!(p, vec!["a", "b"]);
        assert!(slash);
        assert!(split_path_in_root("/etc", &[], &[]).is_err());
        let (p, _) = split_path_in_root("../x", &["d".into()], &["tail".into()]).unwrap();
        assert_eq!(p, vec!["d", "..", "x", "tail"]);
    }

    #[test]
    fn open_follows_inner_links_and_refuses_escapes() {
        let tmp = tempfile::tempdir().unwrap();
        let root_dir = tmp.path().join("root");
        std::fs::create_dir_all(root_dir.join("real")).unwrap();
        std::fs::write(root_dir.join("real/f"), b"ok").unwrap();
        std::os::unix::fs::symlink("real", root_dir.join("inner")).unwrap();
        std::os::unix::fs::symlink(tmp.path(), root_dir.join("out")).unwrap();
        std::os::unix::fs::symlink("../..", root_dir.join("up")).unwrap();

        let root = Root::open(root_dir.to_str().unwrap()).unwrap();
        assert!(root.open_file("inner/f", libc::O_RDONLY).is_ok());
        let err = root.open_file("out/x", libc::O_RDONLY).unwrap_err();
        assert_eq!(err.to_string(), "openat out/x: path escapes from parent");
        let err = root.open_file("up/x", libc::O_RDONLY).unwrap_err();
        assert_eq!(err.to_string(), "openat up/x: path escapes from parent");
        let err = root.open_file("missing", libc::O_RDONLY).unwrap_err();
        assert_eq!(err.to_string(), "openat missing: no such file or directory");
    }
}
