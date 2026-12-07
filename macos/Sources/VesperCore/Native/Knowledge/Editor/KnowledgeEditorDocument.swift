import Foundation
import VesperClient

// MARK: - Document Segments

/// A contiguous prose slice between embedded tables.
public typealias KnowledgeProseSegment = KeProseSegment
extension KeProseSegment: Identifiable {}

/// Either a prose slice, an embedded GFM pipe table, or a fenced rich block.
public enum KnowledgeDocumentSegment: Sendable, Equatable, Hashable, Identifiable {
    case prose(KnowledgeProseSegment)
    case table(MarkdownTableModel)
    case richBlock(KnowledgeRichBlockModel)

    public var id: String {
        switch self {
        case .prose(let p): return p.id
        case .table(let t): return t.id
        case .richBlock(let b): return b.id
        }
    }

    public var serializedText: String {
        switch self {
        case .prose(let p): return p.text
        case .table(let t): return t.serialize()
        case .richBlock(let b): return b.serialize()
        }
    }

    public var isTable: Bool {
        if case .table = self { return true }
        return false
    }

    public var isRichBlock: Bool {
        if case .richBlock = self { return true }
        return false
    }
}

// MARK: - Unified Position, Selection & Find Match

/// A unified caret position across prose segments, embedded table cells, and rich block sources.
public enum DocumentPosition: Sendable, Equatable, Hashable, Comparable {
    /// UTF-16 offset within `segments[segmentIndex]` (a prose segment).
    case prose(segmentIndex: Int, utf16Offset: Int)
    /// UTF-16 offset within cell `(row, column)` of `segments[segmentIndex]` (a table segment).
    /// `row == 0` is the header row; `row >= 1` are body rows.
    case tableCell(segmentIndex: Int, row: Int, column: Int, utf16Offset: Int)
    /// UTF-16 offset within the editable body of `segments[segmentIndex]` (a rich block segment).
    case richBlock(segmentIndex: Int, utf16Offset: Int)

    public var segmentIndex: Int {
        switch self {
        case .prose(let seg, _): return seg
        case .tableCell(let seg, _, _, _): return seg
        case .richBlock(let seg, _): return seg
        }
    }

    public var isInTable: Bool {
        if case .tableCell = self { return true }
        return false
    }

    public var isInRichBlock: Bool {
        if case .richBlock = self { return true }
        return false
    }

    public static func < (lhs: DocumentPosition, rhs: DocumentPosition) -> Bool {
        if lhs.segmentIndex != rhs.segmentIndex {
            return lhs.segmentIndex < rhs.segmentIndex
        }
        switch (lhs, rhs) {
        case (.prose(_, let lOff), .prose(_, let rOff)):
            return lOff < rOff
        case (.tableCell(_, let lRow, let lCol, let lOff), .tableCell(_, let rRow, let rCol, let rOff)):
            if lRow != rRow { return lRow < rRow }
            if lCol != rCol { return lCol < rCol }
            return lOff < rOff
        case (.richBlock(_, let lOff), .richBlock(_, let rOff)):
            return lOff < rOff
        case (.prose, _):
            return true
        case (_, .prose):
            return false
        case (.tableCell, .richBlock):
            return true
        case (.richBlock, .tableCell):
            return false
        }
    }
}

/// A unified selection that may stay in prose, stay in a table, or span across prose and tables.
public struct DocumentSelection: Sendable, Equatable, Hashable {
    public var anchor: DocumentPosition
    public var focus: DocumentPosition

    public init(anchor: DocumentPosition, focus: DocumentPosition) {
        self.anchor = anchor
        self.focus = focus
    }

    public init(collapsedAt position: DocumentPosition) {
        self.anchor = position
        self.focus = position
    }

    public var start: DocumentPosition { min(anchor, focus) }
    public var end: DocumentPosition { max(anchor, focus) }
    public var isCollapsed: Bool { anchor == focus }

    /// `true` when the selection crosses between at least one prose segment and at least one table segment.
    public var spansProseAndTable: Bool {
        guard !isCollapsed else { return false }
        if start.isInTable != end.isInTable { return true }
        return start.segmentIndex != end.segmentIndex
    }
}

/// A single `⌘F` find match located in prose, a table cell, or a rich block, ordered in document order.
public struct DocumentFindMatch: Sendable, Equatable, Hashable {
    public let position: DocumentPosition
    /// UTF-16 range of the match within that prose segment, table cell, or rich block body.
    public let range: NSRange
    public let matchedText: String
    public let isInTable: Bool

    public var isInRichBlock: Bool { position.isInRichBlock }

    public init(position: DocumentPosition, range: NSRange, matchedText: String, isInTable: Bool) {
        self.position = position
        self.range = range
        self.matchedText = matchedText
        self.isInTable = isInTable
    }
}

// MARK: - Undo / Redo History

/// Classifies an edit recorded on the unified document undo/redo stack.
public enum DocumentEditKind: Sendable, Equatable, Hashable {
    case proseEdit(segmentIndex: Int)
    case tableEdit(segmentIndex: Int, description: String)
    case richBlockEdit(segmentIndex: Int, description: String)
}

private struct DocumentUndoEntry: Sendable, Equatable {
    let segments: [KnowledgeDocumentSegment]
    let selection: DocumentSelection?
    let kind: DocumentEditKind
}

// MARK: - Knowledge Editor Document

/// Unified document model combining prose slices and embedded `MarkdownTableModel` instances,
/// guaranteeing byte-for-byte round-trip preservation on no-op open/save and surgical edits.
/// Segment splitting, selection copy, and unified Find are backed by the Rust client core
/// (`domains/knowledge/editor/document.rs`).
public struct KnowledgeEditorDocument: Sendable, Equatable {
    public static let defaultMaxUndoDepth = 200

    /// The exact original markdown string this document was opened with.
    public let originalMarkdown: String
    /// Ordered prose and table segments whose concatenation produces the serialized document.
    public private(set) var segments: [KnowledgeDocumentSegment]
    /// Current unified selection (optional; tracked across undo/redo).
    public var selection: DocumentSelection?

    private var undoStack: [DocumentUndoEntry] = []
    private var redoStack: [DocumentUndoEntry] = []
    private let maxUndoDepth: Int

    public var canUndo: Bool { !undoStack.isEmpty }
    public var canRedo: Bool { !redoStack.isEmpty }
    public var undoCount: Int { undoStack.count }
    public var redoCount: Int { redoStack.count }

    /// `true` if the current serialized output differs from `originalMarkdown` or any embedded block is dirty.
    public var isDirty: Bool {
        if segments.contains(where: {
            switch $0 {
            case .prose: return false
            case .table(let t): return t.isDirty
            case .richBlock(let b): return b.isDirty
            }
        }) {
            return true
        }
        return serialize() != originalMarkdown
    }

    public init(markdown: String, maxUndoDepth: Int = defaultMaxUndoDepth) {
        self.originalMarkdown = markdown
        self.maxUndoDepth = max(1, maxUndoDepth)
        self.segments = Self.buildSegments(from: markdown)
    }

    // MARK: Typed FFI Adapters

    private static func toKeSegmentInput(_ seg: KnowledgeDocumentSegment) -> KeDocSegmentInput {
        switch seg {
        case .prose(let p):
            .prose(text: p.text)
        case .table(let t):
            .table(
                id: t.id,
                headers: t.headers,
                rows: t.rows,
                alignments: t.alignments,
                lineEnding: t.lineEnding,
                serialized: t.serialize()
            )
        case .richBlock(let b):
            .richBlock(body: b.body, serialized: b.serialize())
        }
    }

    private static func toKePosition(_ p: DocumentPosition) -> KeDocPosition {
        switch p {
        case .prose(let seg, let off):
            .prose(segmentIndex: Int64(max(0, seg)), utf16Offset: Int64(max(0, off)))
        case .tableCell(let seg, let r, let c, let off):
            .tableCell(segmentIndex: Int64(max(0, seg)), row: Int64(max(0, r)), column: Int64(max(0, c)), utf16Offset: Int64(max(0, off)))
        case .richBlock(let seg, let off):
            .richBlock(segmentIndex: Int64(max(0, seg)), utf16Offset: Int64(max(0, off)))
        }
    }

    private static func fromKePosition(_ p: KeDocPosition) -> DocumentPosition {
        switch p {
        case .prose(let seg, let off):
            .prose(segmentIndex: Int(seg), utf16Offset: Int(off))
        case .tableCell(let seg, let r, let c, let off):
            .tableCell(segmentIndex: Int(seg), row: Int(r), column: Int(c), utf16Offset: Int(off))
        case .richBlock(let seg, let off):
            .richBlock(segmentIndex: Int(seg), utf16Offset: Int(off))
        }
    }

    private static func buildSegments(from markdown: String) -> [KnowledgeDocumentSegment] {
        let descriptors = keDocumentBuildSegments(markdown: markdown)
        guard !descriptors.isEmpty else {
            return [.prose(KnowledgeProseSegment(id: "prose-0", text: markdown))]
        }
        var result: [KnowledgeDocumentSegment] = []
        result.reserveCapacity(descriptors.count)
        for desc in descriptors {
            switch desc {
            case .prose(let id, let text):
                result.append(.prose(KnowledgeProseSegment(id: id, text: text)))
            case .table(let table):
                result.append(.table(MarkdownTableModel(table)))
            case .richBlock(let block):
                if let model = KnowledgeRichBlockModel.fromScanned(block) {
                    result.append(.richBlock(model))
                } else {
                    result.append(.prose(KnowledgeProseSegment(id: "prose-\(result.count)", text: block.originalRawText)))
                }
            }
        }
        return result.isEmpty ? [.prose(KnowledgeProseSegment(id: "prose-0", text: markdown))] : result
    }

    // MARK: Serialization & Inspection

    /// Serializes the document back to markdown.
    /// Untouched tables emit their `originalRawText` verbatim, guaranteeing byte-for-byte identity on no-op saves.
    public func serialize() -> String {
        if segments.count == 1 { return segments[0].serializedText }
        return segments.map(\.serializedText).joined()
    }

    /// Indices of all `.table` segments in `segments`.
    public var tableSegmentIndices: [Int] {
        segments.indices.filter { segments[$0].isTable }
    }

    /// Indices of all `.richBlock` segments in `segments`.
    public var richBlockSegmentIndices: [Int] {
        segments.indices.filter { segments[$0].isRichBlock }
    }

    /// Returns the `MarkdownTableModel` at `segmentIndex`, if that segment is a table.
    public func table(at segmentIndex: Int) -> MarkdownTableModel? {
        guard segmentIndex >= 0, segmentIndex < segments.count else { return nil }
        if case .table(let t) = segments[segmentIndex] { return t }
        return nil
    }

    /// Returns the `KnowledgeRichBlockModel` at `segmentIndex`, if that segment is a rich block.
    public func richBlock(at segmentIndex: Int) -> KnowledgeRichBlockModel? {
        guard segmentIndex >= 0, segmentIndex < segments.count else { return nil }
        if case .richBlock(let b) = segments[segmentIndex] { return b }
        return nil
    }

    /// Returns the prose text at `segmentIndex`, if that segment is prose.
    public func proseText(at segmentIndex: Int) -> String? {
        guard segmentIndex >= 0, segmentIndex < segments.count else { return nil }
        if case .prose(let p) = segments[segmentIndex] { return p.text }
        return nil
    }

    /// Computes the current UTF-16 range of `segments[index]` within `serialize()`.
    public func serializedUTF16Range(ofSegment index: Int) -> NSRange? {
        guard index >= 0, index < segments.count else { return nil }
        return keDocumentSerializedUtf16Range(segmentTexts: segments.map(\.serializedText), index: Int64(index))
            .map { NSRange(location: Int($0.location), length: Int($0.length)) }
    }

    // MARK: Surgical Prose & Table Edits (with Unified Undo/Redo)

    /// Replaces UTF-16 `range` inside prose segment `segmentIndex` with `replacement`.
    @discardableResult
    public mutating func replaceProse(
        in segmentIndex: Int,
        range: NSRange,
        with replacement: String,
        newSelection: DocumentSelection? = nil
    ) -> Bool {
        guard segmentIndex >= 0, segmentIndex < segments.count,
              range.location >= 0, range.length >= 0,
              case .prose(var prose) = segments[segmentIndex] else {
            return false
        }
        guard let updated = keDocumentReplaceProse(
            text: prose.text,
            range: KeUtf16Range(location: Int64(range.location), length: Int64(range.length)),
            replacement: replacement
        ) else {
            return false
        }

        pushUndo(kind: .proseEdit(segmentIndex: segmentIndex))
        prose.text = updated
        segments[segmentIndex] = .prose(prose)
        if let newSelection {
            selection = newSelection
        }
        return true
    }

    /// Replaces the entire text of prose segment `segmentIndex`.
    @discardableResult
    public mutating func setProse(
        _ newText: String,
        in segmentIndex: Int,
        newSelection: DocumentSelection? = nil
    ) -> Bool {
        guard segmentIndex >= 0, segmentIndex < segments.count,
              case .prose(var prose) = segments[segmentIndex],
              prose.text != newText else {
            return false
        }
        pushUndo(kind: .proseEdit(segmentIndex: segmentIndex))
        prose.text = newText
        segments[segmentIndex] = .prose(prose)
        if let newSelection {
            selection = newSelection
        }
        return true
    }

    /// Applies an arbitrary mutation to the table at `segmentIndex`, recording an undo entry only if the table changed.
    @discardableResult
    public mutating func editTable(
        at segmentIndex: Int,
        description: String = "Edit table",
        _ mutate: (inout MarkdownTableModel) -> Void
    ) -> Bool {
        guard segmentIndex >= 0, segmentIndex < segments.count,
              case .table(var table) = segments[segmentIndex] else {
            return false
        }
        let before = table
        mutate(&table)
        guard table != before else { return false }

        pushUndo(kind: .tableEdit(segmentIndex: segmentIndex, description: description))
        segments[segmentIndex] = .table(table)
        return true
    }

    /// Edits a single cell of the table at `segmentIndex`.
    @discardableResult
    public mutating func editTableCell(
        at segmentIndex: Int,
        row: Int,
        column: Int,
        text: String
    ) -> Bool {
        editTable(at: segmentIndex, description: "Edit cell (\(row),\(column))") { table in
            table.setCellText(text, at: TableCellCoordinate(row: row, column: column))
        }
    }

    /// Navigates `Tab` / `⇧Tab` in the table at `segmentIndex`. Appending a row on the last cell records an undo entry.
    @discardableResult
    public mutating func navigateTableTab(
        at segmentIndex: Int,
        from coord: TableCellCoordinate,
        backwards: Bool = false
    ) -> TableCellCoordinate? {
        guard segmentIndex >= 0, segmentIndex < segments.count,
              case .table(var table) = segments[segmentIndex] else {
            return nil
        }
        let before = table
        let next = table.navigateTab(from: coord, backwards: backwards)
        if table != before {
            pushUndo(kind: .tableEdit(segmentIndex: segmentIndex, description: "Append row via Tab"))
            segments[segmentIndex] = .table(table)
        }
        selection = DocumentSelection(collapsedAt: .tableCell(
            segmentIndex: segmentIndex,
            row: next.row,
            column: next.column,
            utf16Offset: 0
        ))
        return next
    }

    /// Applies edited raw pipe markdown in "Edit as Markdown" mode for the table at `segmentIndex`.
    @discardableResult
    public mutating func applyRawTableMarkdown(_ raw: String, at segmentIndex: Int) -> Bool {
        guard segmentIndex >= 0, segmentIndex < segments.count,
              case .table(var table) = segments[segmentIndex] else {
            return false
        }
        let before = table
        guard table.applyRawMarkdown(raw) else { return false }
        if table != before {
            pushUndo(kind: .tableEdit(segmentIndex: segmentIndex, description: "Edit table as Markdown"))
            segments[segmentIndex] = .table(table)
        }
        return true
    }

    /// Applies an arbitrary mutation to the rich block at `segmentIndex`, recording an undo entry only if it changed.
    @discardableResult
    public mutating func editRichBlock(
        at segmentIndex: Int,
        description: String = "Edit rich block",
        _ mutate: (inout KnowledgeRichBlockModel) -> Void
    ) -> Bool {
        guard segmentIndex >= 0, segmentIndex < segments.count,
              case .richBlock(var block) = segments[segmentIndex] else {
            return false
        }
        let before = block
        mutate(&block)
        guard block != before else { return false }

        pushUndo(kind: .richBlockEdit(segmentIndex: segmentIndex, description: description))
        segments[segmentIndex] = .richBlock(block)
        return true
    }

    /// Applies edited source text inside the fenced rich block at `segmentIndex`, re-parsing its payload.
    @discardableResult
    public mutating func applyRichBlockBody(_ newBody: String, at segmentIndex: Int) -> Bool {
        editRichBlock(at: segmentIndex, description: "Edit rich block source") { block in
            _ = block.applyBody(newBody)
        }
    }

    /// Removes the rich block at `segmentIndex`, coalescing adjacent prose segments and recording an undo entry.
    @discardableResult
    public mutating func removeRichBlock(at segmentIndex: Int) -> Bool {
        guard segmentIndex >= 0, segmentIndex < segments.count,
              case .richBlock = segments[segmentIndex] else {
            return false
        }
        pushUndo(kind: .richBlockEdit(segmentIndex: segmentIndex, description: "Delete rich block"))
        segments.remove(at: segmentIndex)

        if segments.isEmpty {
            segments = [.prose(KnowledgeProseSegment(id: "prose-0", text: ""))]
            return true
        }

        // Coalesce adjacent prose segments if removing the block left two prose slices touching.
        if segmentIndex > 0, segmentIndex < segments.count,
           case .prose(var prev) = segments[segmentIndex - 1],
           case .prose(let next) = segments[segmentIndex] {
            prev.text = keDocumentCoalesceProse(prevText: prev.text, nextText: next.text)
            segments[segmentIndex - 1] = .prose(prev)
            segments.remove(at: segmentIndex)
        }
        return true
    }

    // MARK: Undo / Redo

    private mutating func pushUndo(kind: DocumentEditKind) {
        undoStack.append(DocumentUndoEntry(segments: segments, selection: selection, kind: kind))
        if undoStack.count > maxUndoDepth {
            undoStack.removeFirst(undoStack.count - maxUndoDepth)
        }
        redoStack.removeAll(keepingCapacity: true)
    }

    /// Undoes the most recent prose or table edit in exact chronological order.
    @discardableResult
    public mutating func undo() -> Bool {
        guard let entry = undoStack.popLast() else { return false }
        redoStack.append(DocumentUndoEntry(segments: segments, selection: selection, kind: entry.kind))
        segments = entry.segments
        selection = entry.selection
        return true
    }

    /// Redoes the most recently undone prose or table edit in exact chronological order.
    @discardableResult
    public mutating func redo() -> Bool {
        guard let entry = redoStack.popLast() else { return false }
        undoStack.append(DocumentUndoEntry(segments: segments, selection: selection, kind: entry.kind))
        segments = entry.segments
        selection = entry.selection
        return true
    }

    // MARK: Hard Case 1 & 4 — Unified Cross-Boundary Selection & Copy as Markdown

    /// Produces valid markdown for any `DocumentSelection`, including selections that span
    /// prose and embedded table cells (for Copy / `⌘C`).
    public func selectedMarkdown(for selection: DocumentSelection) -> String {
        guard !selection.isCollapsed else { return "" }
        return keDocumentSelectedMarkdown(
            segments: segments.map(Self.toKeSegmentInput),
            selection: KeDocSelection(
                anchor: Self.toKePosition(selection.anchor),
                focus: Self.toKePosition(selection.focus)
            )
        )
    }

    // MARK: Hard Case 2 — Unified Find (`⌘F`) Across Prose & Table Cells

    /// Finds all occurrences of `query` across both prose segments and embedded table cells
    /// in strict document order.
    public func findMatches(query: String, caseSensitive: Bool = false) -> [DocumentFindMatch] {
        guard FindLogic.shouldSearch(query: query) else { return [] }
        return keDocumentFindMatches(
            segments: segments.map(Self.toKeSegmentInput),
            query: query,
            caseSensitive: caseSensitive
        ).map { m in
            DocumentFindMatch(
                position: Self.fromKePosition(m.position),
                range: NSRange(location: Int(m.range.location), length: Int(m.range.length)),
                matchedText: m.matchedText,
                isInTable: m.isInTable
            )
        }
    }
}
