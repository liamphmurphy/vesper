//! Native route pattern matching, query parsing, and screen metadata (`NativeRoutes.swift`).

use std::collections::{HashMap, HashSet};

/// One route pattern mapped to a `NativeScreen` raw value.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRouteSpec {
    pub pattern: String,
    pub screen: String,
}

/// A resolved native route with captured path parameters and query items.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRouteMatch {
    pub screen: String,
    pub path: String,
    pub params: HashMap<String, String>,
    pub query: HashMap<String, String>,
}

/// Screens sharing one SwiftUI root host so navigating between them preserves sidebar & chrome state.
#[uniffi::export]
pub fn sh_nav_native_screen_host_group(screen: String) -> String {
    match screen.as_str() {
        "knowledge" | "knowledgeGraph" | "knowledgePage" => "knowledge".to_string(),
        "chat" | "chatDetail" => "chat".to_string(),
        "prWorkbench" | "prWorkbenchDetail" => "prWorkbench".to_string(),
        "warRoom" | "warRoomDetail" => "warRoom".to_string(),
        "desktops" | "desktopDetail" => "desktops".to_string(),
        _ => screen,
    }
}

/// The sidebar area raw value (`AreaId`) this screen belongs to, or `None`.
#[uniffi::export]
pub fn sh_nav_native_screen_area(screen: String) -> Option<String> {
    let area = match screen.as_str() {
        "home" | "workflows" | "workflowEditor" | "workflowRun" | "scheduled" | "learn"
        | "learnCourse" | "reports" | "http" | "appsRedirect" | "customApp" | "recorder"
        | "evals" | "prWorkbench" | "prWorkbenchDetail" | "warRoom" | "warRoomDetail"
        | "desktops" | "desktopDetail" => "home",
        "chat" | "chatDetail" | "rootLanding" => "chat",
        "spacesHome" | "spaceNew" | "spaceDetail" => "spaces",
        "knowledge" | "knowledgeGraph" | "knowledgePage" | "slidesEditor" | "designEditor" => {
            "knowledge"
        }
        "library" | "artifactDetail" | "artifactReview" => "library",
        _ => return None,
    };
    Some(area.to_string())
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            return input.to_string();
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn parse_query_items(query_str: &str) -> HashMap<String, String> {
    let mut query = HashMap::new();
    if query_str.is_empty() {
        return query;
    }
    for pair in query_str.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_k, raw_v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key = percent_decode(raw_k);
        let val = percent_decode(raw_v);
        query.entry(key).or_insert(val);
    }
    query
}

fn match_pattern(pattern: &str, segments: &[String]) -> Option<HashMap<String, String>> {
    let pieces: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let mut params = HashMap::new();
    for (i, piece) in pieces.iter().enumerate() {
        if *piece == "*" && i == pieces.len() - 1 {
            let rest: Vec<String> = segments[i..].iter().map(|s| percent_decode(s)).collect();
            params.insert("*".to_string(), rest.join("/"));
            return Some(params);
        }
        if i >= segments.len() {
            return None;
        }
        let segment = percent_decode(&segments[i]);
        if let Some(name) = piece.strip_prefix(':') {
            if segment.is_empty() {
                return None;
            }
            params.insert(name.to_string(), segment);
        } else if *piece != segment {
            return None;
        }
    }
    if pieces.len() == segments.len() {
        Some(params)
    } else {
        None
    }
}

/// Matches a single route pattern against split path segments.
#[uniffi::export]
pub fn sh_nav_match_native_route(
    pattern: String,
    segments: Vec<String>,
) -> Option<HashMap<String, String>> {
    match_pattern(&pattern, &segments)
}

/// Resolves an in-app href (e.g. `"/tickets/PAY-1?tab=runs#x"`) against ordered routes and enabled screens.
#[uniffi::export]
pub fn sh_nav_resolve_native_route(
    href: String,
    routes: Vec<ShNavRouteSpec>,
    enabled: Vec<String>,
) -> Option<ShNavRouteMatch> {
    if !href.starts_with('/') || href.starts_with("//") {
        return None;
    }
    let no_fragment = href.split('#').next().unwrap_or(&href);
    let (path, query_part) = match no_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (no_fragment, None),
    };
    let segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let query = query_part.map(parse_query_items).unwrap_or_default();
    let enabled_set: HashSet<&str> = enabled.iter().map(String::as_str).collect();

    for route in &routes {
        if !enabled_set.contains(route.screen.as_str()) {
            continue;
        }
        if let Some(params) = match_pattern(&route.pattern, &segments) {
            return Some(ShNavRouteMatch {
                screen: route.screen.clone(),
                path: path.to_string(),
                params,
                query,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_group_and_area() {
        assert_eq!(
            sh_nav_native_screen_host_group("knowledgePage".into()),
            "knowledge"
        );
        assert_eq!(sh_nav_native_screen_host_group("chatDetail".into()), "chat");
        assert_eq!(sh_nav_native_screen_host_group("home".into()), "home");
        assert_eq!(
            sh_nav_native_screen_area("http".into()),
            Some("home".into())
        );
        assert_eq!(
            sh_nav_native_screen_area("slidesEditor".into()),
            Some("knowledge".into())
        );
        assert_eq!(sh_nav_native_screen_area("browser".into()), None);
        assert_eq!(sh_nav_native_screen_area("dev".into()), None);
        assert_eq!(sh_nav_native_screen_area("calendar".into()), None);
        assert_eq!(sh_nav_native_screen_area("sheetDetail".into()), None);
        assert_eq!(sh_nav_native_screen_area("inbox".into()), None);
    }

    #[test]
    fn resolve_params_wildcard_and_query() {
        let routes = vec![
            ShNavRouteSpec {
                pattern: "/knowledge/graph".into(),
                screen: "knowledgeGraph".into(),
            },
            ShNavRouteSpec {
                pattern: "/knowledge/:id/*".into(),
                screen: "knowledgePage".into(),
            },
            ShNavRouteSpec {
                pattern: "/prs/:owner/:repo/:number".into(),
                screen: "prWorkbenchDetail".into(),
            },
        ];
        let enabled = vec![
            "knowledgeGraph".into(),
            "knowledgePage".into(),
            "prWorkbenchDetail".into(),
        ];

        let m = sh_nav_resolve_native_route(
            "/knowledge/abc/sub%20dir/page?tab=edit&tab=other#sec".into(),
            routes.clone(),
            enabled.clone(),
        )
        .unwrap();
        assert_eq!(m.screen, "knowledgePage");
        assert_eq!(m.path, "/knowledge/abc/sub%20dir/page");
        assert_eq!(m.params.get("id").map(String::as_str), Some("abc"));
        assert_eq!(m.params.get("*").map(String::as_str), Some("sub dir/page"));
        assert_eq!(m.query.get("tab").map(String::as_str), Some("edit"));

        assert!(sh_nav_resolve_native_route("//evil.com/x".into(), routes, enabled).is_none());
    }
}
