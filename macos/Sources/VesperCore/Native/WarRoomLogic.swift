import Foundation
import VesperClient

private struct WRValueReq: Encodable { let value: String }
private struct WRPhaseMetaResp: Decodable {
    let stepNumber: Int
    let shortLabel: String
    let numberedLabel: String
    let subtitle: String
}
private struct WRFilterMetaResp: Decodable {
    let label: String
    let shortLabel: String
    let icon: String
}
private struct WROutcomeMetaItem: Decodable {
    let label: String
    let score: Double
    let tone: String
    let pillTone: String
}
private struct WROutcomeMetaResp: Decodable { let meta: WROutcomeMetaItem? }
private struct WRStatusInfoResp: Decodable {
    let isRunning: Bool
    let label: String
    let tone: String
    let pillTone: String
}
private struct WRFormatModelSpecReq: Encodable { let harness: String; let model: String }
private struct WRSpecResp: Decodable { let spec: String? }
private struct WRParsedSpecItem: Decodable { let harness: String; let model: String }
private struct WRParsedSpecResp: Decodable { let parsed: WRParsedSpecItem? }
private struct WRChatModelItem: Encodable { let id: String; let label: String; let isDefault: Bool }
private struct WRChatHarnessGroup: Encodable {
    let harness: String
    let label: String
    let available: Bool
    let models: [WRChatModelItem]
}
private struct WRDefaultModelSpecReq: Encodable { let groups: [WRChatHarnessGroup] }
private struct WRModelDisplayLabelReq: Encodable {
    let spec: String
    let groups: [WRChatHarnessGroup]
    let defaultLabel: String
}
private struct WRLabelResp: Decodable { let label: String }
private struct WRDefaultPhaseReq: Encodable { let hasSynthesis: Bool; let hasRedTeam: Bool }
private struct WRDefaultPhaseResp: Decodable { let phase: String }
private struct WRDecisionInput: Encodable {
    let status: String
    let outcome: String
    let reviewDueAt: String
    let dueEpochSecs: Double?
    let reviewedAt: String?
    let reviewedTimeline: String?
    let title: String
    let chosenOption: String
    let decisionSummary: String
    let killCriteria: String
    let dissentSummary: String
    let knowledgeArtifactId: String?
    let knowledgePath: String
}
private struct WRDecisionStatusReq: Encodable {
    let decision: WRDecisionInput
    let nowEpochSecs: Double
}
private struct WRDecisionStatusResp: Decodable {
    let isDue: Bool
    let label: String
    let tone: String
    let pillTone: String
    let countdownText: String
}
private struct WRBrierReq: Encodable { let score: Double?; let reviewedCount: Int }
private struct WRTextResp: Decodable { let text: String }
private struct WRNumberReq: Encodable { let value: Double }
private struct WRBrierGradeResp: Decodable {
    let grade: String
    let tone: String
    let pillTone: String
}
private struct WRCalibrationStatsReq: Encodable {
    let reviewedCount: Int
    let avgConfidencePct: Double
    let avgOutcomeRate: Double
    let brierScore: Double?
    let calibrationGrade: String
}
private struct WRCalibrationDisplayResp: Decodable {
    let brierText: String
    let grade: String
    let tone: String
    let pillTone: String
    let sidebarTrailing: String?
    let headline: String
}
private struct WRConfidenceAdjustReq: Encodable {
    let blindConfidence: Int?
    let redTeamConfidence: Int
}
private struct WROptTextResp: Decodable { let text: String? }
private struct WRPrescienceItem: Encodable {
    let index: Int
    let prescienceRate: Double
    let prescientCount: Int
    let personaName: String
}
private struct WRSortPrescienceReq: Encodable { let items: [WRPrescienceItem] }
private struct WRIndicesResp: Decodable { let indices: [Int] }
private struct WRSessionSearchItem: Encodable {
    let index: Int
    let title: String
    let prompt: String
    let status: String
    let personaNames: [String]
}
private struct WRFilterSessionsReq: Encodable {
    let sessions: [WRSessionSearchItem]
    let query: String
}
private struct WRFilterDecisionsReq: Encodable {
    let decisions: [WRDecisionInput]
    let filter: String
    let query: String
    let nowEpochSecs: Double
}
private struct WRKnowledgeRouteReq: Encodable {
    let artifactId: String?
    let knowledgePath: String
}
private struct WRRouteOptResp: Decodable { let route: String? }
private struct WRTradeoffInput: Encodable { let option: String; let downside: String }
private struct WRDissentInput: Encodable { let personaName: String; let objection: String; let keyRisk: String }
private struct WRSynthesisDraftInput: Encodable {
    let recommendedBet: String
    let recommendedConfidencePct: Int
    let tradeoffMatrix: [WRTradeoffInput]
    let dissentRegister: [WRDissentInput]
    let suggestedKillCriteria: [String]
    let summaryMarkdown: String
}
private struct WRCommitDraftReq: Encodable {
    let title: String
    let prompt: String
    let synthesis: WRSynthesisDraftInput?
}
private struct WRAlternativeOut: Decodable { let option: String; let reason: String }
private struct WRCommitDraftResp: Decodable {
    let title: String
    let decisionSummary: String
    let chosenOption: String
    let confidencePct: Int
    let killCriteria: String
    let dissentSummary: String
    let reviewIntervalDays: Int
    let alternatives: [WRAlternativeOut]
}

/// Interactive deliberation phase shown in the War Room 3-step stepper.
public enum WarRoomPhase: String, CaseIterable, Sendable, Equatable, Hashable {
    case blind
    case redTeam = "red_team"
    case synthesis

    private var meta: WRPhaseMetaResp {
        let json = peAgentsCall(op: "war_room.phase_meta", inputJson: RustBridge.encode(WRValueReq(value: rawValue)))
        return RustBridge.decode(
            WRPhaseMetaResp.self,
            from: json,
            fallback: WRPhaseMetaResp(stepNumber: 1, shortLabel: "Blind Position Papers", numberedLabel: "1. Blind Position Papers", subtitle: "")
        )
    }

    public var stepNumber: Int { meta.stepNumber }
    public var shortLabel: String { meta.shortLabel }
    public var numberedLabel: String { meta.numberedLabel }
    public var subtitle: String { meta.subtitle }
}

/// Filter modes for the Calibrated Decision Ledger.
public enum WarRoomDecisionFilter: String, CaseIterable, Sendable, Equatable, Hashable {
    case all
    case due
    case open
    case reviewed

    private var meta: WRFilterMetaResp {
        let json = peAgentsCall(op: "war_room.decision_filter_meta", inputJson: RustBridge.encode(WRValueReq(value: rawValue)))
        return RustBridge.decode(
            WRFilterMetaResp.self,
            from: json,
            fallback: WRFilterMetaResp(label: "All", shortLabel: "All", icon: "checklist")
        )
    }

    public var label: String { meta.label }
    public var shortLabel: String { meta.shortLabel }
    public var icon: String { meta.icon }
}

/// Graded outcome options for a committed decision.
public enum WarRoomOutcome: String, CaseIterable, Sendable, Equatable, Hashable {
    case succeeded
    case mixed
    case failed

    private var meta: WROutcomeMetaItem {
        let json = peAgentsCall(op: "war_room.outcome_meta", inputJson: RustBridge.encode(WRValueReq(value: rawValue)))
        return RustBridge.decode(WROutcomeMetaResp.self, from: json)?.meta
            ?? WROutcomeMetaItem(label: "Mixed", score: 0.5, tone: "human", pillTone: "human")
    }

    public var label: String { meta.label }
    public var score: Double { meta.score }
    public var tone: Tone { Tone(rawValue: meta.tone) ?? .neutral }
    public var pillTone: String { meta.pillTone }
}

/// Pre-filled draft values when committing a War Room synthesis into the Decision Ledger.
public struct WarRoomCommitDraft: Sendable, Equatable {
    public var title: String
    public var decisionSummary: String
    public var chosenOption: String
    public var confidencePct: Int
    public var killCriteria: String
    public var dissentSummary: String
    public var reviewIntervalDays: Int
    public var alternatives: [WarRoomDecisionAlternative]

    public init(
        title: String,
        decisionSummary: String,
        chosenOption: String,
        confidencePct: Int,
        killCriteria: String,
        dissentSummary: String,
        reviewIntervalDays: Int = 90,
        alternatives: [WarRoomDecisionAlternative] = []
    ) {
        self.title = title
        self.decisionSummary = decisionSummary
        self.chosenOption = chosenOption
        self.confidencePct = confidencePct
        self.killCriteria = killCriteria
        self.dissentSummary = dissentSummary
        self.reviewIntervalDays = reviewIntervalDays
        self.alternatives = alternatives
    }
}

/// Pure formatting, filtering, and calibration helpers for Blind War Room & Decision Ledger.
public enum WarRoomLogic: Sendable {
    public static let minPersonas = 2
    public static let maxPersonas = 6
    public static let defaultReviewIntervalDays = 90

    private static func statusInfo(for status: String) -> WRStatusInfoResp {
        let json = peAgentsCall(op: "war_room.status_info", inputJson: RustBridge.encode(WRValueReq(value: status)))
        return RustBridge.decode(
            WRStatusInfoResp.self,
            from: json,
            fallback: WRStatusInfoResp(isRunning: false, label: "Draft", tone: "neutral", pillTone: "neutral")
        )
    }

    private static func encodeGroups(_ groups: [API.ChatHarnessModels]) -> [WRChatHarnessGroup] {
        groups.map { group in
            WRChatHarnessGroup(
                harness: group.harness.rawValue,
                label: group.label,
                available: group.available,
                models: group.models.map { WRChatModelItem(id: $0.id, label: $0.label, isDefault: $0.default) }
            )
        }
    }

    private static func encodeDecision(_ decision: WarRoomDecisionEntry, now: Date) -> WRDecisionInput {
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
        return WRDecisionInput(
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

    private static func decisionStatus(for decision: WarRoomDecisionEntry, now: Date) -> WRDecisionStatusResp {
        let nowSecs = now.timeIntervalSince1970
        let json = peAgentsCall(
            op: "war_room.decision_status",
            inputJson: RustBridge.encode(WRDecisionStatusReq(
                decision: encodeDecision(decision, now: now),
                nowEpochSecs: nowSecs.isFinite ? nowSecs : 0
            ))
        )
        return RustBridge.decode(
            WRDecisionStatusResp.self,
            from: json,
            fallback: WRDecisionStatusResp(isDue: false, label: "Open", tone: "accent", pillTone: "review", countdownText: "Review scheduled")
        )
    }

    private static func calibrationDisplay(for stats: WarRoomCalibrationStats) -> WRCalibrationDisplayResp {
        let req = WRCalibrationStatsReq(
            reviewedCount: stats.reviewedCount,
            avgConfidencePct: stats.avgConfidencePct.isFinite ? stats.avgConfidencePct : 0,
            avgOutcomeRate: stats.avgOutcomeRate.isFinite ? stats.avgOutcomeRate : 0,
            brierScore: stats.brierScore.flatMap { $0.isFinite ? $0 : nil },
            calibrationGrade: stats.calibrationGrade
        )
        let json = peAgentsCall(op: "war_room.calibration_display", inputJson: RustBridge.encode(req))
        return RustBridge.decode(
            WRCalibrationDisplayResp.self,
            from: json,
            fallback: WRCalibrationDisplayResp(
                brierText: "\u{2014}",
                grade: "Uncalibrated",
                tone: "neutral",
                pillTone: "neutral",
                sidebarTrailing: nil,
                headline: "Record outcomes on due decisions to plot your empirical calibration curve."
            )
        )
    }

    private static func brierGradeInfo(score: Double?, reviewedCount: Int) -> WRBrierGradeResp {
        let safe = score.flatMap { $0.isFinite ? $0 : nil }
        let json = peAgentsCall(
            op: "war_room.brier_grade_info",
            inputJson: RustBridge.encode(WRBrierReq(score: safe, reviewedCount: reviewedCount))
        )
        return RustBridge.decode(
            WRBrierGradeResp.self,
            from: json,
            fallback: WRBrierGradeResp(grade: "Uncalibrated", tone: "neutral", pillTone: "neutral")
        )
    }

    // MARK: - Session Status

    public static func isRunningStatus(_ status: String) -> Bool {
        statusInfo(for: status).isRunning
    }

    public static func statusLabel(for status: String) -> String {
        statusInfo(for: status).label
    }

    /// Sidebar status dot tone matching WarRoomNav spec:
    /// `.done` for decided, `.accent` for ready, `.blocked` for running, `.danger` for failed.
    public static func statusTone(for status: String) -> Tone {
        Tone(rawValue: statusInfo(for: status).tone) ?? .neutral
    }

    /// `TonePill` key ("done", "review", "human", "blocked", "neutral").
    public static func statusPillTone(for status: String) -> String {
        statusInfo(for: status).pillTone
    }

    // MARK: - Model Selection Specs

    /// Formats a `(harness, model)` pair as `"harness:model"`.
    public static func formatModelSpec(harness: String, model: String) -> String {
        let json = peAgentsCall(
            op: "war_room.format_model_spec",
            inputJson: RustBridge.encode(WRFormatModelSpecReq(harness: harness, model: model))
        )
        return RustBridge.decode(WRSpecResp.self, from: json)?.spec ?? ""
    }

    /// Splits a `"harness:model"` spec into its harness and model IDs.
    public static func parseModelSpec(_ spec: String) -> (harness: String, model: String)? {
        let json = peAgentsCall(
            op: "war_room.parse_model_spec",
            inputJson: RustBridge.encode(WRValueReq(value: spec))
        )
        guard let parsed = RustBridge.decode(WRParsedSpecResp.self, from: json)?.parsed else {
            return nil
        }
        return (parsed.harness, parsed.model)
    }

    /// Picks the default available `"harness:model"` from `GET /chat-models`.
    public static func defaultModelSpec(from groups: [API.ChatHarnessModels]) -> String? {
        let json = peAgentsCall(
            op: "war_room.default_model_spec",
            inputJson: RustBridge.encode(WRDefaultModelSpecReq(groups: encodeGroups(groups)))
        )
        return RustBridge.decode(WRSpecResp.self, from: json)?.spec
    }

    /// Human-readable label for a `"harness:model"` spec (or `defaultLabel` when empty).
    public static func modelDisplayLabel(
        spec: String,
        groups: [API.ChatHarnessModels],
        defaultLabel: String = "Default"
    ) -> String {
        let json = peAgentsCall(
            op: "war_room.model_display_label",
            inputJson: RustBridge.encode(WRModelDisplayLabelReq(
                spec: spec,
                groups: encodeGroups(groups),
                defaultLabel: defaultLabel
            ))
        )
        return RustBridge.decode(WRLabelResp.self, from: json)?.label ?? defaultLabel
    }

    /// Default phase to display when opening a session detail.
    public static func defaultPhase(for detail: WarRoomSessionDetail) -> WarRoomPhase {
        let json = peAgentsCall(
            op: "war_room.default_phase",
            inputJson: RustBridge.encode(WRDefaultPhaseReq(
                hasSynthesis: detail.session.synthesis != nil,
                hasRedTeam: !detail.redTeamEntries.isEmpty
            ))
        )
        let raw = RustBridge.decode(WRDefaultPhaseResp.self, from: json)?.phase ?? "blind"
        return WarRoomPhase(rawValue: raw) ?? .blind
    }

    // MARK: - Decision Status & Review Countdown

    public static func isDecisionDue(_ decision: WarRoomDecisionEntry, now: Date = Date()) -> Bool {
        decisionStatus(for: decision, now: now).isDue
    }

    public static func decisionStatusLabel(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        decisionStatus(for: decision, now: now).label
    }

    public static func decisionStatusTone(for decision: WarRoomDecisionEntry, now: Date = Date()) -> Tone {
        Tone(rawValue: decisionStatus(for: decision, now: now).tone) ?? .accent
    }

    public static func decisionPillTone(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        decisionStatus(for: decision, now: now).pillTone
    }

    public static func reviewCountdownText(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        decisionStatus(for: decision, now: now).countdownText
    }

    // MARK: - Calibration & Brier Formatting

    public static func brierScoreText(_ score: Double?) -> String {
        let safe = score.flatMap { $0.isFinite ? $0 : nil }
        let json = peAgentsCall(
            op: "war_room.brier_score_text",
            inputJson: RustBridge.encode(WRBrierReq(score: safe, reviewedCount: 0))
        )
        return RustBridge.decode(WRTextResp.self, from: json)?.text ?? "\u{2014}"
    }

    public static func percentText(_ value: Double) -> String {
        let safe = value.isFinite ? value : 0
        let json = peAgentsCall(
            op: "war_room.percent_text",
            inputJson: RustBridge.encode(WRNumberReq(value: safe))
        )
        return RustBridge.decode(WRTextResp.self, from: json)?.text ?? "0%"
    }

    /// Computes a human-readable calibration grade if the server did not return one.
    public static func calibrationGrade(for stats: WarRoomCalibrationStats) -> String {
        calibrationDisplay(for: stats).grade
    }

    public static func brierGrade(for score: Double?, reviewedCount: Int) -> String {
        brierGradeInfo(score: score, reviewedCount: reviewedCount).grade
    }

    public static func calibrationGradeTone(for score: Double?, reviewedCount: Int) -> Tone {
        Tone(rawValue: brierGradeInfo(score: score, reviewedCount: reviewedCount).tone) ?? .neutral
    }

    public static func calibrationGradePillTone(for score: Double?, reviewedCount: Int) -> String {
        brierGradeInfo(score: score, reviewedCount: reviewedCount).pillTone
    }

    /// Concise badge text for the sidebar calibration item (prefers Brier score like "0.08", else grade).
    public static func calibrationSidebarTrailing(for stats: WarRoomCalibrationStats?) -> String? {
        guard let stats else { return nil }
        return calibrationDisplay(for: stats).sidebarTrailing
    }

    public static func calibrationHeadline(for stats: WarRoomCalibrationStats) -> String {
        calibrationDisplay(for: stats).headline
    }

    /// Delta between a persona's red-team confidence and their blind confidence, e.g. `"-12%"` or `"+5%"`.
    public static func confidenceAdjustmentText(blindConfidence: Int?, redTeamConfidence: Int) -> String? {
        let json = peAgentsCall(
            op: "war_room.confidence_adjustment",
            inputJson: RustBridge.encode(WRConfidenceAdjustReq(
                blindConfidence: blindConfidence,
                redTeamConfidence: redTeamConfidence
            ))
        )
        return RustBridge.decode(WROptTextResp.self, from: json)?.text
    }

    public static func personaPrescienceSorted(_ stats: [WarRoomPersonaPrescienceStat]) -> [WarRoomPersonaPrescienceStat] {
        let items = stats.enumerated().map { idx, stat in
            WRPrescienceItem(
                index: idx,
                prescienceRate: stat.prescienceRate.isFinite ? stat.prescienceRate : 0,
                prescientCount: stat.prescientCount,
                personaName: stat.personaName
            )
        }
        let json = peAgentsCall(
            op: "war_room.sort_prescience",
            inputJson: RustBridge.encode(WRSortPrescienceReq(items: items))
        )
        let indices = RustBridge.decode(WRIndicesResp.self, from: json)?.indices ?? Array(stats.indices)
        return indices.compactMap { $0 >= 0 && $0 < stats.count ? stats[$0] : nil }
    }

    // MARK: - Search & Filtering

    public static func filterSessions(_ sessions: [WarRoomSession], query: String) -> [WarRoomSession] {
        let items = sessions.enumerated().map { idx, s in
            WRSessionSearchItem(
                index: idx,
                title: s.title,
                prompt: s.prompt,
                status: s.status,
                personaNames: s.personas.map(\.name)
            )
        }
        let json = peAgentsCall(
            op: "war_room.filter_sessions",
            inputJson: RustBridge.encode(WRFilterSessionsReq(sessions: items, query: query))
        )
        let indices = RustBridge.decode(WRIndicesResp.self, from: json)?.indices ?? Array(sessions.indices)
        return indices.compactMap { $0 >= 0 && $0 < sessions.count ? sessions[$0] : nil }
    }

    public static func filterDecisions(
        _ decisions: [WarRoomDecisionEntry],
        filter: WarRoomDecisionFilter,
        query: String,
        now: Date = Date()
    ) -> [WarRoomDecisionEntry] {
        let nowSecs = now.timeIntervalSince1970
        let req = WRFilterDecisionsReq(
            decisions: decisions.map { encodeDecision($0, now: now) },
            filter: filter.rawValue,
            query: query,
            nowEpochSecs: nowSecs.isFinite ? nowSecs : 0
        )
        let json = peAgentsCall(op: "war_room.filter_decisions", inputJson: RustBridge.encode(req))
        let indices = RustBridge.decode(WRIndicesResp.self, from: json)?.indices ?? Array(decisions.indices)
        return indices.compactMap { $0 >= 0 && $0 < decisions.count ? decisions[$0] : nil }
    }

    // MARK: - Navigation & Draft Helpers

    /// Converts a decision's `knowledgePath` into an in-app `/knowledge/...` route.
    public static func knowledgeRoute(for knowledgePath: String) -> String? {
        let json = peAgentsCall(
            op: "war_room.knowledge_route",
            inputJson: RustBridge.encode(WRKnowledgeRouteReq(artifactId: nil, knowledgePath: knowledgePath))
        )
        return RustBridge.decode(WRRouteOptResp.self, from: json)?.route
    }

    /// Resolves the best native Knowledge route for a decision entry, preferring its
    /// artifact UUID (`/knowledge/:id`) so Vesper opens the exact page directly.
    public static func knowledgeRoute(for decision: WarRoomDecisionEntry) -> String? {
        let json = peAgentsCall(
            op: "war_room.knowledge_route",
            inputJson: RustBridge.encode(WRKnowledgeRouteReq(
                artifactId: decision.knowledgeArtifactId,
                knowledgePath: decision.knowledgePath
            ))
        )
        return RustBridge.decode(WRRouteOptResp.self, from: json)?.route
    }

    /// Pre-populates the Commit Decision sheet from a completed War Room session.
    public static func defaultCommitDraft(from detail: WarRoomSessionDetail) -> WarRoomCommitDraft {
        let synInput: WRSynthesisDraftInput? = detail.session.synthesis.map { syn in
            WRSynthesisDraftInput(
                recommendedBet: syn.recommendedBet,
                recommendedConfidencePct: syn.recommendedConfidencePct,
                tradeoffMatrix: syn.tradeoffMatrix.map { WRTradeoffInput(option: $0.option, downside: $0.downside) },
                dissentRegister: syn.dissentRegister.map { WRDissentInput(personaName: $0.personaName, objection: $0.objection, keyRisk: $0.keyRisk) },
                suggestedKillCriteria: syn.suggestedKillCriteria,
                summaryMarkdown: syn.summaryMarkdown
            )
        }
        let json = peAgentsCall(
            op: "war_room.default_commit_draft",
            inputJson: RustBridge.encode(WRCommitDraftReq(
                title: detail.session.title,
                prompt: detail.session.prompt,
                synthesis: synInput
            ))
        )
        guard let resp = RustBridge.decode(WRCommitDraftResp.self, from: json) else {
            return WarRoomCommitDraft(
                title: detail.session.title,
                decisionSummary: detail.session.prompt,
                chosenOption: "",
                confidencePct: 70,
                killCriteria: "",
                dissentSummary: "",
                reviewIntervalDays: defaultReviewIntervalDays,
                alternatives: []
            )
        }
        return WarRoomCommitDraft(
            title: resp.title,
            decisionSummary: resp.decisionSummary,
            chosenOption: resp.chosenOption,
            confidencePct: resp.confidencePct,
            killCriteria: resp.killCriteria,
            dissentSummary: resp.dissentSummary,
            reviewIntervalDays: resp.reviewIntervalDays,
            alternatives: resp.alternatives.map { WarRoomDecisionAlternative(option: $0.option, reason: $0.reason) }
        )
    }
}
