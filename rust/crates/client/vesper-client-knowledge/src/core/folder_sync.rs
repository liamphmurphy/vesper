//! Portable 3-way live folder sync watcher engine (`FolderSyncWatcher.swift`).
//!
//! Owns path relevance filtering, ignore rules, binding reconciliation diffing,
//! debounce generation tracking, in-flight gating, and post-sync echo suppression.
//! The macOS shell only manages `FSEvents` streams, sleeps for the requested
//! debounce delay, and issues the HTTP sync request.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

pub const DEFAULT_DEBOUNCE_MS: u64 = 650;
pub const DEFAULT_ECHO_SUPPRESSION_MS: u64 = 1200;

/// Desired folder sync binding reported by the API.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnFolderSyncBinding {
    pub id: String,
    pub local_path: String,
    pub enabled: bool,
}

/// Diff computed when reconciling active watchers against desired bindings.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnFolderSyncReconcilePlan {
    pub stop_ids: Vec<String>,
    pub start_bindings: Vec<KnFolderSyncBinding>,
}

/// Action to take in response to a batch of filesystem events for one `sync_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KnFolderSyncEventDecision {
    Ignore,
    ScheduleDebounce { delay_ms: u64, generation: u64 },
}

/// Returns true if a local filesystem path should trigger a Knowledge folder sync.
///
/// Ignores hidden files/directories (`.` prefix), Vesper temporary/conflict files
/// (`.vesper-sync-*`, `.vesper-conflict-*`), and non-Markdown files with extensions,
/// while allowing `.md`, `.markdown` (case-insensitive) and extensionless directory
/// create/rename events so new subfolders sync.
#[uniffi::export]
pub fn kn_folder_sync_is_relevant_path(raw_path: String) -> bool {
    is_relevant_path(&raw_path)
}

/// Filters a batch of filesystem event paths to those relevant for Knowledge sync.
#[uniffi::export]
pub fn kn_folder_sync_filter_relevant_paths(paths: Vec<String>) -> Vec<String> {
    paths.into_iter().filter(|p| is_relevant_path(p)).collect()
}

/// Returns true when a completed sync report mutated any documents or conflicts
/// and the Knowledge query cache should be invalidated.
#[uniffi::export]
pub fn kn_folder_sync_should_invalidate(pulled: u64, pushed: u64, conflicts: u64) -> bool {
    pulled > 0 || pushed > 0 || conflicts > 0
}

fn is_relevant_path(raw_path: &str) -> bool {
    let mut last_comp = "";
    for comp in raw_path.split(['/', '\\']).filter(|c| !c.is_empty()) {
        if comp.starts_with('.') {
            return false;
        }
        if comp.contains(".vesper-sync-") || comp.contains(".vesper-conflict-") {
            return false;
        }
        last_comp = comp;
    }
    if last_comp.is_empty() {
        return false;
    }
    let lower = last_comp.to_ascii_lowercase();
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        return true;
    }
    // Directory create/rename events don't carry an extension; allow them so new subfolders sync.
    !last_comp.contains('.')
}

#[derive(Default)]
struct EngineState {
    watched: HashMap<String, String>,
    pending_generation: HashMap<String, u64>,
    in_flight: HashSet<String>,
    last_completed_ms: HashMap<String, u64>,
    suppressed_hashes: HashMap<(String, String), String>,
    cached_bases: HashMap<(String, String), String>,
}

/// Stateful coordinator for live folder sync watchers.
#[derive(uniffi::Object)]
pub struct KnFolderSyncEngine {
    debounce_ms: u64,
    echo_suppression_ms: u64,
    state: Mutex<EngineState>,
}

#[uniffi::export]
impl KnFolderSyncEngine {
    #[uniffi::constructor]
    pub fn new(debounce_ms: u64, echo_suppression_ms: u64) -> Self {
        Self {
            debounce_ms,
            echo_suppression_ms,
            state: Mutex::new(EngineState::default()),
        }
    }

    #[uniffi::constructor]
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_DEBOUNCE_MS, DEFAULT_ECHO_SUPPRESSION_MS)
    }

    /// Computes which watchers to stop and which to start for the latest API bindings.
    /// Stopped IDs are immediately removed from internal state; callers should call
    /// `mark_started` for each binding whose OS stream actually starts.
    pub fn reconcile(&self, desired: Vec<KnFolderSyncBinding>) -> KnFolderSyncReconcilePlan {
        let mut desired_by_id: HashMap<String, KnFolderSyncBinding> = HashMap::new();
        for b in desired {
            if b.enabled && !b.local_path.is_empty() {
                desired_by_id.insert(b.id.clone(), b);
            }
        }

        let mut st = self.lock_state();
        let mut stop_ids = Vec::new();
        for (id, active_path) in &st.watched {
            let matches = desired_by_id
                .get(id)
                .map(|b| b.local_path == *active_path)
                .unwrap_or(false);
            if !matches {
                stop_ids.push(id.clone());
            }
        }
        stop_ids.sort();
        for id in &stop_ids {
            st.watched.remove(id);
            st.pending_generation.remove(id);
            st.suppressed_hashes.retain(|(sid, _), _| sid != id);
            st.cached_bases.retain(|(sid, _), _| sid != id);
        }

        let mut start_bindings: Vec<KnFolderSyncBinding> = desired_by_id
            .into_values()
            .filter(|b| !st.watched.contains_key(&b.id))
            .collect();
        start_bindings.sort_by(|a, b| a.id.cmp(&b.id));

        KnFolderSyncReconcilePlan {
            stop_ids,
            start_bindings,
        }
    }

    /// Records that an OS watcher stream successfully started for `sync_id`.
    pub fn mark_started(&self, sync_id: String, local_path: String) {
        let mut st = self.lock_state();
        st.watched.insert(sync_id, local_path);
    }

    /// Records that an OS watcher stream stopped for `sync_id`.
    pub fn mark_stopped(&self, sync_id: String) {
        let mut st = self.lock_state();
        st.watched.remove(&sync_id);
        st.pending_generation.remove(&sync_id);
        st.suppressed_hashes.retain(|(sid, _), _| sid != &sync_id);
        st.cached_bases.retain(|(sid, _), _| sid != &sync_id);
    }

    /// Clears all watched streams, pending debounces, and in-flight state.
    pub fn reset(&self) {
        let mut st = self.lock_state();
        st.watched.clear();
        st.pending_generation.clear();
        st.in_flight.clear();
        st.suppressed_hashes.clear();
        st.cached_bases.clear();
    }

    /// Number of currently active watched folders.
    pub fn watched_count(&self) -> u32 {
        let st = self.lock_state();
        st.watched.len() as u32
    }

    /// Evaluates a batch of raw filesystem paths for `sync_id` at monotonic/epoch `now_ms`.
    pub fn on_fs_events(
        &self,
        sync_id: String,
        paths: Vec<String>,
        now_ms: u64,
    ) -> KnFolderSyncEventDecision {
        if !paths.iter().any(|p| is_relevant_path(p)) {
            return KnFolderSyncEventDecision::Ignore;
        }
        let mut st = self.lock_state();
        if let Some(&completed_ms) = st.last_completed_ms.get(&sync_id)
            && now_ms.saturating_sub(completed_ms) < self.echo_suppression_ms
        {
            return KnFolderSyncEventDecision::Ignore;
        }
        let next_gen = st
            .pending_generation
            .get(&sync_id)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        st.pending_generation.insert(sync_id, next_gen);
        KnFolderSyncEventDecision::ScheduleDebounce {
            delay_ms: self.debounce_ms,
            generation: next_gen,
        }
    }

    /// Attempts to start a sync after a debounce timer fires for `(sync_id, generation)`.
    /// Returns `false` if a newer debounce superseded `generation` or a sync is already in flight.
    pub fn try_begin_sync(&self, sync_id: String, generation: u64) -> bool {
        let mut st = self.lock_state();
        if st.pending_generation.get(&sync_id).copied() != Some(generation) {
            return false;
        }
        if st.in_flight.contains(&sync_id) {
            return false;
        }
        st.pending_generation.remove(&sync_id);
        st.in_flight.insert(sync_id);
        true
    }

    /// Marks a sync as finished at `now_ms`, starting the echo-suppression window.
    pub fn finish_sync(&self, sync_id: String, now_ms: u64) {
        let mut st = self.lock_state();
        st.in_flight.remove(&sync_id);
        st.last_completed_ms.insert(sync_id, now_ms);
    }

    /// Records the SHA-256 hash of a file written to local disk by Vesper so
    /// delayed FSEvents deliveries for that exact write can be suppressed.
    pub fn record_echo_hash(&self, sync_id: String, rel_path: String, sha256: String) {
        let mut st = self.lock_state();
        st.suppressed_hashes.insert((sync_id, rel_path), sha256);
    }

    /// Consumes and returns `true` when `(sync_id, rel_path)` currently matches
    /// a Vesper-written echo hash.
    pub fn consume_echo_hash(&self, sync_id: String, rel_path: String, sha256: String) -> bool {
        let mut st = self.lock_state();
        let key = (sync_id, rel_path);
        if st.suppressed_hashes.get(&key).is_some_and(|h| h == &sha256) {
            st.suppressed_hashes.remove(&key);
            true
        } else {
            false
        }
    }

    /// Caches the latest converged Markdown base snapshot for `(sync_id, rel_path)`
    /// to power sub-second client-side 3-way merges on subsequent edits.
    pub fn record_base_snapshot(&self, sync_id: String, rel_path: String, content: String) {
        let mut st = self.lock_state();
        st.cached_bases.insert((sync_id, rel_path), content);
    }

    /// Removes any cached base snapshot for `(sync_id, rel_path)` after deletion.
    pub fn remove_base_snapshot(&self, sync_id: String, rel_path: String) {
        let mut st = self.lock_state();
        st.cached_bases.remove(&(sync_id, rel_path));
    }

    /// Looks up the cached converged Markdown base snapshot for `(sync_id, rel_path)`.
    pub fn cached_base_snapshot(&self, sync_id: String, rel_path: String) -> Option<String> {
        let st = self.lock_state();
        st.cached_bases.get(&(sync_id, rel_path)).cloned()
    }
}

impl KnFolderSyncEngine {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_filtering_rules() {
        assert!(kn_folder_sync_is_relevant_path(
            "/vault/notes/todo.md".into()
        ));
        assert!(kn_folder_sync_is_relevant_path(
            "/vault/notes/README.MARKDOWN".into()
        ));
        // Extensionless directory event allowed
        assert!(kn_folder_sync_is_relevant_path("/vault/new-folder".into()));

        // Hidden files & dirs ignored
        assert!(!kn_folder_sync_is_relevant_path(
            "/vault/.obsidian/workspace.json".into()
        ));
        assert!(!kn_folder_sync_is_relevant_path("/vault/.git/HEAD".into()));
        assert!(!kn_folder_sync_is_relevant_path("/vault/.DS_Store".into()));

        // Vesper temp & conflict files ignored
        assert!(!kn_folder_sync_is_relevant_path(
            "/vault/note.vesper-sync-123.md".into()
        ));
        assert!(!kn_folder_sync_is_relevant_path(
            "/vault/note.vesper-conflict-abc.md".into()
        ));

        // Other file extensions ignored
        assert!(!kn_folder_sync_is_relevant_path("/vault/image.png".into()));
        assert!(!kn_folder_sync_is_relevant_path("".into()));
        assert!(!kn_folder_sync_is_relevant_path("/".into()));
    }

    #[test]
    fn batch_filter_and_invalidation() {
        let filtered = kn_folder_sync_filter_relevant_paths(vec![
            "/vault/.git/index".into(),
            "/vault/a.md".into(),
            "/vault/b.png".into(),
            "/vault/sub".into(),
        ]);
        assert_eq!(filtered, vec!["/vault/a.md", "/vault/sub"]);

        assert!(!kn_folder_sync_should_invalidate(0, 0, 0));
        assert!(kn_folder_sync_should_invalidate(1, 0, 0));
        assert!(kn_folder_sync_should_invalidate(0, 2, 0));
        assert!(kn_folder_sync_should_invalidate(0, 0, 1));
    }

    #[test]
    fn reconcile_adds_removes_and_replaces_changed_paths() {
        let engine = KnFolderSyncEngine::with_defaults();
        let plan1 = engine.reconcile(vec![
            KnFolderSyncBinding {
                id: "s1".into(),
                local_path: "/a".into(),
                enabled: true,
            },
            KnFolderSyncBinding {
                id: "s2".into(),
                local_path: "/b".into(),
                enabled: false,
            },
            KnFolderSyncBinding {
                id: "s3".into(),
                local_path: "".into(),
                enabled: true,
            },
        ]);
        assert!(plan1.stop_ids.is_empty());
        assert_eq!(plan1.start_bindings.len(), 1);
        assert_eq!(plan1.start_bindings[0].id, "s1");

        engine.mark_started("s1".into(), "/a".into());
        assert_eq!(engine.watched_count(), 1);

        // Change s1 path and add s2
        let plan2 = engine.reconcile(vec![
            KnFolderSyncBinding {
                id: "s1".into(),
                local_path: "/a2".into(),
                enabled: true,
            },
            KnFolderSyncBinding {
                id: "s2".into(),
                local_path: "/b".into(),
                enabled: true,
            },
        ]);
        assert_eq!(plan2.stop_ids, vec!["s1"]);
        assert_eq!(plan2.start_bindings.len(), 2);
        assert_eq!(engine.watched_count(), 0);
    }

    #[test]
    fn debounce_generation_inflight_and_echo_suppression() {
        let engine = KnFolderSyncEngine::new(650, 1200);

        // Irrelevant path ignored
        assert_eq!(
            engine.on_fs_events("s1".into(), vec!["/v/.git/HEAD".into()], 1000),
            KnFolderSyncEventDecision::Ignore
        );

        // First relevant event -> generation 1
        assert_eq!(
            engine.on_fs_events("s1".into(), vec!["/v/a.md".into()], 1000),
            KnFolderSyncEventDecision::ScheduleDebounce {
                delay_ms: 650,
                generation: 1
            }
        );

        // Second event before debounce fires -> generation 2 supersedes 1
        assert_eq!(
            engine.on_fs_events("s1".into(), vec!["/v/b.md".into()], 1200),
            KnFolderSyncEventDecision::ScheduleDebounce {
                delay_ms: 650,
                generation: 2
            }
        );

        // Stale generation 1 rejected
        assert!(!engine.try_begin_sync("s1".into(), 1));
        // Current generation 2 accepted
        assert!(engine.try_begin_sync("s1".into(), 2));
        // Duplicate begin while in-flight rejected
        assert!(!engine.try_begin_sync("s1".into(), 2));

        // Finish at t=2000ms
        engine.finish_sync("s1".into(), 2000);

        // Echo within 1200ms suppressed
        assert_eq!(
            engine.on_fs_events("s1".into(), vec!["/v/b.md".into()], 3199),
            KnFolderSyncEventDecision::Ignore
        );

        // Event at t=3200ms (1200ms elapsed) allowed
        assert_eq!(
            engine.on_fs_events("s1".into(), vec!["/v/b.md".into()], 3200),
            KnFolderSyncEventDecision::ScheduleDebounce {
                delay_ms: 650,
                generation: 1
            }
        );
    }
}
