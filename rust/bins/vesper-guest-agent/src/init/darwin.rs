//! Host-test init hooks on macOS: no PID 1 duties, cgroups, guest networking,
//! Docker, or Nix, while keeping POSIX process-group signaling so `cargo test`
//! runs the agent RPC suite cleanly on macOS developer machines.

use std::os::fd::OwnedFd;
use std::process::Command;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::exec_tracker::ExecTracker;
use crate::fileops::goerr::OsError;

pub fn bootstrap_pid1() -> Result<(), OsError> {
    Ok(())
}

pub fn start_orphan_reaper(_cancel: &CancellationToken, _execs: &Arc<ExecTracker>) {}

pub fn sync_and_drop_caches() -> Result<(), OsError> {
    // SAFETY: sync(2) takes no arguments and flushes kernel buffers.
    unsafe {
        libc::sync();
    }
    Ok(())
}

/// Nothing to trim off a Linux guest.
pub fn trim_filesystems() -> u64 {
    0
}

pub fn power_off_guest() {
    // SAFETY: sync(2) takes no arguments and flushes kernel buffers.
    unsafe {
        libc::sync();
    }
    let _ = Command::new("/sbin/shutdown").args(["-h", "now"]).status();
}

pub fn apply_cgroup_limits(_name: &str, _memory: i64, _pids: i64) -> Result<String, OsError> {
    Ok(String::new())
}

pub fn add_pid_to_cgroup(_dir: &str, _pid: u32) -> Result<(), OsError> {
    Ok(())
}

pub async fn kill_and_check_oom(_dir: &str) -> bool {
    false
}

/// No cgroup to join on macOS.
pub fn open_cgroup_procs(_dir: &str) -> Option<OwnedFd> {
    None
}

/// Sends `sig` to the process group led by `pid` (`kill(-pid, sig)`).
pub fn signal_process_group(pid: u32, sig: u32) {
    if pid == 0 || sig == 0 {
        return;
    }
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    let Ok(sig_num) = libc::c_int::try_from(sig) else {
        return;
    };
    // SAFETY: signaling a negative pid targets that process group.
    unsafe {
        let _ = libc::kill(-pgid, sig_num);
    }
}
