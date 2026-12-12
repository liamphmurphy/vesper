//! Shared Desktop VM Terminal helpers (`DevTerminalView.swift` & `DevTerminalConnection.swift`).

use serde::{Deserialize, Serialize};

use super::util::base64_decode;

pub const OSC52_MAX_PAYLOAD: usize = 1 << 20;

fn bracket_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

pub fn origin(scheme: Option<&str>, host: Option<&str>, port: Option<i64>) -> Option<String> {
    let scheme = scheme.filter(|s| !s.is_empty())?.to_ascii_lowercase();
    let host = host.filter(|h| !h.is_empty())?;
    let bracketed = bracket_host(host);
    match port {
        Some(p) => Some(format!("{scheme}://{bracketed}:{p}")),
        None => Some(format!("{scheme}://{bracketed}")),
    }
}

pub fn resize_message(cols: i64, rows: i64) -> String {
    format!(
        "{{\"type\":\"resize\",\"cols\":{},\"rows\":{}}}",
        cols.max(1),
        rows.max(1)
    )
}

pub fn is_fullscreen_shortcut(
    key: &str,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
) -> bool {
    if !(command || control) || !shift || option {
        return false;
    }
    key == "\r" || key == "\u{3}"
}

pub fn osc52_text_from_base64(base64_data: &str) -> Option<String> {
    let bytes = base64_decode(base64_data)?;
    if bytes.is_empty() || bytes.len() > OSC52_MAX_PAYLOAD / 4 * 3 {
        return None;
    }
    String::from_utf8(bytes).ok()
}

pub fn wants_secure_input(enabled: bool, terminal_focused: bool, window_is_key: bool) -> bool {
    enabled && terminal_focused && window_is_key
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EnTlTermConnection {
    Connecting,
    Connected,
    Disconnected,
}

#[uniffi::export]
pub fn en_tl_term_origin(
    scheme: Option<String>,
    host: Option<String>,
    port: Option<i64>,
) -> Option<String> {
    origin(scheme.as_deref(), host.as_deref(), port)
}

#[uniffi::export]
pub fn en_tl_term_resize_message(cols: i64, rows: i64) -> String {
    resize_message(cols, rows)
}

#[uniffi::export]
pub fn en_tl_term_is_fullscreen_shortcut(
    key: String,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
) -> bool {
    is_fullscreen_shortcut(&key, command, control, option, shift)
}

#[uniffi::export]
pub fn en_tl_term_osc52_text(content: Vec<u8>) -> Option<String> {
    if content.is_empty() || content.len() > OSC52_MAX_PAYLOAD / 4 * 3 {
        return None;
    }
    String::from_utf8(content).ok()
}

#[uniffi::export]
pub fn en_tl_term_wants_secure_input(
    enabled: bool,
    terminal_focused: bool,
    window_is_key: bool,
) -> bool {
    wants_secure_input(enabled, terminal_focused, window_is_key)
}

// MARK: - Wire DTOs & Dispatch

#[derive(Deserialize)]
struct OriginReq {
    #[serde(default)]
    scheme: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<i64>,
}

#[derive(Deserialize)]
struct ResizeReq {
    cols: i64,
    rows: i64,
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Deserialize)]
struct FullscreenShortcutReq {
    key: String,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SecureInputReq {
    enabled: bool,
    terminal_focused: bool,
    window_is_key: bool,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "terminal.origin" => {
            let req: OriginReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: origin(req.scheme.as_deref(), req.host.as_deref(), req.port),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.resize_message" => {
            let req: ResizeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: resize_message(req.cols, req.rows),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.is_fullscreen_shortcut" => {
            let req: FullscreenShortcutReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_fullscreen_shortcut(
                    &req.key,
                    req.command,
                    req.control,
                    req.option,
                    req.shift,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.osc52_text" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: osc52_text_from_base64(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.wants_secure_input" => {
            let req: SecureInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: wants_secure_input(req.enabled, req.terminal_focused, req.window_is_key),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown terminal op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_resize_and_terminal_helpers() {
        assert_eq!(
            origin(Some("HTTP"), Some("127.0.0.1"), Some(43117)).as_deref(),
            Some("http://127.0.0.1:43117")
        );
        assert_eq!(
            origin(Some("http"), Some("::1"), Some(8092)).as_deref(),
            Some("http://[::1]:8092")
        );
        assert_eq!(
            origin(Some("https"), Some("vesper.example.com"), None).as_deref(),
            Some("https://vesper.example.com")
        );
        assert_eq!(
            resize_message(132, 0),
            r#"{"type":"resize","cols":132,"rows":1}"#
        );

        assert!(is_fullscreen_shortcut("\r", true, false, false, true));
        assert!(!is_fullscreen_shortcut("\r", true, false, true, true));
        assert!(!is_fullscreen_shortcut("f", true, false, false, true));

        assert_eq!(osc52_text_from_base64("aGVsbG8=").as_deref(), Some("hello"));
        assert_eq!(
            en_tl_term_osc52_text(b"hello".to_vec()).as_deref(),
            Some("hello")
        );
        assert_eq!(en_tl_term_osc52_text(Vec::new()), None);

        assert!(wants_secure_input(true, true, true));
        assert!(!wants_secure_input(true, false, true));
    }
}
