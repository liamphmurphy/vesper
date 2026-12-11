//! SSE line/chunk framing, Vesper `/events` frame decoding (`chat.delta`, `run.event`, entity
//! hints), and reconnect backoff/jitter/cursor-tracking policy.

use serde_json::Value;
use vesper_proto::events::{CHAT_DELTA_TYPE, RUN_EVENT_TYPE};

/// Ephemeral token chunk streamed in memory over `GET /events` while a chat turn writes.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeChatDeltaPayload {
    pub chat_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub seq: i64,
    pub delta: String,
    pub reset: bool,
    pub done: bool,
}

/// Ephemeral incremental run event pushed in memory over `GET /events` for instant activity updates.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeRunEventPushPayload {
    pub run_id: String,
    pub chat_id: Option<String>,
    pub event_type: String,
    pub at: String,
    /// Normalized JSON object string for the `payload` field (`"{}"` when absent or non-object).
    pub payload_json: String,
}

/// One server change hint or ephemeral streaming frame from `GET /events`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeServerEvent {
    pub event_type: String,
    pub ids: Vec<String>,
    pub chat_delta: Option<SeChatDeltaPayload>,
    pub run_event: Option<SeRunEventPushPayload>,
}

/// Stateful SSE line/chunk parser tracking partial line buffers, `id:` cursor, and `retry:` hints.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct SeSseParserState {
    pub buffer: String,
    pub last_event_id: Option<String>,
    pub retry_ms: Option<u64>,
    pub last_event_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeSseLineStep {
    pub state: SeSseParserState,
    pub event: Option<SeServerEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeSseChunkStep {
    pub state: SeSseParserState,
    pub events: Vec<SeServerEvent>,
}

/// Reconnect backoff and jitter configuration.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeReconnectPolicy {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    /// Symmetric jitter percentage in `0..=100` (`0` = deterministic).
    pub jitter_pct: u32,
}

/// Connection lifecycle and cursor state for an SSE stream.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct SeReconnectState {
    pub had_connected: bool,
    pub consecutive_failures: u32,
    pub last_event_id: Option<String>,
    pub server_retry_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeConnectOutcome {
    pub state: SeReconnectState,
    pub should_fire_reconnect: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeDisconnectOutcome {
    pub state: SeReconnectState,
    pub delay_ms: u64,
}

/// Parses one SSE stream line into a `SeServerEvent`.
///
/// Vesper sends `data: {"type":"run.updated",...}`. Returns `None` for comments, non-`data:`
/// fields, empty payloads, and malformed frames.
#[uniffi::export]
pub fn se_parse_sse_line(line: String) -> Option<SeServerEvent> {
    parse_sse_line(&line)
}

/// Returns just the event `type` of one SSE stream line, or `None` if not a valid event line.
#[uniffi::export]
pub fn se_parse_sse_event_type(line: String) -> Option<String> {
    parse_sse_line(&line).map(|e| e.event_type)
}

#[uniffi::export]
pub fn se_sse_parser_new() -> SeSseParserState {
    SeSseParserState::default()
}

/// Processes a single complete SSE line (without trailing `\r`/`\n`), updating cursor (`id:`) and
/// `retry:` state and emitting a `SeServerEvent` immediately when a valid `data:` frame arrives.
#[uniffi::export]
pub fn se_sse_parser_push_line(mut state: SeSseParserState, line: String) -> SeSseLineStep {
    let event = push_line(&mut state, &line);
    SeSseLineStep { state, event }
}

/// Feeds an arbitrary UTF-8 chunk into the SSE line framer, splitting on `\r\n`, `\n`, or `\r`
/// while preserving any incomplete trailing line in `state.buffer`.
#[uniffi::export]
pub fn se_sse_parser_push_chunk(mut state: SeSseParserState, chunk: String) -> SeSseChunkStep {
    let mut buf = std::mem::take(&mut state.buffer);
    if !chunk.is_empty() {
        buf.push_str(&chunk);
    }
    let mut events = Vec::new();
    let mut consumed = 0usize;
    let bytes = buf.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            if let Some(ev) = push_line(&mut state, &buf[consumed..i]) {
                events.push(ev);
            }
            i += 1;
            consumed = i;
        } else if bytes[i] == b'\r' {
            if i + 1 < bytes.len() {
                if let Some(ev) = push_line(&mut state, &buf[consumed..i]) {
                    events.push(ev);
                }
                if bytes[i + 1] == b'\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                consumed = i;
            } else {
                // Trailing '\r' at end of chunk might be the first half of '\r\n'; wait for next chunk.
                break;
            }
        } else {
            i += 1;
        }
    }
    if consumed > 0 {
        buf.drain(..consumed);
    }
    state.buffer = buf;
    SeSseChunkStep { state, events }
}

/// Flushes any remaining buffered line at EOF.
#[uniffi::export]
pub fn se_sse_parser_finish(mut state: SeSseParserState) -> SeSseChunkStep {
    let mut events = Vec::new();
    if !state.buffer.is_empty() {
        let remainder = std::mem::take(&mut state.buffer);
        let trimmed = remainder.trim_end_matches('\r');
        if let Some(ev) = push_line(&mut state, trimmed) {
            events.push(ev);
        }
    }
    SeSseChunkStep { state, events }
}

#[uniffi::export]
pub fn se_reconnect_state_new() -> SeReconnectState {
    SeReconnectState::default()
}

/// Records a successful SSE connection. Fires `should_fire_reconnect = true` only after a prior
/// connection succeeded, and resets `consecutive_failures` to 0.
#[uniffi::export]
pub fn se_reconnect_on_connected(mut state: SeReconnectState) -> SeConnectOutcome {
    let should_fire_reconnect = state.had_connected;
    state.had_connected = true;
    state.consecutive_failures = 0;
    SeConnectOutcome {
        state,
        should_fire_reconnect,
    }
}

/// Records an SSE disconnect/error and computes the next reconnect delay in milliseconds.
#[uniffi::export]
pub fn se_reconnect_on_disconnected(
    mut state: SeReconnectState,
    policy: SeReconnectPolicy,
    jitter_seed: u64,
) -> SeDisconnectOutcome {
    let attempt = state.consecutive_failures;
    state.consecutive_failures = state.consecutive_failures.saturating_add(1);
    let delay_ms = if let Some(server_retry) = state.server_retry_ms {
        let capped = if policy.max_delay_ms > 0 {
            server_retry.min(policy.max_delay_ms)
        } else {
            server_retry
        };
        apply_jitter(capped, policy.jitter_pct, jitter_seed)
    } else {
        compute_backoff_ms(attempt, &policy, jitter_seed)
    };
    SeDisconnectOutcome { state, delay_ms }
}

/// Pure exponential backoff with optional symmetric jitter.
#[uniffi::export]
pub fn se_reconnect_backoff_ms(attempt: u32, policy: SeReconnectPolicy, jitter_seed: u64) -> u64 {
    compute_backoff_ms(attempt, &policy, jitter_seed)
}

fn push_line(state: &mut SeSseParserState, line: &str) -> Option<SeServerEvent> {
    if line.is_empty() {
        state.last_event_name = None;
        return None;
    }
    if line.starts_with(':') {
        return None;
    }
    if let Some(rest) = line.strip_prefix("data:") {
        return parse_data_payload(rest);
    }
    if let Some(rest) = line.strip_prefix("id:") {
        let id = strip_single_leading_space(rest);
        // Per SSE spec, an `id:` field containing NUL is ignored.
        if !id.contains('\0') {
            state.last_event_id = if id.is_empty() {
                None
            } else {
                Some(id.to_owned())
            };
        }
        return None;
    }
    if let Some(rest) = line.strip_prefix("retry:") {
        let raw = rest.trim();
        if !raw.is_empty()
            && raw.bytes().all(|b| b.is_ascii_digit())
            && let Ok(ms) = raw.parse::<u64>()
        {
            state.retry_ms = Some(ms);
        }
        return None;
    }
    if let Some(rest) = line.strip_prefix("event:") {
        let name = strip_single_leading_space(rest);
        state.last_event_name = if name.is_empty() {
            None
        } else {
            Some(name.to_owned())
        };
        return None;
    }
    None
}

fn strip_single_leading_space(s: &str) -> &str {
    s.strip_prefix(' ').unwrap_or(s)
}

fn parse_sse_line(line: &str) -> Option<SeServerEvent> {
    let rest = line.strip_prefix("data:")?;
    parse_data_payload(rest)
}

fn parse_data_payload(rest: &str) -> Option<SeServerEvent> {
    let raw = rest.trim();
    if raw.is_empty() {
        return None;
    }
    let Value::Object(obj) = serde_json::from_str::<Value>(raw).ok()? else {
        return None;
    };
    let event_type = obj.get("type")?.as_str()?.to_owned();
    let ids = obj
        .get("ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    if event_type == CHAT_DELTA_TYPE
        && let Some(chat_id) = obj
            .get("chat_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    {
        let payload = SeChatDeltaPayload {
            chat_id: chat_id.to_owned(),
            run_id: obj
                .get("run_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            turn_id: obj
                .get("turn_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            seq: obj.get("seq").and_then(Value::as_i64).unwrap_or(0),
            delta: obj
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            reset: obj.get("reset").and_then(Value::as_bool).unwrap_or(false),
            done: obj.get("done").and_then(Value::as_bool).unwrap_or(false),
        };
        return Some(SeServerEvent {
            event_type,
            ids,
            chat_delta: Some(payload),
            run_event: None,
        });
    }

    if event_type == RUN_EVENT_TYPE
        && let (Some(run_id), Some(inner_event_type)) = (
            obj.get("run_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            obj.get("event_type")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
        )
    {
        let at = obj
            .get("at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let chat_id = obj
            .get("chat_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let payload_json = match obj.get("payload") {
            Some(v @ Value::Object(_)) => {
                serde_json::to_string(v).unwrap_or_else(|_| "{}".to_owned())
            }
            _ => "{}".to_owned(),
        };
        let payload = SeRunEventPushPayload {
            run_id: run_id.to_owned(),
            chat_id,
            event_type: inner_event_type.to_owned(),
            at,
            payload_json,
        };
        return Some(SeServerEvent {
            event_type,
            ids,
            chat_delta: None,
            run_event: Some(payload),
        });
    }

    Some(SeServerEvent {
        event_type,
        ids,
        chat_delta: None,
        run_event: None,
    })
}

fn compute_backoff_ms(attempt: u32, policy: &SeReconnectPolicy, jitter_seed: u64) -> u64 {
    let shift = attempt.min(10);
    let factor = 1u64 << shift;
    let raw = policy.base_delay_ms.saturating_mul(factor);
    let capped = if policy.max_delay_ms > 0 {
        raw.min(policy.max_delay_ms)
    } else {
        raw
    };
    apply_jitter(capped, policy.jitter_pct, jitter_seed)
}

fn apply_jitter(delay_ms: u64, jitter_pct: u32, seed: u64) -> u64 {
    let pct = jitter_pct.min(100) as u64;
    if pct == 0 || delay_ms == 0 {
        return delay_ms;
    }
    let spread = delay_ms.saturating_mul(pct) / 100;
    if spread == 0 {
        return delay_ms;
    }
    // SplitMix64 mixing for deterministic, well-distributed jitter in [delay - spread, delay + spread].
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let mixed = z ^ (z >> 31);
    let span = spread.saturating_mul(2).saturating_add(1);
    let offset = mixed % span;
    delay_ms.saturating_sub(spread).saturating_add(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_entity_hints_and_filters_non_string_ids() {
        let ev = se_parse_sse_line(r#"data: {"type":"run.events","ids":["r1",7,"r2"]}"#.into())
            .expect("should parse");
        assert_eq!(ev.event_type, "run.events");
        assert_eq!(ev.ids, vec!["r1", "r2"]);
        assert!(ev.chat_delta.is_none());
        assert!(ev.run_event.is_none());

        let no_ids = se_parse_sse_line(r#"data:{"type":"reset"}"#.into()).expect("no-space data:");
        assert_eq!(no_ids.event_type, "reset");
        assert!(no_ids.ids.is_empty());
    }

    #[test]
    fn parses_chat_delta_payload() {
        let line = r#"data: {"type":"chat.delta","ids":["c1"],"chat_id":"c1","run_id":"r1","turn_id":"t1","seq":2,"delta":"Hello ","reset":true,"done":false}"#;
        let ev = se_parse_sse_line(line.into()).expect("chat.delta");
        assert_eq!(ev.event_type, "chat.delta");
        assert_eq!(ev.ids, vec!["c1"]);
        assert_eq!(
            ev.chat_delta,
            Some(SeChatDeltaPayload {
                chat_id: "c1".into(),
                run_id: "r1".into(),
                turn_id: "t1".into(),
                seq: 2,
                delta: "Hello ".into(),
                reset: true,
                done: false,
            })
        );
        assert!(ev.run_event.is_none());

        // Missing or empty chat_id falls back to plain ServerEvent without chat_delta.
        let missing =
            se_parse_sse_line(r#"data: {"type":"chat.delta","chat_id":""}"#.into()).unwrap();
        assert!(missing.chat_delta.is_none());
    }

    #[test]
    fn parses_run_event_payload_and_normalizes_payload_json() {
        let line = r#"data: {"type":"run.event","ids":["r1"],"run_id":"r1","chat_id":"c1","event_type":"tool_call","at":"2026-11-29T01:00:00Z","payload":{"tool":"Read","id":"call-1"}}"#;
        let ev = se_parse_sse_line(line.into()).expect("run.event");
        let re = ev.run_event.expect("run_event payload");
        assert_eq!(re.run_id, "r1");
        assert_eq!(re.chat_id.as_deref(), Some("c1"));
        assert_eq!(re.event_type, "tool_call");
        assert_eq!(re.at, "2026-11-29T01:00:00Z");
        let parsed: Value = serde_json::from_str(&re.payload_json).unwrap();
        assert_eq!(parsed["tool"], "Read");
        assert_eq!(parsed["id"], "call-1");

        // Empty chat_id becomes None and non-object payload normalizes to "{}".
        let line2 = r#"data: {"type":"run.event","run_id":"r2","chat_id":"","event_type":"step","payload":[1,2,3]}"#;
        let re2 = se_parse_sse_line(line2.into()).unwrap().run_event.unwrap();
        assert_eq!(re2.chat_id, None);
        assert_eq!(re2.payload_json, "{}");
    }

    #[test]
    fn rejects_comments_other_fields_and_malformed_lines() {
        assert!(se_parse_sse_event_type(": keepalive".into()).is_none());
        assert!(se_parse_sse_event_type("event: ping".into()).is_none());
        assert!(se_parse_sse_event_type("data: not json".into()).is_none());
        assert!(se_parse_sse_event_type(r#"data: {"nope":1}"#.into()).is_none());
        assert!(se_parse_sse_event_type("data:   ".into()).is_none());
        assert!(se_parse_sse_event_type("data: [1,2,3]".into()).is_none());
        assert_eq!(
            se_parse_sse_event_type(r#"data: {"type":"run.updated","id":"x"}"#.into()).as_deref(),
            Some("run.updated")
        );
    }

    #[test]
    fn chunk_framer_handles_partial_lines_crlf_cursor_and_retry() {
        let mut st = se_sse_parser_new();
        let step1 = se_sse_parser_push_chunk(
            st,
            "id: 42\r\nretry: 1500\r\n: keepalive\r\ndata: {\"type\":\"chat.".into(),
        );
        st = step1.state;
        assert!(step1.events.is_empty());
        assert_eq!(st.last_event_id.as_deref(), Some("42"));
        assert_eq!(st.retry_ms, Some(1500));

        let step2 = se_sse_parser_push_chunk(st, "updated\",\"ids\":[\"c1\"]}\n".into());
        st = step2.state;
        assert_eq!(step2.events.len(), 1);
        assert_eq!(step2.events[0].event_type, "chat.updated");
        assert_eq!(step2.events[0].ids, vec!["c1"]);
        assert!(st.buffer.is_empty());

        // Trailing line without newline flushed by finish.
        let step3 = se_sse_parser_push_chunk(st, r#"data: {"type":"inbox.updated"}"#.into());
        assert!(step3.events.is_empty());
        let fin = se_sse_parser_finish(step3.state);
        assert_eq!(fin.events.len(), 1);
        assert_eq!(fin.events[0].event_type, "inbox.updated");
    }

    #[test]
    fn reconnect_lifecycle_and_exponential_backoff_with_jitter() {
        let policy = SeReconnectPolicy {
            base_delay_ms: 1000,
            max_delay_ms: 8000,
            jitter_pct: 0,
        };
        let s0 = se_reconnect_state_new();
        let c1 = se_reconnect_on_connected(s0);
        assert!(!c1.should_fire_reconnect);
        assert!(c1.state.had_connected);

        let d1 = se_reconnect_on_disconnected(c1.state, policy.clone(), 1);
        assert_eq!(d1.delay_ms, 1000);
        let d2 = se_reconnect_on_disconnected(d1.state, policy.clone(), 2);
        assert_eq!(d2.delay_ms, 2000);
        let d3 = se_reconnect_on_disconnected(d2.state, policy.clone(), 3);
        assert_eq!(d3.delay_ms, 4000);
        let d4 = se_reconnect_on_disconnected(d3.state, policy.clone(), 4);
        assert_eq!(d4.delay_ms, 8000);
        let d5 = se_reconnect_on_disconnected(d4.state, policy.clone(), 5);
        assert_eq!(d5.delay_ms, 8000, "capped at max_delay_ms");

        // Reconnect fires on second connect and resets backoff.
        let c2 = se_reconnect_on_connected(d5.state);
        assert!(c2.should_fire_reconnect);
        assert_eq!(c2.state.consecutive_failures, 0);

        // Server retry hint overrides base backoff.
        let mut with_retry = c2.state;
        with_retry.server_retry_ms = Some(2500);
        let d_retry = se_reconnect_on_disconnected(with_retry, policy, 7);
        assert_eq!(d_retry.delay_ms, 2500);

        // Jitter stays within [delay - pct%, delay + pct%].
        let jittered_policy = SeReconnectPolicy {
            base_delay_ms: 1000,
            max_delay_ms: 8000,
            jitter_pct: 20,
        };
        for seed in 0..50 {
            let ms = se_reconnect_backoff_ms(0, jittered_policy.clone(), seed);
            assert!((800..=1200).contains(&ms), "ms={ms} out of [800,1200]");
        }
    }
}
