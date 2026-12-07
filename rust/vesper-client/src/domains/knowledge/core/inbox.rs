//! Pure helpers for identifying and filing Knowledge Inbox capture pages.
//! Mirrors `macos/Sources/VesperCore/Native/Knowledge/KnowledgeInboxLogic.swift`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct IsInboxPageInput {
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoolOutput {
    pub value: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SanitizedFolderInput {
    pub raw: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StringOutput {
    pub value: String,
}

/// Returns true when a page's path lives inside the top-level `Inbox/` folder.
pub fn is_inbox_page(path: Option<&str>) -> bool {
    let Some(path) = path else { return false };
    let trimmed = path.trim().trim_matches('/');
    let Some(slash) = trimmed.find('/') else {
        return false;
    };
    trimmed[..slash].eq_ignore_ascii_case("Inbox")
}

/// Normalizes a user-entered folder destination for `KnowledgeAPI.fileCapture`.
pub fn sanitized_folder(raw: &str) -> String {
    raw.trim().trim_matches('/').to_string()
}

pub fn handle(op: &str, input_json: &str) -> Option<String> {
    match op {
        "inbox.is_inbox_page" => {
            let input: IsInboxPageInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOutput {
                value: is_inbox_page(input.path.as_deref()),
            })
            .ok()
        }
        "inbox.sanitized_folder" => {
            let input: SanitizedFolderInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOutput {
                value: sanitized_folder(&input.raw),
            })
            .ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_inbox_page_matches_top_level_inbox_folder_only() {
        assert!(is_inbox_page(Some("Inbox/Quick thought")));
        assert!(is_inbox_page(Some("/inbox/Nested/Capture")));
        assert!(is_inbox_page(Some("  /INBOX/Item  ")));
        assert!(!is_inbox_page(Some("Inbox")));
        assert!(!is_inbox_page(Some("Campaign/Inbox/Note")));
        assert!(!is_inbox_page(Some("Daily/2026-12-06")));
        assert!(!is_inbox_page(None));
    }

    #[test]
    fn test_sanitized_folder_trims_whitespace_and_slashes() {
        assert_eq!(sanitized_folder(" /Campaign/NPCs/ "), "Campaign/NPCs");
        assert_eq!(sanitized_folder("///"), "");
        assert_eq!(sanitized_folder("  Notes  "), "Notes");
    }
}
