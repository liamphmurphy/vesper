import Foundation
import VesperClient

/// Display logic for per-chat execution backends (microVM vs. the person's own machine).
public enum ChatExecutionDisplay {
    public static let thisMacName = "This Mac"

    /// How a server-written execution system message is drawn: amber host chip, or neutral.
    public enum MarkerKind: Sendable, Equatable { case host, microvm, refused }

    /// The one list of system-message prefixes the server writes as execution markers.
    public static let markerPrefixes: [(prefix: String, kind: MarkerKind)] = [
        ("Switched to host", .host), ("Switched to microVM", .microvm),
        ("Following the Space default", .microvm), ("Host request refused", .refused),
        ("Ran in microVM instead", .microvm),
    ]

    public static func marker(forSystemBody body: String) -> MarkerKind? {
        let text = body.trimmingCharacters(in: .whitespacesAndNewlines)
        return markerPrefixes.first { text.hasPrefix($0.prefix) }?.kind
    }

    public static func nodeName(_ node: API.HostNode?) -> String {
        let name = node?.name.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return name.isEmpty ? thisMacName : name
    }

    public static func isThisMac(_ node: API.HostNode?) -> Bool { nodeName(node) == thisMacName }

    public static func runButtonLabel(_ node: API.HostNode?) -> String {
        isThisMac(node) ? "Run on this Mac" : "Run on \(nodeName(node))"
    }

    public static func proposalTitle(_ node: API.HostNode?) -> String {
        "Switch this chat to run on \(isThisMac(node) ? "your Mac" : nodeName(node))?"
    }

    public static func liveApprovalTitle(persona: String?, node: API.HostNode?) -> String {
        "Allow \(persona ?? "the assistant") to run this on \(isThisMac(node) ? "your Mac" : nodeName(node))?"
    }

    public struct Pill: Sendable, Equatable {
        public var label: String
        public var isHost: Bool
        public var locked: Bool
    }

    /// The header pill for where the next turn runs.
    public static func pill(for exec: API.ChatExecution) -> Pill {
        guard exec.backend == .host else { return Pill(label: "microVM", isHost: false, locked: exec.locked) }
        return Pill(label: exec.hostNode.map { "Host · \(nodeName($0))" } ?? "Host", isHost: true, locked: false)
    }

    public struct MenuState: Sendable, Equatable {
        public var microvmSubtitle: String
        public var hostTitle: String
        public var hostEnabled: Bool
        /// Caption under the disabled host item, e.g. "Work never allows host".
        public var hostDisabledCaption: String?
        public var hostChecked: Bool
        public var showsUseSpaceDefault: Bool
        public var useSpaceDefaultTitle: String
        public var showsWhyLocked: Bool
    }

    public static func menuState(for exec: API.ChatExecution, spaceName: String) -> MenuState {
        let followsDefault = exec.override == nil && exec.spaceDefault == .microvm
        return MenuState(
            microvmSubtitle: exec.locked ? "Isolated VM · required here" : (followsDefault ? "Isolated VM · Space default" : "Isolated VM"),
            hostTitle: "Host · \(exec.hostNode.map { nodeName($0) } ?? "any online machine")",
            hostEnabled: !exec.locked,
            hostDisabledCaption: exec.locked ? "\(spaceName) never allows host" : nil,
            hostChecked: exec.backend == .host,
            showsUseSpaceDefault: exec.override != nil && !exec.locked,
            useSpaceDefaultTitle: "Use Space default (\(exec.spaceDefault == .host ? "Host" : "microVM"))",
            showsWhyLocked: exec.locked
        )
    }

    /// Whether a message's run ran on host (gets the HOST badge).
    public static func isHostRun(runId: String?, hostRunIds: [String]) -> Bool {
        guard let runId, !runId.isEmpty else { return false }
        return hostRunIds.contains { $0.caseInsensitiveCompare(runId) == .orderedSame }
    }
}
