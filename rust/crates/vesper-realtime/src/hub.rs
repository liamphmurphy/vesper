//! Fans out commit notifications to `/events` subscribers (port of
//! `server/internal/realtime/hub.go`). Clients always refetch on connect:
//! NOTIFY is deliberately an invalidation hint, not a durable log.
//!
//! Persisted changes reach the hub through Postgres: row triggers run
//! `pg_notify('vesper_changes', json)` and [`Hub::run`] LISTENs on that
//! channel, forwarding each payload verbatim. [`Hub::publish`] and
//! [`Hub::publish_ephemeral`] fan out in-process only (no NOTIFY), exactly as
//! Go's `Publish`/`PublishEphemeral` do.
//!
//! HTTP lives in `vesper-http`: [`Hub::subscribe`] returns a stream of
//! already-framed SSE chunks matching Go's `ServeHTTP` byte for byte, and
//! [`SSE_HEADERS`] / [`SHUTTING_DOWN_BODY`] carry the response metadata. Go's
//! per-write 10s deadline ([`SSE_WRITE_TIMEOUT`]) is the HTTP layer's job.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::Stream;
use serde::Serialize;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::mpsc;
use tokio::time::{Instant, Interval, MissedTickBehavior};

/// The Postgres channel the change triggers notify on.
pub const CHANNEL: &str = "vesper_changes";
/// Per-subscriber buffer; a durable publish to a full buffer drops the client.
pub const CLIENT_BUFFER_SIZE: usize = 256;
/// Ephemeral frames skip subscribers at or above this fill level.
pub const EPHEMERAL_BUFFER_CEILING: usize = CLIENT_BUFFER_SIZE * 3 / 4;
/// Interval between `: heartbeat` comments on an idle stream.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(45);
/// Go sets this write deadline before every SSE write.
pub const SSE_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Delay between listener reconnect attempts.
pub const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// Response headers Go's `ServeHTTP` sets on an event stream.
pub const SSE_HEADERS: [(&str, &str); 3] = [
    ("Content-Type", "text/event-stream"),
    ("Cache-Control", "no-cache, no-transform"),
    ("X-Accel-Buffering", "no"),
];
/// Body of the 503 a closed hub answers with (`http.Error` appends a newline
/// and sends `text/plain; charset=utf-8` with `X-Content-Type-Options: nosniff`).
pub const SHUTTING_DOWN_BODY: &str = "shutting down\n";

/// The first chunk of every stream.
pub use vesper_proto::events::RESET_FRAME as INITIAL_FRAME;
/// The payload published on (re)connect so clients refetch everything.
pub use vesper_proto::events::{HEARTBEAT_FRAME, RESET_PAYLOAD};

/// Frames one payload as an SSE `data:` event, as Go's `ServeHTTP` writes it.
pub fn frame_sse(payload: &str) -> String {
    format!("data: {payload}\n\n")
}

// The /events payload envelopes are wire types shared with vesper-client.
pub use vesper_proto::events::{ChatDeltaEvent, RunEventPush};

/// Returned by [`Hub::subscribe`] after [`Hub::close`]: answer 503.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("shutting down")]
pub struct HubClosed;

#[derive(Default)]
struct State {
    clients: HashMap<u64, mpsc::Sender<String>>,
    next_id: u64,
    closed: bool,
}

/// The fan-out hub. Cheap to clone; clones share subscribers.
#[derive(Clone)]
pub struct Hub {
    state: Arc<Mutex<State>>,
    channel: Arc<str>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        Self::with_channel(CHANNEL)
    }

    /// A hub listening on another channel (tests use unique channels so
    /// parallel runs don't cross-talk).
    pub fn with_channel(channel: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            channel: Arc::from(channel),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while holding the lock, but don't wedge the hub if it did.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends every open stream and refuses new ones. Call it on server shutdown:
    /// graceful shutdown waits for connections to go idle, so an open stream
    /// would otherwise hold it until its deadline.
    pub fn close(&self) {
        let mut st = self.lock();
        st.closed = true;
        // Dropping the senders ends each stream once its buffer drains.
        st.clients.clear();
    }

    /// Marshals a durable hint payload and fans it out to every subscriber,
    /// disconnecting slow subscribers so they reconnect and refetch cleanly.
    /// A payload that fails to serialize is dropped, as in Go.
    pub fn publish<T: Serialize + ?Sized>(&self, payload: &T) {
        if let Ok(message) = crate::to_go_json(payload) {
            self.publish_raw(message);
        }
    }

    /// Marshals a high-frequency ephemeral frame (live token deltas,
    /// incremental run events) and delivers it to every subscriber with
    /// headroom. Subscribers whose buffer is nearly full skip the frame rather
    /// than being disconnected, preserving durable invalidations.
    pub fn publish_ephemeral<T: Serialize + ?Sized>(&self, payload: &T) {
        if let Ok(message) = crate::to_go_json(payload) {
            self.publish_ephemeral_raw(message);
        }
    }

    fn publish_ephemeral_raw(&self, message: String) {
        let mut st = self.lock();
        if st.closed {
            return;
        }
        st.clients.retain(|_, tx| {
            if tx.is_closed() {
                return false;
            }
            let cap = tx.max_capacity();
            let len = cap - tx.capacity();
            let limit = (cap * 3 / 4).max(1);
            if len < limit {
                // Full can't happen below the ceiling; Closed is pruned next time.
                let _ = tx.try_send(message.clone());
            }
            true
        });
    }

    /// Fans out an already-serialized durable payload (a NOTIFY payload).
    pub fn publish_raw(&self, message: String) {
        let mut st = self.lock();
        st.clients
            .retain(|_, tx| match tx.try_send(message.clone()) {
                Ok(()) => true,
                // A slow client must reconnect and refetch rather than silently miss
                // changes; a gone client is simply pruned.
                Err(_) => false,
            });
    }

    fn register(&self, capacity: usize) -> Result<(u64, mpsc::Receiver<String>), HubClosed> {
        let mut st = self.lock();
        if st.closed {
            return Err(HubClosed);
        }
        let (tx, rx) = mpsc::channel(capacity);
        let id = st.next_id;
        st.next_id += 1;
        st.clients.insert(id, tx);
        Ok((id, rx))
    }

    fn unregister(&self, id: u64) {
        self.lock().clients.remove(&id);
    }

    /// Opens an event stream: the initial reset frame, then one `data:` frame
    /// per message and a heartbeat comment every 45s while idle. The stream
    /// ends when the hub closes or drops this subscriber for being slow;
    /// dropping it unsubscribes.
    pub fn subscribe(&self) -> Result<SseStream, HubClosed> {
        let (id, rx) = self.register(CLIENT_BUFFER_SIZE)?;
        let mut heartbeat =
            tokio::time::interval_at(Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Ok(SseStream {
            hub: self.clone(),
            id,
            rx,
            sent_initial: false,
            heartbeat,
        })
    }

    /// LISTENs for change notifications until `shutdown` resolves, reconnecting
    /// one second after any failure. Every (re)connect publishes a reset so
    /// subscribers recover changes missed while disconnected.
    pub async fn run<F>(&self, pool: PgPool, shutdown: F)
    where
        F: Future<Output = ()>,
    {
        let mut shutdown = std::pin::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => return,
                () = self.listen(&pool) => {}
            }
            tokio::select! {
                () = &mut shutdown => return,
                () = tokio::time::sleep(RECONNECT_DELAY) => {}
            }
        }
    }

    async fn listen(&self, pool: &PgPool) {
        let Ok(mut listener) = PgListener::connect_with(pool).await else {
            return;
        };
        // Surface a lost connection as Ok(None) instead of silently reconnecting
        // and losing notifications: returning lets `run` publish a reset.
        listener.eager_reconnect(false);
        if listener.listen(&self.channel).await.is_err() {
            return;
        }
        self.publish_raw(RESET_PAYLOAD.to_owned());
        while let Ok(Some(notification)) = listener.try_recv().await {
            self.publish_raw(notification.payload().to_owned());
        }
    }
}

/// A subscriber's stream of framed SSE chunks (see [`Hub::subscribe`]).
pub struct SseStream {
    hub: Hub,
    id: u64,
    rx: mpsc::Receiver<String>,
    sent_initial: bool,
    heartbeat: Interval,
}

impl Stream for SseStream {
    type Item = String;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<String>> {
        let this = self.get_mut();
        if !this.sent_initial {
            this.sent_initial = true;
            return Poll::Ready(Some(INITIAL_FRAME.to_owned()));
        }
        match this.rx.poll_recv(cx) {
            Poll::Ready(Some(msg)) => return Poll::Ready(Some(frame_sse(&msg))),
            Poll::Ready(None) => return Poll::Ready(None),
            Poll::Pending => {}
        }
        match this.heartbeat.poll_tick(cx) {
            Poll::Ready(_) => Poll::Ready(Some(HEARTBEAT_FRAME.to_owned())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for SseStream {
    fn drop(&mut self) {
        self.hub.unregister(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    fn len(rx: &mpsc::Receiver<String>) -> usize {
        rx.len()
    }

    #[test]
    fn slow_subscriber_disconnects() {
        let h = Hub::new();
        let (id, mut rx) = h.register(1).unwrap();
        h.publish_raw("one".into());
        h.publish_raw("two".into());
        assert!(
            !h.lock().clients.contains_key(&id),
            "slow subscriber retained"
        );
        assert_eq!(rx.try_recv().unwrap(), "one", "first message missing");
        assert!(
            matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "slow subscriber must reconnect"
        );
    }

    #[test]
    fn publish_ephemeral_delivers_and_drops_under_pressure() {
        let h = Hub::new();
        let (_, mut fast) = h.register(8).unwrap();
        let (slow_id, slow) = h.register(4).unwrap();
        {
            // Pre-fill slow subscriber past the 75% ephemeral headroom ceiling.
            let st = h.lock();
            let tx = &st.clients[&slow_id];
            for m in ["backlog-1", "backlog-2", "backlog-3"] {
                tx.try_send(m.into()).unwrap();
            }
        }
        h.publish_ephemeral(&ChatDeltaEvent {
            r#type: vesper_proto::events::CHAT_DELTA_TYPE.into(),
            ids: vec!["chat-1".into()],
            chat_id: "chat-1".into(),
            run_id: "run-1".into(),
            seq: 1,
            delta: "Hello".into(),
            reset: true,
            ..Default::default()
        });
        let msg = fast
            .try_recv()
            .expect("fast subscriber missed ephemeral delta");
        assert_eq!(
            msg,
            r#"{"type":"chat.delta","ids":["chat-1"],"chat_id":"chat-1","run_id":"run-1","seq":1,"delta":"Hello","reset":true}"#
        );
        assert!(
            h.lock().clients.contains_key(&slow_id),
            "slow subscriber should not be disconnected by ephemeral frames"
        );
        assert_eq!(len(&slow), 3);
    }

    #[test]
    fn run_event_push_passes_payload_through() {
        // Go's json.Marshal HTML-escapes inside RawMessage too (verified with go1.x).
        let ev = RunEventPush {
            r#type: vesper_proto::events::RUN_EVENT_TYPE.into(),
            ids: vec!["r".into()],
            run_id: "r".into(),
            chat_id: String::new(),
            event_type: "tool".into(),
            at: "2026-01-01T00:00:00Z".into(),
            payload: serde_json::value::RawValue::from_string(r#"{"z":1,"a":"<"}"#.into()).unwrap(),
        };
        assert_eq!(
            crate::to_go_json(&ev).unwrap(),
            r#"{"type":"run.event","ids":["r"],"run_id":"r","event_type":"tool","at":"2026-01-01T00:00:00Z","payload":{"z":1,"a":"\u003c"}}"#
        );
    }

    #[tokio::test]
    async fn stream_frames_initial_messages_and_ends_on_close() {
        let h = Hub::new();
        let mut s = h.subscribe().unwrap();
        assert_eq!(s.next().await.unwrap(), INITIAL_FRAME);
        h.publish(&serde_json::json!({"type": "chat.updated", "ids": ["a"]}));
        assert_eq!(
            s.next().await.unwrap(),
            "data: {\"ids\":[\"a\"],\"type\":\"chat.updated\"}\n\n"
        );
        // An open stream must not hold shutdown: close ends it promptly.
        h.close();
        let ended = tokio::time::timeout(Duration::from_secs(1), s.next())
            .await
            .unwrap();
        assert!(ended.is_none());
    }

    #[tokio::test]
    async fn closed_hub_refuses_new_streams() {
        let h = Hub::new();
        h.close();
        assert_eq!(h.subscribe().err(), Some(HubClosed));
    }

    #[tokio::test]
    async fn dropping_stream_unsubscribes() {
        let h = Hub::new();
        let s = h.subscribe().unwrap();
        assert_eq!(h.lock().clients.len(), 1);
        drop(s);
        assert!(h.lock().clients.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn heartbeat_after_45s_idle() {
        let h = Hub::new();
        let mut s = h.subscribe().unwrap();
        assert_eq!(s.next().await.unwrap(), INITIAL_FRAME);
        let before = Instant::now();
        assert_eq!(s.next().await.unwrap(), HEARTBEAT_FRAME);
        assert_eq!(Instant::now() - before, HEARTBEAT_INTERVAL);
    }

    async fn recv(rx: &mut mpsc::Receiver<String>, within: Duration) -> Option<String> {
        tokio::time::timeout(within, rx.recv()).await.ok().flatten()
    }

    #[tokio::test]
    async fn commit_notifications_round_trip_through_postgres() {
        let Some(db) = crate::testdb::new().await else {
            return;
        };
        let channel = format!("vesper_changes_{}", uuid::Uuid::new_v4().simple());
        let h = Hub::with_channel(&channel);
        let (_, mut rx) = h.register(32).unwrap();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let runner = {
            let h = h.clone();
            let pool = db.pool.clone();
            tokio::spawn(async move {
                h.run(pool, async {
                    let _ = stop_rx.await;
                })
                .await;
            })
        };
        assert_eq!(
            recv(&mut rx, Duration::from_secs(3)).await.as_deref(),
            Some(RESET_PAYLOAD),
            "listener not ready"
        );

        let notify = format!(
            "SELECT pg_notify('{channel}', '{{\"type\":\"chat.updated\",\"ids\":[\"x\"]}}')"
        );
        let mut tx = db.pool.begin().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(notify.as_str()))
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(
            recv(&mut rx, Duration::from_millis(80)).await.is_none(),
            "notification before commit"
        );
        tx.rollback().await.unwrap();
        assert!(
            recv(&mut rx, Duration::from_millis(80)).await.is_none(),
            "notification after rollback"
        );

        sqlx::query(sqlx::AssertSqlSafe(notify.as_str()))
            .execute(&db.pool)
            .await
            .unwrap();
        let msg = recv(&mut rx, Duration::from_secs(1))
            .await
            .expect("no committed notification");
        assert_eq!(msg, r#"{"type":"chat.updated","ids":["x"]}"#);

        // A dropped listener connection reconnects and publishes a fresh reset.
        let killed: Vec<(bool,)> = sqlx::query_as(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE query = $1 AND pid <> pg_backend_pid()",
        )
        .bind(format!(r#"LISTEN "{channel}""#))
        .fetch_all(&db.pool)
        .await
        .unwrap();
        assert_eq!(killed.len(), 1, "listener backend not found");
        assert_eq!(
            recv(&mut rx, Duration::from_secs(5)).await.as_deref(),
            Some(RESET_PAYLOAD),
            "no reset after reconnect"
        );
        sqlx::query(sqlx::AssertSqlSafe(notify.as_str()))
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(
            recv(&mut rx, Duration::from_secs(1)).await.is_some(),
            "no notification after reconnect"
        );

        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .unwrap()
            .unwrap();
        db.drop_db().await;
    }
}
