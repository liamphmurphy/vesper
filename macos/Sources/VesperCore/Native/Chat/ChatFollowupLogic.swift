import Foundation
import VesperClient

/// Pure state and formatting helpers for queued chat follow-ups (`followups.tsx` in web).
public enum ChatFollowupLogic {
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
