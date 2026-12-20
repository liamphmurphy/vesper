import Foundation
import Observation
import VesperCore

@MainActor
@Observable
final class WispsStore {
    static let shared = WispsStore()

    private(set) var wisps: [Wisp] = []
    private(set) var settingsEnabled: Bool?
    private(set) var loading = false
    private(set) var loaded = false
    private(set) var feedError: String?
    private(set) var settingsError: String?
    let needsYou = NeedsYouStore(connection: CompanionServices.connection)
    private var refreshID = UUID()

    var decisions: [InboxItem] {
        Self.wispDecisions(needsYou.items.inbox, wisps: wisps)
    }

    static func wispDecisions(_ inbox: [InboxItem], wisps: [Wisp]) -> [InboxItem] {
        let chats = Set(wisps.map(\.chatID))
        return InboxTray.items(inbox).needs.filter { item in
            guard let id = item.chatId.flatMap(UUID.init(uuidString:)) else { return false }
            return chats.contains(id)
        }
    }

    static func status(wisps: [Wisp], decisions: [InboxItem]) -> WispWatchSnapshot {
        WispWatchSnapshot(checking: wisps.filter(\.isChecking).count,
                          needsYou: decisions.count, checkedAt: .now)
    }

    func refresh(_ connection: CompanionConnectionManager) async {
        let id = UUID()
        refreshID = id
        guard let client = connection.apiClient else {
            feedError = WispError.disconnected.localizedDescription
            settingsEnabled = nil
            loading = false
            return
        }
        loading = true
        defer { if refreshID == id { loading = false } }

        async let feed = client.send(WispAPI.list)
        async let settings = client.send(WispAPI.settings)
        async let inbox: () = needsYou.loadInbox(using: client)

        do {
            let response = try await feed
            guard refreshID == id, !Task.isCancelled, connection.apiClient === client else { return }
            wisps = response.wisps
            loaded = true
            feedError = nil
        } catch {
            guard refreshID == id, !Task.isCancelled, connection.apiClient === client else { return }
            feedError = Self.message(error)
        }
        do {
            let response = try await settings
            guard refreshID == id, !Task.isCancelled, connection.apiClient === client else { return }
            settingsEnabled = response.enabled
            settingsError = nil
        } catch {
            guard refreshID == id, !Task.isCancelled, connection.apiClient === client else { return }
            settingsEnabled = nil
            settingsError = Self.message(error)
        }
        await inbox
        guard refreshID == id, !Task.isCancelled, connection.apiClient === client else { return }
        if feedError == nil, settingsEnabled != nil, !needsYou.failedKinds.contains(.inbox) {
            let snapshot = Self.status(wisps: wisps, decisions: decisions)
            WispWatchBridge.shared.publish(snapshot)
            await WispLiveActivity.reconcile(snapshot)
        }
    }

    func reset() {
        refreshID = UUID()
        wisps = []
        settingsEnabled = nil
        loading = false
        loaded = false
        feedError = nil
        settingsError = nil
        needsYou.clearInboxSnapshot()
        WispWatchBridge.shared.publish(nil)
    }

    static func message(_ error: Error) -> String {
        (error as? APIError)?.userMessage ?? error.localizedDescription
    }
}
