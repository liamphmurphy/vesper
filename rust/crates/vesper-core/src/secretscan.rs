//! Credential detection, ported from `server/internal/memory/secrets.go`
//! (`DetectSecret`). It lives here, not in a memory crate, because personas
//! (custom instructions, repository URLs) need it before the memory domain is
//! ported.
//!
//! The patterns are Go RE2 expressions translated to the `regex` crate's
//! dialect: Go's `\b` and `\s` are ASCII-only, so they are written as
//! `(?-u:\b)` and the explicit class `[\t\n\f\r ]` to match the same text.

use std::sync::LazyLock;

use regex::Regex;

/// Go's `secretWords`.
const SECRET_WORDS: &str = r"(password|passwd|pwd|passphrase|secret|api[_-]?key|access[_-]?key|auth[_-]?token|client[_-]?secret|private[_-]?key|token)";

// The patterns are literals; a failure to compile is a programming error that
// every test would catch.
#[allow(clippy::expect_used)]
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static secretscan regex")
}

/// Credentials that must never be written to memory. They err on the side of
/// refusing: a false positive costs the assistant a rephrase, a false
/// negative leaks a credential into a store the person may export.
static SECRET_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("private key", re(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")),
        (
            "AWS access key",
            re(r"(?-u:\b)(AKIA|ASIA)[0-9A-Z]{16}(?-u:\b)"),
        ),
        (
            "GitHub token",
            re(r"(?-u:\b)(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})(?-u:\b)"),
        ),
        (
            "GitLab token",
            re(r"(?-u:\b)glpat-[A-Za-z0-9_-]{20,}(?-u:\b)"),
        ),
        (
            "Slack token",
            re(r"(?-u:\b)xox[abposr]-[A-Za-z0-9-]{10,}(?-u:\b)"),
        ),
        (
            "API key",
            re(r"(?-u:\b)sk-(ant-|proj-|live_|test_)?[A-Za-z0-9_-]{20,}(?-u:\b)"),
        ),
        (
            "Stripe key",
            re(r"(?-u:\b)[rp]k_(live|test)_[A-Za-z0-9]{16,}(?-u:\b)"),
        ),
        (
            "Google API key",
            re(r"(?-u:\b)AIza[0-9A-Za-z_-]{35}(?-u:\b)"),
        ),
        (
            "Vesper token",
            re(r"(?-u:\b)(vsp|la)_[A-Za-z0-9_-]{20,}(?-u:\b)"),
        ),
        (
            "JSON web token",
            re(r"(?-u:\b)eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}"),
        ),
        (
            "bearer token",
            re(r"(?i)(?-u:\b)bearer[\t\n\f\r ]+[A-Za-z0-9._~+/-]{20,}=*"),
        ),
        (
            "credentials in a URL",
            re(r"[a-zA-Z][a-zA-Z0-9+.-]*://[^\t\n\f\r /:@]+:[^\t\n\f\r /@]+@"),
        ),
        (
            "password or secret",
            re(&format!(
                r#"(?i)(?-u:\b){SECRET_WORDS}(?-u:\b)[\t\n\f\r ]*[=:][\t\n\f\r ]*["']?[^\t\n\f\r "']{{6,}}"#
            )),
        ),
    ]
});

/// Catches "my password is hunter22". Only values that look like a
/// credential count, so "my API key is rotated monthly" or "the password is
/// stored in 1Password" can still be remembered.
static SECRET_IS: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r#"(?i)(?-u:\b){SECRET_WORDS}[\t\n\f\r ]+is[\t\n\f\r ]+["']?([^\t\n\f\r "']+)"#
    ))
});

/// Go's `unicode.IsDigit || unicode.IsPunct || unicode.IsSymbol`.
static DIGIT_OR_SYMBOL: LazyLock<Regex> = LazyLock::new(|| re(r"[\p{Nd}\p{P}\p{S}]"));

/// Names the kind of credential the texts contain, or `""` if none.
pub fn detect_secret<S: AsRef<str>>(texts: &[S]) -> &'static str {
    for t in texts {
        let t = t.as_ref();
        for (kind, re) in SECRET_PATTERNS.iter() {
            if re.is_match(t) {
                return kind;
            }
        }
        for caps in SECRET_IS.captures_iter(t) {
            let value = caps.get(2).map_or("", |m| m.as_str());
            if looks_like_credential(value.trim_end_matches(['.', ',', ';', '!', '?'])) {
                return "password or secret";
            }
        }
    }
    ""
}

/// 8+ bytes with a digit or a symbol, unlike a word.
fn looks_like_credential(v: &str) -> bool {
    v.len() >= 8 && DIGIT_OR_SYMBOL.is_match(v)
}

/// Outbound scrubbing patterns ported from `server/internal/msgbridge/security.go`.
static SCRUB_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        re(r"(?i)bearer[\t\n\f\r ]+[A-Za-z0-9._\-+/=]{12,}"),
        re(r"(?-u:\b)(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}(?-u:\b)"),
        re(r"(?-u:\b)github_pat_[A-Za-z0-9_]{20,}(?-u:\b)"),
        re(r"(?-u:\b)sk-(?:proj-|ant-)?[A-Za-z0-9_\-]{16,}(?-u:\b)"),
        re(r"(?-u:\b)AIza[0-9A-Za-z_\-]{20,}(?-u:\b)"),
        re(r"(?-u:\b)xox[baprs]-[0-9A-Za-z\-]{10,}(?-u:\b)"),
        re(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----"),
        re(
            r"(?i)(?-u:\b)(password|passwd|secret|api_key|apikey|access_token|refresh_token)[\t\n\f\r ]*[:=][\t\n\f\r ]*[^\t\n\f\r ,;]{6,}",
        ),
    ]
});

/// Redacts credentials, tokens, and private keys before outbound text leaves
/// Vesper (Go `msgbridge.ScrubSecrets`). Lives in `vesper-core` so both
/// `vesper-comms::msgbridge` and `vesper-dev::skillproposals` share it without
/// a crate cycle.
pub fn scrub_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for pat in SCRUB_PATTERNS.iter() {
        out = pat.replace_all(&out, "[REDACTED]").into_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secretscan_patterns_compile() {
        assert_eq!(SECRET_PATTERNS.len(), 13);
        let _ = (&*SECRET_IS, &*DIGIT_OR_SYMBOL);
    }

    #[test]
    fn secretscan_detects_each_kind() {
        // Fixtures are split with concat! so no source line holds a whole
        // key-shaped literal for the repository's secret scanner to flag.
        let cases = [
            (
                concat!("-----BEGIN RSA ", "PRIVATE KEY-----\nabc"),
                "private key",
            ),
            (
                concat!("key AKIA", "ABCDEFGHIJKLMNOP here"),
                "AWS access key",
            ),
            (
                concat!("ghp", "_abcdefghijklmnopqrstuvwxyz0123456789"),
                "GitHub token",
            ),
            (
                concat!("github", "_pat_abcdefghijklmnopqrstuvwxyz0123456789ABCDEF"),
                "GitHub token",
            ),
            ("glpat-abcdefghijklmnopqrstu", "GitLab token"),
            ("xoxb-1234567890-abc", "Slack token"),
            (concat!("sk-", "ant-abcdefghijklmnopqrstuvwxyz"), "API key"),
            ("rk_live_abcdefghijklmnop", "Stripe key"),
            ("AIzaabcdefghijklmnopqrstuvwxyz012345678", "Google API key"),
            ("vsp_abcdefghijklmnopqrstuvwx", "Vesper token"),
            ("la_abcdefghijklmnopqrstuvwx", "Vesper token"),
            (
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnop",
                "JSON web token",
            ),
            (
                "Authorization: Bearer abcdefghijklmnopqrstuvwxyz",
                "bearer token",
            ),
            ("https://user:pass@example.com/x", "credentials in a URL"),
            ("password = hunter22", "password or secret"),
            ("API_KEY: 'abcdef123'", "password or secret"),
            ("my password is hunter22!", "password or secret"),
            ("the token is a1b2c3d4e5.", "password or secret"),
        ];
        for (text, want) in cases {
            assert_eq!(detect_secret(&[text]), want, "{text:?}");
        }
    }

    #[test]
    fn secretscan_allows_ordinary_text() {
        for text in [
            "",
            "my API key is rotated monthly",
            "the password is stored in 1Password",
            "the password is short1",
            "remember to rotate the secret every quarter",
            "https://github.com/a/b",
            "sk-short",
            // `\b` is ASCII in Go: a letter before the prefix isn't a boundary.
            concat!("xAKIA", "ABCDEFGHIJKLMNOP"),
            "bearer token",
        ] {
            assert_eq!(detect_secret(&[text]), "", "{text:?}");
        }
    }

    #[test]
    fn secretscan_checks_every_text() {
        assert_eq!(
            detect_secret(&["fine", "password: hunter22"]),
            "password or secret"
        );
        assert_eq!(detect_secret::<&str>(&[]), "");
    }

    #[test]
    fn secretscan_go_ascii_word_boundaries() {
        // An accented letter is not a word character to Go's `\b`, so the
        // token after it still starts at a boundary.
        assert_eq!(
            detect_secret(&[concat!("éAKIA", "ABCDEFGHIJKLMNOP")]),
            "AWS access key"
        );
    }
}
