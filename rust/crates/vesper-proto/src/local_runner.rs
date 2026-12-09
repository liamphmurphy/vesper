//! Wire protocol for the `vesper serve` <-> `vesper-tui --local` WebSocket
//! handshake (`WS /api/v1/chats/{id}/local-runner`).
//!
//! Pure Layer-0 `serde` types only — no async runtime or transport deps so
//! `vesper-client`, `vesper-transport`, `vesper-realtime`, `vesper-http`, and
//! `vesper-tui` can all share one compiled frame contract.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// WebSocket route path template for attaching a local TUI runner to a chat.
pub const LOCAL_RUNNER_WS_PATH: &str = "/api/v1/chats/{id}/local-runner";

/// Default lease TTL advertised in [`ServerFrame::LeaseGranted`] (seconds).
pub const DEFAULT_LEASE_TTL_SECS: u64 = 30;

/// Recommended client heartbeat cadence (seconds).
pub const DEFAULT_HEARTBEAT_INTERVAL_SECS: u64 = 10;

/// Policy enforcement mode for a local runner turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalPolicyMode {
    /// Default-deny mutating/shell tools until approved in the TUI.
    #[default]
    InteractivePrompt,
    /// Auto-allow all tool calls (`--yolo`).
    Yolo,
    /// Automatically enforce run scopes (microVM parity mode).
    VmAuto,
}

/// Interactive tool approval verdict returned by the TUI user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum LocalPolicyDecision {
    AllowOnce,
    AllowSession,
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Token / cost usage summary reported when a local turn finishes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LocalTurnUsage {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
    #[serde(default)]
    pub cost_usd: f64,
}

/// A single normalized event emitted during a local turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocalTurnEvent {
    Lifecycle {
        state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    TextDelta {
        delta: String,
    },
    ThinkingDelta {
        delta: String,
    },
    ToolCall {
        call_id: String,
        tool: String,
        #[serde(default)]
        input: Value,
    },
    ToolResult {
        call_id: String,
        tool: String,
        #[serde(default)]
        output: Value,
        #[serde(default)]
        is_error: bool,
    },
    PlanUpdate {
        steps: Vec<Value>,
    },
    Usage {
        usage: LocalTurnUsage,
    },
    ApprovalRequired {
        call_id: String,
        tool: String,
        #[serde(default)]
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Error {
        message: String,
    },
}

/// Turn payload offered by the server to an attached local runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOfferPayload {
    pub turn_id: String,
    pub run_id: String,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_append: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_token: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_session_id: Option<String>,
    #[serde(default)]
    pub policy_mode: LocalPolicyMode,
}

/// Frames sent from `vesper-tui --local` -> `vesper serve`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Register {
        runner_id: String,
        cwd: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_root: Option<String>,
        #[serde(default)]
        hostname: String,
        #[serde(default)]
        backends: Vec<String>,
    },
    Heartbeat {
        lease_id: String,
    },
    TurnAccept {
        turn_id: String,
        lease_id: String,
    },
    TurnReject {
        turn_id: String,
        lease_id: String,
        reason: String,
    },
    TurnEvents {
        turn_id: String,
        lease_id: String,
        seq: u64,
        events: Vec<LocalTurnEvent>,
    },
    TurnComplete {
        turn_id: String,
        lease_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default)]
        usage: LocalTurnUsage,
        #[serde(default)]
        final_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    PolicyDecision {
        turn_id: String,
        call_id: String,
        decision: LocalPolicyDecision,
    },
}

/// Frames sent from `vesper serve` -> `vesper-tui --local`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    LeaseGranted {
        lease_id: String,
        chat_id: String,
        ttl_sec: u64,
    },
    HeartbeatAck {
        lease_id: String,
        ttl_sec: u64,
    },
    TurnOffer(TurnOfferPayload),
    TurnEventsAck {
        turn_id: String,
        seq: u64,
        accepted: bool,
    },
    Steer {
        turn_id: String,
        message: String,
    },
    Interrupt {
        turn_id: String,
    },
    Error {
        code: String,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_and_server_frames_round_trip() {
        let reg = ClientFrame::Register {
            runner_id: "tui-1".into(),
            cwd: "/workspace".into(),
            git_root: Some("/workspace".into()),
            hostname: "mbp".into(),
            backends: vec!["claude".into(), "codex".into()],
        };
        let raw = serde_json::to_string(&reg).unwrap();
        assert!(raw.contains(r#""type":"register""#));
        let back: ClientFrame = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, reg);

        let events = ClientFrame::TurnEvents {
            turn_id: "t-1".into(),
            lease_id: "l-1".into(),
            seq: 7,
            events: vec![
                LocalTurnEvent::TextDelta {
                    delta: "hello".into(),
                },
                LocalTurnEvent::ApprovalRequired {
                    call_id: "c-1".into(),
                    tool: "Bash".into(),
                    input: serde_json::json!({"command": "ls"}),
                    summary: Some("Run ls".into()),
                },
            ],
        };
        let raw = serde_json::to_string(&events).unwrap();
        let back: ClientFrame = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, events);

        let offer = ServerFrame::TurnOffer(TurnOfferPayload {
            turn_id: "t-1".into(),
            run_id: "r-1".into(),
            backend: "claude".into(),
            model: Some("claude-sonnet-4-6".into()),
            prompt: "fix tests".into(),
            system_append: None,
            mcp_url: Some("http://localhost:8000/mcp".into()),
            mcp_token: Some(concat!("vsp_", "test_token_value").into()),
            scopes: vec!["chat".into()],
            resume_session_id: None,
            policy_mode: LocalPolicyMode::InteractivePrompt,
        });
        let raw = serde_json::to_string(&offer).unwrap();
        assert!(raw.contains(r#""type":"turn_offer""#));
        let back: ServerFrame = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, offer);
    }
}
