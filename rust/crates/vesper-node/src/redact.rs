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

    /// Adds an environment value when it can be a secret. Identity and
    /// location values (`GIT_AUTHOR_NAME`, `*_HOST`, `*_PORT`, ...) are left
    /// alone, so common words like `localhost` or an author's name aren't
    /// redacted from everything the agent prints; for a URL with userinfo
    /// only its password is a secret.
    pub(crate) fn add_env(&mut self, key: &str, value: &str) {
        if !env_key_may_be_secret(key) {
            return;
        }
        if let Some(password) = url_password(value) {
            if password.len() >= MIN_URL_PASSWORD_LEN {
                self.add(password, MIN_URL_PASSWORD_LEN);
            }
            return;
        }
        if value.contains("://") {
            // A URL without credentials (an endpoint) is not a secret.
            return;
        }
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

    /// Consume only a safe prefix. Hold back any trailing prefix of a
    /// secret, even when a shorter secret is already a complete match.
    pub(crate) fn stream(&self, pending: &mut String, delta: &str) -> String {
        pending.push_str(delta);
        let mut rest = pending.as_str();
        let mut safe = String::new();
        while !rest.is_empty() {
            let Some(pos) = rest.find(|ch| self.needles.iter().any(|n| n.starts_with(ch))) else {
                safe.push_str(rest);
                rest = "";
                break;
            };
            safe.push_str(&rest[..pos]);
            rest = &rest[pos..];
            if self
                .needles
                .iter()
                .any(|n| n.len() > rest.len() && n.starts_with(rest))
            {
                break;
            }
            if let Some(n) = self.needles.iter().find(|n| rest.starts_with(n.as_str())) {
                safe.push_str(REDACTED);
                rest = &rest[n.len()..];
            } else {
                let Some(ch) = rest.chars().next() else { break };
                safe.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
        pending.drain(..pending.len() - rest.len());
        safe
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

/// Shortest URL password treated as a secret (throwaway test-service
/// passwords such as `postgres` are not worth redacting everywhere).
const MIN_URL_PASSWORD_LEN: usize = 10;

/// Whether an environment variable named `key` can hold a secret.
pub(crate) fn env_key_may_be_secret(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    if k.starts_with("GIT_AUTHOR_") || k.starts_with("GIT_COMMITTER_") {
        return false;
    }
    const PUBLIC_SUFFIXES: &[&str] = &[
        "_HOST",
        "_HOSTNAME",
        "_PORT",
        "_USER",
        "_USERNAME",
        "_NAME",
        "_DB",
        "_DATABASE",
        "_EMAIL",
        "_DATE",
        "_ID",
        "_REGION",
        "_LOCATION",
        "_PROJECT",
        "_DIR",
        "_PATH",
        "_MODE",
        "_VERSION",
    ];
    if PUBLIC_SUFFIXES.iter().any(|s| k.ends_with(s)) {
        return false;
    }
    !matches!(
        k.as_str(),
        "LANG"
            | "TZ"
            | "TERM"
            | "HOME"
            | "USER"
            | "PATH"
            | "SHELL"
            | "PGHOST"
            | "PGPORT"
            | "PGUSER"
            | "PGDATABASE"
    )
}

/// The password in a URL's userinfo (`scheme://user:password@host`).
fn url_password(value: &str) -> Option<&str> {
    let rest = &value[value.find("://")? + 3..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let userinfo = &authority[..authority.rfind('@')?];
    let (_, password) = userinfo.split_once(':')?;
    (!password.is_empty()).then_some(password)
}

/// A [`Redactor`] over environment values that can be secrets.
pub(crate) fn redactor_for_env<'a>(
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> Redactor {
    let mut r = Redactor::default();
    for (k, v) in env {
        r.add_env(k, v);
    }
    r.finish()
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
    fn env_redaction_skips_identity_and_location_values() {
        let mut r = Redactor::default();
        r.add_env("GIT_AUTHOR_NAME", "Ada Lovelace");
        r.add_env("PGHOST", "localhost");
        r.add_env("REDIS_PORT", "6379123");
        r.add_env("API_BASE", "https://api.example.com");
        r.add_env(
            "TEST_DATABASE_URL",
            "postgres://postgres:postgres@localhost/db",
        );
        r.add_env(
            "PROD_DATABASE_URL",
            "postgres://app:s3cret-long-pass@db/app",
        );
        r.add_env("GH_TOKEN", "ghp_abcdefghij");
        let r = r.finish();
        let out = r.redact(
            "Ada Lovelace on localhost:6379123 https://api.example.com postgres s3cret-long-pass ghp_abcdefghij",
        );
        assert_eq!(
            out,
            "Ada Lovelace on localhost:6379123 https://api.example.com postgres [redacted] [redacted]"
        );
    }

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
        let content = r#"{"claudeAiOauth":{"accessToken":"fake-oauth-token-abcdefghijklmnop","scopes":"user"}}"#;
        let mut r = Redactor::default();
        r.add_file_content(content);
        let r = r.finish();
        assert_eq!(r.redact(content), REDACTED);
        let echoed = r.redact("token: fake-oauth-token-abcdefghijklmnop");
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
