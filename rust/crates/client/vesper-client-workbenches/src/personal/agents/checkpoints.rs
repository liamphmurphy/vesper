//! Turn Checkpoints URL, file selection, and snapshot formatting helpers (`TurnCheckpointsAPI.swift`).

use serde::Deserialize;

use super::util::percent_encode_path_segment;

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "list" => Ok(format!("/chats/{escaped}/checkpoints")),
        "preview" => Ok(format!("/checkpoints/{escaped}/preview")),
        "rollback" => Ok(format!("/checkpoints/{escaped}/rollback")),
        other => Err(format!("unknown checkpoints route: {other}")),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackFileInput {
    pub path: String,
    pub default_selected: bool,
}

pub fn default_selected_paths(files: &[RollbackFileInput]) -> Vec<String> {
    files
        .iter()
        .filter(|f| f.default_selected)
        .map(|f| f.path.clone())
        .collect()
}

pub fn format_snapshot_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_string();
    }
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize)]
struct FilesReq {
    files: Vec<RollbackFileInput>,
}

#[derive(Deserialize)]
struct BytesReq {
    bytes: i64,
}

#[uniffi::export]
pub fn pe_ckpt_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "checkpoints.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        "checkpoints.default_selected_paths" => {
            let req: FilesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "paths": default_selected_paths(&req.files)
            }))
            .map_err(|e| e.to_string())
        }
        "checkpoints.format_snapshot_bytes" => {
            let req: BytesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "text": format_snapshot_bytes(req.bytes)
            }))
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown checkpoints op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_routes_and_formats_snapshots() {
        assert_eq!(
            api_route_path("list", Some("chat-1")).unwrap(),
            "/chats/chat-1/checkpoints"
        );
        assert_eq!(
            api_route_path("preview", Some("cp/1")).unwrap(),
            "/checkpoints/cp%2F1/preview"
        );
        assert_eq!(
            api_route_path("rollback", Some("cp-1")).unwrap(),
            "/checkpoints/cp-1/rollback"
        );

        let files = vec![
            RollbackFileInput {
                path: "a.swift".to_string(),
                default_selected: true,
            },
            RollbackFileInput {
                path: "b.swift".to_string(),
                default_selected: false,
            },
        ];
        assert_eq!(default_selected_paths(&files), vec!["a.swift".to_string()]);
        assert_eq!(format_snapshot_bytes(0), "0 B");
        assert_eq!(format_snapshot_bytes(512), "512 B");
        assert_eq!(format_snapshot_bytes(2048), "2.0 KB");
        assert_eq!(format_snapshot_bytes(2 * 1024 * 1024), "2.0 MB");
    }
}
