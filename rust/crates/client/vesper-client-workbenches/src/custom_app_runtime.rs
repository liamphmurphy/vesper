//! Portable SQL DDL detection, capability approval queue rules, Nix/mount input parsing,
//! HLS/media relay URL selection, and nav/icon resolution for `CustomAppScreen`.

use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

/// Capability mode mirroring `API.CustomAppCapabilityMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum WbCustomAppCapabilityMode {
    Allowed,
    RequiresApproval,
    Denied,
}

/// Evaluation decision for a custom app capability check.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum WbCustomAppCapabilityDecision {
    Allow,
    Deny { error: String },
    RequireApproval,
}

/// Minimal projection of a queued approval item for head-of-queue selection.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WbCustomAppApprovalItem {
    pub id: String,
    pub seq: i64,
    pub reload: i64,
}

/// Result of parsing comma/whitespace-separated Nix package names.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum WbCustomAppNixParseResult {
    Empty,
    Ok {
        packages: Vec<String>,
        capability_keys: Vec<String>,
    },
    Invalid {
        error: String,
    },
}

/// Result of parsing a `name=/path` host mount input string.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum WbCustomAppMountParseResult {
    Ok { name: String, path: String },
    Invalid { error: String },
}

fn ddl_regex() -> Option<&'static Regex> {
    static DDL_RE: OnceLock<Option<Regex>> = OnceLock::new();
    DDL_RE
        .get_or_init(|| Regex::new(r"(?i)\b(create|alter|drop)\b").ok())
        .as_ref()
}

fn is_valid_nix_package(name: &str) -> bool {
    if name == "." || name == ".." || name.contains("..") {
        return false;
    }
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'+' | b'-'))
}

fn is_valid_mount_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 48
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

fn is_valid_host_mount_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.starts_with('/') || (trimmed.starts_with("~/") && trimmed.chars().count() > 2)
}

/// Returns `true` if any SQL query in `queries` contains a DDL statement (`CREATE`, `ALTER`, or `DROP`).
#[uniffi::export]
pub fn wb_custom_app_contains_sql_ddl(queries: Vec<String>) -> bool {
    let Some(re) = ddl_regex() else {
        return false;
    };
    queries.iter().any(|q| re.is_match(q))
}

/// Evaluates whether a capability invocation should be allowed, denied with a standard error
/// message, or queued for user approval.
#[uniffi::export]
pub fn wb_custom_app_evaluate_capability(
    mode: WbCustomAppCapabilityMode,
    slug: String,
    capability: String,
) -> WbCustomAppCapabilityDecision {
    match mode {
        WbCustomAppCapabilityMode::Allowed => WbCustomAppCapabilityDecision::Allow,
        WbCustomAppCapabilityMode::Denied => WbCustomAppCapabilityDecision::Deny {
            error: format!("capability {capability} is denied for custom app \"{slug}\""),
        },
        WbCustomAppCapabilityMode::RequiresApproval => {
            WbCustomAppCapabilityDecision::RequireApproval
        }
    }
}

/// Returns the `id` of the first queued approval matching `(current_seq, reload_key)`.
#[uniffi::export]
pub fn wb_custom_app_head_approval_id(
    items: Vec<WbCustomAppApprovalItem>,
    current_seq: i64,
    reload_key: i64,
) -> Option<String> {
    items
        .into_iter()
        .find(|item| item.seq == current_seq && item.reload == reload_key)
        .map(|item| item.id)
}

/// Returns `true` if a state record (`runtimeError`, `pendingDockPrompt`, etc.) belongs to the
/// current app version and reload generation.
#[uniffi::export]
pub fn wb_custom_app_is_state_current(
    state_seq: i64,
    state_reload: i64,
    app_seq: i64,
    reload_key: i64,
) -> bool {
    state_seq == app_seq && state_reload == reload_key
}

/// Parses and validates comma/whitespace-separated Nix package names, returning `nix:<pkg>` capability keys.
#[uniffi::export]
pub fn wb_custom_app_parse_nix_packages(input: String) -> WbCustomAppNixParseResult {
    let names: Vec<String> = input
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if names.is_empty() {
        return WbCustomAppNixParseResult::Empty;
    }
    for pkg in &names {
        if !is_valid_nix_package(pkg) {
            return WbCustomAppNixParseResult::Invalid {
                error: format!("Invalid Nix package name: \"{pkg}\""),
            };
        }
    }
    let capability_keys = names.iter().map(|pkg| format!("nix:{pkg}")).collect();
    WbCustomAppNixParseResult::Ok {
        packages: names,
        capability_keys,
    }
}

/// Parses and validates a `name=/absolute/path` or `name=~/path` host mount specification.
#[uniffi::export]
pub fn wb_custom_app_parse_mount_input(input: String) -> WbCustomAppMountParseResult {
    let Some((raw_name, raw_path)) = input.split_once('=') else {
        return WbCustomAppMountParseResult::Invalid {
            error: "Enter name=/absolute/path or name=~/path".to_string(),
        };
    };
    let name = raw_name.trim();
    let path = raw_path.trim();
    if !is_valid_mount_name(name) || !is_valid_host_mount_path(path) {
        return WbCustomAppMountParseResult::Invalid {
            error: "Enter name=/absolute/path or name=~/path".to_string(),
        };
    }
    WbCustomAppMountParseResult::Ok {
        name: name.to_string(),
        path: path.to_string(),
    }
}

/// Applies a mount update: removes `name` if `path` is empty/whitespace, otherwise sets `name -> trimmed path`.
#[uniffi::export]
pub fn wb_custom_app_apply_mount(
    mut mounts: HashMap<String, String>,
    name: String,
    path: String,
) -> HashMap<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        mounts.remove(&name);
    } else {
        mounts.insert(name, trimmed.to_string());
    }
    mounts
}

/// Formats the Nix profile sync status message for the Permissions inspector.
#[uniffi::export]
pub fn wb_custom_app_format_nix_sync_status(
    materialized: bool,
    package_count: u32,
    pending_approval_count: u32,
    message: Option<String>,
) -> String {
    if materialized {
        format!("Materialized {package_count} package(s)")
    } else if pending_approval_count > 0 {
        format!("{pending_approval_count} package(s) awaiting approval")
    } else {
        message.unwrap_or_else(|| "Profile up to date".to_string())
    }
}

/// Selects the preferred relay URL for HLS or local media playback (LAN URL if non-empty, else loopback).
#[uniffi::export]
pub fn wb_custom_app_select_relay_url(lan_url: String, loopback_url: String) -> String {
    if lan_url.is_empty() {
        loopback_url
    } else {
        lan_url
    }
}

/// Resolves the active navigation item ID, falling back to the first item when `active_nav` is absent.
#[uniffi::export]
pub fn wb_custom_app_resolve_active_nav(
    nav_ids: Vec<String>,
    active_nav: Option<String>,
) -> Option<String> {
    if let Some(active) = active_nav
        && nav_ids.iter().any(|id| id == &active)
    {
        return Some(active);
    }
    nav_ids.into_iter().next()
}

/// Maps a custom app manifest icon name to its macOS SF Symbol name.
#[uniffi::export]
pub fn wb_custom_app_sf_symbol_for_icon(icon: String) -> String {
    match icon.as_str() {
        "dollar" => "dollarsign.circle",
        "board" => "rectangle.3.group",
        "graph" => "point.3.connected.trianglepath.dotted",
        "bolt" => "bolt",
        "compass" => "compass.drawing",
        "briefcase" => "briefcase",
        "server" => "server.rack",
        "clock" => "clock",
        "tickets" => "ticket",
        "gamepad" => "gamecontroller",
        "dice" => "dice",
        _ => "square.grid.2x2",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_ddl_detection_matches_create_alter_drop() {
        assert!(wb_custom_app_contains_sql_ddl(vec![
            "CREATE TABLE items (id INT)".into()
        ]));
        assert!(wb_custom_app_contains_sql_ddl(vec![
            "SELECT * FROM items".into(),
            "alter table items add column name text".into(),
        ]));
        assert!(wb_custom_app_contains_sql_ddl(vec![
            "DROP INDEX idx_items".into()
        ]));
        assert!(!wb_custom_app_contains_sql_ddl(vec![
            "SELECT created_at FROM items".into(),
            "INSERT INTO items VALUES (1)".into(),
        ]));
    }

    #[test]
    fn capability_evaluation_and_queue_head() {
        assert_eq!(
            wb_custom_app_evaluate_capability(
                WbCustomAppCapabilityMode::Allowed,
                "demo".into(),
                "app.ws:outbound".into()
            ),
            WbCustomAppCapabilityDecision::Allow
        );
        assert_eq!(
            wb_custom_app_evaluate_capability(
                WbCustomAppCapabilityMode::Denied,
                "demo".into(),
                "app.ws:outbound".into()
            ),
            WbCustomAppCapabilityDecision::Deny {
                error: "capability app.ws:outbound is denied for custom app \"demo\"".into()
            }
        );

        let head = wb_custom_app_head_approval_id(
            vec![
                WbCustomAppApprovalItem {
                    id: "old".into(),
                    seq: 1,
                    reload: 0,
                },
                WbCustomAppApprovalItem {
                    id: "cur".into(),
                    seq: 2,
                    reload: 1,
                },
            ],
            2,
            1,
        );
        assert_eq!(head.as_deref(), Some("cur"));
    }

    #[test]
    fn nix_and_mount_parsing() {
        assert_eq!(
            wb_custom_app_parse_nix_packages("yt-dlp, ffmpeg python3".into()),
            WbCustomAppNixParseResult::Ok {
                packages: vec!["yt-dlp".into(), "ffmpeg".into(), "python3".into()],
                capability_keys: vec![
                    "nix:yt-dlp".into(),
                    "nix:ffmpeg".into(),
                    "nix:python3".into()
                ],
            }
        );
        assert!(matches!(
            wb_custom_app_parse_nix_packages("ok, ../bad".into()),
            WbCustomAppNixParseResult::Invalid { .. }
        ));
        assert_eq!(
            wb_custom_app_parse_nix_packages(" , ".into()),
            WbCustomAppNixParseResult::Empty
        );

        assert_eq!(
            wb_custom_app_parse_mount_input("media = ~/Movies".into()),
            WbCustomAppMountParseResult::Ok {
                name: "media".into(),
                path: "~/Movies".into(),
            }
        );
        assert!(matches!(
            wb_custom_app_parse_mount_input("BadName=/tmp".into()),
            WbCustomAppMountParseResult::Invalid { .. }
        ));
    }

    #[test]
    fn relay_url_nav_and_icon_helpers() {
        assert_eq!(
            wb_custom_app_select_relay_url(
                "http://192.168.1.5:9000".into(),
                "http://127.0.0.1:9000".into()
            ),
            "http://192.168.1.5:9000"
        );
        assert_eq!(
            wb_custom_app_select_relay_url("".into(), "http://127.0.0.1:9000".into()),
            "http://127.0.0.1:9000"
        );
        assert_eq!(
            wb_custom_app_resolve_active_nav(vec!["a".into(), "b".into()], Some("b".into())),
            Some("b".into())
        );
        assert_eq!(
            wb_custom_app_resolve_active_nav(vec!["a".into(), "b".into()], Some("z".into())),
            Some("a".into())
        );
        assert_eq!(
            wb_custom_app_sf_symbol_for_icon("gamepad".into()),
            "gamecontroller"
        );
        assert_eq!(
            wb_custom_app_sf_symbol_for_icon("unknown".into()),
            "square.grid.2x2"
        );
    }
}
