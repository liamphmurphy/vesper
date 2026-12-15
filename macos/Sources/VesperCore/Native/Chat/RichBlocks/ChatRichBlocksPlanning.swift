import Foundation
import VesperClient

// MARK: - Planning and design rich blocks
//
// estimate, decision and positions here; palette, gauge and annotate in
// ChatRichBlocksPlanning+Design.swift. The Rust core parses the fence bodies and derives what the
// cards show (totals, figure formatting, contrast ratios, progress fractions, the markdown
// fallbacks; `rust/crates/client/vesper-client-rich-blocks/src/planning`). These files only name
// the generated types for the cards and add the pieces that need Foundation or the theme.

// MARK: - estimate

/// A time estimate: one number, or a low–high range.
public typealias ChatEstimateRange = RbEstimateRange

extension RbEstimateRange {
    public init(_ value: Double) {
        self.init(low: value, high: value)
    }
}

/// The risk of extra iterations, lowest to highest.
public typealias ChatEstimateRisk = RbEstimateRisk

extension RbEstimateRisk {
    public var label: String { rbEstimateRiskLabel(risk: self) }

    /// The tone name `ChatVizPalette.toneColor` reads: green, amber, red.
    public var tone: String { rbEstimateRiskTone(risk: self) }
}

public typealias ChatEstimateItem = RbEstimateItem

/// The footer row: each figure summed over the items that give it, nil when none do.
public typealias ChatEstimateTotals = RbEstimateTotals

/// Which optional columns have data in at least one row; the others are hidden.
public typealias ChatEstimateColumns = RbEstimateColumns

extension RbEstimateTotals {
    /// A total as the footer shows it: "≥ $4.50" when some rows gave no figure.
    public static func text(_ figure: String?, partial: Bool) -> String? {
        rbEstimateTotalText(figure: figure, partial: partial)
    }
}

public typealias ChatEstimateSpec = RbEstimate

extension RbEstimate {
    /// "8 min", "8–12 min", "1 h 20 min", "2 h", "1–2 h", "45 min–1 h 30 min".
    public static func formatMinutes(_ range: ChatEstimateRange) -> String {
        rbEstimateFormatMinutesRange(range: range)
    }

    /// "8 min", "1 h 20 min", "2 h"; under half a minute reads "<1 min".
    public static func formatMinutes(_ minutes: Double) -> String {
        rbEstimateFormatMinutes(minutes: minutes)
    }

    /// "850", "1.5k", "150k", "1.2M".
    public static func formatTokens(_ tokens: Double) -> String {
        rbEstimateFormatTokens(tokens: tokens)
    }

    /// "$4.50", "$1,234.00"; a fraction of a cent reads "<$0.01".
    public static func formatCost(_ usd: Double) -> String {
        rbEstimateFormatCost(usd: usd)
    }
}

// MARK: - decision

public typealias ChatDecisionOption = RbDecisionOption
public typealias ChatDecisionSpec = RbDecision

extension RbDecision {
    /// The Knowledge page path: `path` as given (a trailing slash means a folder to put the
    /// title in), else `Decisions/<title>`, made safe for the server.
    public var knowledgePath: String {
        ccChatRichBlockKnowledgePath(explicit: path, defaultFolder: "Decisions", name: recordTitle())
    }

    /// The day the decision should be reviewed, counted from `savedOn`.
    public func reviewDate(savedOn: Date, timeZone: TimeZone = .current) -> Date? {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        return calendar.date(byAdding: .day, value: Int(reviewDays()), to: savedOn)
    }

    static func isoDay(_ date: Date, timeZone: TimeZone) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.timeZone = timeZone
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter.string(from: date)
    }

    /// The decision as an ADR-style note for Knowledge: status and dates up top, followed by the
    /// preserved fenced `decision` block so Knowledge renders the native decision card (falling
    /// back to plain prose sections when no source is available).
    public func knowledgePageMarkdown(savedOn: Date, timeZone: TimeZone = .current, source: String? = nil) -> String {
        var lines: [String] = []
        lines.append("- **Status:** \(chosenOption() == nil ? "Undecided" : "Decided")")
        lines.append("- **Date:** \(Self.isoDay(savedOn, timeZone: timeZone))")
        if let confidence { lines.append("- **Confidence:** \(confidence)%") }
        if let review = reviewDate(savedOn: savedOn, timeZone: timeZone) {
            lines.append("- **Review by:** \(Self.isoDay(review, timeZone: timeZone))")
        }
        let fenceSource = (source ?? rawSource).trimmingCharacters(in: .whitespacesAndNewlines)
        if !fenceSource.isEmpty {
            lines += ["", KnowledgeRichBlockModel.fencedMarkdown(tag: "decision", body: fenceSource)]
            return lines.joined(separator: "\n")
        }
        if let question { lines += ["", "## Question", "", question] }
        lines += ["", "## Options"]
        let chosenIndex = chosenIndex().map(Int.init)
        for (i, option) in options.enumerated() {
            lines += ["", "### \(option.name)\(i == chosenIndex ? " (chosen)" : "")"]
            if !option.pros.isEmpty {
                lines += ["", "**Pros**", ""] + option.pros.map { "- \($0)" }
            }
            if !option.cons.isEmpty {
                lines += ["", "**Cons**", ""] + option.cons.map { "- \($0)" }
            }
        }
        lines += ["", "## Decision", "", chosenOption().map { "We chose **\($0.name)**." } ?? "Not decided yet."]
        if let rationale { lines += ["", "## Rationale", "", rationale] }
        if let killCriteria { lines += ["", "## Kill criteria", "", killCriteria] }
        return lines.joined(separator: "\n")
    }

    /// Page properties so decisions can be found and filtered in Knowledge.
    public func knowledgeProperties(savedOn: Date, timeZone: TimeZone = .current) -> [String: JSONValue] {
        var props: [String: JSONValue] = [
            "type": .string("decision"),
            "status": .string(chosenOption() == nil ? "undecided" : "decided"),
            "tags": .array([.string("decision")]),
        ]
        if let chosen = chosenOption() { props["chosen"] = .string(chosen.name) }
        if let confidence { props["confidence"] = .int(Int(confidence)) }
        if let review = reviewDate(savedOn: savedOn, timeZone: timeZone) {
            props["review_date"] = .string(Self.isoDay(review, timeZone: timeZone))
        }
        return props
    }

    /// The request that creates the Knowledge page at `path` (`knowledgePath` by default; the
    /// card passes "Name 2"… when that's taken).
    public func knowledgePageInput(path: String? = nil, savedOn: Date, timeZone: TimeZone = .current, source: String? = nil) -> KnowledgePageInput {
        KnowledgePageInput(
            title: recordTitle(),
            path: path ?? knowledgePath,
            bodyMd: knowledgePageMarkdown(savedOn: savedOn, timeZone: timeZone, source: source),
            properties: knowledgeProperties(savedOn: savedOn, timeZone: timeZone)
        )
    }

    /// The Decision Ledger entry, nil while nothing is chosen (the ledger records a choice).
    /// Confidence is kept within the ledger's 1–99 calibration range, 50 when the block gives none;
    /// the other options go in as alternatives with their cons as the reason they lost.
    public var ledgerRequest: CommitWarRoomDecisionRequest? {
        guard let chosen = chosenOption(), let chosenIndex = chosenIndex().map(Int.init) else { return nil }
        let alternatives = options.enumerated()
            .filter { $0.offset != chosenIndex }
            .map { WarRoomDecisionAlternative(option: $0.element.name, reason: $0.element.cons.joined(separator: "; ")) }
        let summary = rationale ?? "Chose \(chosen.name)."
        return CommitWarRoomDecisionRequest(
            title: recordTitle(),
            decisionSummary: summary,
            chosenOption: chosen.name,
            alternatives: alternatives.isEmpty ? nil : alternatives,
            confidencePct: min(99, max(1, confidence.map(Int.init) ?? 50)),
            killCriteria: killCriteria,
            reviewIntervalDays: Int(reviewDays())
        )
    }
}

// MARK: - positions

/// The side a stance falls on, for color and the tally; `other` keeps the persona's phrase.
public typealias ChatStanceSide = RbStanceSide

extension RbStanceSide {
    /// The tone name `ChatVizPalette.toneColor` reads.
    public var tone: String {
        switch self {
        case .forSide: "positive"
        case .against: "negative"
        case .mixed: "warning"
        case .neutral: "muted"
        case .other: "accent"
        }
    }
}

public typealias ChatStance = RbStance
public typealias ChatPosition = RbPosition

public typealias ChatPositionsSpec = RbPositions

