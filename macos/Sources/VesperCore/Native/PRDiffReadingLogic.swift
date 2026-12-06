import Foundation

/// What the PR Workbench's focus reader needs to make a diff easy to read: which words
/// changed inside a replaced line, before/after rows for the split view, the change blocks
/// J/K step through, how many unchanged lines sit between hunks, and where margin notes go.
public enum PRDiffReadingLogic: Sendable {
    // MARK: - Word-level changes

    /// Character offsets (in `Character`s) of the parts of a replaced line that changed.
    public struct ChangedRanges: Sendable, Equatable {
        public var old: [Range<Int>]
        public var new: [Range<Int>]

        public init(old: [Range<Int>] = [], new: [Range<Int>] = []) {
            self.old = old
            self.new = new
        }

        public var isEmpty: Bool { old.isEmpty && new.isEmpty }
    }

    /// Past this many token comparisons a line pair is too long to diff word by word:
    /// the lines keep their whole-line colour and nothing inside them is marked.
    static let maxTokenComparisons = 40_000

    /// Above this share of a line changing, marking words is noise: the reader is better
    /// served by the whole-line colour alone.
    static let maxChangedShare = 0.6

    /// The words that differ between a removed line and the line that replaced it.
    /// Empty when the lines are identical, too long to compare, or mostly rewritten.
    public static func changedRanges(old: String, new: String) -> ChangedRanges {
        guard old != new else { return ChangedRanges() }
        let a = tokenize(old)
        let b = tokenize(new)
        guard !a.isEmpty, !b.isEmpty, a.count * b.count <= maxTokenComparisons else { return ChangedRanges() }

        // Longest common subsequence of tokens, then walk it to find the unmatched tokens.
        var lcs = Array(repeating: Array(repeating: 0, count: b.count + 1), count: a.count + 1)
        for i in stride(from: a.count - 1, through: 0, by: -1) {
            for j in stride(from: b.count - 1, through: 0, by: -1) {
                lcs[i][j] = a[i].text == b[j].text ? lcs[i + 1][j + 1] + 1 : max(lcs[i + 1][j], lcs[i][j + 1])
            }
        }
        var oldChanged: [Range<Int>] = []
        var newChanged: [Range<Int>] = []
        var i = 0
        var j = 0
        while i < a.count || j < b.count {
            if i < a.count, j < b.count, a[i].text == b[j].text {
                i += 1
                j += 1
            } else if j < b.count, i == a.count || lcs[i][j + 1] >= lcs[i + 1][j] {
                append(b[j].range, to: &newChanged)
                j += 1
            } else {
                append(a[i].range, to: &oldChanged)
                i += 1
            }
        }

        let oldShare = Double(oldChanged.reduce(0) { $0 + $1.count }) / Double(max(old.count, 1))
        let newShare = Double(newChanged.reduce(0) { $0 + $1.count }) / Double(max(new.count, 1))
        if oldShare > maxChangedShare && newShare > maxChangedShare { return ChangedRanges() }
        return ChangedRanges(old: trimWhitespace(oldChanged, in: old), new: trimWhitespace(newChanged, in: new))
    }

    struct Token: Equatable {
        var text: Substring
        var range: Range<Int>
    }

    /// Splits a line into identifier/number runs, whitespace runs and single punctuation
    /// characters, so `v.Path)` and `v.Path, sha)` differ by `, sha` rather than the whole word.
    static func tokenize(_ line: String) -> [Token] {
        enum Kind { case word, space, punct }
        func kind(_ c: Character) -> Kind {
            if c.isLetter || c.isNumber || c == "_" { return .word }
            if c.isWhitespace { return .space }
            return .punct
        }

        var tokens: [Token] = []
        var start = line.startIndex
        var offset = 0
        var startOffset = 0
        var current: Kind?
        var index = line.startIndex
        while index < line.endIndex {
            let k = kind(line[index])
            if let current, current == k, k != .punct {
                // Extend the run.
            } else {
                if current != nil {
                    tokens.append(Token(text: line[start..<index], range: startOffset..<offset))
                }
                start = index
                startOffset = offset
                current = k
            }
            index = line.index(after: index)
            offset += 1
        }
        if current != nil {
            tokens.append(Token(text: line[start..<line.endIndex], range: startOffset..<offset))
        }
        return tokens
    }

    private static func append(_ range: Range<Int>, to ranges: inout [Range<Int>]) {
        if let last = ranges.last, last.upperBound == range.lowerBound {
            ranges[ranges.count - 1] = last.lowerBound..<range.upperBound
        } else {
            ranges.append(range)
        }
    }

    /// Drops whitespace at either end of a changed range: marking indentation reads as noise.
    private static func trimWhitespace(_ ranges: [Range<Int>], in line: String) -> [Range<Int>] {
        let chars = Array(line)
        return ranges.compactMap { range in
            var lower = range.lowerBound
            var upper = range.upperBound
            while lower < upper, chars[lower].isWhitespace { lower += 1 }
            while upper > lower, chars[upper - 1].isWhitespace { upper -= 1 }
            return lower < upper ? lower..<upper : nil
        }
    }

    /// Pairs each removed row with the added row that replaced it, by position within a
    /// block of removals followed by additions. Keys and values are row ids.
    public static func replacementPairs(_ rows: [RunFilesLogic.DiffRow]) -> [Int: Int] {
        var pairs: [Int: Int] = [:]
        var index = 0
        while index < rows.count {
            guard rows[index].kind == .deletion else {
                index += 1
                continue
            }
            var deletions: [RunFilesLogic.DiffRow] = []
            while index < rows.count, rows[index].kind == .deletion {
                deletions.append(rows[index])
                index += 1
            }
            var additions: [RunFilesLogic.DiffRow] = []
            while index < rows.count, rows[index].kind == .addition {
                additions.append(rows[index])
                index += 1
            }
            for (deletion, addition) in zip(deletions, additions) {
                pairs[deletion.id] = addition.id
            }
        }
        return pairs
    }

    /// Word-level changes for every replaced row in a hunk, keyed by row id.
    public static func wordChanges(_ rows: [RunFilesLogic.DiffRow]) -> [Int: [Range<Int>]] {
        let byId = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })
        var out: [Int: [Range<Int>]] = [:]
        for (deletionId, additionId) in replacementPairs(rows) {
            guard let deletion = byId[deletionId], let addition = byId[additionId] else { continue }
            let ranges = changedRanges(old: deletion.text, new: addition.text)
            if !ranges.old.isEmpty { out[deletionId] = ranges.old }
            if !ranges.new.isEmpty { out[additionId] = ranges.new }
        }
        return out
    }

    // MARK: - Split view

    /// One line of a before/after split view. Either side is empty where a line was only
    /// added or only removed.
    public struct SplitRow: Sendable, Equatable, Identifiable {
        public var left: RunFilesLogic.DiffRow?
        public var right: RunFilesLogic.DiffRow?

        public init(left: RunFilesLogic.DiffRow?, right: RunFilesLogic.DiffRow?) {
            self.left = left
            self.right = right
        }

        public var id: String { "\(left?.id ?? -1):\(right?.id ?? -1)" }
    }

    /// Lays a hunk's rows out side by side: context on both sides, and each block of
    /// removals beside the additions that follow it, padded with empty cells.
    public static func splitRows(_ rows: [RunFilesLogic.DiffRow]) -> [SplitRow] {
        var out: [SplitRow] = []
        var index = 0
        while index < rows.count {
            let row = rows[index]
            switch row.kind {
            case .context:
                out.append(SplitRow(left: row, right: row))
                index += 1
            case .deletion, .addition:
                var deletions: [RunFilesLogic.DiffRow] = []
                var additions: [RunFilesLogic.DiffRow] = []
                while index < rows.count, rows[index].kind == .deletion {
                    deletions.append(rows[index])
                    index += 1
                }
                while index < rows.count, rows[index].kind == .addition {
                    additions.append(rows[index])
                    index += 1
                }
                for k in 0..<max(deletions.count, additions.count) {
                    out.append(SplitRow(
                        left: k < deletions.count ? deletions[k] : nil,
                        right: k < additions.count ? additions[k] : nil
                    ))
                }
            case .hunk, .meta:
                index += 1
            }
        }
        return out
    }

    // MARK: - Change navigation

    /// Where a block of changed lines starts, for J/K stepping.
    public struct ChangeStop: Sendable, Equatable {
        public var hunkId: Int
        public var rowId: Int
        /// The line a comment or scroll target uses: the new line, or the old one for a pure removal.
        public var line: Int
        /// "RIGHT" for an addition, "LEFT" for a removal.
        public var side: String

        public init(hunkId: Int, rowId: Int, line: Int, side: String) {
            self.hunkId = hunkId
            self.rowId = rowId
            self.line = line
            self.side = side
        }

        public var anchorKey: String { PRDiffReadingLogic.anchorKey(side: side, line: line) }
    }

    /// The first row of every contiguous run of added or removed lines, in file order.
    public static func changeStops(_ hunks: [RunFilesLogic.DiffHunk]) -> [ChangeStop] {
        var stops: [ChangeStop] = []
        for hunk in hunks {
            var inChange = false
            for row in hunk.rows {
                let isChange = row.kind == .addition || row.kind == .deletion
                if isChange && !inChange {
                    let side = row.kind == .deletion ? "LEFT" : "RIGHT"
                    let line = (side == "LEFT" ? row.oldLine : row.newLine) ?? 0
                    stops.append(ChangeStop(hunkId: hunk.id, rowId: row.id, line: line, side: side))
                }
                inChange = isChange
            }
        }
        return stops
    }

    /// The index `step` places from `current` (clamped), or the first/last when nothing is current.
    public static func step(from current: Int?, by step: Int, count: Int) -> Int? {
        guard count > 0 else { return nil }
        guard let current else { return step >= 0 ? 0 : count - 1 }
        return min(max(current + step, 0), count - 1)
    }

    /// The path `step` files away from `current` in `paths` (the reading order), or nil at either end.
    public static func adjacentPath(_ paths: [String], current: String?, step: Int) -> String? {
        guard !paths.isEmpty else { return nil }
        guard let current, let index = paths.firstIndex(of: current) else { return paths.first }
        let next = index + step
        return paths.indices.contains(next) ? paths[next] : nil
    }

    /// The file the focus reader opens on: the first in reading order that still needs
    /// reading (not viewed, not a lockfile or other mechanical change), else the first file.
    public static func startingPath(_ order: [String], guide: PRReviewGuide?) -> String? {
        order.first { !PRGuideLogic.startsFolded(PRGuideLogic.file($0, in: guide)) } ?? order.first
    }

    /// Where marking `path` viewed takes the reader: the next file after it in reading order
    /// that still needs reading, or nil when everything after it is done.
    public static func nextUnreadPath(_ order: [String], after path: String, guide: PRReviewGuide?) -> String? {
        guard let index = order.firstIndex(of: path) else { return nil }
        return order[(index + 1)...].first { !PRGuideLogic.startsFolded(PRGuideLogic.file($0, in: guide)) }
    }

    // MARK: - Hunks

    /// The enclosing function or type GitHub prints after a hunk header's second `@@`.
    public static func hunkContext(_ header: String) -> String {
        let parts = header.components(separatedBy: "@@")
        guard parts.count >= 3 else { return "" }
        return parts[2...].joined(separator: "@@").trimmingCharacters(in: .whitespaces)
    }

    /// Unchanged lines the diff leaves out above each hunk, by hunk id: before the first hunk,
    /// the lines from the top of the file; before the others, the gap after the previous hunk.
    public static func hiddenLinesBefore(_ hunks: [RunFilesLogic.DiffHunk]) -> [Int: Int] {
        var out: [Int: Int] = [:]
        var nextNewLine = 1
        for hunk in hunks {
            out[hunk.id] = max(0, hunk.newStart - nextNewLine)
            let newLines = hunk.rows.filter { $0.kind == .context || $0.kind == .addition }.count
            nextNewLine = hunk.newStart + newLines
        }
        return out
    }

    // MARK: - Margin notes

    /// Width of the notes lane beside the diff.
    public static let notesLaneWidth = 300.0

    /// Whether notes get their own lane beside the diff at this width, leaving the code
    /// room to read: 680pt for one unified column, 1000pt for two split ones. Narrower
    /// than that, notes go inline under their lines.
    public static func notesFitInMargin(width: Double, split: Bool) -> Bool {
        width - notesLaneWidth >= (split ? 1000 : 680)
    }

    /// The key a diff row reports its position under, and a margin note looks it up by.
    public static func anchorKey(side: String, line: Int) -> String {
        "\(side.isEmpty ? "RIGHT" : side.uppercased()):\(line)"
    }

    /// Tops for margin notes: each as close to its line as it can be without overlapping the
    /// note above it. A note whose line isn't on screen yet (`nil`) follows the one before it.
    public static func stackNotes(desired: [Double?], heights: [Double], spacing: Double) -> [Double] {
        var tops: [Double] = []
        var floor = 0.0
        for (index, height) in heights.enumerated() {
            let want = index < desired.count ? desired[index] : nil
            let top = max(want ?? floor, floor)
            tops.append(top)
            floor = top + height + spacing
        }
        return tops
    }
}
