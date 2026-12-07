//! Navigation classification, tab title cleanup, and closed-tab stack (`Routing.swift`).

/// How a clicked/navigated URL should be handled by the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavNavigationKind {
    Vesper,
    Playground,
    External,
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedOrigin {
    scheme: String,
    host: String,
    port: i64,
}

fn normalized_host(host: &str) -> String {
    let mut h = host.to_ascii_lowercase();
    if h.starts_with('[') && h.ends_with(']') && h.len() >= 2 {
        h = h[1..h.len() - 1].to_string();
    }
    if h == "127.0.0.1" || h == "::1" {
        "localhost".to_string()
    } else {
        h
    }
}

fn parse_scheme(url: &str) -> Option<(&str, &str)> {
    let idx = url.find(':')?;
    if idx == 0 {
        return None;
    }
    let scheme = &url[..idx];
    if !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
    {
        return None;
    }
    Some((scheme, &url[idx + 1..]))
}

fn parse_http_origin(url: &str) -> Option<ParsedOrigin> {
    let (raw_scheme, rest) = parse_scheme(url)?;
    let scheme = raw_scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let after_slashes = rest.strip_prefix("//")?;
    let authority_end = after_slashes
        .find(['/', '?', '#'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..authority_end];
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if scheme == "https" { 443 } else { 80 };

    let (host, port) = if host_port.starts_with('[') {
        let close = host_port.find(']')?;
        let h = &host_port[..=close];
        let tail = &host_port[close + 1..];
        let p = if let Some(p_str) = tail.strip_prefix(':') {
            p_str.parse::<i64>().ok()?
        } else if tail.is_empty() {
            default_port
        } else {
            return None;
        };
        (h.to_string(), p)
    } else if let Some((h, p_str)) = host_port.rsplit_once(':') {
        if h.is_empty() {
            return None;
        }
        let p = if p_str.is_empty() {
            default_port
        } else {
            p_str.parse::<i64>().ok()?
        };
        (h.to_string(), p)
    } else {
        (host_port.to_string(), default_port)
    };

    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return None;
    }

    Some(ParsedOrigin { scheme, host, port })
}

/// Classifies a navigation target relative to `server_url` and `playground_ports`.
#[uniffi::export]
pub fn sh_nav_classify_navigation(
    target_url: String,
    server_url: String,
    playground_ports: Vec<i64>,
) -> ShNavNavigationKind {
    if target_url.is_empty() {
        return ShNavNavigationKind::Ignore;
    }
    let Some((t_scheme_raw, _)) = parse_scheme(&target_url) else {
        return ShNavNavigationKind::Ignore;
    };
    let Some((s_scheme_raw, _)) = parse_scheme(&server_url) else {
        return ShNavNavigationKind::Ignore;
    };
    let t_scheme = t_scheme_raw.to_ascii_lowercase();
    let _s_scheme = s_scheme_raw.to_ascii_lowercase();
    if t_scheme == "mailto" {
        return ShNavNavigationKind::External;
    }
    if t_scheme != "http" && t_scheme != "https" {
        return ShNavNavigationKind::Ignore;
    }
    let Some(target) = parse_http_origin(&target_url) else {
        return ShNavNavigationKind::Ignore;
    };
    let Some(server) = parse_http_origin(&server_url) else {
        return ShNavNavigationKind::Ignore;
    };
    if target.scheme == server.scheme
        && target.host.eq_ignore_ascii_case(&server.host)
        && target.port == server.port
    {
        return ShNavNavigationKind::Vesper;
    }
    if normalized_host(&target.host) == normalized_host(&server.host)
        && playground_ports.contains(&target.port)
    {
        return ShNavNavigationKind::Playground;
    }
    ShNavNavigationKind::External
}

/// Strips a trailing `" · Vesper"`, `" - Vesper"` or `" — Vesper"` so narrow tabs stay readable.
#[uniffi::export]
pub fn sh_nav_clean_tab_title(raw_title: Option<String>) -> String {
    let raw = raw_title.unwrap_or_default();
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || normalized == "Vesper" {
        return "Vesper".to_string();
    }
    let lower = normalized.to_ascii_lowercase();
    if let Some(prefix_len) = lower.strip_suffix("vesper").map(|s| s.len()) {
        let before_vesper = normalized[..prefix_len].trim_end();
        let stripped = before_vesper
            .strip_suffix('·')
            .or_else(|| before_vesper.strip_suffix('-'))
            .or_else(|| before_vesper.strip_suffix('—'))
            .map(str::trim_end);
        if let Some(s) = stripped {
            return if s.is_empty() {
                "Vesper".to_string()
            } else {
                s.to_string()
            };
        }
    }
    normalized
}

/// Pushes a closed tab URL onto the bounded stack, ignoring blanks, `file://`, `about:blank`,
/// and consecutive duplicates.
#[uniffi::export]
pub fn sh_nav_closed_tab_push(mut stack: Vec<String>, url: String, max_items: u32) -> Vec<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.starts_with("file://") || trimmed == "about:blank" {
        return stack;
    }
    if stack.last().map(String::as_str) == Some(trimmed) {
        return stack;
    }
    stack.push(trimmed.to_string());
    let limit = max_items as usize;
    if stack.len() > limit {
        let excess = stack.len() - limit;
        stack.drain(0..excess);
    }
    stack
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_navigation_cases() {
        let ports = vec![8090, 8091, 8092, 8093, 8094];
        let local = "http://localhost:8080".to_string();
        assert_eq!(
            sh_nav_classify_navigation(
                "http://localhost:8080/tickets/X-228".into(),
                local.clone(),
                ports.clone()
            ),
            ShNavNavigationKind::Vesper
        );
        assert_eq!(
            sh_nav_classify_navigation(
                "http://localhost:8090/preview".into(),
                local.clone(),
                ports.clone()
            ),
            ShNavNavigationKind::Playground
        );
        assert_eq!(
            sh_nav_classify_navigation(
                "http://127.0.0.1:8094/".into(),
                local.clone(),
                ports.clone()
            ),
            ShNavNavigationKind::Playground
        );
        assert_eq!(
            sh_nav_classify_navigation(
                "http://localhost:9000/other".into(),
                local.clone(),
                ports.clone()
            ),
            ShNavNavigationKind::External
        );
        assert_eq!(
            sh_nav_classify_navigation(
                "mailto:team@example.com".into(),
                local.clone(),
                ports.clone()
            ),
            ShNavNavigationKind::External
        );
        assert_eq!(
            sh_nav_classify_navigation("about:blank".into(), local.clone(), ports.clone()),
            ShNavNavigationKind::Ignore
        );
        assert_eq!(
            sh_nav_classify_navigation("not a url".into(), local, ports.clone()),
            ShNavNavigationKind::Ignore
        );
        let remote = "https://vesper.tailnet.ts.net".to_string();
        assert_eq!(
            sh_nav_classify_navigation(
                "https://vesper.tailnet.ts.net/chat/123".into(),
                remote.clone(),
                ports.clone()
            ),
            ShNavNavigationKind::Vesper
        );
        assert_eq!(
            sh_nav_classify_navigation(
                "http://vesper.tailnet.ts.net:8092/app".into(),
                remote.clone(),
                ports.clone()
            ),
            ShNavNavigationKind::Playground
        );
        assert_eq!(
            sh_nav_classify_navigation("http://localhost:8090/".into(), remote, ports),
            ShNavNavigationKind::External
        );
    }

    #[test]
    fn clean_tab_title_cases() {
        assert_eq!(sh_nav_clean_tab_title(None), "Vesper");
        assert_eq!(sh_nav_clean_tab_title(Some("".into())), "Vesper");
        assert_eq!(sh_nav_clean_tab_title(Some("Vesper".into())), "Vesper");
        assert_eq!(
            sh_nav_clean_tab_title(Some("Inbox · Vesper".into())),
            "Inbox"
        );
        assert_eq!(
            sh_nav_clean_tab_title(Some("LAZYAGENTS-228 - Vesper".into())),
            "LAZYAGENTS-228"
        );
        assert_eq!(
            sh_nav_clean_tab_title(Some("Designs — Vesper".into())),
            "Designs"
        );
        assert_eq!(
            sh_nav_clean_tab_title(Some("  Chat   with   Meow  · Vesper  ".into())),
            "Chat with Meow"
        );
        assert_eq!(sh_nav_clean_tab_title(Some("· Vesper".into())), "Vesper");
    }

    #[test]
    fn closed_tab_stack_push() {
        let mut s = vec![];
        s = sh_nav_closed_tab_push(s, "file:///app/offline.html".into(), 3);
        s = sh_nav_closed_tab_push(s, "about:blank".into(), 3);
        assert!(s.is_empty());
        s = sh_nav_closed_tab_push(s, "http://localhost:8080/a".into(), 3);
        s = sh_nav_closed_tab_push(s, "http://localhost:8080/a".into(), 3);
        assert_eq!(s.len(), 1);
        s = sh_nav_closed_tab_push(s, "http://localhost:8080/b".into(), 3);
        s = sh_nav_closed_tab_push(s, "http://localhost:8080/c".into(), 3);
        s = sh_nav_closed_tab_push(s, "http://localhost:8080/d".into(), 3);
        assert_eq!(
            s,
            vec![
                "http://localhost:8080/b",
                "http://localhost:8080/c",
                "http://localhost:8080/d"
            ]
        );
    }
}
