import AppKit
import VesperCore

enum WispTray: Equatable {
    struct Errand: Equatable {
        let title: String
        let status: String
        let chatID: UUID

        var statusLabel: String {
            switch status {
            case "waiting_wake": "Watching"
            case "paused_user": "Asleep"
            case "paused_needs_you", "awaiting_approval": "Needs you"
            case "running_worker": "Running"
            case "verifying": "Verifying"
            case "stopping": "Stopping"
            case "countdown_next": "Waiting for next check"
            default: "Review in Chat"
            }
        }
    }

    case off
    case enabled([Errand]?)
    case unavailable

    static let composerURL = URL(string: "vesper://wisps/new")!
    static let settingsPath = "/settings/wisps"

    static func load(_ client: APIClient) async -> Self {
        guard let settings = try? await client.send(API.getWispSettings()) else { return .unavailable }
        guard settings.enabled else { return .off }
        guard let list = try? await client.send(API.listWisps()) else { return .enabled(nil) }
        return .enabled(list.wisps.compactMap { goal in
            guard let chatID = UUID(uuidString: goal.chatId) else { return nil }
            return Errand(title: goal.title, status: goal.status, chatID: chatID)
        })
    }

    var isEnabled: Bool {
        if case .enabled = self { return true }
        return false
    }

    var statusLabel: String {
        switch self {
        case .off: "Wisps are off"
        case .unavailable: "Wisps status unavailable"
        case .enabled(nil): "Couldn’t load standing errands"
        case .enabled(let errands?): errands.isEmpty ? "No standing errands" : "Wisps are on"
        }
    }

    func items(limit: Int, shortcutError: String?) -> [TrayMenuItem] {
        var items: [TrayMenuItem] = [.separator, .header(label: "Wisps")]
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
            items.append(.item(label: "Draft a Wisp…", action: .openHref(href: Self.composerURL.absoluteString),
                               enabled: true, accelerator: shortcutError == nil ? GlobalShortcuts.wispAccelerator : nil))
            if shortcutError != nil { items.append(.header(label: "⌘⇧W unavailable")) }
        }
        items.append(.item(label: "Wisps Settings…", action: .openHref(href: Self.settingsPath),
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
