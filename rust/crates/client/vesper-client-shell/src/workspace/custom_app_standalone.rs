//! Standalone Custom App window and permissions logic (`CustomAppStandaloneLogic.swift`).

use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCustomAppCapabilitySpec {
    pub key: String,
    pub label: String,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCustomAppCapabilityEntry {
    pub key: String,
    pub label: String,
    pub hint: String,
    pub group: String,
    pub mode: String,
    pub requested: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCustomAppMountRequest {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCustomAppMountEntry {
    pub name: String,
    pub host_path: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCustomAppPermissionsSnapshot {
    pub os_capabilities: Vec<ShWsCustomAppCapabilityEntry>,
    pub bridge_capabilities: Vec<ShWsCustomAppCapabilityEntry>,
    pub external_capabilities: Vec<ShWsCustomAppCapabilityEntry>,
    pub mounts: Vec<ShWsCustomAppMountEntry>,
    pub allowed_count: i64,
    pub ask_count: i64,
    pub pending_request_count: i64,
}

const BUILT_IN_BRIDGE_KEYS: &[(&str, &str, &str)] = &[
    (
        "vesper.api:read",
        "Vesper API · Read",
        "GET requests to Vesper REST APIs",
    ),
    (
        "vesper.api:write",
        "Vesper API · Write",
        "POST, PATCH, PUT, DELETE requests to Vesper APIs",
    ),
    (
        "app.http:outbound",
        "Outbound HTTPS",
        "Public HTTPS fetches and remote image proxy",
    ),
    (
        "app.ws:outbound",
        "Outbound WebSockets",
        "Public WSS connections proxied for the app UI",
    ),
    (
        "app.media:download",
        "Download videos",
        "Save direct video files locally in Vesper",
    ),
    (
        "app.media:relay",
        "AirPlay / HLS relay",
        "Serve filtered HLS playlists on your local network",
    ),
];

#[uniffi::export]
pub fn sh_ws_custom_app_standalone_path(slug: String) -> String {
    format!("/apps/{slug}?standalone=1")
}

#[uniffi::export]
pub fn sh_ws_custom_app_workbench_path(slug: String) -> String {
    format!("/apps/{slug}")
}

#[uniffi::export]
pub fn sh_ws_custom_app_frame_autosave_name(slug: String) -> String {
    format!("VesperCustomAppWindow.{slug}")
}

#[uniffi::export]
pub fn sh_ws_custom_app_vm_state_label(state: String) -> String {
    match state.as_str() {
        "running" => "Running".to_string(),
        "paused" => "Paused".to_string(),
        _ => "Stopped".to_string(),
    }
}

#[uniffi::export]
pub fn sh_ws_custom_app_is_pending_request(mode: String, requested: Option<String>) -> bool {
    match requested.as_deref() {
        Some(req) if req != "denied" => mode != "allowed",
        _ => false,
    }
}

#[uniffi::export]
pub fn sh_ws_custom_app_vm_endpoint_path(slug: String, suffix: String) -> String {
    let encoded = percent_encode_url_path(&slug);
    if suffix.is_empty() {
        format!("/api/v1/custom-apps/{encoded}/vm")
    } else {
        format!("/api/v1/custom-apps/{encoded}/vm/{suffix}")
    }
}

fn percent_encode_url_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn describe_external_capability(key: &str) -> (String, String) {
    if let Some(pkg) = key.strip_prefix("nix:") {
        return (
            format!("Nix · {pkg}"),
            format!("Run nixpkgs#{pkg} in a background tool job"),
        );
    }
    if let Some(handle) = key.strip_prefix("secret:") {
        return (
            format!("Secret · {handle}"),
            "Authenticated secretFetch calls using this Vesper secret".to_string(),
        );
    }
    if let Some(rest) = key.strip_prefix("mcp:") {
        return (
            format!("MCP · {rest}"),
            "Invoke connector MCP tools".to_string(),
        );
    }
    (key.to_string(), "Requested by app manifest".to_string())
}

#[uniffi::export]
pub fn sh_ws_custom_app_build_permissions(
    os_specs: Vec<ShWsCustomAppCapabilitySpec>,
    granted: HashMap<String, String>,
    requested: HashMap<String, String>,
    requested_mounts: Vec<ShWsCustomAppMountRequest>,
    configured_mounts: HashMap<String, String>,
) -> ShWsCustomAppPermissionsSnapshot {
    let mut built_in_set: HashSet<String> = HashSet::new();

    let os_capabilities: Vec<ShWsCustomAppCapabilityEntry> = os_specs
        .into_iter()
        .map(|cap| {
            built_in_set.insert(cap.key.clone());
            ShWsCustomAppCapabilityEntry {
                mode: granted
                    .get(&cap.key)
                    .cloned()
                    .unwrap_or_else(|| "denied".to_string()),
                requested: requested.get(&cap.key).cloned(),
                key: cap.key,
                label: cap.label,
                hint: cap.hint,
                group: "os".to_string(),
            }
        })
        .collect();

    let bridge_capabilities: Vec<ShWsCustomAppCapabilityEntry> = BUILT_IN_BRIDGE_KEYS
        .iter()
        .map(|&(key, label, hint)| {
            built_in_set.insert(key.to_string());
            ShWsCustomAppCapabilityEntry {
                key: key.to_string(),
                label: label.to_string(),
                hint: hint.to_string(),
                group: "bridge".to_string(),
                mode: granted
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| "denied".to_string()),
                requested: requested.get(key).cloned(),
            }
        })
        .collect();

    let mut extra_keys: BTreeSet<String> = BTreeSet::new();
    for key in requested.keys().chain(granted.keys()) {
        if !key.starts_with("app.sql:") && !built_in_set.contains(key) {
            extra_keys.insert(key.clone());
        }
    }

    let external_capabilities: Vec<ShWsCustomAppCapabilityEntry> = extra_keys
        .into_iter()
        .map(|key| {
            let (label, hint) = describe_external_capability(&key);
            let mode = granted
                .get(&key)
                .cloned()
                .unwrap_or_else(|| "denied".to_string());
            let req = requested.get(&key).cloned();
            ShWsCustomAppCapabilityEntry {
                key,
                label,
                hint,
                group: "external".to_string(),
                mode,
                requested: req,
            }
        })
        .collect();

    let mut seen_mounts: HashSet<String> = HashSet::new();
    let mut mounts: Vec<ShWsCustomAppMountEntry> = Vec::new();
    for req in requested_mounts {
        if req.name.is_empty() || !seen_mounts.insert(req.name.clone()) {
            continue;
        }
        let host_path = configured_mounts.get(&req.name).cloned();
        mounts.push(ShWsCustomAppMountEntry {
            name: req.name,
            host_path,
            description: req.description,
        });
    }
    let mut sorted_configured: Vec<String> = configured_mounts.keys().cloned().collect();
    sorted_configured.sort();
    for name in sorted_configured {
        if seen_mounts.insert(name.clone()) {
            let host_path = configured_mounts.get(&name).cloned();
            mounts.push(ShWsCustomAppMountEntry {
                name,
                host_path,
                description: None,
            });
        }
    }

    let all_caps = os_capabilities
        .iter()
        .chain(bridge_capabilities.iter())
        .chain(external_capabilities.iter());
    let allowed_count = all_caps.clone().filter(|c| c.mode == "allowed").count() as i64;
    let ask_count = all_caps
        .clone()
        .filter(|c| c.mode == "requires_approval")
        .count() as i64;
    let pending_caps = all_caps
        .filter(|c| sh_ws_custom_app_is_pending_request(c.mode.clone(), c.requested.clone()))
        .count() as i64;
    let pending_mounts = mounts
        .iter()
        .filter(|m| {
            m.host_path
                .as_deref()
                .map(|p| p.trim().is_empty())
                .unwrap_or(true)
        })
        .count() as i64;

    ShWsCustomAppPermissionsSnapshot {
        os_capabilities,
        bridge_capabilities,
        external_capabilities,
        mounts,
        allowed_count,
        ask_count,
        pending_request_count: pending_caps + pending_mounts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_permissions_groups_and_counts_pending() {
        let os_specs = vec![
            ShWsCustomAppCapabilitySpec {
                key: "os.notifications".into(),
                label: "Notifications".into(),
                hint: "Send notifications".into(),
            },
            ShWsCustomAppCapabilitySpec {
                key: "os.clipboard".into(),
                label: "Clipboard".into(),
                hint: "Read/write clipboard".into(),
            },
            ShWsCustomAppCapabilitySpec {
                key: "os.file_picker".into(),
                label: "File Picker".into(),
                hint: "Pick files".into(),
            },
        ];
        let granted = HashMap::from([
            ("os.notifications".into(), "allowed".into()),
            ("os.clipboard".into(), "requires_approval".into()),
            ("vesper.api:read".into(), "allowed".into()),
            ("secret:stripe".into(), "requires_approval".into()),
            ("app.sql:read".into(), "allowed".into()),
        ]);
        let requested = HashMap::from([
            ("os.notifications".into(), "requires_approval".into()),
            ("os.clipboard".into(), "requires_approval".into()),
            ("vesper.api:read".into(), "allowed".into()),
            ("nix:ffmpeg".into(), "requires_approval".into()),
            ("app.sql:read".into(), "allowed".into()),
        ]);
        let req_mounts = vec![
            ShWsCustomAppMountRequest {
                name: "receipts".into(),
                description: Some("Imported CSVs".into()),
            },
            ShWsCustomAppMountRequest {
                name: "archive".into(),
                description: Some("Reference notes".into()),
            },
        ];
        let conf_mounts = HashMap::from([("receipts".into(), "/Users/liam/Receipts".into())]);

        let snap = sh_ws_custom_app_build_permissions(
            os_specs,
            granted,
            requested,
            req_mounts,
            conf_mounts,
        );
        assert_eq!(snap.external_capabilities.len(), 2);
        assert_eq!(snap.external_capabilities[0].key, "nix:ffmpeg");
        assert_eq!(snap.external_capabilities[0].label, "Nix · ffmpeg");
        assert_eq!(snap.external_capabilities[1].key, "secret:stripe");
        assert_eq!(snap.external_capabilities[1].label, "Secret · stripe");
        assert_eq!(snap.allowed_count, 2);
        assert_eq!(snap.ask_count, 2);
        assert_eq!(snap.pending_request_count, 3);
    }

    #[test]
    fn paths_and_vm_labels() {
        assert_eq!(
            sh_ws_custom_app_standalone_path("budget".into()),
            "/apps/budget?standalone=1"
        );
        assert_eq!(
            sh_ws_custom_app_workbench_path("budget".into()),
            "/apps/budget"
        );
        assert_eq!(
            sh_ws_custom_app_frame_autosave_name("budget".into()),
            "VesperCustomAppWindow.budget"
        );
        assert_eq!(sh_ws_custom_app_vm_state_label("running".into()), "Running");
        assert_eq!(sh_ws_custom_app_vm_state_label("paused".into()), "Paused");
        assert_eq!(sh_ws_custom_app_vm_state_label("other".into()), "Stopped");
        assert_eq!(
            sh_ws_custom_app_vm_endpoint_path("budget".into(), "stop".into()),
            "/api/v1/custom-apps/budget/vm/stop"
        );
    }
}
