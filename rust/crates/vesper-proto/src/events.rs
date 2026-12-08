//! Realtime frames on `GET /events`: `server/internal/realtime/hub.go`.
//!
//! # SSE framing
//!
//! The hub writes `Content-Type: text/event-stream` with
//! `Cache-Control: no-cache, no-transform` and `X-Accel-Buffering: no`. It
//! never sends `event:`, `id:` or `retry:` lines: every frame is one
//! `data: <compact JSON object>\n\n`, flushed immediately. A comment line
//! `: heartbeat\n\n` goes out every 45 seconds.
//!
//! Every stream opens with [`RESET_FRAME`]; the hub also publishes it after
//! reconnecting to Postgres `LISTEN vesper_changes`. Clients must refetch on
//! `reset`: NOTIFY payloads (`{"type": "...", "ids": [...]}` entity hints) are
//! invalidation hints, not a durable log, and a subscriber whose 256-frame
//! buffer fills is disconnected so it reconnects and refetches.
//!
//! [`ChatDeltaEvent`] and [`RunEventPush`] are ephemeral: published only to
//! subscribers whose buffer is under three-quarters full, and dropped (not
//! disconnected) otherwise.

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// The SSE stream route.
pub const EVENTS_PATH: &str = "/events";

/// `type` of the refetch-everything hint.
pub const RESET_TYPE: &str = "reset";
/// `type` of [`ChatDeltaEvent`].
pub const CHAT_DELTA_TYPE: &str = "chat.delta";
/// `type` of [`RunEventPush`].
pub const RUN_EVENT_TYPE: &str = "run.event";

/// The JSON payload of the reset hint, byte-identical to Go's.
pub const RESET_PAYLOAD: &str = r#"{"type":"reset","ids":[]}"#;
/// The complete SSE frame the hub sends first on every stream.
pub const RESET_FRAME: &str = "data: {\"type\":\"reset\",\"ids\":[]}\n\n";
/// The SSE comment frame the hub sends every [`HEARTBEAT_INTERVAL_SECS`].
pub const HEARTBEAT_FRAME: &str = ": heartbeat\n\n";
pub const HEARTBEAT_INTERVAL_SECS: u64 = 45;

/// An in-memory streaming token frame sent while a chat turn writes; the
/// final message is still persisted at turn end. `type` is
/// [`CHAT_DELTA_TYPE`] and `ids` is `[chat_id]`.
///
/// `reset: true` with an empty `delta` tells the client to clear the text
/// streamed so far in this segment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatDeltaEvent {
    pub r#type: String,
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub turn_id: String,
    #[serde(default)]
    pub seq: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub delta: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reset: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub done: bool,
}

/// An in-memory incremental run event forwarded straight from the runner so
/// live activity updates without waiting on the Postgres flush. `type` is
/// [`RUN_EVENT_TYPE`] and `ids` is `[run_id]`.
///
/// `payload` is forwarded as raw JSON, as Go's `json.RawMessage` is (the Go
/// runner substitutes `{}` for an empty payload). Go compacts a raw message
/// when encoding; this type writes it as given, so callers should hand it
/// compact JSON. `at` is UTC with microseconds:
/// `2006-01-02T15:04:05.000000Z`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunEventPush {
    pub r#type: String,
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chat_id: String,
    #[serde(default)]
    pub event_type: String,
    #[serde(default)]
    pub at: String,
    pub payload: Box<RawValue>,
}

// serde's skip_serializing_if passes a reference.
fn is_false(b: &bool) -> bool {
    !*b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta() -> ChatDeltaEvent {
        ChatDeltaEvent {
            r#type: CHAT_DELTA_TYPE.to_owned(),
            ids: vec!["c1".to_owned()],
            chat_id: "c1".to_owned(),
            run_id: "r1".to_owned(),
            turn_id: "t1".to_owned(),
            seq: 2,
            delta: "Hello ".to_owned(),
            reset: false,
            done: false,
        }
    }

    #[test]
    fn chat_delta_omits_zero_values_like_go() {
        let golden = r#"{"type":"chat.delta","ids":["c1"],"chat_id":"c1","run_id":"r1","turn_id":"t1","seq":2,"delta":"Hello "}"#;
        assert_eq!(serde_json::to_string(&delta()).unwrap(), golden);
        assert_eq!(
            serde_json::from_str::<ChatDeltaEvent>(golden).unwrap(),
            delta()
        );
    }

    #[test]
    fn chat_delta_clear_frame_matches_go() {
        // stream.go's segment-clear frame: Delta "", Reset true, Done false.
        let golden = r#"{"type":"chat.delta","ids":["c1"],"chat_id":"c1","run_id":"r1","turn_id":"t1","seq":3,"reset":true}"#;
        let ev = ChatDeltaEvent {
            seq: 3,
            delta: String::new(),
            reset: true,
            ..delta()
        };
        assert_eq!(serde_json::to_string(&ev).unwrap(), golden);
        assert_eq!(serde_json::from_str::<ChatDeltaEvent>(golden).unwrap(), ev);
    }

    #[test]
    fn chat_delta_done_without_turn_matches_go() {
        let golden = r#"{"type":"chat.delta","ids":["c1"],"chat_id":"c1","run_id":"r1","seq":0,"done":true}"#;
        let ev = ChatDeltaEvent {
            turn_id: String::new(),
            seq: 0,
            delta: String::new(),
            done: true,
            ..delta()
        };
        assert_eq!(serde_json::to_string(&ev).unwrap(), golden);
        assert_eq!(serde_json::from_str::<ChatDeltaEvent>(golden).unwrap(), ev);
    }

    #[test]
    fn run_event_push_matches_go() {
        let golden = r#"{"type":"run.event","ids":["r1"],"run_id":"r1","chat_id":"c1","event_type":"tool_use","at":"2026-12-08T10:11:12.123456Z","payload":{"z":1,"a":[true,null]}}"#;
        let ev = RunEventPush {
            r#type: RUN_EVENT_TYPE.to_owned(),
            ids: vec!["r1".to_owned()],
            run_id: "r1".to_owned(),
            chat_id: "c1".to_owned(),
            event_type: "tool_use".to_owned(),
            at: "2026-12-08T10:11:12.123456Z".to_owned(),
            // Key order is preserved: the payload is never re-parsed into a map.
            payload: RawValue::from_string(r#"{"z":1,"a":[true,null]}"#.to_owned()).unwrap(),
        };
        assert_eq!(serde_json::to_string(&ev).unwrap(), golden);
        let back: RunEventPush = serde_json::from_str(golden).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), golden);
        assert_eq!(back.payload.get(), r#"{"z":1,"a":[true,null]}"#);
    }

    #[test]
    fn run_event_push_without_chat_omits_chat_id() {
        let golden = r#"{"type":"run.event","ids":["r1"],"run_id":"r1","event_type":"status","at":"2026-12-08T10:11:12.000000Z","payload":{}}"#;
        let back: RunEventPush = serde_json::from_str(golden).unwrap();
        assert_eq!(back.chat_id, "");
        assert_eq!(serde_json::to_string(&back).unwrap(), golden);
    }

    #[test]
    fn reset_frame_wraps_reset_payload() {
        assert_eq!(RESET_FRAME, format!("data: {RESET_PAYLOAD}\n\n"));
        let v: serde_json::Value = serde_json::from_str(RESET_PAYLOAD).unwrap();
        assert_eq!(v["type"], RESET_TYPE);
    }
}
