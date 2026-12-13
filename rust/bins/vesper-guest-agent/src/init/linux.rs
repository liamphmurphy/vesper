//! PID 1 bootstrap inside the microVM and the per-exec cgroup
//! plumbing.

use std::ffi::CString;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::sync::Arc;
use std::time::Duration;

use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

use super::{
    CACHE_OVERLAY_BASE_DIR, CACHE_RO_BASE_DIR, NIX_DISK_LABEL, VolumeInfo, apply_guest_sysctls,
    has_persistent_nix, prepare_ro_cache_overlay_dirs, spawn_gate,
};
use crate::exec_tracker::ExecTracker;
use crate::fileops::goerr::{OsError, exit_status_string};
use crate::fileops::gopath;
use crate::fileops::sys;

const OVERLAYFS_SUPER_MAGIC: i64 = 0x794c_7630;

type MountFlags = libc::c_ulong;

/// Mount flags shared by the turn-writable mounts (see `disk_mount_flags`).
pub const WORKSPACE_MOUNT_FLAGS: MountFlags = libc::MS_NOSUID | libc::MS_NODEV;

/// `diskMountFlags`: /workspace, /home/node and /nix outlive turns, so a
/// setuid binary or device node placed on them must not elevate privileges
/// in later turns. dockerd's data root keeps suid: image layers need it.
pub fn disk_mount_flags(target: &str) -> MountFlags {
    let mut flags = libc::MS_NOATIME;
    if matches!(target, "/workspace" | "/home/node" | "/nix") {
        flags |= WORKSPACE_MOUNT_FLAGS;
    }
    flags
}

fn c(s: &str) -> Result<CString, OsError> {
    sys::cstr(s).map_err(OsError::Errno)
}

/// `unix.Mount`: an empty `data` is passed as NULL, as x/sys does.
fn mount(
    src: &str,
    target: &str,
    fstype: &str,
    flags: MountFlags,
    data: &str,
) -> Result<(), OsError> {
    let (src, target, fstype) = (c(src)?, c(target)?, c(fstype)?);
    let data = if data.is_empty() {
        None
    } else {
        Some(c(data)?)
    };
    let data_ptr = data
        .as_ref()
        .map_or(std::ptr::null(), |d| d.as_ptr().cast::<libc::c_void>());
    // SAFETY: every pointer is a live NUL-terminated string or NULL.
    let r = unsafe {
        libc::mount(
            src.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            flags,
            data_ptr,
        )
    };
    if r == 0 { Ok(()) } else { Err(OsError::last()) }
}

fn mkdir_all(path: &str, mode: u32) -> Result<(), OsError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(path)
        .map_err(|e| OsError::path("mkdir", path, e.into()))
}

fn write_file(path: &str, data: &[u8]) -> Result<(), OsError> {
    std::fs::write(path, data).map_err(|e| OsError::path("open", path, e.into()))
}

/// `bootstrapPID1`: prepares mounts, the overlayfs pivot onto the EROFS
/// root, cgroup v2 and the attached virtio-blk / virtiofs disks.
pub fn bootstrap_pid1() -> Result<(), OsError> {
    if std::fs::metadata("/dev/null").is_err() {
        let _ = mkdir_all("/dev", 0o755);
        let _ = mount("devtmpfs", "/dev", "devtmpfs", 0, "");
    }

    if !is_root_overlay() {
        pivot_to_overlay_root().map_err(|e| OsError::msg(format!("pivot overlay root: {e}")))?;
        // Re-exec once on the new overlayfs root so PID 1 drops its text
        // references into /oldroot. exec only returns on failure.
        let args: Vec<String> = std::env::args().collect();
        let mut cmd = std::process::Command::new("/sbin/init");
        if let Some((arg0, rest)) = args.split_first() {
            cmd.arg0(arg0).args(rest);
        }
        let _ = cmd.exec();
        return Err(OsError::msg("re-exec /sbin/init after pivot_root failed"));
    }

    mount_core_fs().map_err(|e| OsError::msg(format!("core mounts: {e}")))?;
    apply_guest_sysctls("/proc/sys");
    setup_cgroups_v2().map_err(|e| OsError::msg(format!("cgroup2 setup: {e}")))?;
    if let Err(e) = setup_zram_swap() {
        tracing::warn!("vesper-guest-agent: warning: zram swap: {e}");
    }
    mount_attached_disks().map_err(|e| OsError::msg(format!("mount disks: {e}")))?;
    Ok(())
}

fn is_root_overlay() -> bool {
    let Ok(root) = c("/") else {
        return false;
    };
    // SAFETY: an all-zero statfs is valid for the kernel to overwrite.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(root.as_ptr(), &mut st) } != 0 {
        return false;
    }
    st.f_type as i64 == OVERLAYFS_SUPER_MAGIC
}

fn chdir(path: &str) -> Result<(), OsError> {
    let p = c(path)?;
    if unsafe { libc::chdir(p.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(OsError::last())
    }
}

fn pivot_to_overlay_root() -> Result<(), OsError> {
    // /mnt exists on the read-only rootfs; a writable tmpfs there holds the
    // overlay's lower/upper/work/merged dirs without touching the read-only /.
    mount("tmpfs", "/mnt", "tmpfs", 0, "mode=0755")
        .map_err(|e| OsError::msg(format!("mount tmpfs /mnt: {e}")))?;
    for dir in ["/mnt/lower", "/mnt/upper", "/mnt/work", "/mnt/merged"] {
        mkdir_all(dir, 0o755)?;
    }
    // A non-recursive bind of / exposes only the underlying EROFS root.
    mount("/", "/mnt/lower", "", libc::MS_BIND | libc::MS_RDONLY, "")
        .map_err(|e| OsError::msg(format!("bind / -> /mnt/lower: {e}")))?;
    mount(
        "overlay",
        "/mnt/merged",
        "overlay",
        0,
        "lowerdir=/mnt/lower,upperdir=/mnt/upper,workdir=/mnt/work",
    )
    .map_err(|e| OsError::msg(format!("mount overlay /mnt/merged: {e}")))?;
    mkdir_all("/mnt/merged/oldroot", 0o755)?;
    mkdir_all("/mnt/merged/run", 0o755)?;
    let _ = mount("", "/", "", libc::MS_REC | libc::MS_PRIVATE, "");
    chdir("/mnt/merged")?;
    let (dot, old) = (c(".")?, c("oldroot")?);
    // SAFETY: pivot_root takes two NUL-terminated paths.
    let pivot = unsafe { libc::syscall(libc::SYS_pivot_root, dot.as_ptr(), old.as_ptr()) };
    if pivot != 0 {
        let err = OsError::last();
        // Fallback when the root was an initramfs or the kernel refused.
        if let Err(merr) = mount(".", "/", "", libc::MS_MOVE, "") {
            return Err(OsError::msg(format!(
                "pivot_root ({err}) and MS_MOVE ({merr})"
            )));
        }
        if unsafe { libc::chroot(dot.as_ptr()) } != 0 {
            return Err(OsError::msg(format!(
                "chroot fallback: {}",
                OsError::last()
            )));
        }
    }
    chdir("/")?;
    if let Ok(old) = c("/oldroot") {
        unsafe { libc::umount2(old.as_ptr(), libc::MNT_DETACH) };
    }
    Ok(())
}

fn ensure_mount(
    src: &str,
    target: &str,
    fstype: &str,
    flags: MountFlags,
    data: &str,
    mode: u32,
) -> Result<(), OsError> {
    let _ = mkdir_all(target, mode);
    if is_mount_point(target) {
        return Ok(());
    }
    mount(src, target, fstype, flags, data)
}

fn mount_core_fs() -> Result<(), OsError> {
    let nosuid_nodev_noexec = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    let nosuid_nodev = libc::MS_NOSUID | libc::MS_NODEV;
    let wrap = |what: &'static str| move |e: OsError| OsError::msg(format!("{what}: {e}"));
    ensure_mount("proc", "/proc", "proc", nosuid_nodev_noexec, "", 0o555).map_err(wrap("/proc"))?;
    ensure_mount("sysfs", "/sys", "sysfs", nosuid_nodev_noexec, "", 0o555).map_err(wrap("/sys"))?;
    ensure_mount("devtmpfs", "/dev", "devtmpfs", 0, "mode=0755", 0o755).map_err(wrap("/dev"))?;
    ensure_mount(
        "devpts",
        "/dev/pts",
        "devpts",
        libc::MS_NOSUID | libc::MS_NOEXEC,
        "gid=5,mode=620,ptmxmode=0666",
        0o755,
    )
    .map_err(wrap("/dev/pts"))?;
    let _ = std::fs::remove_file("/dev/ptmx");
    let _ = std::os::unix::fs::symlink("pts/ptmx", "/dev/ptmx");
    // devtmpfs has no /dev/fd or std links (udev makes them elsewhere); bash
    // process substitution needs them, e.g. nixpkgs' patchelf setup hook.
    for (name, target) in [
        ("/dev/fd", "/proc/self/fd"),
        ("/dev/stdin", "/proc/self/fd/0"),
        ("/dev/stdout", "/proc/self/fd/1"),
        ("/dev/stderr", "/proc/self/fd/2"),
    ] {
        if std::fs::symlink_metadata(name).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            let _ = std::os::unix::fs::symlink(target, name);
        }
    }
    ensure_mount(
        "tmpfs",
        "/dev/shm",
        "tmpfs",
        nosuid_nodev,
        "mode=1777",
        0o1777,
    )
    .map_err(wrap("/dev/shm"))?;
    // /tmp and /workspace are where turn containers may bind from (see the
    // Docker guard), and root in a container could leave a setuid or
    // file-capability binary there for the uid-1000 turn to run.
    // /tmp is RAM charged to the turn's cgroup, so it gets a quarter of the
    // VM: a build dir left there fails with ENOSPC instead of eating the
    // turn's memory limit (put build output on /workspace).
    ensure_mount(
        "tmpfs",
        "/tmp",
        "tmpfs",
        nosuid_nodev,
        TMP_MOUNT_OPTIONS,
        0o1777,
    )
    .map_err(wrap("/tmp"))?;
    ensure_mount("tmpfs", "/run", "tmpfs", nosuid_nodev, "mode=0755", 0o755)
        .map_err(wrap("/run"))?;
    let host = b"vesper";
    unsafe { libc::sethostname(host.as_ptr().cast(), host.len()) };
    Ok(())
}

/// tmpfs options for /tmp; `size=` in percent is of the VM's RAM.
const TMP_MOUNT_OPTIONS: &str = "mode=1777,size=25%";

const ZRAM_SYSFS: &str = "/sys/block/zram0";
const ZRAM_DEV: &str = "/dev/zram0";
/// `SWAP_FLAG_PREFER` and `SWAP_FLAG_PRIO_MASK` from <sys/swap.h>.
const SWAP_FLAG_PREFER: libc::c_int = 0x8000;
const SWAP_FLAG_PRIO_MASK: libc::c_int = 0x7fff;

/// Compressed swap in RAM so a turn's short memory peaks (rustc, the
/// linker) slow down instead of being OOM-killed. Turns can't `swapon`
/// (seccomp), so PID 1 sets it up before any of them start. zram only
/// allocates as pages are swapped out, so the size is a ceiling, not a
/// reservation. Best effort: without it, turns run with no swap as before.
fn setup_zram_swap() -> Result<(), OsError> {
    if std::fs::metadata(ZRAM_SYSFS).is_err() {
        return Err(OsError::msg(format!(
            "{ZRAM_SYSFS} missing (kernel without CONFIG_ZRAM?)"
        )));
    }
    // SAFETY: an all-zero sysinfo is valid for the kernel to overwrite.
    let mut info: libc::sysinfo = unsafe { std::mem::zeroed() };
    if unsafe { libc::sysinfo(&mut info) } != 0 {
        return Err(OsError::msg(format!("sysinfo: {}", OsError::last())));
    }
    let total: u64 = info.totalram.saturating_mul(u64::from(info.mem_unit));
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
    let size = zram_swap_bytes(total, page);
    if size < 2 * page {
        return Err(OsError::msg(format!("{total} bytes of RAM is too little")));
    }
    // The kernel's default compressor is lz4 too; this only pins it.
    let _ = write_file(&gopath::join(&[ZRAM_SYSFS, "comp_algorithm"]), b"lz4");
    write_file(
        &gopath::join(&[ZRAM_SYSFS, "disksize"]),
        size.to_string().as_bytes(),
    )?;
    let header = swap_header(page, size);
    let dev = std::fs::OpenOptions::new()
        .write(true)
        .open(ZRAM_DEV)
        .map_err(|e| OsError::path("open", ZRAM_DEV, e.into()))?;
    dev.write_all_at(&header, 0)
        .and_then(|()| dev.sync_all())
        .map_err(|e| OsError::path("write", ZRAM_DEV, e.into()))?;
    drop(dev);
    let path = c(ZRAM_DEV)?;
    let flags = SWAP_FLAG_PREFER | (100 & SWAP_FLAG_PRIO_MASK);
    // SAFETY: swapon takes a NUL-terminated path and an int.
    if unsafe { libc::syscall(libc::SYS_swapon, path.as_ptr(), flags) } != 0 {
        return Err(OsError::msg(format!(
            "swapon {ZRAM_DEV}: {}",
            OsError::last()
        )));
    }
    Ok(())
}

/// Half the VM's RAM, in whole pages: at the 2–3x lz4 gets on build
/// memory, a full device costs a fifth to a quarter of the RAM.
fn zram_swap_bytes(total_ram: u64, page: u64) -> u64 {
    if page == 0 {
        return 0;
    }
    total_ram / 2 / page * page
}

/// What `mkswap` writes: a version-1 swap header in the first page, with
/// the `SWAPSPACE2` signature in that page's last 10 bytes (`union
/// swap_header` in <linux/swap.h>; no bad pages, no UUID or label).
fn swap_header(page: u64, size: u64) -> Vec<u8> {
    let page_len = usize::try_from(page).unwrap_or(4096);
    let mut h = vec![0u8; page_len];
    let last_page = u32::try_from(size / page - 1).unwrap_or(u32::MAX);
    // info.bootbits[1024], then version, last_page, nr_badpages.
    h[1024..1028].copy_from_slice(&1u32.to_ne_bytes());
    h[1028..1032].copy_from_slice(&last_page.to_ne_bytes());
    h[page_len - 10..].copy_from_slice(b"SWAPSPACE2");
    h
}

fn is_mount_point(path: &str) -> bool {
    let (Ok(st), Ok(pst)) = (
        std::fs::symlink_metadata(path),
        std::fs::symlink_metadata(gopath::dir(path)),
    ) else {
        return false;
    };
    st.dev() != pst.dev()
}

fn setup_cgroups_v2() -> Result<(), OsError> {
    let _ = mkdir_all("/sys/fs/cgroup", 0o755);
    if !is_mount_point("/sys/fs/cgroup") {
        mount("cgroup2", "/sys/fs/cgroup", "cgroup2", 0, "")?;
    }
    let _ = mkdir_all("/sys/fs/cgroup/init.scope", 0o755);
    let _ = write_file("/sys/fs/cgroup/init.scope/cgroup.procs", b"1\n");
    enable_controllers("/sys/fs/cgroup");
    let _ = mkdir_all("/sys/fs/cgroup/turns", 0o755);
    enable_controllers("/sys/fs/cgroup/turns");
    Ok(())
}

fn enable_controllers(cg_dir: &str) {
    let Ok(available) = std::fs::read_to_string(gopath::join(&[cg_dir, "cgroup.controllers"]))
    else {
        return;
    };
    let want: Vec<String> = available
        .split_whitespace()
        .filter(|c| matches!(*c, "memory" | "pids" | "cpu"))
        .map(|c| format!("+{c}"))
        .collect();
    if !want.is_empty() {
        let _ = write_file(
            &gopath::join(&[cg_dir, "cgroup.subtree_control"]),
            want.join(" ").as_bytes(),
        );
    }
}

fn chown(path: &str, uid: u32, gid: u32) {
    let _ = std::os::unix::fs::chown(path, Some(uid), Some(gid));
}

fn mount_attached_disks() -> Result<(), OsError> {
    // Optional HostFolders shared workspace over virtiofs (tag "workspace").
    let _ = mkdir_all("/workspace", 0o777);
    let has_virtio_workspace = mount(
        "workspace",
        "/workspace",
        "virtiofs",
        WORKSPACE_MOUNT_FLAGS,
        "",
    )
    .is_ok();

    // filepath.Glob("/dev/vd[b-z]"), in name order.
    let blocks: Vec<String> = (b'b'..=b'z')
        .map(|l| format!("/dev/vd{}", char::from(l)))
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .collect();
    let infos: Vec<VolumeInfo> = blocks.iter().map(|d| detect_block_volume(d)).collect();
    let persist_nix = has_persistent_nix(&infos);
    for (dev, info) in blocks.iter().zip(&infos) {
        let label = info.label.as_str();
        match info.fs_type.as_str() {
            "ext4" => {
                let (target, chown_node) = match label {
                    "vesper-ws" | "" => {
                        if has_virtio_workspace && label == "vesper-ws" {
                            continue;
                        }
                        if label.is_empty() && dev != "/dev/vdb" {
                            continue;
                        }
                        ("/workspace", true)
                    }
                    "vesper-home" => ("/home/node", true),
                    "vesper-dkr" => ("/var/lib/docker", false),
                    l if l == NIX_DISK_LABEL => {
                        mount_persistent_nix(dev)?;
                        continue;
                    }
                    _ => continue,
                };
                let _ = mkdir_all(target, 0o755);
                mount(dev, target, "ext4", disk_mount_flags(target), "")
                    .map_err(|e| OsError::msg(format!("mount {dev} ({label}) on {target}: {e}")))?;
                if chown_node {
                    chown(target, 1000, 1000);
                }
            }
            "erofs" => {
                let target = match label {
                    "cache-nix" => {
                        if persist_nix {
                            continue;
                        }
                        "/nix"
                    }
                    "cache-gomod" => "/cache/gomod",
                    "cache-npm" => "/cache/npm",
                    "cache-oci" => "/cache/oci",
                    _ => continue,
                };
                mount_ro_cache_with_overlay(dev, target, label);
            }
            _ => {}
        }
    }
    let _ = mkdir_all("/home/node", 0o755);
    chown("/home/node", 1000, 1000);
    let _ = mkdir_all("/workspace", 0o755);
    chown("/workspace", 1000, 1000);
    Ok(())
}

/// `mountPersistentNix`: mounts the vesper-nix disk, seeds it once from the
/// image's /nix, and bind-mounts it over /nix. The atomic rename of nix.tmp
/// to nix is the "seeded" marker, so a crash mid-copy simply reseeds.
fn mount_persistent_nix(dev: &str) -> Result<(), OsError> {
    const MNT: &str = "/run/vesper-nix";
    mkdir_all(MNT, 0o755)?;
    mount(dev, MNT, "ext4", disk_mount_flags("/nix"), "")
        .map_err(|e| OsError::msg(format!("mount {dev} ({NIX_DISK_LABEL}) on {MNT}: {e}")))?;
    let store = gopath::join(&[MNT, "nix"]);
    match std::fs::metadata(&store) {
        Ok(_) => {}
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(OsError::path("stat", store, e.into()));
        }
        Err(_) => {
            let tmp = gopath::join(&[MNT, "nix.tmp"]);
            crate::fileops::os_remove_all(&tmp)
                .map_err(|e| OsError::msg(format!("clean {tmp}: {e}")))?;
            mkdir_all(&tmp, 0o755)?;
            let out = combined_output("cp", &["-a", "/nix/.", &format!("{tmp}/")]);
            if let Err((err, out)) = out {
                return Err(OsError::msg(format!("seed nix disk: {err}: {out}")));
            }
            // Go's *LinkError text: "rename old new: err".
            std::fs::rename(&tmp, &store).map_err(|e| {
                OsError::msg(format!(
                    "seed nix disk: rename {tmp} {store}: {}",
                    OsError::from(e)
                ))
            })?;
        }
    }
    mount(&store, "/nix", "", libc::MS_BIND, "")
        .map_err(|e| OsError::msg(format!("bind {store} on /nix: {e}")))
}

/// Go's `exec.Command(...).CombinedOutput()`: stdout and stderr interleaved
/// in one buffer. On failure, the exec error text and the output.
pub fn combined_output(name: &str, args: &[&str]) -> Result<String, (String, String)> {
    let (mut reader, writer) = match std::io::pipe() {
        Ok(p) => p,
        Err(e) => return Err((OsError::from(e).to_string(), String::new())),
    };
    let writer2 = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => return Err((OsError::from(e).to_string(), String::new())),
    };
    let path = match crate::agent::look_path(name) {
        Ok(p) => p,
        Err(e) => return Err((e.to_string(), String::new())),
    };
    let spawned = {
        let mut cmd = std::process::Command::new(&path);
        cmd.arg0(name)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(writer)
            .stderr(writer2);
        let _gate = spawn_gate();
        cmd.spawn()
    };
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            return Err((
                OsError::path("fork/exec", path, e.into()).to_string(),
                String::new(),
            ));
        }
    };
    // `cmd` (and with it the parent's write ends) is gone, so this read ends
    // when the child and anything it spawned close theirs.
    let mut out = Vec::new();
    let _ = reader.read_to_end(&mut out);
    let out = String::from_utf8_lossy(&out).into_owned();
    match child.wait() {
        Ok(st) if st.success() => Ok(out),
        Ok(st) => Err((exit_status_string(st), out)),
        Err(e) => Err((OsError::from(e).to_string(), out)),
    }
}

fn mount_ro_cache_with_overlay(dev: &str, target: &str, label: &str) {
    let Ok((lower, upper, work)) =
        prepare_ro_cache_overlay_dirs(CACHE_RO_BASE_DIR, CACHE_OVERLAY_BASE_DIR, label)
    else {
        return;
    };
    let _ = mkdir_all(target, 0o755);
    if mount(dev, &lower, "erofs", libc::MS_RDONLY, "").is_err() {
        return;
    }
    let _ = mount(
        "overlay",
        target,
        "overlay",
        WORKSPACE_MOUNT_FLAGS,
        &format!("lowerdir={lower},upperdir={upper},workdir={work}"),
    );
}

/// `detectBlockVolume`: the filesystem type and label from the ext4 or EROFS
/// superblock (both at offset 1024).
pub fn detect_block_volume(dev: &str) -> VolumeInfo {
    let none = VolumeInfo {
        fs_type: String::new(),
        label: String::new(),
    };
    let Ok(f) = std::fs::File::open(dev) else {
        return none;
    };
    let mut buf = [0u8; 2048];
    if f.read_exact_at(&mut buf, 0).is_err() {
        return none;
    }
    parse_superblock(&buf).unwrap_or(none)
}

fn label_from(raw: &[u8]) -> String {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

fn parse_superblock(buf: &[u8; 2048]) -> Option<VolumeInfo> {
    const SB: usize = 1024;
    // ext4: magic 0xEF53 at +0x38, s_volume_name[16] at +0x78.
    if u16::from_le_bytes([buf[SB + 0x38], buf[SB + 0x39]]) == 0xEF53 {
        return Some(VolumeInfo {
            fs_type: "ext4".into(),
            label: label_from(&buf[SB + 0x78..SB + 0x78 + 16]),
        });
    }
    // EROFS: magic 0xE0F5E1E2 at +0, volume_name[16] at +48.
    let magic = u32::from_le_bytes([buf[SB], buf[SB + 1], buf[SB + 2], buf[SB + 3]]);
    if magic == 0xE0F5_E1E2 {
        return Some(VolumeInfo {
            fs_type: "erofs".into(),
            label: label_from(&buf[SB + 48..SB + 64]),
        });
    }
    None
}

/// `startOrphanReaper`: on every SIGCHLD, reaps adopted zombie orphans
/// (PPid 1) that the agent itself is not waiting on.
pub fn start_orphan_reaper(cancel: &CancellationToken, execs: &Arc<ExecTracker>) {
    let mut sigchld = match signal(SignalKind::child()) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(err = %e, "orphan reaper: SIGCHLD handler");
            return;
        }
    };
    let cancel = cancel.clone();
    let execs = Arc::clone(execs);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                got = sigchld.recv() => {
                    if got.is_none() {
                        return;
                    }
                    let execs = Arc::clone(&execs);
                    let _ = tokio::task::spawn_blocking(move || reap_untracked_orphans(&execs)).await;
                }
            }
        }
    });
}

fn reap_untracked_orphans(execs: &ExecTracker) {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    for ent in entries.filter_map(Result::ok) {
        let name = ent.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        if pid <= 1 || execs.is_tracked(pid) {
            continue;
        }
        let Ok(stat) = std::fs::read(ent.path().join("stat")) else {
            continue;
        };
        // Format: pid (comm) state ppid ...; comm may contain ") ".
        let Some(rp) = stat.iter().rposition(|b| *b == b')') else {
            continue;
        };
        if rp + 2 >= stat.len() {
            continue;
        }
        let rest = String::from_utf8_lossy(&stat[rp + 2..]);
        let mut fields = rest.split_whitespace();
        if fields.next() == Some("Z") && fields.next() == Some("1") {
            let _gate = spawn_gate();
            if !execs.is_tracked(pid) {
                let mut status = 0;
                unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            }
        }
    }
}

/// `applyCgroupLimits`: a fresh cgroup under /sys/fs/cgroup/turns with the
/// exec's memory and pids limits. Returns its path. The exec may swap to
/// the VM's zram (`setup_zram_swap`), whose size bounds it; without zram
/// there is no swap to use.
pub fn apply_cgroup_limits(
    name: &str,
    memory_bytes: i64,
    pids_limit: i64,
) -> Result<String, OsError> {
    let dir = gopath::join(&["/sys/fs/cgroup/turns", &gopath::base(name)]);
    mkdir_all(&dir, 0o755)?;
    if memory_bytes > 0 {
        let _ = write_file(
            &gopath::join(&[&dir, "memory.max"]),
            memory_bytes.to_string().as_bytes(),
        );
        let _ = write_file(&gopath::join(&[&dir, "memory.swap.max"]), b"max");
    }
    if pids_limit > 0 {
        let _ = write_file(
            &gopath::join(&[&dir, "pids.max"]),
            pids_limit.to_string().as_bytes(),
        );
    }
    Ok(dir)
}

pub fn add_pid_to_cgroup(dir: &str, pid: u32) -> Result<(), OsError> {
    write_file(
        &gopath::join(&[dir, "cgroup.procs"]),
        pid.to_string().as_bytes(),
    )
}

/// Opens the cgroup's `cgroup.procs` for the child to join itself before it
/// execs (the role of Go's `UseCgroupFD`/`CLONE_INTO_CGROUP`): no code of
/// the exec runs outside its limits. The kernel checks migration permission
/// against the opener (root), so the write still works after the child has
/// dropped to the turn's uid.
pub fn open_cgroup_procs(dir: &str) -> Option<OwnedFd> {
    if dir.is_empty() {
        return None;
    }
    sys::openat(
        libc::AT_FDCWD,
        &gopath::join(&[dir, "cgroup.procs"]),
        libc::O_WRONLY | libc::O_CLOEXEC,
        0,
    )
    .ok()
}

/// `killAndCheckOOM`: reports whether the cgroup hit an OOM kill, then
/// kills everything left in it and removes it.
pub async fn kill_and_check_oom(dir: &str) -> bool {
    if dir.is_empty() {
        return false;
    }
    let mut oom = false;
    if let Ok(events) = std::fs::read_to_string(gopath::join(&[dir, "memory.events"])) {
        for line in events.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let [key, val] = fields[..]
                && (key == "oom" || key == "oom_kill")
                && val.parse::<i64>().unwrap_or(0) > 0
            {
                oom = true;
            }
        }
    }
    let _ = write_file(&gopath::join(&[dir, "cgroup.kill"]), b"1");
    // rmdir fails until the killed processes are gone.
    for _ in 0..20 {
        match std::fs::remove_dir(dir) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
    oom
}

/// `signalProcessGroup`: signals the exec's whole process group (its pid is
/// the group's id: the child was made a group or session leader).
pub fn signal_process_group(pid: u32, sig: u32) {
    if sig == 0 {
        return;
    }
    let (Ok(pid), Ok(sig)) = (i32::try_from(pid), i32::try_from(sig)) else {
        return;
    };
    unsafe { libc::kill(-pid, sig) };
}

/// `syncAndDropCaches`.
pub fn sync_and_drop_caches() -> Result<(), OsError> {
    unsafe { libc::sync() };
    write_file("/proc/sys/vm/drop_caches", b"3\n")
}

/// The writable disks an idle VM trims: the ones that outlive turns. A path
/// on the read-only root (no separate disk) fails with `ENOTTY` or
/// `EOPNOTSUPP` and is skipped.
const TRIM_MOUNTS: [&str; 3] = ["/workspace", "/home/node", "/nix"];

/// `struct fstrim_range` from `<linux/fs.h>`.
#[repr(C)]
struct FstrimRange {
    start: u64,
    len: u64,
    minlen: u64,
}

/// `FITRIM` = `_IOWR('X', 121, struct fstrim_range)`; the same number on
/// x86_64 and aarch64.
const FITRIM: u64 = 0xC018_5879;

/// Discards every free block of the writable disks (what `fstrim` does) so
/// the host's sparse disk image can give the space back, and returns the
/// bytes the kernel reported trimmed. A disk whose device doesn't support
/// discard is skipped; nothing here fails the caller.
pub fn trim_filesystems() -> u64 {
    let mut total = 0u64;
    for mount in TRIM_MOUNTS {
        match trim_mount(mount) {
            Ok(n) => total = total.saturating_add(n),
            Err(e) => tracing::debug!(mount, err = %e, "fstrim skipped"),
        }
    }
    total
}

fn trim_mount(mount: &str) -> std::io::Result<u64> {
    let dir = std::fs::File::open(mount)?;
    let mut range = FstrimRange {
        start: 0,
        len: u64::MAX,
        minlen: 0,
    };
    // SAFETY: FITRIM reads and writes one `fstrim_range` through the pointer,
    // which stays valid for the call; the fd is open for its duration.
    let rc = unsafe {
        libc::ioctl(
            std::os::fd::AsRawFd::as_raw_fd(&dir),
            FITRIM as _,
            &mut range as *mut FstrimRange,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // The kernel writes the trimmed byte count back into `len`.
    Ok(range.len)
}

/// `powerOffGuest`. As a non-root process the reboot call fails (EPERM),
/// which is ignored.
pub fn power_off_guest() {
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_mount_flags_block_setuid_on_turn_writable_disks() {
        let nosuid_nodev = libc::MS_NOSUID | libc::MS_NODEV;
        for target in ["/workspace", "/home/node", "/nix"] {
            assert_eq!(
                disk_mount_flags(target) & nosuid_nodev,
                nosuid_nodev,
                "{target}"
            );
        }
        // dockerd's data root holds image layers with setuid binaries.
        assert_eq!(disk_mount_flags("/var/lib/docker") & libc::MS_NOSUID, 0);
    }

    #[test]
    fn parses_ext4_and_erofs_superblocks() {
        let mut buf = [0u8; 2048];
        buf[1024 + 0x38..1024 + 0x3a].copy_from_slice(&0xEF53u16.to_le_bytes());
        buf[1024 + 0x78..1024 + 0x78 + 9].copy_from_slice(b"vesper-ws");
        assert_eq!(
            parse_superblock(&buf),
            Some(VolumeInfo {
                fs_type: "ext4".into(),
                label: "vesper-ws".into()
            })
        );
        let mut buf = [0u8; 2048];
        buf[1024..1028].copy_from_slice(&0xE0F5_E1E2u32.to_le_bytes());
        buf[1024 + 48..1024 + 57].copy_from_slice(b"cache-nix");
        assert_eq!(
            parse_superblock(&buf).map(|v| v.label),
            Some("cache-nix".into())
        );
        assert_eq!(parse_superblock(&[0u8; 2048]), None);
    }

    #[test]
    fn cgroup_dir_name_is_confined_to_turns() {
        assert_eq!(
            gopath::join(&["/sys/fs/cgroup/turns", &gopath::base("../../etc")]),
            "/sys/fs/cgroup/turns/etc"
        );
    }

    #[test]
    fn zram_swap_is_half_the_ram_in_whole_pages() {
        assert_eq!(zram_swap_bytes(8 << 30, 4096), 4 << 30);
        assert_eq!(zram_swap_bytes(8193, 4096), 4096);
        assert_eq!(zram_swap_bytes(4096, 4096), 0);
        assert_eq!(zram_swap_bytes(8 << 30, 0), 0);
    }

    #[test]
    fn swap_header_matches_mkswap_v1() {
        let h = swap_header(4096, 4 << 30);
        assert_eq!(h.len(), 4096);
        assert_eq!(&h[4086..], b"SWAPSPACE2");
        assert_eq!(u32::from_ne_bytes(h[1024..1028].try_into().unwrap()), 1);
        // 4 GiB is 2^20 pages; last_page is the index of the last one.
        assert_eq!(
            u32::from_ne_bytes(h[1028..1032].try_into().unwrap()),
            (1 << 20) - 1
        );
        assert!(
            h[1032..4086].iter().all(|&b| b == 0),
            "no bad pages, uuid or label"
        );
        assert!(h[..1024].iter().all(|&b| b == 0));
    }

    #[tokio::test]
    async fn kill_and_check_oom_without_a_cgroup_is_false() {
        assert!(!kill_and_check_oom("").await);
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cg");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("memory.events"), "low 0\noom 0\noom_kill 2\n").unwrap();
        assert!(kill_and_check_oom(dir.to_str().unwrap()).await);
    }
}
