//! Knowledge Folder Sync display, label, path, and API route helpers (`FolderSyncAPI.swift`).

use serde::Deserialize;

use super::util::percent_encode_path_segment;

pub fn display_path(local_path: &str, home_dir: &str) -> String {
    if !home_dir.is_empty()
        && let Some(rest) = local_path.strip_prefix(home_dir)
    {
        return format!("~{rest}");
    }
    local_path.to_string()
}

pub fn folder_name(local_path: &str) -> String {
    if local_path.is_empty() {
        return String::new();
    }
    let trimmed = local_path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    match trimmed.rsplit_once('/') {
        Some((_, last)) if !last.is_empty() => last.to_string(),
        _ => trimmed.to_string(),
    }
}

pub fn direction_label(direction: &str) -> &'static str {
    match direction {
        "pull_only" => "Disk → Vesper",
        "push_only" => "Vesper → Disk",
        _ => "Two-Way",
    }
}

pub fn policy_label(conflict_policy: &str) -> &'static str {
    match conflict_policy {
        "local_wins" => "Local wins",
        "vesper_wins" => "Vesper wins",
        _ => "Keep both",
    }
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "syncs" => Ok("/knowledge/folder-syncs".to_string()),
        "sync" => Ok(format!("/knowledge/folder-syncs/{escaped}")),
        "sync_now" => Ok(format!("/knowledge/folder-syncs/{escaped}/sync")),
        "conflicts" => Ok(format!("/knowledge/folder-syncs/{escaped}/conflicts")),
        "resolve_conflict" => Ok(format!(
            "/knowledge/folder-syncs/conflicts/{escaped}/resolve"
        )),
        other => Err(format!("unknown folder_sync route: {other}")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisplayPathReq {
    local_path: String,
    #[serde(default)]
    home_dir: String,
}

#[derive(Deserialize)]
struct ValueReq {
    value: String,
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[uniffi::export]
pub fn pe_sync_display_path(local_path: String, home_dir: String) -> String {
    display_path(&local_path, &home_dir)
}

#[uniffi::export]
pub fn pe_sync_folder_name(local_path: String) -> String {
    folder_name(&local_path)
}

#[uniffi::export]
pub fn pe_sync_direction_label(direction: String) -> String {
    direction_label(&direction).to_string()
}

#[uniffi::export]
pub fn pe_sync_policy_label(conflict_policy: String) -> String {
    policy_label(&conflict_policy).to_string()
}

#[uniffi::export]
pub fn pe_sync_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "folder_sync.display_path" => {
            let req: DisplayPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "path": display_path(&req.local_path, &req.home_dir)
            }))
            .map_err(|e| e.to_string())
        }
        "folder_sync.folder_name" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "name": folder_name(&req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "folder_sync.direction_label" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "label": direction_label(&req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "folder_sync.policy_label" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "label": policy_label(&req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "folder_sync.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown folder_sync op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_paths_names_and_labels() {
        assert_eq!(display_path("/Users/liam/Vault", "/Users/liam"), "~/Vault");
        assert_eq!(
            display_path("/tmp/obsidian-vault", "/Users/liam"),
            "/tmp/obsidian-vault"
        );
        assert_eq!(folder_name("/tmp/obsidian-vault"), "obsidian-vault");
        assert_eq!(folder_name("/tmp/obsidian-vault/"), "obsidian-vault");
        assert_eq!(folder_name("/"), "/");
        assert_eq!(folder_name(""), "");

        assert_eq!(direction_label("pull_only"), "Disk → Vesper");
        assert_eq!(direction_label("push_only"), "Vesper → Disk");
        assert_eq!(direction_label("bidirectional"), "Two-Way");

        assert_eq!(policy_label("local_wins"), "Local wins");
        assert_eq!(policy_label("vesper_wins"), "Vesper wins");
        assert_eq!(policy_label("keep_both"), "Keep both");

        assert_eq!(
            api_route_path("resolve_conflict", Some("cf-1")).unwrap(),
            "/knowledge/folder-syncs/conflicts/cf-1/resolve"
        );
    }
}
