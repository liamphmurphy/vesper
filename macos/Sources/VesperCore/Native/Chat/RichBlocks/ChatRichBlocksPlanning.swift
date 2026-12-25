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

extension RbEstimateRisk {
    public var label: String { rbEstimateRiskLabel(risk: self) }

    /// The tone name `ChatVizPalette.toneColor` reads: green, amber, red.
    public var tone: String { rbEstimateRiskTone(risk: self) }
}

extension RbEstimateTotals {
    /// A total as the footer shows it: "≥ $4.50" when some rows gave no figure.
    public static func text(_ figure: String?, partial: Bool) -> String? {
        rbEstimateTotalText(figure: figure, partial: partial)
    }
}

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
}

// MARK: - decision

extension RbDecision {
    /// The Knowledge page path: `path` as given (a trailing slash means a folder to put the
    /// title in), else `Decisions/<title>`, made safe for the server.
    public var knowledgePath: String {
        ccChatRichBlockKnowledgePath(explicit: path, defaultFolder: "Decisions", name: recordTitle())
    }

    static func isoDay(_ date: Date, timeZone: TimeZone) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.timeZone = timeZone
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter.string(from: date)
    }
}

// MARK: - positions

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

