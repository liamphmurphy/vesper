//! Quick capture request building and global shortcut validation (`Model/Capture.swift`).

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::common::{ShBrApiCall, ShBrError, is_uuid};

const MAX_TEXT_UTF16: usize = 100_000;
const NOTE_TITLE_MAX: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrCaptureKind {
    Note,
    Message,
}

#[uniffi::export]
pub fn sh_br_capture_build_request(
    kind: ShBrCaptureKind,
    text: String,
    persona_id: Option<String>,
) -> Result<ShBrApiCall, ShBrError> {
    let normalized = text.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err(ShBrError::Validation {
            message: "Write something first.".to_string(),
        });
    }
    if trimmed.encode_utf16().count() > MAX_TEXT_UTF16 {
        return Err(ShBrError::Validation {
            message: "That's too long for a quick capture.".to_string(),
        });
    }
    match kind {
        ShBrCaptureKind::Note => {
            let (first, rest) = match trimmed.split_once('\n') {
                Some((f, r)) => (f, Some(r.trim())),
                None => (trimmed, None),
            };
            let body = match rest {
                Some(r) => r.to_string(),
                None => {
                    if first.chars().count() > NOTE_TITLE_MAX {
                        trimmed.to_string()
                    } else {
                        String::new()
                    }
                }
            };
            let title: String = first.chars().take(NOTE_TITLE_MAX).collect();
            let body_val = serde_json::json!({
                "title": title,
                "body_md": body,
            });
            Ok(ShBrApiCall {
                method: "POST".to_string(),
                path: "/api/v1/knowledge/capture".to_string(),
                body_json: body_val.to_string(),
            })
        }
        ShBrCaptureKind::Message => {
            let persona = persona_id.as_deref().unwrap_or("").trim();
            if !persona.is_empty() && !is_uuid(persona) {
                return Err(ShBrError::Validation {
                    message: "Pick a persona from the list.".to_string(),
                });
            }
            let mut body = Map::new();
            body.insert(
                "message".to_string(),
                serde_json::json!({ "body": trimmed }),
            );
            if !persona.is_empty() {
                body.insert("persona_id".to_string(), Value::String(persona.to_string()));
            }
            Ok(ShBrApiCall {
                method: "POST".to_string(),
                path: "/api/v1/chats".to_string(),
                body_json: Value::Object(body).to_string(),
            })
        }
    }
}

#[uniffi::export]
pub fn sh_br_capture_result_href(
    kind: ShBrCaptureKind,
    response_json: Option<String>,
) -> Option<String> {
    let raw = response_json?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let id = val.as_object()?.get("id")?.as_str()?;
    if !is_uuid(id) {
        return None;
    }
    match kind {
        ShBrCaptureKind::Message => Some(format!("/chat/{id}")),
        ShBrCaptureKind::Note => Some(format!("/knowledge/{id}")),
    }
}

const MODIFIERS: &[&str] = &[
    "Command",
    "Cmd",
    "Control",
    "Ctrl",
    "CommandOrControl",
    "CmdOrCtrl",
    "Alt",
    "Option",
    "AltGr",
    "Shift",
    "Super",
    "Meta",
];

const NAMED_KEYS: &[&str] = &[
    "Space",
    "Tab",
    "Backspace",
    "Delete",
    "Insert",
    "Return",
    "Enter",
    "Up",
    "Down",
    "Left",
    "Right",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Escape",
    "Esc",
    "Plus",
];

fn is_valid_key(key: &str) -> bool {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        return b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'`' | b'-' | b'=' | b'[' | b']' | b';' | b'\'' | b',' | b'.' | b'/'
            );
    }
    if let Some(rest) = key.strip_prefix('F')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=24).contains(&n)
        && rest == n.to_string()
    {
        return true;
    }
    NAMED_KEYS.contains(&key)
}

#[uniffi::export]
pub fn sh_br_capture_validate_global_shortcut(raw: Option<String>) -> Result<String, ShBrError> {
    let trimmed = raw
        .as_deref()
        .map(|s| s.trim_matches(|c: char| c == ' ' || c == '\t'))
        .unwrap_or("");
    if trimmed.is_empty() {
        return Err(ShBrError::Validation {
            message: "Enter a shortcut.".to_string(),
        });
    }
    let parts: Vec<&str> = trimmed
        .split('+')
        .map(|p| p.trim_matches(|c: char| c == ' ' || c == '\t'))
        .collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(ShBrError::Validation {
            message: "That shortcut isn't valid.".to_string(),
        });
    }
    let mods = &parts[..parts.len() - 1];
    let key = parts[parts.len() - 1];
    if mods.is_empty() {
        return Err(ShBrError::Validation {
            message: "Add a modifier such as ⌘, ⌥ or ⌃.".to_string(),
        });
    }
    for &m in mods {
        if !MODIFIERS.contains(&m) {
            return Err(ShBrError::Validation {
                message: format!("\"{m}\" isn't a modifier."),
            });
        }
    }
    let unique: HashSet<&str> = mods.iter().copied().collect();
    if unique.len() != mods.len() {
        return Err(ShBrError::Validation {
            message: "A modifier is repeated.".to_string(),
        });
    }
    if mods.iter().all(|&m| m == "Shift") {
        return Err(ShBrError::Validation {
            message: "Shift alone isn't enough; add ⌘, ⌥ or ⌃.".to_string(),
        });
    }
    if !is_valid_key(key) || MODIFIERS.contains(&key) {
        return Err(ShBrError::Validation {
            message: format!("\"{key}\" isn't a key a shortcut can use."),
        });
    }
    let normalized_key = if key.chars().count() == 1 {
        key.to_uppercase()
    } else {
        key.to_string()
    };
    let mut out: Vec<String> = mods.iter().map(|s| (*s).to_string()).collect();
    out.push(normalized_key);
    Ok(out.join("+"))
}

#[uniffi::export]
pub fn sh_br_capture_format_accelerator(accelerator: String) -> String {
    accelerator
        .split('+')
        .map(|part| match part {
            "Command" | "Cmd" | "CommandOrControl" | "CmdOrCtrl" | "Super" | "Meta" => "⌘",
            "Control" | "Ctrl" => "⌃",
            "Alt" | "Option" => "⌥",
            "Shift" => "⇧",
            other => other,
        })
        .collect::<Vec<_>>()
        .join("")
}

#[uniffi::export]
pub fn sh_br_capture_canonical_modifier(modifier: String) -> String {
    canonical_modifier_str(&modifier).to_string()
}

fn canonical_modifier_str(m: &str) -> &str {
    match m {
        "Cmd" | "CommandOrControl" | "CmdOrCtrl" | "Super" | "Meta" => "Command",
        "Ctrl" => "Control",
        "Option" | "AltGr" => "Alt",
        other => other,
    }
}

const SYSTEM_SHORTCUTS: &[(&[&str], &str, &str)] = &[
    (&["Command"], "Space", "Spotlight"),
    (&["Alt", "Command"], "Space", "Finder search"),
    (&["Control"], "Space", "Input source switching"),
    (&["Command", "Control"], "Space", "Emoji & Symbols"),
    (&["Command"], "Tab", "the app switcher"),
    (&["Command", "Shift"], "3", "screenshots"),
    (&["Command", "Shift"], "4", "screenshots"),
    (&["Command", "Shift"], "5", "screenshots"),
    (&["Command", "Control"], "Q", "Lock Screen"),
    (&["Command"], "Q", "Quit"),
    (&["Command"], "H", "Hide"),
    (&["Command"], "M", "Minimize"),
    (&["Command"], "W", "Close"),
];

#[uniffi::export]
pub fn sh_br_capture_system_shortcut_conflict(accelerator: String) -> Option<String> {
    let mut parts: Vec<&str> = accelerator.split('+').collect();
    let key = parts.pop().unwrap_or("").to_uppercase();
    let mut mods: Vec<&str> = parts.into_iter().map(canonical_modifier_str).collect();
    mods.sort_unstable();
    for &(sys_mods, sys_key, owner) in SYSTEM_SHORTCUTS {
        if sys_key.eq_ignore_ascii_case(&key) && sys_mods == mods.as_slice() {
            return Some(owner.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID1: &str = "0f9a3c1e-2b4d-4e6f-8a1b-3c5d7e9f1a2b";

    #[test]
    fn builds_capture_requests_and_rejects_bad_inputs() {
        let note =
            sh_br_capture_build_request(ShBrCaptureKind::Note, "  buy milk \r\n".into(), None)
                .unwrap();
        assert_eq!(note.path, "/api/v1/knowledge/capture");
        let v: Value = serde_json::from_str(&note.body_json).unwrap();
        assert_eq!(v, serde_json::json!({"title": "buy milk", "body_md": ""}));

        let long = "x".repeat(130);
        let long_note =
            sh_br_capture_build_request(ShBrCaptureKind::Note, long.clone(), None).unwrap();
        let lv: Value = serde_json::from_str(&long_note.body_json).unwrap();
        assert_eq!(lv["title"], "x".repeat(120));
        assert_eq!(lv["body_md"], long);

        let msg =
            sh_br_capture_build_request(ShBrCaptureKind::Message, "hi".into(), Some(UUID1.into()))
                .unwrap();
        assert_eq!(msg.path, "/api/v1/chats");
        let mv: Value = serde_json::from_str(&msg.body_json).unwrap();
        assert_eq!(mv["persona_id"], UUID1);

        assert!(sh_br_capture_build_request(ShBrCaptureKind::Note, "   ".into(), None).is_err());
        assert!(
            sh_br_capture_build_request(
                ShBrCaptureKind::Message,
                "x".into(),
                Some("../admin".into())
            )
            .is_err()
        );
        assert!(
            sh_br_capture_build_request(ShBrCaptureKind::Note, "x".repeat(100_001), None).is_err()
        );
    }

    #[test]
    fn shortcuts_format_validate_and_detect_conflicts() {
        assert_eq!(
            sh_br_capture_validate_global_shortcut(Some("Alt+Shift+Space".into())).unwrap(),
            "Alt+Shift+Space"
        );
        assert_eq!(
            sh_br_capture_validate_global_shortcut(Some("CommandOrControl+Shift+k".into()))
                .unwrap(),
            "CommandOrControl+Shift+K"
        );
        for bad in [
            "",
            "K",
            "Shift+K",
            "Alt+Alt+K",
            "Alt+",
            "Foo+K",
            "Alt+Shift",
            "Alt+Enterprise",
        ] {
            assert!(
                sh_br_capture_validate_global_shortcut(Some(bad.into())).is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            sh_br_capture_format_accelerator("Alt+Shift+Space".into()),
            "⌥⇧Space"
        );
        assert_eq!(
            sh_br_capture_system_shortcut_conflict("CommandOrControl+Space".into()),
            Some("Spotlight".into())
        );
        assert_eq!(
            sh_br_capture_system_shortcut_conflict("Cmd+Alt+Space".into()),
            Some("Finder search".into())
        );
        assert_eq!(
            sh_br_capture_system_shortcut_conflict("Alt+Shift+Space".into()),
            None
        );
    }
}
