//! PID 1 duties (init_linux.go / init_other.go): the boot-time mounts and
//! overlay pivot, cgroup v2 limits and OOM detection for execs, the orphan
//! reaper, process-group signals, and power-off. Off Linux they are the
//! no-ops of init_other.go so the agent's RPCs still run (and test) on any
//! Unix host with `--listen-unix`.

use std::sync::{Mutex, MutexGuard};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "macos")]
pub use darwin::*;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod other;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use other::*;

static SPAWN_GATE: Mutex<()> = Mutex::new(());

/// Held while the agent starts a child and records it in the `ExecTracker`,
/// and by the orphan reaper while it decides whether to reap a PID. As PID 1
/// every child's parent is 1, so without the gate the reaper could see a
/// child that exited before it was tracked and steal its exit status from
/// the task waiting on it (Go held the tracker's own lock for the same
/// reason).
pub fn spawn_gate() -> MutexGuard<'static, ()> {
    // The guarded value is (), so a poisoned lock carries no broken state.
    SPAWN_GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The cache overlays' writable layers live here: root-owned /run, never
/// world-writable /tmp.
pub const CACHE_RO_BASE_DIR: &str = "/run/cache-ro";
pub const CACHE_OVERLAY_BASE_DIR: &str = "/run/vesper-cache-ovl";

/// Label of the ext4 disk that persists /nix across VMs.
pub const NIX_DISK_LABEL: &str = "vesper-nix";

/// A block device's filesystem type and label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub fs_type: String,
    pub label: String,
}

/// `hasPersistentNix`: when an ext4 `vesper-nix` volume is attached, /nix
/// lives on it and the cache-nix EROFS overlay must not be stacked on it.
pub fn has_persistent_nix(vols: &[VolumeInfo]) -> bool {
    vols.iter()
        .any(|v| v.fs_type == "ext4" && v.label == NIX_DISK_LABEL)
}

/// `guestHardeningSysctls`: symlink, hardlink, FIFO and regular-file
/// protections in world-writable sticky directories such as /tmp.
pub const GUEST_HARDENING_SYSCTLS: &[(&str, &str)] = &[
    ("fs/protected_hardlinks", "1"),
    ("fs/protected_symlinks", "1"),
    ("fs/protected_fifos", "2"),
    ("fs/protected_regular", "2"),
];

/// `applyGuestSysctls`: best effort, since /proc/sys may be read-only.
pub fn apply_guest_sysctls(proc_sys_root: &str) {
    for (key, val) in GUEST_HARDENING_SYSCTLS {
        let p = crate::fileops::gopath::join(&[proc_sys_root, key]);
        if let Err(e) = std::fs::write(&p, format!("{val}\n")) {
            tracing::warn!(
                "vesper-guest-agent: warning: set sysctl {key}={val}: {}",
                crate::fileops::goerr::OsError::path("open", p.clone(), e.into())
            );
        }
    }
}

/// `prepareROCacheOverlayDirs`: creates the read-only mount point and the
/// overlay's upper/work dirs for `label`, all root-only (0700).
pub fn prepare_ro_cache_overlay_dirs(
    ro_base: &str,
    ovl_base: &str,
    label: &str,
) -> Result<(String, String, String), crate::fileops::goerr::OsError> {
    use crate::fileops::goerr::{OsError, quote};
    use crate::fileops::gopath::{base, join};
    use std::os::unix::fs::PermissionsExt;

    if label.is_empty() || label == "." || label == ".." || base(label) != label {
        return Err(OsError::msg(format!(
            "invalid cache label {}",
            quote(label)
        )));
    }
    let lower = join(&[ro_base, label]);
    let label_ovl = join(&[ovl_base, label]);
    let upper = join(&[&label_ovl, "upper"]);
    let work = join(&[&label_ovl, "work"]);
    for dir in [ro_base, &lower, ovl_base, &label_ovl, &upper, &work] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .create(dir)
            .map_err(|e| OsError::path("mkdir", dir, e.into()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| OsError::path("chmod", dir, e.into()))?;
    }
    Ok((lower, upper, work))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn has_persistent_nix_needs_an_ext4_vesper_nix_volume() {
        let v = |t: &str, l: &str| VolumeInfo {
            fs_type: t.into(),
            label: l.into(),
        };
        let cases = [
            ("none", vec![], false),
            ("erofs only", vec![v("erofs", "cache-nix")], false),
            ("wrong fs", vec![v("erofs", NIX_DISK_LABEL)], false),
            (
                "present",
                vec![
                    v("ext4", "vesper-ws"),
                    v("ext4", NIX_DISK_LABEL),
                    v("erofs", "cache-nix"),
                ],
                true,
            ),
        ];
        for (name, vols, want) in cases {
            assert_eq!(has_persistent_nix(&vols), want, "{name}");
        }
    }

    #[test]
    fn ro_cache_overlay_dirs_are_root_only_outside_tmp() {
        assert!(!CACHE_OVERLAY_BASE_DIR.starts_with("/tmp"));
        assert!(CACHE_OVERLAY_BASE_DIR.starts_with("/run/"));

        let tmp = tempfile::tempdir().unwrap();
        let ro_base = tmp.path().join("cache-ro");
        let ovl_base = tmp.path().join("vesper-cache-ovl");
        let (ro_base, ovl_base) = (ro_base.to_str().unwrap(), ovl_base.to_str().unwrap());
        let (lower, upper, work) =
            prepare_ro_cache_overlay_dirs(ro_base, ovl_base, "cache-nix").unwrap();
        let upper_parent = crate::fileops::gopath::dir(&upper);
        for dir in [ro_base, ovl_base, &lower, &upper, &work, &upper_parent] {
            let perm = std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(perm, 0o700, "{dir}");
        }
        for bad in ["", ".", "..", "../escape", "a/b"] {
            assert!(
                prepare_ro_cache_overlay_dirs(ro_base, ovl_base, bad).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn apply_guest_sysctls_hardens_link_protections() {
        let tmp = tempfile::tempdir().unwrap();
        let fs_dir = tmp.path().join("fs");
        std::fs::create_dir_all(&fs_dir).unwrap();
        let want = [
            ("protected_hardlinks", "1\n"),
            ("protected_symlinks", "1\n"),
            ("protected_fifos", "2\n"),
            ("protected_regular", "2\n"),
        ];
        for (name, _) in want {
            std::fs::write(fs_dir.join(name), "0\n").unwrap();
        }
        apply_guest_sysctls(tmp.path().to_str().unwrap());
        for (name, val) in want {
            assert_eq!(std::fs::read_to_string(fs_dir.join(name)).unwrap(), val);
        }
        // Best effort when /proc/sys is unavailable.
        apply_guest_sysctls(tmp.path().join("nonexistent").to_str().unwrap());
    }
}
