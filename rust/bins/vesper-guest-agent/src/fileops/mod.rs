//! Guest file operations behind the `write_files`, `stat`, `read_file`,
//! `walk_dir` and `unlink_paths` RPCs (agent.go, fileops_unix.go).
//!
//! The agent runs as root; turns run as uid 1000 and can write to the
//! [`GUEST_WRITABLE_ROOTS`]. Operations on paths inside those trees never
//! follow a symlink out of them: writes walk the path with `O_NOFOLLOW`
//! ([`open_file_no_follow_under_root`]) and reads/unlinks resolve it with a
//! port of Go's `os.Root` ([`root::Root`]). Errors are Go's error values so
//! the host sees the text it saw from the Go agent.

pub mod goerr;
pub mod gopath;
pub mod root;
pub mod sys;

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;

use vesper_guest_proto::{DirEntry, FileWrite, StatResp};

use goerr::{OsError, quote};
use root::Root;

/// Directory trees untrusted turns (uid 1000) can write to. Root-privileged
/// file ops inside them are confined so guest-planted symlinks cannot
/// redirect writes, chowns, reads or unlinks onto system files (e.g. /etc).
pub const GUEST_WRITABLE_ROOTS: &[&str] = &["/workspace", "/home/node", "/tmp"];

/// Go's `confinedRootFor`: the writable root containing `abs_path` and the
/// path relative to it ("." for the root itself).
pub fn confined_root_for(roots: &[String], abs_path: &str) -> Option<(String, String)> {
    let clean = gopath::clean(abs_path);
    for r in roots {
        let rc = gopath::clean(r);
        if clean == rc {
            return Some((rc, ".".to_owned()));
        }
        let prefix = if rc == "/" {
            rc.clone()
        } else {
            format!("{rc}/")
        };
        if let Some(rel) = clean.strip_prefix(&prefix) {
            return Some((rc.clone(), rel.to_owned()));
        }
    }
    None
}

/// Go's `syscallMode`: the permission bits plus Go's setuid/setgid/sticky
/// flags. Unix's own 0o7000 bits in a Go `FileMode` are not mode bits.
#[allow(clippy::unnecessary_cast)] // mode_t is u16 on macOS.
pub fn syscall_mode(mode: u32) -> libc::mode_t {
    let mut m = mode & 0o777;
    if mode & GO_MODE_SETUID != 0 {
        m |= 0o4000;
    }
    if mode & GO_MODE_SETGID != 0 {
        m |= 0o2000;
    }
    if mode & GO_MODE_STICKY != 0 {
        m |= 0o1000;
    }
    m as libc::mode_t
}

const GO_MODE_DIR: u32 = 1 << 31;
const GO_MODE_SYMLINK: u32 = 1 << 27;
const GO_MODE_DEVICE: u32 = 1 << 26;
const GO_MODE_NAMED_PIPE: u32 = 1 << 25;
const GO_MODE_SOCKET: u32 = 1 << 24;
const GO_MODE_SETUID: u32 = 1 << 23;
const GO_MODE_SETGID: u32 = 1 << 22;
const GO_MODE_CHAR_DEVICE: u32 = 1 << 21;
const GO_MODE_STICKY: u32 = 1 << 20;

/// A Unix `st_mode` as Go's `os.FileMode`, which is what the wire carries.
#[allow(clippy::unnecessary_cast)] // mode_t is u16 on macOS.
pub fn go_file_mode(st_mode: u32) -> u32 {
    let mut m = st_mode & 0o777;
    let fmt = st_mode & libc::S_IFMT as u32;
    m |= match fmt {
        x if x == libc::S_IFBLK as u32 => GO_MODE_DEVICE,
        x if x == libc::S_IFCHR as u32 => GO_MODE_DEVICE | GO_MODE_CHAR_DEVICE,
        x if x == libc::S_IFDIR as u32 => GO_MODE_DIR,
        x if x == libc::S_IFIFO as u32 => GO_MODE_NAMED_PIPE,
        x if x == libc::S_IFLNK as u32 => GO_MODE_SYMLINK,
        x if x == libc::S_IFSOCK as u32 => GO_MODE_SOCKET,
        _ => 0,
    };
    if st_mode & libc::S_ISGID as u32 != 0 {
        m |= GO_MODE_SETGID;
    }
    if st_mode & libc::S_ISUID as u32 != 0 {
        m |= GO_MODE_SETUID;
    }
    if st_mode & libc::S_ISVTX as u32 != 0 {
        m |= GO_MODE_STICKY;
    }
    m
}

fn mtime_unix_ns(md: &std::fs::Metadata) -> i64 {
    md.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(md.mtime_nsec())
}

/// `os.Stat`.
pub fn os_stat(path: &str) -> Result<std::fs::Metadata, OsError> {
    std::fs::metadata(path).map_err(|e| OsError::path("stat", path, e.into()))
}

/// `os.Remove`: unlink, else rmdir, reporting the more useful error.
pub fn os_remove(path: &str) -> Result<(), OsError> {
    let e = match sys::unlinkat(libc::AT_FDCWD, path, 0) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    let e = match sys::unlinkat(libc::AT_FDCWD, path, libc::AT_REMOVEDIR) {
        Ok(()) => return Ok(()),
        Err(e1) if e1 != libc::ENOTDIR => e1,
        Err(_) => e,
    };
    Err(OsError::path("remove", path, OsError::Errno(e)))
}

/// `os.RemoveAll` (removeall_at.go).
pub fn os_remove_all(path: &str) -> Result<(), OsError> {
    if path.is_empty() {
        return Ok(());
    }
    if root::ends_with_dot(path) {
        return Err(OsError::path(
            "RemoveAll",
            path,
            OsError::Errno(libc::EINVAL),
        ));
    }
    match os_remove(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.is_not_exist() => return Ok(()),
        Err(_) => {}
    }
    let (parent_dir, base) = split_path(path);
    let parent = match sys::openat(
        libc::AT_FDCWD,
        &parent_dir,
        libc::O_RDONLY | libc::O_CLOEXEC,
        0,
    ) {
        Ok(fd) => fd,
        Err(libc::ENOENT) => return Ok(()),
        Err(e) => return Err(OsError::path("open", parent_dir, OsError::Errno(e))),
    };
    root::remove_all_from(parent.as_raw_fd(), &base).map_err(|mut e| {
        if let OsError::Path { path, .. } = &mut e {
            *path = format!("{parent_dir}/{path}");
        }
        e
    })
}

/// Go's os `splitPath` (path_unix.go).
fn split_path(path: &str) -> (String, String) {
    let mut path = path;
    let mut dirname = ".";
    while path.len() > 1 && path.starts_with("//") {
        path = &path[1..];
    }
    let trimmed_len = {
        let b = path.as_bytes();
        let mut i = b.len();
        while i > 1 && b[i - 1] == b'/' {
            i -= 1;
        }
        i
    };
    let path = &path[..trimmed_len];
    let mut basename = path;
    if let Some(i) = path.rfind('/') {
        dirname = if i == 0 { &path[..1] } else { &path[..i] };
        basename = &path[i + 1..];
    }
    (dirname.to_owned(), basename.to_owned())
}

/// Go's `openFileNoFollowUnderRoot` (fileops_unix.go): walks `rel` under
/// `root_dir` one component at a time with `O_NOFOLLOW|O_DIRECTORY`,
/// creating missing parents (chowning only directories it created), then
/// opens the leaf with `O_NOFOLLOW`. Any symlink component fails with ELOOP.
/// Returns the descriptor and Go's name for it.
pub fn open_file_no_follow_under_root(
    root_dir: &str,
    rel: &str,
    mode: u32,
    uid: i64,
    gid: i64,
) -> Result<(OwnedFd, String), OsError> {
    if rel.is_empty() || rel == "." {
        return Err(OsError::msg(format!(
            "cannot write directly to root {}",
            quote(root_dir)
        )));
    }
    let mut dirfd = sys::openat(
        libc::AT_FDCWD,
        root_dir,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        0,
    )
    .map_err(OsError::Errno)?;

    let cleaned = gopath::clean(rel);
    let parts: Vec<&str> = cleaned.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return Err(OsError::msg(format!(
            "invalid relative guest path {}",
            quote(rel)
        )));
    }
    let dir_flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let (base, dirs) = match parts.split_last() {
        Some(split) => split,
        None => {
            return Err(OsError::msg(format!(
                "invalid relative guest path {}",
                quote(rel)
            )));
        }
    };
    for part in dirs {
        let next = match sys::openat(dirfd.as_raw_fd(), part, dir_flags, 0) {
            Err(libc::ENOENT) => {
                match sys::mkdirat(dirfd.as_raw_fd(), part, 0o755) {
                    Ok(()) | Err(libc::EEXIST) => {}
                    Err(e) => return Err(OsError::Errno(e)),
                }
                let opened = sys::openat(dirfd.as_raw_fd(), part, dir_flags, 0);
                if let Ok(fd) = &opened
                    && (uid > 0 || gid > 0)
                {
                    // Best effort, as in Go: the write still lands.
                    let _ = sys::fchown(fd.as_raw_fd(), uid, gid);
                }
                opened
            }
            other => other,
        };
        dirfd = next.map_err(|e| {
            OsError::msg(format!(
                "open dir {} under {root_dir}: {}",
                quote(part),
                OsError::Errno(e)
            ))
        })?;
    }
    let fd = sys::openat(
        dirfd.as_raw_fd(),
        base,
        libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        mode,
    )
    .map_err(OsError::Errno)?;
    Ok((fd, gopath::join(&[root_dir, rel])))
}

/// Go's `writeGuestFileConfined`.
fn write_guest_file_confined(
    root_dir: &str,
    rel: &str,
    fw: &FileWrite,
    mode: u32,
) -> Result<(), OsError> {
    let (fd, name) = open_file_no_follow_under_root(root_dir, rel, mode, fw.uid, fw.gid)?;
    let st = sys::fstat(fd.as_raw_fd())
        .map_err(|e| OsError::path("stat", name.clone(), OsError::Errno(e)))?;
    if !sys::is_regular(&st) {
        return Err(OsError::msg(format!(
            "refusing to write non-regular file {}",
            quote(&fw.path)
        )));
    }
    let mut f = File::from(fd);
    f.write_all(&fw.data)
        .map_err(|e| OsError::path("write", name.clone(), e.into()))?;
    sys::fchmod(f.as_raw_fd(), syscall_mode(mode))
        .map_err(|e| OsError::path("chmod", name.clone(), OsError::Errno(e)))?;
    if fw.uid > 0 || fw.gid > 0 {
        sys::fchown(f.as_raw_fd(), fw.uid, fw.gid)
            .map_err(|e| OsError::path("chown", name.clone(), OsError::Errno(e)))?;
    }
    sys::close(OwnedFd::from(f)).map_err(|e| OsError::path("close", name, OsError::Errno(e)))
}

/// Go's `mkdirAllChown`: creates the missing ancestors of `dir`, chowning
/// each one it creates.
fn mkdir_all_chown(dir: &str, mode: libc::mode_t, uid: i64, gid: i64) -> Result<(), OsError> {
    let clean = gopath::clean(dir);
    let mut missing = Vec::new();
    let mut cur = clean;
    loop {
        if std::fs::metadata(&cur).is_ok() {
            break;
        }
        let parent = gopath::dir(&cur);
        missing.push(cur.clone());
        if parent == cur {
            break;
        }
        cur = parent;
    }
    for m in missing.iter().rev() {
        match sys::mkdirat(libc::AT_FDCWD, m, mode) {
            Ok(()) | Err(libc::EEXIST) => {}
            Err(e) => return Err(OsError::path("mkdir", m.clone(), OsError::Errno(e))),
        }
        if uid > 0 || gid > 0 {
            let _ = sys::lchown(m, uid, gid);
        }
    }
    Ok(())
}

/// Go's `writeGuestFiles`.
pub fn write_guest_files(roots: &[String], files: &[FileWrite]) -> Result<(), OsError> {
    for fw in files {
        if fw.path.is_empty() || !gopath::is_abs(&fw.path) {
            return Err(OsError::msg(format!(
                "invalid guest file path {}",
                quote(&fw.path)
            )));
        }
        let mode = if fw.mode == 0 { 0o644 } else { fw.mode };
        if let Some((root_dir, rel)) = confined_root_for(roots, &fw.path) {
            write_guest_file_confined(&root_dir, &rel, fw, mode)?;
            continue;
        }
        mkdir_all_chown(&gopath::dir(&fw.path), 0o755, fw.uid, fw.gid)?;
        let fd = sys::openat(
            libc::AT_FDCWD,
            &fw.path,
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            #[allow(clippy::useless_conversion)] // mode_t is u16 on macOS.
            u32::from(syscall_mode(mode)),
        )
        .map_err(|e| OsError::path("open", fw.path.clone(), OsError::Errno(e)))?;
        let mut f = File::from(fd);
        f.write_all(&fw.data)
            .map_err(|e| OsError::path("write", fw.path.clone(), e.into()))?;
        // Best effort outside the writable roots, as in Go.
        let _ = sys::fchmod(f.as_raw_fd(), syscall_mode(mode));
        if fw.uid > 0 || fw.gid > 0 {
            let _ = sys::fchown(f.as_raw_fd(), fw.uid, fw.gid);
        }
        sys::close(OwnedFd::from(f))
            .map_err(|e| OsError::path("close", fw.path.clone(), OsError::Errno(e)))?;
    }
    Ok(())
}

/// Go's `statGuestFile`: any error reads as "does not exist".
pub fn stat_guest_file(p: &str) -> StatResp {
    match std::fs::metadata(p) {
        Err(_) => StatResp::default(),
        Ok(md) => StatResp {
            exists: true,
            is_dir: md.is_dir(),
            is_regular: md.is_file(),
            size: i64::try_from(md.size()).unwrap_or(i64::MAX),
            mode: go_file_mode(md.mode()),
            mod_time_unix_ns: mtime_unix_ns(&md),
        },
    }
}

/// The one path outside the writable roots whose symlinks are followed:
/// ~/.nix-profile is legitimately a symlink chain into /nix/store.
const NIX_PROFILE_MANIFEST: &str = "/home/node/.nix-profile/manifest.json";

/// Go's `openGuestFileForRead`. Returns the file and its name for later
/// read/seek errors.
pub fn open_guest_file_for_read(roots: &[String], p: &str) -> Result<(File, String), OsError> {
    let clean = gopath::clean(p);
    if clean == NIX_PROFILE_MANIFEST {
        let real = std::fs::canonicalize(&clean)
            .map_err(|e| OsError::path("lstat", clean.clone(), e.into()))?;
        let real = real.to_string_lossy();
        for allowed_root in ["/home/node", "/nix/store"] {
            if let Some(rel) = real.strip_prefix(&format!("{allowed_root}/")) {
                return Root::open(allowed_root)?.open_file(rel, libc::O_RDONLY);
            }
        }
        return Err(OsError::msg(format!(
            "refusing symlink target outside /home/node or /nix/store: {}",
            quote(&clean)
        )));
    }
    if let Some((root_dir, rel)) = confined_root_for(roots, &clean) {
        if rel == "." || rel.is_empty() {
            return Err(OsError::msg(format!(
                "cannot read directory root {}",
                quote(&root_dir)
            )));
        }
        let (f, name) = Root::open(&root_dir)?.open_file(&rel, libc::O_RDONLY)?;
        let st = sys::fstat(f.as_raw_fd())
            .map_err(|e| OsError::path("stat", name.clone(), OsError::Errno(e)))?;
        if !sys::is_regular(&st) {
            return Err(OsError::msg(format!(
                "refusing to read non-regular file {}",
                quote(&clean)
            )));
        }
        return Ok((f, name));
    }
    let fd = sys::openat(libc::AT_FDCWD, &clean, libc::O_RDONLY | libc::O_CLOEXEC, 0)
        .map_err(|e| OsError::path("open", clean.clone(), OsError::Errno(e)))?;
    Ok((File::from(fd), clean))
}

/// Go's `walkGuestDir` (`filepath.WalkDir` with every error skipped).
/// `Ok(None)` is Go's nil slice: the root does not exist.
pub fn walk_guest_dir(root: &str, max_depth: i64) -> Result<Option<Vec<DirEntry>>, OsError> {
    match os_stat(root) {
        Ok(_) => {}
        Err(e) if e.is_not_exist() => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut out = Vec::new();
    // WalkDir starts from Lstat(root): a symlinked root is not descended.
    if let Ok(md) = std::fs::symlink_metadata(root)
        && md.is_dir()
    {
        walk_dir(root, &gopath::clean(root), max_depth, &mut out);
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(if out.is_empty() { None } else { Some(out) })
}

fn walk_dir(dir: &str, clean_root: &str, max_depth: i64, out: &mut Vec<DirEntry>) {
    // os.ReadDir: whatever was read, sorted by name; errors are skipped.
    let mut entries: Vec<(String, bool)> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .map(|e| {
                let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                (e.file_name().to_string_lossy().into_owned(), is_dir)
            })
            .collect(),
        Err(_) => return,
    };
    entries.sort();
    for (name, is_dir) in entries {
        let p = gopath::join(&[dir, &name]);
        let rel = match clean_root {
            "." => p.clone(),
            "/" => p[1..].to_owned(),
            r => p.get(r.len() + 1..).unwrap_or_default().to_owned(),
        };
        if max_depth > 0 {
            let depth = i64::try_from(rel.matches('/').count()).unwrap_or(i64::MAX) + 1;
            if depth > max_depth {
                continue;
            }
        }
        let Ok(md) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        out.push(DirEntry {
            rel,
            is_dir,
            size: i64::try_from(md.size()).unwrap_or(i64::MAX),
            mode: go_file_mode(md.mode()),
            mod_time_unix_ns: mtime_unix_ns(&md),
        });
        if is_dir {
            walk_dir(&p, clean_root, max_depth, out);
        }
    }
}

/// Go's `unlinkGuestPaths`: removes every path, reporting the first error.
pub fn unlink_guest_paths(
    roots: &[String],
    paths: &[String],
    recursive: bool,
) -> Result<(), OsError> {
    let mut first_err: Option<OsError> = None;
    for p in paths {
        if p.is_empty() || p == "/" {
            continue;
        }
        let res = if let Some((root_dir, rel)) = confined_root_for(roots, p) {
            if rel == "." || rel.is_empty() {
                continue;
            }
            let root = match Root::open(&root_dir) {
                Ok(r) => r,
                Err(e) => {
                    if !e.is_not_exist() {
                        first_err.get_or_insert(e);
                    }
                    continue;
                }
            };
            if recursive {
                root.remove_all(&rel)
            } else {
                match root.remove(&rel) {
                    Err(e) if e.is_not_exist() => Ok(()),
                    other => other,
                }
            }
        } else if recursive {
            os_remove_all(p)
        } else {
            match os_remove(p) {
                Err(e) if e.is_not_exist() => Ok(()),
                other => other,
            }
        };
        if let Err(e) = res {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confined_root_for_matches_prefixes_only_on_boundaries() {
        let roots: Vec<String> = GUEST_WRITABLE_ROOTS.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            confined_root_for(&roots, "/tmp/a/../b"),
            Some(("/tmp".into(), "b".into()))
        );
        assert_eq!(
            confined_root_for(&roots, "/workspace"),
            Some(("/workspace".into(), ".".into()))
        );
        assert_eq!(confined_root_for(&roots, "/tmpfoo/x"), None);
        assert_eq!(confined_root_for(&roots, "/etc/passwd"), None);
    }

    #[test]
    fn split_path_matches_go() {
        assert_eq!(split_path("/a/b/"), ("/a".into(), "b".into()));
        assert_eq!(split_path("/a"), ("/".into(), "a".into()));
        assert_eq!(split_path("a"), (".".into(), "a".into()));
    }

    #[test]
    #[allow(clippy::unnecessary_cast)] // mode_t is u16 on macOS.
    fn go_file_mode_encodes_type_bits() {
        assert_eq!(
            go_file_mode(libc::S_IFDIR as u32 | 0o755),
            (1 << 31) | 0o755
        );
        assert_eq!(go_file_mode(libc::S_IFREG as u32 | 0o644), 0o644);
        assert_eq!(syscall_mode(0o4755), 0o755);
    }
}
