import Foundation
import VesperClient

// MARK: - Document Segments

/// A contiguous prose slice between embedded tables.
public struct KnowledgeProseSegment: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public var text: String

    public init(id: String, text: String) {
        self.id = id
        self.text = text
    }
}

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

    // MARK: Rust DTOs

    private struct RangeDTO: Codable {
        let location: Int
        let length: Int

        init(_ r: NSRange) {
            self.location = max(0, r.location)
            self.length = max(0, r.length)
        }

        var nsRange: NSRange { NSRange(location: location, length: length) }
    }

    private struct SegmentDescriptorDTO: Decodable {
        let type: String
        let id: String?
        let text: String?
        let table: MarkdownTableModel.TableDTO?
        let block: KnowledgeRichBlockModel.ScannedDTO?
    }

    private struct DocSegmentInputDTO: Encodable {
        let type: String
        let text: String?
        let id: String?
        let headers: [String]?
        let rows: [[String]]?
        let alignments: [String]?
        let line_ending: String?
        let body: String?
        let serialized: String?

        init(_ seg: KnowledgeDocumentSegment) {
            switch seg {
            case .prose(let p):
                self.type = "prose"; self.text = p.text; self.id = nil; self.headers = nil
                self.rows = nil; self.alignments = nil; self.line_ending = nil; self.body = nil; self.serialized = nil
            case .table(let t):
                self.type = "table"; self.text = nil; self.id = t.id; self.headers = t.headers
                self.rows = t.rows; self.alignments = t.alignments.map(\.rawValue)
                self.line_ending = t.lineEnding; self.body = nil; self.serialized = t.serialize()
            case .richBlock(let b):
                self.type = "richBlock"; self.text = nil; self.id = nil; self.headers = nil
                self.rows = nil; self.alignments = nil; self.line_ending = nil
                self.body = b.body; self.serialized = b.serialize()
            }
        }
    }

    private struct DocPositionDTO: Codable {
        let type: String
        let segment_index: Int
        let row: Int?
        let column: Int?
        let utf16_offset: Int

        init(_ p: DocumentPosition) {
            switch p {
            case .prose(let seg, let off):
                self.type = "prose"; self.segment_index = max(0, seg); self.row = nil; self.column = nil; self.utf16_offset = max(0, off)
            case .tableCell(let seg, let r, let c, let off):
                self.type = "tableCell"; self.segment_index = max(0, seg); self.row = max(0, r); self.column = max(0, c); self.utf16_offset = max(0, off)
            case .richBlock(let seg, let off):
                self.type = "richBlock"; self.segment_index = max(0, seg); self.row = nil; self.column = nil; self.utf16_offset = max(0, off)
            }
        }

        var model: DocumentPosition? {
            switch type {
            case "prose": return .prose(segmentIndex: segment_index, utf16Offset: utf16_offset)
            case "tableCell": return .tableCell(segmentIndex: segment_index, row: row ?? 0, column: column ?? 0, utf16Offset: utf16_offset)
            case "richBlock": return .richBlock(segmentIndex: segment_index, utf16Offset: utf16_offset)
            default: return nil
            }
        }
    }

    private struct DocSelectionDTO: Encodable {
        let anchor: DocPositionDTO
        let focus: DocPositionDTO

        init(_ s: DocumentSelection) {
            self.anchor = DocPositionDTO(s.anchor)
            self.focus = DocPositionDTO(s.focus)
        }
    }

    private struct FindMatchDTO: Decodable {
        let position: DocPositionDTO
        let range: RangeDTO
        let matched_text: String
        let is_in_table: Bool
    }

    private static func buildSegments(from markdown: String) -> [KnowledgeDocumentSegment] {
        struct Req: Encodable { let markdown: String }
        let json = knEditorCall(op: "document.build_segments", inputJson: RustBridge.encode(Req(markdown: markdown)))
        let dtos = RustBridge.decode([SegmentDescriptorDTO].self, from: json, fallback: [])
        guard !dtos.isEmpty else {
            return [.prose(KnowledgeProseSegment(id: "prose-0", text: markdown))]
        }
        var result: [KnowledgeDocumentSegment] = []
        result.reserveCapacity(dtos.count)
        for dto in dtos {
            switch dto.type {
            case "prose":
                result.append(.prose(KnowledgeProseSegment(id: dto.id ?? "prose-\(result.count)", text: dto.text ?? "")))
            case "table":
                if let tableDTO = dto.table {
                    result.append(.table(tableDTO.model))
                }
            case "richBlock":
                if let blockDTO = dto.block, let model = blockDTO.toModel() {
                    result.append(.richBlock(model))
                } else if let blockDTO = dto.block {
                    result.append(.prose(KnowledgeProseSegment(id: "prose-\(result.count)", text: blockDTO.original_raw_text)))
                }
            default:
                break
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
        struct Req: Encodable { let segment_texts: [String]; let index: Int }
        let json = knEditorCall(
            op: "document.serialized_utf16_range",
            inputJson: RustBridge.encode(Req(segment_texts: segments.map(\.serializedText), index: index))
        )
        return RustBridge.decode(RangeDTO?.self, from: json, fallback: nil)?.nsRange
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
        struct Req: Encodable { let text: String; let range: RangeDTO; let replacement: String }
        let json = knEditorCall(
            op: "document.replace_prose",
            inputJson: RustBridge.encode(Req(text: prose.text, range: RangeDTO(range), replacement: replacement))
        )
        guard let updated = RustBridge.decode(String?.self, from: json, fallback: nil) else {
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
            struct Req: Encodable { let prev_text: String; let next_text: String }
            let json = knEditorCall(
                op: "document.coalesce_prose",
                inputJson: RustBridge.encode(Req(prev_text: prev.text, next_text: next.text))
            )
            prev.text = RustBridge.decode(String.self, from: json, fallback: prev.text + next.text)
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
        struct Req: Encodable {
            let segments: [DocSegmentInputDTO]
            let selection: DocSelectionDTO
        }
        let json = knEditorCall(
            op: "document.selected_markdown",
            inputJson: RustBridge.encode(Req(
                segments: segments.map(DocSegmentInputDTO.init),
                selection: DocSelectionDTO(selection)
            ))
        )
        return RustBridge.decode(String.self, from: json, fallback: "")
    }

    // MARK: Hard Case 2 — Unified Find (`⌘F`) Across Prose & Table Cells

    /// Finds all occurrences of `query` across both prose segments and embedded table cells
    /// in strict document order.
    public func findMatches(query: String, caseSensitive: Bool = false) -> [DocumentFindMatch] {
        guard FindLogic.shouldSearch(query: query) else { return [] }
        struct Req: Encodable {
            let segments: [DocSegmentInputDTO]
            let query: String
            let case_sensitive: Bool
        }
        let json = knEditorCall(
            op: "document.find_matches",
            inputJson: RustBridge.encode(Req(
                segments: segments.map(DocSegmentInputDTO.init),
                query: query,
                case_sensitive: caseSensitive
            ))
        )
        let dtos = RustBridge.decode([FindMatchDTO].self, from: json, fallback: [])
        return dtos.compactMap { dto in
            guard let pos = dto.position.model else { return nil }
            return DocumentFindMatch(
                position: pos,
                range: dto.range.nsRange,
                matchedText: dto.matched_text,
                isInTable: dto.is_in_table
            )
        }
    }
}
