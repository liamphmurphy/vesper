import Foundation

// MARK: - Planning and design rich blocks
//
// estimate, decision and positions here; palette, gauge and annotate in
// ChatRichBlocksPlanning+Design.swift. Everything the cards compute (totals, formatting, contrast
// ratios, progress fractions, the decision's Knowledge page) lives in these files so it's
// unit-tested; the cards in the app only draw it.

// MARK: - Shared helpers

/// Parsing and formatting bits the planning kinds share.
enum PlanParse {
    /// A block title, nil when missing or blank so the card falls back to the kind's name.
    static func title(_ obj: [String: JSONValue]) -> String? {
        ChatRichBlockJSON.string(obj, "title")
    }

    /// A 0–100 confidence, clamped; a 0–1 fraction is read as a probability.
    static func confidence(_ obj: [String: JSONValue]) -> Int? {
        guard let raw = ChatRichBlockJSON.number(obj, "confidence"), raw.isFinite else { return nil }
        let pct = raw > 0 && raw < 1 ? raw * 100 : raw
        return whole(min(100, max(0, pct)))
    }

    /// Below this a figure still fits an `Int` once scaled and summed; anything larger is a typo
    /// or an attack, not an estimate.
    static let saneLimit = 1e12

    /// A figure the cards can format: finite, not negative and below `saneLimit`, else nil.
    /// `Double("inf")` and `1e30` both parse, and `Int(_:)` traps on them.
    static func sane(_ value: Double?) -> Double? {
        guard let value, value.isFinite, value >= 0, value < saneLimit else { return nil }
        return value
    }

    /// `value` rounded to an `Int`, clamped so the conversion can never trap; NaN reads 0.
    static func whole(_ value: Double) -> Int {
        value.isNaN ? 0 : Int(min(9e18, max(-9e18, value.rounded())))
    }

    /// A raw JSON array, for lists whose entries may be objects or plain values.
    static func array(_ obj: [String: JSONValue], _ key: String) -> [JSONValue]? {
        obj[key]?.arrayVal
    }

    /// A number from a loose JSON value (int, double or numeric string).
    static func number(_ value: JSONValue?) -> Double? {
        guard let value else { return nil }
        switch value {
        case .int(let n): return Double(n)
        case .double(let d): return d
        case .string(let s): return Double(s.trimmingCharacters(in: .whitespaces))
        default: return nil
        }
    }

    /// A markdown table cell: pipes escaped and line breaks flattened so the row stays one line.
    static func cell(_ text: String) -> String {
        text.replacingOccurrences(of: "|", with: "\\|").replacingOccurrences(of: "\n", with: " ")
    }

    /// A number with grouping and at most `maxFraction` decimals, in a fixed locale so the cards
    /// and the tests agree.
    static func grouped(_ value: Double, maxFraction: Int = 2) -> String {
        let formatter = NumberFormatter()
        formatter.locale = Locale(identifier: "en_US")
        formatter.numberStyle = .decimal
        formatter.usesGroupingSeparator = true
        formatter.minimumFractionDigits = 0
        formatter.maximumFractionDigits = maxFraction
        return formatter.string(from: NSNumber(value: value)) ?? String(value)
    }

    /// One decimal place, dropped when it's zero ("1.2", "150").
    static func oneDecimal(_ value: Double) -> String {
        let rounded = (value * 10).rounded() / 10
        return rounded == rounded.rounded() ? String(whole(rounded)) : String(format: "%.1f", rounded)
    }
}

// MARK: - estimate

/// A time estimate: one number, or a low–high range.
public struct ChatEstimateRange: Sendable, Equatable, Hashable {
    public var low: Double
    public var high: Double

    public init(low: Double, high: Double) {
        self.low = min(low, high)
        self.high = max(low, high)
    }

    public init(_ value: Double) {
        self.init(low: value, high: value)
    }

    /// A number, a numeric string, or a [low, high] array; nil for anything else, negatives,
    /// infinities and absurdly large values (see `PlanParse.sane`).
    static func parse(_ value: JSONValue?) -> ChatEstimateRange? {
        guard let value else { return nil }
        if let arr = value.arrayVal {
            let numbers = arr.compactMap { PlanParse.sane(PlanParse.number($0)) }
            guard let first = numbers.first else { return nil }
            return ChatEstimateRange(low: first, high: numbers.count > 1 ? numbers[1] : first)
        }
        guard let n = PlanParse.sane(PlanParse.number(value)) else { return nil }
        return ChatEstimateRange(n)
    }
}

/// The risk of extra iterations, lowest to highest.
public enum ChatEstimateRisk: Int, Sendable, Equatable, Hashable, Comparable, CaseIterable {
    case low
    case medium
    case high

    init?(loose raw: String?) {
        switch raw?.trimmingCharacters(in: .whitespaces).lowercased() {
        case "low", "l", "minor": self = .low
        case "medium", "med", "m", "moderate": self = .medium
        case "high", "h", "major": self = .high
        default: return nil
        }
    }

    public var label: String {
        switch self {
        case .low: "Low"
        case .medium: "Medium"
        case .high: "High"
        }
    }

    /// The tone name `ChatVizPalette.toneColor` reads: green, amber, red.
    public var tone: String {
        switch self {
        case .low: "positive"
        case .medium: "warning"
        case .high: "negative"
        }
    }

    public static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }
}

public struct ChatEstimateItem: Sendable, Equatable, Hashable {
    public var task: String
    public var agentMinutes: ChatEstimateRange?
    public var reviewMinutes: ChatEstimateRange?
    public var tokens: Double?
    public var costUsd: Double?
    public var risk: ChatEstimateRisk?
    public var note: String?

    public init(
        task: String,
        agentMinutes: ChatEstimateRange? = nil,
        reviewMinutes: ChatEstimateRange? = nil,
        tokens: Double? = nil,
        costUsd: Double? = nil,
        risk: ChatEstimateRisk? = nil,
        note: String? = nil
    ) {
        self.task = task
        self.agentMinutes = agentMinutes
        self.reviewMinutes = reviewMinutes
        self.tokens = tokens
        self.costUsd = costUsd
        self.risk = risk
        self.note = note
    }
}

/// The footer row: each figure summed over the items that give it, nil when none do.
public struct ChatEstimateTotals: Sendable, Equatable, Hashable {
    public var agentMinutes: ChatEstimateRange?
    public var reviewMinutes: ChatEstimateRange?
    public var tokens: Double?
    public var costUsd: Double?
    /// The highest risk any item carries.
    public var risk: ChatEstimateRisk?
    /// The sums some rows left out of, so the footer can mark them "≥" rather than pass a partial
    /// sum off as the whole. Risk is a maximum, not a sum, so it's never partial.
    public var partial: ChatEstimateColumns

    /// A total as the footer shows it: "≥ $4.50" when some rows gave no figure.
    public static func text(_ figure: String?, partial: Bool) -> String? {
        figure.map { partial ? "≥ \($0)" : $0 }
    }
}

/// Which optional columns have data in at least one row; the others are hidden.
public struct ChatEstimateColumns: Sendable, Equatable, Hashable {
    public var agentTime: Bool
    public var tokens: Bool
    public var cost: Bool
    public var risk: Bool
    public var review: Bool
}

public struct ChatEstimateSpec: ChatRichBlockSpec {
    public var title: String?
    public var items: [ChatEstimateItem]
    public var notes: String?

    public init(title: String? = nil, items: [ChatEstimateItem], notes: String? = nil) {
        self.title = title
        self.items = items
        self.notes = notes
    }

    public static func parse(_ code: String) -> Result<ChatEstimateSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .estimate).flatMap { obj in
            let raw = ChatRichBlockJSON.objects(obj, "items")
            guard !raw.isEmpty else {
                return .failure(ChatVisualizationError("An estimate block needs an items list."))
            }
            let items = raw.compactMap { item -> ChatEstimateItem? in
                guard let task = ChatRichBlockJSON.string(item, "task", "name", "title") else { return nil }
                return ChatEstimateItem(
                    task: task,
                    agentMinutes: ChatEstimateRange.parse(item["agentMinutes"]),
                    reviewMinutes: ChatEstimateRange.parse(item["reviewMinutes"]),
                    tokens: PlanParse.sane(ChatRichBlockJSON.number(item, "tokens")),
                    costUsd: PlanParse.sane(ChatRichBlockJSON.number(item, "costUsd", "cost")),
                    risk: ChatEstimateRisk(loose: ChatRichBlockJSON.string(item, "risk")),
                    note: ChatRichBlockJSON.string(item, "note")
                )
            }
            guard !items.isEmpty else {
                return .failure(ChatVisualizationError("Each estimate item needs a task."))
            }
            return .success(ChatEstimateSpec(
                title: PlanParse.title(obj),
                items: items,
                notes: ChatRichBlockJSON.string(obj, "notes", "note")
            ))
        }
    }

    // MARK: Derived

    public var totals: ChatEstimateTotals {
        func sum(_ ranges: [ChatEstimateRange]) -> ChatEstimateRange? {
            guard !ranges.isEmpty else { return nil }
            return ChatEstimateRange(low: ranges.reduce(0) { $0 + $1.low }, high: ranges.reduce(0) { $0 + $1.high })
        }
        func sum(_ values: [Double]) -> Double? {
            values.isEmpty ? nil : values.reduce(0, +)
        }
        func partial(_ given: (ChatEstimateItem) -> Bool) -> Bool {
            items.contains(where: given) && !items.allSatisfy(given)
        }
        return ChatEstimateTotals(
            agentMinutes: sum(items.compactMap(\.agentMinutes)),
            reviewMinutes: sum(items.compactMap(\.reviewMinutes)),
            tokens: sum(items.compactMap(\.tokens)),
            costUsd: sum(items.compactMap(\.costUsd)),
            risk: items.compactMap(\.risk).max(),
            partial: ChatEstimateColumns(
                agentTime: partial { $0.agentMinutes != nil },
                tokens: partial { $0.tokens != nil },
                cost: partial { $0.costUsd != nil },
                risk: false,
                review: partial { $0.reviewMinutes != nil }
            )
        )
    }

    public var columns: ChatEstimateColumns {
        ChatEstimateColumns(
            agentTime: items.contains { $0.agentMinutes != nil },
            tokens: items.contains { $0.tokens != nil },
            cost: items.contains { $0.costUsd != nil },
            risk: items.contains { $0.risk != nil },
            review: items.contains { $0.reviewMinutes != nil }
        )
    }

    // MARK: Formatting

    /// "8 min", "8–12 min", "1 h 20 min", "2 h", "1–2 h", "45 min–1 h 30 min".
    public static func formatMinutes(_ range: ChatEstimateRange) -> String {
        let low = range.low.rounded()
        let high = range.high.rounded()
        if low == high { return formatMinutes(range.low) }
        if high < 60 { return "\(PlanParse.whole(low))–\(PlanParse.whole(high)) min" }
        if low >= 60 { return "\(PlanParse.oneDecimal(low / 60))–\(PlanParse.oneDecimal(high / 60)) h" }
        return "\(formatMinutes(low))–\(formatMinutes(high))"
    }

    /// "8 min", "1 h 20 min", "2 h"; under half a minute reads "<1 min".
    public static func formatMinutes(_ minutes: Double) -> String {
        if minutes > 0 && minutes < 0.5 { return "<1 min" }
        let total = PlanParse.whole(minutes)
        guard total >= 60 else { return "\(total) min" }
        let hours = total / 60
        let rest = total % 60
        return rest == 0 ? "\(hours) h" : "\(hours) h \(rest) min"
    }

    /// "850", "1.5k", "150k", "1.2M".
    public static func formatTokens(_ tokens: Double) -> String {
        func compact(_ scaled: Double, _ suffix: String) -> String {
            (scaled < 10 ? PlanParse.oneDecimal(scaled) : String(PlanParse.whole(scaled))) + suffix
        }
        if tokens >= 999_500 { return compact(tokens / 1_000_000, "M") }
        if tokens >= 1000 { return compact(tokens / 1000, "k") }
        return String(PlanParse.whole(tokens))
    }

    /// "$4.50", "$1,234.00"; a fraction of a cent reads "<$0.01".
    public static func formatCost(_ usd: Double) -> String {
        if usd > 0 && usd < 0.005 { return "<$0.01" }
        let formatter = NumberFormatter()
        formatter.locale = Locale(identifier: "en_US")
        formatter.numberStyle = .currency
        formatter.currencyCode = "USD"
        return formatter.string(from: NSNumber(value: usd)) ?? String(format: "$%.2f", usd)
    }

    // MARK: Markdown

    public var markdownFallback: String {
        let cols = columns
        var header = ["Task"]
        if cols.agentTime { header.append("Agent time") }
        if cols.tokens { header.append("Tokens") }
        if cols.cost { header.append("Cost") }
        if cols.risk { header.append("Risk") }
        if cols.review { header.append("Your review") }

        func row(
            task: String, agent: ChatEstimateRange?, tokens: Double?, cost: Double?, risk: ChatEstimateRisk?,
            review: ChatEstimateRange?, partial: ChatEstimateColumns? = nil
        ) -> String {
            func cell(_ figure: String?, _ isPartial: Bool?) -> String {
                ChatEstimateTotals.text(figure, partial: isPartial ?? false) ?? ""
            }
            var cells = [task]
            if cols.agentTime { cells.append(cell(agent.map(Self.formatMinutes), partial?.agentTime)) }
            if cols.tokens { cells.append(cell(tokens.map(Self.formatTokens), partial?.tokens)) }
            if cols.cost { cells.append(cell(cost.map(Self.formatCost), partial?.cost)) }
            if cols.risk { cells.append(risk?.label ?? "") }
            if cols.review { cells.append(cell(review.map(Self.formatMinutes), partial?.review)) }
            return "| " + cells.joined(separator: " | ") + " |"
        }

        var lines: [String] = []
        if let title { lines += ["**\(title)**", ""] }
        lines.append("| " + header.joined(separator: " | ") + " |")
        lines.append("|" + Array(repeating: " --- |", count: header.count).joined())
        for item in items {
            var task = PlanParse.cell(item.task)
            if let note = item.note { task += " _(\(PlanParse.cell(note)))_" }
            lines.append(row(task: task, agent: item.agentMinutes, tokens: item.tokens, cost: item.costUsd, risk: item.risk, review: item.reviewMinutes))
        }
        let t = totals
        lines.append(row(
            task: "**Total**", agent: t.agentMinutes, tokens: t.tokens, cost: t.costUsd, risk: t.risk,
            review: t.reviewMinutes, partial: t.partial
        ))
        if let notes { lines += ["", notes] }
        return lines.joined(separator: "\n")
    }
}

// MARK: - decision

public struct ChatDecisionOption: Sendable, Equatable, Hashable {
    public var name: String
    public var chosen: Bool
    public var pros: [String]
    public var cons: [String]

    public init(name: String, chosen: Bool = false, pros: [String] = [], cons: [String] = []) {
        self.name = name
        self.chosen = chosen
        self.pros = pros
        self.cons = cons
    }
}

public struct ChatDecisionSpec: ChatRichBlockSpec {
    public var title: String?
    public var question: String?
    public var options: [ChatDecisionOption]
    public var rationale: String?
    /// 1–99, the Decision Ledger's calibration range, so the card, the page and the ledger agree.
    public var confidence: Int?
    /// As the block gave it; `reviewDays` is what's used.
    public var reviewInDays: Int?
    public var killCriteria: String?
    /// Where "Save as page only" puts the page; `Decisions/<title>` when nil.
    public var path: String?
    /// Trimmed fence body captured by `parse(_:)`, so "Save as page only" preserves the rich block.
    public var rawSource: String?

    public init(
        title: String? = nil,
        question: String? = nil,
        options: [ChatDecisionOption],
        rationale: String? = nil,
        confidence: Int? = nil,
        reviewInDays: Int? = nil,
        killCriteria: String? = nil,
        path: String? = nil,
        rawSource: String? = nil
    ) {
        self.title = title
        self.question = question
        self.options = options
        self.rationale = rationale
        self.confidence = confidence
        self.reviewInDays = reviewInDays
        self.killCriteria = killCriteria
        self.path = path
        self.rawSource = rawSource
    }

    public static func parse(_ code: String) -> Result<ChatDecisionSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .decision).flatMap { obj in
            let raw = ChatRichBlockJSON.objects(obj, "options")
            guard !raw.isEmpty else {
                return .failure(ChatVisualizationError("A decision block needs an options list."))
            }
            let options = raw.compactMap { option -> ChatDecisionOption? in
                guard let name = ChatRichBlockJSON.string(option, "name", "option", "title") else { return nil }
                return ChatDecisionOption(
                    name: name,
                    chosen: ChatRichBlockJSON.bool(option, "chosen", "selected") ?? false,
                    pros: ChatRichBlockJSON.strings(option, "pros"),
                    cons: ChatRichBlockJSON.strings(option, "cons")
                )
            }
            guard options.count >= 2 else {
                return .failure(ChatVisualizationError("A decision block needs at least two named options."))
            }
            return .success(ChatDecisionSpec(
                title: PlanParse.title(obj),
                question: ChatRichBlockJSON.string(obj, "question"),
                options: options,
                rationale: ChatRichBlockJSON.string(obj, "rationale"),
                confidence: PlanParse.confidence(obj).map { min(99, max(1, $0)) },
                reviewInDays: ChatRichBlockJSON.int(obj, "reviewInDays").flatMap { $0 > 0 ? $0 : nil },
                killCriteria: ChatRichBlockJSON.string(obj, "killCriteria"),
                path: ChatRichBlockJSON.string(obj, "path"),
                rawSource: code.trimmingCharacters(in: .whitespacesAndNewlines)
            ))
        }
    }

    // MARK: Derived

    /// The chosen option: the first marked chosen, nil when the block is undecided.
    public var chosenIndex: Int? { options.firstIndex { $0.chosen } }

    public var chosenOption: ChatDecisionOption? { chosenIndex.map { options[$0] } }

    /// The record's name: its title, else its question, else the chosen option.
    public var recordTitle: String {
        title ?? question ?? chosenOption.map { "Chose \($0.name)" } ?? "Decision"
    }

    /// The review interval the card, the page and the ledger all use: `reviewInDays`, 90 by
    /// default as the ledger does, capped at the ledger's 3650.
    public var reviewDays: Int { min(3650, max(1, reviewInDays ?? 90)) }

    /// "Review in 30 days", "Review tomorrow".
    public var reviewLabel: String {
        reviewDays == 1 ? "Review tomorrow" : "Review in \(reviewDays) days"
    }

    /// The Knowledge page path: `path` as given (a trailing slash means a folder to put the
    /// title in), else `Decisions/<title>`, made safe for the server.
    public var knowledgePath: String {
        ChatRichBlockKnowledgePath.path(explicit: path, defaultFolder: "Decisions", name: recordTitle)
    }

    /// The day the decision should be reviewed, counted from `savedOn`.
    public func reviewDate(savedOn: Date, timeZone: TimeZone = .current) -> Date? {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        return calendar.date(byAdding: .day, value: reviewDays, to: savedOn)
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
        lines.append("- **Status:** \(chosenOption == nil ? "Undecided" : "Decided")")
        lines.append("- **Date:** \(Self.isoDay(savedOn, timeZone: timeZone))")
        if let confidence { lines.append("- **Confidence:** \(confidence)%") }
        if let review = reviewDate(savedOn: savedOn, timeZone: timeZone) {
            lines.append("- **Review by:** \(Self.isoDay(review, timeZone: timeZone))")
        }
        let fenceSource = (source ?? rawSource)?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let fenceSource, !fenceSource.isEmpty {
            lines += ["", KnowledgeRichBlockModel.fencedMarkdown(tag: "decision", body: fenceSource)]
            return lines.joined(separator: "\n")
        }
        if let question { lines += ["", "## Question", "", question] }
        lines += ["", "## Options"]
        for (i, option) in options.enumerated() {
            lines += ["", "### \(option.name)\(i == chosenIndex ? " (chosen)" : "")"]
            if !option.pros.isEmpty {
                lines += ["", "**Pros**", ""] + option.pros.map { "- \($0)" }
            }
            if !option.cons.isEmpty {
                lines += ["", "**Cons**", ""] + option.cons.map { "- \($0)" }
            }
        }
        lines += ["", "## Decision", "", chosenOption.map { "We chose **\($0.name)**." } ?? "Not decided yet."]
        if let rationale { lines += ["", "## Rationale", "", rationale] }
        if let killCriteria { lines += ["", "## Kill criteria", "", killCriteria] }
        return lines.joined(separator: "\n")
    }

    /// Page properties so decisions can be found and filtered in Knowledge.
    public func knowledgeProperties(savedOn: Date, timeZone: TimeZone = .current) -> [String: JSONValue] {
        var props: [String: JSONValue] = [
            "type": .string("decision"),
            "status": .string(chosenOption == nil ? "undecided" : "decided"),
            "tags": .array([.string("decision")]),
        ]
        if let chosen = chosenOption { props["chosen"] = .string(chosen.name) }
        if let confidence { props["confidence"] = .int(confidence) }
        if let review = reviewDate(savedOn: savedOn, timeZone: timeZone) {
            props["review_date"] = .string(Self.isoDay(review, timeZone: timeZone))
        }
        return props
    }

    /// The request that creates the Knowledge page at `path` (`knowledgePath` by default; the
    /// card passes "Name 2"… when that's taken).
    public func knowledgePageInput(path: String? = nil, savedOn: Date, timeZone: TimeZone = .current, source: String? = nil) -> KnowledgePageInput {
        KnowledgePageInput(
            title: recordTitle,
            path: path ?? knowledgePath,
            bodyMd: knowledgePageMarkdown(savedOn: savedOn, timeZone: timeZone, source: source),
            properties: knowledgeProperties(savedOn: savedOn, timeZone: timeZone)
        )
    }

    /// The Decision Ledger entry, nil while nothing is chosen (the ledger records a choice).
    /// Confidence is kept within the ledger's 1–99 calibration range, 50 when the block gives none;
    /// the other options go in as alternatives with their cons as the reason they lost.
    public var ledgerRequest: CommitWarRoomDecisionRequest? {
        guard let chosen = chosenOption, let chosenIndex else { return nil }
        let alternatives = options.enumerated()
            .filter { $0.offset != chosenIndex }
            .map { WarRoomDecisionAlternative(option: $0.element.name, reason: $0.element.cons.joined(separator: "; ")) }
        let summary = rationale ?? "Chose \(chosen.name)."
        return CommitWarRoomDecisionRequest(
            title: recordTitle,
            decisionSummary: summary,
            chosenOption: chosen.name,
            alternatives: alternatives.isEmpty ? nil : alternatives,
            confidencePct: min(99, max(1, confidence ?? 50)),
            killCriteria: killCriteria,
            reviewIntervalDays: reviewDays
        )
    }

    // MARK: Markdown

    public var markdownFallback: String {
        var lines: [String] = []
        if let title { lines += ["**\(title)**", ""] }
        if let question { lines += ["_\(question)_", ""] }
        for (i, option) in options.enumerated() {
            lines.append("- **\(option.name)**\(i == chosenIndex ? " — chosen" : "")")
            lines += option.pros.map { "  - + \($0)" }
            lines += option.cons.map { "  - − \($0)" }
        }
        lines += ["", "**Decision:** \(chosenOption?.name ?? "Undecided")"]
        if let rationale { lines += ["", "**Rationale:** \(rationale)"] }
        if let confidence { lines += ["", "**Confidence:** \(confidence)%"] }
        lines += ["", "**\(reviewLabel).**"]
        if let killCriteria { lines += ["", "**Kill criteria:** \(killCriteria)"] }
        return lines.joined(separator: "\n")
    }
}

// MARK: - positions

/// The side a stance falls on, for color and the tally; `other` keeps the persona's phrase.
public enum ChatStanceSide: Int, Sendable, Equatable, Hashable, Comparable {
    case forSide
    case against
    case mixed
    case neutral
    case other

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

    public static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }
}

public struct ChatStance: Sendable, Equatable, Hashable {
    /// What the pill says: the normalized word, or the persona's own phrase.
    public var label: String
    public var side: ChatStanceSide

    public init(label: String, side: ChatStanceSide) {
        self.label = label
        self.side = side
    }

    /// for/support/yes read as "for", against/oppose/no as "against"; mixed and neutral as
    /// themselves; any other phrase is kept as written.
    public static func normalize(_ raw: String) -> ChatStance {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        switch trimmed.lowercased() {
        case "for", "support", "supports", "supportive", "yes", "pro", "in favor", "in favour", "agree":
            return ChatStance(label: "for", side: .forSide)
        case "against", "oppose", "opposes", "opposed", "no", "con", "disagree":
            return ChatStance(label: "against", side: .against)
        case "mixed", "split", "partial", "partly":
            return ChatStance(label: "mixed", side: .mixed)
        case "neutral", "undecided", "abstain", "unsure":
            return ChatStance(label: "neutral", side: .neutral)
        default:
            return ChatStance(label: trimmed, side: .other)
        }
    }
}

public struct ChatPosition: Sendable, Equatable, Hashable {
    public var who: String
    public var stance: ChatStance
    public var summary: String?
    public var confidence: Int?

    public init(who: String, stance: ChatStance, summary: String? = nil, confidence: Int? = nil) {
        self.who = who
        self.stance = stance
        self.summary = summary
        self.confidence = confidence
    }

    /// Up to two initials for the avatar circle ("Tech Lead" → "TL").
    public var initials: String {
        let words = who.split(whereSeparator: { $0.isWhitespace || $0 == "-" || $0 == "_" })
        let letters = words.prefix(2).compactMap { $0.first.map(String.init) }
        return letters.joined().uppercased()
    }
}

/// One segment of the tally strip.
public struct ChatPositionsTally: Sendable, Equatable, Hashable {
    public var label: String
    public var side: ChatStanceSide
    public var count: Int
}

public struct ChatPositionsSpec: ChatRichBlockSpec {
    public var title: String?
    public var question: String?
    public var positions: [ChatPosition]
    public var verdict: String?

    public init(title: String? = nil, question: String? = nil, positions: [ChatPosition], verdict: String? = nil) {
        self.title = title
        self.question = question
        self.positions = positions
        self.verdict = verdict
    }

    public static func parse(_ code: String) -> Result<ChatPositionsSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .positions).flatMap { obj in
            let raw = ChatRichBlockJSON.objects(obj, "positions")
            guard !raw.isEmpty else {
                return .failure(ChatVisualizationError("A positions block needs a positions list."))
            }
            let positions = raw.compactMap { entry -> ChatPosition? in
                guard let who = ChatRichBlockJSON.string(entry, "who", "name"),
                      let stance = ChatRichBlockJSON.string(entry, "stance")
                else { return nil }
                return ChatPosition(
                    who: who,
                    stance: .normalize(stance),
                    summary: ChatRichBlockJSON.string(entry, "summary"),
                    confidence: PlanParse.confidence(entry)
                )
            }
            guard !positions.isEmpty else {
                return .failure(ChatVisualizationError("Each position needs who and stance."))
            }
            return .success(ChatPositionsSpec(
                title: PlanParse.title(obj),
                question: ChatRichBlockJSON.string(obj, "question"),
                positions: positions,
                verdict: ChatRichBlockJSON.string(obj, "verdict")
            ))
        }
    }

    /// Counts per stance: for, against, mixed, neutral, then other phrases in the order they appear.
    public var tally: [ChatPositionsTally] {
        var result: [ChatPositionsTally] = []
        for position in positions {
            let key = position.stance.label.lowercased()
            if let i = result.firstIndex(where: { $0.side == position.stance.side && $0.label.lowercased() == key }) {
                result[i].count += 1
            } else {
                result.append(ChatPositionsTally(label: position.stance.label, side: position.stance.side, count: 1))
            }
        }
        return result.enumerated()
            .sorted { ($0.element.side, $0.offset) < ($1.element.side, $1.offset) }
            .map(\.element)
    }

    /// "for 1 · against 1 · mixed 1".
    public var tallyText: String {
        tally.map { "\($0.label) \($0.count)" }.joined(separator: " · ")
    }

    public var markdownFallback: String {
        var lines: [String] = []
        if let title { lines += ["**\(title)**", ""] }
        if let question { lines += ["_\(question)_", ""] }
        for position in positions {
            var line = "- **\(position.who)** — \(position.stance.label)"
            if let confidence = position.confidence { line += " (\(confidence)%)" }
            if let summary = position.summary { line += ": \(summary)" }
            lines.append(line)
        }
        if let verdict { lines += ["", "**Verdict:** \(verdict)"] }
        return lines.joined(separator: "\n")
    }
}
