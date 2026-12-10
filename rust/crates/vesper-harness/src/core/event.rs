//! Strongly typed run-event payloads (`EventBody`) backed by the wire-compatible
//! [`Event`] representation (`{ kind, payload }`).
//!
//! Adapters construct events via [`EventBody`] (compile-time checked field names
//! and types) while consumers can either pattern-match on [`Event::as_body`] or
//! stream the redacted wire `payload` straight to Postgres/SSE.

use serde_json::Value;

use super::{ActivityPhase, Event, EventType, Payload, PlanStep};

/// Typed payload for [`EventType::ToolCall`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCallEvent {
    pub id: String,
    pub tool: String,
    pub input: Value,
    pub status: Option<String>,
    pub subagent: bool,
    pub context_tokens: Option<i64>,
    pub denied_by_harness: bool,
}

/// Typed payload for [`EventType::ToolResult`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolResultEvent {
    pub id: String,
    pub tool: String,
    pub is_error: bool,
    pub output: String,
    pub exit_code: Option<i64>,
    pub links: Vec<String>,
    pub subagent: bool,
}

/// Typed payload for [`EventType::Usage`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageEvent {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: Option<i64>,
    pub cache_reported_input_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    /// When `true` and `cost_usd` is `None`, emit `"cost_usd": null` rather
    /// than omitting the key (Claude Code result lines).
    pub emit_null_cost: bool,
    pub cost_source: String,
    pub cost_known: bool,
    pub num_turns: Option<i64>,
    pub duration_ms: Option<i64>,
}

/// Every canonical normalized event produced by `vesper-harness` adapters.
#[derive(Clone, Debug, PartialEq)]
pub enum EventBody {
    AssistantMessage {
        text: String,
        delta: Option<String>,
        streaming: bool,
    },
    Thinking {
        text: String,
    },
    ToolCall(ToolCallEvent),
    ToolResult(ToolResultEvent),
    Usage(UsageEvent),
    Error {
        message: String,
    },
    HarnessStarted {
        harness: String,
        model: String,
        session_id: String,
    },
    HarnessNotice {
        code: String,
        message: String,
    },
    Activity {
        phase: ActivityPhase,
        detail: Option<String>,
    },
    ReplyBlock {
        kind: String,
    },
    Plan {
        source: String,
        steps: Vec<PlanStep>,
    },
}

impl EventBody {
    /// The coarse [`EventType`] category for this event.
    pub fn event_type(&self) -> EventType {
        match self {
            EventBody::AssistantMessage { .. } | EventBody::Thinking { .. } => EventType::Message,
            EventBody::ToolCall(_) => EventType::ToolCall,
            EventBody::ToolResult(_) => EventType::ToolResult,
            EventBody::Usage(_) => EventType::Usage,
            EventBody::Error { .. } => EventType::Error,
            EventBody::HarnessStarted { .. }
            | EventBody::HarnessNotice { .. }
            | EventBody::Activity { .. }
            | EventBody::ReplyBlock { .. }
            | EventBody::Plan { .. } => EventType::Lifecycle,
        }
    }

    /// Converts this typed body into the wire-compatible [`Event`].
    pub fn into_event(self) -> Event {
        let kind = self.event_type();
        let mut p = Payload::new();
        match self {
            EventBody::AssistantMessage {
                text,
                delta,
                streaming,
            } => {
                p.insert("role".into(), Value::from("assistant"));
                p.insert("text".into(), Value::from(text));
                if let Some(d) = delta {
                    p.insert("delta".into(), Value::from(d));
                }
                if streaming {
                    p.insert("streaming".into(), Value::Bool(true));
                }
            }
            EventBody::Thinking { text } => {
                p.insert("kind".into(), Value::from("thinking"));
                p.insert("text".into(), Value::from(text));
            }
            EventBody::ToolCall(tc) => {
                p.insert("id".into(), Value::from(tc.id));
                p.insert("tool".into(), Value::from(tc.tool));
                p.insert("input".into(), tc.input);
                if let Some(status) = tc.status {
                    p.insert("status".into(), Value::from(status));
                }
                if tc.subagent {
                    p.insert("subagent".into(), Value::Bool(true));
                }
                if let Some(ctx) = tc.context_tokens {
                    p.insert("context_tokens".into(), Value::from(ctx));
                }
                if tc.denied_by_harness {
                    p.insert("denied_by_harness".into(), Value::Bool(true));
                }
            }
            EventBody::ToolResult(tr) => {
                p.insert("id".into(), Value::from(tr.id));
                p.insert("tool".into(), Value::from(tr.tool));
                p.insert("is_error".into(), Value::Bool(tr.is_error));
                p.insert("output".into(), Value::from(tr.output));
                if let Some(code) = tr.exit_code {
                    p.insert("exit_code".into(), Value::from(code));
                }
                if !tr.links.is_empty() {
                    p.insert("links".into(), Value::from(tr.links));
                }
                if tr.subagent {
                    p.insert("subagent".into(), Value::Bool(true));
                }
            }
            EventBody::Usage(u) => {
                p.insert("input_tokens".into(), Value::from(u.input_tokens));
                p.insert("output_tokens".into(), Value::from(u.output_tokens));
                if let Some(cached) = u.cached_tokens {
                    p.insert("cached_tokens".into(), Value::from(cached));
                }
                if let Some(reported) = u.cache_reported_input_tokens {
                    p.insert("cache_reported_input_tokens".into(), Value::from(reported));
                }
                match u.cost_usd {
                    Some(c) => {
                        p.insert("cost_usd".into(), Value::from(c));
                    }
                    None if u.emit_null_cost => {
                        p.insert("cost_usd".into(), Value::Null);
                    }
                    None => {}
                }
                p.insert("cost_source".into(), Value::from(u.cost_source));
                p.insert("cost_known".into(), Value::Bool(u.cost_known));
                if let Some(n) = u.num_turns {
                    p.insert("num_turns".into(), Value::from(n));
                }
                if let Some(ms) = u.duration_ms {
                    p.insert("duration_ms".into(), Value::from(ms));
                }
            }
            EventBody::Error { message } => {
                p.insert("message".into(), Value::from(message));
            }
            EventBody::HarnessStarted {
                harness,
                model,
                session_id,
            } => {
                p.insert("state".into(), Value::from("harness_started"));
                p.insert("harness".into(), Value::from(harness));
                p.insert("model".into(), Value::from(model));
                p.insert("session_id".into(), Value::from(session_id));
            }
            EventBody::HarnessNotice { code, message } => {
                p.insert("state".into(), Value::from("harness_notice"));
                p.insert("code".into(), Value::from(code));
                p.insert("message".into(), Value::from(message));
            }
            EventBody::Activity { phase, detail } => {
                p.insert("state".into(), Value::from("activity"));
                p.insert("phase".into(), Value::from(phase.as_str()));
                if let Some(d) = detail
                    && !d.is_empty()
                {
                    p.insert("detail".into(), Value::from(d));
                }
            }
            EventBody::ReplyBlock { kind } => {
                p.insert("state".into(), Value::from("reply_block"));
                p.insert("kind".into(), Value::from(kind));
            }
            EventBody::Plan { source, steps } => {
                p.insert("state".into(), Value::from("plan"));
                p.insert("source".into(), Value::from(source));
                p.insert(
                    "steps".into(),
                    Value::Array(steps.iter().map(plan_step_to_value).collect()),
                );
            }
        }
        Event::new(kind, p)
    }

    /// Decodes a wire [`Event`] into its typed [`EventBody`], if it matches
    /// one of the canonical shapes.
    pub fn from_event(e: &Event) -> Option<EventBody> {
        let p = &e.payload;
        let get_str = |k: &str| p.get(k).and_then(Value::as_str);
        match e.kind {
            EventType::Message => {
                if get_str("kind") == Some("thinking") {
                    return Some(EventBody::Thinking {
                        text: get_str("text").unwrap_or_default().to_string(),
                    });
                }
                if get_str("role") == Some("assistant") {
                    return Some(EventBody::AssistantMessage {
                        text: get_str("text").unwrap_or_default().to_string(),
                        delta: get_str("delta").map(str::to_string),
                        streaming: p.get("streaming") == Some(&Value::Bool(true)),
                    });
                }
                None
            }
            EventType::ToolCall => Some(EventBody::ToolCall(ToolCallEvent {
                id: get_str("id").unwrap_or_default().to_string(),
                tool: get_str("tool").unwrap_or_default().to_string(),
                input: p.get("input").cloned().unwrap_or(Value::Null),
                status: get_str("status").map(str::to_string),
                subagent: p.get("subagent") == Some(&Value::Bool(true)),
                context_tokens: p.get("context_tokens").and_then(Value::as_i64),
                denied_by_harness: p.get("denied_by_harness") == Some(&Value::Bool(true)),
            })),
            EventType::ToolResult => {
                let links = p
                    .get("links")
                    .and_then(Value::as_array)
                    .map(|xs| {
                        xs.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(EventBody::ToolResult(ToolResultEvent {
                    id: get_str("id").unwrap_or_default().to_string(),
                    tool: get_str("tool").unwrap_or_default().to_string(),
                    is_error: p.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                    output: get_str("output").unwrap_or_default().to_string(),
                    exit_code: p.get("exit_code").and_then(Value::as_i64),
                    links,
                    subagent: p.get("subagent") == Some(&Value::Bool(true)),
                }))
            }
            EventType::Usage => Some(EventBody::Usage(UsageEvent {
                input_tokens: p.get("input_tokens").and_then(Value::as_i64).unwrap_or(0),
                output_tokens: p.get("output_tokens").and_then(Value::as_i64).unwrap_or(0),
                cached_tokens: p.get("cached_tokens").and_then(Value::as_i64),
                cache_reported_input_tokens: p
                    .get("cache_reported_input_tokens")
                    .and_then(Value::as_i64),
                cost_usd: p.get("cost_usd").and_then(Value::as_f64),
                emit_null_cost: p.get("cost_usd") == Some(&Value::Null),
                cost_source: get_str("cost_source").unwrap_or_default().to_string(),
                cost_known: p
                    .get("cost_known")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                num_turns: p.get("num_turns").and_then(Value::as_i64),
                duration_ms: p.get("duration_ms").and_then(Value::as_i64),
            })),
            EventType::Error => Some(EventBody::Error {
                message: get_str("message").unwrap_or_default().to_string(),
            }),
            EventType::Lifecycle => match get_str("state")? {
                "harness_started" => Some(EventBody::HarnessStarted {
                    harness: get_str("harness").unwrap_or_default().to_string(),
                    model: get_str("model").unwrap_or_default().to_string(),
                    session_id: get_str("session_id").unwrap_or_default().to_string(),
                }),
                "harness_notice" => Some(EventBody::HarnessNotice {
                    code: get_str("code").unwrap_or_default().to_string(),
                    message: get_str("message").unwrap_or_default().to_string(),
                }),
                "activity" => Some(EventBody::Activity {
                    phase: parse_activity_phase(get_str("phase")?)?,
                    detail: get_str("detail").map(str::to_string),
                }),
                "reply_block" => Some(EventBody::ReplyBlock {
                    kind: get_str("kind").unwrap_or_default().to_string(),
                }),
                "plan" => {
                    let steps = p
                        .get("steps")
                        .and_then(Value::as_array)
                        .map(|xs| {
                            xs.iter()
                                .filter_map(|v| v.as_object())
                                .map(|m| PlanStep {
                                    id: m
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string(),
                                    title: m
                                        .get("title")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string(),
                                    status: m
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string(),
                                    detail: m
                                        .get("detail")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string(),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(EventBody::Plan {
                        source: get_str("source").unwrap_or_default().to_string(),
                        steps,
                    })
                }
                _ => None,
            },
        }
    }
}

impl From<EventBody> for Event {
    fn from(body: EventBody) -> Event {
        body.into_event()
    }
}

fn plan_step_to_value(s: &PlanStep) -> Value {
    let mut m = Payload::new();
    m.insert("id".into(), Value::from(s.id.clone()));
    m.insert("title".into(), Value::from(s.title.clone()));
    m.insert("status".into(), Value::from(s.status.clone()));
    if !s.detail.is_empty() {
        m.insert("detail".into(), Value::from(s.detail.clone()));
    }
    Value::Object(m)
}

fn parse_activity_phase(s: &str) -> Option<ActivityPhase> {
    match s {
        "thinking" => Some(ActivityPhase::Thinking),
        "writing_reply" => Some(ActivityPhase::WritingReply),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn round_trips_every_canonical_event_variant() {
        let samples = vec![
            EventBody::AssistantMessage {
                text: "hello".into(),
                delta: Some("he".into()),
                streaming: true,
            },
            EventBody::Thinking {
                text: "reasoning".into(),
            },
            EventBody::ToolCall(ToolCallEvent {
                id: "tc-1".into(),
                tool: "Bash".into(),
                input: json!({"command": "ls"}),
                status: Some("completed".into()),
                subagent: true,
                context_tokens: Some(1200),
                denied_by_harness: true,
            }),
            EventBody::ToolResult(ToolResultEvent {
                id: "tc-1".into(),
                tool: "Bash".into(),
                is_error: false,
                output: "ok".into(),
                exit_code: Some(0),
                links: vec!["https://example.com".into()],
                subagent: false,
            }),
            EventBody::Usage(UsageEvent {
                input_tokens: 100,
                output_tokens: 20,
                cached_tokens: Some(40),
                cache_reported_input_tokens: Some(100),
                cost_usd: Some(0.05),
                emit_null_cost: false,
                cost_source: "computed".into(),
                cost_known: true,
                num_turns: Some(1),
                duration_ms: Some(420),
            }),
            EventBody::Error {
                message: "boom".into(),
            },
            EventBody::HarnessStarted {
                harness: "codex".into(),
                model: "gpt-5".into(),
                session_id: "sess-1".into(),
            },
            EventBody::HarnessNotice {
                code: "hook_trust_automation".into(),
                message: "notice".into(),
            },
            EventBody::Activity {
                phase: ActivityPhase::Thinking,
                detail: Some("Checking".into()),
            },
            EventBody::ReplyBlock {
                kind: "chart".into(),
            },
            EventBody::Plan {
                source: "set_plan".into(),
                steps: vec![PlanStep {
                    id: "1".into(),
                    title: "Run tests".into(),
                    status: "in_progress".into(),
                    detail: "cargo".into(),
                }],
            },
        ];
        for body in samples {
            let ev = Event::from(body.clone());
            assert_eq!(ev.kind, body.event_type());
            assert_eq!(ev.as_body(), Some(body));
        }
    }
}
