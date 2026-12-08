//! A directory handle that never escapes its root, standing in for Go's
//! `os.Root` (used by `backend.go`, `outbox.go` and `microvm_hostfolders.go`).
//!
//! The roots handed to it are host folders shared with an untrusted guest,
//! which can create and swap links and directories while the host works in
//! them. So, like Go's Unix `os.Root`, nothing here checks a path string and
//! then uses it: [`Root`] holds a descriptor for the root directory and walks
//! every path one component at a time with
//! `openat(O_NOFOLLOW | O_DIRECTORY | O_CLOEXEC)`, reading each symbolic link
//! it meets with `readlinkat` and resolving the target itself. A target that
//! is absolute or climbs above the root fails with "path escapes from parent";
//! at most 8 links are followed (`ELOOP` after that). A `..` component never
//! opens `..`: the path is rewritten and resolution restarts at the root, so a
//! directory moved after it was opened can't lead outside. The operation then
//! runs relative to the descriptor of the final component's parent (`openat`,
//! `fstatat(AT_SYMLINK_NOFOLLOW)`, `mkdirat`, `unlinkat`), so swapping a
//! checked directory for a link can't redirect it.
//!
//! As in Go, [`Root::open_file`], [`Root::read_dir`], [`Root::stat`],
//! [`Root::create_truncate`] and [`Root::write_file`] follow a link in the
//! final component (when it stays inside the root); [`Root::lstat`],
//! [`Root::remove`] and [`Root::mkdir`] act on the link itself;
//! [`Root::mkdir_all`] succeeds on a final link only when it resolves to a
//! directory inside the root.

use std::ffi::{CStr, CString};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;

/// The message of the error returned for a path that leaves the root (Go's
/// `errPathEscapes`).
const ESCAPES: &str = "path escapes from parent";

/// Most symbolic links followed while resolving one path (Go's
/// `rootMaxSymlinks`, POSIX's `_POSIX_SYMLOOP_MAX`).
const MAX_SYMLINKS: usize = 8;

/// A path is abandoned with `ENAMETOOLONG` once it has taken more than
/// `MAX_STEPS` steps *and* restarted (for `..`) more than `MAX_RESTARTS`
/// times, bounding the opens a hostile path can cause.
const MAX_STEPS: usize = 255;
const MAX_RESTARTS: usize = 8;

/// `do_in_root` flag: don't give a trailing slash its special handling.
const NO_HANDLE_TERMINAL_SLASH: u8 = 1 << 0;
/// `do_in_root` flag: the operation creates a directory, so with a trailing
/// slash the final component may not exist yet.
const CREATING_DIRECTORY: u8 = 1 << 1;

/// Flags for `mkdir` and `mkdir_all`. Linux (like OpenBSD) doesn't follow
/// `link` on `mkdir link/`, so there the trailing slash is left alone, as Go
/// does to match the platform.
const MKDIR_FLAGS: u8 = if cfg!(any(
    target_os = "linux",
    target_os = "android",
    target_os = "openbsd"
)) {
    CREATING_DIRECTORY | NO_HANDLE_TERMINAL_SLASH
} else {
    CREATING_DIRECTORY
};

/// Widens a `mode_t` (`u32` on Linux, `u16` on macOS) to `u32`.
#[allow(clippy::unnecessary_cast)] // a no-op only where mode_t is u32
fn mode_bits(mode: libc::mode_t) -> u32 {
    mode as u32
}

/// A directory whose contents are reached only through [`Root`]'s methods.
///
/// Clones share one descriptor, which is closed when the last one drops.
#[derive(Debug, Clone)]
pub struct Root {
    fd: Arc<OwnedFd>,
}

/// The type of a file as `lstat` reports it, so a link is neither a regular
/// file nor a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootFileType {
    /// The `S_IFMT` bits of `st_mode`.
    fmt: u32,
}

impl RootFileType {
    fn from_mode(mode: u32) -> Self {
        RootFileType {
            fmt: mode & mode_bits(libc::S_IFMT),
        }
    }

    /// Maps a `readdir` `d_type`; `None` for `DT_UNKNOWN` (or anything
    /// unexpected), when the caller has to `fstatat` the entry instead.
    fn from_dirent_type(d_type: u8) -> Option<Self> {
        let fmt = match d_type {
            libc::DT_REG => libc::S_IFREG,
            libc::DT_DIR => libc::S_IFDIR,
            libc::DT_LNK => libc::S_IFLNK,
            libc::DT_FIFO => libc::S_IFIFO,
            libc::DT_SOCK => libc::S_IFSOCK,
            libc::DT_CHR => libc::S_IFCHR,
            libc::DT_BLK => libc::S_IFBLK,
            _ => return None,
        };
        Some(RootFileType::from_mode(mode_bits(fmt)))
    }

    pub fn is_dir(&self) -> bool {
        self.fmt == mode_bits(libc::S_IFDIR)
    }

    pub fn is_file(&self) -> bool {
        self.fmt == mode_bits(libc::S_IFREG)
    }

    pub fn is_symlink(&self) -> bool {
        self.fmt == mode_bits(libc::S_IFLNK)
    }
}

/// What `fstatat` reported for a file in the root. (A `std::fs::Metadata`
/// can't be built from a `stat`, and getting one through std would mean
/// opening or re-resolving the path.)
#[derive(Debug, Clone, Copy)]
pub struct RootMetadata {
    mode: u32,
    size: u64,
}

impl RootMetadata {
    fn from_stat(st: &libc::stat) -> Self {
        RootMetadata {
            mode: mode_bits(st.st_mode),
            // A negative size isn't possible for a real file; report 0.
            size: u64::try_from(st.st_size).unwrap_or(0),
        }
    }

    pub fn file_type(&self) -> RootFileType {
        RootFileType::from_mode(self.mode)
    }

    pub fn is_dir(&self) -> bool {
        self.file_type().is_dir()
    }

    pub fn is_file(&self) -> bool {
        self.file_type().is_file()
    }

    pub fn is_symlink(&self) -> bool {
        self.file_type().is_symlink()
    }

    /// The size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The permission bits (and setuid/setgid/sticky), as std reports them.
    pub fn permissions(&self) -> fs::Permissions {
        fs::Permissions::from_mode(self.mode & 0o7777)
    }
}

/// One directory entry; the type comes from `lstat`, so a link is not a
/// regular file or directory.
#[derive(Debug, Clone)]
pub struct RootEntry {
    pub name: String,
    pub file_type: RootFileType,
}

impl Root {
    /// Opens `dir` as a root, following links in `dir` itself (as Go's
    /// `os.OpenRoot` does). Fails when it is not a directory.
    pub fn open(dir: &Path) -> io::Result<Root> {
        // std opens with O_CLOEXEC; O_DIRECTORY refuses anything but a
        // directory without opening it (a FIFO would block).
        let f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(dir)
            .map_err(|e| path_error("open", &dir.to_string_lossy(), e))?;
        Ok(Root {
            fd: Arc::new(OwnedFd::from(f)),
        })
    }

    /// `lstat`: metadata of `rel` without following a final link.
    pub fn lstat(&self, rel: &Path) -> io::Result<RootMetadata> {
        self.stat_impl(rel, false)
    }

    /// `stat`: metadata of `rel`, following a final link inside the root.
    pub fn stat(&self, rel: &Path) -> io::Result<RootMetadata> {
        self.stat_impl(rel, true)
    }

    fn stat_impl(&self, rel: &Path, follow: bool) -> io::Result<RootMetadata> {
        self.do_in_root(rel, 0, root_open_dir, |dir, name, _| {
            let st = sys_fstatat(dir, name, libc::AT_SYMLINK_NOFOLLOW).map_err(Step::Fail)?;
            let md = RootMetadata::from_stat(&st);
            if follow && md.is_symlink() {
                return Err(check_symlink(dir, name, errno(libc::ELOOP)));
            }
            Ok(md)
        })
        .map_err(|f| f.into_io("statat", rel))
    }

    /// Opens `rel` for reading, following links that stay inside the root.
    pub fn open_file(&self, rel: &Path) -> io::Result<File> {
        self.open_impl(rel, libc::O_RDONLY, 0)
    }

    /// Opens `rel` write-only, creating (with `mode`) and truncating it. A
    /// final link is followed, so a dangling link inside the root creates
    /// its target.
    pub fn create_truncate(&self, rel: &Path, mode: u32) -> io::Result<File> {
        self.open_impl(rel, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, mode)
    }

    /// Writes `data` to `rel`, creating it with `mode` and truncating it.
    pub fn write_file(&self, rel: &Path, data: &[u8], mode: u32) -> io::Result<()> {
        let mut f = self.create_truncate(rel, mode)?;
        f.write_all(data)
    }

    /// Go's `rootOpenFileNolog`: `openat(O_NOFOLLOW)`, and when that hits a
    /// link, resolve the link and try again with its target.
    fn open_impl(&self, rel: &Path, flags: libc::c_int, mode: u32) -> io::Result<File> {
        check_perm("openat", rel, mode)?;
        let create_excl = flags & (libc::O_CREAT | libc::O_EXCL) == (libc::O_CREAT | libc::O_EXCL);
        self.do_in_root(rel, 0, root_open_dir, |dir, name, _| {
            match sys_openat(dir, name, libc::O_NOFOLLOW | flags, mode) {
                Ok(fd) => Ok(File::from(fd)),
                // Never follow a link for O_CREAT|O_EXCL, whatever the error.
                Err(e) if create_excl && e.raw_os_error() == Some(libc::ELOOP) => {
                    Err(Step::Fail(errno(libc::EEXIST)))
                }
                Err(e)
                    if !create_excl
                        && (is_no_follow_err(&e) || e.raw_os_error() == Some(libc::ENOTDIR)) =>
                {
                    Err(check_symlink(dir, name, e))
                }
                Err(e) => Err(Step::Fail(e)),
            }
        })
        .map_err(|f| f.into_io("openat", rel))
    }

    /// Lists a directory (following links inside the root to reach it).
    /// Entry types come from `readdir` or `fstatat`, never following links.
    pub fn read_dir(&self, rel: &Path) -> io::Result<Vec<RootEntry>> {
        let fd = self
            .do_in_root(rel, 0, root_open_dir, |dir, name, _| {
                root_open_dir(dir, name)
            })
            .map_err(|f| f.into_io("openat", rel))?;
        read_dir_fd(fd).map_err(|e| path_error("readdirent", &rel.to_string_lossy(), e))
    }

    /// Removes a file, link or empty directory (never following a final
    /// link).
    pub fn remove(&self, rel: &Path) -> io::Result<()> {
        self.do_in_root(rel, 0, root_open_dir, |dir, name, _| {
            remove_at(dir, name).map_err(Step::Fail)
        })
        .map_err(|f| f.into_io("removeat", rel))
    }

    /// Creates one directory with `mode` (before umask). A final link is not
    /// followed: it already exists.
    pub fn mkdir(&self, rel: &Path, mode: u32) -> io::Result<()> {
        check_perm("mkdirat", rel, mode)?;
        self.do_in_root(rel, MKDIR_FLAGS, root_open_dir, |dir, name, _| {
            sys_mkdirat(dir, name, mode).map_err(Step::Fail)
        })
        .map_err(|f| f.into_io("mkdirat", rel))
    }

    /// Creates a directory and its missing parents with `mode` (before
    /// umask). Succeeds when it already exists as a directory, or as a link
    /// that resolves to one inside the root.
    pub fn mkdir_all(&self, rel: &Path, mode: u32) -> io::Result<()> {
        check_perm("mkdirat", rel, mode)?;
        // Intermediate components: open, creating them when missing. Another
        // thread or the guest may create one between the two calls, so
        // EEXIST from mkdirat is fine and the open is retried once.
        let open_dir = |parent: BorrowedFd<'_>, name: &CStr| -> Result<OwnedFd, Step> {
            match root_open_dir(parent, name) {
                Ok(fd) => return Ok(fd),
                Err(Step::Link(target)) => return Err(Step::Link(target)),
                Err(Step::Fail(e) | Step::OpFail(_, e)) => {
                    if e.kind() != io::ErrorKind::NotFound {
                        return Err(Step::OpFail("openat", e));
                    }
                }
            }
            match sys_mkdirat(parent, name, mode) {
                Err(e) if e.raw_os_error() != Some(libc::EEXIST) => {
                    return Err(Step::OpFail("mkdirat", e));
                }
                _ => {}
            }
            match root_open_dir(parent, name) {
                Err(Step::Fail(e) | Step::OpFail(_, e)) => Err(Step::OpFail("openat", e)),
                other => other,
            }
        };
        let last = |parent: BorrowedFd<'_>, name: &CStr, _: bool| -> Result<(), Step> {
            let Err(err) = sys_mkdirat(parent, name, mode) else {
                return Ok(());
            };
            if err.raw_os_error() != Some(libc::EEXIST) {
                return Err(Step::OpFail("mkdirat", err));
            }
            let Ok(st) = sys_fstatat(parent, name, libc::AT_SYMLINK_NOFOLLOW) else {
                return Err(Step::OpFail("mkdirat", err));
            };
            let md = RootMetadata::from_stat(&st);
            if md.is_dir() {
                return Ok(());
            }
            if !md.is_symlink() {
                return Err(Step::OpFail("mkdirat", err));
            }
            // A link: succeed when it resolves to a directory, but don't
            // create the target when it doesn't exist (as Go does).
            match self.stat(rel) {
                Ok(md) if md.is_dir() => Ok(()),
                Ok(_) => Err(Step::OpFail("mkdirat", errno(libc::ENOTDIR))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Step::OpFail("mkdirat", err)),
                // EPERM, ELOOP, an escape: more useful than EEXIST.
                Err(e) => Err(Step::OpFail("mkdirat", e)),
            }
        };
        self.do_in_root(rel, MKDIR_FLAGS, open_dir, last)
            .map_err(|f| f.into_io("mkdirat", rel))
    }

    /// Go's `doInRoot`: resolves `rel` inside the root and calls `f` with the
    /// descriptor of the directory holding the final component, that
    /// component's name and whether `rel` ended in a slash.
    ///
    /// `open_dir` opens each intermediate component. Either callback may
    /// return [`Step::Link`] to say the component is a link to follow, in
    /// which case its target is spliced into the path and resolution goes
    /// on (from the root when the target changes components already walked).
    fn do_in_root<T>(
        &self,
        rel: &Path,
        flags: u8,
        mut open_dir: impl FnMut(BorrowedFd<'_>, &CStr) -> Result<OwnedFd, Step>,
        mut f: impl FnMut(BorrowedFd<'_>, &CStr, bool) -> Result<T, Step>,
    ) -> Result<T, Failure> {
        let (mut parts, mut ends_in_slash) =
            split_path_in_root(rel.as_os_str().as_bytes(), &[], &[]).map_err(Failure::Plain)?;
        let root_fd = self.fd.as_fd();
        // The directory the next component is opened in; `None` is the root.
        let mut cur: Option<OwnedFd> = None;
        let mut i = 0;
        let mut steps = 0;
        let mut restarts = 0;
        let mut symlinks = 0;
        loop {
            steps += 1;
            if steps > MAX_STEPS && restarts > MAX_RESTARTS {
                return Err(Failure::Plain(errno(libc::ENAMETOOLONG)));
            }

            if parts[i].as_bytes() == b".." {
                // Drop the components the ".."s cancel and start over from
                // the root: opening ".." could leave a directory that moved.
                restarts += 1;
                let mut end = i + 1;
                while end < parts.len() && parts[end].as_bytes() == b".." {
                    end += 1;
                }
                let count = end - i;
                if count > i {
                    return Err(Failure::Plain(escapes()));
                }
                parts.drain(i - count..end);
                if parts.is_empty() {
                    parts.push(c".".to_owned());
                }
                i = 0;
                cur = None;
                continue;
            }

            let dir = cur.as_ref().map_or(root_fd, |fd| fd.as_fd());
            let step = if i == parts.len() - 1 {
                let mut pre = Ok(());
                if ends_in_slash && flags & NO_HANDLE_TERMINAL_SLASH == 0 {
                    // "name/" must be a directory, or a link to resolve.
                    match sys_fstatat(dir, &parts[i], libc::AT_SYMLINK_NOFOLLOW) {
                        Err(e)
                            if e.kind() == io::ErrorKind::NotFound
                                && flags & CREATING_DIRECTORY != 0 => {}
                        Err(e) => return Err(Failure::Plain(e)),
                        Ok(st) => {
                            let ft = RootMetadata::from_stat(&st).file_type();
                            if ft.is_symlink() {
                                pre = Err(check_symlink(dir, &parts[i], errno(libc::ENOTDIR)));
                            } else if !ft.is_dir() {
                                return Err(Failure::Plain(errno(libc::ENOTDIR)));
                            }
                        }
                    }
                }
                match pre {
                    Ok(()) => match f(dir, &parts[i], ends_in_slash) {
                        Ok(v) => return Ok(v),
                        Err(s) => Err(s),
                    },
                    Err(s) => Err(s),
                }
            } else {
                match open_dir(dir, &parts[i]) {
                    Ok(fd) => {
                        cur = Some(fd);
                        Ok(())
                    }
                    Err(s) => Err(s),
                }
            };

            match step {
                Ok(()) => i += 1,
                Err(Step::Link(target)) => {
                    symlinks += 1;
                    if symlinks > MAX_SYMLINKS {
                        return Err(Failure::Plain(errno(libc::ELOOP)));
                    }
                    let last = i == parts.len() - 1;
                    let (new_parts, new_slash) =
                        split_path_in_root(&target, &parts[..i], &parts[i + 1..])
                            .map_err(Failure::Plain)?;
                    if last && new_slash {
                        // A final link whose target ends in a slash makes
                        // the path end in one.
                        ends_in_slash = true;
                    }
                    if new_parts.len() < i || new_parts[..i] != parts[..i] {
                        // The target rewrote components already walked.
                        i = 0;
                        cur = None;
                    }
                    parts = new_parts;
                }
                Err(Step::Fail(e)) => return Err(Failure::Plain(e)),
                Err(Step::OpFail(op, e)) => {
                    return Err(Failure::Op {
                        op,
                        path: join_parts(&parts[..=i]),
                        err: e,
                    });
                }
            }
        }
    }
}

/// How one resolution step (opening a component, or the final operation)
/// ended when it didn't succeed.
enum Step {
    /// The component is a link with this target, to be followed.
    Link(Vec<u8>),
    /// The operation failed.
    Fail(io::Error),
    /// The operation failed as `op` on the path walked so far (Go's
    /// `*PathError` from a callback, whose path `doInRoot` fills in).
    OpFail(&'static str, io::Error),
}

/// Why `do_in_root` failed.
enum Failure {
    /// Reported against the caller's operation and path.
    Plain(io::Error),
    /// Reported against `op` on the resolved `path`.
    Op {
        op: &'static str,
        path: String,
        err: io::Error,
    },
}

impl Failure {
    fn into_io(self, op: &'static str, rel: &Path) -> io::Error {
        match self {
            Failure::Plain(e) => path_error(op, &rel.to_string_lossy(), e),
            Failure::Op { op, path, err } => path_error(op, &path, err),
        }
    }
}

/// Go's `*PathError`: "op path: err", keeping `err`'s kind so callers can
/// still match `NotFound` and friends.
#[derive(Debug)]
struct PathError {
    op: &'static str,
    path: String,
    err: io::Error,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.op, self.path, self.err)
    }
}

impl std::error::Error for PathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.err)
    }
}

fn path_error(op: &'static str, path: &str, err: io::Error) -> io::Error {
    io::Error::new(
        err.kind(),
        PathError {
            op,
            path: path.to_string(),
            err,
        },
    )
}

fn escapes() -> io::Error {
    io::Error::other(ESCAPES)
}

fn errno(code: libc::c_int) -> io::Error {
    io::Error::from_raw_os_error(code)
}

/// Go refuses modes beyond the nine permission bits.
fn check_perm(op: &'static str, rel: &Path, mode: u32) -> io::Result<()> {
    if mode & 0o777 != mode {
        return Err(path_error(
            op,
            &rel.to_string_lossy(),
            io::Error::new(io::ErrorKind::InvalidInput, "unsupported file mode"),
        ));
    }
    Ok(())
}

/// The error `openat(O_NOFOLLOW)` gives for a link (FreeBSD uses EMLINK).
fn is_no_follow_err(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ELOOP | libc::EMLINK))
}

fn join_parts(parts: &[CString]) -> String {
    let joined: Vec<&[u8]> = parts.iter().map(|p| p.as_bytes()).collect();
    String::from_utf8_lossy(&joined.join(&b'/')).into_owned()
}

/// Go's `splitPathInRoot`: splits `s` into components between `prefix` and
/// `suffix`, dropping "." components except a final one, and reports
/// whether `s` ended in a slash. Empty and absolute paths are refused.
fn split_path_in_root(
    s: &[u8],
    prefix: &[CString],
    suffix: &[CString],
) -> io::Result<(Vec<CString>, bool)> {
    if s.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty path"));
    }
    if s[0] == b'/' {
        return Err(escapes());
    }
    let mut parts = prefix.to_vec();
    let (mut i, mut j) = (0, 1);
    let ends_in_slash = loop {
        if j < s.len() && s[j] != b'/' {
            j += 1;
            continue;
        }
        parts.push(CString::new(&s[i..j]).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte")
        })?);
        let part_end = j;
        while j < s.len() && s[j] == b'/' {
            j += 1;
        }
        if j == s.len() {
            break part_end < s.len();
        }
        if parts.last().is_some_and(|p| p.as_bytes() == b".") {
            parts.pop();
        }
        i = j;
    };
    if !suffix.is_empty() && parts.last().is_some_and(|p| p.as_bytes() == b".") {
        parts.pop();
    }
    parts.extend_from_slice(suffix);
    if parts.is_empty() {
        parts.push(c".".to_owned());
    }
    Ok((parts, ends_in_slash))
}

/// Go's `checkSymlink`: when `name` is a link, the step is following it;
/// otherwise it fails with `orig`.
fn check_symlink(dir: BorrowedFd<'_>, name: &CStr, orig: io::Error) -> Step {
    match sys_readlinkat(dir, name) {
        Ok(target) => Step::Link(target),
        Err(_) => Step::Fail(orig),
    }
}

/// Go's `rootOpenDir`: opens directory `name` in `parent` without following
/// a link (a link is reported as [`Step::Link`]).
fn root_open_dir(parent: BorrowedFd<'_>, name: &CStr) -> Result<OwnedFd, Step> {
    match sys_openat(
        parent,
        name,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_DIRECTORY,
        0,
    ) {
        Ok(fd) => Ok(fd),
        Err(e) if is_no_follow_err(&e) || e.raw_os_error() == Some(libc::ENOTDIR) => {
            Err(check_symlink(parent, name, e))
        }
        // ENOTSUP and EOPNOTSUPP are the same errno on Linux, not on macOS.
        Err(e)
            if e.raw_os_error() == Some(libc::ENOTSUP)
                || e.raw_os_error() == Some(libc::EOPNOTSUPP) =>
        {
            // A non-final component that isn't a directory.
            Err(Step::Fail(errno(libc::ENOTDIR)))
        }
        Err(e) => Err(Step::Fail(e)),
    }
}

/// Go's `removeat`: unlink as a file, then as a directory, reporting the
/// more useful of the two errors.
fn remove_at(dir: BorrowedFd<'_>, name: &CStr) -> io::Result<()> {
    let Err(file_err) = sys_unlinkat(dir, name, 0) else {
        return Ok(());
    };
    let Err(dir_err) = sys_unlinkat(dir, name, libc::AT_REMOVEDIR) else {
        return Ok(());
    };
    if dir_err.raw_os_error() != Some(libc::ENOTDIR) {
        return Err(dir_err);
    }
    Err(file_err)
}

/// Lists the open directory `fd` (which it consumes), skipping "." and "..".
fn read_dir_fd(fd: OwnedFd) -> io::Result<Vec<RootEntry>> {
    let stream = DirStream::new(fd)?;
    let mut out = Vec::new();
    while let Some((name, d_type)) = stream.next_entry()? {
        if name.as_bytes() == b"." || name.as_bytes() == b".." {
            continue;
        }
        let file_type = match RootFileType::from_dirent_type(d_type) {
            Some(t) => t,
            None => match sys_fstatat(stream.fd(), &name, libc::AT_SYMLINK_NOFOLLOW) {
                Ok(st) => RootMetadata::from_stat(&st).file_type(),
                // Removed since it was listed.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            },
        };
        out.push(RootEntry {
            name: String::from_utf8_lossy(name.as_bytes()).into_owned(),
            file_type,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// System calls. Each unsafe block is a single libc call on a NUL-terminated
// name and a descriptor borrowed for the call; every result is checked.

/// Retries `f` while it fails with EINTR.
fn retry_eintr<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match f() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// Maps a libc `-1` return to the current `errno`.
fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

/// `openat(dir, name, flags | O_CLOEXEC, mode)`.
fn sys_openat(
    dir: BorrowedFd<'_>,
    name: &CStr,
    flags: libc::c_int,
    mode: u32,
) -> io::Result<OwnedFd> {
    retry_eintr(|| {
        // SAFETY: `name` is NUL-terminated and `dir` is open for the call;
        // `mode` is passed as the variadic argument openat reads only with
        // O_CREAT, promoted to c_uint as C would.
        let fd = cvt(unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC,
                mode as libc::c_uint,
            )
        })?;
        // SAFETY: openat succeeded, so `fd` is a new descriptor nobody else
        // owns.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    })
}

/// `fstatat(dir, name, flags)`.
fn sys_fstatat(dir: BorrowedFd<'_>, name: &CStr, flags: libc::c_int) -> io::Result<libc::stat> {
    retry_eintr(|| {
        let mut st = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `name` is NUL-terminated, `dir` is open and `st` points to
        // writable memory the size of a `stat`.
        cvt(unsafe { libc::fstatat(dir.as_raw_fd(), name.as_ptr(), st.as_mut_ptr(), flags) })?;
        // SAFETY: fstatat succeeded, so it filled in `st`.
        Ok(unsafe { st.assume_init() })
    })
}

/// `mkdirat(dir, name, mode)`.
fn sys_mkdirat(dir: BorrowedFd<'_>, name: &CStr, mode: u32) -> io::Result<()> {
    retry_eintr(|| {
        // SAFETY: `name` is NUL-terminated and `dir` is open for the call.
        cvt(unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), mode as libc::mode_t) })
            .map(drop)
    })
}

/// `unlinkat(dir, name, flags)`.
fn sys_unlinkat(dir: BorrowedFd<'_>, name: &CStr, flags: libc::c_int) -> io::Result<()> {
    retry_eintr(|| {
        // SAFETY: `name` is NUL-terminated and `dir` is open for the call.
        cvt(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), flags) }).map(drop)
    })
}

/// `readlinkat(dir, name)`: the link's target, growing the buffer until the
/// whole target fits.
fn sys_readlinkat(dir: BorrowedFd<'_>, name: &CStr) -> io::Result<Vec<u8>> {
    let mut len = 128;
    loop {
        let mut buf = vec![0u8; len];
        let n = retry_eintr(|| {
            // SAFETY: `name` is NUL-terminated, `dir` is open, and `buf` has
            // `buf.len()` writable bytes.
            let n = unsafe {
                libc::readlinkat(
                    dir.as_raw_fd(),
                    name.as_ptr(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                )
            };
            // readlinkat returns -1 or a length no larger than buf.len().
            usize::try_from(n).map_err(|_| io::Error::last_os_error())
        })?;
        if n < len {
            buf.truncate(n);
            return Ok(buf);
        }
        // Possibly truncated: try again with more room.
        len *= 2;
    }
}

/// An open directory stream (`DIR *`), closed on drop.
struct DirStream(NonNull<libc::DIR>);

impl DirStream {
    /// `fdopendir(fd)`: the stream takes over `fd` (the caller's own
    /// descriptor from `openat`, never the root's).
    fn new(fd: OwnedFd) -> io::Result<Self> {
        let raw = fd.into_raw_fd();
        // SAFETY: `raw` is an open directory descriptor we own; on success
        // the stream owns it and closedir closes it.
        let dirp = unsafe { libc::fdopendir(raw) };
        match NonNull::new(dirp) {
            Some(p) => Ok(DirStream(p)),
            None => {
                let err = io::Error::last_os_error();
                // SAFETY: fdopendir failed, so `raw` is still ours to close.
                drop(unsafe { OwnedFd::from_raw_fd(raw) });
                Err(err)
            }
        }
    }

    /// The stream's descriptor, for `fstatat` on its entries.
    fn fd(&self) -> BorrowedFd<'_> {
        // SAFETY: the stream is open, and its descriptor stays open for as
        // long as `self` is borrowed (closedir runs only on drop).
        unsafe { BorrowedFd::borrow_raw(libc::dirfd(self.0.as_ptr())) }
    }

    /// The next entry's name and `d_type`, or `None` at the end.
    fn next_entry(&self) -> io::Result<Option<(CString, u8)>> {
        // readdir signals an error only through errno, so clear it first.
        set_errno(0);
        // SAFETY: the stream is open and used from one thread at a time
        // (`DirStream` is neither Send nor Sync).
        let ent = unsafe { libc::readdir(self.0.as_ptr()) };
        if ent.is_null() {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(0) | None => Ok(None),
                Some(_) => Err(err),
            };
        }
        // SAFETY: a non-null readdir result points to a valid dirent, whose
        // d_name is NUL-terminated, until the next readdir on this stream;
        // the name is copied out before then.
        let (name, d_type) = unsafe {
            let ent = &*ent;
            (CStr::from_ptr(ent.d_name.as_ptr()).to_owned(), ent.d_type)
        };
        Ok(Some((name, d_type)))
    }
}

impl Drop for DirStream {
    fn drop(&mut self) {
        // SAFETY: the stream is open and closed only here. Nothing useful
        // can be done if closing fails.
        unsafe { libc::closedir(self.0.as_ptr()) };
    }
}

/// Sets this thread's `errno`.
fn set_errno(value: libc::c_int) {
    // SAFETY: the errno location is valid and thread-local for the calling
    // thread.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe {
        *libc::__errno_location() = value;
    }
    // SAFETY: as above.
    #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
    unsafe {
        *libc::__error() = value;
    }
}

#[cfg(test)]
#[path = "root_tests.rs"]
mod tests;
