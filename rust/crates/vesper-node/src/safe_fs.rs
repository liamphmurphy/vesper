//! Symlink-safe file materialization inside a workspace (or scratch) root.
//!
//! Workspaces hold untrusted repository content and are shared with a running
//! agent, so a lexically safe relative path (see
//! [`crate::credentials::validate_safe_relative_path`]) is not enough: a
//! committed `.claude -> docs` link would redirect a login file into a tracked
//! directory. Every helper here walks the path one component at a time with
//! `openat(O_NOFOLLOW | O_DIRECTORY)` relative to the parent's descriptor and
//! opens the final file with `O_NOFOLLOW`, so neither a pre-existing link nor
//! one swapped in concurrently is ever followed.
//!
//! Policy for a symbolic link met on the way:
//! - inside `.vesper-run` (the node owns that tree): the link is unlinked and
//!   replaced by a real directory or file;
//! - anywhere else: the write is refused with [`NodeError::InvalidInput`]
//!   naming only the relative path (never the content).

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};

use crate::error::NodeError;

/// The workspace subtree the node owns: links found in it are replaced.
pub(crate) const OWNED_DIR: &str = ".vesper-run";

/// Mode of directories created inside [`OWNED_DIR`] (and re-applied to it).
const OWNED_DIR_MODE: u32 = 0o700;

/// Mode of other directories this module creates.
const PLAIN_DIR_MODE: u32 = 0o755;

fn cstr(name: &std::ffi::OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

/// `mode` as the platform's `mode_t` (`u32` on Linux, `u16` on macOS).
#[allow(clippy::unnecessary_cast, clippy::cast_possible_truncation)]
fn mode_t(mode: u32) -> libc::mode_t {
    (mode & 0o7777) as libc::mode_t
}

fn cvt(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

fn open_root(root: &Path) -> io::Result<OwnedFd> {
    let path = cstr(root.as_os_str())?;
    // SAFETY: `path` is a valid NUL-terminated string; the returned descriptor
    // is owned exclusively by the `OwnedFd` below.
    let fd = cvt(unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    })?;
    // SAFETY: `fd` is a freshly opened descriptor nobody else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn openat(dir: &OwnedFd, name: &CStr, flags: libc::c_int, mode: u32) -> io::Result<OwnedFd> {
    // SAFETY: `dir` is a live directory descriptor and `name` a valid C string.
    let fd = cvt(unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC,
            mode & 0o7777,
        )
    })?;
    // SAFETY: `fd` is a freshly opened descriptor nobody else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn mkdirat(dir: &OwnedFd, name: &CStr, mode: u32) -> io::Result<()> {
    // SAFETY: `dir` is a live directory descriptor and `name` a valid C string.
    cvt(unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), mode_t(mode)) }).map(|_| ())
}

fn unlinkat(dir: &OwnedFd, name: &CStr) -> io::Result<()> {
    // SAFETY: `dir` is a live directory descriptor and `name` a valid C string.
    cvt(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) }).map(|_| ())
}

/// Whether `name` in `dir` is itself a symbolic link (not followed).
fn is_symlink_at(dir: &OwnedFd, name: &CStr) -> bool {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `st` is a valid out-pointer for one `struct stat`.
    let rc = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return false;
    }
    // SAFETY: fstatat succeeded, so it initialized `st`.
    let st = unsafe { st.assume_init() };
    (st.st_mode & libc::S_IFMT) == libc::S_IFLNK
}

fn fchmod(fd: &OwnedFd, mode: u32) -> io::Result<()> {
    // SAFETY: `fd` is a live descriptor.
    cvt(unsafe { libc::fchmod(fd.as_raw_fd(), mode_t(mode)) }).map(|_| ())
}

fn refuse_symlink(rel: &Path) -> NodeError {
    NodeError::InvalidInput(format!(
        "refusing to write through symbolic link in workspace path {:?}",
        rel.display().to_string()
    ))
}

/// Normal components of `rel`; anything else (`..`, `/`) is rejected.
fn normal_components(rel: &Path) -> Result<Vec<CString>, NodeError> {
    let mut out = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => out.push(cstr(seg)?),
            Component::CurDir => {}
            _ => {
                return Err(NodeError::InvalidInput(format!(
                    "unsafe relative path: {:?}",
                    rel.display().to_string()
                )));
            }
        }
    }
    if out.is_empty() {
        return Err(NodeError::InvalidInput("empty relative path".into()));
    }
    Ok(out)
}

/// Opens (creating as needed) every directory in `dirs` under `root` without
/// following links; returns the descriptor of the last one.
fn walk_dirs(root: &Path, rel: &Path, dirs: &[CString], owned: bool) -> Result<OwnedFd, NodeError> {
    let mut cur = open_root(root)?;
    for name in dirs {
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
        let mode = if owned {
            OWNED_DIR_MODE
        } else {
            PLAIN_DIR_MODE
        };
        let next = match openat(&cur, name, flags, 0) {
            Ok(fd) => fd,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                match mkdirat(&cur, name, mode) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
                openat(&cur, name, flags, 0).map_err(|e| {
                    if is_symlink_at(&cur, name) {
                        refuse_symlink(rel)
                    } else {
                        e.into()
                    }
                })?
            }
            Err(err) => {
                if !is_symlink_at(&cur, name) {
                    return Err(err.into());
                }
                if !owned {
                    return Err(refuse_symlink(rel));
                }
                unlinkat(&cur, name)?;
                match mkdirat(&cur, name, mode) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
                openat(&cur, name, flags, 0).map_err(|_| refuse_symlink(rel))?
            }
        };
        if owned {
            fchmod(&next, OWNED_DIR_MODE)?;
        }
        cur = next;
    }
    Ok(cur)
}

/// Whether `rel` lives in the node-owned [`OWNED_DIR`] subtree.
fn is_owned(rel: &Path) -> bool {
    matches!(
        rel.components().find(|c| !matches!(c, Component::CurDir)),
        Some(Component::Normal(first)) if first == OWNED_DIR
    )
}

/// Creates or truncates `root/rel` for writing with `mode`, creating missing
/// parent directories, never following a symbolic link (see module docs).
pub(crate) fn create_file_in_root(root: &Path, rel: &Path, mode: u32) -> Result<File, NodeError> {
    let comps = normal_components(rel)?;
    let owned = is_owned(rel);
    let (file_name, dirs) = comps
        .split_last()
        .ok_or_else(|| NodeError::InvalidInput("empty relative path".into()))?;
    // `OWNED_DIR` itself is owned even though `is_owned` keys off the first
    // component: its own link is replaced too.
    let parent = walk_dirs(root, rel, dirs, owned)?;
    // `O_NONBLOCK` so a FIFO planted at the target can't block the open.
    let flags =
        libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    let fd = match openat(&parent, file_name, flags, mode) {
        Ok(fd) => fd,
        Err(err) => {
            if !is_symlink_at(&parent, file_name) {
                return Err(err.into());
            }
            if !owned {
                return Err(refuse_symlink(rel));
            }
            unlinkat(&parent, file_name)?;
            openat(&parent, file_name, flags, mode).map_err(|_| refuse_symlink(rel))?
        }
    };
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(NodeError::InvalidInput(format!(
            "refusing to write workspace path {:?}: not a regular file",
            rel.display().to_string()
        )));
    }
    // An existing file keeps its old mode through `O_CREAT`: force ours.
    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    Ok(file)
}

/// Writes `bytes` to `root/rel` with `mode` (see [`create_file_in_root`]).
pub(crate) fn write_file_in_root(
    root: &Path,
    rel: &Path,
    bytes: &[u8],
    mode: u32,
) -> Result<(), NodeError> {
    let mut file = create_file_in_root(root, rel, mode)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Copies the (trusted, node-owned) file `src` to `root/rel` with `mode`
/// (see [`create_file_in_root`]).
pub(crate) fn copy_file_into_root(
    root: &Path,
    rel: &Path,
    src: &Path,
    mode: u32,
) -> Result<(), NodeError> {
    let mut input = File::open(src)?;
    let mut out = create_file_in_root(root, rel, mode)?;
    io::copy(&mut input, &mut out)?;
    out.sync_all()?;
    Ok(())
}

/// Reads a regular file strictly inside `root` without following any symlink
/// along the path or at the leaf, bounded at `max_bytes`.
pub(crate) fn read_file_in_root(
    root: &Path,
    rel: &Path,
    max_bytes: usize,
) -> Result<Vec<u8>, NodeError> {
    use std::io::Read as _;
    let comps = normal_components(rel)?;
    let (file_name, dirs) = comps.split_last().ok_or_else(|| {
        NodeError::InvalidInput(format!(
            "unsafe relative path: {:?}",
            rel.display().to_string()
        ))
    })?;
    let mut cur = open_root(root)?;
    for name in dirs {
        match openat(
            &cur,
            name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            0,
        ) {
            Ok(next) => cur = next,
            Err(_) if is_symlink_at(&cur, name) => {
                return Err(NodeError::InvalidInput(format!(
                    "refusing to read through symbolic link in workspace path {:?}",
                    rel.display().to_string()
                )));
            }
            Err(err) => return Err(err.into()),
        }
    }
    // `O_NONBLOCK` so a FIFO planted at the target can't block the open.
    let fd = match openat(
        &cur,
        file_name,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        0,
    ) {
        Ok(fd) => fd,
        Err(_) if is_symlink_at(&cur, file_name) => {
            return Err(NodeError::InvalidInput(format!(
                "refusing to read symbolic link in workspace path {:?}",
                rel.display().to_string()
            )));
        }
        Err(err) => return Err(err.into()),
    };
    let file = File::from(fd);
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(NodeError::InvalidInput(format!(
            "workspace path {:?} is not a regular file",
            rel.display().to_string()
        )));
    }
    if meta.len() > max_bytes as u64 {
        return Err(NodeError::InvalidInput(format!(
            "workspace file {:?} exceeds the {} byte limit",
            rel.display().to_string(),
            max_bytes
        )));
    }
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(NodeError::InvalidInput(format!(
            "workspace file {:?} exceeds the {} byte limit",
            rel.display().to_string(),
            max_bytes
        )));
    }
    Ok(buf)
}

/// Opens the existing parent directory of `rel` under `root` without
/// following links or creating anything; returns it with the file name.
fn open_existing_parent(root: &Path, rel: &Path) -> Option<(OwnedFd, CString)> {
    let comps = normal_components(rel).ok()?;
    let (file_name, dirs) = comps.split_last()?;
    let mut cur = open_root(root).ok()?;
    for name in dirs {
        cur = openat(
            &cur,
            name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            0,
        )
        .ok()?;
    }
    Some((cur, file_name.clone()))
}

/// Empties the turn's outbox (`.vesper-run/outbox`), returning the regular
/// files in it (at most `IMAGE_SLOTS` of at most `IMAGE_BYTES` each). Every
/// entry is opened relative to the pinned directory without following
/// links, then unlinked before it is read: a file that still has a link
/// afterwards was hard-linked from elsewhere (say, a secret outside the
/// workspace) and is skipped, as is anything that isn't a regular file.
#[cfg(test)]
pub(crate) fn drain_images(root: &Path) -> Option<Vec<(String, Vec<u8>)>> {
    use vesper_node_proto::{IMAGE_BYTES, IMAGE_SLOTS};
    drain_images_with_limits(root, IMAGE_SLOTS, IMAGE_BYTES)
}

/// Empties the turn's outbox (`.vesper-run/outbox`) using caller-supplied
/// server-clamped limits (`max_files`, `max_file_bytes`).
pub(crate) fn drain_images_with_limits(
    root: &Path,
    max_files: usize,
    max_file_bytes: usize,
) -> Option<Vec<(String, Vec<u8>)>> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use vesper_node_proto::{MAX_IMAGE_BYTES, MAX_IMAGE_SLOTS};
    let max_files = max_files.clamp(1, MAX_IMAGE_SLOTS);
    let max_file_bytes = max_file_bytes.clamp(1, MAX_IMAGE_BYTES);
    let (dir, _) = open_existing_parent(root, Path::new(".vesper-run/outbox/.keep"))?;
    // Enumerate the pinned directory itself. Darwin's /dev/fd entries cannot
    // be listed with read_dir, and reopening the workspace path would race
    // with the running agent replacing its outbox.
    let entries = rustix::fs::Dir::read_from(&dir).ok()?;
    let mut files = vec![];
    for entry in entries.take(1024) {
        let entry = entry.ok()?;
        let n = entry.file_name();
        let Ok(name) = n.to_str() else { continue };
        if name.starts_with('.') {
            continue;
        }
        let opened = openat(
            &dir,
            n,
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            0,
        );
        // Unlinked even when it can't be opened (a symlink), so nothing is
        // left for a later turn.
        let _ = unlinkat(&dir, n);
        let Ok(fd) = opened else {
            continue;
        };
        let file = File::from(fd);
        if files.len() >= max_files
            || !file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.nlink() == 0 && m.len() <= max_file_bytes as u64)
        {
            continue;
        }
        let mut bytes = vec![];
        if file
            .take(max_file_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() <= max_file_bytes
        {
            files.push((name.to_owned(), bytes));
        }
    }
    Some(files)
}

/// Whether `root/rel` exists as a regular file reached without links.
pub(crate) fn regular_file_exists_in_root(root: &Path, rel: &Path) -> bool {
    let Some((parent, file_name)) = open_existing_parent(root, rel) else {
        return false;
    };
    match openat(&parent, &file_name, libc::O_RDONLY | libc::O_NOFOLLOW, 0) {
        Ok(fd) => File::from(fd).metadata().is_ok_and(|m| m.is_file()),
        Err(_) => false,
    }
}

/// Overwrites the regular file `root/rel` with zeros (at least
/// `recorded_len` bytes, or its current length when longer) and unlinks it.
/// Never follows a link: a file the agent swapped for a link is unlinked
/// without touching the link's target.
pub(crate) fn scrub_and_unlink_in_root(root: &Path, rel: &Path, recorded_len: usize) {
    let Some((parent, file_name)) = open_existing_parent(root, rel) else {
        return;
    };
    if let Ok(fd) = openat(
        &parent,
        &file_name,
        libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        0,
    ) {
        let mut file = File::from(fd);
        if file.metadata().is_ok_and(|m| m.is_file()) {
            let file_len = file
                .metadata()
                .ok()
                .and_then(|m| usize::try_from(m.len()).ok())
                .unwrap_or(0);
            let chunk = [0u8; 4096];
            let mut remaining = recorded_len.max(file_len);
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                if file.write_all(&chunk[..n]).is_err() {
                    break;
                }
                remaining -= n;
            }
            let _ = file.sync_all();
        }
    }
    let _ = unlinkat(&parent, &file_name);
}

/// Creates `dir` (and parents) and forces it to `mode`, refusing when `dir`
/// itself is a symbolic link so a `chmod` never lands on a link's target.
pub(crate) fn create_private_dir_all(dir: &Path, mode: u32) -> Result<(), NodeError> {
    std::fs::create_dir_all(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(NodeError::InvalidInput(format!(
            "refusing to use {} as a private directory: not a real directory",
            dir.display()
        )));
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn mode_of(p: &Path) -> u32 {
        std::fs::metadata(p).expect("meta").permissions().mode() & 0o777
    }

    #[test]
    fn drain_images_takes_only_files_that_live_in_the_outbox() {
        use vesper_node_proto::IMAGE_BYTES;

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        let outbox = root.join(".vesper-run/outbox");
        std::fs::create_dir_all(&outbox).expect("mkdir");
        let secret = tmp.path().join("secret");
        std::fs::write(&secret, "token").expect("secret");
        std::fs::write(outbox.join("demo.gif"), "GIF89a").expect("image");
        std::fs::write(outbox.join(".keep"), "").expect("marker");
        symlink(&secret, outbox.join("link.png")).expect("symlink");
        std::fs::hard_link(&secret, outbox.join("hard.png")).expect("hard link");
        std::fs::write(outbox.join("huge.png"), vec![0u8; IMAGE_BYTES + 1]).expect("huge");

        let files = drain_images(&root).expect("read outbox");

        assert_eq!(files, vec![("demo.gif".to_owned(), b"GIF89a".to_vec())]);
        // Every non-hidden entry is gone, so none is staged by a later turn;
        // the hard link's other name, outside the outbox, is untouched.
        let left: Vec<_> = std::fs::read_dir(&outbox)
            .expect("list")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from(".keep")]);
        assert_eq!(std::fs::read_to_string(&secret).expect("secret"), "token");
        assert_eq!(drain_images(&root), Some(vec![]));
        // An absent prepared outbox is different from an empty one.
        assert!(drain_images(tmp.path()).is_none());
    }

    #[test]
    fn drain_images_with_limits_collects_larger_sprite_batch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        let outbox = root.join(".vesper-run/outbox");
        std::fs::create_dir_all(&outbox).expect("mkdir");
        std::fs::write(outbox.join(".keep"), b"").expect("keep");
        for i in 0..20 {
            std::fs::write(outbox.join(format!("frame_{i:02}.png")), b"png").expect("frame");
        }
        let files = drain_images_with_limits(&root, 32, 20 << 20).expect("read outbox");
        assert_eq!(files.len(), 20);
    }

    #[test]
    fn writes_create_parents_and_force_mode() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join(".vesper-run")).expect("mkdir");
        std::fs::set_permissions(
            root.join(".vesper-run"),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("chmod");
        std::fs::write(root.join(".vesper-run/mcp.json"), "old").expect("seed");
        std::fs::set_permissions(
            root.join(".vesper-run/mcp.json"),
            std::fs::Permissions::from_mode(0o644),
        )
        .expect("chmod");

        write_file_in_root(root, Path::new(".vesper-run/mcp.json"), b"{}", 0o600).expect("write");
        assert_eq!(mode_of(&root.join(".vesper-run/mcp.json")), 0o600);
        assert_eq!(mode_of(&root.join(".vesper-run")), 0o700);
        assert_eq!(
            std::fs::read(root.join(".vesper-run/mcp.json")).expect("read"),
            b"{}"
        );

        write_file_in_root(root, Path::new("a/b/c.md"), b"x", 0o644).expect("write nested");
        assert_eq!(mode_of(&root.join("a/b/c.md")), 0o644);
    }

    #[test]
    fn symlinked_directory_outside_owned_tree_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join("docs")).expect("mkdir docs");
        symlink("docs", root.join(".claude")).expect("symlink");

        let err = write_file_in_root(
            root,
            Path::new(".claude/.credentials.json"),
            b"super-secret-login",
            0o600,
        )
        .expect_err("must refuse");
        let msg = err.to_string();
        assert!(matches!(err, NodeError::InvalidInput(_)), "{msg}");
        assert!(!msg.contains("super-secret-login"));
        assert!(!root.join("docs/.credentials.json").exists());
    }

    #[test]
    fn symlinked_final_file_outside_owned_tree_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::write(root.join("README.md"), "keep").expect("seed");
        symlink("README.md", root.join("AGENTS.md")).expect("symlink");
        write_file_in_root(root, Path::new("AGENTS.md"), b"rules", 0o644).expect_err("must refuse");
        assert_eq!(
            std::fs::read_to_string(root.join("README.md")).expect("read"),
            "keep"
        );
    }

    #[test]
    fn symlinks_inside_owned_tree_are_replaced() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::create_dir_all(&outside).expect("mkdir");
        symlink(&outside, root.join(".vesper-run")).expect("symlink dir");

        write_file_in_root(&root, Path::new(".vesper-run/mcp.json"), b"tok", 0o600).expect("write");
        let meta = std::fs::symlink_metadata(root.join(".vesper-run")).expect("meta");
        assert!(meta.is_dir() && !meta.file_type().is_symlink());
        assert!(!outside.join("mcp.json").exists());

        std::fs::write(outside.join("victim"), "keep").expect("seed");
        symlink(outside.join("victim"), root.join(".vesper-run/attach.png")).expect("symlink");
        let src = tmp.path().join("src.bin");
        std::fs::write(&src, "png").expect("src");
        copy_file_into_root(&root, Path::new(".vesper-run/attach.png"), &src, 0o600).expect("copy");
        assert_eq!(
            std::fs::read_to_string(outside.join("victim")).expect("read"),
            "keep"
        );
        assert_eq!(
            std::fs::read_to_string(root.join(".vesper-run/attach.png")).expect("read"),
            "png"
        );
    }

    #[test]
    fn scrub_never_touches_a_link_target() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::write(root.join("victim.txt"), "precious").expect("seed");
        symlink("victim.txt", root.join("login.json")).expect("symlink");
        scrub_and_unlink_in_root(root, Path::new("login.json"), 64);
        assert!(std::fs::symlink_metadata(root.join("login.json")).is_err());
        assert_eq!(
            std::fs::read_to_string(root.join("victim.txt")).expect("read"),
            "precious"
        );
    }

    #[test]
    fn private_dir_refuses_a_symlink() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target = tmp.path().join("target");
        std::fs::create_dir_all(&target).expect("mkdir");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let link = tmp.path().join("scratch");
        symlink(&target, &link).expect("symlink");
        create_private_dir_all(&link, 0o700).expect_err("must refuse");
        assert_eq!(mode_of(&target), 0o755);
    }

    #[test]
    fn read_file_in_root_reads_regular_files_and_refuses_symlinks_dirs_or_oversized() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("assets")).expect("mkdir");
        std::fs::create_dir_all(&outside).expect("mkdir");
        std::fs::write(root.join("assets/logo.svg"), b"<svg/>").expect("write");
        std::fs::write(outside.join("secret.txt"), b"top-secret").expect("write");

        let got = read_file_in_root(&root, Path::new("assets/logo.svg"), 1024).expect("read");
        assert_eq!(got, b"<svg/>");

        // Oversized refused.
        read_file_in_root(&root, Path::new("assets/logo.svg"), 3)
            .expect_err("must refuse oversized file");

        // Directory refused.
        read_file_in_root(&root, Path::new("assets"), 1024).expect_err("must refuse dir");

        // Leaf symlink refused.
        symlink(outside.join("secret.txt"), root.join("assets/link.txt")).expect("symlink");
        read_file_in_root(&root, Path::new("assets/link.txt"), 1024)
            .expect_err("must refuse leaf symlink");

        // Parent dir symlink refused.
        symlink(&outside, root.join("escape")).expect("symlink dir");
        read_file_in_root(&root, Path::new("escape/secret.txt"), 1024)
            .expect_err("must refuse dir symlink");
    }
}
