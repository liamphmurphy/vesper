//! Workspace tab-group ordering, restorable route normalization, and session layout JSON
//! normalization (`AppModel.swift`).

use crate::bridge::bridge_origin::sh_br_normalized_host;
use crate::nav::routing::{ShNavNavigationKind, sh_nav_classify_navigation};
use crate::settings::route_resolver::sh_set_route_resolve;
use serde::{Deserialize, Serialize};

/// Normalized restore plan for `AppModel.restoreOrOpenFirstWindow`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShRestoredSessionPlan {
    pub paths: Vec<String>,
    pub active_index: u32,
}

/// Tab-group descriptor used when rebuilding windows across compact/separate layouts.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShTabGroupLayoutEntry {
    pub group_id: String,
    pub active_index: u32,
    pub is_last_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionLayoutDoc {
    #[serde(default)]
    tabs: Vec<String>,
    #[serde(default)]
    active_index: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    bounds: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    split_layout: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    focused_split_leaf_index: Option<i64>,
}

fn parse_url_parts(raw: &str) -> Option<(String, Option<u16>, String, Option<String>)> {
    let (_, rest) = raw.split_once("://")?;
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if host_port.is_empty() {
        return None;
    }

    let (host, port) = if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        let host = host_port[..=end].to_string();
        let port = host_port[end + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok());
        (host, port)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        (h.to_string(), p.parse::<u16>().ok())
    } else {
        (host_port.to_string(), None)
    };

    let without_fragment = path_and_query
        .split_once('#')
        .map_or(path_and_query, |(before, _)| before);
    let (path, query) = match without_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q.to_string())),
        None => (without_fragment, None),
    };
    let normalized_path = if path.is_empty() {
        "/".to_string()
    } else {
        path.to_string()
    };
    Some((host, port, normalized_path, query))
}

/// Converts a saved tab URL into a restorable Vesper path on the current server, or `None` if
/// the URL belongs to a playground, a different host, or a settings route.
#[uniffi::export]
pub fn sh_session_restorable_path(
    raw_url: String,
    server_url: Option<String>,
    playground_ports: Vec<u16>,
) -> Option<String> {
    let (host, port, mut path, query) = parse_url_parts(&raw_url)?;
    let ports_i64: Vec<i64> = playground_ports.iter().copied().map(i64::from).collect();

    if let Some(base) = server_url {
        if sh_nav_classify_navigation(raw_url.clone(), base.clone(), ports_i64)
            == ShNavNavigationKind::Playground
        {
            return None;
        }
        let (base_host, _, _, _) = parse_url_parts(&base)?;
        if sh_br_normalized_host(host) != sh_br_normalized_host(base_host) {
            return None;
        }
    } else if sh_br_normalized_host(host) != "localhost"
        || playground_ports.contains(&port.unwrap_or(80))
    {
        return None;
    }

    if let Some(q) = query {
        path.push('?');
        path.push_str(&q);
    }
    if sh_set_route_resolve(path.clone()).is_some() {
        return None;
    }
    Some(path)
}

/// Filters saved tab URLs into restorable paths, defaulting to `["/"]`, and clamps `active_index`.
#[uniffi::export]
pub fn sh_session_plan_restore(
    saved_tabs: Vec<String>,
    saved_active_index: i64,
    server_url: Option<String>,
    playground_ports: Vec<u16>,
) -> ShRestoredSessionPlan {
    let mut paths: Vec<String> = saved_tabs
        .into_iter()
        .filter_map(|raw| {
            sh_session_restorable_path(raw, server_url.clone(), playground_ports.clone())
        })
        .collect();
    if paths.is_empty() {
        paths.push("/".to_string());
    }
    let active_index = if saved_active_index >= 0 && (saved_active_index as usize) < paths.len() {
        saved_active_index as u32
    } else {
        0
    };
    ShRestoredSessionPlan {
        paths,
        active_index,
    }
}

/// Parses, normalizes, and re-serializes a session layout JSON payload so restored tabs and
/// active index are always valid.
#[uniffi::export]
pub fn sh_session_normalize_json(
    raw_json: String,
    server_url: Option<String>,
    playground_ports: Vec<u16>,
) -> Option<String> {
    let mut doc: SessionLayoutDoc = serde_json::from_str(&raw_json).ok()?;
    let plan = sh_session_plan_restore(doc.tabs, doc.active_index, server_url, playground_ports);
    doc.tabs = plan.paths;
    doc.active_index = i64::from(plan.active_index);
    serde_json::to_string(&doc).ok()
}

/// Orders tab groups so the last-key window group is placed last (frontmost on rebuild),
/// preserving relative order of all other groups.
#[uniffi::export]
pub fn sh_session_order_tab_groups(
    mut groups: Vec<ShTabGroupLayoutEntry>,
) -> Vec<ShTabGroupLayoutEntry> {
    groups.sort_by_key(|g| g.is_last_key);
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_restorable_paths_and_clamps_active_index() {
        let plan = sh_session_plan_restore(
            vec![
                "http://localhost:8080/home".into(),
                "http://localhost:8080/settings/general".into(),
                "http://localhost:3100/playground".into(),
                "https://example.com/other".into(),
                "http://127.0.0.1:9000/chats/1?tab=runs".into(),
            ],
            4,
            Some("http://localhost:8080".into()),
            vec![3100],
        );
        assert_eq!(plan.paths, vec!["/home", "/chats/1?tab=runs"]);
        assert_eq!(plan.active_index, 0);
    }

    #[test]
    fn normalizes_session_json() {
        let raw =
            r#"{"tabs":["http://localhost:8080/home","http://localhost:3100/pg"],"activeIndex":5}"#;
        let normalized =
            sh_session_normalize_json(raw.into(), Some("http://localhost:8080".into()), vec![3100]);
        assert_eq!(
            normalized.as_deref(),
            Some(r#"{"tabs":["/home"],"activeIndex":0}"#)
        );
    }

    #[test]
    fn orders_last_key_group_last() {
        let ordered = sh_session_order_tab_groups(vec![
            ShTabGroupLayoutEntry {
                group_id: "g1".into(),
                active_index: 0,
                is_last_key: true,
            },
            ShTabGroupLayoutEntry {
                group_id: "g2".into(),
                active_index: 1,
                is_last_key: false,
            },
            ShTabGroupLayoutEntry {
                group_id: "g3".into(),
                active_index: 0,
                is_last_key: false,
            },
        ]);
        let ids: Vec<&str> = ordered.iter().map(|g| g.group_id.as_str()).collect();
        assert_eq!(ids, vec!["g2", "g3", "g1"]);
    }
}
