//! Queued chat follow-up state, copy, preview, and draft-merge helpers
//! (`ChatFollowupLogic.swift`).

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
