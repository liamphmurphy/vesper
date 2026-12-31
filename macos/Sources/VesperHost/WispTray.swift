import AppKit
import VesperCore

enum WispTray: Equatable {
    struct Errand: Equatable {
        let title: String
        let status: String
        var lastVerdict: String? = nil
        let chatID: UUID

        /// The name the Background Tasks screen and the iPhone give this status (Rust `chat::wisps`).
        var statusLabel: String { wpStatusLabel(status: status, lastVerdict: lastVerdict) }
    }

    case off
    case enabled([Errand]?)
    case unavailable

    static let composerURL = URL(string: "vesper://tasks/new")!
    static let settingsPath = "/settings/tasks"

    static func load(_ client: APIClient) async -> Self {
        guard let settings = try? await client.send(API.getPersonaTaskSettings()) else { return .unavailable }
        guard settings.enabled else { return .off }
        guard let list = try? await client.send(API.listPersonaTasks()) else { return .enabled(nil) }
        return .enabled(list.tasks.compactMap { goal in
            guard let chatID = goal.streamOrChatID else { return nil }
            return Errand(title: goal.title, status: goal.status, lastVerdict: goal.lastVerdict?.value, chatID: chatID)
        })
    }

    var isEnabled: Bool {
        if case .enabled = self { return true }
        return false
    }

    var statusLabel: String {
        switch self {
        case .off: "Background tasks are off"
        case .unavailable: "Background tasks status unavailable"
        case .enabled(nil): "Couldn’t load background tasks"
        case .enabled(let errands?): errands.isEmpty ? "No active tasks" : "Background tasks are on"
        }
    }

    func items(limit: Int, shortcutError: String?) -> [TrayMenuItem] {
        var items: [TrayMenuItem] = [.separator, .header(label: "Background Tasks")]
        if case .enabled(let errands?) = self, !errands.isEmpty {
            for errand in errands.prefix(max(0, limit)) {
                let title = TrayModel.clipLabel(errand.title)
                items.append(.item(label: "\(title) · \(errand.statusLabel)",
                                   action: .openHref(href: "/chat/\(errand.chatID.uuidString.lowercased())"),
                                   enabled: true, accelerator: nil))
            }
        } else {
            items.append(.header(label: statusLabel))
        }
        if isEnabled {
            items.append(.item(label: "Delegate a Task…", action: .openHref(href: Self.composerURL.absoluteString),
                               enabled: true, accelerator: shortcutError == nil ? GlobalShortcuts.wispAccelerator : nil))
            if shortcutError != nil { items.append(.header(label: "⌥⇧⌘W unavailable")) }
        }
        items.append(.item(label: "Background Tasks Settings…", action: .openHref(href: Self.settingsPath),
                           enabled: true, accelerator: nil))
        return items
    }

    @MainActor
    static func openComposer(
        openURL: (URL) -> Bool = { NSWorkspace.shared.open($0) },
        openSettings: (String) -> Void = { DesktopHost.emit(["open": $0]) }
    ) {
        if !openURL(composerURL) { openSettings(settingsPath) }
    }
}
