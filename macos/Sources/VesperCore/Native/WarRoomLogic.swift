import Foundation
import VesperClient

extension PeWrPhase {
    public var rawValue: String { wireName() }

    public init?(rawValue: String) {
        guard let phase = peWrPhaseFromWire(raw: rawValue) else { return nil }
        self = phase
    }

    public var stepNumber: Int { Int(peWrPhaseMeta(phase: self).stepNumber) }
    public var shortLabel: String { peWrPhaseMeta(phase: self).shortLabel }
    public var numberedLabel: String { peWrPhaseMeta(phase: self).numberedLabel }
    public var subtitle: String { peWrPhaseMeta(phase: self).subtitle }
}

/// Pure formatting and filtering helpers for Blind War Room.
public enum WarRoomLogic: Sendable {
    public static let maxPersonas = 6

    private static func rustGroups(_ groups: [API.ChatHarnessModels]) -> [PeWrChatHarnessGroup] {
        groups.map { group in
            PeWrChatHarnessGroup(
                harness: group.harness.rawValue,
                label: group.label,
                available: group.available,
                models: group.models.map { PeWrChatModelItem(id: $0.id, label: $0.label, isDefault: $0.default) }
            )
        }
    }

    // MARK: - Session Status

    public static func statusLabel(for status: String) -> String {
        peWrStatusInfo(status: status).label
    }

    /// Sidebar status dot tone matching WarRoomNav spec:
    /// `.accent` for ready, `.blocked` for running, `.danger` for failed.
    public static func statusTone(for status: String) -> Tone {
        Tone(rawValue: peWrStatusInfo(status: status).tone) ?? .neutral
    }

    // MARK: - Model Selection Specs

    /// Human-readable label for a `"harness:model"` spec (or `defaultLabel` when empty).
    public static func modelDisplayLabel(
        spec: String,
        groups: [API.ChatHarnessModels],
        defaultLabel: String = "Default"
    ) -> String {
        peWrModelDisplayLabel(spec: spec, groups: rustGroups(groups), defaultLabel: defaultLabel)
    }

    // MARK: - Search & Filtering

    public static func filterSessions(_ sessions: [WarRoomSession], query: String) -> [WarRoomSession] {
        peWrFilterSessions(sessions: sessions, query: query)
    }
}
