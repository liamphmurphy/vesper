//! Browser Extension API path & payload helpers (`BrowserAPI.swift`).

use serde::{Deserialize, Serialize};

use super::url_util::percent_encode_path_segment;

pub fn extension_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let subpath = match route {
        "config" => "config".to_string(),
        "shares" => "shares".to_string(),
        "get_share" => {
            let escaped = percent_encode_path_segment(id.unwrap_or_default());
            format!("shares/{escaped}")
        }
        "send_snapshot" => {
            let escaped = percent_encode_path_segment(id.unwrap_or_default());
            format!("shares/{escaped}/snapshot")
        }
        "stop_share" => {
            let escaped = percent_encode_path_segment(id.unwrap_or_default());
            format!("shares/{escaped}/stop")
        }
        "ask" => "ask".to_string(),
        "clip" => "clip".to_string(),
        "add_never_share" => "never-share".to_string(),
        "remove_never_share" => {
            let escaped = percent_encode_path_segment(id.unwrap_or_default());
            format!("never-share/{escaped}")
        }
        other => return Err(format!("unknown browser extension route: {other}")),
    };
    Ok(format!("/api/v1/browser-extension/{subpath}"))
}

pub fn normalize_share_until(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "page".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn normalize_stop_reason(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "person".to_string()
    } else {
        trimmed.to_string()
    }
}

// MARK: - Typed UniFFI exports

#[uniffi::export]
pub fn br_api_extension_route_path(route: String, id: Option<String>) -> Option<String> {
    extension_route_path(&route, id.as_deref()).ok()
}

#[uniffi::export]
pub fn br_api_stop_share_body(reason: String) -> String {
    let normalized = normalize_stop_reason(&reason);
    serde_json::json!({ "reason": normalized }).to_string()
}

#[uniffi::export]
pub fn br_api_add_never_share_body(host: String) -> String {
    serde_json::json!({ "host": host }).to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RoutePathReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Serialize)]
struct PathResp {
    path: String,
}

#[derive(Deserialize)]
struct StopShareBodyReq {
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct HostBodyReq {
    host: String,
}

#[derive(Serialize)]
struct JsonBodyResp {
    body: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "api.extension_route_path" => {
            let req: RoutePathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = extension_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&PathResp { path }).map_err(|e| e.to_string())
        }
        "api.stop_share_body" => {
            let req: StopShareBodyReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let reason = normalize_stop_reason(&req.reason);
            let body = serde_json::json!({ "reason": reason }).to_string();
            serde_json::to_string(&JsonBodyResp { body }).map_err(|e| e.to_string())
        }
        "api.add_never_share_body" => {
            let req: HostBodyReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let body = serde_json::json!({ "host": req.host }).to_string();
            serde_json::to_string(&JsonBodyResp { body }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown api op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_escaped_extension_paths() {
        assert_eq!(
            extension_route_path("config", None).unwrap(),
            "/api/v1/browser-extension/config"
        );
        assert_eq!(
            extension_route_path("get_share", Some("share/1")).unwrap(),
            "/api/v1/browser-extension/shares/share%2F1"
        );
        assert_eq!(
            extension_route_path("send_snapshot", Some("s1")).unwrap(),
            "/api/v1/browser-extension/shares/s1/snapshot"
        );
        assert_eq!(
            extension_route_path("stop_share", Some("s1")).unwrap(),
            "/api/v1/browser-extension/shares/s1/stop"
        );
        assert_eq!(
            extension_route_path("remove_never_share", Some("example.com")).unwrap(),
            "/api/v1/browser-extension/never-share/example.com"
        );
    }

    #[test]
    fn normalizes_stop_and_until_defaults() {
        assert_eq!(normalize_share_until(""), "page");
        assert_eq!(normalize_share_until("stop"), "stop");
        assert_eq!(normalize_stop_reason("  "), "person");
        assert_eq!(normalize_stop_reason("tab_closed"), "tab_closed");
    }
}
