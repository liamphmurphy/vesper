//! Secret redaction applied once to everything read back from an agent
//! process (stdout lines, stderr, error strings) before it is streamed,
//! stored, or uploaded as a transcript.

/// Replacement text for a redacted value.
pub(crate) const REDACTED: &str = "[redacted]";

/// Shortest env/token value treated as a secret.
const MIN_TOKEN_LEN: usize = 6;

/// Shortest whole credential-file content treated as a secret.
const MIN_FILE_LEN: usize = 8;

/// Shortest JSON string leaf of a credential file treated as a secret.
const MIN_FILE_LEAF_LEN: usize = 16;

/// A set of secret values, each also matched in its JSON-escaped form.
#[derive(Debug, Clone, Default)]
pub(crate) struct Redactor {
    /// Longest first, so a secret containing another is replaced whole.
    needles: Vec<String>,
}

impl Redactor {
    fn add(&mut self, value: &str, min_len: usize) {
        if value.len() < min_len || value.trim().is_empty() {
            return;
        }
        self.needles.push(value.to_string());
        // The form it takes inside a JSON string (`"`, `\`, newlines escaped).
        if let Ok(quoted) = serde_json::to_string(value) {
            let escaped = &quoted[1..quoted.len() - 1];
            if escaped != value {
                self.needles.push(escaped.to_string());
            }
        }
    }

    /// Adds an env value, token, or other short secret.
    pub(crate) fn add_token(&mut self, value: &str) {
        self.add(value, MIN_TOKEN_LEN);
    }

    /// Adds a credential file's content: the whole value, and when it is
    /// JSON, each long string leaf (an access token echoed alone).
    pub(crate) fn add_file_content(&mut self, content: &str) {
        self.add(content, MIN_FILE_LEN);
        let trimmed = content.trim();
        if trimmed != content {
            self.add(trimmed, MIN_FILE_LEN);
        }
        if let Ok(doc) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let mut leaves = Vec::new();
            collect_string_leaves(&doc, &mut leaves);
            for leaf in leaves {
                self.add(&leaf, MIN_FILE_LEAF_LEN);
            }
        }
    }

    /// Freezes the needle order (call after the last `add_*`).
    pub(crate) fn finish(mut self) -> Self {
        let mut needles = std::mem::take(&mut self.needles);
        needles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        needles.dedup();
        self.needles = needles;
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    /// `text` with every secret replaced by [`REDACTED`].
    pub(crate) fn redact(&self, text: &str) -> String {
        if !self.needles.iter().any(|n| text.contains(n.as_str())) {
            return text.to_string();
        }
        let mut out = text.to_string();
        for n in &self.needles {
            if out.contains(n.as_str()) {
                out = out.replace(n.as_str(), REDACTED);
            }
        }
        out
    }
}

fn collect_string_leaves(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(items) => {
            for item in items {
                collect_string_leaves(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_string_leaves(item, out);
            }
        }
        _ => {}
    }
}

impl Drop for Redactor {
    fn drop(&mut self) {
        for mut n in self.needles.drain(..) {
            crate::credentials::zeroize_string(&mut n);
        }
    }
}

/// A [`Redactor`] over plain token values (each also JSON-escaped).
pub(crate) fn redactor_for_tokens<'a>(values: impl IntoIterator<Item = &'a String>) -> Redactor {
    let mut r = Redactor::default();
    for v in values {
        r.add_token(v);
    }
    r.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_raw_and_json_escaped_forms() {
        let mut r = Redactor::default();
        r.add_token("pa\"ss\\word-123");
        let r = r.finish();
        let line = serde_json::json!({"output": "got pa\"ss\\word-123 here"}).to_string();
        let out = r.redact(&line);
        assert!(!out.contains("word-123"), "{out}");
        assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok());
        assert_eq!(r.redact("x pa\"ss\\word-123 y"), "x [redacted] y");
    }

    #[test]
    fn file_contents_and_their_json_leaves_are_redacted() {
        let content =
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-abcdefghijklmnop","scopes":"user"}}"#;
        let mut r = Redactor::default();
        r.add_file_content(content);
        let r = r.finish();
        assert_eq!(r.redact(content), REDACTED);
        let echoed = r.redact("token: sk-ant-oat01-abcdefghijklmnop");
        assert_eq!(echoed, "token: [redacted]");
        // Short leaves are not treated as secrets.
        assert_eq!(r.redact("user"), "user");
    }

    #[test]
    fn short_values_are_ignored() {
        let r = redactor_for_tokens(&["abc".to_string(), "abcdef".to_string()]);
        assert_eq!(r.redact("abc abcdef"), "abc [redacted]");
    }
}
