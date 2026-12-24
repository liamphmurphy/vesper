import Foundation
import VesperClient

// MARK: - Table Types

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
    public var columnCount: Int { headers.count }

    /// `originalRawText` verbatim until edited, then Tiptap-padded GFM (Rust `ke_table_serialize`).
    public func serialize() -> String { keTableSerialize(table: self) }
}
