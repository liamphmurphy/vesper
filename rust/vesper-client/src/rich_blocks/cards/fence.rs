//! Shared helpers for the `cards` rich-block parsers: Unicode whitespace trimming matching
//! Foundation's `CharacterSet.whitespaces` / `.whitespacesAndNewlines`, UUID validation,
//! markdown bullet stripping, and safe HTTP(S) URL parsing.

/// Matches Foundation's `CharacterSet.whitespaces` (Unicode `Zs` + `\t`, excluding line breaks).
pub fn is_horizontal_whitespace(c: char) -> bool {
    c.is_whitespace()
        && !matches!(
            c,
            '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
}

/// Trims Foundation's `.whitespaces` from both ends.
pub fn trim_whitespaces(s: &str) -> &str {
    s.trim_matches(is_horizontal_whitespace)
}

/// Trims Foundation's `.whitespacesAndNewlines` (Unicode `White_Space`) from both ends.
pub fn trim_ws_nl(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// Validates a canonical hyphenated 36-character UUID (case-insensitive hex).
pub fn is_uuid(raw: &str) -> bool {
    let s = trim_ws_nl(raw);
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, &b)| {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

/// Strips a leading markdown bullet (`-`, `*`, `+`) followed by at least one space or tab.
/// Returns `None` if the line is not a bullet or has no content after the marker.
pub fn strip_bullet_prefix(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let after_marker = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('*'))
        .or_else(|| trimmed.strip_prefix('+'))?;
    let after_space = after_marker
        .strip_prefix(' ')
        .or_else(|| after_marker.strip_prefix('\t'))?;
    let content = after_space.trim_start_matches([' ', '\t']);
    (!content.is_empty()).then_some(content)
}

/// Parsed components of an `http://` or `https://` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpUrl<'a> {
    pub host: &'a str,
    pub has_userinfo: bool,
    pub path: &'a str,
    pub query: Option<&'a str>,
}

/// Parses an `http://` or `https://` URL without external crates, matching Foundation's
/// `URL(string:)` / `URLComponents(string:)` requirements for HTTP(S) URLs.
pub fn parse_http_url(raw: &str) -> Option<ParsedHttpUrl<'_>> {
    if raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"'))
    {
        return None;
    }

    let (scheme, rest) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }

    // Split off fragment (`#...`), then query (`?...`), then path (`/...`).
    let without_frag = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (before_query, query) = match without_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_frag, None),
    };
    let (authority, path) = match before_query.find('/') {
        Some(idx) => (&before_query[..idx], &before_query[idx..]),
        None => (before_query, ""),
    };

    if authority.is_empty() {
        return None;
    }

    let (has_userinfo, host_port) = match authority.rsplit_once('@') {
        Some((_, hp)) => (true, hp),
        None => (false, authority),
    };

    if host_port.is_empty() {
        return None;
    }

    let host = if host_port.starts_with('[') {
        // IPv6 literal: `[::1]` or `[::1]:8080`
        let end = host_port.find(']')?;
        let after = &host_port[end + 1..];
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        &host_port[..=end]
    } else {
        match host_port.split_once(':') {
            Some((h, port)) => {
                if !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                h
            }
            None => host_port,
        }
    };

    if host.is_empty() {
        return None;
    }

    Some(ParsedHttpUrl {
        host,
        has_userinfo,
        path,
        query,
    })
}

/// Validates a safe `http://` or `https://` URL with a non-empty host and no embedded credentials.
pub fn safe_http_url(raw: Option<&str>) -> Option<String> {
    let trimmed = trim_ws_nl(raw?);
    if trimmed.is_empty() {
        return None;
    }
    let parsed = parse_http_url(trimmed)?;
    if parsed.has_userinfo {
        return None;
    }
    Some(trimmed.to_string())
}

/// Collapses runs of whitespace/newlines into single spaces and truncates with `…` if needed.
pub fn clean_text(raw: Option<&str>, max_length: usize) -> Option<String> {
    let raw = raw?;
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= max_length {
        return Some(collapsed);
    }
    let prefix: String = collapsed
        .chars()
        .take(max_length.saturating_sub(1))
        .collect();
    Some(format!("{}\u{2026}", trim_whitespaces(&prefix)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_validation() {
        assert!(is_uuid("01A1BC65-D1CF-748A-8632-82B3F8BA9C9C"));
        assert!(is_uuid("  01a1bc65-d1cf-748a-8632-82b3f8ba9c9d\n"));
        assert!(!is_uuid("not-a-uuid"));
        assert!(!is_uuid("01a1bc65-d1cf-748a-8632-82b3f8ba9c9"));
        assert!(!is_uuid("01a1bc65-d1cf-748a-8632-82b3f8ba9c9g"));
        assert!(!is_uuid("01a1bc65_d1cf-748a-8632-82b3f8ba9c9d"));
    }

    #[test]
    fn bullet_stripping() {
        assert_eq!(strip_bullet_prefix("- item"), Some("item"));
        assert_eq!(strip_bullet_prefix("  *\titem"), Some("item"));
        assert_eq!(strip_bullet_prefix("+   spaced "), Some("spaced "));
        assert_eq!(strip_bullet_prefix("-item"), None);
        assert_eq!(strip_bullet_prefix("-   "), None);
        assert_eq!(strip_bullet_prefix("plain"), None);
    }

    #[test]
    fn safe_http_and_clean_text() {
        assert_eq!(
            safe_http_url(Some("  https://cdn.example/a.png  ")).as_deref(),
            Some("https://cdn.example/a.png")
        );
        assert_eq!(safe_http_url(Some("javascript:alert(1)")), None);
        assert_eq!(safe_http_url(Some("ftp://example.com/a")), None);
        assert_eq!(safe_http_url(Some("https://user:pass@example.com/a")), None);
        assert_eq!(safe_http_url(Some("https://example.com/with space")), None);
        assert_eq!(safe_http_url(Some("https://")), None);

        assert_eq!(
            clean_text(Some("  hello \n\t world  "), 20).as_deref(),
            Some("hello world")
        );
        assert_eq!(clean_text(Some("   \n "), 20), None);
        assert_eq!(clean_text(Some("abcdef"), 5).as_deref(), Some("abcd…"));
        assert_eq!(clean_text(Some("ab cd ef"), 4).as_deref(), Some("ab…"));
    }
}
