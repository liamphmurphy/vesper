//! `agy -p --output-format stream-json`: one JSON object per line (`init`,
//! `step_update`, `result`), plus `AGY_ERROR: {...}` on a failed turn.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{OValue, antigravity_tool, note_images, raw_text};
use crate::agentdef::HARNESS_ANTIGRAVITY;
use crate::core::{
    ActivityPhase, ActivityTracker, Event, EventType, Parser, PriceTable, ReplyScanner, TurnResult,
    agy_vesper_tool_name, apply_computed_cost, clip, payload, usage_limit,
};
use crate::gocompat::null_default;

#[derive(Clone, Copy, Debug, Default, Deserialize)]
struct AgyUsage {
    /// Without the cache reads.
    #[serde(default, deserialize_with = "null_default")]
    input_tokens: i64,
    /// With the thinking tokens.
    #[serde(default, deserialize_with = "null_default")]
    output_tokens: i64,
    #[serde(default, deserialize_with = "null_default")]
    cache_read_tokens: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ToolError {
    #[serde(default, deserialize_with = "null_default")]
    message: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ToolInfo {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default)]
    parameters: OValue,
    #[serde(default)]
    output: OValue,
    #[serde(default)]
    error: Option<ToolError>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Subagent {
    #[serde(default, deserialize_with = "null_default")]
    type_name: String,
    #[serde(default, deserialize_with = "null_default")]
    role: String,
    #[serde(default, deserialize_with = "null_default")]
    initial_prompt: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct SubagentInfo {
    #[serde(default, deserialize_with = "null_default")]
    subagents: Vec<Subagent>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Step {
    #[serde(default, deserialize_with = "null_default")]
    conversation_id: String,
    #[serde(default, deserialize_with = "null_default")]
    step_index: i64,
    /// ACTIVE, then DONE or ERROR.
    #[serde(default, deserialize_with = "null_default")]
    state: String,
    #[serde(default, deserialize_with = "null_default")]
    step_type: String,
    #[serde(default, deserialize_with = "null_default")]
    tool_name: String,
    #[serde(default, deserialize_with = "null_default")]
    text_delta: String,
    #[serde(default, deserialize_with = "null_default")]
    thinking_delta: String,
    #[serde(default)]
    tool_info: Option<ToolInfo>,
    /// Set on each finished agent_response step: one model request.
    #[serde(default)]
    usage: Option<AgyUsage>,
    #[serde(default)]
    subagent_info: Option<SubagentInfo>,
}

/// The final result, also the shape of `--output-format json`.
#[derive(Clone, Debug, Default, Deserialize)]
struct Envelope {
    #[serde(default, deserialize_with = "null_default")]
    conversation_id: String,
    #[serde(default, deserialize_with = "null_default")]
    status: String,
    #[serde(default, deserialize_with = "null_default")]
    response: String,
    #[serde(default, deserialize_with = "null_default")]
    error: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Init {
    #[serde(default, deserialize_with = "null_default")]
    model: String,
}

#[derive(Debug, Default, Deserialize)]
struct Line {
    #[serde(default, deserialize_with = "null_default")]
    event: String,
    #[serde(default)]
    init: Option<Init>,
    #[serde(default)]
    step_update: Option<Step>,
    #[serde(default)]
    result: Option<Envelope>,
    #[serde(flatten)]
    envelope: Envelope,
}

#[derive(Deserialize)]
struct ShortError {
    #[serde(default, deserialize_with = "null_default")]
    short_error: String,
}

/// Reads one stream-json turn (Go's `agyParser`).
pub struct AgyParser {
    model: String,
    prices: PriceTable,
    res: TurnResult,
    /// agent_response text by step, until the step is done.
    text: BTreeMap<i64, String>,
    order: Vec<i64>,
    called: BTreeMap<i64, bool>,
    saw_text: bool,
    done: bool,
    /// Sums this process's requests: result.usage can't be used, as it is
    /// cumulative over a resumed conversation.
    step_usage: Option<AgyUsage>,
    /// Prompt size of the latest request.
    context: i64,
    reply: ReplyScanner,
    reply_step: i64,
    activity: ActivityTracker,
}

impl AgyParser {
    pub fn new(model: &str, prices: PriceTable) -> AgyParser {
        AgyParser {
            model: model.to_string(),
            prices,
            res: TurnResult::default(),
            text: BTreeMap::new(),
            order: Vec::new(),
            called: BTreeMap::new(),
            saw_text: false,
            done: false,
            step_usage: None,
            context: 0,
            reply: ReplyScanner::new(),
            reply_step: 0,
            activity: ActivityTracker::new(),
        }
    }

    /// The result so far, without copying it.
    pub(super) fn peek(&self) -> &TurnResult {
        &self.res
    }

    fn step(&mut self, mut s: Step) -> Vec<Event> {
        let mut out = Vec::new();
        if !s.conversation_id.is_empty() && self.res.session_id.is_empty() {
            self.res.session_id = s.conversation_id.clone();
        }
        // A step that ended carries its final tool info; DONE and ERROR both
        // end one.
        let ended = !s.state.is_empty() && s.state != "ACTIVE";
        match s.step_type.as_str() {
            "agent_response" => {
                if let (Some(u), true) = (s.usage, ended) {
                    self.add_step_usage(u);
                }
                let order = &mut self.order;
                self.text
                    .entry(s.step_index)
                    .or_insert_with(|| {
                        order.push(s.step_index);
                        String::new()
                    })
                    .push_str(&s.text_delta);
                if !ended {
                    if s.step_index != self.reply_step {
                        self.reply = ReplyScanner::new();
                        self.reply_step = s.step_index;
                        self.activity.reset_text();
                    }
                    if !s.thinking_delta.is_empty() {
                        out.extend(self.activity.thinking_delta(&s.thinking_delta));
                    }
                    if !s.text_delta.is_empty() {
                        let blocks = self.reply.feed(&s.text_delta);
                        let found = !blocks.is_empty();
                        if found {
                            self.activity.touch();
                            out.extend(blocks);
                        }
                        if !self.reply.in_fence() {
                            out.extend(self.activity.text_delta(&s.text_delta));
                        } else if !found {
                            out.extend(self.activity.heartbeat_if_due(ActivityPhase::WritingReply));
                        }
                    } else if s.thinking_delta.is_empty() {
                        out.extend(self.activity.thinking_start());
                    }
                } else {
                    self.reply = ReplyScanner::new();
                    self.activity.reset();
                    out.extend(self.flush(s.step_index));
                }
            }
            "thinking" | "thought" => {
                if !ended {
                    let delta = if s.thinking_delta.is_empty() {
                        &s.text_delta
                    } else {
                        &s.thinking_delta
                    };
                    if delta.is_empty() {
                        out.extend(self.activity.thinking_start());
                    } else {
                        let delta = delta.clone();
                        out.extend(self.activity.thinking_delta(&delta));
                    }
                } else {
                    self.activity.reset();
                }
            }
            "tool" | "subagent" => {
                let mut name = s.tool_name.clone();
                if let Some(info) = &s.tool_info
                    && !info.name.is_empty()
                {
                    name = info.name.clone();
                }
                if s.step_type == "subagent" && s.tool_info.is_none() {
                    // A subagent step reports what it was asked in
                    // subagent_info, and ends without output or error text:
                    // the model is told why.
                    let mut info = ToolInfo {
                        name: name.clone(),
                        ..ToolInfo::default()
                    };
                    if let Some(a) = s.subagent_info.as_ref().and_then(|si| si.subagents.first()) {
                        info.parameters = OValue::Object(super::OMap::from([
                            ("TypeName", OValue::from(a.type_name.as_str())),
                            ("Role", OValue::from(a.role.as_str())),
                            ("Prompt", OValue::from(a.initial_prompt.as_str())),
                        ]));
                    }
                    if s.state == "ERROR" {
                        info.error = Some(ToolError {
                            message: "the subagent did not run".into(),
                        });
                    }
                    s.tool_info = Some(info);
                }
                if name.is_empty() {
                    return out;
                }
                let id = format!("agy_step_{}", s.step_index);
                let input = s.tool_info.as_ref().and_then(|i| i.parameters.as_object());
                let (tool, canon) = antigravity_tool(&name, input);
                // Vesper's own tools read as in Codex's events.
                let tool = agy_vesper_tool_name(&tool).to_string();
                let called = self.called.get(&s.step_index).copied().unwrap_or(false);
                if !called && (s.tool_info.is_some() || ended) {
                    self.called.insert(s.step_index, true);
                    self.activity.reset();
                    self.res.usage.tool_calls += 1;
                    let input = canon.map_or(Value::Null, |m| Value::Object(m.to_serde()));
                    out.push(Event::new(
                        EventType::ToolCall,
                        payload(json!({"id": id, "tool": tool, "input": input})),
                    ));
                }
                if let (true, Some(info)) = (ended, &s.tool_info) {
                    self.activity.reset();
                    let (output, is_err) = match &info.error {
                        Some(e) => (e.message.clone(), true),
                        None => (raw_text(&info.output), false),
                    };
                    note_images(&mut self.res.images, &output);
                    out.push(Event::new(
                        EventType::ToolResult,
                        payload(json!({
                            "id": id,
                            "tool": tool,
                            "is_error": is_err,
                            "output": clip(&output, 4000),
                        })),
                    ));
                }
            }
            _ => {}
        }
        out
    }

    fn flush(&mut self, index: i64) -> Vec<Event> {
        let Some(text) = self.text.remove(&index) else {
            return Vec::new();
        };
        if text.trim().is_empty() {
            return Vec::new();
        }
        self.saw_text = true;
        note_images(&mut self.res.images, &text);
        self.res.final_text = text.clone();
        vec![Event::new(
            EventType::Message,
            payload(json!({"role": "assistant", "text": text})),
        )]
    }

    /// Counts one model request. agy's input_tokens leave out the cache reads
    /// and its output_tokens already include thinking, so Vesper's input is
    /// their sum.
    fn add_step_usage(&mut self, u: AgyUsage) {
        let total = self.step_usage.get_or_insert_with(AgyUsage::default);
        total.input_tokens += u.input_tokens;
        total.output_tokens += u.output_tokens;
        total.cache_read_tokens += u.cache_read_tokens;
        self.context = u.input_tokens + u.cache_read_tokens;
    }

    fn fail(&mut self, msg: &str) -> Vec<Event> {
        let msg = if msg.is_empty() { "agy failed" } else { msg };
        self.res.is_error = true;
        self.res.error = msg.to_string();
        self.res.usage_limited = self.res.usage_limited || usage_limit(msg);
        vec![Event::new(
            EventType::Error,
            payload(json!({"message": msg})),
        )]
    }

    fn finish(&mut self, env: Envelope) -> Vec<Event> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        let mut out = Vec::new();
        // A step that never reported DONE still carries text.
        let mut pending = self.order.clone();
        pending.sort_unstable();
        for i in pending {
            out.extend(self.flush(i));
        }
        if !env.conversation_id.is_empty() {
            self.res.session_id = env.conversation_id.clone();
        }
        if !self.saw_text && !env.response.trim().is_empty() {
            self.saw_text = true;
            self.res.final_text = env.response.clone();
            note_images(&mut self.res.images, &env.response);
            out.push(Event::new(
                EventType::Message,
                payload(json!({"role": "assistant", "text": env.response})),
            ));
        }
        // Only the steps count: result.usage also holds a resumed
        // conversation's earlier turns, and no step usage means no request
        // finished.
        if let Some(u) = self.step_usage {
            out.push(usage_event(
                &mut self.res,
                &self.model,
                &self.prices,
                u.input_tokens,
                u.output_tokens,
                u.cache_read_tokens,
                Some(self.context),
            ));
        }
        if !env.status.is_empty() && env.status != "SUCCESS" {
            let msg = if env.error.is_empty() {
                format!("agy ended with status {}", env.status)
            } else {
                env.error.clone()
            };
            out.extend(self.fail(&msg));
        }
        out
    }
}

/// Records one turn's token counts on `res` (agy's input excludes cache
/// reads, so Vesper's input is their sum), prices them, and returns the usage
/// event. `context` is set by the stream parser only.
pub(super) fn usage_event(
    res: &mut TurnResult,
    model: &str,
    prices: &PriceTable,
    input: i64,
    output: i64,
    cache_read: i64,
    context: Option<i64>,
) -> Event {
    let u = &mut res.usage;
    u.session_id = res.session_id.clone();
    u.input_tokens = input + cache_read;
    u.output_tokens = output;
    u.cached_tokens = cache_read;
    u.cache_reported_input_tokens = u.input_tokens;
    if let Some(c) = context {
        u.context_tokens = c;
    }
    let known = apply_computed_cost(model, u, prices);
    let mut p = payload(json!({
        "input_tokens": u.input_tokens,
        "output_tokens": u.output_tokens,
        "cached_tokens": u.cached_tokens,
        "cache_reported_input_tokens": u.cache_reported_input_tokens,
        "cost_source": u.cost_source,
        "cost_known": known,
    }));
    if known {
        p.insert("cost_usd".into(), Value::from(u.cost_usd));
    }
    Event::new(EventType::Usage, p)
}

impl Parser for AgyParser {
    fn line(&mut self, b: &[u8]) -> Vec<Event> {
        let text = String::from_utf8_lossy(b);
        let line = text.trim();
        // agy prints a failed turn to stderr as "AGY_ERROR: {...}" too, after
        // the result line; this reads it should the line reach the parser.
        if let Some(rest) = line.strip_prefix("AGY_ERROR:") {
            let mut msg = rest.trim().to_string();
            if let Ok(e) = serde_json::from_str::<ShortError>(&msg)
                && !e.short_error.is_empty()
            {
                msg = e.short_error;
            }
            return self.fail(&msg);
        }
        let Ok(l) = serde_json::from_slice::<Line>(b) else {
            return Vec::new();
        };
        match l.event.as_str() {
            "init" => {
                if !l.envelope.conversation_id.is_empty() {
                    self.res.session_id = l.envelope.conversation_id.clone();
                }
                let model = l
                    .init
                    .as_ref()
                    .map(|i| i.model.as_str())
                    .filter(|m| !m.is_empty())
                    .unwrap_or(&self.model)
                    .to_string();
                vec![Event::new(
                    EventType::Lifecycle,
                    payload(json!({
                        "state": "harness_started",
                        "harness": HARNESS_ANTIGRAVITY,
                        "model": model,
                        "session_id": self.res.session_id,
                    })),
                )]
            }
            "step_update" => match l.step_update {
                Some(s) => self.step(s),
                None => Vec::new(),
            },
            "result" => {
                let env = l.result.unwrap_or(l.envelope);
                self.finish(env)
            }
            _ => Vec::new(),
        }
    }

    fn result(&self) -> TurnResult {
        self.res.clone()
    }
}
