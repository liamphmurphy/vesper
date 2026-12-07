//! Portable `QueryKey` normalization, prefix/resource/scoped-entity invalidation
//! matching, and `QsQueryCoordinator` state machine for `QueryStore`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use super::policy::percent_decode;

/// Normalized query key representation shared across native shells.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QsQueryKey {
    pub segments: Vec<String>,
    pub resources: Vec<String>,
    pub query: String,
    pub canonical: String,
}

/// Entity-scoped invalidation constraint (e.g. `entity = "chats"`, `ids = ["c1"]`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QsScopedEntity {
    pub entity: String,
    pub ids: Vec<String>,
}

/// Invalidation descriptor matching queries by resource names, path prefixes, or
/// ID-scoped entity constraints.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct QsInvalidation {
    pub resources: Vec<String>,
    pub prefixes: Vec<Vec<String>>,
    pub scoped_entities: Vec<QsScopedEntity>,
}

/// Outcome of completing an in-flight fetch against the coordinator's generation guard.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QsFetchCompletion {
    /// True if the fetch generation still matches the entry's current generation.
    pub accepted: bool,
    /// True if another refetch was queued while this fetch was in flight.
    pub should_refetch: bool,
}

/// Result of applying an invalidation + garbage collection pass.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QsInvalidationEffect {
    pub invalidated_keys: Vec<String>,
    pub refetch_keys: Vec<String>,
    pub garbage_collected_keys: Vec<String>,
}

/// Result of resetting entries for a session/client switch.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QsSessionReset {
    pub session_generation: u64,
    pub retained_keys: Vec<String>,
    pub invalidated_inactive_keys: Vec<String>,
    pub refetch_keys: Vec<String>,
    pub dropped_keys: Vec<String>,
}

/// Splits a path by `/` and strips a leading `["api", "v1"]` prefix.
#[uniffi::export]
pub fn qs_split_path(path: String) -> Vec<String> {
    split_path_ref(&path)
}

fn split_path_ref(path: &str) -> Vec<String> {
    let mut parts: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    if parts.len() >= 2 && parts[0] == "api" && parts[1] == "v1" {
        parts.drain(0..2);
    }
    parts
}

/// Normalizes `(path, template, query)` into a `QsQueryKey`.
#[uniffi::export]
pub fn qs_normalize_key(path: String, template: String, query: String) -> QsQueryKey {
    let segments = split_path_ref(&path);
    let mut resources_seen = HashSet::new();
    let mut resources = Vec::new();
    for seg in split_path_ref(&template) {
        if !seg.starts_with('{') && resources_seen.insert(seg.clone()) {
            resources.push(seg);
        }
    }
    let canonical = if query.is_empty() {
        format!("/{}", segments.join("/"))
    } else {
        format!("/{}?{}", segments.join("/"), query)
    };
    QsQueryKey {
        segments,
        resources,
        query,
        canonical,
    }
}

/// Returns `true` when `segments` starts with `prefix` (comparing percent-decoded segments).
#[uniffi::export]
pub fn qs_matches_prefix(segments: Vec<String>, prefix: Vec<String>) -> bool {
    matches_prefix_ref(&segments, &prefix)
}

fn matches_prefix_ref(segments: &[String], prefix: &[String]) -> bool {
    if prefix.len() > segments.len() {
        return false;
    }
    prefix
        .iter()
        .zip(segments.iter())
        .all(|(p, s)| p == &percent_decode(s))
}

/// Returns `true` when `invalidation` matches a query with the given `segments` and `resources`.
#[uniffi::export]
pub fn qs_invalidation_matches(
    invalidation: QsInvalidation,
    segments: Vec<String>,
    resources: Vec<String>,
) -> bool {
    invalidation_matches_ref(&invalidation, &segments, &resources)
}

fn invalidation_matches_ref(
    invalidation: &QsInvalidation,
    segments: &[String],
    resources: &[String],
) -> bool {
    if segments.len() >= 2
        && let Some(scoped) = invalidation
            .scoped_entities
            .iter()
            .find(|se| se.entity == segments[0])
    {
        let target_id = percent_decode(&segments[1]);
        return scoped.ids.iter().any(|id| id == &target_id);
    }
    if resources
        .iter()
        .any(|r| invalidation.resources.iter().any(|ir| ir == r))
    {
        return true;
    }
    invalidation
        .prefixes
        .iter()
        .any(|prefix| matches_prefix_ref(segments, prefix))
}

#[derive(Debug, Clone)]
struct EntryMeta {
    segments: Vec<String>,
    resources: Vec<String>,
    generation: u64,
    is_invalidated: bool,
    is_fetching: bool,
    has_error: bool,
    last_attempt_ms: Option<i64>,
    last_used_ms: i64,
    observers: u32,
    inactive_observers: u32,
    pending_load: bool,
    refetch_when_done: bool,
}

impl EntryMeta {
    fn needs_fetch(&self, now_ms: i64, stale_after_ms: i64) -> bool {
        if self.is_fetching {
            return false;
        }
        if self.is_invalidated || self.has_error {
            return true;
        }
        match self.last_attempt_ms {
            None => true,
            Some(last) => now_ms - last >= stale_after_ms,
        }
    }
}

struct CoordinatorState {
    stale_after_ms: i64,
    session_generation: u64,
    entries: HashMap<String, EntryMeta>,
}

/// Stateful coordinator managing query generations, staleness, observer counts,
/// prefix/resource invalidations, and garbage collection for `QueryStore`.
#[derive(uniffi::Object)]
pub struct QsQueryCoordinator {
    state: Mutex<CoordinatorState>,
}

#[uniffi::export]
impl QsQueryCoordinator {
    #[uniffi::constructor]
    pub fn new(stale_after_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(CoordinatorState {
                stale_after_ms: stale_after_ms.max(0),
                session_generation: 0,
                entries: HashMap::new(),
            }),
        })
    }

    /// Registers an entry if not already tracked.
    pub fn register_entry(
        &self,
        key: String,
        segments: Vec<String>,
        resources: Vec<String>,
        now_ms: i64,
        hydrated_from_cache: bool,
    ) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.entry(key).or_insert_with(|| EntryMeta {
            segments,
            resources,
            generation: 0,
            is_invalidated: hydrated_from_cache,
            is_fetching: false,
            has_error: false,
            last_attempt_ms: None,
            last_used_ms: now_ms,
            observers: 0,
            inactive_observers: 0,
            pending_load: false,
            refetch_when_done: false,
        });
    }

    /// Updates `last_used_ms` for an entry.
    pub fn touch_entry(&self, key: String, now_ms: i64) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.last_used_ms = now_ms;
        }
    }

    /// Returns `true` when `key` should start a fresh network fetch.
    pub fn needs_fetch(&self, key: String, now_ms: i64) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .get(&key)
            .is_some_and(|e| e.needs_fetch(now_ms, guard.stale_after_ms))
    }

    /// Marks an entry as waiting for a client to connect.
    pub fn mark_pending_load(&self, key: String) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.pending_load = true;
        }
    }

    /// Marks an entry as fetching and returns its current generation token.
    pub fn begin_fetch(&self, key: String, now_ms: i64) -> u64 {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.pending_load = false;
            entry.is_fetching = true;
            entry.last_attempt_ms = Some(now_ms);
            entry.generation
        } else {
            0
        }
    }

    /// Completes an in-flight fetch, guarding against stale writes whose
    /// `fetch_generation` no longer matches the entry's generation.
    pub fn complete_fetch(
        &self,
        key: String,
        fetch_generation: u64,
        succeeded: bool,
        is_cancellation: bool,
    ) -> QsFetchCompletion {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(&key) else {
            return QsFetchCompletion {
                accepted: false,
                should_refetch: false,
            };
        };
        entry.is_fetching = false;
        let accepted = fetch_generation == entry.generation;
        if accepted {
            if succeeded {
                entry.has_error = false;
                entry.is_invalidated = false;
            } else if !is_cancellation {
                entry.has_error = true;
            }
        }
        let should_refetch = entry.refetch_when_done;
        entry.refetch_when_done = false;
        QsFetchCompletion {
            accepted,
            should_refetch,
        }
    }

    /// Requests an immediate refetch: returns `true` if caller should start fetching
    /// now, or `false` if a fetch is already in flight (and `refetch_when_done` was set).
    pub fn request_refetch(&self, key: String) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(&key) else {
            return false;
        };
        if entry.is_fetching {
            entry.refetch_when_done = true;
            false
        } else {
            true
        }
    }

    /// Bumps the entry's generation counter on a local write (optimistic update,
    /// rollback, or `setData`) so any earlier in-flight fetch is dropped.
    pub fn record_local_write(&self, key: String) -> u64 {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.generation += 1;
            entry.has_error = false;
            entry.generation
        } else {
            0
        }
    }

    /// Increments active or inactive observer count for `key`.
    pub fn add_observer(&self, key: String, active: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            if active {
                entry.observers = entry.observers.saturating_add(1);
            } else {
                entry.inactive_observers = entry.inactive_observers.saturating_add(1);
            }
        }
    }

    /// Decrements active or inactive observer count for `key`.
    pub fn remove_observer(&self, key: String, active: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            if active {
                let was_observed = entry.observers > 0;
                entry.observers = entry.observers.saturating_sub(1);
                if was_observed && entry.observers == 0 {
                    entry.pending_load = false;
                }
            } else {
                entry.inactive_observers = entry.inactive_observers.saturating_sub(1);
            }
        }
    }

    /// Moves `count` observers from inactive to active for each `(key, count)` pair,
    /// updates `last_used_ms`, and returns keys that need revalidation now.
    pub fn activate_scope_keys(
        &self,
        keys: Vec<String>,
        counts: Vec<u32>,
        now_ms: i64,
    ) -> Vec<String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let stale_after_ms = guard.stale_after_ms;
        let mut to_revalidate = Vec::new();
        for (key, count) in keys.into_iter().zip(counts) {
            if count == 0 {
                continue;
            }
            if let Some(entry) = guard.entries.get_mut(&key) {
                entry.inactive_observers = entry.inactive_observers.saturating_sub(count);
                entry.observers = entry.observers.saturating_add(count);
                entry.last_used_ms = now_ms;
                if entry.needs_fetch(now_ms, stale_after_ms) {
                    to_revalidate.push(key);
                }
            }
        }
        to_revalidate
    }

    /// Moves `count` observers from active to inactive for each `(key, count)` pair.
    pub fn deactivate_scope_keys(&self, keys: Vec<String>, counts: Vec<u32>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for (key, count) in keys.into_iter().zip(counts) {
            if count == 0 {
                continue;
            }
            if let Some(entry) = guard.entries.get_mut(&key) {
                entry.observers = entry.observers.saturating_sub(count);
                entry.inactive_observers = entry.inactive_observers.saturating_add(count);
                if entry.observers == 0 {
                    entry.pending_load = false;
                }
            }
        }
    }

    /// Marks a single entry invalidated. Returns `true` if it has active observers.
    pub fn mark_invalidated(&self, key: String) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.is_invalidated = true;
            entry.observers > 0
        } else {
            false
        }
    }

    /// Marks every entry matching `invalidation` stale, then runs garbage collection.
    pub fn invalidate(
        &self,
        invalidation: QsInvalidation,
        now_ms: i64,
        gc_idle_ms: i64,
    ) -> QsInvalidationEffect {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let is_empty = invalidation.resources.is_empty()
            && invalidation.prefixes.is_empty()
            && invalidation.scoped_entities.is_empty();
        if is_empty {
            return QsInvalidationEffect {
                invalidated_keys: Vec::new(),
                refetch_keys: Vec::new(),
                garbage_collected_keys: Vec::new(),
            };
        }

        let mut invalidated_keys = Vec::new();
        let mut refetch_keys = Vec::new();
        for (key, entry) in guard.entries.iter_mut() {
            if invalidation_matches_ref(&invalidation, &entry.segments, &entry.resources) {
                entry.is_invalidated = true;
                invalidated_keys.push(key.clone());
                if entry.observers > 0 {
                    refetch_keys.push(key.clone());
                }
            }
        }
        let garbage_collected_keys = collect_garbage_locked(&mut guard, now_ms, gc_idle_ms);
        QsInvalidationEffect {
            invalidated_keys,
            refetch_keys,
            garbage_collected_keys,
        }
    }

    /// Drops unobserved, non-fetching entries idle longer than `idle_ms`.
    pub fn collect_garbage(&self, now_ms: i64, idle_ms: i64) -> Vec<String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        collect_garbage_locked(&mut guard, now_ms, idle_ms)
    }

    /// Marks all tracked entries invalidated for cold-start reconciliation and
    /// returns keys that should refetch immediately (`observers > 0 || pending_load`).
    pub fn reconcile_cold_start(&self) -> Vec<String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut refetch_keys = Vec::new();
        for (key, entry) in guard.entries.iter_mut() {
            entry.is_invalidated = true;
            if entry.observers > 0 || entry.pending_load {
                refetch_keys.push(key.clone());
            }
        }
        refetch_keys
    }

    /// Resets tracked entries on a live session switch, retaining observed/pending
    /// entries with fresh generation state and incrementing `session_generation`.
    pub fn reset_for_session_switch(&self, now_ms: i64, has_client: bool) -> QsSessionReset {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::mem::take(&mut guard.entries);
        let mut retained_keys = Vec::new();
        let mut invalidated_inactive_keys = Vec::new();
        let mut refetch_keys = Vec::new();
        let mut dropped_keys = Vec::new();

        for (key, old) in previous {
            if old.observers > 0 || old.inactive_observers > 0 || old.pending_load {
                let is_inactive_only = old.inactive_observers > 0 && old.observers == 0;
                let fresh = EntryMeta {
                    segments: old.segments,
                    resources: old.resources,
                    generation: 0,
                    is_invalidated: is_inactive_only,
                    is_fetching: false,
                    has_error: false,
                    last_attempt_ms: None,
                    last_used_ms: now_ms,
                    observers: old.observers,
                    inactive_observers: old.inactive_observers,
                    pending_load: old.pending_load,
                    refetch_when_done: false,
                };
                if is_inactive_only {
                    invalidated_inactive_keys.push(key.clone());
                }
                if has_client && (fresh.observers > 0 || fresh.pending_load) {
                    refetch_keys.push(key.clone());
                }
                retained_keys.push(key.clone());
                guard.entries.insert(key, fresh);
            } else {
                dropped_keys.push(key);
            }
        }
        guard.session_generation += 1;
        QsSessionReset {
            session_generation: guard.session_generation,
            retained_keys,
            invalidated_inactive_keys,
            refetch_keys,
            dropped_keys,
        }
    }

    pub fn entry_generation(&self, key: String) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.get(&key).map_or(0, |e| e.generation)
    }

    pub fn session_generation(&self) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.session_generation
    }

    pub fn entry_count(&self) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.len() as u64
    }
}

fn collect_garbage_locked(state: &mut CoordinatorState, now_ms: i64, idle_ms: i64) -> Vec<String> {
    let cutoff = now_ms - idle_ms;
    let mut dropped = Vec::new();
    state.entries.retain(|key, entry| {
        let keep = !(entry.observers == 0
            && entry.inactive_observers == 0
            && !entry.is_fetching
            && entry.last_used_ms < cutoff);
        if !keep {
            dropped.push(key.clone());
        }
        keep
    });
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_keys_and_matches_prefixes_and_scoped_entities() {
        let k = qs_normalize_key(
            "/api/v1/chats/chat%201/messages".into(),
            "/chats/{id}/messages".into(),
            "limit=50".into(),
        );
        assert_eq!(k.segments, vec!["chats", "chat%201", "messages"]);
        assert_eq!(k.resources, vec!["chats", "messages"]);
        assert_eq!(k.canonical, "/chats/chat%201/messages?limit=50");

        assert!(qs_matches_prefix(
            k.segments.clone(),
            vec!["chats".into(), "chat 1".into()]
        ));
        assert!(!qs_matches_prefix(
            k.segments.clone(),
            vec!["chats".into(), "chat 2".into()]
        ));

        // Scoped entity matches only the targeted chat ID.
        let inv = QsInvalidation {
            resources: vec!["chats".into()],
            prefixes: vec![],
            scoped_entities: vec![QsScopedEntity {
                entity: "chats".into(),
                ids: vec!["chat 1".into()],
            }],
        };
        assert!(qs_invalidation_matches(
            inv.clone(),
            k.segments.clone(),
            k.resources.clone()
        ));
        assert!(!qs_invalidation_matches(
            inv,
            vec!["chats".into(), "chat-other".into(), "messages".into()],
            vec!["chats".into(), "messages".into()],
        ));
    }

    #[test]
    fn coordinator_tracks_generations_stale_writes_invalidation_and_gc() {
        let coord = QsQueryCoordinator::new(30_000);
        let k1 = qs_normalize_key(
            "/api/v1/tickets/PAY-1".into(),
            "/tickets/{key}".into(),
            "".into(),
        );
        let k2 = qs_normalize_key(
            "/api/v1/tickets/PAY-2".into(),
            "/tickets/{key}".into(),
            "".into(),
        );

        coord.register_entry(
            k1.canonical.clone(),
            k1.segments.clone(),
            k1.resources.clone(),
            1_000,
            false,
        );
        coord.register_entry(
            k2.canonical.clone(),
            k2.segments.clone(),
            k2.resources.clone(),
            1_000,
            false,
        );

        // Stale-write guard: local write bumps generation while fetch is in flight.
        assert!(coord.needs_fetch(k1.canonical.clone(), 1_000));
        let fetch_gen = coord.begin_fetch(k1.canonical.clone(), 1_000);
        assert_eq!(fetch_gen, 0);
        assert_eq!(coord.record_local_write(k1.canonical.clone()), 1);
        let completion = coord.complete_fetch(k1.canonical.clone(), fetch_gen, true, false);
        assert!(
            !completion.accepted,
            "fetch started before local write must be dropped"
        );

        // Fresh fetch succeeds and respects stale_after window.
        let fetch_gen2 = coord.begin_fetch(k1.canonical.clone(), 2_000);
        assert_eq!(fetch_gen2, 1);
        let completion2 = coord.complete_fetch(k1.canonical.clone(), fetch_gen2, true, false);
        assert!(completion2.accepted);
        assert!(!coord.needs_fetch(k1.canonical.clone(), 10_000));
        assert!(coord.needs_fetch(k1.canonical.clone(), 33_000));

        // Prefix invalidation marks both stale, but only observed k1 refetches immediately.
        coord.add_observer(k1.canonical.clone(), true);
        let effect = coord.invalidate(
            QsInvalidation {
                resources: vec![],
                prefixes: vec![vec!["tickets".into()]],
                scoped_entities: vec![],
            },
            400_000,
            300_000,
        );
        assert_eq!(effect.invalidated_keys.len(), 2);
        assert_eq!(effect.refetch_keys, vec![k1.canonical.clone()]);
        assert_eq!(effect.garbage_collected_keys, vec![k2.canonical.clone()]);
        assert_eq!(coord.entry_count(), 1);
    }

    #[test]
    fn coordinator_handles_cold_start_reconcile_and_session_switch() {
        let coord = QsQueryCoordinator::new(30_000);
        let k1 = qs_normalize_key(
            "/api/v1/tickets/PAY-1".into(),
            "/tickets/{key}".into(),
            "".into(),
        );
        let k2 = qs_normalize_key(
            "/api/v1/tickets/PAY-2".into(),
            "/tickets/{key}".into(),
            "".into(),
        );

        coord.register_entry(
            k1.canonical.clone(),
            k1.segments.clone(),
            k1.resources.clone(),
            1_000,
            true,
        );
        coord.register_entry(
            k2.canonical.clone(),
            k2.segments.clone(),
            k2.resources.clone(),
            1_000,
            false,
        );
        coord.add_observer(k1.canonical.clone(), true);
        coord.add_observer(k2.canonical.clone(), false);

        // Cold-start reconciliation refetches active observed entry only.
        let cold_refetch = coord.reconcile_cold_start();
        assert_eq!(cold_refetch, vec![k1.canonical.clone()]);

        // Session switch increments session_generation, retains both observed entries,
        // marks inactive-only k2 invalidated, and refetches active k1.
        let reset = coord.reset_for_session_switch(2_000, true);
        assert_eq!(reset.session_generation, 1);
        assert_eq!(coord.session_generation(), 1);
        assert_eq!(reset.retained_keys.len(), 2);
        assert_eq!(reset.invalidated_inactive_keys, vec![k2.canonical.clone()]);
        assert_eq!(reset.refetch_keys, vec![k1.canonical.clone()]);
        assert!(reset.dropped_keys.is_empty());

        // Activating hidden scope moves k2 to active and triggers revalidation.
        let revalidate = coord.activate_scope_keys(vec![k2.canonical.clone()], vec![1], 3_000);
        assert_eq!(revalidate, vec![k2.canonical.clone()]);
    }
}
