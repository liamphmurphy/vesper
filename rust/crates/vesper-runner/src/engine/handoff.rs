//! The recent-activity tail a fresh session on another harness picks up.
//! Port of `server/internal/runner/handoff.go`.

use std::collections::{HashMap, VecDeque};

use serde_json::Value;
use sqlx::PgExecutor;
use uuid::Uuid;

use crate::store::runs as qs;

/// Entries kept.
const HANDOFF_TAIL_EVENTS: usize = 15;
/// Bytes of a command per entry.
const HANDOFF_COMMAND_MAX: usize = 200;
/// Bytes of an output per entry.
const HANDOFF_OUTPUT_MAX: usize = 300;

/// Renders the last few things a run did, one line each: a tool call with
/// the start of its output, an assistant message, an error or an approval.
/// Events have already passed through secret redaction.
pub async fn handoff_transcript<'c, E>(db: E, run_id: Uuid) -> sqlx::Result<String>
where
    E: PgExecutor<'c> + Copy,
{
    // Each entry is an index into `lines`; tool calls are found again by id
    // when their result arrives.
    let mut lines: Vec<String> = Vec::new();
    let mut recent: VecDeque<usize> = VecDeque::new();
    let mut calls: HashMap<String, usize> = HashMap::new();
    let mut add = |lines: &mut Vec<String>, line: String| {
        lines.push(line);
        recent.push_back(lines.len() - 1);
        if recent.len() > HANDOFF_TAIL_EVENTS {
            recent.pop_front();
        }
        lines.len() - 1
    };
    let mut seq = 0i64;
    loop {
        let events = qs::list_run_events(db, run_id, seq).await?;
        for event in &events {
            seq = event.seq;
            let Value::Object(p) = &event.payload else {
                continue;
            };
            let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            match event.r#type.as_str() {
                "message" => {
                    // Thinking is one harness's private scratch work.
                    if p.get("kind").and_then(Value::as_str) == Some("thinking")
                        || text("text").is_empty()
                    {
                        continue;
                    }
                    let role = match text("role") {
                        r if r.is_empty() => "assistant".to_string(),
                        r => r,
                    };
                    add(
                        &mut lines,
                        format!("{role}: {}", one_line(&text("text"), HANDOFF_OUTPUT_MAX)),
                    );
                }
                "tool_call" => {
                    let input = tool_input(p.get("input"));
                    let i = add(
                        &mut lines,
                        format!(
                            "tool {}: {}",
                            text("tool"),
                            one_line(&input, HANDOFF_COMMAND_MAX)
                        ),
                    );
                    let id = text("id");
                    if !id.is_empty() {
                        calls.insert(id, i);
                    }
                }
                "tool_result" => {
                    let mut out = one_line(&text("output"), HANDOFF_OUTPUT_MAX);
                    if text("output").is_empty() {
                        out = "(no output)".into();
                    }
                    if p.get("is_error") == Some(&Value::Bool(true)) {
                        out = format!("error: {out}");
                    }
                    match calls.remove(&text("id")) {
                        Some(i) => lines[i].push_str(&format!(" → {out}")),
                        None => {
                            add(&mut lines, format!("tool {} result → {out}", text("tool")));
                        }
                    }
                }
                "error" => {
                    add(
                        &mut lines,
                        format!("error: {}", one_line(&text("message"), HANDOFF_OUTPUT_MAX)),
                    );
                }
                // Startup metadata and usage aren't conversation history.
                "lifecycle" if p.get("trigger").and_then(Value::as_str) == Some("approval") => {
                    add(
                        &mut lines,
                        format!(
                            "resumed after an approval: {}",
                            one_line(&text("message"), HANDOFF_OUTPUT_MAX)
                        ),
                    );
                }
                _ => {}
            }
        }
        if events.len() < 1000 {
            break;
        }
    }
    Ok(recent
        .iter()
        .map(|&i| format!("- {}", lines[i]))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The part of a tool call's input worth showing: the shell command when
/// there is one, otherwise the input as JSON.
pub fn tool_input(input: Option<&Value>) -> String {
    match input {
        None | Some(Value::Null) => String::new(),
        Some(Value::Object(m)) if m.get("command").is_some_and(Value::is_string) => m
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        Some(v) => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// Collapses whitespace and clips `s` to at most `limit` bytes on a
/// character boundary.
pub fn one_line(s: &str, limit: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.len() <= limit {
        return s;
    }
    let mut cut = limit;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn one_line_collapses_and_clips_on_a_boundary() {
        assert_eq!(one_line("a \n b\t c", 10), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc…");
        assert_eq!(one_line("aé", 2), "a…");
    }

    #[test]
    fn tool_input_prefers_the_command() {
        assert_eq!(tool_input(Some(&json!({"command": "ls -la"}))), "ls -la");
        assert_eq!(tool_input(Some(&json!({"path": "x"}))), r#"{"path":"x"}"#);
        assert_eq!(tool_input(None), "");
    }
}
