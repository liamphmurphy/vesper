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
                result.append(.table(table))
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

    // MARK: Undo / Redo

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
}
