//! URL template validation, placeholder substitution, and token-boundary checks,
//! ported from `server/internal/webparse/template.go`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use url::Url;

use super::{WebParseError, invalid};

pub const MAX_URL_LENGTH: usize = 4000;
pub const MAX_PLACEHOLDERS: usize = 8;

#[allow(clippy::expect_used)]
static PLACEHOLDER_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z_][a-zA-Z0-9_]{0,31}$").expect("static placeholder regex"));

/// Constrains template placeholder values so an agent can supply only a short
/// lowercase identifier — never arbitrary paths, query strings, hostnames, or
/// exfiltrated workspace data.
#[allow(clippy::expect_used)]
pub static SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,63}$").expect("static slug regex"));

/// Validates `raw_url` and substitutes `{name}` placeholders using `params`.
/// Every placeholder value must match [`SLUG_RE`]. When `raw_url` has no
/// placeholders, `params` must be empty.
///
/// Returns `(resolved_url, is_template)`.
pub fn resolve_template(
    raw_url: &str,
    params: &HashMap<String, String>,
    allow_insecure: bool,
) -> Result<(String, bool), WebParseError> {
    let raw_url = raw_url.trim();
    if raw_url.is_empty() {
        return Err(invalid("url", "must not be empty"));
    }
    if raw_url.len() > MAX_URL_LENGTH {
        return Err(invalid(
            "url",
            format!("must be at most {MAX_URL_LENGTH} characters"),
        ));
    }
    if raw_url.contains(['\r', '\n', '\t', ' ']) {
        return Err(invalid("url", "must not contain whitespace"));
    }

    let has_https = raw_url.starts_with("https://");
    let has_http = allow_insecure && raw_url.starts_with("http://");
    if !has_https && !has_http {
        return Err(invalid("url", "must start with https://"));
    }
    let scheme_prefix = if has_http { "http://" } else { "https://" };

    struct Span<'a> {
        start: usize,
        end: usize,
        name: &'a str,
    }
    let mut spans: Vec<Span<'_>> = Vec::new();
    let bytes = raw_url.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                let Some(close_rel) = raw_url[i + 1..].find('}') else {
                    return Err(invalid("url", "unclosed '{' placeholder"));
                };
                let end = i + 1 + close_rel;
                let name = &raw_url[i + 1..end];
                if !PLACEHOLDER_NAME_RE.is_match(name) {
                    return Err(invalid("url", format!("invalid placeholder {{{name}}}")));
                }
                spans.push(Span {
                    start: i,
                    end: end + 1,
                    name,
                });
                if spans.len() > MAX_PLACEHOLDERS {
                    return Err(invalid(
                        "url",
                        format!("at most {MAX_PLACEHOLDERS} placeholders allowed"),
                    ));
                }
                i = end + 1;
            }
            b'}' => return Err(invalid("url", "unexpected '}' in url")),
            _ => i += 1,
        }
    }

    if spans.is_empty() {
        if !params.is_empty() {
            return Err(invalid(
                "params",
                "params are only allowed when url contains {name} placeholders",
            ));
        }
        let u = parse_public_url(raw_url, allow_insecure)?;
        return Ok((u.to_string(), false));
    }

    // Verify host safety in the template before substitution: no userinfo, and
    // placeholders in the host may only appear as subdomain labels ahead of at
    // least two literal trailing domain labels (e.g. "{org}.example.com").
    let after_scheme = &raw_url[scheme_prefix.len()..];
    let raw_host = match after_scheme.find(['/', '?', '#']) {
        Some(idx) => &after_scheme[..idx],
        None => after_scheme,
    };
    if raw_host.is_empty() {
        return Err(invalid("url", "missing host"));
    }
    if raw_host.contains('@') {
        return Err(invalid("url", "must not contain credentials"));
    }
    if raw_host.contains(['{', '}']) {
        let host_no_port = match raw_host.rfind(':') {
            Some(colon) if !raw_host[colon + 1..].contains(['{', '}']) => &raw_host[..colon],
            _ => raw_host,
        };
        let labels: Vec<&str> = host_no_port.split('.').collect();
        if labels.len() < 3 {
            return Err(invalid(
                "url",
                "host placeholders require at least a fixed domain and TLD",
            ));
        }
        for tail in &labels[labels.len() - 2..] {
            if tail.is_empty() || tail.contains(['{', '}']) {
                return Err(invalid(
                    "url",
                    "host placeholders may only appear in subdomain labels",
                ));
            }
        }
    }

    let mut needed = HashSet::new();
    for sp in &spans {
        needed.insert(sp.name);
        let Some(val) = params.get(sp.name) else {
            return Err(invalid(
                "params",
                format!("missing value for placeholder {{{}}}", sp.name),
            ));
        };
        if !SLUG_RE.is_match(val) {
            return Err(invalid(
                "params",
                format!(
                    "value for {{{}}} must match ^[a-z0-9][a-z0-9-]{{0,63}}$",
                    sp.name
                ),
            ));
        }
    }
    for k in params.keys() {
        if !needed.contains(k.as_str()) {
            return Err(invalid(
                "params",
                format!("unknown placeholder parameter {k:?}"),
            ));
        }
    }

    let mut candidate = String::with_capacity(raw_url.len() + 32);
    let mut prev = 0;
    for sp in &spans {
        candidate.push_str(&raw_url[prev..sp.start]);
        if let Some(val) = params.get(sp.name) {
            candidate.push_str(val);
        }
        prev = sp.end;
    }
    candidate.push_str(&raw_url[prev..]);

    let u = parse_public_url(&candidate, allow_insecure)?;
    Ok((u.to_string(), true))
}

fn parse_public_url(raw: &str, allow_insecure: bool) -> Result<Url, WebParseError> {
    let Ok(u) = Url::parse(raw) else {
        return Err(invalid("url", "must be a valid full https URL"));
    };
    if u.host_str().is_none_or(str::is_empty) {
        return Err(invalid("url", "must be a valid full https URL"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(invalid("url", "must not contain credentials"));
    }
    if u.scheme() != "https" && !(allow_insecure && u.scheme() == "http") {
        return Err(invalid("url", "must use https"));
    }
    Ok(u)
}

/// Reports whether `target` appears verbatim in `text` at clean URL token
/// boundaries so a URL prefix cannot be sliced out of a longer URL, while
/// Markdown links, inline code, quotes, and sentence-ending punctuation match.
pub fn token_mentioned(text: &str, target: &str) -> bool {
    if text.is_empty() || target.is_empty() {
        return false;
    }
    let mut offset = 0;
    while offset <= text.len() {
        let Some(rel) = text[offset..].find(target) else {
            return false;
        };
        let start = offset + rel;
        let end = start + target.len();
        if is_left_boundary(text, start) && is_right_boundary(text, end) {
            return true;
        }
        // Advance past the first UTF-8 character at `start`.
        let next_step = text[start..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        offset = start + next_step;
    }
    false
}

fn is_left_boundary(s: &str, pos: usize) -> bool {
    if pos == 0 {
        return true;
    }
    let b = s.as_bytes()[pos - 1];
    !is_word_or_url_continuation(b)
}

fn is_right_boundary(s: &str, pos: usize) -> bool {
    let bytes = s.as_bytes();
    if pos >= bytes.len() {
        return true;
    }
    match bytes[pos] {
        b' ' | b'\t' | b'\r' | b'\n' | b')' | b']' | b'>' | b'"' | b'\'' | b'`' | b',' | b';'
        | b'!' => true,
        b'.' => {
            if pos + 1 >= bytes.len() {
                return true;
            }
            !is_word_or_url_continuation(bytes[pos + 1])
        }
        _ => false,
    }
}

fn is_word_or_url_continuation(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'-' | b'_'
                | b'.'
                | b'/'
                | b'?'
                | b'&'
                | b'='
                | b'%'
                | b'+'
                | b'~'
                | b'#'
                | b'{'
                | b'}'
        )
}
