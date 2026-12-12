//! iOS Companion chat list and message action logic: pins, rename, edit, fork, asides,
//! participants, and offline sends (`CompanionChatActionsLogic.swift`).

use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatForkBranchOption {
    pub offered: bool,
    pub default_on: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatForkRequestFields {
    pub branch_name: Option<String>,
    pub branch_repo: Option<bool>,
    pub message_id: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatAsideSummaryInput {
    pub id: String,
    pub anchor_message_id: Option<String>,
    pub second_opinion: Option<bool>,
}

/// One of an aside's messages, for picking where "Fork into new chat" forks.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatAsideForkMessageInput {
    pub id: String,
    pub is_system: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatEditableMessageInput {
    pub id: String,
    pub is_user: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatOfflineErrorKind {
    Unreachable,
    Timeout,
    Other,
}

#[uniffi::export]
pub fn cc_chat_companion_decode_pins(raw: String) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in raw.split(',') {
        if !part.is_empty() && seen.insert(part.to_string()) {
            out.push(part.to_string());
        }
    }
    out
}

#[uniffi::export]
pub fn cc_chat_companion_encode_pins(mut pins: Vec<String>) -> String {
    pins.sort();
    pins.dedup();
    pins.join(",")
}

#[uniffi::export]
pub fn cc_chat_companion_renamed_title(draft: String, current: String) -> Option<String> {
    let trimmed = draft.trim();
    if trimmed.is_empty() || trimmed == current {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[uniffi::export]
pub fn cc_chat_companion_editable_message_id(
    messages: Vec<CcChatEditableMessageInput>,
    is_running: bool,
    archived: bool,
) -> Option<String> {
    if is_running || archived {
        return None;
    }
    messages.into_iter().rev().find(|m| m.is_user).map(|m| m.id)
}

#[uniffi::export]
pub fn cc_chat_companion_edited_body(draft: String, original: String) -> Option<String> {
    let trimmed = draft.trim();
    if trimmed.is_empty() || trimmed == original.trim() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[uniffi::export]
pub fn cc_chat_companion_fork_default_title(chat_title: String) -> String {
    let trimmed = chat_title.trim();
    if trimmed.is_empty() {
        "Forked chat".to_string()
    } else {
        format!("Fork of {trimmed}")
    }
}

/// The aside title prefixes the server names asides with (`chat_asides.rs`).
const ASIDE_TITLE_PREFIXES: [&str; 3] = ["Aside:", "Thread:", "Second opinion:"];

/// The default title of a chat forked from an aside: "Fork of" its question,
/// without the "Aside: "/"Thread: "/"Second opinion: " prefix (the server's
/// `default_aside_fork_title`).
#[uniffi::export]
pub fn cc_chat_aside_fork_default_title(aside_title: String) -> String {
    let title = aside_title.trim();
    let question = ASIDE_TITLE_PREFIXES
        .iter()
        .find_map(|p| title.strip_prefix(p))
        .unwrap_or(title);
    cc_chat_companion_fork_default_title(question.to_string())
}

/// The aside message "Fork into new chat" forks at: its latest message from the
/// person or persona. None while it is still answering, so a fork never cuts a
/// reply in half, or before it has any.
#[uniffi::export]
pub fn cc_chat_aside_fork_message_id(
    messages: Vec<CcChatAsideForkMessageInput>,
    running: bool,
) -> Option<String> {
    if running {
        return None;
    }
    messages
        .into_iter()
        .rev()
        .find(|m| !m.is_system)
        .map(|m| m.id)
}

#[uniffi::export]
pub fn cc_chat_companion_fork_branch_option(
    repo_url: Option<String>,
    has_git_commit_sha: bool,
    has_git_branch: bool,
) -> CcChatForkBranchOption {
    let has_repo = !repo_url.as_deref().unwrap_or("").is_empty();
    CcChatForkBranchOption {
        offered: has_repo,
        default_on: has_repo && (has_git_commit_sha || has_git_branch),
    }
}

#[uniffi::export]
pub fn cc_chat_companion_fork_request(
    message_id: String,
    title: String,
    branch_offered: bool,
    branch_repo: bool,
    branch_name: String,
) -> CcChatForkRequestFields {
    let trimmed_title = title.trim();
    let trimmed_branch = branch_name.trim();
    CcChatForkRequestFields {
        branch_name: if branch_offered && branch_repo && !trimmed_branch.is_empty() {
            Some(trimmed_branch.to_string())
        } else {
            None
        },
        branch_repo: if branch_offered {
            Some(branch_repo)
        } else {
            None
        },
        message_id,
        title: if trimmed_title.is_empty() {
            None
        } else {
            Some(trimmed_title.to_string())
        },
    }
}

#[uniffi::export]
pub fn cc_chat_companion_thread_id(
    message_id: String,
    asides: Vec<CcChatAsideSummaryInput>,
) -> Option<String> {
    asides
        .into_iter()
        .rev()
        .find(|a| {
            a.anchor_message_id.as_deref() == Some(message_id.as_str())
                && a.second_opinion != Some(true)
        })
        .map(|a| a.id)
}

#[uniffi::export]
pub fn cc_chat_companion_threaded_message_ids(asides: Vec<CcChatAsideSummaryInput>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for aside in asides {
        if aside.second_opinion == Some(true) {
            continue;
        }
        if let Some(anchor) = aside.anchor_message_id
            && seen.insert(anchor.clone())
        {
            out.push(anchor);
        }
    }
    out
}

#[uniffi::export]
pub fn cc_chat_companion_speaker_name(
    speaker_name: Option<String>,
    persona_name: Option<String>,
    agent_name: Option<String>,
) -> String {
    speaker_name
        .or(persona_name)
        .or(agent_name)
        .unwrap_or_else(|| "Persona".to_string())
}

#[uniffi::export]
pub fn cc_chat_companion_should_queue_offline(
    has_client: bool,
    error_kind: Option<CcChatOfflineErrorKind>,
    has_attachments: bool,
    mid_turn: bool,
) -> bool {
    if has_attachments || mid_turn {
        return false;
    }
    if !has_client {
        return true;
    }
    matches!(
        error_kind,
        Some(CcChatOfflineErrorKind::Unreachable | CcChatOfflineErrorKind::Timeout)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_round_trip_and_rename() {
        let encoded = cc_chat_companion_encode_pins(vec!["c3".into(), "c1".into()]);
        assert_eq!(encoded, "c1,c3");
        assert_eq!(cc_chat_companion_decode_pins(encoded), vec!["c1", "c3"]);
        assert_eq!(
            cc_chat_companion_renamed_title(" Old ".into(), "Old".into()),
            None
        );
        assert_eq!(
            cc_chat_companion_renamed_title(" New ".into(), "Old".into()),
            Some("New".into())
        );
    }

    #[test]
    fn fork_and_offline_rules() {
        let opt = cc_chat_companion_fork_branch_option(Some("https://git/x".into()), false, true);
        assert!(opt.offered && opt.default_on);
        assert_eq!(
            cc_chat_companion_fork_default_title("".into()),
            "Forked chat"
        );
        assert_eq!(
            cc_chat_companion_fork_default_title("Plan".into()),
            "Fork of Plan"
        );
        assert_eq!(
            cc_chat_aside_fork_default_title("Thread: why so slow?".into()),
            "Fork of why so slow?"
        );
        assert_eq!(
            cc_chat_aside_fork_default_title("Second opinion: safe?".into()),
            "Fork of safe?"
        );
        assert_eq!(
            cc_chat_aside_fork_default_title(" Aside: ".into()),
            "Forked chat"
        );
        assert!(cc_chat_companion_should_queue_offline(
            true,
            Some(CcChatOfflineErrorKind::Timeout),
            false,
            false
        ));
        assert!(!cc_chat_companion_should_queue_offline(
            true,
            Some(CcChatOfflineErrorKind::Other),
            false,
            false
        ));
    }

    #[test]
    fn aside_fork_point_is_the_latest_finished_message() {
        let msg = |id: &str, is_system: bool| CcChatAsideForkMessageInput {
            id: id.into(),
            is_system,
        };
        let messages = vec![msg("q", false), msg("a", false), msg("note", true)];
        assert_eq!(
            cc_chat_aside_fork_message_id(messages.clone(), false),
            Some("a".into())
        );
        assert_eq!(cc_chat_aside_fork_message_id(messages, true), None);
        assert_eq!(cc_chat_aside_fork_message_id(vec![], false), None);
    }
}
