//! `agy -p --output-format stream-json`: one JSON object per line (`init`,
//! `step_update`, `result`), plus `AGY_ERROR: {...}` on a failed turn.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{antigravity_tool, note_images, raw_text};
use crate::agentdef::HARNESS_ANTIGRAVITY;
use crate::core::{
    ActivityPhase, ActivityTracker, Event, EventBody, Parser, PriceTable, ReplyScanner,
    ToolCallEvent, ToolResultEvent, TurnResult, UsageEvent, agy_vesper_tool_name,
    apply_computed_cost, clip, usage_limit,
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
    parameters: Value,
    #[serde(default)]
    output: Value,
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

/// Reads one stream-json turn.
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
                        info.parameters = json!({
                            "TypeName": a.type_name,
                            "Role": a.role,
                            "Prompt": a.initial_prompt,
                        });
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
                    let input = canon.map_or(Value::Null, Value::Object);
                    out.push(
                        EventBody::ToolCall(ToolCallEvent {
                            id: id.clone(),
                            tool: tool.clone(),
                            input,
                            status: None,
                            subagent: false,
                            context_tokens: None,
                            denied_by_harness: false,
                        })
                        .into(),
                    );
                }
                if let (true, Some(info)) = (ended, &s.tool_info) {
                    self.activity.reset();
                    let (output, is_err) = match &info.error {
                        Some(e) => (e.message.clone(), true),
                        None => (raw_text(&info.output), false),
                    };
                    self.res.usage.add_tool_output(&tool, output.len() as i64);
                    note_images(&mut self.res.images, &output);
                    let links = if tool == "WebSearch" && !is_err {
                        super::extract_search_urls(&output)
                    } else {
                        Vec::new()
                    };
                    out.push(
                        EventBody::ToolResult(ToolResultEvent {
                            id,
                            tool,
                            is_error: is_err,
                            output: clip(&output, 4000),
                            exit_code: None,
                            links,
                            subagent: false,
                        })
                        .into(),
                    );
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
        vec![
            EventBody::AssistantMessage {
                text,
                delta: None,
                streaming: false,
            }
            .into(),
        ]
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
        // Keep `res.usage.context_tokens` current during the turn so
        // `Parser::context_tokens()` drives the live context meter before
        // `finish()` arrives.
        if self.context > 0 {
            self.res.usage.context_tokens = self.context;
        }
    }

    fn fail(&mut self, msg: &str) -> Vec<Event> {
        let msg = if msg.is_empty() { "agy failed" } else { msg };
        self.res.is_error = true;
        self.res.error = msg.to_string();
        self.res.usage_limited = self.res.usage_limited || usage_limit(msg);
        vec![
            EventBody::Error {
                message: msg.to_string(),
            }
            .into(),
        ]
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
            out.push(
                EventBody::AssistantMessage {
                    text: env.response,
                    delta: None,
                    streaming: false,
                }
                .into(),
            );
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
    EventBody::Usage(UsageEvent {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_tokens: Some(u.cached_tokens),
        cache_reported_input_tokens: Some(u.cache_reported_input_tokens),
        cost_usd: known.then_some(u.cost_usd),
        emit_null_cost: false,
        cost_source: u.cost_source.clone(),
        cost_known: known,
        num_turns: None,
        duration_ms: None,
    })
    .into()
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
                vec![
                    EventBody::HarnessStarted {
                        harness: HARNESS_ANTIGRAVITY.into(),
                        model,
                        session_id: self.res.session_id.clone(),
                    }
                    .into(),
                ]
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

    fn context_tokens(&self) -> i64 {
        self.res.usage.context_tokens
    }
}
