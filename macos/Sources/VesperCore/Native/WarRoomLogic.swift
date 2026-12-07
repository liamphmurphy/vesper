import Foundation
import VesperClient

/// Interactive deliberation phase shown in the War Room 3-step stepper.
public typealias WarRoomPhase = PeWrPhase

extension PeWrPhase: CaseIterable {
    public static var allCases: [PeWrPhase] { [.blind, .redTeam, .synthesis] }

    public var rawValue: String {
        switch self {
        case .blind: "blind"
        case .redTeam: "red_team"
        case .synthesis: "synthesis"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "blind": self = .blind
        case "red_team": self = .redTeam
        case "synthesis": self = .synthesis
        default: return nil
        }
    }

    public var stepNumber: Int { Int(peWrPhaseMeta(phase: self).stepNumber) }
    public var shortLabel: String { peWrPhaseMeta(phase: self).shortLabel }
    public var numberedLabel: String { peWrPhaseMeta(phase: self).numberedLabel }
    public var subtitle: String { peWrPhaseMeta(phase: self).subtitle }
}

/// Filter modes for the Calibrated Decision Ledger.
public typealias WarRoomDecisionFilter = PeWrDecisionFilter

extension PeWrDecisionFilter: CaseIterable {
    public static var allCases: [PeWrDecisionFilter] { [.all, .due, .open, .reviewed] }

    public var rawValue: String {
        switch self {
        case .all: "all"
        case .due: "due"
        case .open: "open"
        case .reviewed: "reviewed"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "all": self = .all
        case "due": self = .due
        case "open": self = .open
        case "reviewed": self = .reviewed
        default: return nil
        }
    }

    public var label: String { peWrDecisionFilterMeta(filter: self).label }
    public var shortLabel: String { peWrDecisionFilterMeta(filter: self).shortLabel }
    public var icon: String { peWrDecisionFilterMeta(filter: self).icon }
}

/// Graded outcome options for a committed decision.
public typealias WarRoomOutcome = PeWrOutcome

extension PeWrOutcome: CaseIterable {
    public static var allCases: [PeWrOutcome] { [.succeeded, .mixed, .failed] }

    public var rawValue: String {
        switch self {
        case .succeeded: "succeeded"
        case .mixed: "mixed"
        case .failed: "failed"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "succeeded": self = .succeeded
        case "mixed": self = .mixed
        case "failed": self = .failed
        default: return nil
        }
    }

    public var label: String { peWrOutcomeMeta(outcome: self).label }
    public var score: Double { peWrOutcomeMeta(outcome: self).score }
    public var tone: Tone { Tone(rawValue: peWrOutcomeMeta(outcome: self).tone) ?? .neutral }
    public var pillTone: String { peWrOutcomeMeta(outcome: self).pillTone }
}

/// Pre-filled draft values when committing a War Room synthesis into the Decision Ledger.
public typealias WarRoomCommitDraft = PeWrCommitDraft

public extension PeWrCommitDraft {
    var confidencePct: Int {
        get { Int(confidencePctRaw) }
        set { confidencePctRaw = Int64(newValue) }
    }

    var reviewIntervalDays: Int {
        get { Int(reviewIntervalDaysRaw) }
        set { reviewIntervalDaysRaw = Int64(newValue) }
    }

    var alternatives: [WarRoomDecisionAlternative] {
        get { alternativesRaw.map { WarRoomDecisionAlternative(option: $0.option, reason: $0.reason) } }
        set { alternativesRaw = newValue.map { PeWrAlternative(option: $0.option, reason: $0.reason) } }
    }

    init(
        title: String,
        decisionSummary: String,
        chosenOption: String,
        confidencePct: Int,
        killCriteria: String,
        dissentSummary: String,
        reviewIntervalDays: Int = 90,
        alternatives: [WarRoomDecisionAlternative] = []
    ) {
        self.init(
            title: title,
            decisionSummary: decisionSummary,
            chosenOption: chosenOption,
            confidencePctRaw: Int64(confidencePct),
            killCriteria: killCriteria,
            dissentSummary: dissentSummary,
            reviewIntervalDaysRaw: Int64(reviewIntervalDays),
            alternativesRaw: alternatives.map { PeWrAlternative(option: $0.option, reason: $0.reason) }
        )
    }
}

/// Pure formatting, filtering, and calibration helpers for Blind War Room & Decision Ledger.
public enum WarRoomLogic: Sendable {
    public static let minPersonas = 2
    public static let maxPersonas = 6
    public static let defaultReviewIntervalDays = 90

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

    private static func rustCalibrationStats(_ stats: WarRoomCalibrationStats) -> PeWrCalibrationStatsInput {
        PeWrCalibrationStatsInput(
            reviewedCount: Int64(stats.reviewedCount),
            avgConfidencePct: stats.avgConfidencePct,
            avgOutcomeRate: stats.avgOutcomeRate,
            brierScore: stats.brierScore,
            calibrationGrade: stats.calibrationGrade
        )
    }

    // MARK: - Session Status

    public static func isRunningStatus(_ status: String) -> Bool {
        peWrStatusInfo(status: status).isRunning
    }

    public static func statusLabel(for status: String) -> String {
        peWrStatusInfo(status: status).label
    }

    /// Sidebar status dot tone matching WarRoomNav spec:
    /// `.done` for decided, `.accent` for ready, `.blocked` for running, `.danger` for failed.
    public static func statusTone(for status: String) -> Tone {
        Tone(rawValue: peWrStatusInfo(status: status).tone) ?? .neutral
    }

    /// `TonePill` key ("done", "review", "human", "blocked", "neutral").
    public static func statusPillTone(for status: String) -> String {
        peWrStatusInfo(status: status).pillTone
    }

    // MARK: - Model Selection Specs

    /// Formats a `(harness, model)` pair as `"harness:model"`.
    public static func formatModelSpec(harness: String, model: String) -> String {
        peWrFormatModelSpec(harness: harness, model: model)
    }

    /// Splits a `"harness:model"` spec into its harness and model IDs.
    public static func parseModelSpec(_ spec: String) -> (harness: String, model: String)? {
        guard let parsed = peWrParseModelSpec(spec: spec) else { return nil }
        return (parsed.harness, parsed.model)
    }

    /// Picks the default available `"harness:model"` from `GET /chat-models`.
    public static func defaultModelSpec(from groups: [API.ChatHarnessModels]) -> String? {
        peWrDefaultModelSpec(groups: rustGroups(groups))
    }

    /// Human-readable label for a `"harness:model"` spec (or `defaultLabel` when empty).
    public static func modelDisplayLabel(
        spec: String,
        groups: [API.ChatHarnessModels],
        defaultLabel: String = "Default"
    ) -> String {
        peWrModelDisplayLabel(spec: spec, groups: rustGroups(groups), defaultLabel: defaultLabel)
    }

    /// Default phase to display when opening a session detail.
    public static func defaultPhase(for detail: WarRoomSessionDetail) -> WarRoomPhase {
        peWrDefaultPhase(
            hasSynthesis: detail.session.synthesis != nil,
            hasRedTeam: !detail.redTeamEntries.isEmpty
        )
    }

    // MARK: - Decision Status & Review Countdown

    public static func isDecisionDue(_ decision: WarRoomDecisionEntry, now: Date = Date()) -> Bool {
        peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).isDue
    }

    public static func decisionStatusLabel(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).label
    }

    public static func decisionStatusTone(for decision: WarRoomDecisionEntry, now: Date = Date()) -> Tone {
        Tone(rawValue: peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).tone) ?? .accent
    }

    public static func decisionPillTone(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).pillTone
    }

    public static func reviewCountdownText(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        peWrDecisionStatusInfo(decision: rustDecision(decision, now: now), nowEpochSecs: now.timeIntervalSince1970).countdownText
    }

    // MARK: - Calibration & Brier Formatting

    public static func brierScoreText(_ score: Double?) -> String {
        peWrBrierScoreText(score: score)
    }

    public static func percentText(_ value: Double) -> String {
        peWrPercentText(value: value)
    }

    /// Computes a human-readable calibration grade if the server did not return one.
    public static func calibrationGrade(for stats: WarRoomCalibrationStats) -> String {
        peWrCalibrationDisplay(stats: rustCalibrationStats(stats)).grade
    }

    public static func brierGrade(for score: Double?, reviewedCount: Int) -> String {
        peWrBrierGradeInfo(score: score, reviewedCount: Int64(reviewedCount)).grade
    }

    public static func calibrationGradeTone(for score: Double?, reviewedCount: Int) -> Tone {
        Tone(rawValue: peWrBrierGradeInfo(score: score, reviewedCount: Int64(reviewedCount)).tone) ?? .neutral
    }

    public static func calibrationGradePillTone(for score: Double?, reviewedCount: Int) -> String {
        peWrBrierGradeInfo(score: score, reviewedCount: Int64(reviewedCount)).pillTone
    }

    /// Concise badge text for the sidebar calibration item (prefers Brier score like "0.08", else grade).
    public static func calibrationSidebarTrailing(for stats: WarRoomCalibrationStats?) -> String? {
        guard let stats else { return nil }
        return peWrCalibrationDisplay(stats: rustCalibrationStats(stats)).sidebarTrailing
    }

    public static func calibrationHeadline(for stats: WarRoomCalibrationStats) -> String {
        peWrCalibrationDisplay(stats: rustCalibrationStats(stats)).headline
    }

    /// Delta between a persona's red-team confidence and their blind confidence, e.g. `"-12%"` or `"+5%"`.
    public static func confidenceAdjustmentText(blindConfidence: Int?, redTeamConfidence: Int) -> String? {
        peWrConfidenceAdjustmentText(
            blindConfidence: blindConfidence.map(Int64.init),
            redTeamConfidence: Int64(redTeamConfidence)
        )
    }

    public static func personaPrescienceSorted(_ stats: [WarRoomPersonaPrescienceStat]) -> [WarRoomPersonaPrescienceStat] {
        let items = stats.enumerated().map { idx, stat in
            PeWrPrescienceSortItem(
                index: UInt32(idx),
                prescienceRate: stat.prescienceRate,
                prescientCount: Int64(stat.prescientCount),
                personaName: stat.personaName
            )
        }
        return peWrSortPrescienceIndices(items: items)
            .map(Int.init)
            .compactMap { stats.indices.contains($0) ? stats[$0] : nil }
    }

    // MARK: - Search & Filtering

    public static func filterSessions(_ sessions: [WarRoomSession], query: String) -> [WarRoomSession] {
        let items = sessions.enumerated().map { idx, s in
            PeWrSessionSearchItem(
                index: UInt32(idx),
                title: s.title,
                prompt: s.prompt,
                status: s.status,
                personaNames: s.personas.map(\.name)
            )
        }
        return peWrFilterSessionIndices(sessions: items, query: query)
            .map(Int.init)
            .compactMap { sessions.indices.contains($0) ? sessions[$0] : nil }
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

    /// Pre-populates the Commit Decision sheet from a completed War Room session.
    public static func defaultCommitDraft(from detail: WarRoomSessionDetail) -> WarRoomCommitDraft {
        let synInput = detail.session.synthesis.map { syn in
            PeWrSynthesisDraftInput(
                recommendedBet: syn.recommendedBet,
                recommendedConfidencePct: Int64(syn.recommendedConfidencePct),
                tradeoffMatrix: syn.tradeoffMatrix.map { PeWrTradeoffInput(option: $0.option, downside: $0.downside) },
                dissentRegister: syn.dissentRegister.map {
                    PeWrDissentInput(personaName: $0.personaName, objection: $0.objection, keyRisk: $0.keyRisk)
                },
                suggestedKillCriteria: syn.suggestedKillCriteria,
                summaryMarkdown: syn.summaryMarkdown
            )
        }
        return peWrDefaultCommitDraft(
            title: detail.session.title,
            prompt: detail.session.prompt,
            synthesis: synInput
        )
    }
}
