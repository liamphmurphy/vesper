//! Reactive per-chat streaming & turn-activity controller shared by `vesper-tui`
//! and future Rust desktop shells.
//!
//! Feeds incoming SSE `chat.delta` and `run.event` frames through `vesper-client`'s
//! [`CsStreamStore`] and [`ta_fold_turn_activity`] and publishes immutable
//! [`LiveChatSnapshot`] updates over a `tokio::sync::watch` channel.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::watch;
use vesper_client::rich_blocks::streaming::RbStreamingMarkdownDisplay;
use vesper_client::store::chat_stream::stream_store::{
    CsDeltaInput, CsMessageRef, CsRunEventAction, CsRunEventPushInput, CsStreamStore,
};
use vesper_client::store::sse_monitors::sse::SeServerEvent;
use vesper_client::store::turn_activity::{TaRunEvent, TaTurnActivity, ta_fold_turn_activity};
use vesper_transport::SseEvent;

use crate::api::ChatMessageItem;

/// Live connection state of the shared `/events` SSE transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RuntimeConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
}

/// Immutable UI snapshot published on every stream delta, activity event,
/// chat mount, or connection transition.
#[derive(Debug, Clone)]
pub struct LiveChatSnapshot {
    pub connection: RuntimeConnectionState,
    pub chat_id: Option<String>,
    pub active_run_id: Option<String>,
    pub messages: Vec<ChatMessageItem>,
    pub live_text: Option<String>,
    pub live_display: Option<RbStreamingMarkdownDisplay>,
    pub is_drafting_prose: bool,
    pub run_events: Vec<TaRunEvent>,
    pub turn_activity: TaTurnActivity,
}

impl Default for LiveChatSnapshot {
    fn default() -> Self {
        Self {
            connection: RuntimeConnectionState::Disconnected,
            chat_id: None,
            active_run_id: None,
            messages: Vec::new(),
            live_text: None,
            live_display: None,
            is_drafting_prose: false,
            run_events: Vec::new(),
            turn_activity: ta_fold_turn_activity(Vec::new(), None, None, 0.0),
        }
    }
}

/// Thread-safe reactive controller managing the active chat's live stream,
/// folded turn activity, and SSE connection status.
#[derive(Clone)]
pub struct LiveChatController {
    stream_store: Arc<CsStreamStore>,
    state: Arc<Mutex<LiveChatSnapshot>>,
    tx: watch::Sender<LiveChatSnapshot>,
}

impl Default for LiveChatController {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveChatController {
    pub fn new() -> Self {
        let initial = LiveChatSnapshot::default();
        let (tx, _) = watch::channel(initial.clone());
        Self {
            stream_store: CsStreamStore::new(),
            state: Arc::new(Mutex::new(initial)),
            tx,
        }
    }

    pub fn stream_store(&self) -> &Arc<CsStreamStore> {
        &self.stream_store
    }

    /// Subscribes to live [`LiveChatSnapshot`] updates.
    pub fn subscribe(&self) -> watch::Receiver<LiveChatSnapshot> {
        self.tx.subscribe()
    }

    /// Returns a cloned copy of the latest [`LiveChatSnapshot`].
    pub fn snapshot(&self) -> LiveChatSnapshot {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Updates connection status and publishes the new snapshot.
    pub fn set_connection(&self, connection: RuntimeConnectionState) {
        let next = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.connection == connection {
                return;
            }
            guard.connection = connection;
            guard.clone()
        };
        let _ = self.tx.send(next);
    }

    /// Mounts a chat's authoritative messages and run events, reconciling any
    /// in-memory streaming buffer in [`CsStreamStore`].
    pub fn mount_chat(
        &self,
        chat_id: String,
        active_run_id: Option<String>,
        messages: Vec<ChatMessageItem>,
        run_events: Vec<TaRunEvent>,
    ) {
        let is_running = active_run_id.is_some();
        let refs: Vec<CsMessageRef> = messages
            .iter()
            .map(|m| CsMessageRef {
                role: m.role.clone(),
                run_id: m.run_id.clone(),
                body_md: m.body_md.clone(),
            })
            .collect();

        let rec = self.stream_store.reconcile(
            chat_id.clone(),
            active_run_id.clone(),
            is_running,
            refs,
            true,
            true,
        );

        let now = unix_now_epoch();
        let turn_activity = ta_fold_turn_activity(run_events.clone(), None, None, now);

        let next = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let switched_chat = guard.chat_id.as_deref() != Some(chat_id.as_str());
            guard.chat_id = Some(chat_id);
            guard.active_run_id = active_run_id;
            guard.messages = messages;
            guard.run_events = run_events;
            guard.turn_activity = turn_activity;
            if switched_chat || rec.cleared_stream {
                guard.live_text = None;
                guard.live_display = None;
                guard.is_drafting_prose = false;
            }
            guard.clone()
        };
        let _ = self.tx.send(next);
    }

    /// Processes a transport-level [`SseEvent`] (connection transitions + server frames).
    pub fn apply_sse_event(&self, event: &SseEvent) {
        match event {
            SseEvent::Connected { .. } => {
                self.set_connection(RuntimeConnectionState::Connected);
            }
            SseEvent::Disconnected { .. } => {
                self.set_connection(RuntimeConnectionState::Reconnecting);
            }
            SseEvent::Server(ev) => {
                self.apply_server_event(ev);
            }
        }
    }

    /// Processes one decoded [`SeServerEvent`], updating live text streaming
    /// (`chat.delta`) and folded turn activity (`run.event`) when it matches the
    /// mounted chat/run.
    pub fn apply_server_event(&self, ev: &SeServerEvent) {
        let now = unix_now_epoch();

        if let Some(delta) = &ev.chat_delta {
            let applied = self.stream_store.apply_delta(
                CsDeltaInput {
                    chat_id: delta.chat_id.clone(),
                    run_id: delta.run_id.clone(),
                    turn_id: delta.turn_id.clone(),
                    seq: delta.seq,
                    delta: delta.delta.clone(),
                    reset: delta.reset,
                    done: delta.done,
                },
                now,
                true,
            );
            if applied.applied
                && let Some(turn) = applied.turn
            {
                let next = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.chat_id.as_deref() != Some(delta.chat_id.as_str()) {
                        return;
                    }
                    if !delta.run_id.is_empty() {
                        guard.active_run_id = Some(delta.run_id.clone());
                    }
                    guard.live_text = if turn.raw_text.is_empty() {
                        None
                    } else {
                        Some(turn.raw_text)
                    };
                    guard.live_display = turn.display;
                    guard.is_drafting_prose = turn.is_drafting_prose;
                    guard.clone()
                };
                let _ = self.tx.send(next);
            }
            return;
        }

        if let Some(re) = &ev.run_event {
            let push_res = self.stream_store.apply_run_event(CsRunEventPushInput {
                run_id: re.run_id.clone(),
                chat_id: re.chat_id.clone(),
                event_type: re.event_type.clone(),
                at: re.at.clone(),
                payload_json: re.payload_json.clone(),
            });

            if let CsRunEventAction::Appended { synthetic_seq, .. } = push_res.action {
                let next = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let chat_matches = match (&guard.chat_id, &re.chat_id) {
                        (Some(mounted), Some(incoming)) => mounted == incoming,
                        _ => false,
                    };
                    let run_matches = guard.active_run_id.as_deref() == Some(re.run_id.as_str());
                    if !chat_matches && !run_matches {
                        return;
                    }
                    if guard.active_run_id.is_none() && !re.run_id.is_empty() {
                        guard.active_run_id = Some(re.run_id.clone());
                    }
                    guard.run_events.push(TaRunEvent {
                        seq: synthetic_seq,
                        event_type: re.event_type.clone(),
                        at: re.at.clone(),
                        payload_json: re.payload_json.clone(),
                    });
                    guard.turn_activity =
                        ta_fold_turn_activity(guard.run_events.clone(), None, None, now);
                    guard.clone()
                };
                let _ = self.tx.send(next);
            }
        }
    }
}

fn unix_now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
