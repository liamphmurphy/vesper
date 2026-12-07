import Foundation
import VesperClient

/// A status a table cell opens with: ✅, ⚠️ or ❌ (and their look-alikes) at the very start.
/// Backed by the Rust client core (`domains/knowledge/editor/markdown_table_export.rs`).
public typealias MarkdownTableCellStatus = KeTableCellStatus

extension KeTableCellStatus: RawRepresentable, Comparable {
    public var rawValue: Int {
        switch self {
        case .yes: 0
        case .partial: 1
        case .no: 2
        }
    }

    public init?(rawValue: Int) {
        switch rawValue {
        case 0: self = .yes
        case 1: self = .partial
        case 2: self = .no
        default: return nil
        }
    }

    public static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }

    /// The pill's label in the chat's table card.
    public var label: String {
        switch self {
        case .yes: "Yes"
        case .partial: "Partial"
        case .no: "No"
        }
    }

    /// The status a cell opens with, and the cell without its marker; nil when it opens with none.
    public static func split(_ cell: [MarkdownInline]) -> (status: MarkdownTableCellStatus, rest: [MarkdownInline])? {
        guard case .text(let first)? = cell.first,
              let result = keMarkdownTableExportSplitStatus(firstText: first) else { return nil }
        let rest = result.remainder.isEmpty ? Array(cell.dropFirst()) : [.text(result.remainder)] + cell.dropFirst()
        return (result.status, rest)
    }
}

/// A Markdown table as text to copy: GFM source, CSV, and plain cell text.
/// Backed by the Rust client core (`domains/knowledge/editor/markdown_table_export.rs`).
public enum MarkdownTableExport {
    private static func toMdInline(_ inline: MarkdownInline) -> MdInline {
        switch inline {
        case .text(let s): .text(text: s)
        case .emphasis(let c): .emphasis(children: c.map(toMdInline))
        case .strong(let c): .strong(children: c.map(toMdInline))
        case .strikethrough(let c): .strikethrough(children: c.map(toMdInline))
        case .code(let s): .code(code: s)
        case .math(let s): .math(tex: s)
        case .html(let s): .html(html: s)
        case .link(let url, let title, let c): .link(url: url, title: title, children: c.map(toMdInline))
        case .image(let url, let alt, let title): .image(url: url, alt: alt, title: title)
        case .lineBreak: .lineBreak
        case .footnoteReference(let n): .footnoteReference(number: Int64(n))
        }
    }

    private static func toMdTable(_ table: MarkdownTable) -> MdTable {
        MdTable(
            alignments: table.alignments.map { al in
                al.map {
                    switch $0 {
                    case .left: .left
                    case .center: .center
                    case .right: .right
                    }
                }
            },
            header: table.header.map { $0.map(toMdInline) },
            rows: table.rows.map { row in row.map { $0.map(toMdInline) } }
        )
    }

    /// The table as GFM Markdown, inline formatting kept.
    public static func markdown(_ table: MarkdownTable) -> String {
        keMarkdownTableExportMarkdown(table: toMdTable(table))
    }

    /// The table as RFC 4180 CSV of each cell's plain text, header first.
    public static func csv(_ table: MarkdownTable) -> String {
        keMarkdownTableExportCsv(table: toMdTable(table))
    }

    /// A cell's text without formatting: what a spreadsheet or a column label shows.
    public static func plainText(_ inlines: [MarkdownInline]) -> String {
        keMarkdownTableExportPlainText(inlines: inlines.map(toMdInline))
    }

    public static func columnCount(_ table: MarkdownTable) -> Int {
        Int(keMarkdownTableExportColumnCount(table: toMdTable(table)))
    }
}

/// How wide each column of a chat table is.
///
/// A column's natural width is its widest cell on one line, within `range`. It can shrink to
/// `comfortable` (or its natural width, if smaller) before the table no longer fits and the
/// chat shows it as cards instead.
public typealias MarkdownTableColumnWidths = KeTableColumnWidths

extension KeTableColumnWidths {
    public init(idealWidths: [Double], range: ClosedRange<Double>, comfortable: Double) {
        self = keMarkdownTableExportColumnWidthsInit(
            idealWidths: idealWidths,
            minBound: range.lowerBound,
            maxBound: range.upperBound,
            comfortable: comfortable
        )
    }

    /// The narrowest the table can be and still read as a table.
    public var minimumTotal: Double { minimum.reduce(0, +) }

    /// The widths for `available` points: the natural widths grown to fill extra room, shrunk
    /// toward the minimums when short of it, or the minimums when even those don't fit (the
    /// table then scrolls). Nil `available` (an unbounded proposal) gives the natural widths.
    public func resolve(available: Double?) -> [Double] {
        let finiteAvailable = available.flatMap { $0.isFinite ? $0 : nil }
        return keMarkdownTableExportColumnWidthsResolve(
            natural: natural,
            minimum: minimum,
            available: finiteAvailable
        )
    }
}
