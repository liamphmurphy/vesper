//! Which guest paths a turn's containers may bind-mount, and how a bind is
//! pinned so a turn can't swap it.
//!
//! On Linux the source is resolved with `openat2(RESOLVE_BENEATH)` under the
//! root it claims to be in, so no symlink or `..` leads out, and ownership is
//! checked on the resolved fd. As root (PID 1) the fd is then bind-mounted
//! under a root-only directory and dockerd is given that path: uid 1000
//! can't replace it with a symlink between the check and dockerd's
//! mount(2).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;

use super::gourl::clean_path;

/// Holds one directory of pinned binds per turn, mode 0700.
pub const DOCKER_BIND_DIR: &str = "/run/vesper-binds";

/// The user turns run as.
pub const TURN_UID: u32 = 1000;

/// Which guest paths a turn's containers may bind-mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindPolicy {
    /// May be bound anywhere inside: the turn's own checkout.
    pub workspace: String,
    /// May be bound below, but only paths the turn's user owns: root keeps
    /// things there, such as the writable layers of the /nix and cache
    /// overlays.
    pub scratch: String,
    pub uid: u32,
}

impl Default for BindPolicy {
    fn default() -> BindPolicy {
        BindPolicy {
            workspace: "/workspace".to_owned(),
            scratch: "/tmp".to_owned(),
            uid: TURN_UID,
        }
    }
}

/// Replaces the mount step in tests: given the validated fd and whether it
/// is a directory, returns the path dockerd should mount.
pub type PinHook = Box<dyn Fn(i32, bool) -> Result<String, String> + Send + Sync>;

/// A guard's pinned binds.
#[derive(Default)]
pub struct Pins {
    /// `/run/vesper-binds/<key>` when the agent runs as root; without it
    /// binds resolve but aren't pinned (tests, non-root development).
    pub root: Option<PathBuf>,
    pub hook: Option<PinHook>,
    // Read only by the Linux pinning code.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    seq: AtomicU64,
    // Read only by the Linux pinning code.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pinned: Mutex<Vec<PathBuf>>,
}

/// `filepath.Clean` for an absolute string path.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn clean(p: &str) -> String {
    String::from_utf8_lossy(&clean_path(p.as_bytes())).into_owned()
}

/// `resolvedRoot`: roots compare the way sources do, through symlinks.
fn resolved_root(root: &str) -> String {
    match std::fs::canonicalize(root) {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(_) => root.to_owned(),
    }
}

fn within(p: &str, root: &str) -> bool {
    p == root || p.starts_with(&format!("{}/", root.strip_suffix('/').unwrap_or(root)))
}

fn outside(policy: &BindPolicy) -> String {
    format!(
        "only paths in the checkout (under {}) or your own under {} can be mounted",
        policy.workspace, policy.scratch
    )
}

#[cfg(target_os = "linux")]
pub use linux::{resolve_and_pin, unmount_pinned};

#[cfg(not(target_os = "linux"))]
pub use other::{resolve_and_pin, unmount_pinned};

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::CString;
    use std::fs::{DirBuilder, OpenOptions};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;
    use std::sync::atomic::Ordering;

    use super::super::errno::{errno_text, last_errno};
    use super::{BindPolicy, DOCKER_BIND_DIR, Pins, clean, outside, resolved_root, within};

    fn cstring(s: &str) -> Result<CString, String> {
        // Go's syscall wrappers refuse a NUL in a path with EINVAL.
        CString::new(s).map_err(|_| errno_text(libc::EINVAL))
    }

    /// `resolveAndPinBind`.
    pub fn resolve_and_pin(policy: &BindPolicy, pins: &Pins, src: &str) -> Result<String, String> {
        if !src.starts_with('/') {
            return Err("the source must be an absolute path".to_owned());
        }
        let clean_src = clean(src);
        let ws = resolved_root(&policy.workspace);
        let scratch = resolved_root(&policy.scratch);
        let ws_clean = clean(&policy.workspace);
        let scratch_clean = clean(&policy.scratch);
        let rel_to = |root: &str| -> String {
            clean_src
                .strip_prefix(root)
                .unwrap_or(&clean_src)
                .trim_start_matches('/')
                .to_owned()
        };
        let (root_dir, rel, need_own_uid) = if within(&clean_src, &policy.workspace) {
            (ws.clone(), rel_to(&ws_clean), false)
        } else if within(&clean_src, &ws) {
            (ws.clone(), rel_to(&ws), false)
        } else if clean_src == scratch_clean || clean_src == scratch {
            return Err(outside(policy));
        } else if within(&clean_src, &policy.scratch) {
            (scratch.clone(), rel_to(&scratch_clean), true)
        } else if within(&clean_src, &scratch) {
            (scratch.clone(), rel_to(&scratch), true)
        } else {
            return Err(outside(policy));
        };
        let rel = if rel.is_empty() { ".".to_owned() } else { rel };

        let root_c = cstring(&root_dir).map_err(|e| format!("open bind root: {e}"))?;
        // SAFETY: root_c is a valid NUL-terminated path.
        let root_fd = unsafe {
            libc::open(
                root_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if root_fd < 0 {
            return Err(format!("open bind root: {}", errno_text(last_errno())));
        }
        // SAFETY: open returned a fresh fd that nothing else owns.
        let root_fd = unsafe { OwnedFd::from_raw_fd(root_fd) };

        let rel_c = cstring(&rel).map_err(|e| format!("resolve it: {e}"))?;
        // SAFETY: open_how is plain integers; zero is "no flags".
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags = (libc::O_PATH | libc::O_CLOEXEC) as u64;
        how.resolve = libc::RESOLVE_BENEATH;
        // SAFETY: openat2 reads `how` (of the size passed) and the path.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                root_fd.as_raw_fd(),
                rel_c.as_ptr(),
                &how as *const libc::open_how,
                std::mem::size_of::<libc::open_how>(),
            )
        };
        if fd < 0 {
            return Err(format!("resolve it: {}", errno_text(last_errno())));
        }
        let Ok(fd) = i32::try_from(fd) else {
            return Err(format!("resolve it: {}", errno_text(libc::EBADF)));
        };
        // SAFETY: openat2 returned a fresh fd that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };

        // SAFETY: a zeroed stat is a valid out-parameter.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fd is open; the empty path with AT_EMPTY_PATH stats the fd itself.
        let rc =
            unsafe { libc::fstatat(fd.as_raw_fd(), c"".as_ptr(), &mut st, libc::AT_EMPTY_PATH) };
        if rc != 0 {
            return Err(errno_text(last_errno()));
        }
        if need_own_uid && st.st_uid != policy.uid {
            return Err(format!(
                "only files and folders you created under {} can be mounted",
                policy.scratch
            ));
        }
        let is_dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
        if let Some(hook) = &pins.hook {
            return hook(fd.as_raw_fd(), is_dir);
        }
        if let Some(root) = &pins.root {
            return mount_pinned(pins, root, &fd, is_dir);
        }
        // Not root: hand dockerd the canonical path of the validated fd.
        match std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd())) {
            Ok(real) => Ok(real.to_string_lossy().into_owned()),
            Err(_) => Ok(Path::new(&root_dir)
                .join(&rel)
                .to_string_lossy()
                .into_owned()),
        }
    }

    fn mkdir_private(dir: &Path) -> Result<(), String> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("mkdir {}: {}", dir.display(), io_text(&e)))?;
        // MkdirAll leaves an existing directory's mode alone; this one must
        // stay root-only.
        if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            tracing::debug!(dir = %dir.display(), error = %e, "chmod bind dir");
        }
        Ok(())
    }

    fn io_text(e: &std::io::Error) -> String {
        e.raw_os_error().map_or_else(|| e.to_string(), errno_text)
    }

    fn mount_pinned(
        pins: &Pins,
        root: &Path,
        fd: &OwnedFd,
        is_dir: bool,
    ) -> Result<String, String> {
        mkdir_private(Path::new(DOCKER_BIND_DIR)).map_err(|e| format!("create bind root: {e}"))?;
        mkdir_private(root).map_err(|e| format!("create turn bind dir: {e}"))?;
        let target = root.join((pins.seq.fetch_add(1, Ordering::SeqCst) + 1).to_string());
        if is_dir {
            DirBuilder::new().mode(0o700).create(&target).map_err(|e| {
                format!(
                    "create bind mountpoint: mkdir {}: {}",
                    target.display(),
                    io_text(&e)
                )
            })?;
        } else {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&target)
                .map_err(|e| {
                    format!(
                        "create bind file mountpoint: open {}: {}",
                        target.display(),
                        io_text(&e)
                    )
                })?;
        }
        let src = cstring(&format!("/proc/self/fd/{}", fd.as_raw_fd()))?;
        let dst = cstring(&target.to_string_lossy())?;
        // SAFETY: both paths are valid C strings; a bind mount takes no data.
        let rc = unsafe {
            libc::mount(
                src.as_ptr(),
                dst.as_ptr(),
                std::ptr::null(),
                libc::MS_BIND,
                std::ptr::null(),
            )
        };
        if rc != 0 {
            let errno = last_errno();
            let _ = std::fs::remove_file(&target).or_else(|_| std::fs::remove_dir(&target));
            return Err(format!("pin bind mount: {}", errno_text(errno)));
        }
        pins.pinned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(target.clone());
        Ok(target.to_string_lossy().into_owned())
    }

    /// `unmountPinnedBinds`: detaches every pinned bind and removes the
    /// turn's directory.
    pub fn unmount_pinned(pins: &Pins) {
        let targets = std::mem::take(&mut *pins.pinned.lock().unwrap_or_else(|e| e.into_inner()));
        for target in targets {
            if let Ok(t) = cstring(&target.to_string_lossy()) {
                // SAFETY: t is a valid C string.
                unsafe { libc::umount2(t.as_ptr(), libc::MNT_DETACH) };
            }
            let _ = std::fs::remove_file(&target).or_else(|_| std::fs::remove_dir(&target));
        }
        if let Some(root) = &pins.root {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use std::os::unix::fs::MetadataExt;

    use super::{BindPolicy, Pins, outside, resolved_root, within};

    /// Without openat2 (other hosts), so symlinks are resolved up front.
    pub fn resolve_and_pin(policy: &BindPolicy, _pins: &Pins, src: &str) -> Result<String, String> {
        if !src.starts_with('/') {
            return Err("the source must be an absolute path".to_owned());
        }
        let real = std::fs::canonicalize(src)
            .map_err(|e| format!("resolve it: {e}"))?
            .to_string_lossy()
            .into_owned();
        let ws = resolved_root(&policy.workspace);
        let scratch = resolved_root(&policy.scratch);
        if within(&real, &ws) {
            return Ok(real);
        }
        if real != scratch && within(&real, &scratch) {
            let md = std::fs::metadata(&real).map_err(|e| e.to_string())?;
            if md.uid() == policy.uid {
                return Ok(real);
            }
            return Err(format!(
                "only files and folders you created under {} can be mounted",
                policy.scratch
            ));
        }
        Err(outside(policy))
    }

    pub fn unmount_pinned(_pins: &Pins) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within_compares_whole_segments() {
        assert!(within("/workspace", "/workspace"));
        assert!(within("/workspace/a", "/workspace/"));
        assert!(!within("/workspace2", "/workspace"));
    }
}
