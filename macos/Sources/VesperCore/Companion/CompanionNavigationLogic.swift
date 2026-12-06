import Foundation

/// Pure presentation logic for the iOS Companion top connection banner and More-tab status badge.
/// Healthy `.connected` sessions hide the top banner to reclaim vertical screen space on iPhone;
/// transport details remain visible in More › Mac Connection.
public enum CompanionConnectionBannerLogic: Sendable {
    public enum BannerState: Sendable, Equatable {
        case hidden
        case connecting(hostName: String)
        case unreachable(message: String)
    }

    public enum StatusTone: Sendable, Equatable {
        case connectedLAN
        case connectedTailscale
        case connecting
        case offline
    }

    public struct ConnectionSummary: Sendable, Equatable {
        public let label: String
        public let tone: StatusTone

        public init(label: String, tone: StatusTone) {
            self.label = label
            self.tone = tone
        }
    }

    public static func banner(for state: CompanionConnectionState, hostName: String?) -> BannerState {
        switch state {
        case .unpaired, .connected:
            return .hidden
        case .connecting:
            let trimmed = hostName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return .connecting(hostName: trimmed.isEmpty ? "Mac" : trimmed)
        case .unreachable(let msg):
            return .unreachable(message: msg)
        }
    }

    public static func summary(for state: CompanionConnectionState, hostName: String?) -> ConnectionSummary {
        let trimmed = hostName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let host = trimmed.isEmpty ? "Mac" : trimmed
        switch state {
        case .unpaired:
            return ConnectionSummary(label: "Not paired", tone: .offline)
        case .connecting:
            return ConnectionSummary(label: "Connecting\u{2026}", tone: .connecting)
        case .connected(let transport, _):
            return ConnectionSummary(
                label: "\(host) \u{00B7} \(transport.displayName)",
                tone: transport == .lan ? .connectedLAN : .connectedTailscale
            )
        case .unreachable:
            return ConnectionSummary(label: "Offline", tone: .offline)
        }
    }
}

/// Pure route mapping from validated `DeepLinks` navigation paths into iOS Companion destinations.
public enum CompanionRouteLogic: Sendable {
    public enum Destination: Sendable, Equatable {
        case inbox
        case voiceTriage
        case mission
        case chat(id: String)
        case knowledge(id: String)
        case run(id: String)
        case spaces
        case space(id: String)
        case calendar
        case maps
        case activityWork
    }

    public static func destination(forPath path: String) -> Destination? {
        let parts = path.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        switch (parts.first, parts.count) {
        case ("inbox", 1):
            return .inbox
        case ("voice-triage", 1):
            return .voiceTriage
        case ("mission", 1):
            return .mission
        case ("chat", 2):
            return .chat(id: parts[1])
        case ("knowledge", 2):
            return .knowledge(id: parts[1])
        case ("runs", 2):
            return .run(id: parts[1])
        case ("spaces", 1):
            return .spaces
        case ("spaces", 2):
            return .space(id: parts[1])
        case ("calendar", 1):
            return .calendar
        case ("maps", 1):
            return .maps
        case ("tickets", 2), ("epics", 2):
            return .activityWork
        default:
            return nil
        }
    }
}
