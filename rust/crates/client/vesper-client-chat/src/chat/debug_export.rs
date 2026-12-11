//! Debug transcript export: the chat's messages interleaved, in time order, with every run event
//! behind them (thinking, narration, tool calls and results, usage, errors, lifecycle), each
//! stamped with its offset from the message before it. Built for experimentation and bug reports,
//! so nothing is truncated or folded away.

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::followup::CcChatMessageRole;
use vesper_client_store::turn_activity::timing::parse_rfc3339;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatDebugMessageInput {
    pub seq: i64,
    pub role: CcChatMessageRole,
    pub speaker: String,
    pub created_at: String,
    pub body_md: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub run_id: Option<String>,
    pub turn_seq: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub attachment_filenames: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDebugEventInput {
    pub run_id: String,
    pub seq: i64,
    pub event_type: String,
    pub at: String,
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatDebugExportInput {
    pub title: String,
    pub chat_id: String,
    pub persona_name: String,
    pub space_name: Option<String>,
    pub harness: String,
    pub model: String,
    pub exported_at: String,
    pub messages: Vec<CcChatDebugMessageInput>,
    pub events: Vec<CcChatDebugEventInput>,
    /// Runs whose events could not be loaded; called out at the top so a partial export is never
    /// mistaken for a complete one.
    pub incomplete_run_ids: Vec<String>,
}

struct TimedEvent<'a> {
    event: &'a CcChatDebugEventInput,
    epoch: f64,
    payload: Map<String, Value>,
}

#[uniffi::export]
pub fn cc_chat_export_debug_markdown(doc: CcChatDebugExportInput) -> String {
    let mut messages: Vec<&CcChatDebugMessageInput> = doc.messages.iter().collect();
    messages.sort_by_key(|m| m.seq);

    let mut events: Vec<TimedEvent> = doc
        .events
        .iter()
        .filter_map(|e| {
            let payload = match serde_json::from_str::<Value>(&e.payload_json) {
                Ok(Value::Object(map)) => map,
                _ => Map::new(),
            };
            // Streaming deltas are partial copies of the final message event.
            if e.event_type == "message" && payload.get("streaming") == Some(&Value::Bool(true)) {
                return None;
            }
            Some(TimedEvent {
                event: e,
                epoch: parse_rfc3339(&e.at).unwrap_or(0.0),
                payload,
            })
        })
        .collect();
    events.sort_by(|a, b| {
        a.epoch
            .total_cmp(&b.epoch)
            .then_with(|| a.event.run_id.cmp(&b.event.run_id))
            .then_with(|| a.event.seq.cmp(&b.event.seq))
    });

    let mut out: Vec<String> = Vec::new();
    write_header(&doc, &messages, &events, &mut out);

    let mut calls: HashMap<(String, String), (f64, String)> = HashMap::new();
    let mut next_event = 0usize;
    let mut prev_message_epoch: Option<f64> = None;

    for (idx, msg) in messages.iter().enumerate() {
        let epoch = parse_rfc3339(&msg.created_at);
        // Events that happened before this message (and after the previous one) are the work
        // that led to it, so they print right above it.
        let until = epoch.unwrap_or(f64::INFINITY);
        let start = next_event;
        while next_event < events.len() && events[next_event].epoch <= until {
            next_event += 1;
        }
        if next_event > start {
            write_activity(
                &events[start..next_event],
                prev_message_epoch,
                &mut calls,
                &mut out,
            );
        }
        let prev_user_epoch = messages[..idx]
            .iter()
            .rev()
            .find(|m| m.role == CcChatMessageRole::User)
            .and_then(|m| parse_rfc3339(&m.created_at));
        write_message(msg, epoch, prev_user_epoch, &mut out);
        if epoch.is_some() {
            prev_message_epoch = epoch;
        }
    }
    if next_event < events.len() {
        write_activity(
            &events[next_event..],
            prev_message_epoch,
            &mut calls,
            &mut out,
        );
    }

    format!("{}\n", out.join("\n").trim_end())
}

fn write_header(
    doc: &CcChatDebugExportInput,
    messages: &[&CcChatDebugMessageInput],
    events: &[TimedEvent],
    out: &mut Vec<String>,
) {
    out.push(format!("# {} — debug transcript", doc.title));
    out.push(String::new());

    let mut run_ids: Vec<&str> = Vec::new();
    for e in events {
        if !run_ids.contains(&e.event.run_id.as_str()) {
            run_ids.push(&e.event.run_id);
        }
    }
    let tool_calls = events
        .iter()
        .filter(|e| e.event.event_type == "tool_call")
        .count();
    let failed_results = events
        .iter()
        .filter(|e| {
            e.event.event_type == "tool_result"
                && e.payload.get("is_error").and_then(Value::as_bool) == Some(true)
        })
        .count();
    let thinking = events
        .iter()
        .filter(|e| e.event.event_type == "message" && str_field(&e.payload, "kind") == "thinking")
        .count();
    let errors = events
        .iter()
        .filter(|e| e.event.event_type == "error")
        .count();
    let input_tokens: i64 = messages.iter().filter_map(|m| m.input_tokens).sum();
    let output_tokens: i64 = messages.iter().filter_map(|m| m.output_tokens).sum();
    let cost: f64 = messages.iter().filter_map(|m| m.cost_usd).sum();

    let mut rows: Vec<(&str, String)> = vec![
        ("Chat", code(&doc.chat_id)),
        ("Persona", doc.persona_name.clone()),
    ];
    if let Some(space) = doc.space_name.as_deref().filter(|s| !s.is_empty()) {
        rows.push(("Space", space.to_string()));
    }
    rows.push(("Harness", code_or_dash(&doc.harness)));
    rows.push(("Model", code_or_dash(&doc.model)));
    rows.push(("Exported", code(&doc.exported_at)));
    rows.push(("Messages", messages.len().to_string()));
    rows.push((
        "Runs",
        if run_ids.is_empty() {
            "0".to_string()
        } else {
            run_ids
                .iter()
                .map(|r| code(r))
                .collect::<Vec<_>>()
                .join(", ")
        },
    ));
    rows.push(("Events", events.len().to_string()));
    rows.push((
        "Tool calls",
        format!("{tool_calls} ({failed_results} failed)"),
    ));
    rows.push(("Thinking blocks", thinking.to_string()));
    rows.push(("Errors", errors.to_string()));
    rows.push((
        "Tokens",
        format!(
            "{} in / {} out",
            group_digits(input_tokens),
            group_digits(output_tokens)
        ),
    ));
    rows.push(("Cost", format!("${cost:.4}")));
    if let (Some(first), Some(last)) = (
        messages.first().and_then(|m| parse_rfc3339(&m.created_at)),
        messages.last().and_then(|m| parse_rfc3339(&m.created_at)),
    ) {
        rows.push(("Span", fmt_duration(last - first)));
    }

    out.push("| | |".into());
    out.push("|---|---|".into());
    for (k, v) in rows {
        out.push(format!("| {k} | {} |", v.replace('|', "\\|")));
    }
    out.push(String::new());

    if !doc.incomplete_run_ids.is_empty() {
        out.push(format!(
            "> **Incomplete:** events for {} could not be loaded; their activity is missing below.",
            doc.incomplete_run_ids
                .iter()
                .map(|r| code(r))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        out.push(String::new());
    }
    out.push(
        "*Activity offsets (`+1.2s`) are measured from the message above them; clock times are UTC.*"
            .into(),
    );
    out.push(String::new());
    out.push("---".into());
    out.push(String::new());
}

fn write_message(
    msg: &CcChatDebugMessageInput,
    epoch: Option<f64>,
    prev_user_epoch: Option<f64>,
    out: &mut Vec<String>,
) {
    out.push(format!("## #{} · {}", msg.seq, msg.speaker));
    out.push(String::new());

    let mut meta: Vec<String> = vec![code(&msg.created_at)];
    if msg.role == CcChatMessageRole::Assistant {
        if let (Some(at), Some(prompt)) = (epoch, prev_user_epoch) {
            meta.push(format!(
                "replied {} after the prompt",
                fmt_duration(at - prompt)
            ));
        }
        if let Some(model) = msg.model.as_deref().filter(|s| !s.is_empty()) {
            meta.push(format!("model {}", code(model)));
        }
        if let Some(harness) = msg.harness.as_deref().filter(|s| !s.is_empty()) {
            meta.push(format!("harness {}", code(harness)));
        }
        if let Some(effort) = msg.effort.as_deref().filter(|s| !s.is_empty()) {
            meta.push(format!("effort {effort}"));
        }
        if let (Some(i), Some(o)) = (msg.input_tokens, msg.output_tokens) {
            let mut tokens = format!("{} in / {} out", group_digits(i), group_digits(o));
            if let Some(c) = msg.cached_input_tokens.filter(|c| *c > 0) {
                tokens.push_str(&format!(" ({} cached)", group_digits(c)));
            }
            meta.push(tokens);
        }
        if let Some(cost) = msg.cost_usd {
            meta.push(format!("${cost:.4}"));
        }
    }
    if let Some(turn) = msg.turn_seq {
        meta.push(format!("turn {turn}"));
    }
    if let Some(run) = msg.run_id.as_deref().filter(|s| !s.is_empty()) {
        meta.push(format!("run {}", code(run)));
    }
    out.push(format!("*{}*", meta.join(" · ")));
    out.push(String::new());

    let body = msg.body_md.trim();
    if !body.is_empty() {
        out.push(body.to_string());
        out.push(String::new());
    }
    if !msg.attachment_filenames.is_empty() {
        out.push(format!(
            "*Attachments: {}*",
            msg.attachment_filenames.join(", ")
        ));
        out.push(String::new());
    }
}

fn write_activity(
    events: &[TimedEvent],
    base_epoch: Option<f64>,
    calls: &mut HashMap<(String, String), (f64, String)>,
    out: &mut Vec<String>,
) {
    let base = base_epoch.unwrap_or_else(|| events.first().map_or(0.0, |e| e.epoch));
    let span = events.last().map_or(0.0, |e| e.epoch) - base;
    out.push(format!(
        "### Activity · {} {} · {}",
        events.len(),
        if events.len() == 1 { "event" } else { "events" },
        fmt_duration(span.max(0.0))
    ));
    out.push(String::new());

    let mut current_run: Option<&str> = None;
    for e in events {
        if current_run != Some(e.event.run_id.as_str()) {
            current_run = Some(&e.event.run_id);
            out.push(format!("*Run {}*", code(&e.event.run_id)));
            out.push(String::new());
        }
        write_event(e, base, calls, out);
    }
}

fn write_event(
    e: &TimedEvent,
    base: f64,
    calls: &mut HashMap<(String, String), (f64, String)>,
    out: &mut Vec<String>,
) {
    let p = &e.payload;
    let stamp = format!(
        "`+{}` `{}` `#{}`",
        fmt_duration((e.epoch - base).max(0.0)),
        clock_time(&e.event.at),
        e.event.seq
    );
    let who = subagent_label(p);

    match e.event.event_type.as_str() {
        "message" => {
            let text = str_field(p, "text").trim();
            let label = if str_field(p, "kind") == "thinking" {
                "Thinking"
            } else if str_field(p, "role") == "assistant" {
                "Assistant text"
            } else {
                "Message"
            };
            out.push(format!("{stamp} {who}**{label}**"));
            out.push(String::new());
            if !text.is_empty() {
                out.push(blockquote(text));
                out.push(String::new());
            }
        }
        "tool_call" => {
            let id = str_field(p, "id");
            let tool = str_field(p, "tool");
            if !id.is_empty() {
                calls.insert(
                    (e.event.run_id.clone(), id.to_string()),
                    (e.epoch, tool.to_string()),
                );
            }
            let mut line = format!("{stamp} {who}**Tool call** {}", code(tool));
            if !id.is_empty() {
                line.push_str(&format!(" · id {}", code(id)));
            }
            if let Some(status) = p.get("status").and_then(Value::as_str) {
                line.push_str(&format!(" · status {status}"));
            }
            if let Some(ctx) = p.get("context_tokens").and_then(Value::as_i64) {
                line.push_str(&format!(" · context {} tokens", group_digits(ctx)));
            }
            if p.get("denied_by_harness").and_then(Value::as_bool) == Some(true) {
                line.push_str(" · **denied by harness**");
            }
            out.push(line);
            out.push(String::new());
            let input = p.get("input").cloned().unwrap_or(Value::Null);
            out.push(fenced(&pretty_json(&input), "json"));
            out.push(String::new());
        }
        "tool_result" => {
            let id = str_field(p, "id");
            let failed = p.get("is_error").and_then(Value::as_bool) == Some(true);
            let started = calls.get(&(e.event.run_id.clone(), id.to_string()));
            let tool = match str_field(p, "tool") {
                "" => started.map(|(_, t)| t.as_str()).unwrap_or(""),
                t => t,
            };
            let mut line = format!(
                "{stamp} {who}**Tool result** {} {}",
                code_or_dash(tool),
                if failed { "✗ error" } else { "✓" }
            );
            if let Some((at, _)) = started {
                line.push_str(&format!(
                    " · took {}",
                    fmt_duration((e.epoch - at).max(0.0))
                ));
            }
            if let Some(exit) = p.get("exit_code").and_then(Value::as_i64) {
                line.push_str(&format!(" · exit {exit}"));
            }
            out.push(line);
            out.push(String::new());
            let output = str_field(p, "output");
            if output.is_empty() {
                out.push("*(no output)*".into());
            } else {
                out.push(fenced(output, ""));
            }
            out.push(String::new());
            if let Some(links) = p.get("links").and_then(Value::as_array)
                && !links.is_empty()
            {
                let links: Vec<&str> = links.iter().filter_map(Value::as_str).collect();
                out.push(format!("Links: {}", links.join(", ")));
                out.push(String::new());
            }
        }
        "usage" => {
            let mut parts: Vec<String> = Vec::new();
            for (key, label) in [
                ("input_tokens", "in"),
                ("output_tokens", "out"),
                ("cached_tokens", "cached"),
            ] {
                if let Some(n) = p.get(key).and_then(Value::as_i64) {
                    parts.push(format!("{} {label}", group_digits(n)));
                }
            }
            if let Some(cost) = p.get("cost_usd").and_then(Value::as_f64) {
                parts.push(format!("${cost:.4}"));
            }
            if let Some(ms) = p.get("duration_ms").and_then(Value::as_i64) {
                parts.push(format!("harness {}", fmt_duration(ms as f64 / 1000.0)));
            }
            if let Some(turns) = p.get("num_turns").and_then(Value::as_i64) {
                parts.push(format!("{turns} model turns"));
            }
            out.push(format!("{stamp} {who}**Usage** {}", parts.join(" · ")));
            out.push(String::new());
        }
        "error" => {
            out.push(format!("{stamp} {who}**Error**"));
            out.push(String::new());
            let message = str_field(p, "message");
            out.push(fenced(
                if message.is_empty() {
                    &e.event.payload_json
                } else {
                    message
                },
                "",
            ));
            out.push(String::new());
        }
        other => {
            let state = str_field(p, "state");
            let label = match (other, state) {
                ("lifecycle", "") => "Lifecycle".to_string(),
                ("lifecycle", s) => format!("Lifecycle {}", code(s)),
                (t, _) => format!("{} event", capitalize(t)),
            };
            let mut rest = p.clone();
            rest.remove("state");
            rest.remove("subagent");
            let detail = if rest.is_empty() {
                String::new()
            } else {
                format!(" {}", code(&Value::Object(rest).to_string()))
            };
            out.push(format!("{stamp} {who}**{label}**{detail}"));
            out.push(String::new());
        }
    }
}

fn subagent_label(p: &Map<String, Value>) -> String {
    if p.get("subagent").and_then(Value::as_bool) != Some(true) {
        return String::new();
    }
    let name = [
        str_field(p, "subagent_role"),
        str_field(p, "subagent_type"),
        str_field(p, "subagent_id"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or("subagent");
    format!("↳ *{name}* · ")
}

fn str_field<'a>(p: &'a Map<String, Value>, key: &str) -> &'a str {
    p.get(key).and_then(Value::as_str).unwrap_or("")
}

fn pretty_json(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Inline code span that stays valid when the text itself contains backticks.
fn code(s: &str) -> String {
    let ticks = "`".repeat(longest_backtick_run(s) + 1);
    if s.starts_with('`') || s.ends_with('`') {
        format!("{ticks} {s} {ticks}")
    } else {
        format!("{ticks}{s}{ticks}")
    }
}

fn code_or_dash(s: &str) -> String {
    if s.is_empty() { "–".into() } else { code(s) }
}

/// Fenced block whose fence is longer than any backtick run inside, so tool output containing
/// Markdown code blocks can't close it early.
fn fenced(content: &str, lang: &str) -> String {
    let fence = "`".repeat((longest_backtick_run(content) + 1).max(3));
    format!("{fence}{lang}\n{}\n{fence}", content.trim_end_matches('\n'))
}

fn blockquote(text: &str) -> String {
    text.lines()
        .map(|l| {
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn longest_backtick_run(s: &str) -> usize {
    let mut best = 0;
    let mut run = 0;
    for c in s.chars() {
        if c == '`' {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

/// `HH:MM:SS.fff` from an RFC 3339 timestamp, or the raw string when it isn't one.
fn clock_time(at: &str) -> String {
    let Some(time) = at.get(11..) else {
        return at.to_string();
    };
    let end = time.find(['Z', 'z', '+', '-']).unwrap_or(time.len());
    let (clock, _) = time.split_at(end);
    match clock.split_once('.') {
        Some((hms, frac)) => format!("{hms}.{}", frac.chars().take(3).collect::<String>()),
        None => clock.to_string(),
    }
}

fn fmt_duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "?".into();
    }
    if secs < 60.0 {
        return format!("{secs:.1}s");
    }
    let total = secs.round() as i64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else {
        format!("{m}m {s:02}s")
    }
}

fn group_digits(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    if n < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(seq: i64, role: CcChatMessageRole, at: &str, body: &str) -> CcChatDebugMessageInput {
        CcChatDebugMessageInput {
            seq,
            role,
            speaker: match role {
                CcChatMessageRole::User => "You".into(),
                _ => "Judy".into(),
            },
            created_at: at.into(),
            body_md: body.into(),
            harness: None,
            model: None,
            effort: None,
            run_id: None,
            turn_seq: None,
            input_tokens: None,
            output_tokens: None,
            cached_input_tokens: None,
            cost_usd: None,
            attachment_filenames: vec![],
        }
    }

    fn ev(seq: i64, ty: &str, at: &str, payload: Value) -> CcChatDebugEventInput {
        CcChatDebugEventInput {
            run_id: "run-1".into(),
            seq,
            event_type: ty.into(),
            at: at.into(),
            payload_json: payload.to_string(),
        }
    }

    fn doc(
        messages: Vec<CcChatDebugMessageInput>,
        events: Vec<CcChatDebugEventInput>,
    ) -> CcChatDebugExportInput {
        CcChatDebugExportInput {
            title: "Bug hunt".into(),
            chat_id: "chat-1".into(),
            persona_name: "Judy".into(),
            space_name: None,
            harness: "claude".into(),
            model: "opus".into(),
            exported_at: "2026-12-11T12:00:00Z".into(),
            messages,
            events,
            incomplete_run_ids: vec![],
        }
    }

    #[test]
    fn interleaves_events_between_prompt_and_reply_with_timing() {
        let mut reply = msg(
            2,
            CcChatMessageRole::Assistant,
            "2026-12-11T10:01:30Z",
            "Fixed it.",
        );
        reply.model = Some("opus".into());
        reply.input_tokens = Some(12_345);
        reply.output_tokens = Some(678);
        reply.cost_usd = Some(0.25);
        let md = cc_chat_export_debug_markdown(doc(
            vec![
                reply,
                msg(
                    1,
                    CcChatMessageRole::User,
                    "2026-12-11T10:00:00Z",
                    "Why is it broken?",
                ),
            ],
            vec![
                ev(
                    3,
                    "tool_result",
                    "2026-12-11T10:00:07.500Z",
                    serde_json::json!({"id": "t1", "output": "fn main() {}", "exit_code": 0}),
                ),
                ev(
                    1,
                    "message",
                    "2026-12-11T10:00:02Z",
                    serde_json::json!({"kind": "thinking", "text": "Check main.rs first."}),
                ),
                ev(
                    2,
                    "tool_call",
                    "2026-12-11T10:00:05Z",
                    serde_json::json!({"id": "t1", "tool": "Read", "input": {"file_path": "main.rs"}}),
                ),
                ev(
                    4,
                    "message",
                    "2026-12-11T10:00:08Z",
                    serde_json::json!({"role": "assistant", "text": "partial", "streaming": true}),
                ),
            ],
        ));

        let prompt = md.find("## #1 · You").expect("prompt heading");
        let thinking = md.find("**Thinking**").expect("thinking");
        let call = md.find("**Tool call** `Read`").expect("tool call");
        let result = md
            .find("**Tool result** `Read` ✓ · took 2.5s · exit 0")
            .expect("result");
        let reply = md.find("## #2 · Judy").expect("reply heading");
        assert!(prompt < thinking && thinking < call && call < result && result < reply);
        assert!(md.contains("`+2.0s` `10:00:02` `#1`"));
        assert!(md.contains("> Check main.rs first."));
        assert!(md.contains("\"file_path\": \"main.rs\""));
        assert!(md.contains("replied 1m 30s after the prompt"));
        assert!(md.contains("12,345 in / 678 out"));
        assert!(md.contains("| Tool calls | 1 (0 failed) |"));
        assert!(!md.contains("partial"), "streaming deltas are skipped");
    }

    #[test]
    fn fences_survive_backticks_and_flag_failures_and_missing_runs() {
        let mut d = doc(
            vec![msg(
                1,
                CcChatMessageRole::User,
                "2026-12-11T10:00:00Z",
                "go",
            )],
            vec![
                ev(
                    1,
                    "tool_call",
                    "2026-12-11T10:00:01Z",
                    serde_json::json!({"id": "t1", "tool": "Bash", "input": {"command": "cat README.md"}, "subagent": true, "subagent_role": "Explorer"}),
                ),
                ev(
                    2,
                    "tool_result",
                    "2026-12-11T10:00:02Z",
                    serde_json::json!({"id": "t1", "is_error": true, "output": "```rust\nboom\n```"}),
                ),
                ev(
                    3,
                    "lifecycle",
                    "2026-12-11T10:00:03Z",
                    serde_json::json!({"state": "activity", "phase": "thinking"}),
                ),
            ],
        );
        d.incomplete_run_ids = vec!["run-2".into()];
        let md = cc_chat_export_debug_markdown(d);
        assert!(md.contains("````\n```rust\nboom\n```\n````"));
        assert!(md.contains("↳ *Explorer* · **Tool call** `Bash`"));
        assert!(md.contains("**Tool result** `Bash` ✗ error · took 1.0s"));
        assert!(md.contains("| Tool calls | 1 (1 failed) |"));
        assert!(md.contains("**Lifecycle `activity`** `{\"phase\":\"thinking\"}`"));
        assert!(md.contains("> **Incomplete:** events for `run-2`"));
        // Events after the last message still print.
        assert!(md.find("### Activity").unwrap() > md.find("## #1 · You").unwrap());
    }

    #[test]
    fn formats_durations_digits_and_clock() {
        assert_eq!(fmt_duration(2.04), "2.0s");
        assert_eq!(fmt_duration(92.0), "1m 32s");
        assert_eq!(fmt_duration(3725.0), "1h 02m 05s");
        assert_eq!(group_digits(1_234_567), "1,234,567");
        assert_eq!(group_digits(-12), "-12");
        assert_eq!(clock_time("2026-12-11T10:00:02.123456Z"), "10:00:02.123");
        assert_eq!(clock_time("2026-12-11T10:00:02+00:00"), "10:00:02");
        assert_eq!(code("a`b"), "``a`b``");
    }
}
