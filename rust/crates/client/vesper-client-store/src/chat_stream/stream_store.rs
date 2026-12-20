//! Live chat delta stream store, turn state transitions, ephemeral run-event deduplication/merging,
//! and turn-end reconciliation logic, ported from
//! `macos/Sources/VesperCore/Native/Chat/ChatStreamStore.swift`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use vesper_client_rich_blocks::streaming::{
    RbStreamingMarkdownDisplay, StreamingFenceState, rb_streaming_prepare_for_display,
};

use super::{parse_rfc3339_epoch, trim_ws_nl};

const DRAFTING_RIBBON_THRESHOLD: usize = 160;
const MAX_EPHEMERAL_EVENTS_PER_RUN: usize = 500;
const MAX_COMPLETED_TURN_IDS: usize = 128;
const MAX_TRACKED_STREAMS: usize = 64;
const MAX_TRACKED_EPHEMERAL_RUNS: usize = 32;
const MAX_TRACKED_STREAMED_REPLIES: usize = 64;

/// Incoming `chat.delta` frame passed from the shell.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsDeltaInput {
    pub chat_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub seq: i64,
    pub delta: String,
    pub reset: bool,
    pub done: bool,
}

/// Snapshot of a live streaming turn's observable state.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsTurnSnapshot {
    pub chat_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub raw_text: String,
    pub display: Option<RbStreamingMarkdownDisplay>,
    pub is_done: bool,
    pub updated_at_epoch: f64,
    pub segment_started_at_epoch: Option<f64>,
    pub segment_generation: i64,
    pub raw_text_revision: u64,
    pub closed_segments: Vec<String>,
    pub has_any_text: bool,
    pub is_drafting_prose: bool,
    pub last_seq: i64,
}

/// Result of applying a `chat.delta` frame to `CsStreamStore`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsApplyDeltaResult {
    pub applied: bool,
    pub should_flush_now: bool,
    pub evicted_chat_ids: Vec<String>,
    pub turn: Option<CsTurnSnapshot>,
}

/// Lightweight per-delta turn update returned by `apply_delta_incremental` to avoid cloning
/// and copying the entire accumulated `raw_text` and `closed_segments` across UniFFI on every
/// streamed token.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsTurnDeltaMeta {
    pub chat_id: String,
    pub run_id: String,
    pub turn_id: String,
    /// `Some(...)` only when the turn was newly created, reset, or switched (`turn_changed`);
    /// `None` on normal appends so the shell appends `delta.delta` locally in O(|delta|).
    pub raw_text_override: Option<String>,
    /// `Some(...)` only when `closed_segments` changed (reset or turn switch).
    pub closed_segments_override: Option<Vec<String>>,
    pub display: Option<RbStreamingMarkdownDisplay>,
    pub is_done: bool,
    pub updated_at_epoch: f64,
    pub segment_started_at_epoch: Option<f64>,
    pub segment_generation: i64,
    pub raw_text_revision: u64,
    pub has_any_text: bool,
    pub is_drafting_prose: bool,
    pub last_seq: i64,
}

/// Result of `CsStreamStore::apply_delta_incremental`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsIncrementalDeltaResult {
    pub applied: bool,
    pub should_flush_now: bool,
    pub evicted_chat_ids: Vec<String>,
    pub turn: Option<CsTurnDeltaMeta>,
}

/// Serialized persisted run event passed into `merged_event_indices`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsRunEventInput {
    pub seq: i64,
    pub event_type: String,
    pub at: String,
    pub payload_json: String,
}

/// Incoming pushed `run.event` frame.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsRunEventPushInput {
    pub run_id: String,
    pub chat_id: Option<String>,
    pub event_type: String,
    pub at: String,
    pub payload_json: String,
}

/// How `apply_run_event` mutated the run's ephemeral event list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CsRunEventAction {
    /// A terminal lifecycle event arrived for a background run with no mounted stream; its
    /// ephemeral buffer was pruned.
    Pruned,
    /// The event was appended with `synthetic_seq`, optionally coalescing prior PR-gate progress
    /// frames and trimming `trimmed_prefix_count` oldest entries to stay under capacity.
    Appended {
        synthetic_seq: i64,
        coalesced_pr_gate_progress: bool,
        trimmed_prefix_count: u32,
    },
}

/// Result of applying a pushed `run.event` frame.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsApplyRunEventResult {
    pub action: CsRunEventAction,
    pub evicted_run_ids: Vec<String>,
}

/// Minimal persisted chat message fields needed by `is_superseded` and `reconcile`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsMessageRef {
    pub role: String,
    pub run_id: Option<String>,
    pub body_md: String,
}

/// Side effects the shell should mirror after `reconcile`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsReconcileResult {
    pub cleared_stream: bool,
    pub cleared_ephemeral_run_id: Option<String>,
}

#[derive(Debug, Clone)]
struct TurnState {
    chat_id: String,
    run_id: String,
    turn_id: String,
    raw_text: String,
    raw_char_count: usize,
    has_non_ws_raw: bool,
    fence_state: StreamingFenceState,
    is_done: bool,
    updated_at_epoch: f64,
    segment_started_at_epoch: Option<f64>,
    segment_generation: i64,
    raw_text_revision: u64,
    closed_segments: Vec<String>,
    has_any_text: bool,
    is_drafting_prose: bool,
    last_seq: i64,
}

impl TurnState {
    fn new(chat_id: String, run_id: String, turn_id: String, now_epoch: f64) -> Self {
        Self {
            chat_id,
            run_id,
            turn_id,
            raw_text: String::new(),
            raw_char_count: 0,
            has_non_ws_raw: false,
            fence_state: StreamingFenceState::default(),
            is_done: false,
            updated_at_epoch: now_epoch,
            segment_started_at_epoch: None,
            segment_generation: 0,
            raw_text_revision: 0,
            closed_segments: Vec::new(),
            has_any_text: false,
            is_drafting_prose: false,
            last_seq: 0,
        }
    }

    fn snapshot(&self, display: Option<RbStreamingMarkdownDisplay>) -> CsTurnSnapshot {
        CsTurnSnapshot {
            chat_id: self.chat_id.clone(),
            run_id: self.run_id.clone(),
            turn_id: self.turn_id.clone(),
            raw_text: self.raw_text.clone(),
            display,
            is_done: self.is_done,
            updated_at_epoch: self.updated_at_epoch,
            segment_started_at_epoch: self.segment_started_at_epoch,
            segment_generation: self.segment_generation,
            raw_text_revision: self.raw_text_revision,
            closed_segments: self.closed_segments.clone(),
            has_any_text: self.has_any_text,
            is_drafting_prose: self.is_drafting_prose,
            last_seq: self.last_seq,
        }
    }

    fn delta_meta(
        &self,
        include_raw_text: bool,
        include_closed_segments: bool,
        display: Option<RbStreamingMarkdownDisplay>,
    ) -> CsTurnDeltaMeta {
        CsTurnDeltaMeta {
            chat_id: self.chat_id.clone(),
            run_id: self.run_id.clone(),
            turn_id: self.turn_id.clone(),
            raw_text_override: include_raw_text.then(|| self.raw_text.clone()),
            closed_segments_override: include_closed_segments.then(|| self.closed_segments.clone()),
            display,
            is_done: self.is_done,
            updated_at_epoch: self.updated_at_epoch,
            segment_started_at_epoch: self.segment_started_at_epoch,
            segment_generation: self.segment_generation,
            raw_text_revision: self.raw_text_revision,
            has_any_text: self.has_any_text,
            is_drafting_prose: self.is_drafting_prose,
            last_seq: self.last_seq,
        }
    }
}

#[derive(Debug, Clone)]
struct StreamedReplyRecord {
    run_id: String,
    turn_id: String,
    /// `None` while the turn is still live in `turns` (avoiding per-token full-string copies);
    /// materialized once when the turn completes, clears, or evicts.
    trimmed_text: Option<String>,
}

#[derive(Debug, Clone)]
struct StoredRunEvent {
    dedup_key: String,
    epoch: f64,
    is_pr_gate_progress: bool,
}

#[derive(Debug)]
struct StreamStoreInner {
    turns: HashMap<String, TurnState>,
    ephemeral_run_events: HashMap<String, Vec<StoredRunEvent>>,
    next_synthetic_seq: i64,
    completed_turn_ids: HashSet<String>,
    completed_turn_order: Vec<String>,
    last_streamed_replies: HashMap<String, StreamedReplyRecord>,
    stream_order: Vec<String>,
    ephemeral_run_order: Vec<String>,
    last_streamed_reply_order: Vec<String>,
}

impl Default for StreamStoreInner {
    fn default() -> Self {
        Self {
            turns: HashMap::new(),
            ephemeral_run_events: HashMap::new(),
            next_synthetic_seq: 1_000_000,
            completed_turn_ids: HashSet::new(),
            completed_turn_order: Vec::new(),
            last_streamed_replies: HashMap::new(),
            stream_order: Vec::new(),
            ephemeral_run_order: Vec::new(),
            last_streamed_reply_order: Vec::new(),
        }
    }
}

/// Portable stateful core for `ChatStreamStore`, guarded by a Mutex with zero callbacks.
#[derive(Debug, Default, uniffi::Object)]
pub struct CsStreamStore {
    inner: Mutex<StreamStoreInner>,
}

impl CsStreamStore {
    /// Polling for media never copies or rescans the whole reply.
    pub fn preview_revision(&self, chat_id: &str) -> usize {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .turns
            .get(chat_id)
            .map_or(0, |t| t.fence_state.preview_revision(&t.raw_text))
    }
}

#[uniffi::export]
impl CsStreamStore {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Applies a `chat.delta` frame to the per-chat turn state, updating LRU bounds and
    /// `last_streamed_replies`. When `should_flush_now` is true (or `force_flush` is true),
    /// prepares `RbStreamingMarkdownDisplay` directly inside Rust.
    pub fn apply_delta(
        &self,
        delta: CsDeltaInput,
        now_epoch: f64,
        force_flush: bool,
    ) -> CsApplyDeltaResult {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some((should_flush_now, evicted_chat_ids, display)) =
            apply_delta_locked(&mut inner, &delta, now_epoch, force_flush)
        else {
            return CsApplyDeltaResult {
                applied: false,
                should_flush_now: false,
                evicted_chat_ids: Vec::new(),
                turn: None,
            };
        };
        let snapshot = inner
            .turns
            .get(&delta.chat_id)
            .map(|turn| turn.snapshot(display));
        CsApplyDeltaResult {
            applied: snapshot.is_some(),
            should_flush_now,
            evicted_chat_ids,
            turn: snapshot,
        }
    }

    /// Incremental variant of `apply_delta` that avoids cloning and copying the full accumulated
    /// `raw_text` and `closed_segments` across UniFFI on every streamed token.
    pub fn apply_delta_incremental(
        &self,
        delta: CsDeltaInput,
        now_epoch: f64,
        force_flush: bool,
    ) -> CsIncrementalDeltaResult {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let is_new = !inner.turns.contains_key(&delta.chat_id);
        let prev_turn_id = inner
            .turns
            .get(&delta.chat_id)
            .map(|t| t.turn_id.clone())
            .unwrap_or_default();
        let turn_changed = !delta.turn_id.is_empty() && !is_new && delta.turn_id != prev_turn_id;
        let include_raw = is_new || delta.reset || turn_changed;
        let include_closed = is_new || delta.reset || turn_changed;

        let Some((should_flush_now, evicted_chat_ids, display)) =
            apply_delta_locked(&mut inner, &delta, now_epoch, force_flush)
        else {
            return CsIncrementalDeltaResult {
                applied: false,
                should_flush_now: false,
                evicted_chat_ids: Vec::new(),
                turn: None,
            };
        };
        let meta = inner
            .turns
            .get(&delta.chat_id)
            .map(|turn| turn.delta_meta(include_raw, include_closed, display));
        CsIncrementalDeltaResult {
            applied: meta.is_some(),
            should_flush_now,
            evicted_chat_ids,
            turn: meta,
        }
    }

    /// Prepares the current `RbStreamingMarkdownDisplay` for `chat_id` using its incremental
    /// fence scanner (O(1) line scan on flush instead of re-splitting the entire reply).
    pub fn flush_turn(&self, chat_id: String) -> Option<RbStreamingMarkdownDisplay> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .turns
            .get(&chat_id)
            .map(|t| t.fence_state.prepare(&t.raw_text))
    }

    /// Applies an ephemeral pushed `run.event` frame, coalescing PR gate progress ticks,
    /// pruning terminal background runs, and enforcing LRU bounds.
    pub fn apply_run_event(&self, push: CsRunEventPushInput) -> CsApplyRunEventResult {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let payload = parse_payload_object(&push.payload_json);

        if is_terminal_run_lifecycle(&push.event_type, &payload)
            && !inner.turns.values().any(|t| t.run_id == push.run_id)
        {
            inner.ephemeral_run_events.remove(&push.run_id);
            remove_lru(&push.run_id, &mut inner.ephemeral_run_order);
            return CsApplyRunEventResult {
                action: CsRunEventAction::Pruned,
                evicted_run_ids: Vec::new(),
            };
        }

        inner.next_synthetic_seq += 1;
        let synthetic_seq = inner.next_synthetic_seq;
        let is_pr_progress = is_ephemeral_pr_gate_progress(&push.event_type, &payload);
        let stored = StoredRunEvent {
            dedup_key: event_dedup_key(&push.event_type, &payload),
            epoch: parse_rfc3339_epoch(&push.at).unwrap_or(0.0),
            is_pr_gate_progress: is_pr_progress,
        };

        let list = inner
            .ephemeral_run_events
            .entry(push.run_id.clone())
            .or_default();
        let mut coalesced = false;
        if is_pr_progress {
            let before = list.len();
            list.retain(|e| !e.is_pr_gate_progress);
            coalesced = list.len() != before;
        }
        list.push(stored);
        let mut trimmed_prefix_count = 0u32;
        if list.len() > MAX_EPHEMERAL_EVENTS_PER_RUN {
            let drop_n = list.len() - MAX_EPHEMERAL_EVENTS_PER_RUN;
            list.drain(0..drop_n);
            trimmed_prefix_count = drop_n as u32;
        }

        touch_lru(&push.run_id, &mut inner.ephemeral_run_order);
        let mut evicted_run_ids = Vec::new();
        while inner.ephemeral_run_order.len() > MAX_TRACKED_EPHEMERAL_RUNS {
            let evicted = inner.ephemeral_run_order.remove(0);
            inner.ephemeral_run_events.remove(&evicted);
            evicted_run_ids.push(evicted);
        }

        CsApplyRunEventResult {
            action: CsRunEventAction::Appended {
                synthetic_seq,
                coalesced_pr_gate_progress: coalesced,
                trimmed_prefix_count,
            },
            evicted_run_ids,
        }
    }

    /// Returns the indices of pushed ephemeral events for `run_id` that should be appended after
    /// `persisted`, deduplicating by structural event signature multiset and RFC 3339 timestamps.
    pub fn merged_event_indices(
        &self,
        persisted: Vec<CsRunEventInput>,
        run_id: String,
    ) -> Vec<u32> {
        let pushed = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner.ephemeral_run_events.get(&run_id) {
                Some(list) if !list.is_empty() => list.clone(),
                _ => return Vec::new(),
            }
        };

        if persisted.is_empty() {
            return (0..pushed.len() as u32).collect();
        }

        let mut persisted_counts: HashMap<String, usize> = HashMap::with_capacity(persisted.len());
        let mut last_persisted_epoch: f64 = 0.0;
        let mut last_persisted_pr_gate_epoch: f64 = 0.0;

        for ev in &persisted {
            let payload = parse_payload_object(&ev.payload_json);
            let key = event_dedup_key(&ev.event_type, &payload);
            *persisted_counts.entry(key).or_insert(0) += 1;
            let ep = parse_rfc3339_epoch(&ev.at).unwrap_or(0.0);
            if ep > last_persisted_epoch {
                last_persisted_epoch = ep;
            }
            if is_pr_gate_lifecycle(&ev.event_type, &payload) && ep > last_persisted_pr_gate_epoch {
                last_persisted_pr_gate_epoch = ep;
            }
        }

        let mut newer_indices = Vec::new();
        for (idx, ev) in pushed.iter().enumerate() {
            if let Some(remaining) = persisted_counts.get_mut(&ev.dedup_key)
                && *remaining > 0
            {
                *remaining -= 1;
                continue;
            }
            if ev.is_pr_gate_progress {
                if last_persisted_pr_gate_epoch > 0.0
                    && ev.epoch > 0.0
                    && ev.epoch <= last_persisted_pr_gate_epoch
                {
                    continue;
                }
                newer_indices.push(idx as u32);
                continue;
            }
            if last_persisted_epoch > 0.0
                && ev.epoch > 0.0
                && ev.epoch < last_persisted_epoch - 0.25
            {
                continue;
            }
            newer_indices.push(idx as u32);
        }

        newer_indices
    }

    /// True when `message` was already streamed live via `chat.delta` for `chat_id`.
    pub fn was_streamed(
        &self,
        chat_id: String,
        role: String,
        run_id: Option<String>,
        body_md: String,
    ) -> bool {
        if role != "assistant" {
            return false;
        }
        let persisted = trim_ws_nl(&body_md);
        if persisted.is_empty() {
            return false;
        }
        let msg_run_id = run_id.as_deref().unwrap_or("");
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(active) = inner.turns.get(&chat_id) {
            let run_matches =
                active.run_id.is_empty() || msg_run_id.is_empty() || active.run_id == msg_run_id;
            if run_matches && matches_streamed_text(&active.raw_text, persisted) {
                return true;
            }
        }
        if let Some(record) = inner.last_streamed_replies.get(&chat_id)
            && let Some(trimmed) = record.trimmed_text.as_deref()
        {
            let run_matches =
                record.run_id.is_empty() || msg_run_id.is_empty() || record.run_id == msg_run_id;
            if run_matches && matches_streamed_text(trimmed, persisted) {
                return true;
            }
        }
        false
    }

    /// True when the active stream for `chat_id` is already represented in `messages` (or belongs
    /// to a different run).
    pub fn is_superseded(
        &self,
        chat_id: String,
        run_id: Option<String>,
        messages: Vec<CsMessageRef>,
    ) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(turn) = inner.turns.get(&chat_id) else {
            return true;
        };
        is_superseded_by_messages(turn, run_id.as_deref(), &messages)
    }

    /// Reconciles live stream buffers and ephemeral run events against authoritative chat state.
    pub fn reconcile(
        &self,
        chat_id: String,
        run_id: Option<String>,
        is_running: bool,
        messages: Vec<CsMessageRef>,
        is_authoritative: bool,
        messages_authoritative: bool,
    ) -> CsReconcileResult {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut cleared_stream = false;
        let mut cleared_ephemeral_run_id = None;

        if !is_running {
            let should_clear = if let Some(existing) = inner.turns.get(&chat_id) {
                is_superseded_by_messages(existing, run_id.as_deref(), &messages)
                    || (messages_authoritative && (is_authoritative || existing.is_done))
            } else {
                false
            };
            if should_clear {
                cleared_stream = clear_turn_locked(&mut inner, &chat_id, true);
            }
            if is_authoritative
                && messages_authoritative
                && let Some(rid) = run_id
            {
                inner.ephemeral_run_events.remove(&rid);
                remove_lru(&rid, &mut inner.ephemeral_run_order);
                cleared_ephemeral_run_id = Some(rid);
            }
            return CsReconcileResult {
                cleared_stream,
                cleared_ephemeral_run_id,
            };
        }

        let should_clear = if let Some(turn) = inner.turns.get(&chat_id) {
            is_superseded_by_messages(turn, run_id.as_deref(), &messages)
        } else {
            false
        };
        if should_clear {
            cleared_stream = clear_turn_locked(&mut inner, &chat_id, true);
        }

        CsReconcileResult {
            cleared_stream,
            cleared_ephemeral_run_id,
        }
    }

    /// Clears any lingering previous-turn buffer and streamed-reply record when starting a new turn.
    pub fn begin_new_turn(&self, chat_id: String) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cleared = clear_turn_locked(&mut inner, &chat_id, true);
        inner.last_streamed_replies.remove(&chat_id);
        remove_lru(&chat_id, &mut inner.last_streamed_reply_order);
        cleared
    }

    /// Clears a single chat's active stream without marking its turn completed.
    pub fn clear(&self, chat_id: String) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        clear_turn_locked(&mut inner, &chat_id, false)
    }

    /// Clears all streams, ephemeral events, completed turn IDs, and streamed reply records.
    pub fn clear_all(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.turns.clear();
        inner.ephemeral_run_events.clear();
        inner.completed_turn_ids.clear();
        inner.completed_turn_order.clear();
        inner.last_streamed_replies.clear();
        inner.stream_order.clear();
        inner.ephemeral_run_order.clear();
        inner.last_streamed_reply_order.clear();
    }

    /// Number of tracked `last_streamed_replies` records (used in LRU tests).
    pub fn last_streamed_reply_count(&self) -> u64 {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.last_streamed_replies.len() as u64
    }
}

/// Whether the transcript should keep rendering the live turn row across an idle transition
/// while waiting for `listChatMessages` to deliver the persisted reply row.
#[uniffi::export]
pub fn cs_should_keep_live_turn_mounted(
    is_running: bool,
    was_showing_live_turn: bool,
    has_active_stream: bool,
    stream_superseded: bool,
    messages_authoritative: bool,
) -> bool {
    if is_running {
        return true;
    }
    if has_active_stream {
        return !stream_superseded && !messages_authoritative;
    }
    was_showing_live_turn && !messages_authoritative
}

// MARK: - Internal Helpers

fn apply_delta_locked(
    inner: &mut StreamStoreInner,
    delta: &CsDeltaInput,
    now_epoch: f64,
    force_flush: bool,
) -> Option<(bool, Vec<String>, Option<RbStreamingMarkdownDisplay>)> {
    if !delta.turn_id.is_empty() && inner.completed_turn_ids.contains(&delta.turn_id) {
        return None;
    }

    let chat_id = delta.chat_id.clone();
    if !inner.turns.contains_key(&chat_id) {
        inner.turns.insert(
            chat_id.clone(),
            TurnState::new(
                chat_id.clone(),
                delta.run_id.clone(),
                delta.turn_id.clone(),
                now_epoch,
            ),
        );
    }

    touch_lru(&chat_id, &mut inner.stream_order);
    let mut evicted_chat_ids = Vec::new();
    while inner.stream_order.len() > MAX_TRACKED_STREAMS {
        let evicted = inner.stream_order.remove(0);
        if let Some(evicted_turn) = inner.turns.remove(&evicted) {
            materialize_streamed_reply_locked(inner, &evicted, &evicted_turn);
            evicted_chat_ids.push(evicted);
        }
    }

    let (should_flush_now, display, has_non_ws_raw, turn_run_id, turn_turn_id) = {
        let turn = inner.turns.get_mut(&chat_id)?;
        let turn_changed = !delta.turn_id.is_empty() && delta.turn_id != turn.turn_id;
        if !turn_changed && delta.seq > 0 && delta.seq <= turn.last_seq {
            return None;
        }

        if delta.reset || turn_changed {
            if turn_changed {
                turn.closed_segments.clear();
                turn.has_any_text = false;
            } else {
                let closing = trim_ws_nl(&turn.raw_text);
                if !closing.is_empty() {
                    turn.closed_segments.push(closing.to_string());
                }
            }
            turn.raw_text.clear();
            turn.raw_char_count = 0;
            turn.has_non_ws_raw = false;
            turn.fence_state.reset();
            turn.is_drafting_prose = false;
            turn.is_done = false;
            turn.run_id = delta.run_id.clone();
            turn.turn_id = delta.turn_id.clone();
            turn.segment_started_at_epoch = None;
            turn.segment_generation = turn.segment_generation.wrapping_add(1);
            if turn_changed {
                turn.last_seq = 0;
            }
        }

        if delta.seq > 0 {
            turn.last_seq = delta.seq;
        }

        let was_empty = turn.raw_text.is_empty();
        if !delta.delta.is_empty() {
            if turn.segment_started_at_epoch.is_none() {
                turn.segment_started_at_epoch = Some(now_epoch);
            }
            let prev_ended_with_nl = turn.raw_text.ends_with('\n');
            turn.raw_text.push_str(&delta.delta);
            turn.raw_char_count += delta.delta.chars().count();
            turn.fence_state.advance(&turn.raw_text);
            if !turn.has_non_ws_raw && !trim_ws_nl(&delta.delta).is_empty() {
                turn.has_non_ws_raw = true;
                turn.has_any_text = true;
            }
            if !turn.is_drafting_prose
                && (turn.raw_char_count >= DRAFTING_RIBBON_THRESHOLD
                    || delta.delta.contains("\n\n")
                    || (prev_ended_with_nl && delta.delta.starts_with('\n')))
            {
                turn.is_drafting_prose = true;
            }
        }
        if delta.done {
            turn.is_done = true;
        }
        turn.raw_text_revision = turn.raw_text_revision.wrapping_add(1);
        turn.updated_at_epoch = now_epoch;

        let should_flush_now = delta.reset || was_empty || delta.done || force_flush;
        let display = if should_flush_now {
            Some(turn.fence_state.prepare(&turn.raw_text))
        } else {
            None
        };
        (
            should_flush_now,
            display,
            turn.has_non_ws_raw,
            turn.run_id.clone(),
            turn.turn_id.clone(),
        )
    };

    if has_non_ws_raw {
        // Keep a lightweight active placeholder in `last_streamed_replies` without copying
        // `raw_text` on every token; `was_streamed` checks the live turn directly, and
        // `materialize_streamed_reply_locked` snapshots the trimmed text once on clear/evict.
        inner.last_streamed_replies.insert(
            chat_id.clone(),
            StreamedReplyRecord {
                run_id: turn_run_id,
                turn_id: turn_turn_id,
                trimmed_text: None,
            },
        );
        touch_lru(&chat_id, &mut inner.last_streamed_reply_order);
        while inner.last_streamed_reply_order.len() > MAX_TRACKED_STREAMED_REPLIES {
            let evicted = inner.last_streamed_reply_order.remove(0);
            inner.last_streamed_replies.remove(&evicted);
        }
    } else if delta.reset
        && delta.delta.is_empty()
        && let Some(prev) = inner.last_streamed_replies.get(&chat_id)
        && (prev.turn_id == delta.turn_id || delta.turn_id.is_empty())
    {
        inner.last_streamed_replies.remove(&chat_id);
        remove_lru(&chat_id, &mut inner.last_streamed_reply_order);
    }

    Some((should_flush_now, evicted_chat_ids, display))
}

fn materialize_streamed_reply_locked(
    inner: &mut StreamStoreInner,
    chat_id: &str,
    turn: &TurnState,
) {
    if !turn.has_non_ws_raw {
        return;
    }
    if let Some(rec) = inner.last_streamed_replies.get_mut(chat_id)
        && rec.trimmed_text.is_none()
    {
        let trimmed = trim_ws_nl(&turn.raw_text);
        if !trimmed.is_empty() {
            rec.run_id.clone_from(&turn.run_id);
            rec.turn_id.clone_from(&turn.turn_id);
            rec.trimmed_text = Some(trimmed.to_string());
        }
    }
}

fn clear_turn_locked(inner: &mut StreamStoreInner, chat_id: &str, mark_completed: bool) -> bool {
    remove_lru(chat_id, &mut inner.stream_order);
    if let Some(existing) = inner.turns.remove(chat_id) {
        materialize_streamed_reply_locked(inner, chat_id, &existing);
        if mark_completed {
            mark_turn_completed_locked(inner, &existing.turn_id);
        }
        true
    } else {
        false
    }
}

fn mark_turn_completed_locked(inner: &mut StreamStoreInner, turn_id: &str) {
    if turn_id.is_empty() || !inner.completed_turn_ids.insert(turn_id.to_string()) {
        return;
    }
    inner.completed_turn_order.push(turn_id.to_string());
    if inner.completed_turn_order.len() > MAX_COMPLETED_TURN_IDS {
        let evicted = inner.completed_turn_order.remove(0);
        inner.completed_turn_ids.remove(&evicted);
    }
}

fn touch_lru(key: &str, order: &mut Vec<String>) {
    if let Some(idx) = order.iter().position(|k| k == key) {
        if idx + 1 == order.len() {
            return;
        }
        order.remove(idx);
    }
    order.push(key.to_string());
}

fn remove_lru(key: &str, order: &mut Vec<String>) {
    if let Some(idx) = order.iter().position(|k| k == key) {
        order.remove(idx);
    }
}

fn is_superseded_by_messages(
    turn: &TurnState,
    run_id: Option<&str>,
    messages: &[CsMessageRef],
) -> bool {
    if let Some(rid) = run_id
        && !rid.is_empty()
        && !turn.run_id.is_empty()
        && turn.run_id != rid
    {
        return true;
    }
    let Some(last) = messages.last() else {
        return false;
    };
    let trimmed_stream = trim_ws_nl(&turn.raw_text);
    if last.role == "user" {
        if !turn.is_done {
            return false;
        }
        if let Some(prev_assistant) = messages.iter().rev().find(|m| m.role == "assistant") {
            let prev_rid = prev_assistant.run_id.as_deref().unwrap_or("");
            let matches_run =
                turn.run_id.is_empty() || prev_rid.is_empty() || prev_rid == turn.run_id;
            if matches_run && matches_streamed_text(&turn.raw_text, &prev_assistant.body_md) {
                return true;
            }
        }
        return false;
    }
    if last.role == "assistant" {
        let last_rid = last.run_id.as_deref().unwrap_or("");
        let matches_run = turn.run_id.is_empty() || last_rid.is_empty() || last_rid == turn.run_id;
        if matches_run {
            if turn.is_done && trimmed_stream.is_empty() {
                return true;
            }
            if matches_streamed_text(&turn.raw_text, &last.body_md) {
                return true;
            }
        }
    }
    false
}

fn matches_streamed_text(raw_text: &str, persisted: &str) -> bool {
    let persisted_trimmed = trim_ws_nl(persisted);
    let raw_trimmed = trim_ws_nl(raw_text);
    if matches_persisted_reply(raw_trimmed, persisted_trimmed) {
        return true;
    }
    // Server strips trailing silent fences (such as ```followups) before persisting. Compare
    // against the prepared display markdown so short replies with followups still match.
    let display = rb_streaming_prepare_for_display(raw_text.to_string());
    let visible = trim_ws_nl(&display.markdown);
    visible != raw_trimmed && matches_persisted_reply(visible, persisted_trimmed)
}

fn matches_persisted_reply(streamed: &str, persisted: &str) -> bool {
    if streamed.is_empty() || persisted.is_empty() {
        return false;
    }
    if streamed == persisted {
        return true;
    }
    let s_chars = streamed.chars().count();
    let p_chars = persisted.chars().count();
    let min_len = s_chars.min(p_chars);
    if persisted.starts_with(streamed) && (s_chars >= 32 || s_chars * 2 >= p_chars) {
        return true;
    }
    if streamed.starts_with(persisted) && (p_chars >= 32 || p_chars * 2 >= s_chars) {
        return true;
    }
    if min_len >= 64 && streamed.chars().take(64).eq(persisted.chars().take(64)) {
        return true;
    }
    false
}

fn parse_payload_object(json: &str) -> serde_json::Map<String, Value> {
    if json.is_empty() || json == "{}" {
        return serde_json::Map::new();
    }
    match serde_json::from_str::<Value>(json) {
        Ok(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    }
}

fn payload_str<'a>(payload: &'a serde_json::Map<String, Value>, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or("")
}

fn is_pr_gate_lifecycle(event_type: &str, payload: &serde_json::Map<String, Value>) -> bool {
    event_type == "lifecycle" && payload_str(payload, "state") == "pr_gates"
}

fn is_ephemeral_pr_gate_progress(
    event_type: &str,
    payload: &serde_json::Map<String, Value>,
) -> bool {
    is_pr_gate_lifecycle(event_type, payload) && payload_str(payload, "phase") == "progress"
}

fn is_terminal_run_lifecycle(event_type: &str, payload: &serde_json::Map<String, Value>) -> bool {
    if event_type != "lifecycle" {
        return false;
    }
    if !payload_str(payload, "subagent_id").is_empty() {
        return false;
    }
    matches!(
        payload_str(payload, "state"),
        "completed" | "failed" | "cancelled"
    )
}

fn event_dedup_key(event_type: &str, payload: &serde_json::Map<String, Value>) -> String {
    let sub_id = payload_str(payload, "subagent_id");
    match event_type {
        "tool_call" | "tool_result" => {
            let id = payload_str(payload, "id");
            let tool = payload_str(payload, "tool");
            format!("{event_type}|{sub_id}|{id}|{tool}")
        }
        "message" => {
            let role = payload_str(payload, "role");
            let kind = payload_str(payload, "kind");
            let text: String = trim_ws_nl(payload_str(payload, "text"))
                .chars()
                .take(200)
                .collect();
            format!("message|{sub_id}|{role}|{kind}|{text}")
        }
        "lifecycle" => {
            let state = payload_str(payload, "state");
            let phase = payload_str(payload, "phase");
            let status = payload_str(payload, "status");
            let detail: String = payload_str(payload, "detail").chars().take(120).collect();
            format!("lifecycle|{sub_id}|{state}|{phase}|{status}|{detail}")
        }
        _ => {
            let canonical = canonical_payload_key(payload);
            format!("{event_type}|{sub_id}|{canonical}")
        }
    }
}

fn canonical_payload_key(payload: &serde_json::Map<String, Value>) -> String {
    if payload.is_empty() {
        return String::new();
    }
    let mut keys: Vec<&String> = payload.keys().collect();
    keys.sort();
    let mut out = String::new();
    for k in keys {
        if !out.is_empty() {
            out.push(';');
        }
        out.push_str(k);
        out.push('=');
        if let Some(v) = payload.get(k) {
            out.push_str(&canonical_json_value(v, 0));
        }
        if out.chars().count() >= 256 {
            return out.chars().take(256).collect();
        }
    }
    out
}

fn canonical_json_value(value: &Value, depth: usize) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::String(s) => trim_ws_nl(s).chars().take(80).collect(),
        Value::Array(arr) => {
            if depth >= 2 {
                return format!("[{}]", arr.len());
            }
            let inner = arr
                .iter()
                .take(6)
                .map(|v| canonical_json_value(v, depth + 1))
                .collect::<Vec<_>>()
                .join(",");
            format!("[{}:{inner}]", arr.len())
        }
        Value::Object(obj) => {
            if depth >= 2 {
                return format!("{{{}}}", obj.len());
            }
            let mut keys: Vec<&String> = obj.keys().collect();
            keys.sort();
            let inner = keys
                .into_iter()
                .take(6)
                .map(|k| {
                    let v = obj
                        .get(k)
                        .map(|v| canonical_json_value(v, depth + 1))
                        .unwrap_or_else(|| "null".to_string());
                    format!("{k}:{v}")
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{inner}}}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(
        chat_id: &str,
        run_id: &str,
        turn_id: &str,
        seq: i64,
        text: &str,
        reset: bool,
        done: bool,
    ) -> CsDeltaInput {
        CsDeltaInput {
            chat_id: chat_id.to_string(),
            run_id: run_id.to_string(),
            turn_id: turn_id.to_string(),
            seq,
            delta: text.to_string(),
            reset,
            done,
        }
    }

    fn msg(role: &str, run_id: Option<&str>, body_md: &str) -> CsMessageRef {
        CsMessageRef {
            role: role.to_string(),
            run_id: run_id.map(str::to_string),
            body_md: body_md.to_string(),
        }
    }

    #[test]
    fn delta_accumulation_reset_and_out_of_order_guard() {
        let store = CsStreamStore::new();
        let r1 = store.apply_delta(
            delta("c1", "r1", "t1", 1, "Let me check.", true, false),
            1000.0,
            false,
        );
        assert!(r1.applied);
        assert!(r1.should_flush_now);
        let t1 = r1.turn.unwrap();
        assert_eq!(t1.display.as_ref().unwrap().markdown, "Let me check.");
        assert_eq!(t1.segment_generation, 1);
        assert_eq!(t1.segment_started_at_epoch, Some(1000.0));

        // Empty reset on tool start clears display and saves closed segment
        let r2 = store.apply_delta(delta("c1", "r1", "t1", 2, "", true, false), 1002.0, false);
        assert!(r2.applied);
        let t2 = r2.turn.unwrap();
        assert_eq!(t2.display.as_ref().unwrap().markdown, "");
        assert_eq!(t2.closed_segments, vec!["Let me check."]);
        assert_eq!(t2.segment_generation, 2);
        assert_eq!(t2.segment_started_at_epoch, None);

        // Out-of-order seq=1 is ignored
        let stale = store.apply_delta(
            delta("c1", "r1", "t1", 1, "Stale", false, false),
            1003.0,
            false,
        );
        assert!(!stale.applied);

        // Final reply streams and marks done
        let r3 = store.apply_delta(
            delta("c1", "r1", "t1", 3, "Found it.", true, true),
            1004.0,
            false,
        );
        let t3 = r3.turn.unwrap();
        assert_eq!(t3.display.as_ref().unwrap().markdown, "Found it.");
        assert!(t3.is_done);
        assert!(t3.has_any_text);
    }

    #[test]
    fn merged_event_indices_dedupes_nanoseconds_and_coalesces_pr_gate_progress() {
        let store = CsStreamStore::new();
        let push = |event_type: &str, at: &str, payload: &str| CsRunEventPushInput {
            run_id: "r1".to_string(),
            chat_id: Some("c1".to_string()),
            event_type: event_type.to_string(),
            at: at.to_string(),
            payload_json: payload.to_string(),
        };

        store.apply_run_event(push(
            "message",
            "2026-11-29T03:56:55.100500999Z",
            r#"{"role":"assistant","text":"Opening"}"#,
        ));
        store.apply_run_event(push(
            "tool_call",
            "2026-11-29T03:56:55.101500999Z",
            r#"{"id":"call-1","tool":"Read"}"#,
        ));
        store.apply_run_event(push(
            "tool_call",
            "2026-11-29T03:56:56.000000Z",
            r#"{"id":"call-2","tool":"Grep"}"#,
        ));

        let persisted = vec![
            CsRunEventInput {
                seq: 1,
                event_type: "message".to_string(),
                at: "2026-11-29T03:56:55.100000Z".to_string(),
                payload_json: r#"{"role":"assistant","text":"Opening"}"#.to_string(),
            },
            CsRunEventInput {
                seq: 2,
                event_type: "tool_call".to_string(),
                at: "2026-11-29T03:56:55.101000Z".to_string(),
                payload_json: r#"{"id":"call-1","tool":"Read"}"#.to_string(),
            },
        ];

        let indices = store.merged_event_indices(persisted, "r1".to_string());
        assert_eq!(indices, vec![2]);

        // Coalescing PR gate progress ticks
        let store2 = CsStreamStore::new();
        for i in 1..=5 {
            let res = store2.apply_run_event(push(
                "lifecycle",
                &format!("2026-12-05T03:00:0{i}.000000Z"),
                r#"{"state":"pr_gates","phase":"progress","status":"running"}"#,
            ));
            match res.action {
                CsRunEventAction::Appended {
                    coalesced_pr_gate_progress,
                    ..
                } => assert_eq!(coalesced_pr_gate_progress, i > 1),
                CsRunEventAction::Pruned => panic!("unexpected prune"),
            }
        }
        // Newer persisted finished PR gate suppresses older ephemeral progress
        let persisted_done = vec![CsRunEventInput {
            seq: 1,
            event_type: "lifecycle".to_string(),
            at: "2026-12-05T03:00:30.000000Z".to_string(),
            payload_json: r#"{"state":"pr_gates","phase":"finished","status":"passed"}"#
                .to_string(),
        }];
        assert!(
            store2
                .merged_event_indices(persisted_done, "r1".to_string())
                .is_empty()
        );
    }

    #[test]
    fn turn_end_race_and_was_streamed_with_followups() {
        let store = CsStreamStore::new();
        store.apply_delta(delta("c1", "r1", "t1", 1, "Done!", true, false), 1.0, true);
        store.apply_delta(
            delta(
                "c1",
                "r1",
                "t1",
                2,
                "\n```followups\n- Next | detail | send\n```",
                false,
                true,
            ),
            2.0,
            true,
        );

        let u1 = msg("user", Some("r1"), "Fix it");
        let a1 = msg("assistant", Some("r1"), "Done!");

        // Still waiting for persisted reply after triggering user message
        assert!(!store.is_superseded("c1".to_string(), Some("r1".to_string()), vec![u1.clone()]));
        let rec1 = store.reconcile(
            "c1".to_string(),
            Some("r1".to_string()),
            false,
            vec![u1.clone()],
            true,
            false,
        );
        assert!(!rec1.cleared_stream);

        // Persisted reply lands (with followups stripped by server)
        assert!(store.is_superseded(
            "c1".to_string(),
            Some("r1".to_string()),
            vec![u1.clone(), a1.clone()]
        ));
        let rec2 = store.reconcile(
            "c1".to_string(),
            Some("r1".to_string()),
            false,
            vec![u1, a1.clone()],
            true,
            true,
        );
        assert!(rec2.cleared_stream);
        assert_eq!(rec2.cleared_ephemeral_run_id.as_deref(), Some("r1"));
        assert!(store.was_streamed(
            "c1".to_string(),
            "assistant".to_string(),
            Some("r1".to_string()),
            "Done!".to_string()
        ));

        // Late delta for completed turn t1 is blocked
        let late = store.apply_delta(delta("c1", "r1", "t1", 3, "late", false, true), 3.0, true);
        assert!(!late.applied);

        // New turn clears was_streamed fingerprint
        store.begin_new_turn("c1".to_string());
        assert!(!store.was_streamed(
            "c1".to_string(),
            "assistant".to_string(),
            Some("r1".to_string()),
            "Done!".to_string()
        ));
    }

    #[test]
    fn should_keep_live_turn_mounted_rules() {
        assert!(cs_should_keep_live_turn_mounted(
            true, false, false, true, true
        ));
        assert!(cs_should_keep_live_turn_mounted(
            false, true, true, false, false
        ));
        assert!(!cs_should_keep_live_turn_mounted(
            false, true, true, true, false
        ));
        assert!(!cs_should_keep_live_turn_mounted(
            false, true, false, true, true
        ));
        assert!(cs_should_keep_live_turn_mounted(
            false, true, false, true, false
        ));
    }

    #[test]
    fn incremental_delta_omits_full_raw_text_on_append_and_preserves_was_streamed() {
        let store = CsStreamStore::new();
        let r1 = store.apply_delta_incremental(
            delta("c1", "r1", "t1", 1, "Hello ", false, false),
            1.0,
            false,
        );
        assert!(r1.applied);
        let t1 = r1.turn.unwrap();
        assert_eq!(t1.raw_text_override.as_deref(), Some("Hello "));
        assert_eq!(t1.closed_segments_override, Some(Vec::new()));

        // Normal append does NOT echo raw_text or closed_segments back across FFI.
        let r2 = store.apply_delta_incremental(
            delta("c1", "r1", "t1", 2, "world!\n\nMore prose", false, false),
            1.1,
            false,
        );
        assert!(r2.applied);
        let t2 = r2.turn.unwrap();
        assert_eq!(t2.raw_text_override, None);
        assert_eq!(t2.closed_segments_override, None);
        assert!(t2.is_drafting_prose);

        // Incremental flush_turn matches full rb_streaming_prepare_for_display.
        let flushed = store.flush_turn("c1".to_string()).unwrap();
        assert_eq!(
            flushed,
            rb_streaming_prepare_for_display("Hello world!\n\nMore prose".to_string())
        );

        // Reset echoes new raw_text and closed_segments.
        let r3 = store.apply_delta_incremental(
            delta("c1", "r1", "t1", 3, "Final answer", true, true),
            2.0,
            false,
        );
        let t3 = r3.turn.unwrap();
        assert_eq!(t3.raw_text_override.as_deref(), Some("Final answer"));
        assert_eq!(
            t3.closed_segments_override,
            Some(vec!["Hello world!\n\nMore prose".to_string()])
        );

        // Clearing the turn materializes last_streamed_replies so was_streamed still hits.
        assert!(store.clear("c1".to_string()));
        assert!(store.was_streamed(
            "c1".to_string(),
            "assistant".to_string(),
            Some("r1".to_string()),
            "Final answer".to_string()
        ));
    }
}
