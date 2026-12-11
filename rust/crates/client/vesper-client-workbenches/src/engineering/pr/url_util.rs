//! Lightweight, zero-dependency URL parsing, host normalization, and percent-encoding helpers
//! used across `domains/engineering/pr`.

#![allow(dead_code)]

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub scheme: String,
    pub has_authority: bool,
    pub userinfo: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl ParsedUrl {
    pub(crate) fn is_web_url(&self) -> bool {
        (self.scheme == "http" || self.scheme == "https") && !self.host.is_empty()
    }

    pub(crate) fn host_without_brackets(&self) -> &str {
        if self.host.starts_with('[') && self.host.ends_with(']') && self.host.len() >= 2 {
            &self.host[1..self.host.len() - 1]
        } else {
            &self.host
        }
    }

    pub(crate) fn to_url_string(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.scheme);
        if self.has_authority {
            out.push_str("://");
            if let Some(ref ui) = self.userinfo {
                out.push_str(ui);
                out.push('@');
            }
            out.push_str(&self.host);
            if let Some(p) = self.port {
                out.push(':');
                out.push_str(&p.to_string());
            }
        } else {
            out.push(':');
        }
        out.push_str(&self.path);
        if let Some(ref q) = self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(ref f) = self.fragment {
            out.push('#');
            out.push_str(f);
        }
        out
    }
}

pub(crate) fn parse_url(raw: &str) -> Option<ParsedUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace()) {
        return None;
    }

    let colon = trimmed.find(':')?;
    let scheme_raw = &trimmed[..colon];
    if scheme_raw.is_empty() {
        return None;
    }
    let mut scheme_chars = scheme_raw.chars();
    let first = scheme_chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !scheme_chars.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
        return None;
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    let rest = &trimmed[colon + 1..];

    // Split fragment first
    let (before_frag, fragment) = match rest.find('#') {
        Some(idx) => (&rest[..idx], Some(rest[idx + 1..].to_string())),
        None => (rest, None),
    };

    // Split query
    let (before_query, query) = match before_frag.find('?') {
        Some(idx) => (
            &before_frag[..idx],
            Some(before_frag[idx + 1..].to_string()),
        ),
        None => (before_frag, None),
    };

    if let Some(after_slashes) = before_query.strip_prefix("//") {
        let (authority, path) = match after_slashes.find('/') {
            Some(idx) => (&after_slashes[..idx], after_slashes[idx..].to_string()),
            None => (after_slashes, String::new()),
        };

        let (userinfo, hostport) = match authority.rfind('@') {
            Some(idx) => (Some(authority[..idx].to_string()), &authority[idx + 1..]),
            None => (None, authority),
        };

        let (host, port) = parse_host_port(hostport)?;
        Some(ParsedUrl {
            scheme,
            has_authority: true,
            userinfo,
            host,
            port,
            path,
            query,
            fragment,
        })
    } else {
        Some(ParsedUrl {
            scheme,
            has_authority: false,
            userinfo: None,
            host: String::new(),
            port: None,
            path: before_query.to_string(),
            query,
            fragment,
        })
    }
}

fn parse_host_port(hostport: &str) -> Option<(String, Option<u16>)> {
    if hostport.is_empty() {
        return Some((String::new(), None));
    }
    if hostport.starts_with('[') {
        let close = hostport.find(']')?;
        let host = hostport[..=close].to_string();
        let after = &hostport[close + 1..];
        if after.is_empty() {
            return Some((host, None));
        }
        let port_str = after.strip_prefix(':')?;
        if port_str.is_empty() {
            return Some((host, None));
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    if let Some(colon) = hostport.rfind(':') {
        let host_part = &hostport[..colon];
        let port_part = &hostport[colon + 1..];
        if !host_part.contains(':') {
            if port_part.is_empty() {
                return Some((host_part.to_string(), None));
            }
            let port = port_part.parse::<u16>().ok()?;
            return Some((host_part.to_string(), Some(port)));
        }
    }
    Some((hostport.to_string(), None))
}

/// Lower case, no "www.", no port, no trailing dot; None for non-hosts.
/// Matches `BrowserPageGuard.normalizeHost`.
pub(crate) fn normalize_host(raw: &str) -> Option<String> {
    let mut host = raw.trim().to_lowercase();
    if host.is_empty() {
        return None;
    }
    if host.contains("://") {
        let parsed = parse_url(&host)?;
        if parsed.host.is_empty() {
            return None;
        }
        host = parsed.host.to_lowercase();
    } else if let Some(colon) = host.rfind(':') {
        let after = &host[colon + 1..];
        if after.chars().all(|c| c.is_ascii_digit()) {
            host = host[..colon].to_string();
        }
    }
    if let Some(stripped) = host.strip_prefix("www.") {
        host = stripped.to_string();
    }
    while host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if host
        .chars()
        .any(|c| matches!(c, '/' | '?' | '#' | '@' | '\\') || c.is_whitespace())
    {
        return None;
    }
    Some(host)
}

/// Normalizes a raw host or URL string without stripping `www.` and while preserving IPv6 literals.
/// Matches `PublicSuffixList.normalizeHost`.
pub(crate) fn normalize_host_psl(raw: &str) -> Option<String> {
    let mut host = raw.trim().to_lowercase();
    if host.is_empty() {
        return None;
    }

    if host.contains("://") {
        let parsed = parse_url(&host)?;
        let parsed_host = parsed.host_without_brackets().to_lowercase();
        if parsed_host.is_empty() {
            return None;
        }
        host = parsed_host;
    } else if host.starts_with('[') {
        let close = host.find(']')?;
        let after = &host[close + 1..];
        if !after.is_empty() {
            let port_part = after.strip_prefix(':')?;
            if port_part.is_empty() || !port_part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
        }
        host = host[1..close].to_string();
    } else {
        let first_colon = host.find(':');
        let last_colon = host.rfind(':');
        if let (Some(first), Some(last)) = (first_colon, last_colon)
            && first == last
        {
            let port_part = &host[first + 1..];
            if port_part.is_empty() || !port_part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            host = host[..first].to_string();
        }
    }

    while host.ends_with('.') {
        host.pop();
    }

    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if host
        .chars()
        .any(|c| matches!(c, '/' | '?' | '#' | '@' | '\\' | '[' | ']') || c.is_whitespace())
    {
        return None;
    }

    if !host.contains(':') && (host.starts_with('.') || host.contains("..")) {
        return None;
    }
    Some(host)
}

pub(crate) fn is_covered(host: &str, entry: &str) -> bool {
    if host == entry {
        return true;
    }
    if let Some(prefix) = host.strip_suffix(entry) {
        return prefix.ends_with('.');
    }
    false
}

/// Percent-encodes a query parameter value matching Swift's `URLComponents.queryItems`.
pub(crate) fn percent_encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let b = *byte;
        let allowed = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b':' | b'@');
        if allowed {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

/// Percent-encodes a single URL path segment matching `APIPath.escape`.
pub(crate) fn percent_encode_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let b = *byte;
        let allowed = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if allowed {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

pub(crate) fn is_ipv4_literal(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u8>().is_ok()
        })
}

pub(crate) fn is_ip_address(host: &str) -> bool {
    if host.contains(':') {
        return host
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
    }
    is_ipv4_literal(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_standard_and_ipv6_urls() {
        let u = parse_url("https://www.GitHub.com:443/a/b?x=1#top").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "www.GitHub.com");
        assert_eq!(u.port, Some(443));
        assert_eq!(u.path, "/a/b");
        assert_eq!(u.query.as_deref(), Some("x=1"));
        assert_eq!(u.fragment.as_deref(), Some("top"));

        let v6 = parse_url("http://[::1]:8080/login").unwrap();
        assert_eq!(v6.host, "[::1]");
        assert_eq!(v6.host_without_brackets(), "::1");
        assert_eq!(v6.port, Some(8080));
        assert_eq!(v6.path, "/login");
    }

    #[test]
    fn normalize_host_strips_www_port_and_trailing_dots() {
        assert_eq!(
            normalize_host("https://www.Example.COM:8443/path").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            normalize_host("www.docs.example.com...").as_deref(),
            Some("docs.example.com")
        );
        assert_eq!(normalize_host("bad host/path"), None);
    }

    #[test]
    fn percent_encode_query_uses_percent20() {
        assert_eq!(
            percent_encode_query_value("swift wkwebview snapshot"),
            "swift%20wkwebview%20snapshot"
        );
    }
}
