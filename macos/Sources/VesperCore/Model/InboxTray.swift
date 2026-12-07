import Foundation
import VesperClient

// Port of the pure parts of web/lib/inbox.ts's tray (trayItems, trayAction, isOpen, isExternalHref),
// so the native Needs-you popover groups and acts on items exactly as the web tray does.

public typealias InboxTrayTab = ShBrInboxTrayTab

extension ShBrInboxTrayTab: CaseIterable {
    public static var allCases: [Self] { [.needs, .updates] }
}

/// What a tray row offers inline: approve/deny, a reply box, a Start button, or a labelled link.
public typealias InboxTrayAction = ShBrInboxTrayAction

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

    /// Opening an item from the tray reads it, except a needs-you item (which resolves itself) unless it is a mention.
    public static func shouldMarkRead(_ item: InboxItem) -> Bool {
        shBrInboxShouldMarkRead(
            resolved: item.resolved,
            read: item.read,
            needsYou: item.needsYou,
            kind: item.kind
        )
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

    public static func action(kind: String, hasRun: Bool = true) -> InboxTrayAction {
        shBrInboxAction(kind: kind, hasRun: hasRun)
    }

    /// Opens directly onto Updates when nothing needs action and there are unread updates (e.g. finished scheduled runs).
    public static func defaultTab(for tray: InboxTrayItems) -> InboxTrayTab {
        shBrInboxDefaultTab(needsEmpty: tray.needs.isEmpty, unreadEmpty: tray.unread.isEmpty)
    }

    /// An item's href is an app route, except a GitHub pull request's, which is a full URL.
    public static func isExternalHref(_ href: String) -> Bool {
        shBrInboxIsExternalHref(href: href)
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

    /// POST /inbox/unread-all for undoing a bulk clear.
    public static func unreadAllRequest(_ itemIds: [String]) -> APICall {
        decodeAPICall(shBrInboxUnreadAllRequest(itemIds: itemIds))
    }
}
