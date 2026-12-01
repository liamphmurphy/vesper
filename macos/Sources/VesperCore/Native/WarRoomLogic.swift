import Foundation

/// Interactive deliberation phase shown in the War Room 3-step stepper.
public enum WarRoomPhase: String, CaseIterable, Sendable, Equatable, Hashable {
    case blind
    case redTeam = "red_team"
    case synthesis

    public var stepNumber: Int {
        switch self {
        case .blind: return 1
        case .redTeam: return 2
        case .synthesis: return 3
        }
    }

    public var shortLabel: String {
        switch self {
        case .blind: return "Blind Position Papers"
        case .redTeam: return "Red-Team Cross-Exam"
        case .synthesis: return "Synthesis & Commit"
        }
    }

    public var numberedLabel: String {
        "\(stepNumber). \(shortLabel)"
    }

    public var subtitle: String {
        switch self {
        case .blind: return "Isolated papers written with zero sibling context to prevent groupthink."
        case .redTeam: return "Adversarial pre-mortem attacking each sibling's weakest assumptions."
        case .synthesis: return "Recommended bet, trade-off matrix, dissent register, and kill criteria."
        }
    }
}

/// Filter modes for the Calibrated Decision Ledger.
public enum WarRoomDecisionFilter: String, CaseIterable, Sendable, Equatable, Hashable {
    case all
    case due
    case open
    case reviewed

    public var label: String {
        switch self {
        case .all: return "All"
        case .due: return "Due for Review"
        case .open: return "Open"
        case .reviewed: return "Reviewed"
        }
    }

    public var shortLabel: String {
        switch self {
        case .all: return "All"
        case .due: return "Due"
        case .open: return "Open"
        case .reviewed: return "Reviewed"
        }
    }

    public var icon: String {
        switch self {
        case .all: return "checklist"
        case .due: return "clock"
        case .open: return "target"
        case .reviewed: return "check"
        }
    }
}

/// Graded outcome options for a committed decision.
public enum WarRoomOutcome: String, CaseIterable, Sendable, Equatable, Hashable {
    case succeeded
    case mixed
    case failed

    public var label: String {
        switch self {
        case .succeeded: return "Succeeded"
        case .mixed: return "Mixed"
        case .failed: return "Failed"
        }
    }

    public var score: Double {
        switch self {
        case .succeeded: return 1.0
        case .mixed: return 0.5
        case .failed: return 0.0
        }
    }

    public var tone: Tone {
        switch self {
        case .succeeded: return .done
        case .mixed: return .human
        case .failed: return .danger
        }
    }

    public var pillTone: String {
        switch self {
        case .succeeded: return "done"
        case .mixed: return "human"
        case .failed: return "blocked"
        }
    }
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

    // MARK: - Session Status

    public static func isRunningStatus(_ status: String) -> Bool {
        switch status {
        case "queued", "blind_running", "red_team_running", "synthesizing":
            return true
        default:
            return false
        }
    }

    public static func statusLabel(for status: String) -> String {
        switch status {
        case "draft": return "Draft"
        case "queued": return "Queued"
        case "blind_running": return "Running Blind"
        case "red_team_running": return "Red-Teaming"
        case "synthesizing": return "Synthesizing"
        case "ready": return "Ready"
        case "decided": return "Decided"
        case "failed": return "Failed"
        default: return status.isEmpty ? "Draft" : status.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    /// Sidebar status dot tone matching WarRoomNav spec:
    /// `.done` for decided, `.accent` for ready, `.blocked` for running, `.danger` for failed.
    public static func statusTone(for status: String) -> Tone {
        switch status {
        case "decided": return .done
        case "ready": return .accent
        case "queued", "blind_running", "red_team_running", "synthesizing": return .blocked
        case "failed": return .danger
        default: return .neutral
        }
    }

    /// `TonePill` key ("done", "review", "human", "blocked", "neutral").
    public static func statusPillTone(for status: String) -> String {
        switch status {
        case "decided": return "done"
        case "ready": return "review"
        case "queued", "blind_running", "red_team_running", "synthesizing": return "human"
        case "failed": return "blocked"
        default: return "neutral"
        }
    }

    // MARK: - Model Selection Specs

    /// Formats a `(harness, model)` pair as `"harness:model"`.
    public static func formatModelSpec(harness: String, model: String) -> String {
        let h = harness.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let m = model.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !h.isEmpty, !m.isEmpty else { return "" }
        if m.lowercased().hasPrefix("\(h):") { return m }
        return "\(h):\(m)"
    }

    /// Splits a `"harness:model"` spec into its harness and model IDs.
    public static func parseModelSpec(_ spec: String) -> (harness: String, model: String)? {
        let trimmed = spec.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let idx = trimmed.firstIndex(of: ":") else { return nil }
        let harness = String(trimmed[..<idx]).lowercased()
        let model = String(trimmed[trimmed.index(after: idx)...]).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !harness.isEmpty, !model.isEmpty else { return nil }
        return (harness, model)
    }

    /// Picks the default available `"harness:model"` from `GET /chat-models`.
    public static func defaultModelSpec(from groups: [API.ChatHarnessModels]) -> String? {
        for group in groups where group.available && !group.models.isEmpty {
            if let def = group.models.first(where: { $0.default }) {
                return formatModelSpec(harness: group.harness.rawValue, model: def.id)
            }
            if let first = group.models.first {
                return formatModelSpec(harness: group.harness.rawValue, model: first.id)
            }
        }
        return nil
    }

    /// Human-readable label for a `"harness:model"` spec (or `defaultLabel` when empty).
    public static func modelDisplayLabel(
        spec: String,
        groups: [API.ChatHarnessModels],
        defaultLabel: String = "Default"
    ) -> String {
        let trimmed = spec.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return defaultLabel }
        guard let parsed = parseModelSpec(trimmed) else { return trimmed }
        if let group = groups.first(where: { $0.harness.rawValue == parsed.harness }) {
            let modelName = group.models.first(where: { $0.id == parsed.model })?.label ?? parsed.model
            return "\(group.label) \u{00B7} \(modelName)"
        }
        return "\(parsed.harness) \u{00B7} \(parsed.model)"
    }

    /// Default phase to display when opening a session detail.
    public static func defaultPhase(for detail: WarRoomSessionDetail) -> WarRoomPhase {
        if detail.session.synthesis != nil {
            return .synthesis
        }
        if !detail.redTeamEntries.isEmpty {
            return .redTeam
        }
        return .blind
    }

    // MARK: - Decision Status & Review Countdown

    public static func isDecisionDue(_ decision: WarRoomDecisionEntry, now: Date = Date()) -> Bool {
        if decision.status == "due" { return true }
        if decision.status == "reviewed" || decision.status == "superseded" { return false }
        guard let dueDate = APIDate.parse(decision.reviewDueAt) else { return false }
        return dueDate <= now
    }

    public static func decisionStatusLabel(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        if decision.status == "reviewed" {
            if let outcome = WarRoomOutcome(rawValue: decision.outcome) {
                return outcome.label
            }
            return "Reviewed"
        }
        if decision.status == "superseded" { return "Superseded" }
        if isDecisionDue(decision, now: now) { return "Due" }
        return "Open"
    }

    public static func decisionStatusTone(for decision: WarRoomDecisionEntry, now: Date = Date()) -> Tone {
        if decision.status == "reviewed" {
            return WarRoomOutcome(rawValue: decision.outcome)?.tone ?? .done
        }
        if decision.status == "superseded" { return .neutral }
        if isDecisionDue(decision, now: now) { return .blocked }
        return .accent
    }

    public static func decisionPillTone(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        if decision.status == "reviewed" {
            return WarRoomOutcome(rawValue: decision.outcome)?.pillTone ?? "done"
        }
        if decision.status == "superseded" { return "neutral" }
        if isDecisionDue(decision, now: now) { return "blocked" }
        return "review"
    }

    public static func reviewCountdownText(for decision: WarRoomDecisionEntry, now: Date = Date()) -> String {
        if decision.status == "reviewed" {
            if let reviewedAt = decision.reviewedAt, !reviewedAt.isEmpty {
                let formatted = APIDate.timeline(reviewedAt, now: now)
                return formatted.isEmpty ? "Reviewed" : "Reviewed \(formatted)"
            }
            return "Reviewed"
        }
        if decision.status == "superseded" { return "Superseded" }
        guard let due = APIDate.parse(decision.reviewDueAt) else {
            return decision.status == "due" ? "Review due" : "Review scheduled"
        }
        let deltaSeconds = due.timeIntervalSince(now)
        let days = Int(round(deltaSeconds / 86_400))
        if deltaSeconds < 0 {
            let overdueDays = max(1, Int(ceil(-deltaSeconds / 86_400)))
            return "Overdue by \(overdueDays)d"
        }
        if days == 0 {
            return "Due today"
        }
        return "Due in \(days)d"
    }

    // MARK: - Calibration & Brier Formatting

    public static func brierScoreText(_ score: Double?) -> String {
        guard let score else { return "\u{2014}" }
        return String(format: "%.2f", score)
    }

    public static func percentText(_ value: Double) -> String {
        "\(Int(round(value)))%"
    }

    /// Computes a human-readable calibration grade if the server did not return one.
    public static func calibrationGrade(for stats: WarRoomCalibrationStats) -> String {
        let trimmed = stats.calibrationGrade.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { return trimmed }
        return brierGrade(for: stats.brierScore, reviewedCount: stats.reviewedCount)
    }

    public static func brierGrade(for score: Double?, reviewedCount: Int) -> String {
        guard reviewedCount > 0, let score else { return "Uncalibrated" }
        if score <= 0.10 { return "Superforecaster" }
        if score <= 0.18 { return "Well-Calibrated" }
        if score <= 0.25 { return "Fair" }
        return "Overconfident"
    }

    public static func calibrationGradeTone(for score: Double?, reviewedCount: Int) -> Tone {
        guard reviewedCount > 0, let score else { return .neutral }
        if score <= 0.10 { return .done }
        if score <= 0.18 { return .accent }
        if score <= 0.25 { return .human }
        return .blocked
    }

    public static func calibrationGradePillTone(for score: Double?, reviewedCount: Int) -> String {
        guard reviewedCount > 0, let score else { return "neutral" }
        if score <= 0.10 { return "done" }
        if score <= 0.18 { return "review" }
        if score <= 0.25 { return "human" }
        return "blocked"
    }

    /// Concise badge text for the sidebar calibration item (prefers Brier score like "0.08", else grade).
    public static func calibrationSidebarTrailing(for stats: WarRoomCalibrationStats?) -> String? {
        guard let stats else { return nil }
        if let score = stats.brierScore {
            return brierScoreText(score)
        }
        let grade = stats.calibrationGrade.trimmingCharacters(in: .whitespacesAndNewlines)
        return grade.isEmpty ? nil : grade
    }

    public static func calibrationHeadline(for stats: WarRoomCalibrationStats) -> String {
        guard stats.reviewedCount > 0, let score = stats.brierScore else {
            return "Record outcomes on due decisions to plot your empirical calibration curve."
        }
        let gap = stats.avgConfidencePct - stats.avgOutcomeRate
        let direction: String
        if abs(gap) < 5 {
            direction = "closely tracks actual outcomes"
        } else if gap > 0 {
            direction = "runs \(Int(round(gap))) pts higher than actual outcomes (slight overconfidence)"
        } else {
            direction = "runs \(Int(round(-gap))) pts lower than actual outcomes (underconfidence)"
        }
        return "Across \(stats.reviewedCount) reviewed decision\(stats.reviewedCount == 1 ? "" : "s") (Brier \(brierScoreText(score))), stated confidence \(direction)."
    }

    /// Delta between a persona's red-team confidence and their blind confidence, e.g. `"-12%"` or `"+5%"`.
    public static func confidenceAdjustmentText(blindConfidence: Int?, redTeamConfidence: Int) -> String? {
        guard let blindConfidence else { return nil }
        let delta = redTeamConfidence - blindConfidence
        if delta == 0 { return "0% shift" }
        return delta > 0 ? "+\(delta)% shift" : "\(delta)% shift"
    }

    public static func personaPrescienceSorted(_ stats: [WarRoomPersonaPrescienceStat]) -> [WarRoomPersonaPrescienceStat] {
        stats.sorted { lhs, rhs in
            if lhs.prescienceRate != rhs.prescienceRate {
                return lhs.prescienceRate > rhs.prescienceRate
            }
            if lhs.prescientCount != rhs.prescientCount {
                return lhs.prescientCount > rhs.prescientCount
            }
            return lhs.personaName.localizedCaseInsensitiveCompare(rhs.personaName) == .orderedAscending
        }
    }

    // MARK: - Search & Filtering

    public static func filterSessions(_ sessions: [WarRoomSession], query: String) -> [WarRoomSession] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !needle.isEmpty else { return sessions }
        return sessions.filter { s in
            s.title.lowercased().contains(needle)
                || s.prompt.lowercased().contains(needle)
                || s.status.lowercased().contains(needle)
                || s.personas.contains { $0.name.lowercased().contains(needle) }
        }
    }

    public static func filterDecisions(
        _ decisions: [WarRoomDecisionEntry],
        filter: WarRoomDecisionFilter,
        query: String,
        now: Date = Date()
    ) -> [WarRoomDecisionEntry] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return decisions.filter { d in
            let matchesFilter: Bool = switch filter {
            case .all: true
            case .due: isDecisionDue(d, now: now)
            case .open: d.status == "open" && !isDecisionDue(d, now: now)
            case .reviewed: d.status == "reviewed"
            }
            guard matchesFilter else { return false }
            guard !needle.isEmpty else { return true }
            return d.title.lowercased().contains(needle)
                || d.chosenOption.lowercased().contains(needle)
                || d.decisionSummary.lowercased().contains(needle)
                || d.killCriteria.lowercased().contains(needle)
                || d.dissentSummary.lowercased().contains(needle)
        }
    }

    // MARK: - Navigation & Draft Helpers

    /// Converts a decision's `knowledgePath` into an in-app `/knowledge/...` route.
    public static func knowledgeRoute(for knowledgePath: String) -> String? {
        let trimmed = knowledgePath.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if trimmed.hasPrefix("/knowledge/") { return trimmed }
        let stripped = trimmed.hasPrefix("/") ? String(trimmed.dropFirst()) : trimmed
        return "/knowledge/\(stripped)"
    }

    /// Resolves the best native Knowledge route for a decision entry, preferring its
    /// artifact UUID (`/knowledge/:id`) so Vesper opens the exact page directly.
    public static func knowledgeRoute(for decision: WarRoomDecisionEntry) -> String? {
        if let artifactId = decision.knowledgeArtifactId?.trimmingCharacters(in: .whitespacesAndNewlines),
           !artifactId.isEmpty {
            return "/knowledge/\(APIPath.escape(artifactId))"
        }
        return knowledgeRoute(for: decision.knowledgePath)
    }

    /// Pre-populates the Commit Decision sheet from a completed War Room session.
    public static func defaultCommitDraft(from detail: WarRoomSessionDetail) -> WarRoomCommitDraft {
        let syn = detail.session.synthesis
        let chosen = syn?.recommendedBet ?? ""
        let confidence = syn?.recommendedConfidencePct ?? 70
        let killCriteria = (syn?.suggestedKillCriteria ?? []).joined(separator: "\n")
        let dissentSummary = (syn?.dissentRegister ?? [])
            .map { item in
                let detail = item.keyRisk.isEmpty ? item.objection : "\(item.objection) (Risk: \(item.keyRisk))"
                return "\(item.personaName): \(detail)"
            }
            .joined(separator: "\n")
        let summary: String = {
            if let md = syn?.summaryMarkdown, !md.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return md
            }
            if !chosen.isEmpty {
                return "Committed from War Room \"\(detail.session.title)\": \(chosen)"
            }
            return detail.session.prompt
        }()
        let alternatives: [WarRoomDecisionAlternative] = (syn?.tradeoffMatrix ?? [])
            .filter { !$0.option.isEmpty && $0.option.caseInsensitiveCompare(chosen) != .orderedSame }
            .map { WarRoomDecisionAlternative(option: $0.option, reason: $0.downside) }

        return WarRoomCommitDraft(
            title: detail.session.title,
            decisionSummary: summary,
            chosenOption: chosen,
            confidencePct: max(1, min(99, confidence)),
            killCriteria: killCriteria,
            dissentSummary: dissentSummary,
            reviewIntervalDays: defaultReviewIntervalDays,
            alternatives: alternatives
        )
    }
}
