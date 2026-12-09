//! Live chat token deltas and incremental run events over /events. Port of
//! `server/internal/runner/stream.go`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::value::RawValue;
use uuid::Uuid;
use vesper_proto::events::{CHAT_DELTA_TYPE, ChatDeltaEvent, RUN_EVENT_TYPE, RunEventPush};

use super::runner_lifecycle::{RunCtx, Runner, redact};

/// Fans out ephemeral in-memory frames to SSE clients (Go
/// `EventPublisher`; `vesper_realtime::Hub` implements it in-process).
pub trait EventPublisher: Send + Sync {
    fn publish_chat_delta(&self, ev: &ChatDeltaEvent);
    fn publish_run_event(&self, ev: &RunEventPush);
}

impl EventPublisher for vesper_realtime::hub::Hub {
    fn publish_chat_delta(&self, ev: &ChatDeltaEvent) {
        self.publish_ephemeral(ev);
    }
    fn publish_run_event(&self, ev: &RunEventPush) {
        self.publish_ephemeral(ev);
    }
}

const DELTA_COALESCE_WAIT: Duration = Duration::from_millis(40);
const DELTA_COALESCE_BYTES: usize = 256;

struct StreamState {
    buf: String,
    seq: i64,
    need_reset: bool,
    emitted_any: bool,
    segment_emitted: bool,
    closed: bool,
    timer: Option<tokio::task::JoinHandle<()>>,
}

struct Inner {
    publisher: Arc<dyn EventPublisher>,
    chat_id: String,
    run_id: String,
    turn_id: String,
    // Shared like Go's map: a value the turn learns later (a local model
    // provider's API key) is redacted from every later delta.
    sensitive: RwLock<HashMap<String, String>>,
    wait: Duration,
    max_bytes: usize,
    state: Mutex<StreamState>,
}

/// Coalesces harness text deltas into throttled `chat.delta` frames. The
/// first chunk of a segment flushes at once for a fast first token; later
/// chunks coalesce up to 40ms or 256 bytes. Cheap to clone.
#[derive(Clone)]
pub struct ChatDeltaStreamer(Arc<Inner>);

impl ChatDeltaStreamer {
    /// `None` without a publisher or a chat, as Go's nil streamer.
    pub fn new(
        publisher: Option<Arc<dyn EventPublisher>>,
        chat_id: Uuid,
        run_id: Uuid,
        turn_id: Uuid,
        sensitive: HashMap<String, String>,
    ) -> Option<ChatDeltaStreamer> {
        Self::with_limits(
            publisher,
            chat_id,
            run_id,
            turn_id,
            sensitive,
            DELTA_COALESCE_WAIT,
            DELTA_COALESCE_BYTES,
        )
    }

    pub(crate) fn with_limits(
        publisher: Option<Arc<dyn EventPublisher>>,
        chat_id: Uuid,
        run_id: Uuid,
        turn_id: Uuid,
        sensitive: HashMap<String, String>,
        wait: Duration,
        max_bytes: usize,
    ) -> Option<ChatDeltaStreamer> {
        let publisher = publisher?;
        if chat_id.is_nil() {
            return None;
        }
        Some(ChatDeltaStreamer(Arc::new(Inner {
            publisher,
            chat_id: chat_id.to_string(),
            run_id: run_id.to_string(),
            turn_id: turn_id.to_string(),
            sensitive: RwLock::new(sensitive),
            wait,
            max_bytes,
            state: Mutex::new(StreamState {
                buf: String::new(),
                seq: 0,
                need_reset: true,
                emitted_any: false,
                segment_emitted: false,
                closed: false,
                timer: None,
            }),
        })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StreamState> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn frame(&self, seq: i64, delta: String, reset: bool, done: bool) -> ChatDeltaEvent {
        ChatDeltaEvent {
            r#type: CHAT_DELTA_TYPE.to_string(),
            ids: vec![self.0.chat_id.clone()],
            chat_id: self.0.chat_id.clone(),
            run_id: self.0.run_id.clone(),
            turn_id: self.0.turn_id.clone(),
            seq,
            delta,
            reset,
            done,
        }
    }

    /// Redacts `value` from every later delta, as Go's streamer does once
    /// the turn adds it to the shared sensitive map.
    pub fn add_sensitive(&self, name: &str, value: &str) {
        self.0
            .sensitive
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), value.to_string());
    }

    /// Buffers a raw delta after secret redaction. The first chunk of a
    /// segment flushes at once; later ones coalesce.
    pub fn push(&self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let clean = {
            let sensitive = self.0.sensitive.read().unwrap_or_else(|e| e.into_inner());
            redact(delta, &sensitive)
        };
        if clean.is_empty() {
            return;
        }
        let ev = {
            let mut st = self.lock();
            if st.closed {
                return;
            }
            st.buf.push_str(&clean);
            if st.need_reset || st.buf.len() >= self.0.max_bytes {
                self.take_locked(&mut st, false)
            } else {
                if st.timer.is_none() {
                    let me = self.clone();
                    let wait = self.0.wait;
                    st.timer = Some(tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        me.flush_from_timer();
                    }));
                }
                None
            }
        };
        if let Some(ev) = ev {
            self.0.publisher.publish_chat_delta(&ev);
        }
    }

    /// Marks a segment boundary (a tool call began after an opening line):
    /// flushes buffered tail tokens, then sends a clear frame so the client
    /// settles the segment in place.
    pub fn reset(&self) {
        let (flushed, clear) = {
            let mut st = self.lock();
            if st.closed {
                return;
            }
            let flushed = if st.buf.is_empty() {
                if let Some(t) = st.timer.take() {
                    t.abort();
                }
                None
            } else {
                self.take_locked(&mut st, false)
            };
            st.need_reset = true;
            let clear = if st.segment_emitted {
                st.segment_emitted = false;
                st.seq += 1;
                Some(self.frame(st.seq, String::new(), true, false))
            } else {
                None
            };
            (flushed, clear)
        };
        if let Some(ev) = flushed {
            self.0.publisher.publish_chat_delta(&ev);
        }
        if let Some(ev) = clear {
            self.0.publisher.publish_chat_delta(&ev);
        }
    }

    /// Flushes what's buffered and sends the terminal done frame when the
    /// turn emitted anything. Later calls do nothing.
    pub fn close(&self) {
        let ev = {
            let mut st = self.lock();
            if st.closed {
                return;
            }
            st.closed = true;
            if let Some(t) = st.timer.take() {
                t.abort();
            }
            if !st.buf.is_empty() || st.emitted_any {
                self.take_locked(&mut st, true)
            } else {
                None
            }
        };
        if let Some(ev) = ev {
            self.0.publisher.publish_chat_delta(&ev);
        }
    }

    fn flush_from_timer(&self) {
        let ev = {
            let mut st = self.lock();
            st.timer = None;
            if !st.closed && !st.buf.is_empty() {
                self.take_locked(&mut st, false)
            } else {
                None
            }
        };
        if let Some(ev) = ev {
            self.0.publisher.publish_chat_delta(&ev);
        }
    }

    fn take_locked(&self, st: &mut StreamState, done: bool) -> Option<ChatDeltaEvent> {
        if let Some(t) = st.timer.take() {
            // The timer task itself calls this through flush_from_timer
            // after clearing `timer`, so it never aborts itself.
            t.abort();
        }
        let chunk = std::mem::take(&mut st.buf);
        if chunk.is_empty() && !done {
            return None;
        }
        st.seq += 1;
        let reset = st.need_reset && !chunk.is_empty();
        if !chunk.is_empty() {
            st.need_reset = false;
            st.emitted_any = true;
            st.segment_emitted = true;
        }
        Some(self.frame(st.seq, chunk, reset, done))
    }
}

/// `Option<ChatDeltaStreamer>` methods that do nothing on `None`, as Go's
/// nil-receiver methods do.
pub trait OptStreamer {
    fn push(&self, delta: &str);
    fn reset(&self);
    fn close(&self);
}

impl OptStreamer for Option<ChatDeltaStreamer> {
    fn push(&self, delta: &str) {
        if let Some(s) = self {
            s.push(delta);
        }
    }
    fn reset(&self) {
        if let Some(s) = self {
            s.reset();
        }
    }
    fn close(&self) {
        if let Some(s) = self {
            s.close();
        }
    }
}

impl Runner {
    /// Forwards one streamed run event to live clients before it reaches
    /// Postgres.
    pub fn publish_run_event(&self, c: &RunCtx, typ: &str, payload: &[u8]) {
        let Some(events) = &self.events else { return };
        let raw = if payload.is_empty() {
            "{}".to_string()
        } else {
            String::from_utf8_lossy(payload).into_owned()
        };
        let Ok(payload) = RawValue::from_string(raw) else {
            return;
        };
        let chat_id = if c.chat_id.is_nil() {
            String::new()
        } else {
            c.chat_id.to_string()
        };
        events.publish_run_event(&RunEventPush {
            r#type: RUN_EVENT_TYPE.to_string(),
            ids: vec![c.run.id.to_string()],
            run_id: c.run.id.to_string(),
            chat_id,
            event_type: typ.to_string(),
            at: chrono::Utc::now()
                .format("%Y-%m-%dT%H:%M:%S%.6fZ")
                .to_string(),
            payload,
        });
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
pub(crate) mod tests;
