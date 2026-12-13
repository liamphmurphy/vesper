//! Hosts that are not a Linux guest have no PID 1 duties, no
//! cgroups and no power-off; the agent only serves RPCs there.

use std::os::fd::OwnedFd;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::exec_tracker::ExecTracker;
use crate::fileops::goerr::OsError;

pub fn bootstrap_pid1() -> Result<(), OsError> {
    Ok(())
}

pub fn start_orphan_reaper(_cancel: &CancellationToken, _execs: &Arc<ExecTracker>) {}

pub fn sync_and_drop_caches() -> Result<(), OsError> {
    Ok(())
}

/// Nothing to trim off a Linux guest.
pub fn trim_filesystems() -> u64 {
    0
}

pub fn power_off_guest() {}

pub fn apply_cgroup_limits(_name: &str, _memory: i64, _pids: i64) -> Result<String, OsError> {
    Ok(String::new())
}

pub fn add_pid_to_cgroup(_dir: &str, _pid: u32) -> Result<(), OsError> {
    Ok(())
}

pub async fn kill_and_check_oom(_dir: &str) -> bool {
    false
}

/// No cgroup to join off Linux.
pub fn open_cgroup_procs(_dir: &str) -> Option<OwnedFd> {
    None
}

/// Signalling a process group is a no-op off Linux.
pub fn signal_process_group(_pid: u32, _sig: u32) {}
