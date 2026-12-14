import Foundation
import VesperClient

// MARK: - Diff Block (LAZYAGENTS-318)

public struct ChatVisualizationError: Error, Sendable, Equatable, LocalizedError {
    public var message: String
    public init(_ message: String) { self.message = message }
    public var errorDescription: String? { message }
}

extension JSONValue {
    var boolVal: Bool? {
        if case .bool(let b) = self { return b }
        return nil
    }

    var doubleVal: Double? {
        switch self {
        case .int(let i): return Double(i)
        case .double(let d): return d.isFinite ? d : nil
        default: return nil
        }
    }

    var objectVal: [String: JSONValue]? {
        if case .object(let o) = self { return o }
        return nil
    }

    var arrayVal: [JSONValue]? {
        if case .array(let a) = self { return a }
        return nil
    }

    var trimmedString: String? {
        guard let raw = stringValue else { return nil }
        let t = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return t.isEmpty ? nil : t
    }
}

public typealias ChatDiffMode = RbDiffMode
public typealias ChatDiffLineKind = RbDiffLineKind
public typealias ChatDiffWordSpan = RbDiffWordSpan
public typealias ChatDiffLine = RbDiffLine
/// A row of the side-by-side view: the old line on the left, the new on the right.
public typealias ChatDiffSidePair = RbDiffSidePair
/// A row of the unified view: a line, or a long unchanged run folded behind a disclosure.
public typealias ChatDiffChunk = RbDiffChunk
/// A parsed diff: JSON `{before, after, …}` / `{diff, …}` or a raw unified diff, with LCS line
/// diffs and word spans from the Rust core (`rich_blocks/comparisons/diff.rs`).
public typealias ChatDiffSpec = RbDiffSpec

extension RbDiffLine: Identifiable {}
extension RbDiffSidePair: Identifiable {}

extension RbDiffChunk: Identifiable {
    public var id: String {
        switch self {
        case .line(let l): "L\(l.id)"
        case .collapsed(let cid, _): "C\(cid)"
        }
    }
}

extension RbDiffSpec {
    public static func isDiffFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "diff"
    }

    public static func parse(_ code: String, info: String? = nil) -> Result<ChatDiffSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbDiff(source: code, info: info) }
    }

    /// Collapses long unchanged runs (> threshold lines) while keeping `keepContext` lines around edits.
    public func collapsedChunks(threshold: Int = 7, keepContext: Int = 2) -> [ChatDiffChunk] {
        rbDiffCollapsedChunks(lines: lines, threshold: Int64(threshold), keepContext: Int64(keepContext))
    }

    /// Builds side-by-side pairs aligning removed/added hunks row-for-row.
    public static func sideBySidePairs(from lines: [ChatDiffLine]) -> [ChatDiffSidePair] {
        rbDiffSideBySidePairs(lines: lines)
    }
}

// MARK: - Compare / Weighted Decision Matrix (LAZYAGENTS-319)

public typealias ChatCompareMatrixOption = RbCompareMatrixOption

extension RbCompareMatrixOption: Identifiable {
    public init(id: String, name: String) {
        self.init(id: id, name: name, subtitle: nil, recommended: false)
    }
}


public struct ChatCompareSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var subtitle: String?
    public var options: [ChatCompareMatrixOption]
    public var criteria: [ChatCompareCriterion]

    public init(
        title: String? = nil,
        subtitle: String? = nil,
        options: [ChatCompareMatrixOption],
        criteria: [ChatCompareCriterion]
    ) {
        self.title = title
        self.subtitle = subtitle
        self.options = options
        self.criteria = criteria
    }

    public var hasWeightsAndScores: Bool {
        criteria.contains { !$0.scores.isEmpty }
    }

    public var recommendedOption: ChatCompareMatrixOption? {
        options.first(where: \.recommended)
    }

    /// Computes live weighted totals per option ID given optional user-adjusted weight overrides.
    public func weightedTotals(weights: [Int: Double] = [:]) -> [String: Double] {
        var totals: [String: Double] = Dictionary(options.map { ($0.id, 0.0) }, uniquingKeysWith: { _, latest in latest })
        var weightSum = 0.0
        for c in criteria where !c.scores.isEmpty {
            let w = max(0, weights[c.id] ?? c.weight ?? 1.0)
            weightSum += w
            for opt in options {
                if let score = c.scores[opt.id] {
                    totals[opt.id, default: 0] += score * w
                }
            }
        }
        if weightSum > 0 {
            for opt in options {
                totals[opt.id] = (totals[opt.id] ?? 0) / weightSum
            }
        }
        return totals
    }

    public static func isCompareFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "compare"
    }

    /// Parsed by the Rust core (`rich_blocks/comparisons/compare.rs`).
    public static func parse(_ code: String) -> Result<ChatCompareSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbCompare(source: code) }) { spec in
            ChatCompareSpec(
                title: spec.title,
                subtitle: spec.subtitle,
                options: spec.options,
                criteria: spec.criteria.map {
                    ChatCompareCriterion(
                        id: Int($0.id),
                        name: $0.name,
                        weight: $0.weight,
                        dealbreaker: $0.dealbreaker,
                        winner: $0.winner,
                        values: $0.values,
                        scores: $0.scores
                    )
                }
            )
        }
    }
}
