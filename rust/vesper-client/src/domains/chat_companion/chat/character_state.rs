//! Maps an activity scene kind (`ActivitySceneKind`) to a persona `CharacterState`
//! (`CharacterStateForActivity.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatCharacterState {
    StaticState,
    Idle,
    Working,
    Thinking,
    Reading,
    Coding,
    Creating,
    NeedsYou,
}

/// Returns the live character state for a running chat turn whose current scene is `kind_raw`.
/// Stopping freezes the character; a turn waiting on approval asks for the user whatever its scene.
#[uniffi::export]
pub fn cc_chat_character_state_for_activity(
    kind_raw: String,
    awaiting: bool,
    stopping: bool,
) -> CcChatCharacterState {
    if stopping {
        return CcChatCharacterState::StaticState;
    }
    if awaiting {
        return CcChatCharacterState::NeedsYou;
    }
    match kind_raw.as_str() {
        "thinking" | "next-step" | "memory" | "memory-save" | "inbox" | "choices" | "subagent"
        | "learning" | "recall" | "war-room" | "skills" => CcChatCharacterState::Thinking,
        "reading-code" | "searching-code" | "wiki" | "ticket-lookup" | "chat-history"
        | "repo-search" | "web" | "web-page" | "saved-links" | "research" | "library"
        | "projects" | "image-view" | "design-view" | "repo-history" | "finance" | "runs"
        | "schedule" | "mail" | "sheets" | "calendar" | "meeting" | "reader" => {
            CcChatCharacterState::Reading
        }
        "writing-code" | "tests" | "build" | "install" | "terminal" | "github" | "commit"
        | "push" | "pull-request" | "repo-attach" | "playground" | "custom-app" | "database"
        | "http" | "workflow" | "script" | "copilot" | "eval" | "machine" => {
            CcChatCharacterState::Coding
        }
        "writing-reply" | "canvas" | "canvas-comment" | "design" | "image" | "video"
        | "video-render" | "audio-render" | "chart" | "diagram" | "app" | "pdf" | "persona"
        | "space" | "tickets" | "finance-sort" => CcChatCharacterState::Creating,
        "connector" | "secret" => CcChatCharacterState::NeedsYou,
        _ => CcChatCharacterState::Thinking,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_and_awaiting_take_precedence() {
        assert_eq!(
            cc_chat_character_state_for_activity("writing-code".into(), true, true),
            CcChatCharacterState::StaticState
        );
        assert_eq!(
            cc_chat_character_state_for_activity("writing-code".into(), true, false),
            CcChatCharacterState::NeedsYou
        );
    }

    #[test]
    fn maps_every_activity_category() {
        assert_eq!(
            cc_chat_character_state_for_activity("war-room".into(), false, false),
            CcChatCharacterState::Thinking
        );
        assert_eq!(
            cc_chat_character_state_for_activity("reading-code".into(), false, false),
            CcChatCharacterState::Reading
        );
        assert_eq!(
            cc_chat_character_state_for_activity("machine".into(), false, false),
            CcChatCharacterState::Coding
        );
        assert_eq!(
            cc_chat_character_state_for_activity("writing-reply".into(), false, false),
            CcChatCharacterState::Creating
        );
        assert_eq!(
            cc_chat_character_state_for_activity("secret".into(), false, false),
            CcChatCharacterState::NeedsYou
        );
    }
}
