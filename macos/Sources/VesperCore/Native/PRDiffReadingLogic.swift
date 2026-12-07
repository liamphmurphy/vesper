import Foundation
import VesperClient

/// What the PR Workbench's focus reader needs to make a diff easy to read: which words
/// changed inside a replaced line, before/after rows for the split view, the change blocks
/// J/K step through, how many unchanged lines sit between hunks, and where margin notes go.
public enum PRDiffReadingLogic: Sendable {
    // MARK: - Wire Types

    private struct ChangedRangesReq: Encodable {
        let old: String
        let new: String
    }

    private struct ChangedRangesResp: Decodable {
        let old: [[Int]]
        let new: [[Int]]
    }

    private struct DiffRowWire: Encodable {
        let id: Int
        let kind: String
        let text: String
        let oldLine: Int?
        let newLine: Int?
    }

    private struct DiffRowsReq: Encodable {
        let rows: [DiffRowWire]
    }

    private struct PairsResp: Decodable {
        let pairs: [[Int]]
    }

    private struct RowWordChangesWire: Decodable {
        let rowId: Int
        let ranges: [[Int]]
    }

    private struct WordChangesResp: Decodable {
        let changes: [RowWordChangesWire]
    }

    private struct SplitRowsReq: Encodable {
        let rowKinds: [String]
    }

    private struct SplitRowWire: Decodable {
        let leftIndex: Int?
        let rightIndex: Int?
    }

    private struct SplitRowsResp: Decodable {
        let rows: [SplitRowWire]
    }

    private struct DiffHunkWire: Encodable {
        let id: Int
        let newStart: Int
        let rows: [DiffRowWire]
    }

    private struct HunksReq: Encodable {
        let hunks: [DiffHunkWire]
    }

    private struct ChangeStopWire: Decodable {
        let hunkId: Int
        let rowId: Int
        let line: Int
        let side: String
    }

    private struct ChangeStopsResp: Decodable {
        let stops: [ChangeStopWire]
    }

    private struct StepReq: Encodable {
        let current: Int?
        let step: Int
        let count: Int
    }

    private struct OptIntResp: Decodable {
        let value: Int?
    }

    private struct AdjacentPathReq: Encodable {
        let paths: [String]
        let current: String?
        let step: Int
    }

    private struct GuideFileWire: Encodable {
        let path: String
        let category: String
        let view: String
    }

    private struct StartingPathReq: Encodable {
        let order: [String]
        let guideFiles: [GuideFileWire]?
    }

    private struct NextUnreadPathReq: Encodable {
        let order: [String]
        let after: String
        let guideFiles: [GuideFileWire]?
    }

    private struct OptStringResp: Decodable {
        let value: String?
    }

    private struct ValueReq: Encodable {
        let value: String
    }

    private struct StringResp: Decodable {
        let value: String
    }

    private struct HiddenLinesResp: Decodable {
        let entries: [[Int]]
    }

    private struct NotesFitReq: Encodable {
        let width: Double
        let split: Bool
    }

    private struct BoolResp: Decodable {
        let value: Bool
    }

    private struct AnchorKeyReq: Encodable {
        let side: String
        let line: Int
    }

    private struct StackNotesReq: Encodable {
        let desired: [Double?]
        let heights: [Double]
        let spacing: Double
    }

    private struct TopsResp: Decodable {
        let tops: [Double]
    }

    private static func wireRow(_ row: RunFilesLogic.DiffRow) -> DiffRowWire {
        DiffRowWire(id: row.id, kind: row.kind.rawValue, text: row.text, oldLine: row.oldLine, newLine: row.newLine)
    }

    private static func wireHunk(_ hunk: RunFilesLogic.DiffHunk) -> DiffHunkWire {
        DiffHunkWire(id: hunk.id, newStart: hunk.newStart, rows: hunk.rows.map(wireRow))
    }

    private static func toRanges(_ raw: [[Int]]) -> [Range<Int>] {
        raw.compactMap { pair in
            guard pair.count == 2, pair[0] <= pair[1] else { return nil }
            return pair[0]..<pair[1]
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
        let json = enPrCall(op: "diff.changed_ranges", inputJson: RustBridge.encode(ChangedRangesReq(old: old, new: new)))
        guard let resp = RustBridge.decode(ChangedRangesResp.self, from: json) else {
            return ChangedRanges()
        }
        return ChangedRanges(old: toRanges(resp.old), new: toRanges(resp.new))
    }

    /// Pairs each removed row with the added row that replaced it, by position within a
    /// block of removals followed by additions. Keys and values are row ids.
    public static func replacementPairs(_ rows: [RunFilesLogic.DiffRow]) -> [Int: Int] {
        let json = enPrCall(op: "diff.replacement_pairs", inputJson: RustBridge.encode(DiffRowsReq(rows: rows.map(wireRow))))
        guard let pairs = RustBridge.decode(PairsResp.self, from: json)?.pairs else {
            return [:]
        }
        var out: [Int: Int] = [:]
        for pair in pairs where pair.count == 2 {
            out[pair[0]] = pair[1]
        }
        return out
    }

    /// Word-level changes for every replaced row in a hunk, keyed by row id.
    public static func wordChanges(_ rows: [RunFilesLogic.DiffRow]) -> [Int: [Range<Int>]] {
        let json = enPrCall(op: "diff.word_changes", inputJson: RustBridge.encode(DiffRowsReq(rows: rows.map(wireRow))))
        guard let changes = RustBridge.decode(WordChangesResp.self, from: json)?.changes else {
            return [:]
        }
        var out: [Int: [Range<Int>]] = [:]
        for item in changes {
            let ranges = toRanges(item.ranges)
            if !ranges.isEmpty {
                out[item.rowId] = ranges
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
        let req = SplitRowsReq(rowKinds: rows.map(\.kind.rawValue))
        let json = enPrCall(op: "diff.split_rows", inputJson: RustBridge.encode(req))
        guard let items = RustBridge.decode(SplitRowsResp.self, from: json)?.rows else {
            return []
        }
        return items.map { item in
            SplitRow(
                left: item.leftIndex.flatMap { $0 < rows.count ? rows[$0] : nil },
                right: item.rightIndex.flatMap { $0 < rows.count ? rows[$0] : nil }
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
        let json = enPrCall(op: "diff.change_stops", inputJson: RustBridge.encode(HunksReq(hunks: hunks.map(wireHunk))))
        guard let stops = RustBridge.decode(ChangeStopsResp.self, from: json)?.stops else {
            return []
        }
        return stops.map { ChangeStop(hunkId: $0.hunkId, rowId: $0.rowId, line: $0.line, side: $0.side) }
    }

    /// The index `step` places from `current` (clamped), or the first/last when nothing is current.
    public static func step(from current: Int?, by step: Int, count: Int) -> Int? {
        let json = enPrCall(op: "diff.step", inputJson: RustBridge.encode(StepReq(current: current, step: step, count: count)))
        return RustBridge.decode(OptIntResp.self, from: json)?.value
    }

    /// The path `step` files away from `current` in `paths` (the reading order), or nil at either end.
    public static func adjacentPath(_ paths: [String], current: String?, step: Int) -> String? {
        let json = enPrCall(op: "diff.adjacent_path", inputJson: RustBridge.encode(AdjacentPathReq(paths: paths, current: current, step: step)))
        return RustBridge.decode(OptStringResp.self, from: json)?.value
    }

    /// The file the focus reader opens on: the first in reading order that still needs
    /// reading (not viewed, not a lockfile or other mechanical change), else the first file.
    public static func startingPath(_ order: [String], guide: PRReviewGuide?) -> String? {
        let req = StartingPathReq(
            order: order,
            guideFiles: guide?.files.map { GuideFileWire(path: $0.path, category: $0.category, view: $0.view) }
        )
        let json = enPrCall(op: "diff.starting_path", inputJson: RustBridge.encode(req))
        return RustBridge.decode(OptStringResp.self, from: json)?.value
    }

    /// Where marking `path` viewed takes the reader: the next file after it in reading order
    /// that still needs reading, or nil when everything after it is done.
    public static func nextUnreadPath(_ order: [String], after path: String, guide: PRReviewGuide?) -> String? {
        let req = NextUnreadPathReq(
            order: order,
            after: path,
            guideFiles: guide?.files.map { GuideFileWire(path: $0.path, category: $0.category, view: $0.view) }
        )
        let json = enPrCall(op: "diff.next_unread_path", inputJson: RustBridge.encode(req))
        return RustBridge.decode(OptStringResp.self, from: json)?.value
    }

    // MARK: - Hunks

    /// The enclosing function or type GitHub prints after a hunk header's second `@@`.
    public static func hunkContext(_ header: String) -> String {
        let json = enPrCall(op: "diff.hunk_context", inputJson: RustBridge.encode(ValueReq(value: header)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? ""
    }

    /// Unchanged lines the diff leaves out above each hunk, by hunk id: before the first hunk,
    /// the lines from the top of the file; before the others, the gap after the previous hunk.
    public static func hiddenLinesBefore(_ hunks: [RunFilesLogic.DiffHunk]) -> [Int: Int] {
        let json = enPrCall(op: "diff.hidden_lines_before", inputJson: RustBridge.encode(HunksReq(hunks: hunks.map(wireHunk))))
        guard let entries = RustBridge.decode(HiddenLinesResp.self, from: json)?.entries else {
            return [:]
        }
        var out: [Int: Int] = [:]
        for entry in entries where entry.count == 2 {
            out[entry[0]] = entry[1]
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
        let json = enPrCall(op: "diff.notes_fit_in_margin", inputJson: RustBridge.encode(NotesFitReq(width: width, split: split)))
        return RustBridge.decode(BoolResp.self, from: json)?.value ?? false
    }

    /// The key a diff row reports its position under, and a margin note looks it up by.
    public static func anchorKey(side: String, line: Int) -> String {
        let json = enPrCall(op: "diff.anchor_key", inputJson: RustBridge.encode(AnchorKeyReq(side: side, line: line)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "RIGHT:\(line)"
    }

    /// Tops for margin notes: each as close to its line as it can be without overlapping the
    /// note above it. A note whose line isn't on screen yet (`nil`) follows the one before it.
    public static func stackNotes(desired: [Double?], heights: [Double], spacing: Double) -> [Double] {
        let req = StackNotesReq(desired: desired, heights: heights, spacing: spacing)
        let json = enPrCall(op: "diff.stack_notes", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TopsResp.self, from: json)?.tops ?? []
    }
}
