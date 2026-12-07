import Foundation
import VesperClient

// Port of desktop/src/tray-model.ts: the menu bar menu as data, so its content is unit tested and
// the app only maps it onto NSMenu.

public enum TrayAction: Equatable, Sendable {
    case open
    case openHref(String)
    case quickCapture
    case screenshot
    case pauseRuns
    case resumeRuns
    case restartStack
    case showLogs
    case preferences
    case quit

    init(ffi: ShSetTrayAction) {
        switch ffi {
        case .open: self = .open
        case .openHref(let href): self = .openHref(href)
        case .quickCapture: self = .quickCapture
        case .screenshot: self = .screenshot
        case .pauseRuns: self = .pauseRuns
        case .resumeRuns: self = .resumeRuns
        case .restartStack: self = .restartStack
        case .showLogs: self = .showLogs
        case .preferences: self = .preferences
        case .quit: self = .quit
        }
    }
}

public enum TrayMenuItem: Equatable, Sendable {
    case header(String)
    case item(label: String, action: TrayAction, enabled: Bool = true, accelerator: String? = nil)
    case separator

    /// The visible text, nil for a separator.
    public var label: String? {
        switch self {
        case .header(let l): return l
        case .item(let l, _, _, _): return l
        case .separator: return nil
        }
    }

    public var action: TrayAction? {
        if case .item(_, let a, _, _) = self { return a }
        return nil
    }

    init(ffi: ShSetTrayMenuItem) {
        switch ffi {
        case .header(let label):
            self = .header(label)
        case .item(let label, let action, let enabled, let accelerator):
            self = .item(label: label, action: TrayAction(ffi: action), enabled: enabled, accelerator: accelerator)
        case .separator:
            self = .separator
        }
    }
}

public struct ShortcutSetting: Sendable, Equatable {
    public var enabled: Bool
    public var shortcut: String
    public init(enabled: Bool, shortcut: String) {
        self.enabled = enabled
        self.shortcut = shortcut
    }
}

public struct TrayMenuInput: Sendable {
    public var health: StackHealth
    /// Whether this app runs the stack (Restart / Logs only make sense then).
    public var localStack: Bool
    public var items: [InboxItem]
    public var runs: [RunSummary]
    /// Runs paused from the tray (or on sleep) that Resume would restart.
    public var pausedByVesper: Int
    public var quickCapture: ShortcutSetting?
    public var screenshot: ShortcutSetting?
    /// A line under the status, e.g. "Mac is hot: 1 run at a time".
    public var notice: String?
    public var maxPerSection: Int

    public init(
        health: StackHealth, localStack: Bool = true, items: [InboxItem] = [], runs: [RunSummary] = [],
        pausedByVesper: Int = 0, quickCapture: ShortcutSetting? = nil, screenshot: ShortcutSetting? = nil,
        notice: String? = nil, maxPerSection: Int = 5
    ) {
        self.health = health
        self.localStack = localStack
        self.items = items
        self.runs = runs
        self.pausedByVesper = pausedByVesper
        self.quickCapture = quickCapture
        self.screenshot = screenshot
        self.notice = notice
        self.maxPerSection = maxPerSection
    }
}

public enum TrayLastWindowAction: Equatable, Sendable { case stay, hideDock, quit }

extension InboxItem {
    var shSetFFI: ShSetInboxItemInput {
        ShSetInboxItemInput(
            id: id,
            kind: kind,
            title: title,
            summary: summary,
            href: href,
            createdAt: createdAt,
            resolved: resolved,
            read: read,
            needsYou: needsYou,
            agentName: agent?.name,
            agentHandle: agent?.handle,
            runId: runId
        )
    }
}

extension StackHealth {
    var shSetFFI: ShSetStackHealthInput {
        ShSetStackHealthInput(
            phase: phase.rawValue,
            title: title,
            message: message,
            nextStep: nextStep,
            downloadedBytes: downloadedBytes,
            totalBytes: totalBytes,
            isVerifyingImage: isVerifyingImage
        )
    }
}

public enum TrayModel {
    public static func clipLabel(_ text: String, max: Int = 48) -> String {
        shSetTrayClipLabel(text: text, maxChars: Int64(max))
    }

    /// Open, unread Needs-you items, newest first.
    public static func newestNeedsYou(_ items: [InboxItem]) -> [InboxItem] {
        let indices = shSetTrayNewestNeedsYouIndices(items: items.map(\.shSetFFI))
        return indices.map { items[Int($0)] }
    }

    /// Builds the tray menu from the latest inbox, runs and stack health.
    public static func buildTrayMenu(_ input: TrayMenuInput) -> [TrayMenuItem] {
        let ffiInput = ShSetTrayMenuInput(
            health: input.health.shSetFFI,
            localStack: input.localStack,
            items: input.items.map(\.shSetFFI),
            runs: input.runs.map {
                ShSetRunSummaryInput(
                    id: $0.id,
                    state: $0.state,
                    purpose: $0.purpose,
                    workTitle: $0.workTitle,
                    agentName: $0.agent?.name,
                    waitReason: $0.waitReason
                )
            },
            pausedByVesper: Int64(input.pausedByVesper),
            quickCapture: input.quickCapture.map { ShSetShortcutInput(enabled: $0.enabled, shortcut: $0.shortcut) },
            screenshot: input.screenshot.map { ShSetShortcutInput(enabled: $0.enabled, shortcut: $0.shortcut) },
            notice: input.notice,
            maxPerSection: Int64(input.maxPerSection)
        )
        return shSetTrayBuildMenu(input: ffiInput).map(TrayMenuItem.init(ffi:))
    }

    /// Whether the menu bar icon should display its top-right red attention dot.
    /// Stack errors always show the dot; otherwise it reflects unread Needs-you items when enabled.
    public static func showsAttentionDot(phase: StackPhase, count: Int, showBadge: Bool) -> Bool {
        shSetTrayShowsAttentionDot(phase: phase.rawValue, count: Int64(count), showBadge: showBadge)
    }

    public static func trayTooltip(_ health: StackHealth, count: Int) -> String {
        shSetTrayTooltip(title: health.title, count: Int64(count))
    }

    /// What to do when the last window closes. "menuBar" needs the tray: without it the app would
    /// be invisible, so it falls back to the Dock.
    public static func lastWindowClosedAction(trayEnabled: Bool, policy: LastWindowPolicy) -> TrayLastWindowAction {
        switch shSetTrayLastWindowClosedAction(trayEnabled: trayEnabled, policy: policy.rawValue) {
        case "quit": return .quit
        case "hideDock": return .hideDock
        default: return .stay
        }
    }

    /// Tray icon state for a stack phase.
    public enum IconState: Equatable, Sendable { case running, starting, error }

    public static func iconState(_ phase: StackPhase) -> IconState {
        switch shSetTrayIconState(phase: phase.rawValue) {
        case "running": return .running
        case "starting": return .starting
        default: return .error
        }
    }
}

/// Parses the API's ISO-8601 timestamps (with or without fractional seconds). Unparseable → distantPast.
public func parseISODate(_ s: String) -> Date {
    shSetParseIsoDateEpoch(raw: s).map { Date(timeIntervalSince1970: $0) } ?? .distantPast
}
