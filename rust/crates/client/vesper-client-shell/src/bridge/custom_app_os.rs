//! Custom App macOS OS capability protocol & permission policy (`CustomAppOSProtocol.swift`).

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use super::common::{
    APPS_HOME_RESERVED_SLUGS, ShBrError, base64_encode, percent_decode, validate_slug_with_reserved,
};

pub const PROTOCOL_VERSION: i64 = 1;
pub const MAX_REQUEST_ID_CHARS: usize = 128;
pub const MAX_NOTIFY_TITLE_CHARS: usize = 120;
pub const MAX_NOTIFY_SUBTITLE_CHARS: usize = 120;
pub const MAX_NOTIFY_BODY_CHARS: usize = 500;
pub const MAX_CLIPBOARD_BYTES: usize = 1_000_000;
pub const MAX_PICKER_TITLE_CHARS: usize = 120;
pub const MAX_PICKER_EXTENSIONS: usize = 20;
pub const MAX_INLINE_TEXT_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ShBrCustomAppOsCapability {
    Notifications,
    Clipboard,
    FilePicker,
}

impl ShBrCustomAppOsCapability {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Notifications => "os.notifications",
            Self::Clipboard => "os.clipboard",
            Self::FilePicker => "os.file_picker",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ShBrCustomAppOsAction {
    Notify,
    ClipboardRead,
    ClipboardWrite,
    FilePicker,
}

impl ShBrCustomAppOsAction {
    pub fn from_raw(s: &str) -> Option<Self> {
        match s {
            "notify" => Some(Self::Notify),
            "clipboard.read" => Some(Self::ClipboardRead),
            "clipboard.write" => Some(Self::ClipboardWrite),
            "filePicker" => Some(Self::FilePicker),
            _ => None,
        }
    }

    pub fn capability(self) -> ShBrCustomAppOsCapability {
        match self {
            Self::Notify => ShBrCustomAppOsCapability::Notifications,
            Self::ClipboardRead | Self::ClipboardWrite => ShBrCustomAppOsCapability::Clipboard,
            Self::FilePicker => ShBrCustomAppOsCapability::FilePicker,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrCustomAppOsRequest {
    pub request_id: String,
    pub slug: String,
    pub action: ShBrCustomAppOsAction,
    pub approved: bool,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub body: Option<String>,
    pub silent: bool,
    pub text: Option<String>,
    pub multiple: bool,
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrCustomAppOsDecision {
    Allow,
    RequireApproval {
        capability: ShBrCustomAppOsCapability,
        summary: String,
    },
    Deny {
        message: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRequest {
    v: i64,
    request_id: String,
    slug: String,
    action: String,
    approved: Option<bool>,
    title: Option<String>,
    subtitle: Option<String>,
    body: Option<String>,
    silent: Option<bool>,
    text: Option<String>,
    multiple: Option<bool>,
    extensions: Option<Vec<String>>,
}

fn prefix_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

#[uniffi::export]
pub fn sh_br_custom_app_os_capability_label(capability: ShBrCustomAppOsCapability) -> String {
    match capability {
        ShBrCustomAppOsCapability::Notifications => "macOS · Notifications".to_string(),
        ShBrCustomAppOsCapability::Clipboard => "macOS · Clipboard".to_string(),
        ShBrCustomAppOsCapability::FilePicker => "macOS · File picker".to_string(),
    }
}

#[uniffi::export]
pub fn sh_br_custom_app_os_capability_hint(capability: ShBrCustomAppOsCapability) -> String {
    match capability {
        ShBrCustomAppOsCapability::Notifications => {
            "Post native macOS Notification Center alerts".to_string()
        }
        ShBrCustomAppOsCapability::Clipboard => {
            "Read and write plain text on the macOS clipboard".to_string()
        }
        ShBrCustomAppOsCapability::FilePicker => {
            "Open a macOS file dialog to import selected files".to_string()
        }
    }
}

#[uniffi::export]
pub fn sh_br_custom_app_os_action_capability(
    action: ShBrCustomAppOsAction,
) -> ShBrCustomAppOsCapability {
    action.capability()
}

/// Decodes and validates a JSON-encoded Custom App OS bridge request.
#[uniffi::export]
pub fn sh_br_custom_app_os_decode_request(
    json: String,
) -> Result<ShBrCustomAppOsRequest, ShBrError> {
    let wire: WireRequest = serde_json::from_str(&json).map_err(|_| ShBrError::Malformed {
        message: "invalid request fields".to_string(),
    })?;
    if wire.v != PROTOCOL_VERSION {
        return Err(ShBrError::Malformed {
            message: format!("unsupported protocol version {}", wire.v),
        });
    }
    let req_id = wire.request_id.trim();
    if req_id.is_empty() || req_id.chars().count() > MAX_REQUEST_ID_CHARS {
        return Err(ShBrError::Malformed {
            message: "invalid requestId".to_string(),
        });
    }
    let slug = wire.slug.trim();
    if validate_slug_with_reserved(slug, APPS_HOME_RESERVED_SLUGS).is_some() {
        return Err(ShBrError::Malformed {
            message: "invalid custom app slug".to_string(),
        });
    }
    let Some(action) = ShBrCustomAppOsAction::from_raw(&wire.action) else {
        return Err(ShBrError::Malformed {
            message: format!("unknown OS action {}", wire.action),
        });
    };
    let approved = wire.approved.unwrap_or(false);

    match action {
        ShBrCustomAppOsAction::Notify => {
            let title = wire.title.as_deref().unwrap_or("").trim();
            if title.is_empty() {
                return Err(ShBrError::Malformed {
                    message: "notification title is required".to_string(),
                });
            }
            let clamped_title = prefix_chars(title, MAX_NOTIFY_TITLE_CHARS);
            let subtitle = wire
                .subtitle
                .as_deref()
                .map(|s| prefix_chars(s.trim(), MAX_NOTIFY_SUBTITLE_CHARS))
                .filter(|s| !s.is_empty());
            let body = wire
                .body
                .as_deref()
                .map(|s| prefix_chars(s.trim(), MAX_NOTIFY_BODY_CHARS))
                .filter(|s| !s.is_empty());
            Ok(ShBrCustomAppOsRequest {
                request_id: req_id.to_string(),
                slug: slug.to_string(),
                action,
                approved,
                title: Some(clamped_title),
                subtitle,
                body,
                silent: wire.silent.unwrap_or(false),
                text: None,
                multiple: false,
                extensions: Vec::new(),
            })
        }
        ShBrCustomAppOsAction::ClipboardRead => Ok(ShBrCustomAppOsRequest {
            request_id: req_id.to_string(),
            slug: slug.to_string(),
            action,
            approved,
            title: None,
            subtitle: None,
            body: None,
            silent: false,
            text: None,
            multiple: false,
            extensions: Vec::new(),
        }),
        ShBrCustomAppOsAction::ClipboardWrite => {
            let Some(text) = wire.text else {
                return Err(ShBrError::Malformed {
                    message: "clipboard text is required".to_string(),
                });
            };
            if text.len() > MAX_CLIPBOARD_BYTES {
                return Err(ShBrError::Malformed {
                    message: format!("clipboard text exceeds {MAX_CLIPBOARD_BYTES} bytes"),
                });
            }
            Ok(ShBrCustomAppOsRequest {
                request_id: req_id.to_string(),
                slug: slug.to_string(),
                action,
                approved,
                title: None,
                subtitle: None,
                body: None,
                silent: false,
                text: Some(text),
                multiple: false,
                extensions: Vec::new(),
            })
        }
        ShBrCustomAppOsAction::FilePicker => {
            let title = wire
                .title
                .as_deref()
                .map(|s| prefix_chars(s.trim(), MAX_PICKER_TITLE_CHARS))
                .filter(|s| !s.is_empty());
            let extensions = sanitize_extensions_slice(&wire.extensions.unwrap_or_default());
            Ok(ShBrCustomAppOsRequest {
                request_id: req_id.to_string(),
                slug: slug.to_string(),
                action,
                approved,
                title,
                subtitle: None,
                body: None,
                silent: false,
                text: None,
                multiple: wire.multiple.unwrap_or(false),
                extensions,
            })
        }
    }
}

/// Extracts the custom app slug from an `/apps/<slug>` URL path, rejecting reserved slugs or nested paths.
#[uniffi::export]
pub fn sh_br_custom_app_os_slug_from_path(path: String) -> Option<String> {
    slug_from_path_str(&path)
}

fn slug_from_path_str(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() != 2 || segments[0] != "apps" {
        return None;
    }
    let decoded = percent_decode(segments[1]).unwrap_or_else(|| segments[1].to_string());
    if validate_slug_with_reserved(&decoded, APPS_HOME_RESERVED_SLUGS).is_some() {
        return None;
    }
    Some(decoded)
}

/// Confirms that the requesting web view's current URL path is `/apps/<slug>`.
#[uniffi::export]
pub fn sh_br_custom_app_os_url_matches_slug(path: Option<String>, slug: String) -> bool {
    if validate_slug_with_reserved(&slug, APPS_HOME_RESERVED_SLUGS).is_some() {
        return false;
    }
    path.as_deref()
        .and_then(slug_from_path_str)
        .is_some_and(|parsed| parsed == slug)
}

/// Server-authoritative capability check. Missing, `"denied"`, and unknown modes always fail closed.
#[uniffi::export]
pub fn sh_br_custom_app_os_evaluate(
    slug: String,
    capabilities: HashMap<String, String>,
    request: ShBrCustomAppOsRequest,
) -> ShBrCustomAppOsDecision {
    let cap = request.action.capability();
    let mode = capabilities
        .get(cap.raw_value())
        .map(String::as_str)
        .unwrap_or("denied");
    match mode {
        "allowed" => ShBrCustomAppOsDecision::Allow,
        "requires_approval" => {
            if request.approved {
                ShBrCustomAppOsDecision::Allow
            } else {
                ShBrCustomAppOsDecision::RequireApproval {
                    capability: cap,
                    summary: sh_br_custom_app_os_approval_summary(request),
                }
            }
        }
        _ => ShBrCustomAppOsDecision::Deny {
            message: format!(
                "capability {} is denied for custom app \"{}\"",
                cap.raw_value(),
                slug
            ),
        },
    }
}

#[uniffi::export]
pub fn sh_br_custom_app_os_approval_summary(request: ShBrCustomAppOsRequest) -> String {
    match request.action {
        ShBrCustomAppOsAction::Notify => {
            let title = request.title.as_deref().unwrap_or("Notification");
            format!("Send macOS notification: \u{201C}{title}\u{201D}")
        }
        ShBrCustomAppOsAction::ClipboardRead => {
            "Read plain text from the macOS clipboard".to_string()
        }
        ShBrCustomAppOsAction::ClipboardWrite => "Copy text to the macOS clipboard".to_string(),
        ShBrCustomAppOsAction::FilePicker => {
            if request.multiple {
                "Choose files using the macOS file picker".to_string()
            } else {
                "Choose a file using the macOS file picker".to_string()
            }
        }
    }
}

#[uniffi::export]
pub fn sh_br_custom_app_os_sanitize_extensions(raw: Vec<String>) -> Vec<String> {
    sanitize_extensions_slice(&raw)
}

pub(crate) fn sanitize_extensions_slice(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in raw {
        let stripped = entry.trim().trim_start_matches('.').to_ascii_lowercase();
        let valid = !stripped.is_empty()
            && stripped.len() <= 12
            && stripped
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if !valid {
            continue;
        }
        if seen.insert(stripped.clone()) {
            out.push(stripped);
            if out.len() >= MAX_PICKER_EXTENSIONS {
                break;
            }
        }
    }
    out
}

/// Serializes one picked file with bounded inline UTF-8 text (never exposing host filesystem paths).
#[uniffi::export]
pub fn sh_br_custom_app_os_encode_picked_file(
    name: String,
    data: Vec<u8>,
    content_type: String,
) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("name".to_string(), serde_json::Value::String(name));
    obj.insert(
        "size".to_string(),
        serde_json::Value::Number((data.len() as u64).into()),
    );
    obj.insert(
        "contentType".to_string(),
        serde_json::Value::String(if content_type.is_empty() {
            "application/octet-stream".to_string()
        } else {
            content_type
        }),
    );
    obj.insert(
        "base64".to_string(),
        serde_json::Value::String(base64_encode(&data)),
    );
    if data.len() <= MAX_INLINE_TEXT_BYTES
        && !data.contains(&0)
        && let Ok(text) = std::str::from_utf8(&data)
    {
        obj.insert(
            "text".to_string(),
            serde_json::Value::String(text.to_string()),
        );
    }
    serde_json::Value::Object(obj).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_valid_and_malformed_requests() {
        let notify = sh_br_custom_app_os_decode_request(
            r#"{"v":1,"requestId":"req-1","slug":"budget","action":"notify","approved":true,"title":"  Bill due  ","subtitle":"Rent","body":"Due tomorrow","silent":true}"#.into(),
        )
        .unwrap();
        assert_eq!(notify.request_id, "req-1");
        assert_eq!(notify.slug, "budget");
        assert_eq!(notify.action, ShBrCustomAppOsAction::Notify);
        assert!(notify.approved);
        assert_eq!(notify.title.as_deref(), Some("Bill due"));
        assert_eq!(notify.subtitle.as_deref(), Some("Rent"));
        assert_eq!(notify.body.as_deref(), Some("Due tomorrow"));
        assert!(notify.silent);

        let picker = sh_br_custom_app_os_decode_request(
            r#"{"v":1,"requestId":"req-2","slug":"budget","action":"filePicker","multiple":true,"extensions":[".CSV","json","../etc","csv","txt"]}"#.into(),
        )
        .unwrap();
        assert_eq!(picker.action, ShBrCustomAppOsAction::FilePicker);
        assert!(picker.multiple);
        assert_eq!(picker.extensions, vec!["csv", "json", "txt"]);

        let write = sh_br_custom_app_os_decode_request(
            r#"{"v":1,"requestId":"req-3","slug":"budget","action":"clipboard.write","text":"hello"}"#.into(),
        )
        .unwrap();
        assert_eq!(write.action, ShBrCustomAppOsAction::ClipboardWrite);
        assert_eq!(write.text.as_deref(), Some("hello"));

        assert!(
            sh_br_custom_app_os_decode_request(
                r#"{"v":2,"requestId":"r","slug":"budget","action":"clipboard.read"}"#.into()
            )
            .is_err()
        );
        assert!(
            sh_br_custom_app_os_decode_request(
                r#"{"v":1,"requestId":"   ","slug":"budget","action":"clipboard.read"}"#.into()
            )
            .is_err()
        );
        assert!(
            sh_br_custom_app_os_decode_request(
                r#"{"v":1,"requestId":"r","slug":"docs","action":"clipboard.read"}"#.into()
            )
            .is_err()
        );
        assert!(
            sh_br_custom_app_os_decode_request(
                r#"{"v":1,"requestId":"r","slug":"budget","action":"notify","title":"   "}"#.into()
            )
            .is_err()
        );
        let huge = "a".repeat(MAX_CLIPBOARD_BYTES + 1);
        assert!(sh_br_custom_app_os_decode_request(format!(
            r#"{{"v":1,"requestId":"r","slug":"budget","action":"clipboard.write","text":"{huge}"}}"#
        ))
        .is_err());
        assert!(
            sh_br_custom_app_os_decode_request(
                r#"{"v":1,"requestId":"r","slug":"budget","action":"shell.exec"}"#.into()
            )
            .is_err()
        );
    }

    #[test]
    fn policy_url_matching_and_evaluation() {
        assert!(sh_br_custom_app_os_url_matches_slug(
            Some("/apps/budget".into()),
            "budget".into()
        ));
        assert!(!sh_br_custom_app_os_url_matches_slug(
            Some("/apps/other".into()),
            "budget".into()
        ));
        assert!(!sh_br_custom_app_os_url_matches_slug(
            Some("/apps/budget/extra".into()),
            "budget".into()
        ));
        assert!(!sh_br_custom_app_os_url_matches_slug(
            Some("/apps/docs".into()),
            "docs".into()
        ));
        assert!(!sh_br_custom_app_os_url_matches_slug(None, "budget".into()));

        let mk = |approved| ShBrCustomAppOsRequest {
            request_id: "r1".into(),
            slug: "budget".into(),
            action: ShBrCustomAppOsAction::Notify,
            approved,
            title: Some("Ping".into()),
            subtitle: None,
            body: None,
            silent: false,
            text: None,
            multiple: false,
            extensions: vec![],
        };

        assert!(matches!(
            sh_br_custom_app_os_evaluate("budget".into(), HashMap::new(), mk(true)),
            ShBrCustomAppOsDecision::Deny { .. }
        ));
        assert!(matches!(
            sh_br_custom_app_os_evaluate(
                "budget".into(),
                HashMap::from([("os.notifications".into(), "denied".into())]),
                mk(true)
            ),
            ShBrCustomAppOsDecision::Deny { .. }
        ));
        assert!(matches!(
            sh_br_custom_app_os_evaluate(
                "budget".into(),
                HashMap::from([("os.notifications".into(), "magic".into())]),
                mk(true)
            ),
            ShBrCustomAppOsDecision::Deny { .. }
        ));
        let ask_caps = HashMap::from([("os.notifications".into(), "requires_approval".into())]);
        assert!(matches!(
            sh_br_custom_app_os_evaluate("budget".into(), ask_caps.clone(), mk(false)),
            ShBrCustomAppOsDecision::RequireApproval {
                capability: ShBrCustomAppOsCapability::Notifications,
                ..
            }
        ));
        assert_eq!(
            sh_br_custom_app_os_evaluate("budget".into(), ask_caps, mk(true)),
            ShBrCustomAppOsDecision::Allow
        );
        assert_eq!(
            sh_br_custom_app_os_evaluate(
                "budget".into(),
                HashMap::from([("os.notifications".into(), "allowed".into())]),
                mk(false)
            ),
            ShBrCustomAppOsDecision::Allow
        );
    }

    #[test]
    fn encode_picked_file_text_vs_binary() {
        let csv = b"a,b\n1,2\n".to_vec();
        let json_str =
            sh_br_custom_app_os_encode_picked_file("ledger.csv".into(), csv, "text/csv".into());
        let v: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(v["name"], "ledger.csv");
        assert_eq!(v["size"], 8);
        assert_eq!(v["contentType"], "text/csv");
        assert_eq!(v["text"], "a,b\n1,2\n");
        assert_eq!(v["base64"], "YSxiCjEsMgo=");
        assert!(v.get("path").is_none());

        let bin = vec![0x89, 0x50, 0x4E, 0x47, 0x00, 0x01];
        let bin_str =
            sh_br_custom_app_os_encode_picked_file("img.png".into(), bin, "image/png".into());
        let bv: serde_json::Value = serde_json::from_str(&bin_str).unwrap();
        assert!(bv.get("text").is_none());
        assert_eq!(bv["base64"], "iVBORwAB");
    }
}
