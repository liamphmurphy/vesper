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

    /// Header shown at the top of the queued follow-up tray.
    public static func header(speakerName: String, running: Bool, held: Bool) -> String {
        ccChatFollowupHeader(speakerName: speakerName, running: running, held: held)
    }

    /// Tooltip for the per-row "Send now" button.
    public static func sendNowTooltip(speakerName: String, running: Bool) -> String {
        ccChatFollowupSendNowTooltip(speakerName: speakerName, running: running)
    }

    /// Clean user-facing text for editing or re-sending, stripping appended dock context blocks.
    public static func displayBody(_ rawBody: String) -> String {
        ccChatFollowupDisplayBody(rawBody: rawBody)
    }

    /// Single-line preview for a tray row, collapsing line breaks so multi-line messages read cleanly.
    public static func previewText(_ rawBody: String) -> String {
        ccChatFollowupPreviewText(rawBody: rawBody)
    }

    /// Merges a follow-up removed for editing back into the composer draft.
    public static func mergeIntoDraft(_ body: String, existingDraft: String) -> String {
        ccChatFollowupMergeIntoDraft(body: body, existingDraft: existingDraft)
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
