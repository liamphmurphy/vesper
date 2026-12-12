//! Unified portable client runtime (`CrClientRuntime`) exposed via UniFFI.
//!
//! Combines Server Profiles (`CrProfileStore`), connection/failover state,
//! SQLite snapshot cache (`QsSnapshotCache`), query invalidation coordinator
//! (`QsQueryCoordinator`), durable FIFO offline queue (`OqOfflineQueue`), live
//! chat streaming (`CsStreamStore`), SSE line framing & reconnect backoff
//! (`SeSseParserState` / `SeReconnectState`), and run/inbox monitor state into
//! a single coarse Rust engine shared across macOS, iOS, `vesper-tui`, and
//! future Linux GUI shells.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::chat_stream::stream_store::{
    CsApplyRunEventResult, CsDeltaInput, CsIncrementalDeltaResult, CsRunEventPushInput,
    CsStreamStore,
};
use crate::profiles::{
    CrEndpointCandidate, CrProfileError, CrProfileStore, CrServerProfile, CrTransportKind,
};
use crate::query_offline::offline_queue::{
    OqFlushDecision, OqOfflineQueue, OqQueueError, OqReplayRequest, build_replay_request_ref,
    extract_created_id_ref, oq_classify_http_flush_error,
};
use crate::query_offline::query_store::{
    QsInvalidation, QsInvalidationEffect, QsQueryCoordinator, QsScopedEntity, QsSessionReset,
};
use crate::query_offline::snapshot_cache::{QsCacheError, QsSnapshotCache};
use crate::sse_monitors::live_updates::se_live_update_invalidation;
use crate::sse_monitors::monitors::{
    se_inbox_monitor_should_refresh, se_run_monitor_should_refresh,
};
use crate::sse_monitors::sse::{
    SeReconnectPolicy, SeReconnectState, SeServerEvent, SeSseParserState,
    se_reconnect_on_connected, se_reconnect_on_disconnected, se_reconnect_state_new,
    se_sse_parser_new, se_sse_parser_push_line,
};

const DEFAULT_GC_IDLE_MS: i64 = 300_000;

/// Error surfaced when initializing or mutating [`CrClientRuntime`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
#[uniffi(flat_error)]
pub enum CrRuntimeError {
    Profile(String),
    Cache(String),
    Queue(String),
    InvalidState(String),
}

impl std::fmt::Display for CrRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Profile(msg) => write!(f, "runtime profile error: {msg}"),
            Self::Cache(msg) => write!(f, "runtime cache error: {msg}"),
            Self::Queue(msg) => write!(f, "runtime offline queue error: {msg}"),
            Self::InvalidState(msg) => write!(f, "runtime invalid state: {msg}"),
        }
    }
}

impl std::error::Error for CrRuntimeError {}

impl From<CrProfileError> for CrRuntimeError {
    fn from(err: CrProfileError) -> Self {
        Self::Profile(err.to_string())
    }
}

impl From<QsCacheError> for CrRuntimeError {
    fn from(err: QsCacheError) -> Self {
        Self::Cache(err.to_string())
    }
}

impl From<OqQueueError> for CrRuntimeError {
    fn from(err: OqQueueError) -> Self {
        Self::Queue(err.to_string())
    }
}

/// High-level connection lifecycle state shared across macOS, iOS, and Rust shells.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CrConnectionPhase {
    Unpaired,
    Disconnected,
    Connecting,
    Connected {
        transport: CrTransportKind,
        url: String,
    },
    Unreachable {
        message: String,
    },
}

/// Action recommended when the app returns to the foreground after probing its active endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CrForegroundAction {
    NoAction,
    Reconnect,
    FlushOfflineQueue,
}

/// Coarse observable snapshot emitted to thin UI shells (`VesperStore` on SwiftUI).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CrRuntimeSnapshot {
    pub invalidation_tick: u64,
    pub session_generation: u64,
    pub phase: CrConnectionPhase,
    pub active_profile_id: Option<String>,
    pub active_base_url: Option<String>,
    pub pending_offline_count: u64,
    pub has_snapshot_data: bool,
    pub last_event_id: Option<String>,
}

/// Outcome of activating a resolved endpoint connection on [`CrClientRuntime`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CrActivationOutcome {
    pub invalidation_tick: u64,
    pub session_generation: u64,
    pub cold_start_refetch_keys: Vec<String>,
    pub session_reset: Option<QsSessionReset>,
    pub should_flush_offline_queue: bool,
}

/// Outcome of establishing (or re-establishing) the `/events` SSE stream.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CrSseConnectedOutcome {
    pub should_fire_reconnect: bool,
    pub should_flush_offline_queue: bool,
    pub invalidation_tick: u64,
}

/// Outcome of feeding one raw SSE line through [`CrClientRuntime::sse_push_line`].
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CrSseLineOutcome {
    pub event: Option<SeServerEvent>,
    pub is_reset: bool,
    pub invalidation_effect: Option<QsInvalidationEffect>,
    pub chat_delta_result: Option<CsIncrementalDeltaResult>,
    pub run_event_result: Option<CsApplyRunEventResult>,
    pub refresh_runs: bool,
    pub refresh_inbox: bool,
    pub invalidation_tick: u64,
}

/// Outcome of an SSE stream disconnect (combining backoff delay and failover trigger).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CrSseDisconnectedOutcome {
    pub delay_ms: u64,
    pub should_schedule_failover: bool,
    pub invalidation_tick: u64,
}

/// Outcome of reporting a failed offline replay attempt to [`CrClientRuntime`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CrOfflineFailureOutcome {
    pub decision: OqFlushDecision,
    pub remaining_count: u64,
    pub invalidation_tick: u64,
}

struct RuntimeState {
    phase: CrConnectionPhase,
    active_base_url: Option<String>,
    has_connected_once: bool,
    session_generation: u64,
    sse_parser: SeSseParserState,
    sse_reconnect: SeReconnectState,
    sse_attempt_seed: u64,
    bonjour_lan_hosts: Vec<String>,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            phase: CrConnectionPhase::Disconnected,
            active_base_url: None,
            has_connected_once: false,
            session_generation: 0,
            sse_parser: se_sse_parser_new(),
            sse_reconnect: se_reconnect_state_new(),
            sse_attempt_seed: 0,
            bonjour_lan_hosts: Vec::new(),
        }
    }
}

/// Unified Rust client runtime managing Server Profiles, connection failover,
/// SQLite snapshot cache, query coordinator, offline mutation queue, SSE framing,
/// and live chat stream state behind one coarse UniFFI handle.
#[derive(uniffi::Object)]
pub struct CrClientRuntime {
    profiles: Arc<CrProfileStore>,
    snapshot_cache: Arc<QsSnapshotCache>,
    query_coordinator: Arc<QsQueryCoordinator>,
    offline_queue: Arc<OqOfflineQueue>,
    stream_store: Arc<CsStreamStore>,
    invalidation_tick: AtomicU64,
    state: Mutex<RuntimeState>,
}

#[uniffi::export]
impl CrClientRuntime {
    /// Opens a persistent runtime storing `profiles.sqlite`, `query-snapshots.sqlite`,
    /// and `offline-queue.sqlite` under `storage_dir`.
    #[uniffi::constructor]
    pub fn open(
        storage_dir: String,
        namespace: String,
        stale_after_ms: i64,
        cache_max_bytes: u64,
    ) -> Result<Arc<Self>, CrRuntimeError> {
        let dir = Path::new(&storage_dir);
        let profiles = CrProfileStore::open(dir.join("profiles.sqlite").display().to_string())?;
        let snapshot_cache = QsSnapshotCache::open(
            dir.join("query-snapshots.sqlite").display().to_string(),
            namespace,
            cache_max_bytes.max(1024 * 1024),
        )?;
        let offline_queue =
            OqOfflineQueue::open(dir.join("offline-queue.sqlite").display().to_string())?;
        Ok(Self::from_parts(
            profiles,
            snapshot_cache,
            offline_queue,
            stale_after_ms,
        ))
    }

    /// Opens an ephemeral in-memory runtime (ideal for tests and previews).
    #[uniffi::constructor]
    pub fn open_in_memory(
        namespace: String,
        stale_after_ms: i64,
        cache_max_bytes: u64,
    ) -> Result<Arc<Self>, CrRuntimeError> {
        let profiles = CrProfileStore::open_in_memory()?;
        let snapshot_cache =
            QsSnapshotCache::open_in_memory(namespace, cache_max_bytes.max(1024 * 1024))?;
        let offline_queue = OqOfflineQueue::open_in_memory()?;
        Ok(Self::from_parts(
            profiles,
            snapshot_cache,
            offline_queue,
            stale_after_ms,
        ))
    }

    // MARK: - Sub-store Accessors

    pub fn profiles(&self) -> Arc<CrProfileStore> {
        Arc::clone(&self.profiles)
    }

    pub fn snapshot_cache(&self) -> Arc<QsSnapshotCache> {
        Arc::clone(&self.snapshot_cache)
    }

    pub fn query_coordinator(&self) -> Arc<QsQueryCoordinator> {
        Arc::clone(&self.query_coordinator)
    }

    pub fn offline_queue(&self) -> Arc<OqOfflineQueue> {
        Arc::clone(&self.offline_queue)
    }

    pub fn stream_store(&self) -> Arc<CsStreamStore> {
        Arc::clone(&self.stream_store)
    }

    // MARK: - Coarse Observable Snapshot

    /// Monotonic invalidation tick incremented on every connection transition,
    /// SSE event, profile switch, or offline queue mutation.
    pub fn invalidation_tick(&self) -> u64 {
        self.invalidation_tick.load(Ordering::SeqCst)
    }

    /// Returns a coarse snapshot of runtime status for `@Observable` UI shells.
    pub fn snapshot(&self) -> CrRuntimeSnapshot {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        CrRuntimeSnapshot {
            invalidation_tick: self.invalidation_tick.load(Ordering::SeqCst),
            session_generation: st.session_generation,
            phase: st.phase.clone(),
            active_profile_id: self.profiles.active_profile_id(),
            active_base_url: st.active_base_url.clone(),
            pending_offline_count: self.offline_queue.count(),
            has_snapshot_data: self.snapshot_cache.has_any_entries(),
            last_event_id: st.sse_reconnect.last_event_id.clone(),
        }
    }

    // MARK: - Server Profiles & Discovery Hints

    /// Updates live Bonjour-discovered LAN hosts (passed from `NWBrowser` on Apple platforms).
    pub fn set_bonjour_lan_hosts(&self, hosts: Vec<String>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.bonjour_lan_hosts = hosts;
    }

    /// Returns priority-ordered candidate endpoints for `profile_id` (or the active
    /// profile when `profile_id` is `None`), combining live Bonjour hints with saved hosts.
    pub fn candidate_endpoints(&self, profile_id: Option<String>) -> Vec<CrEndpointCandidate> {
        let Some(pid) = profile_id.or_else(|| self.profiles.active_profile_id()) else {
            return Vec::new();
        };
        let bonjour = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.bonjour_lan_hosts.clone()
        };
        self.profiles.candidate_endpoints(pid, bonjour)
    }

    /// Upserts a server profile and bumps the invalidation tick.
    pub fn upsert_profile(
        &self,
        profile: CrServerProfile,
        set_active: bool,
    ) -> Result<u64, CrRuntimeError> {
        self.profiles.upsert(profile, set_active)?;
        Ok(self.bump_tick())
    }

    /// Switches the active profile ID and bumps the invalidation tick.
    pub fn select_profile(&self, id: String) -> Result<CrServerProfile, CrRuntimeError> {
        let selected = self.profiles.select(id)?;
        let _ = self.bump_tick();
        Ok(selected)
    }

    /// Removes a server profile and bumps the invalidation tick.
    pub fn remove_profile(&self, id: String) -> Result<bool, CrRuntimeError> {
        let removed = self.profiles.remove(id)?;
        if removed {
            let _ = self.bump_tick();
        }
        Ok(removed)
    }

    // MARK: - Connection Lifecycle

    pub fn mark_unpaired(&self) -> u64 {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.phase = CrConnectionPhase::Unpaired;
            st.active_base_url = None;
            st.sse_parser = se_sse_parser_new();
            st.sse_reconnect = se_reconnect_state_new();
        }
        self.stream_store.clear_all();
        self.bump_tick()
    }

    pub fn mark_connecting(&self) -> u64 {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.phase = CrConnectionPhase::Connecting;
        }
        self.bump_tick()
    }

    pub fn mark_unreachable(&self, message: String) -> u64 {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.phase = CrConnectionPhase::Unreachable { message };
            st.active_base_url = None;
        }
        self.bump_tick()
    }

    /// Activates a live connection to `endpoint_url` under `namespace`, coordinating
    /// snapshot cache namespace isolation, cold-start vs. live session reset, and
    /// SSE cursor reset.
    pub fn activate_connection(
        &self,
        endpoint_url: String,
        transport: CrTransportKind,
        namespace: String,
        now_ms: i64,
    ) -> CrActivationOutcome {
        let current_ns = self.snapshot_cache.current_namespace();
        let same_namespace = current_ns == namespace;
        if !same_namespace {
            self.snapshot_cache.switch_namespace(namespace);
        }

        let (cold_start, session_gen) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let is_cold = !st.has_connected_once && st.active_base_url.is_none() && same_namespace;
            st.has_connected_once = true;
            st.active_base_url = Some(endpoint_url.clone());
            st.phase = CrConnectionPhase::Connected {
                transport,
                url: endpoint_url,
            };
            st.sse_parser = se_sse_parser_new();
            st.sse_reconnect = se_reconnect_state_new();
            if !is_cold {
                st.session_generation += 1;
            }
            (is_cold, st.session_generation)
        };

        let (cold_start_refetch_keys, session_reset) = if cold_start {
            (self.query_coordinator.reconcile_cold_start(), None)
        } else {
            let reset = self
                .query_coordinator
                .reset_for_session_switch(now_ms, true);
            (Vec::new(), Some(reset))
        };

        let tick = self.bump_tick();
        let should_flush_offline_queue = self.offline_queue.count() > 0;
        CrActivationOutcome {
            invalidation_tick: tick,
            session_generation: session_gen,
            cold_start_refetch_keys,
            session_reset,
            should_flush_offline_queue,
        }
    }

    /// Evaluates what action to take on foreground resume after probing the active URL.
    pub fn foreground_decision(&self, healthy: bool, is_flushing: bool) -> CrForegroundAction {
        if !healthy {
            return CrForegroundAction::Reconnect;
        }
        if !is_flushing && self.offline_queue.count() > 0 {
            return CrForegroundAction::FlushOfflineQueue;
        }
        CrForegroundAction::NoAction
    }

    // MARK: - Unified SSE Pipeline

    /// Returns the current `Last-Event-ID` cursor to attach when opening `GET /events`.
    pub fn sse_last_event_id(&self) -> Option<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.sse_reconnect
            .last_event_id
            .clone()
            .filter(|s| !s.is_empty())
    }

    /// Records a successful `/events` SSE stream open and resets the line parser.
    pub fn sse_on_connected(&self) -> CrSseConnectedOutcome {
        let should_fire_reconnect = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = std::mem::take(&mut st.sse_reconnect);
            let outcome = se_reconnect_on_connected(prev);
            st.sse_reconnect = outcome.state;
            st.sse_parser = se_sse_parser_new();
            outcome.should_fire_reconnect
        };
        let tick = self.bump_tick();
        CrSseConnectedOutcome {
            should_fire_reconnect,
            should_flush_offline_queue: should_fire_reconnect && self.offline_queue.count() > 0,
            invalidation_tick: tick,
        }
    }

    /// Feeds one raw SSE line (`data: …`, `id: …`, `retry: …`) through the entire
    /// client pipeline (parser -> reconnect cursor -> `CsStreamStore` ->
    /// `QsQueryCoordinator` -> monitor refresh hints) in a single FFI call.
    pub fn sse_push_line(&self, line: String, now_ms: i64, now_epoch: f64) -> CrSseLineOutcome {
        let event = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev_parser = std::mem::take(&mut st.sse_parser);
            let step = se_sse_parser_push_line(prev_parser, line);
            if let Some(last_id) = step.state.last_event_id.clone() {
                st.sse_reconnect.last_event_id = Some(last_id);
            }
            if let Some(retry_ms) = step.state.retry_ms {
                st.sse_reconnect.server_retry_ms = Some(retry_ms);
            }
            st.sse_parser = step.state;
            step.event
        };

        match event {
            Some(ev) => self.apply_server_event_inner(ev, now_ms, now_epoch),
            None => CrSseLineOutcome {
                event: None,
                is_reset: false,
                invalidation_effect: None,
                chat_delta_result: None,
                run_event_result: None,
                refresh_runs: false,
                refresh_inbox: false,
                invalidation_tick: self.invalidation_tick.load(Ordering::SeqCst),
            },
        }
    }

    /// Applies an already-parsed [`SeServerEvent`] through the unified client pipeline.
    pub fn apply_server_event(
        &self,
        event: SeServerEvent,
        now_ms: i64,
        now_epoch: f64,
    ) -> CrSseLineOutcome {
        self.apply_server_event_inner(event, now_ms, now_epoch)
    }

    /// Records an SSE stream disconnect and returns reconnect backoff delay + failover signal.
    pub fn sse_on_disconnected(
        &self,
        base_delay_ms: u64,
        max_delay_ms: u64,
        jitter_pct: u32,
    ) -> CrSseDisconnectedOutcome {
        let policy = SeReconnectPolicy {
            base_delay_ms,
            max_delay_ms,
            jitter_pct,
        };
        let (delay_ms, should_schedule_failover) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.sse_attempt_seed = st.sse_attempt_seed.wrapping_add(1);
            let seed = st.sse_attempt_seed;
            let prev = std::mem::take(&mut st.sse_reconnect);
            let outcome = se_reconnect_on_disconnected(prev, policy, seed);
            st.sse_reconnect = outcome.state;
            let failover = matches!(st.phase, CrConnectionPhase::Connected { .. });
            (outcome.delay_ms, failover)
        };
        let tick = self.bump_tick();
        CrSseDisconnectedOutcome {
            delay_ms,
            should_schedule_failover,
            invalidation_tick: tick,
        }
    }

    // MARK: - Unified Offline Queue Replay

    /// Marks the head queued action as flushing and returns its planned HTTP wire request.
    pub fn begin_next_offline_replay(&self) -> Result<Option<OqReplayRequest>, CrRuntimeError> {
        let Some(rec) = self.offline_queue.peek() else {
            return Ok(None);
        };
        let _ = self.offline_queue.mark_flushing(rec.id.clone())?;
        Ok(Some(build_replay_request_ref(&rec)))
    }

    /// Completes the head queued action: rewrites any `local-*` references to the
    /// server-assigned ID extracted from `response_body`, pops the head item, and
    /// bumps the invalidation tick.
    pub fn finish_offline_replay_success(
        &self,
        local_id: Option<String>,
        response_body: Vec<u8>,
    ) -> Result<u64, CrRuntimeError> {
        if let Some(lid) = local_id.filter(|s| !s.is_empty())
            && let Some(server_id) = extract_created_id_ref(&response_body)
        {
            let _ = self.offline_queue.rewrite_local_id(lid, server_id)?;
        }
        let _ = self.offline_queue.pop_front()?;
        Ok(self.bump_tick())
    }

    /// Records a failed replay attempt: classifies retryable vs. permanent errors,
    /// updates SQLite (`mark_retry` or `pop_front`), and bumps the invalidation tick.
    pub fn finish_offline_replay_failure(
        &self,
        action_id: String,
        http_status: Option<u16>,
        is_connectivity_or_auth_error: bool,
        error_message: String,
    ) -> Result<CrOfflineFailureOutcome, CrRuntimeError> {
        let decision = if is_connectivity_or_auth_error {
            OqFlushDecision::RetryLater
        } else if let Some(status) = http_status {
            oq_classify_http_flush_error(status)
        } else {
            OqFlushDecision::DropPermanent
        };

        match decision {
            OqFlushDecision::RetryLater => {
                let _ = self.offline_queue.mark_retry(action_id, error_message)?;
            }
            OqFlushDecision::DropPermanent => {
                let _ = self.offline_queue.pop_front()?;
            }
        }
        let tick = self.bump_tick();
        Ok(CrOfflineFailureOutcome {
            decision,
            remaining_count: self.offline_queue.count(),
            invalidation_tick: tick,
        })
    }
}

impl CrClientRuntime {
    fn from_parts(
        profiles: Arc<CrProfileStore>,
        snapshot_cache: Arc<QsSnapshotCache>,
        offline_queue: Arc<OqOfflineQueue>,
        stale_after_ms: i64,
    ) -> Arc<Self> {
        let query_coordinator = QsQueryCoordinator::new(stale_after_ms);
        let stream_store = CsStreamStore::new();
        Arc::new(Self {
            profiles,
            snapshot_cache,
            query_coordinator,
            offline_queue,
            stream_store,
            invalidation_tick: AtomicU64::new(0),
            state: Mutex::new(RuntimeState::default()),
        })
    }

    fn bump_tick(&self) -> u64 {
        self.invalidation_tick.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn apply_server_event_inner(
        &self,
        ev: SeServerEvent,
        now_ms: i64,
        now_epoch: f64,
    ) -> CrSseLineOutcome {
        let is_reset = ev.event_type == "reset";
        if is_reset {
            self.stream_store.clear_all();
        }

        let chat_delta_result = ev.chat_delta.as_ref().map(|d| {
            self.stream_store.apply_delta_incremental(
                CsDeltaInput {
                    chat_id: d.chat_id.clone(),
                    run_id: d.run_id.clone(),
                    turn_id: d.turn_id.clone(),
                    seq: d.seq,
                    delta: d.delta.clone(),
                    reset: d.reset,
                    done: d.done,
                },
                now_epoch,
                false,
            )
        });

        let run_event_result = ev.run_event.as_ref().map(|r| {
            self.stream_store.apply_run_event(CsRunEventPushInput {
                run_id: r.run_id.clone(),
                chat_id: r.chat_id.clone(),
                event_type: r.event_type.clone(),
                at: r.at.clone(),
                payload_json: r.payload_json.clone(),
            })
        });

        let raw_inv = se_live_update_invalidation(ev.event_type.clone(), ev.ids.clone());
        let invalidation_effect = if raw_inv.resources.is_empty()
            && raw_inv.prefixes.is_empty()
            && raw_inv.scoped_entities.is_empty()
        {
            None
        } else {
            let qs_inv = QsInvalidation {
                resources: raw_inv.resources,
                prefixes: raw_inv.prefixes,
                scoped_entities: raw_inv
                    .scoped_entities
                    .into_iter()
                    .map(|(entity, ids)| QsScopedEntity { entity, ids })
                    .collect(),
            };
            Some(
                self.query_coordinator
                    .invalidate(qs_inv, now_ms, DEFAULT_GC_IDLE_MS),
            )
        };

        let refresh_runs = se_run_monitor_should_refresh(ev.event_type.clone());
        let refresh_inbox = se_inbox_monitor_should_refresh(ev.event_type.clone());
        let tick = self.bump_tick();

        CrSseLineOutcome {
            event: Some(ev),
            is_reset,
            invalidation_effect,
            chat_delta_result,
            run_event_result,
            refresh_runs,
            refresh_inbox,
            invalidation_tick: tick,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::cr_profile_paired_companion;

    #[test]
    fn runtime_unifies_profiles_sse_queries_chat_stream_and_offline_replay() {
        let rt = CrClientRuntime::open_in_memory("dev-1".into(), 15_000, 8 * 1024 * 1024)
            .expect("open runtime");

        // 1. Server profile + Bonjour failover ordering.
        let prof = cr_profile_paired_companion(
            "dev-1".into(),
            "iPhone".into(),
            "MacBook".into(),
            8443,
            "deadbeef".into(),
            vec!["192.168.1.10".into()],
            vec!["macbook.tail.ts.net".into()],
            Some("_vesper._tcp".into()),
        );
        rt.upsert_profile(prof, true).expect("upsert profile");
        rt.set_bonjour_lan_hosts(vec!["192.168.1.50".into()]);
        let cands = rt.candidate_endpoints(None);
        assert_eq!(cands.len(), 3);
        assert_eq!(cands[0].url, "https://192.168.1.50:8443");
        assert_eq!(cands[2].transport, CrTransportKind::Tailscale);

        // 2. Register observed query and activate connection.
        rt.query_coordinator().register_entry(
            "/chats".into(),
            vec!["chats".into()],
            vec!["chats".into()],
            1_000,
            true,
        );
        rt.query_coordinator().add_observer("/chats".into(), true);
        let act = rt.activate_connection(
            cands[0].url.clone(),
            CrTransportKind::Lan,
            "dev-1".into(),
            2_000,
        );
        assert!(act.cold_start_refetch_keys.contains(&"/chats".to_string()));
        assert!(act.session_reset.is_none());

        // 3. Single-call SSE fan-out updates reconnect cursor, chat stream, and query invalidation.
        let conn = rt.sse_on_connected();
        assert!(!conn.should_fire_reconnect);
        let _ = rt.sse_push_line("id: 42".into(), 3_000, 3.0);
        assert_eq!(rt.sse_last_event_id().as_deref(), Some("42"));

        let delta_line = r#"data: {"type":"chat.delta","chat_id":"c1","run_id":"r1","turn_id":"t1","seq":1,"delta":"Hi","reset":false,"done":false}"#;
        let step1 = rt.sse_push_line(delta_line.into(), 3_100, 3.1);
        assert!(step1.chat_delta_result.as_ref().is_some_and(|r| r.applied));
        assert!(step1.invalidation_effect.is_none());

        let upd_line = r#"data: {"type":"chat.updated","ids":["c1"]}"#;
        let step2 = rt.sse_push_line(upd_line.into(), 3_200, 3.2);
        assert!(
            step2
                .invalidation_effect
                .as_ref()
                .is_some_and(|e| e.refetch_keys.contains(&"/chats".to_string()))
        );

        let run_line = r#"data: {"type":"run.updated","ids":["r1"]}"#;
        let step3 = rt.sse_push_line(run_line.into(), 3_300, 3.3);
        assert!(step3.refresh_runs);
        assert!(step3.refresh_inbox);

        // 4. Offline replay planner: create + update on the same local_id coalesce, and
        //    a second distinct action replays cleanly after the first pops.
        rt.offline_queue()
            .enqueue_create_calendar_event(
                "act-1".into(),
                "local-ev-1".into(),
                r#"{"title":"Standup"}"#.into(),
                4_000,
            )
            .expect("enqueue create");
        rt.offline_queue()
            .enqueue_update_calendar_event(
                "act-2".into(),
                "local-ev-1".into(),
                Some("Standup".into()),
                r#"{"title":"Daily Standup"}"#.into(),
                4_100,
            )
            .expect("enqueue coalesced update");
        rt.offline_queue()
            .enqueue_quick_capture("act-3".into(), "Buy coffee\nLight roast".into(), 4_200)
            .expect("enqueue capture");

        let req1 = rt
            .begin_next_offline_replay()
            .expect("begin 1")
            .expect("has req 1");
        assert_eq!(req1.method, "POST");
        assert_eq!(req1.path, "/api/v1/calendar/events");
        assert_eq!(req1.local_id.as_deref(), Some("local-ev-1"));
        assert!(
            req1.body_json
                .as_deref()
                .unwrap_or("")
                .contains("Daily Standup")
        );

        rt.finish_offline_replay_success(req1.local_id, br#"{"id":"srv-ev-99"}"#.to_vec())
            .expect("finish 1");

        let req2 = rt
            .begin_next_offline_replay()
            .expect("begin 2")
            .expect("has req 2");
        assert_eq!(req2.method, "POST");
        assert_eq!(req2.path, "/api/v1/knowledge/capture");
        assert!(
            req2.body_json
                .as_deref()
                .unwrap_or("")
                .contains("Buy coffee")
        );

        // 5. Disconnect triggers backoff + failover signal.
        let disc = rt.sse_on_disconnected(1_000, 30_000, 0);
        assert_eq!(disc.delay_ms, 1_000);
        assert!(disc.should_schedule_failover);
        assert_eq!(
            rt.foreground_decision(false, false),
            CrForegroundAction::Reconnect
        );
        assert_eq!(
            rt.foreground_decision(true, false),
            CrForegroundAction::FlushOfflineQueue
        );
    }
}
