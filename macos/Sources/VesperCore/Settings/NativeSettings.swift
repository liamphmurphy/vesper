import Foundation
import VesperClient

// Mirror of desktop/src/settings.ts. The same `native` object in config.json, the same defaults and
// the same repair rules. Anything that reaches outside the app (an update check, a login item, a
// global shortcut) is opt-in.

public enum NotificationKind {
    /// Inbox kinds the app can alert on, in the order Settings lists them.
    public static let all = shSetNotificationKindsAll()
}

/// Approval surfaces Touch ID can guard.
public enum TouchIdScope: String, Sendable, Codable, CaseIterable {
    case runApprovals = "run_approvals"
    case pushRequests = "push_requests"
    case connectorApprovals = "connector_approvals"
    case secretApprovals = "secret_approvals"
    case vmCapabilities = "vm_capabilities"
}

public enum SleepPolicy: String, Sendable, Codable, CaseIterable { case keep, pause }

/// What closing the last window does: stay in the Dock, live only in the menu bar, or quit.
public enum LastWindowPolicy: String, Sendable, Codable, CaseIterable { case dock, menuBar, quit }

/// How tabs are shown: one native window per tab under the system tab strip, or Safari-style
/// compact tabs drawn in the toolbar of a single window.
public enum TabLayout: String, Sendable, Codable, CaseIterable { case separate, compact }

public enum EditorKind: String, Sendable, Codable, CaseIterable { case terminal, app }

public let defaultQuickCaptureShortcut = "Alt+Shift+Space"
public let defaultScreenshotShortcut = "Alt+Shift+S"
public let defaultShowHideShortcut = "Alt+Shift+V"
public let defaultUpdateFeedURL = "https://api.github.com/repos/liamphmurphy/vesper/releases/latest"

public struct QuietHours: Sendable, Codable, Equatable {
    public var enabled: Bool
    public var start: String
    public var end: String
    public init(enabled: Bool = false, start: String = "22:00", end: String = "08:00") {
        self.enabled = enabled
        self.start = start
        self.end = end
    }
}

/// Which alerts to show and how (settings `notifications`, and the policy functions' input).
public struct NotificationPolicy: Sendable, Codable, Equatable {
    public var enabled: Bool
    /// By inbox kind (see `NotificationKind.all`). A kind that isn't listed is on.
    public var kinds: [String: Bool]
    /// Approve/Decline and inline Reply buttons on approvals and questions.
    public var actions: Bool
    /// Group alerts for the same run or ticket in Notification Center.
    public var groupByWork: Bool
    /// Alert once when a ticket or planning run completes or fails.
    public var runFinished: Bool
    public var sound: Bool
    public var quietHours: QuietHours

    public init(
        enabled: Bool = true, kinds: [String: Bool]? = nil, actions: Bool = true, groupByWork: Bool = true,
        runFinished: Bool = true, sound: Bool = true, quietHours: QuietHours = QuietHours()
    ) {
        self.enabled = enabled
        self.kinds = kinds ?? Dictionary(uniqueKeysWithValues: NotificationKind.all.map { ($0, true) })
        self.actions = actions
        self.groupByWork = groupByWork
        self.runFinished = runFinished
        self.sound = sound
        self.quietHours = quietHours
    }
}

public struct NativeSettings: Sendable, Codable, Equatable {
    public struct Tray: Sendable, Codable, Equatable {
        public var enabled = true
        public var onLastWindowClose: LastWindowPolicy = .dock
        public var showCount = true
        public init() {}
    }
    public struct Login: Sendable, Codable, Equatable {
        public var openAtLogin = false
        public var startHidden = true
        public init() {}
    }
    public struct Shortcut: Sendable, Codable, Equatable {
        public var enabled = false
        public var shortcut: String
        public init(shortcut: String) { self.shortcut = shortcut }
    }
    public struct Dock: Sendable, Codable, Equatable {
        public var menu = true
        public var progress = true
        public init() {}
    }
    public struct BackupExport: Sendable, Codable, Equatable {
        public var enabled = false
        public var folder = ""
        public var everyHours = 24
        public var keep = 7
        public init() {}
    }
    public struct Backups: Sendable, Codable, Equatable {
        public var excludeFromTimeMachine = true
        public var export = BackupExport()
        public init() {}
    }
    public struct Editor: Sendable, Codable, Equatable {
        public var kind: EditorKind = .terminal
        public var command = "nvim"
        public var app = "Visual Studio Code"
        public init() {}
    }
    public struct Workspaces: Sendable, Codable, Equatable {
        public var terminalApp = "Terminal"
        public var editor = Editor()
        public init() {}
    }
    public struct DeepLinks: Sendable, Codable, Equatable {
        public var enabled = true
        public var openGitHubPRsInWorkbench = true
        public init() {}
    }
    public struct Power: Sendable, Codable, Equatable {
        public var preventSleepWhileRunning = true
        public var onSleep: SleepPolicy = .keep
        public var warnOnBattery = true
        public var confirmQuitWithActiveRuns = true
        public var easeOffWhenHot = true
        public init() {}
    }
    public struct Stack: Sendable, Codable, Equatable {
        public var autoRestart = true
        public var minFreeDiskGb = 10
        public var runnerSlots = 2
        /// Absolute paths of extra root certificate files (PEM or DER) for agent VMs (RUNNER_EXTRA_CA_FILE).
        public var extraCaFiles: [String] = []
        /// Allow paired iPhone/mobile companions to reach Vesper over TLS on local Wi-Fi and Tailscale.
        public var companionEnabled = false
        /// TCP port for the opt-in TLS companion listener (VESPER_COMPANION_ADDR).
        public var companionPort = 8443
        public init() {}
    }
    public struct Files: Sendable, Codable, Equatable {
        public var dockDrop = true
        public init() {}
    }
    public struct TouchId: Sendable, Codable, Equatable {
        public var enabled = false
        public var scopes: [String: Bool] = Dictionary(uniqueKeysWithValues: TouchIdScope.allCases.map { ($0.rawValue, true) })
        public init() {}
        public func isOn(_ scope: TouchIdScope) -> Bool { scopes[scope.rawValue] ?? false }
    }
    public struct Updates: Sendable, Codable, Equatable {
        public var checkEnabled = false
        public var feedUrl = defaultUpdateFeedURL
        public init() {}
    }

    public struct Tabs: Sendable, Codable, Equatable {
        public var layout: TabLayout = .separate
        public init() {}
    }

    public var tray = Tray()
    public var login = Login()
    public var notifications = NotificationPolicy()
    public var quickCapture = Shortcut(shortcut: defaultQuickCaptureShortcut)
    public var screenshot = Shortcut(shortcut: defaultScreenshotShortcut)
    public var showHide = Shortcut(shortcut: defaultShowHideShortcut)
    public var dock = Dock()
    public var backups = Backups()
    public var workspaces = Workspaces()
    public var deepLinks = DeepLinks()
    public var power = Power()
    public var stack = Stack()
    public var files = Files()
    public var touchId = TouchId()
    public var updates = Updates()
    public var tabs = Tabs()
    /// Nil preserves pre-existing defaults/web-storage appearance until configured in native Settings.
    public var appearance: AppearancePreference?

    public init() {}

    /// Effective appearance preference, defaulting to the macOS system preset until customized.
    public var effectiveAppearance: AppearancePreference {
        appearance ?? .macOSDefault
    }

    public static func defaults() -> NativeSettings { NativeSettings() }
}

// MARK: - Validation helpers (settings.ts)

public func isValidClockTime(_ value: Any?) -> Bool {
    guard let s = value as? String else { return false }
    return shSetIsValidClockTime(value: s)
}

/// An app name for `open -a`: letters, digits, spaces and a little punctuation.
public func isValidAppName(_ value: Any?) -> Bool {
    guard let s = value as? String else { return false }
    return shSetIsValidAppName(value: s)
}

/// A command for "Open in editor" run in Terminal: a program and plain arguments. No quotes, `$`,
/// backtick, `;`, `|`, `&` or redirects, so it can't become more than one command.
public func isValidTerminalCommand(_ value: Any?) -> Bool {
    guard let s = value as? String else { return false }
    return shSetIsValidTerminalCommand(value: s)
}

/// An absolute folder path, or "" for none.
public func normalizeFolder(_ value: Any?, fallback: String) -> String {
    guard let s = value as? String else { return fallback }
    return shSetNormalizeFolder(value: s, fallback: fallback)
}

/// An absolute CA certificate file path (no colons, since RUNNER_EXTRA_CA_FILE is colon-separated).
public func normalizeCaFilePath(_ value: Any?) -> String? {
    guard let s = value as? String else { return nil }
    return shSetNormalizeCaFilePath(value: s)
}

/// Normalizes a list of absolute CA certificate file paths, deduplicating in order.
public func normalizeCaFilePaths(_ value: Any?, fallback: [String]) -> [String] {
    guard let list = value as? [Any] else { return fallback }
    return shSetNormalizeCaFilePaths(values: list.compactMap { $0 as? String })
}

/// Only https feeds (or http on loopback, for testing) are accepted.
public func normalizeFeedURL(_ value: Any?, fallback: String) -> String {
    guard let s = value as? String else { return fallback }
    return shSetNormalizeFeedUrl(value: s, fallback: fallback)
}

// MARK: - Normalisation

private func encodeJSONString(_ raw: Any?) -> String {
    guard let raw, JSONSerialization.isValidJSONObject(raw),
          let data = try? JSONSerialization.data(withJSONObject: raw),
          let str = String(data: data, encoding: .utf8)
    else { return "null" }
    return str
}

extension NativeSettings {
    /// Accepts a partial or hostile settings object (from disk or from Settings) and returns a
    /// complete, valid one. Unknown keys are dropped; invalid values fall back to `base` (the
    /// defaults, or the current settings when applying a patch).
    public static func normalize(_ raw: Any?, base: NativeSettings = NativeSettings()) -> NativeSettings {
        let baseJSON = (try? JSONEncoder().encode(base)).flatMap { String(data: $0, encoding: .utf8) }
        let normalized = shSetNormalizeNativeSettingsJson(rawJson: encodeJSONString(raw), baseJson: baseJSON)
        guard let data = normalized.data(using: .utf8),
              let decoded = try? JSONDecoder().decode(NativeSettings.self, from: data)
        else { return base }
        return decoded
    }

    /// The settings as a JSON object (what is written under `native`).
    public func jsonObject() -> [String: Any] {
        guard let data = try? JSONEncoder().encode(self),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return [:] }
        return object
    }

    /// Applies a partial patch (a JSON object, as from the Settings window) on top of these settings.
    public func applying(patch: Any?) -> NativeSettings {
        let baseJSON = (try? JSONEncoder().encode(self)).flatMap { String(data: $0, encoding: .utf8) }
            ?? shSetNativeSettingsDefaultsJson()
        let patched = shSetApplyNativeSettingsPatchJson(baseJson: baseJSON, patchJson: encodeJSONString(patch))
        guard let data = patched.data(using: .utf8),
              let decoded = try? JSONDecoder().decode(NativeSettings.self, from: data)
        else { return self }
        return decoded
    }
}
