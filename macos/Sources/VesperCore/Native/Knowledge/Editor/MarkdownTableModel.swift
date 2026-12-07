import Foundation
import VesperClient

// MARK: - Table Types

/// GFM column alignment parsed from the delimiter row (`---`, `:---`, `:---:`, `---:`).
public typealias MarkdownTableAlignment = KeTableAlignment

extension KeTableAlignment: CaseIterable, RawRepresentable {
    public static var allCases: [KeTableAlignment] {
        [.none, .left, .center, .right]
    }

    public var rawValue: String {
        switch self {
        case .none: "none"
        case .left: "left"
        case .center: "center"
        case .right: "right"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "none": self = .none
        case "left": self = .left
        case "center": self = .center
        case "right": self = .right
        default: return nil
        }
    }
}

/// 0-based coordinate into a `MarkdownTableModel` where `row == 0` is the header row and `row >= 1` are body rows.
public struct TableCellCoordinate: Sendable, Equatable, Hashable, Comparable {
    public var row: Int
    public var column: Int

    public init(row: Int, column: Int) {
        self.row = row
        self.column = column
    }

    public static func < (lhs: TableCellCoordinate, rhs: TableCellCoordinate) -> Bool {
        if lhs.row != rhs.row { return lhs.row < rhs.row }
        return lhs.column < rhs.column
    }
}

// MARK: - Markdown Table Model

/// Model for an embedded GFM pipe table with exact source-range tracking,
/// grid editing, navigation, column resizing, Edit-as-Markdown round-trip, and Tiptap-compatible serialization.
/// Backed by the Rust client core (`domains/knowledge/editor/table.rs`).
public struct MarkdownTableModel: Sendable, Equatable, Hashable, Identifiable {
    public static let defaultColumnWidth: Double = 160
    public static let minColumnWidth: Double = 48
    public static let maxColumnWidth: Double = 1200

    public let id: String
    /// UTF-16 range of the table in the original markdown string (excluding any trailing newline).
    public var sourceRange: NSRange
    /// UTF-8 byte range of the table in the original markdown string.
    public var utf8ByteRange: Range<Int>
    /// Exact original markdown text as parsed; returned verbatim by `serialize()` when `isDirty == false`.
    public let originalRawText: String
    /// Whether any table cell, structure, alignment, or raw markdown edit has occurred.
    public var isDirty: Bool
    /// Line ending preserved from the original table (`"\r\n"` or `"\n"`).
    public var lineEnding: String
    /// Header row cells (row 0).
    public var headers: [String]
    /// Body rows (row 1..<totalRowCount).
    public var rows: [[String]]
    /// Column alignments matching `headers.count`.
    public var alignments: [MarkdownTableAlignment]
    /// Visual column widths (in points) for UI column resizing.
    public var columnWidths: [Double]
    /// Whether the user has toggled "Edit as Markdown" raw pipe text mode.
    public var isEditingRawMarkdown: Bool

    public var columnCount: Int { headers.count }
    public var totalRowCount: Int { 1 + rows.count }

    public init(
        id: String,
        sourceRange: NSRange,
        utf8ByteRange: Range<Int>,
        originalRawText: String,
        isDirty: Bool = false,
        lineEnding: String = "\n",
        headers: [String],
        rows: [[String]],
        alignments: [MarkdownTableAlignment],
        columnWidths: [Double]? = nil,
        isEditingRawMarkdown: Bool = false
    ) {
        self.id = id
        self.sourceRange = sourceRange
        self.utf8ByteRange = utf8ByteRange
        self.originalRawText = originalRawText
        self.isDirty = isDirty
        self.lineEnding = lineEnding
        self.headers = headers
        self.rows = rows
        self.alignments = alignments
        self.columnWidths = columnWidths ?? Array(repeating: Self.defaultColumnWidth, count: headers.count)
        self.isEditingRawMarkdown = isEditingRawMarkdown
    }

    init(_ ke: KeTableModel) {
        self.init(
            id: ke.id,
            sourceRange: NSRange(location: Int(ke.sourceRange.location), length: Int(ke.sourceRange.length)),
            utf8ByteRange: Int(ke.utf8ByteStart)..<Int(ke.utf8ByteEnd),
            originalRawText: ke.originalRawText,
            isDirty: ke.isDirty,
            lineEnding: ke.lineEnding,
            headers: ke.headers,
            rows: ke.rows,
            alignments: ke.alignments,
            columnWidths: ke.columnWidths,
            isEditingRawMarkdown: ke.isEditingRawMarkdown
        )
    }

    var keModel: KeTableModel {
        KeTableModel(
            id: id,
            sourceRange: KeUtf16Range(location: Int64(max(0, sourceRange.location)), length: Int64(max(0, sourceRange.length))),
            utf8ByteStart: Int64(utf8ByteRange.lowerBound),
            utf8ByteEnd: Int64(utf8ByteRange.upperBound),
            originalRawText: originalRawText,
            isDirty: isDirty,
            lineEnding: lineEnding,
            headers: headers,
            rows: rows,
            alignments: alignments,
            columnWidths: columnWidths,
            isEditingRawMarkdown: isEditingRawMarkdown
        )
    }

    private mutating func apply(_ ke: KeTableModel) {
        self.sourceRange = NSRange(location: Int(ke.sourceRange.location), length: Int(ke.sourceRange.length))
        self.utf8ByteRange = Int(ke.utf8ByteStart)..<Int(ke.utf8ByteEnd)
        self.isDirty = ke.isDirty
        self.lineEnding = ke.lineEnding
        self.headers = ke.headers
        self.rows = ke.rows
        self.alignments = ke.alignments
        self.columnWidths = ke.columnWidths
        self.isEditingRawMarkdown = ke.isEditingRawMarkdown
    }

    // MARK: Cell Access & Editing

    public func isValidCoordinate(_ coord: TableCellCoordinate) -> Bool {
        coord.row >= 0 && coord.row < totalRowCount && coord.column >= 0 && coord.column < columnCount
    }

    public func cellText(at coord: TableCellCoordinate) -> String {
        guard isValidCoordinate(coord) else { return "" }
        if coord.row == 0 {
            return headers[coord.column]
        }
        return rows[coord.row - 1][coord.column]
    }

    public mutating func setCellText(_ text: String, at coord: TableCellCoordinate) {
        guard isValidCoordinate(coord) else { return }
        apply(keTableSetCellText(
            table: keModel,
            text: text,
            coord: KeTableCellCoordinate(row: Int64(coord.row), column: Int64(coord.column))
        ))
    }

    // MARK: Tab / Shift-Tab Navigation

    /// Navigates `Tab` / `⇧Tab` across cells. Pressing `Tab` on the last cell of the last row
    /// appends a new empty body row, marks the table dirty, and moves to its first cell.
    @discardableResult
    public mutating func navigateTab(from coord: TableCellCoordinate, backwards: Bool = false) -> TableCellCoordinate {
        let res = keTableNavigateTab(
            table: keModel,
            coord: KeTableCellCoordinate(row: Int64(max(0, coord.row)), column: Int64(max(0, coord.column))),
            backwards: backwards
        )
        apply(res.table)
        return TableCellCoordinate(row: Int(res.next.row), column: Int(res.next.column))
    }

    // MARK: Row & Column Mutations

    /// Inserts a body row at `bodyIndex` (or appends at the end if `nil`).
    public mutating func addRow(at bodyIndex: Int? = nil, cells: [String]? = nil) {
        apply(keTableAddRow(table: keModel, bodyIndex: bodyIndex.map { Int64(max(0, $0)) }, cells: cells))
    }

    /// Removes the body row at `bodyIndex` (0-based into `rows`).
    @discardableResult
    public mutating func removeRow(at bodyIndex: Int) -> Bool {
        guard bodyIndex >= 0 else { return false }
        let res = keTableRemoveRow(table: keModel, bodyIndex: Int64(bodyIndex))
        apply(res.table)
        return res.changed
    }

    /// Inserts a column at `index` (or appends at the end if `nil`).
    public mutating func addColumn(
        at index: Int? = nil,
        header: String = "",
        alignment: MarkdownTableAlignment = .none,
        width: Double = defaultColumnWidth
    ) {
        apply(keTableAddColumn(
            table: keModel,
            index: index.map { Int64(max(0, $0)) },
            header: header,
            alignment: alignment,
            width: width
        ))
    }

    /// Removes the column at `index` if more than one column exists.
    @discardableResult
    public mutating func removeColumn(at index: Int) -> Bool {
        guard index >= 0 else { return false }
        let res = keTableRemoveColumn(table: keModel, index: Int64(index))
        apply(res.table)
        return res.changed
    }

    /// Sets the GFM alignment for column `index`.
    public mutating func setAlignment(_ alignment: MarkdownTableAlignment, forColumn index: Int) {
        guard index >= 0 else { return }
        apply(keTableSetAlignment(table: keModel, alignment: alignment, index: Int64(index)))
    }

    /// Resizes the visual width of column `index`, clamped to `[minColumnWidth, maxColumnWidth]`.
    public mutating func resizeColumn(at index: Int, width: Double) {
        guard index >= 0 else { return }
        apply(keTableResizeColumn(table: keModel, index: Int64(index), width: width))
    }

    // MARK: Edit as Markdown Round-Trip

    /// Returns the raw pipe markdown shown when entering "Edit as Markdown" mode.
    public func rawMarkdownForEditing() -> String {
        serialize()
    }

    /// Applies edited raw pipe markdown back into the structured table model.
    /// Returns `false` and leaves the table unchanged if `raw` is not a valid GFM table.
    @discardableResult
    public mutating func applyRawMarkdown(_ raw: String) -> Bool {
        let res = keTableApplyRawMarkdown(table: keModel, raw: raw)
        if res.changed {
            apply(res.table)
        }
        return res.changed
    }

    // MARK: Tiptap-Compatible Serialization

    /// Returns `originalRawText` verbatim when untouched (`isDirty == false`),
    /// or Tiptap-compatible padded GFM markdown when edited (`isDirty == true`).
    public func serialize() -> String {
        guard isDirty else { return originalRawText }
        return serializeTiptapFormatted()
    }

    /// Serializes with the exact column padding of `@tiptap/extension-table` (`renderTableToMarkdown`):
    /// `| col1 | col2 |` padded to each column's max width with a minimum width of 3 for separators.
    public func serializeTiptapFormatted() -> String {
        keTableSerializeTiptapFormatted(
            headers: headers,
            rows: rows,
            alignments: alignments,
            lineEnding: lineEnding
        )
    }

    // MARK: GFM Pipe Table Parser

    /// Scans `markdown` for all GFM pipe tables outside YAML frontmatter and fenced code blocks.
    public static func parseTables(in markdown: String) -> [MarkdownTableModel] {
        keTableParseTables(markdown: markdown).map(MarkdownTableModel.init)
    }
}
