import Foundation
import VesperClient

/// What the PR Workbench's focus reader needs to make a diff easy to read: which words
/// changed inside a replaced line, before/after rows for the split view, the change blocks
/// J/K step through, how many unchanged lines sit between hunks, and where margin notes go.
public enum PRDiffReadingLogic: Sendable {
    private static func rustRow(_ row: RunFilesLogic.DiffRow) -> EnPrDiffRow {
        EnPrDiffRow(
            id: Int64(row.id),
            kind: row.kind.rawValue,
            text: row.text,
            oldLine: row.oldLine.map(Int64.init),
            newLine: row.newLine.map(Int64.init)
        )
    }

    private static func rustHunk(_ hunk: RunFilesLogic.DiffHunk) -> EnPrDiffHunk {
        EnPrDiffHunk(
            id: Int64(hunk.id),
            oldStart: Int64(hunk.oldStart),
            newStart: Int64(hunk.newStart),
            rows: hunk.rows.map(rustRow)
        )
    }

    private static func swiftRow(_ row: EnPrDiffRow) -> RunFilesLogic.DiffRow {
        RunFilesLogic.DiffRow(
            id: Int(row.id),
            kind: RunFilesLogic.DiffRowKind(rawValue: row.kind) ?? .context,
            text: row.text,
            oldLine: row.oldLine.map(Int.init),
            newLine: row.newLine.map(Int.init)
        )
    }

    private static func toRanges(_ raw: [EnPrIntRange]) -> [Range<Int>] {
        raw.compactMap { pair in
            let lo = Int(pair.start)
            let hi = Int(pair.end)
            return lo <= hi ? lo..<hi : nil
        }
    }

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
        let out = enPrDiffChangedRanges(old: old, new: new)
        return ChangedRanges(old: toRanges(out.old), new: toRanges(out.new))
    }

    /// Pairs each removed row with the added row that replaced it, by position within a
    /// block of removals followed by additions. Keys and values are row ids.
    public static func replacementPairs(_ rows: [RunFilesLogic.DiffRow]) -> [Int: Int] {
        var out: [Int: Int] = [:]
        for pair in enPrDiffReplacementPairs(rows: rows.map(rustRow)) {
            out[Int(pair.first)] = Int(pair.second)
        }
        return out
    }

    /// Word-level changes for every replaced row in a hunk, keyed by row id.
    public static func wordChanges(_ rows: [RunFilesLogic.DiffRow]) -> [Int: [Range<Int>]] {
        var out: [Int: [Range<Int>]] = [:]
        for item in enPrDiffWordChanges(rows: rows.map(rustRow)) {
            let ranges = toRanges(item.ranges)
            if !ranges.isEmpty {
                out[Int(item.rowId)] = ranges
            }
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
        enPrDiffSplitRows(rowKinds: rows.map(\.kind.rawValue)).map { item in
            SplitRow(
                left: item.leftIndex.flatMap { idx in
                    let i = Int(idx)
                    return i >= 0 && i < rows.count ? rows[i] : nil
                },
                right: item.rightIndex.flatMap { idx in
                    let i = Int(idx)
                    return i >= 0 && i < rows.count ? rows[i] : nil
                }
            )
        }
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
        enPrDiffChangeStops(hunks: hunks.map(rustHunk)).map {
            ChangeStop(hunkId: Int($0.hunkId), rowId: Int($0.rowId), line: Int($0.line), side: $0.side)
        }
    }

    /// The index `step` places from `current` (clamped), or the first/last when nothing is current.
    public static func step(from current: Int?, by step: Int, count: Int) -> Int? {
        enPrDiffStep(current: current.map(Int64.init), by: Int64(step), count: Int64(count)).map(Int.init)
    }

    /// The path `step` files away from `current` in `paths` (the reading order), or nil at either end.
    public static func adjacentPath(_ paths: [String], current: String?, step: Int) -> String? {
        enPrDiffAdjacentPath(paths: paths, current: current, by: Int64(step))
    }

    /// The file the focus reader opens on: the first in reading order that still needs
    /// reading (not viewed, not a lockfile or other mechanical change), else the first file.
    public static func startingPath(_ order: [String], guide: PRReviewGuide?) -> String? {
        enPrDiffStartingPath(
            order: order,
            guideFiles: guide?.files.map { EnPrGuideFile(path: $0.path, category: $0.category, view: $0.view) }
        )
    }

    /// Where marking `path` viewed takes the reader: the next file after it in reading order
    /// that still needs reading, or nil when everything after it is done.
    public static func nextUnreadPath(_ order: [String], after path: String, guide: PRReviewGuide?) -> String? {
        enPrDiffNextUnreadPath(
            order: order,
            after: path,
            guideFiles: guide?.files.map { EnPrGuideFile(path: $0.path, category: $0.category, view: $0.view) }
        )
    }

    // MARK: - Hunks

    /// The enclosing function or type GitHub prints after a hunk header's second `@@`.
    public static func hunkContext(_ header: String) -> String {
        enPrDiffHunkContext(header: header)
    }

    /// Unchanged lines the diff leaves out above each hunk, by hunk id: before the first hunk,
    /// the lines from the top of the file; before the others, the gap after the previous hunk.
    public static func hiddenLinesBefore(_ hunks: [RunFilesLogic.DiffHunk]) -> [Int: Int] {
        var out: [Int: Int] = [:]
        for entry in enPrDiffHiddenLinesBefore(hunks: hunks.map(rustHunk)) {
            out[Int(entry.first)] = Int(entry.second)
        }
        return out
    }

    /// Default number of unchanged lines revealed per incremental gap expansion click.
    public static let defaultGapExpandStep = 20

    /// Synthetic hunk ID representing the trailing unchanged-line gap after the last hunk.
    public static let trailingGapHunkId = -1

    public typealias Gap = EnPrDiffGap
    public typealias GapExpansion = EnPrGapExpansion

    public enum GapExpandDirection: String, Sendable {
        case up
        case down
        case all
    }

    public struct ExpandedGapRows: Sendable, Equatable {
        public var topRows: [RunFilesLogic.DiffRow]
        public var bottomRows: [RunFilesLogic.DiffRow]
        public var remaining: Int

        public init(
            topRows: [RunFilesLogic.DiffRow] = [],
            bottomRows: [RunFilesLogic.DiffRow] = [],
            remaining: Int = 0
        ) {
            self.topRows = topRows
            self.bottomRows = bottomRows
            self.remaining = remaining
        }
    }

    /// Computes every hidden unchanged-line gap in `hunks`, plus a trailing gap after the
    /// last hunk when `totalNewLines` is known and extends past it.
    public static func diffGaps(_ hunks: [RunFilesLogic.DiffHunk], totalNewLines: Int? = nil) -> [Gap] {
        enPrDiffGaps(hunks: hunks.map(rustHunk), totalNewLines: totalNewLines.map(Int64.init))
    }

    /// Advances a gap's expansion state without overlapping top and bottom slices.
    public static func expandGap(
        _ gap: Gap,
        current: GapExpansion = GapExpansion(top: 0, bottom: 0),
        direction: GapExpandDirection,
        step: Int = defaultGapExpandStep
    ) -> GapExpansion {
        enPrDiffExpandGap(gap: gap, current: current, direction: direction.rawValue, step: Int64(step))
    }

    /// Unchanged lines still hidden inside `gap` under `expansion`.
    public static func gapRemaining(_ gap: Gap, expansion: GapExpansion) -> Int {
        Int(enPrDiffGapRemaining(gap: gap, expansion: expansion))
    }

    /// Builds synthetic `.context` diff rows for the expanded top and bottom slices of `gap`.
    public static func gapExpandedRows(
        _ gap: Gap,
        expansion: GapExpansion,
        fileLines: [String]
    ) -> ExpandedGapRows {
        let out = enPrDiffGapExpandedRows(gap: gap, expansion: expansion, fileLines: fileLines)
        return ExpandedGapRows(
            topRows: out.topRows.map(swiftRow),
            bottomRows: out.bottomRows.map(swiftRow),
            remaining: Int(out.remaining)
        )
    }

    // MARK: - Margin notes

    /// Width of the notes lane beside the diff.
    public static let notesLaneWidth = 300.0

    /// Whether notes get their own lane beside the diff at this width, leaving the code
    /// room to read: 680pt for one unified column, 1000pt for two split ones. Narrower
    /// than that, notes go inline under their lines.
    public static func notesFitInMargin(width: Double, split: Bool) -> Bool {
        enPrDiffNotesFitInMargin(width: width, split: split)
    }

    /// The key a diff row reports its position under, and a margin note looks it up by.
    public static func anchorKey(side: String, line: Int) -> String {
        enPrDiffAnchorKey(side: side, line: Int64(line))
    }

    /// Tops for margin notes: each as close to its line as it can be without overlapping the
    /// note above it. A note whose line isn't on screen yet (`nil`) follows the one before it.
    public static func stackNotes(desired: [Double?], heights: [Double], spacing: Double) -> [Double] {
        enPrDiffStackNotes(desired: desired, heights: heights, spacing: spacing)
    }
}
