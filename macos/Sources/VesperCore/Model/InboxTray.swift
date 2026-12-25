import Foundation
import VesperClient

// Pure parts of the Needs-you tray (trayItems, trayAction, isOpen, isExternalHref),
// so the native Needs-you popover groups and acts on items exactly as the web tray did.

public struct InboxTrayItems: Equatable, Sendable {
    public var needs: [InboxItem]
    public var updates: [InboxItem]
    /// Ids of unread updates, for the tab's dot.
    public var unread: [String]
    public init(needs: [InboxItem], updates: [InboxItem], unread: [String]) {
        self.needs = needs
        self.updates = updates
        self.unread = unread
    }
}

public enum InboxTray {
    /// A kind's urgency: its group's place in the Inbox, unknown kinds last.
    public static func kindRank(_ kind: String) -> Int {
        Int(shBrInboxKindRank(kind: kind))
    }

    /// Still waiting and not marked done since it last changed.
    public static func isOpen(_ item: InboxItem) -> Bool {
        shBrInboxIsOpen(resolved: item.resolved, read: item.read)
    }

    /// Needs you: open needs_you items by urgency, longest wait first. Updates: open updates, newest first.
    public static func items(_ items: [InboxItem], updatesLimit: Int = 30) -> InboxTrayItems {
        let meta = items.enumerated().map { idx, item in
            ShBrInboxItemMeta(
                index: Int64(idx),
                id: item.id,
                kind: item.kind,
                createdAt: item.createdAt,
                resolved: item.resolved,
                read: item.read,
                needsYou: item.needsYou
            )
        }
        let order = shBrInboxPartitionItems(items: meta, updatesLimit: Int64(updatesLimit))
        let needs = order.needsIndices.compactMap { idx -> InboxItem? in
            let i = Int(idx)
            return items.indices.contains(i) ? items[i] : nil
        }
        let updates = order.updatesIndices.compactMap { idx -> InboxItem? in
            let i = Int(idx)
            return items.indices.contains(i) ? items[i] : nil
        }
        return InboxTrayItems(needs: needs, updates: updates, unread: order.unreadIds)
    }

    private static func decodeAPICall(_ call: ShBrApiCall) -> APICall {
        let body = (try? JSONDecoder().decode(APIBody.self, from: Data(call.bodyJson.utf8))) ?? [:]
        return APICall(method: call.method, path: call.path, body: body)
    }

    /// POST /inbox/read, the call the web's useReadInbox makes.
    public static func readRequest(_ itemId: String) -> APICall {
        decodeAPICall(shBrInboxReadRequest(itemId: itemId))
    }

    /// POST /inbox/read-all for bulk clearing Needs you or Updates items in one round-trip.
    public static func readAllRequest(_ itemIds: [String]) -> APICall {
        decodeAPICall(shBrInboxReadAllRequest(itemIds: itemIds))
    }
}
