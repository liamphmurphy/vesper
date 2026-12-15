import Foundation
import VesperClient

// MARK: - Table Types

/// GFM column alignment parsed from the delimiter row (`---`, `:---`, `:---:`, `---:`).
public typealias MarkdownTableAlignment = KeTableAlignment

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

    var ke: KeTableCellCoordinate {
        KeTableCellCoordinate(row: Int64(max(0, row)), column: Int64(max(0, column)))
    }
}

// MARK: - Markdown Table Model

/// Model for an embedded GFM pipe table with exact source-range tracking, grid editing, navigation,
/// column resizing, Edit-as-Markdown round-trip, and Tiptap-compatible serialization (`serialize()`
/// returns `originalRawText` verbatim until `isDirty`). Backed by the Rust client core
/// (`domains/knowledge/editor/table.rs`).
public typealias MarkdownTableModel = KeTableModel

extension KeTableModel: Identifiable {
    public static let defaultColumnWidth: Double = 160

    public var columnCount: Int { headers.count }
    public var totalRowCount: Int { 1 + rows.count }

    /// `originalRawText` verbatim until edited, then Tiptap-padded GFM (Rust `ke_table_serialize`).
    public func serialize() -> String { keTableSerialize(table: self) }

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
        self = keTableSetCellText(table: self, text: text, coord: coord.ke)
    }

    // MARK: Tab / Shift-Tab Navigation

    /// Navigates `Tab` / `⇧Tab` across cells. Pressing `Tab` on the last cell of the last row
    /// appends a new empty body row, marks the table dirty, and moves to its first cell.
    @discardableResult
    public mutating func navigateTab(from coord: TableCellCoordinate, backwards: Bool = false) -> TableCellCoordinate {
        let res = keTableNavigateTab(table: self, coord: coord.ke, backwards: backwards)
        self = res.table
        return TableCellCoordinate(row: Int(res.next.row), column: Int(res.next.column))
    }

    // MARK: Row & Column Mutations

    /// Inserts a body row at `bodyIndex` (or appends at the end if `nil`).
    public mutating func addRow(at bodyIndex: Int? = nil, cells: [String]? = nil) {
        self = keTableAddRow(table: self, bodyIndex: bodyIndex.map { Int64(max(0, $0)) }, cells: cells)
    }

    /// Removes the body row at `bodyIndex` (0-based into `rows`).
    @discardableResult
    public mutating func removeRow(at bodyIndex: Int) -> Bool {
        guard bodyIndex >= 0 else { return false }
        let res = keTableRemoveRow(table: self, bodyIndex: Int64(bodyIndex))
        self = res.table
        return res.changed
    }

    /// Inserts a column at `index` (or appends at the end if `nil`).
    public mutating func addColumn(
        at index: Int? = nil,
        header: String = "",
        alignment: MarkdownTableAlignment = .none,
        width: Double = defaultColumnWidth
    ) {
        self = keTableAddColumn(
            table: self,
            index: index.map { Int64(max(0, $0)) },
            header: header,
            alignment: alignment,
            width: width
        )
    }

    /// Removes the column at `index` if more than one column exists.
    @discardableResult
    public mutating func removeColumn(at index: Int) -> Bool {
        guard index >= 0 else { return false }
        let res = keTableRemoveColumn(table: self, index: Int64(index))
        self = res.table
        return res.changed
    }

    /// Sets the GFM alignment for column `index`.
    public mutating func setAlignment(_ alignment: MarkdownTableAlignment, forColumn index: Int) {
        guard index >= 0 else { return }
        self = keTableSetAlignment(table: self, alignment: alignment, index: Int64(index))
    }

    /// Resizes the visual width of column `index`, clamped to the Rust core's min/max widths.
    public mutating func resizeColumn(at index: Int, width: Double) {
        guard index >= 0 else { return }
        self = keTableResizeColumn(table: self, index: Int64(index), width: width)
    }

    // MARK: Edit as Markdown Round-Trip

    /// Applies edited raw pipe markdown back into the structured table model.
    /// Returns `false` and leaves the table unchanged if `raw` is not a valid GFM table.
    @discardableResult
    public mutating func applyRawMarkdown(_ raw: String) -> Bool {
        let res = keTableApplyRawMarkdown(table: self, raw: raw)
        if res.changed {
            self = res.table
        }
        return res.changed
    }
}
