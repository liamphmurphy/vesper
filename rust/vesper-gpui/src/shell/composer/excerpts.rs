//! Removable draft excerpts travel with the draft through editing, retry and restore.
//! Only the visible quote goes into the message. Local chips are never API references.
use super::*;

pub(in crate::shell) const EXCERPT: &str = "draft-excerpt";

impl Document {
    pub(in crate::shell) fn add_excerpt(&mut self, label: &str, text: &str) -> bool {
        if self.deleted || self.archived || self.editing || self.mutating || self.session.is_none()
        {
            return false;
        }
        if self
            .options
            .context_refs
            .iter()
            .any(|r| r["kind"] == EXCERPT && r["text"] == text)
        {
            return true;
        }
        if text.trim().is_empty() || text.len() > 8192 || self.options.context_refs.len() >= 12 {
            self.notice = Some("Choose a shorter excerpt or remove a reference first.".into());
            return false;
        }
        self.options.context_refs.push(serde_json::json!({"kind":EXCERPT,"key":uuid::Uuid::new_v4().to_string(),"title":label.chars().take(100).collect::<String>(),"text":text}));
        true
    }
}

pub(in crate::shell) fn quoted_body(text: String, refs: &[Value]) -> String {
    let mut body = text;
    for excerpt in refs
        .iter()
        .filter(|r| r["kind"] == EXCERPT)
        .filter_map(|r| r["text"].as_str())
    {
        body.push('\n');
        for line in excerpt.lines() {
            body.push_str("\n> ");
            body.push_str(line);
        }
    }
    body
}

#[cfg(test)]
#[test]
fn keeps_references_separate_from_quoted_text() {
    use serde_json::json;
    let refs = [
        json!({"kind":"page","id":"123"}),
        json!({"kind":EXCERPT,"text":"Source\nDetail"}),
    ];
    assert_eq!(
        quoted_body("Why?".into(), &refs),
        "Why?\n\n> Source\n> Detail"
    );
}
