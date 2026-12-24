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
pub fn cc_chat_followup_display_body(raw_body: String) -> String {
    let stripped = cs_strip_context(raw_body.clone());
    let typed = stripped.typed_body.trim();
    if typed.is_empty() {
        raw_body.trim().to_string()
    } else {
        typed.to_string()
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
    }
}
