import Foundation
import VesperClient

/// Pure state and formatting helpers for queued chat follow-ups (`followups.tsx` in web).
public enum ChatFollowupLogic {
    /// Whether queued follow-ups are held rather than draining automatically after the current turn.
    public static func isHeld(
        state: API.ChatState?,
        lastMessageRole: API.ChatMessage.Role?
    ) -> Bool {
        let rustState: CcChatFollowupState? = state.map {
            switch $0 {
            case .idle: .idle
            case .running: .running
            case .failed: .failed
            default: .other
            }
        }
        let rustRole: CcChatMessageRole? = lastMessageRole.map {
            switch $0 {
            case .user: .user
            case .assistant: .assistant
            default: .system
            }
        }
        return ccChatFollowupIsHeld(state: rustState, lastMessageRole: rustRole)
    }

    /// Returns a `ChatFollowupList` with `followup` appended (deduplicated by `id`).
    public static func appending(
        _ followup: API.ChatFollowup,
        to existing: API.ChatFollowupList?
    ) -> API.ChatFollowupList {
        var items = existing?.followups ?? []
        if !items.contains(where: { $0.id == followup.id }) {
            items.append(followup)
        }
        return API.ChatFollowupList(followups: items)
    }
}
