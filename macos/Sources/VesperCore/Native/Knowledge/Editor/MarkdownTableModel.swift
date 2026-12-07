import Foundation
import VesperClient

// MARK: - Table Types

/// GFM column alignment parsed from the delimiter row (`---`, `:---`, `:---:`, `---:`).
public enum MarkdownTableAlignment: String, Sendable, Equatable, Hashable, CaseIterable {
    case none
    case left
    case center
    case right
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

    // MARK: Rust DTOs

    struct RangeDTO: Codable {
        let location: Int
        let length: Int

        init(_ r: NSRange) {
            self.location = max(0, r.location)
            self.length = max(0, r.length)
        }

        var nsRange: NSRange { NSRange(location: location, length: length) }
    }

    struct CoordDTO: Codable {
        let row: Int
        let column: Int

        init(_ c: TableCellCoordinate) {
            self.row = max(0, c.row)
            self.column = max(0, c.column)
        }

        var model: TableCellCoordinate { TableCellCoordinate(row: row, column: column) }
    }

    struct TableDTO: Codable {
        let id: String
        let source_range: RangeDTO
        let utf8_byte_start: Int
        let utf8_byte_end: Int
        let original_raw_text: String
        let is_dirty: Bool
        let line_ending: String
        let headers: [String]
        let rows: [[String]]
        let alignments: [String]
        let column_widths: [Double]
        let is_editing_raw_markdown: Bool

        init(_ t: MarkdownTableModel) {
            self.id = t.id
            self.source_range = RangeDTO(t.sourceRange)
            self.utf8_byte_start = t.utf8ByteRange.lowerBound
            self.utf8_byte_end = t.utf8ByteRange.upperBound
            self.original_raw_text = t.originalRawText
            self.is_dirty = t.isDirty
            self.line_ending = t.lineEnding
            self.headers = t.headers
            self.rows = t.rows
            self.alignments = t.alignments.map(\.rawValue)
            self.column_widths = t.columnWidths
            self.is_editing_raw_markdown = t.isEditingRawMarkdown
        }

        var model: MarkdownTableModel {
            MarkdownTableModel(
                id: id,
                sourceRange: source_range.nsRange,
                utf8ByteRange: utf8_byte_start..<utf8_byte_end,
                originalRawText: original_raw_text,
                isDirty: is_dirty,
                lineEnding: line_ending,
                headers: headers,
                rows: rows,
                alignments: alignments.map { MarkdownTableAlignment(rawValue: $0) ?? .none },
                columnWidths: column_widths,
                isEditingRawMarkdown: is_editing_raw_markdown
            )
        }
    }

    private struct BoolTableDTO: Decodable {
        let changed: Bool
        let table: TableDTO
    }

    private struct TabNavDTO: Decodable {
        let table: TableDTO
        let next: CoordDTO
    }

    private mutating func apply(_ dto: TableDTO) {
        self.sourceRange = dto.source_range.nsRange
        self.utf8ByteRange = dto.utf8_byte_start..<dto.utf8_byte_end
        self.isDirty = dto.is_dirty
        self.lineEnding = dto.line_ending
        self.headers = dto.headers
        self.rows = dto.rows
        self.alignments = dto.alignments.map { MarkdownTableAlignment(rawValue: $0) ?? .none }
        self.columnWidths = dto.column_widths
        self.isEditingRawMarkdown = dto.is_editing_raw_markdown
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
        struct Req: Encodable { let table: TableDTO; let text: String; let coord: CoordDTO }
        let json = knEditorCall(
            op: "table.set_cell_text",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), text: text, coord: CoordDTO(coord)))
        )
        if let dto = RustBridge.decode(TableDTO.self, from: json) {
            apply(dto)
        }
    }

    // MARK: Tab / Shift-Tab Navigation

    /// Navigates `Tab` / `⇧Tab` across cells. Pressing `Tab` on the last cell of the last row
    /// appends a new empty body row, marks the table dirty, and moves to its first cell.
    @discardableResult
    public mutating func navigateTab(from coord: TableCellCoordinate, backwards: Bool = false) -> TableCellCoordinate {
        struct Req: Encodable { let table: TableDTO; let coord: CoordDTO; let backwards: Bool }
        let clampedCoord = TableCellCoordinate(row: max(0, coord.row), column: max(0, coord.column))
        let json = knEditorCall(
            op: "table.navigate_tab",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), coord: CoordDTO(clampedCoord), backwards: backwards))
        )
        if let dto = RustBridge.decode(TabNavDTO.self, from: json) {
            apply(dto.table)
            return dto.next.model
        }
        return TableCellCoordinate(row: 0, column: 0)
    }

    // MARK: Row & Column Mutations

    /// Inserts a body row at `bodyIndex` (or appends at the end if `nil`).
    public mutating func addRow(at bodyIndex: Int? = nil, cells: [String]? = nil) {
        struct Req: Encodable { let table: TableDTO; let body_index: Int?; let cells: [String]? }
        let clampedIndex = bodyIndex.map { max(0, $0) }
        let json = knEditorCall(
            op: "table.add_row",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), body_index: clampedIndex, cells: cells))
        )
        if let dto = RustBridge.decode(TableDTO.self, from: json) {
            apply(dto)
        }
    }

    /// Removes the body row at `bodyIndex` (0-based into `rows`).
    @discardableResult
    public mutating func removeRow(at bodyIndex: Int) -> Bool {
        guard bodyIndex >= 0 else { return false }
        struct Req: Encodable { let table: TableDTO; let body_index: Int }
        let json = knEditorCall(
            op: "table.remove_row",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), body_index: bodyIndex))
        )
        guard let dto = RustBridge.decode(BoolTableDTO.self, from: json) else { return false }
        apply(dto.table)
        return dto.changed
    }

    /// Inserts a column at `index` (or appends at the end if `nil`).
    public mutating func addColumn(
        at index: Int? = nil,
        header: String = "",
        alignment: MarkdownTableAlignment = .none,
        width: Double = defaultColumnWidth
    ) {
        struct Req: Encodable {
            let table: TableDTO
            let index: Int?
            let header: String
            let alignment: String
            let width: Double
        }
        let clampedIndex = index.map { max(0, $0) }
        let json = knEditorCall(
            op: "table.add_column",
            inputJson: RustBridge.encode(Req(
                table: TableDTO(self),
                index: clampedIndex,
                header: header,
                alignment: alignment.rawValue,
                width: width
            ))
        )
        if let dto = RustBridge.decode(TableDTO.self, from: json) {
            apply(dto)
        }
    }

    /// Removes the column at `index` if more than one column exists.
    @discardableResult
    public mutating func removeColumn(at index: Int) -> Bool {
        guard index >= 0 else { return false }
        struct Req: Encodable { let table: TableDTO; let index: Int }
        let json = knEditorCall(
            op: "table.remove_column",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), index: index))
        )
        guard let dto = RustBridge.decode(BoolTableDTO.self, from: json) else { return false }
        apply(dto.table)
        return dto.changed
    }

    /// Sets the GFM alignment for column `index`.
    public mutating func setAlignment(_ alignment: MarkdownTableAlignment, forColumn index: Int) {
        guard index >= 0 else { return }
        struct Req: Encodable { let table: TableDTO; let alignment: String; let index: Int }
        let json = knEditorCall(
            op: "table.set_alignment",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), alignment: alignment.rawValue, index: index))
        )
        if let dto = RustBridge.decode(TableDTO.self, from: json) {
            apply(dto)
        }
    }

    /// Resizes the visual width of column `index`, clamped to `[minColumnWidth, maxColumnWidth]`.
    public mutating func resizeColumn(at index: Int, width: Double) {
        guard index >= 0 else { return }
        struct Req: Encodable { let table: TableDTO; let index: Int; let width: Double }
        let json = knEditorCall(
            op: "table.resize_column",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), index: index, width: width))
        )
        if let dto = RustBridge.decode(TableDTO.self, from: json) {
            apply(dto)
        }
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
        struct Req: Encodable { let table: TableDTO; let raw: String }
        let json = knEditorCall(
            op: "table.apply_raw_markdown",
            inputJson: RustBridge.encode(Req(table: TableDTO(self), raw: raw))
        )
        guard let dto = RustBridge.decode(BoolTableDTO.self, from: json) else { return false }
        if dto.changed {
            apply(dto.table)
        }
        return dto.changed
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
        struct Req: Encodable {
            let headers: [String]
            let rows: [[String]]
            let alignments: [String]
            let line_ending: String
        }
        let json = knEditorCall(
            op: "table.serialize_tiptap_formatted",
            inputJson: RustBridge.encode(Req(
                headers: headers,
                rows: rows,
                alignments: alignments.map(\.rawValue),
                line_ending: lineEnding
            ))
        )
        return RustBridge.decode(String.self, from: json, fallback: "")
    }

    // MARK: GFM Pipe Table Parser

    /// Scans `markdown` for all GFM pipe tables outside YAML frontmatter and fenced code blocks.
    public static func parseTables(in markdown: String) -> [MarkdownTableModel] {
        struct Req: Encodable { let markdown: String }
        let json = knEditorCall(op: "table.parse_tables", inputJson: RustBridge.encode(Req(markdown: markdown)))
        let dtos = RustBridge.decode([TableDTO].self, from: json, fallback: [])
        return dtos.map(\.model)
    }
}
