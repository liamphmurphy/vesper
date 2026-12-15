import Foundation
import VesperClient

// MARK: - Diff Block (LAZYAGENTS-318)

public struct ChatVisualizationError: Error, Sendable, Equatable, LocalizedError {
    public var message: String
    public init(_ message: String) { self.message = message }
    public var errorDescription: String? { message }
}

extension JSONValue {
    var objectVal: [String: JSONValue]? {
        if case .object(let o) = self { return o }
        return nil
    }

    var arrayVal: [JSONValue]? {
        if case .array(let a) = self { return a }
        return nil
    }
}

public typealias ChatDiffMode = RbDiffMode
public typealias ChatDiffLineKind = RbDiffLineKind
public typealias ChatDiffWordSpan = RbDiffWordSpan

public typealias ChatDiffLine = RbDiffLine

extension RbDiffLine: Identifiable {}

public typealias ChatDiffSidePair = RbDiffSidePair

extension RbDiffSidePair: Identifiable {}

/// A unified-view row from `collapsedChunks()`: one line, or an unchanged run behind a banner.
public typealias ChatDiffChunk = RbDiffChunk

extension RbDiffChunk: Identifiable {
    public var id: String {
        switch self {
        case .line(let l): "L\(l.id)"
        case .collapsed(let cid, _): "C\(cid)"
        }
    }
}

public typealias ChatDiffSpec = RbDiffSpec

extension RbDiffSpec {
    public static func isDiffFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "diff"
    }

    /// Parses either a JSON `{before, after, language?, mode?, title?, filename?}` / `{diff, ...}` spec
    /// or a raw unified diff (`---`/`+++`/`@@` or `+`/`-` lines) via the Rust core
    /// (`rich_blocks/comparisons/diff.rs`).
    public static func parse(_ code: String, info: String? = nil) -> Result<ChatDiffSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbDiff(source: code, info: info) }
    }
}

// MARK: - Compare / Weighted Decision Matrix (LAZYAGENTS-319)

public typealias ChatCompareMatrixOption = RbCompareMatrixOption

extension RbCompareMatrixOption: Identifiable {}

public typealias ChatCompareCriterion = RbCompareCriterion

extension RbCompareCriterion: Identifiable {}

public typealias ChatCompareSpec = RbCompareSpec

extension RbCompareSpec {
    public static func isCompareFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "compare"
    }

    /// Parsed by the Rust core (`rich_blocks/comparisons/compare.rs`).
    public static func parse(_ code: String) -> Result<ChatCompareSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbCompare(source: code) }
    }
}
