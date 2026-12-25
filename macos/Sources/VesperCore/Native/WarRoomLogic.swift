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

/// Filter modes for the Calibrated Decision Ledger.
public typealias WarRoomDecisionFilter = PeWrDecisionFilter

extension PeWrDecisionFilter {
    public var rawValue: String { wireName() }

    public init?(rawValue: String) {
        guard let filter = peWrDecisionFilterFromWire(raw: rawValue) else { return nil }
        self = filter
    }

    public var label: String { peWrDecisionFilterMeta(filter: self).label }
    public var shortLabel: String { peWrDecisionFilterMeta(filter: self).shortLabel }
    public var icon: String { peWrDecisionFilterMeta(filter: self).icon }
}

/// Graded outcome options for a committed decision.
public typealias WarRoomOutcome = PeWrOutcome

extension PeWrOutcome {
    public var rawValue: String { wireName() }

    public init?(rawValue: String) {
        guard let outcome = peWrOutcomeFromWire(raw: rawValue) else { return nil }
        self = outcome
    }

    public var label: String { peWrOutcomeMeta(outcome: self).label }
    public var score: Double { peWrOutcomeMeta(outcome: self).score }
    public var tone: Tone { Tone(rawValue: peWrOutcomeMeta(outcome: self).tone) ?? .neutral }
    public var pillTone: String { peWrOutcomeMeta(outcome: self).pillTone }
}

/// Pure formatting, filtering, and calibration helpers for Blind War Room & Decision Ledger.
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

    private static func rustDecision(_ decision: WarRoomDecisionEntry, now: Date) -> PeWrDecisionInput {
        let dueEpoch = APIDate.parse(decision.reviewDueAt)?.timeIntervalSince1970
        let safeDue = dueEpoch.flatMap { $0.isFinite ? $0 : nil }
        let timeline: String? = {
            guard decision.status == "reviewed",
                  let reviewedAt = decision.reviewedAt,
                  !reviewedAt.isEmpty
            else { return nil }
            let formatted = APIDate.timeline(reviewedAt, now: now)
            return formatted.isEmpty ? nil : formatted
        }()
        return PeWrDecisionInput(
            status: decision.status,
            outcome: decision.outcome,
            reviewDueAt: decision.reviewDueAt,
            dueEpochSecs: safeDue,
            reviewedAt: decision.reviewedAt,
            reviewedTimeline: timeline,
            title: decision.title,
            chosenOption: decision.chosenOption,
            decisionSummary: decision.decisionSummary,
            killCriteria: decision.killCriteria,
            dissentSummary: decision.dissentSummary,
            knowledgeArtifactId: decision.knowledgeArtifactId,
            knowledgePath: decision.knowledgePath
        )
    }

    // MARK: - Session Status

    public static func statusLabel(for status: String) -> String {
        peWrStatusInfo(status: status).label
    }

    /// Sidebar status dot tone matching WarRoomNav spec:
    /// `.done` for decided, `.accent` for ready, `.blocked` for running, `.danger` for failed.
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

    // MARK: - Decision Status & Review Countdown

    public static func isDecisionDue(_ decision: WarRoomDecisionEntry, now: Date = Date()) -> Bool {
        peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).isDue
    }

    public static func decisionStatusTone(for decision: WarRoomDecisionEntry, now: Date = Date()) -> Tone {
        Tone(rawValue: peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).tone) ?? .accent
    }

    public static func reviewCountdownText(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).countdownText
    }

    // MARK: - Calibration & Brier Formatting

    /// Computes a human-readable calibration grade if the server did not return one.
    public static func calibrationGrade(for stats: WarRoomCalibrationStats) -> String {
        peWrCalibrationDisplay(stats: stats).grade
    }

    public static func calibrationGradeTone(for score: Double?, reviewedCount: Int) -> Tone {
        Tone(rawValue: peWrBrierGradeInfo(score: score, reviewedCount: Int64(reviewedCount)).tone) ?? .neutral
    }

    /// Concise badge text for the sidebar calibration item (prefers Brier score like "0.08", else grade).
    public static func calibrationSidebarTrailing(for stats: WarRoomCalibrationStats?) -> String? {
        guard let stats else { return nil }
        return peWrCalibrationDisplay(stats: stats).sidebarTrailing
    }

    // MARK: - Search & Filtering

    public static func filterSessions(_ sessions: [WarRoomSession], query: String) -> [WarRoomSession] {
        peWrFilterSessions(sessions: sessions, query: query)
    }

    public static func filterDecisions(
        _ decisions: [WarRoomDecisionEntry],
        filter: WarRoomDecisionFilter,
        query: String,
        now: Date = Date()
    ) -> [WarRoomDecisionEntry] {
        peWrFilterDecisionIndices(
            decisions: decisions.map { rustDecision($0, now: now) },
            filter: filter,
            query: query,
            nowEpochSecs: now.timeIntervalSince1970
        )
        .map(Int.init)
        .compactMap { decisions.indices.contains($0) ? decisions[$0] : nil }
    }

    // MARK: - Navigation & Draft Helpers

    /// Converts a decision's `knowledgePath` into an in-app `/knowledge/...` route.
    public static func knowledgeRoute(for knowledgePath: String) -> String? {
        peWrKnowledgeRoute(artifactId: nil, knowledgePath: knowledgePath)
    }

    /// Resolves the best native Knowledge route for a decision entry, preferring its
    /// artifact UUID (`/knowledge/:id`) so Vesper opens the exact page directly.
    public static func knowledgeRoute(for decision: WarRoomDecisionEntry) -> String? {
        peWrKnowledgeRoute(artifactId: decision.knowledgeArtifactId, knowledgePath: decision.knowledgePath)
    }
}
