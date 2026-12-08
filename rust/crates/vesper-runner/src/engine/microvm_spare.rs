//! Spare VMs booted ahead of the runs that will use them.
//!
//! Ported from `server/internal/runner/microvm_spare.go`. Most of the Go file
//! is methods on the unported `MicroVM` type (the spare pool's mutex and wait
//! group, `bootVM`, `createDisks`, `claimSpare`, `closeSpares`), so only the
//! self-contained parts are here: the spare record, the pool selection rule,
//! teardown, and the sizing helpers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::microvm::{DriveSpec, Egress, Vm};

/// A backend that keeps VMs booted ahead of the runs that will use them, so a
/// new chat's first turn doesn't wait for one to boot.
pub trait SpareWarmer: Send + Sync {
    /// Starts booting spares up to the configured number. It doesn't wait for
    /// them.
    fn warm_spares(&self);
}

/// When a VM was paused: Go's `time.Time` carries both clocks, and the elapsed
/// time is the greater of the two (the monotonic clock can freeze across host
/// sleep).
#[derive(Debug, Clone, Copy)]
pub struct PausedAt {
    pub mono: Instant,
    pub wall: SystemTime,
}

impl PausedAt {
    pub fn now() -> Self {
        PausedAt {
            mono: Instant::now(),
            wall: SystemTime::now(),
        }
    }
}

/// A VM booted on fresh disks that no run owns yet. It idles ballooned to the
/// idle memory target and paused until a new run claims it.
pub struct SpareVm {
    pub dir: PathBuf,
    pub vm: Arc<dyn Vm>,
    pub egress: Option<Arc<Egress>>,
    /// The cache drives it booted with.
    pub cache: Vec<DriveSpec>,
    pub paused_at: Option<PausedAt>,
}

/// Bounds one spare's disks and boot; a first boot may also format the disk
/// templates.
pub const SPARE_BOOT_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// How long a spare's teardown may take before giving up on stopping its VM.
pub const SPARE_DISCARD_TIMEOUT: Duration = Duration::from_secs(5);

/// Where spares keep their disks.
pub fn spares_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("spares")
}

/// Pops the first ready spare booted with today's cache drives, discarding any
/// booted with older ones (a VM's drives are fixed at boot). Returns the spare
/// to use, if any, and the stale ones for the caller to [`discard_spare`].
pub fn take_spare(
    spares: &mut Vec<SpareVm>,
    current: &[DriveSpec],
) -> (Option<SpareVm>, Vec<SpareVm>) {
    let mut stale = Vec::new();
    while !spares.is_empty() {
        let sp = spares.remove(0);
        if sp.cache == current {
            return (Some(sp), stale);
        }
        stale.push(sp);
    }
    (None, stale)
}

/// Stops a spare's VM and removes its disks (unless its dir was cleared because
/// they now belong to a run).
pub async fn discard_spare(sp: SpareVm) {
    let _ = tokio::time::timeout(SPARE_DISCARD_TIMEOUT, sp.vm.stop()).await;
    drop(sp.egress);
    if !sp.dir.as_os_str().is_empty() {
        let _ = std::fs::remove_dir_all(&sp.dir);
    }
}

/// The balloon target, in MB, of a VM nothing is running in: `idle_memory_mb`
/// (192 when unset) capped at the VM's memory (`memory_mb`, 2048 when unset).
pub fn idle_memory_mb(idle_memory_mb: i64, memory_mb: i64) -> i64 {
    let idle = if idle_memory_mb <= 0 {
        192
    } else {
        idle_memory_mb
    };
    let mem = if memory_mb <= 0 { 2048 } else { memory_mb };
    idle.min(mem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microvm::{MemDriver, VmConfig};

    fn spare(dir: &Path, drive: &str, driver: &MemDriver) -> SpareVm {
        let cache = vec![DriveSpec {
            path: PathBuf::from(drive),
            read_only: true,
        }];
        SpareVm {
            dir: dir.to_path_buf(),
            vm: driver.start_mem(VmConfig::default()),
            egress: None,
            cache,
            paused_at: None,
        }
    }

    #[test]
    fn idle_memory_defaults_and_caps() {
        assert_eq!(idle_memory_mb(0, 0), 192);
        assert_eq!(idle_memory_mb(512, 0), 512);
        assert_eq!(idle_memory_mb(512, 256), 256);
        assert_eq!(idle_memory_mb(-1, -1), 192);
        assert_eq!(spares_dir(Path::new("/s")), PathBuf::from("/s/spares"));
    }

    #[tokio::test]
    async fn stale_spares_are_discarded_and_the_current_one_taken() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let driver = MemDriver::new();
        let (d1, d2) = (tmp.path().join("one"), tmp.path().join("two"));
        std::fs::create_dir_all(&d1).expect("mkdir");
        std::fs::create_dir_all(&d2).expect("mkdir");
        let mut pool = vec![
            spare(&d1, "/old.erofs", &driver),
            spare(&d2, "/new.erofs", &driver),
        ];
        let current = pool[1].cache.clone();
        let (got, stale) = take_spare(&mut pool, &current);
        assert_eq!(got.as_ref().map(|s| s.dir.clone()), Some(d2.clone()));
        assert_eq!(stale.len(), 1);
        assert!(pool.is_empty());
        for sp in stale {
            discard_spare(sp).await;
        }
        assert!(!d1.exists(), "stale spare's disks removed");
        assert!(d2.exists());
        // A spare whose dir was handed to a run keeps the disks.
        let mut claimed = got.expect("spare");
        claimed.dir = PathBuf::new();
        discard_spare(claimed).await;
        assert!(d2.exists());
        let (none, stale) = take_spare(&mut Vec::new(), &current);
        assert!(none.is_none() && stale.is_empty());
    }
}
