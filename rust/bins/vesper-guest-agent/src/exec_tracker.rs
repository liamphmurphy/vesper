//! The PIDs the agent started itself. The orphan reaper (PID 1 inherits every
//! orphan) must not reap these: their owners wait on them and would lose the
//! exit status.

use std::collections::HashSet;
use std::sync::RwLock;

#[derive(Debug, Default)]
pub struct ExecTracker {
    tracked: RwLock<HashSet<i32>>,
}

impl ExecTracker {
    pub fn new() -> ExecTracker {
        ExecTracker::default()
    }

    pub fn track(&self, pid: i32) {
        // A poisoned lock only means another thread panicked mid-insert; the
        // set itself is still a valid set of PIDs.
        self.tracked
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid);
    }

    pub fn untrack(&self, pid: i32) {
        self.tracked
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pid);
    }

    pub fn is_tracked(&self, pid: i32) -> bool {
        self.tracked
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&pid)
    }
}

#[cfg(test)]
mod tests {
    use super::ExecTracker;

    #[test]
    fn tracks_and_untracks() {
        let t = ExecTracker::new();
        assert!(!t.is_tracked(7));
        t.track(7);
        assert!(t.is_tracked(7));
        t.untrack(7);
        assert!(!t.is_tracked(7));
    }
}
