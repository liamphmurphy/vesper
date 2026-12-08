//! A turn's opening line.
//!
//! Ported from `server/internal/runner/opening.go`.

use serde_json::{Map, Value};

/// Finds a turn's opening line: the assistant's first text, kept only once a
/// tool call follows it. A turn that answers straight away has no tool call,
/// so its only text is the reply itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpeningLine {
    /// The first assistant text seen.
    pub first: String,
    /// `first`, confirmed by a later tool call.
    pub line: String,
}

impl OpeningLine {
    /// Observes one event of type `typ` with payload `p`.
    pub fn see(&mut self, typ: &str, p: &Map<String, Value>) {
        if typ == "message"
            && self.first.is_empty()
            && p.get("role").and_then(Value::as_str) == Some("assistant")
            && p.get("kind").is_none_or(Value::is_null)
        {
            if let Some(s) = p.get("text").and_then(Value::as_str) {
                self.first = s.trim().to_string();
            }
        } else if typ == "tool_call" && !self.first.is_empty() && self.line.is_empty() {
            self.line = self.first.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().expect("object").clone()
    }

    #[test]
    fn opening_line() {
        let msg = |t: &str| ("message", obj(json!({"role": "assistant", "text": t})));
        let call = || ("tool_call", obj(json!({"tool": "list_runs"})));
        type Event = (&'static str, Map<String, Value>);
        let cases: Vec<(&str, Vec<Event>, &str)> = vec![
            ("straight answer", vec![msg("Hello!")], ""),
            (
                "opening then work",
                vec![
                    msg("  Let me check.  "),
                    call(),
                    msg("Two are running."),
                    call(),
                ],
                "Let me check.",
            ),
            ("tool call first", vec![call(), msg("Done.")], ""),
            (
                "plan text skipped",
                vec![
                    (
                        "message",
                        obj(json!({"role": "assistant", "kind": "plan", "text": "plan"})),
                    ),
                    call(),
                ],
                "",
            ),
        ];
        for (name, events, want) in cases {
            let mut o = OpeningLine::default();
            for (typ, p) in &events {
                o.see(typ, p);
            }
            assert_eq!(o.line, want, "{name}");
        }
    }
}
