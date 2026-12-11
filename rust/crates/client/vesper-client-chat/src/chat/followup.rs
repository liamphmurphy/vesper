//! Queued chat follow-up state, copy, preview, and draft-merge helpers
//! (`ChatFollowupLogic.swift`).

use vesper_client_store::chat_stream::transcript::cs_strip_context;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatFollowupState {
    Idle,
    Running,
    Failed,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatMessageRole {
    User,
    Assistant,
    System,
}

#[uniffi::export]
pub fn cc_chat_followup_is_held(
    state: Option<CcChatFollowupState>,
    last_message_role: Option<CcChatMessageRole>,
) -> bool {
    if state == Some(CcChatFollowupState::Running) {
        return false;
    }
    if state == Some(CcChatFollowupState::Failed) {
        return true;
    }
    last_message_role != Some(CcChatMessageRole::Assistant)
}

#[uniffi::export]
pub fn cc_chat_followup_header(speaker_name: String, running: bool, held: bool) -> String {
    if running {
        return format!("Queued \u{00B7} sends when {speaker_name} finishes, in order");
    }
    if held {
        return format!("Held \u{00B7} {speaker_name} stopped, so these wait for you");
    }
    format!("Queued \u{00B7} sends after {speaker_name}\u{2019}s next reply")
}

#[uniffi::export]
pub fn cc_chat_followup_send_now_tooltip(speaker_name: String, running: bool) -> String {
    if running {
        format!("Stop {speaker_name} and send this now")
    } else {
        "Send this now".to_string()
    }
}

#[uniffi::export]
pub fn cc_chat_followup_display_body(raw_body: String) -> String {
    let stripped = cs_strip_context(raw_body.clone());
    let typed = stripped.typed_body.trim();
    if typed.is_empty() {
        raw_body.trim().to_string()
    } else {
        typed.to_string()
    }
}

#[uniffi::export]
pub fn cc_chat_followup_preview_text(raw_body: String) -> String {
    let body = cc_chat_followup_display_body(raw_body);
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[uniffi::export]
pub fn cc_chat_followup_merge_into_draft(body: String, existing_draft: String) -> String {
    let clean = cc_chat_followup_display_body(body);
    if existing_draft.trim().is_empty() {
        clean
    } else {
        format!("{clean}\n\n{existing_draft}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_held_reflects_running_failed_and_stopped_states() {
        assert!(!cc_chat_followup_is_held(
            Some(CcChatFollowupState::Running),
            Some(CcChatMessageRole::User)
        ));
        assert!(cc_chat_followup_is_held(
            Some(CcChatFollowupState::Failed),
            Some(CcChatMessageRole::Assistant)
        ));
        assert!(cc_chat_followup_is_held(
            Some(CcChatFollowupState::Idle),
            Some(CcChatMessageRole::User)
        ));
        assert!(!cc_chat_followup_is_held(
            Some(CcChatFollowupState::Idle),
            Some(CcChatMessageRole::Assistant)
        ));
    }

    #[test]
    fn display_body_preview_and_merge() {
        let raw = "First line\n\nSecond line\n\n<!-- vesper:knowledge-context -->\nViewing: Notes/Plan.md";
        assert_eq!(
            cc_chat_followup_display_body(raw.into()),
            "First line\n\nSecond line"
        );
        assert_eq!(
            cc_chat_followup_preview_text(raw.into()),
            "First line Second line"
        );
        assert_eq!(
            cc_chat_followup_merge_into_draft(raw.into(), "Newer thought".into()),
            "First line\n\nSecond line\n\nNewer thought"
        );
    }
}
