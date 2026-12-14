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
public typealias ChatDiffSidePair = RbDiffSidePair
public typealias ChatDiffChunk = RbDiffChunk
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

    /// Parses a JSON or unified diff spec in the Rust core (`rich_blocks/comparisons/diff.rs`).
    public static func parse(_ code: String, info: String? = nil) -> Result<ChatDiffSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbDiff(source: code, info: info) }
    }

    public func collapsedChunks(threshold: UInt32 = 7, keepContext: UInt32 = 2) -> [ChatDiffChunk] {
        rbDiffCollapsedChunks(lines: lines, threshold: threshold, keepContext: keepContext)
    }

    public static func sideBySidePairs(from lines: [ChatDiffLine]) -> [ChatDiffSidePair] {
        rbDiffSideBySidePairs(lines: lines)
    }
}

// MARK: - Compare / Weighted Decision Matrix (LAZYAGENTS-319)

public typealias ChatCompareMatrixOption = RbCompareMatrixOption
public typealias ChatCompareCriterion = RbCompareCriterion
public typealias ChatCompareSpec = RbCompareSpec

extension RbCompareMatrixOption: Identifiable {}
extension RbCompareCriterion: Identifiable {}

extension RbCompareSpec {
    public var hasWeightsAndScores: Bool { criteria.contains { !$0.scores.isEmpty } }

    public var recommendedOption: ChatCompareMatrixOption? { options.first(where: \.recommended) }

    public func weightedTotals(weights: [UInt32: Double] = [:]) -> [String: Double] {
        rbCompareWeightedTotals(spec: self, weights: weights)
    }

    public static func isCompareFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "compare"
    }

    public static func parse(_ code: String) -> Result<ChatCompareSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbCompare(source: code) }
    }
}
