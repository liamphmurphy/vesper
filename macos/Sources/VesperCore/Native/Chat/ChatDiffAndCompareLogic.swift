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

public enum ChatDiffMode: String, Sendable, Equatable, Hashable {
    case code
    case prose
}

public enum ChatDiffLineKind: String, Sendable, Equatable, Hashable {
    case context
    case added
    case removed
    case hunkHeader
}

public struct ChatDiffWordSpan: Sendable, Equatable, Hashable {
    public var text: String
    public var changed: Bool

    public init(text: String, changed: Bool) {
        self.text = text
        self.changed = changed
    }
}

public struct ChatDiffLine: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var kind: ChatDiffLineKind
    public var oldLine: Int?
    public var newLine: Int?
    public var text: String
    public var wordSpans: [ChatDiffWordSpan]

    public init(
        id: Int,
        kind: ChatDiffLineKind,
        oldLine: Int? = nil,
        newLine: Int? = nil,
        text: String,
        wordSpans: [ChatDiffWordSpan] = []
    ) {
        self.id = id
        self.kind = kind
        self.oldLine = oldLine
        self.newLine = newLine
        self.text = text
        self.wordSpans = wordSpans
    }
}

public struct ChatDiffSidePair: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var left: ChatDiffLine?
    public var right: ChatDiffLine?

    public init(id: Int, left: ChatDiffLine?, right: ChatDiffLine?) {
        self.id = id
        self.left = left
        self.right = right
    }
}

public enum ChatDiffChunk: Sendable, Equatable, Hashable, Identifiable {
    case line(ChatDiffLine)
    case collapsed(id: Int, lines: [ChatDiffLine])

    public var id: String {
        switch self {
        case .line(let l): "L\(l.id)"
        case .collapsed(let cid, _): "C\(cid)"
        }
    }
}

public struct ChatDiffSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var filename: String?
    public var language: String?
    public var mode: ChatDiffMode
    public var lines: [ChatDiffLine]
    public var additions: Int
    public var deletions: Int

    public init(
        title: String? = nil,
        filename: String? = nil,
        language: String? = nil,
        mode: ChatDiffMode = .code,
        lines: [ChatDiffLine],
        additions: Int,
        deletions: Int
    ) {
        self.title = title
        self.filename = filename
        self.language = language
        self.mode = mode
        self.lines = lines
        self.additions = additions
        self.deletions = deletions
    }

    public static func isDiffFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "diff"
    }

    /// Parses either a JSON `{before, after, language?, mode?, title?, filename?}` / `{diff, ...}` spec
    /// or a raw unified diff (`---`/`+++`/`@@` or `+`/`-` lines) via the Rust core
    /// (`rich_blocks/comparisons/diff.rs`).
    public static func parse(_ code: String, info: String? = nil) -> Result<ChatDiffSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbDiff(source: code, info: info) }, map: { diff in
            ChatDiffSpec(
                title: diff.title,
                filename: diff.filename,
                language: diff.language,
                mode: diff.mode == .prose ? .prose : .code,
                lines: diff.lines.map { line in
                    let kind: ChatDiffLineKind = switch line.kind {
                    case .context: .context
                    case .added: .added
                    case .removed: .removed
                    case .hunkHeader: .hunkHeader
                    }
                    return ChatDiffLine(
                        id: Int(line.id),
                        kind: kind,
                        oldLine: line.oldLine.map(Int.init),
                        newLine: line.newLine.map(Int.init),
                        text: line.text,
                        wordSpans: line.wordSpans.map { ChatDiffWordSpan(text: $0.text, changed: $0.changed) }
                    )
                },
                additions: Int(diff.additions),
                deletions: Int(diff.deletions)
            )
        })
    }

    public static func buildFromPair(
        before: String,
        after: String,
        title: String?,
        filename: String?,
        language: String?,
        mode: ChatDiffMode
    ) -> ChatDiffSpec {
        let oldLines = before.isEmpty ? [] : before.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        let newLines = after.isEmpty ? [] : after.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        let raw = diffLineSequences(old: oldLines, new: newLines)
        let enriched = enrichWordDiffs(raw)
        let adds = enriched.filter { $0.kind == .added }.count
        let dels = enriched.filter { $0.kind == .removed }.count
        return ChatDiffSpec(
            title: title?.isEmpty == true ? nil : title,
            filename: filename?.isEmpty == true ? nil : filename,
            language: language,
            mode: mode,
            lines: enriched,
            additions: adds,
            deletions: dels
        )
    }

    /// Collapses long unchanged runs (> threshold lines) while keeping `keepContext` lines around edits.
    public func collapsedChunks(threshold: Int = 7, keepContext: Int = 2) -> [ChatDiffChunk] {
        var chunks: [ChatDiffChunk] = []
        var contextRun: [ChatDiffLine] = []
        var nextCollapseID = 0

        func flushRun(isStart: Bool, isEnd: Bool) {
            guard !contextRun.isEmpty else { return }
            let lead = isStart ? 0 : keepContext
            let trail = isEnd ? 0 : keepContext
            if contextRun.count > threshold && contextRun.count > lead + trail + 2 {
                for l in contextRun.prefix(lead) { chunks.append(.line(l)) }
                let hidden = Array(contextRun[lead..<(contextRun.count - trail)])
                chunks.append(.collapsed(id: nextCollapseID, lines: hidden))
                nextCollapseID += 1
                for l in contextRun.suffix(trail) { chunks.append(.line(l)) }
            } else {
                for l in contextRun { chunks.append(.line(l)) }
            }
            contextRun.removeAll(keepingCapacity: true)
        }

        var seenChange = false
        for line in lines {
            if line.kind == .context {
                contextRun.append(line)
            } else {
                flushRun(isStart: !seenChange, isEnd: false)
                seenChange = true
                chunks.append(.line(line))
            }
        }
        flushRun(isStart: !seenChange, isEnd: true)
        return chunks
    }

    /// Builds side-by-side pairs aligning removed/added hunks row-for-row.
    public static func sideBySidePairs(from lines: [ChatDiffLine]) -> [ChatDiffSidePair] {
        var pairs: [ChatDiffSidePair] = []
        var i = 0
        var nextID = 0
        while i < lines.count {
            let line = lines[i]
            switch line.kind {
            case .context, .hunkHeader:
                pairs.append(ChatDiffSidePair(id: nextID, left: line, right: line))
                nextID += 1
                i += 1
            case .removed, .added:
                var removed: [ChatDiffLine] = []
                var added: [ChatDiffLine] = []
                while i < lines.count && (lines[i].kind == .removed || lines[i].kind == .added) {
                    if lines[i].kind == .removed { removed.append(lines[i]) } else { added.append(lines[i]) }
                    i += 1
                }
                let count = max(removed.count, added.count)
                for k in 0..<count {
                    pairs.append(ChatDiffSidePair(
                        id: nextID,
                        left: k < removed.count ? removed[k] : nil,
                        right: k < added.count ? added[k] : nil
                    ))
                    nextID += 1
                }
            }
        }
        return pairs
    }

    /// Computes word-level diff spans between two strings (for prose diffs and changed-line pairs).
    public static func wordDiff(old: String, new: String) -> (oldSpans: [ChatDiffWordSpan], newSpans: [ChatDiffWordSpan]) {
        let a = tokenizeWords(old)
        let b = tokenizeWords(new)
        let ops = lcsDiff(a, b)
        var oldSpans: [ChatDiffWordSpan] = []
        var newSpans: [ChatDiffWordSpan] = []
        for op in ops {
            switch op {
            case .equal(let token):
                appendSpan(&oldSpans, text: token, changed: false)
                appendSpan(&newSpans, text: token, changed: false)
            case .delete(let token):
                appendSpan(&oldSpans, text: token, changed: true)
            case .insert(let token):
                appendSpan(&newSpans, text: token, changed: true)
            }
        }
        return (oldSpans, newSpans)
    }

    // MARK: - Private Diff Algorithms

    private enum DiffOp<T> {
        case equal(T)
        case delete(T)
        case insert(T)
    }

    private static func diffLineSequences(old: [String], new: [String]) -> [ChatDiffLine] {
        let ops = lcsDiff(old, new)
        var out: [ChatDiffLine] = []
        var oldNum = 1
        var newNum = 1
        for (idx, op) in ops.enumerated() {
            switch op {
            case .equal(let s):
                out.append(ChatDiffLine(id: idx, kind: .context, oldLine: oldNum, newLine: newNum, text: s))
                oldNum += 1; newNum += 1
            case .delete(let s):
                out.append(ChatDiffLine(id: idx, kind: .removed, oldLine: oldNum, newLine: nil, text: s))
                oldNum += 1
            case .insert(let s):
                out.append(ChatDiffLine(id: idx, kind: .added, oldLine: nil, newLine: newNum, text: s))
                newNum += 1
            }
        }
        return out
    }

    private static func enrichWordDiffs(_ lines: [ChatDiffLine]) -> [ChatDiffLine] {
        var out = lines
        var i = 0
        while i < out.count {
            if out[i].kind == .removed {
                var rIndices: [Int] = []
                var aIndices: [Int] = []
                while i < out.count && out[i].kind == .removed { rIndices.append(i); i += 1 }
                while i < out.count && out[i].kind == .added { aIndices.append(i); i += 1 }
                let pairCount = min(rIndices.count, aIndices.count)
                for k in 0..<pairCount {
                    let ri = rIndices[k], ai = aIndices[k]
                    let (oldS, newS) = wordDiff(old: out[ri].text, new: out[ai].text)
                    out[ri].wordSpans = oldS
                    out[ai].wordSpans = newS
                }
            } else {
                i += 1
            }
        }
        return out
    }

    private static func lcsDiff<T: Equatable>(_ a: [T], _ b: [T]) -> [DiffOp<T>] {
        let m = a.count, n = b.count
        if m == 0 { return b.map { .insert($0) } }
        if n == 0 { return a.map { .delete($0) } }
        // Guard very large inputs against O(m*n) memory blowup.
        if m * n > 250_000 {
            return a.map { .delete($0) } + b.map { .insert($0) }
        }
        var dp = Array(repeating: Array(repeating: 0, count: n + 1), count: m + 1)
        for i in stride(from: m - 1, through: 0, by: -1) {
            for j in stride(from: n - 1, through: 0, by: -1) {
                if a[i] == b[j] {
                    dp[i][j] = dp[i + 1][j + 1] + 1
                } else {
                    dp[i][j] = max(dp[i + 1][j], dp[i][j + 1])
                }
            }
        }
        var ops: [DiffOp<T>] = []
        var i = 0, j = 0
        while i < m && j < n {
            if a[i] == b[j] {
                ops.append(.equal(a[i])); i += 1; j += 1
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                ops.append(.delete(a[i])); i += 1
            } else {
                ops.append(.insert(b[j])); j += 1
            }
        }
        while i < m { ops.append(.delete(a[i])); i += 1 }
        while j < n { ops.append(.insert(b[j])); j += 1 }
        return ops
    }

    private static func tokenizeWords(_ text: String) -> [String] {
        var tokens: [String] = []
        var current = ""
        var inWhitespace = false
        for ch in text {
            let ws = ch.isWhitespace
            if !current.isEmpty && ws != inWhitespace {
                tokens.append(current)
                current = ""
            }
            current.append(ch)
            inWhitespace = ws
        }
        if !current.isEmpty { tokens.append(current) }
        return tokens
    }

    private static func appendSpan(_ spans: inout [ChatDiffWordSpan], text: String, changed: Bool) {
        if let last = spans.last, last.changed == changed {
            spans[spans.count - 1].text += text
        } else {
            spans.append(ChatDiffWordSpan(text: text, changed: changed))
        }
    }
}

// MARK: - Compare / Weighted Decision Matrix (LAZYAGENTS-319)

public struct ChatCompareMatrixOption: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var subtitle: String?
    public var recommended: Bool

    public init(id: String, name: String, subtitle: String? = nil, recommended: Bool = false) {
        self.id = id
        self.name = name
        self.subtitle = subtitle
        self.recommended = recommended
    }
}

public struct ChatCompareCriterion: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var name: String
    public var weight: Double?
    public var dealbreaker: Bool
    public var winner: String?
    public var values: [String: String]
    public var scores: [String: Double]

    public init(
        id: Int,
        name: String,
        weight: Double? = nil,
        dealbreaker: Bool = false,
        winner: String? = nil,
        values: [String: String] = [:],
        scores: [String: Double] = [:]
    ) {
        self.id = id
        self.name = name
        self.weight = weight
        self.dealbreaker = dealbreaker
        self.winner = winner
        self.values = values
        self.scores = scores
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
        RustRichBlock.parse({ try parseRbCompare(source: code) }, map: { spec in
            ChatCompareSpec(
                title: spec.title,
                subtitle: spec.subtitle,
                options: spec.options.map {
                    ChatCompareMatrixOption(id: $0.id, name: $0.name, subtitle: $0.subtitle, recommended: $0.recommended)
                },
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
        })
    }
}
