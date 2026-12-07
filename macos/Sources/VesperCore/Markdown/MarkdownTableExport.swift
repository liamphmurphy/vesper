import Foundation
import VesperClient

/// A status a table cell opens with: ✅, ⚠️ or ❌ (and their look-alikes) at the very start.
/// Backed by the Rust client core (`domains/knowledge/editor/markdown_table_export.rs`).
public enum MarkdownTableCellStatus: Int, Sendable, Comparable {
    case yes, partial, no

    public static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }

    /// The pill's label in the chat's table card.
    public var label: String {
        switch self {
        case .yes: "Yes"
        case .partial: "Partial"
        case .no: "No"
        }
    }

    private struct SplitReq: Encodable { let first_text: String }
    private struct SplitDTO: Decodable {
        let status: String
        let remainder: String
    }

    /// The status a cell opens with, and the cell without its marker; nil when it opens with none.
    public static func split(_ cell: [MarkdownInline]) -> (status: MarkdownTableCellStatus, rest: [MarkdownInline])? {
        guard case .text(let first)? = cell.first else { return nil }
        let json = knEditorCall(
            op: "markdown_table_export.split_status",
            inputJson: RustBridge.encode(SplitReq(first_text: first))
        )
        guard let dto = RustBridge.decode(SplitDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        let status: MarkdownTableCellStatus
        switch dto.status {
        case "yes": status = .yes
        case "partial": status = .partial
        case "no": status = .no
        default: return nil
        }
        let rest = dto.remainder.isEmpty ? Array(cell.dropFirst()) : [.text(dto.remainder)] + cell.dropFirst()
        return (status, rest)
    }
}

/// A Markdown table as text to copy: GFM source, CSV, and plain cell text.
/// Backed by the Rust client core (`domains/knowledge/editor/markdown_table_export.rs`).
public enum MarkdownTableExport {
    private struct InlineDTO: Encodable {
        let type: String
        let value: String?
        let children: [InlineDTO]?
        let url: String?
        let alt: String?
        let title: String?
        let number: Int?

        init(_ inline: MarkdownInline) {
            switch inline {
            case .text(let s):
                self.type = "text"; self.value = s; self.children = nil; self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .emphasis(let c):
                self.type = "emphasis"; self.value = nil; self.children = c.map(InlineDTO.init); self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .strong(let c):
                self.type = "strong"; self.value = nil; self.children = c.map(InlineDTO.init); self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .strikethrough(let c):
                self.type = "strikethrough"; self.value = nil; self.children = c.map(InlineDTO.init); self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .code(let s):
                self.type = "code"; self.value = s; self.children = nil; self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .math(let s):
                self.type = "math"; self.value = s; self.children = nil; self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .html(let s):
                self.type = "html"; self.value = s; self.children = nil; self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .link(let url, let title, let c):
                self.type = "link"; self.value = nil; self.children = c.map(InlineDTO.init); self.url = url; self.alt = nil; self.title = title; self.number = nil
            case .image(let url, let alt, let title):
                self.type = "image"; self.value = nil; self.children = nil; self.url = url; self.alt = alt; self.title = title; self.number = nil
            case .lineBreak:
                self.type = "lineBreak"; self.value = nil; self.children = nil; self.url = nil; self.alt = nil; self.title = nil; self.number = nil
            case .footnoteReference(let n):
                self.type = "footnoteReference"; self.value = nil; self.children = nil; self.url = nil; self.alt = nil; self.title = nil; self.number = n
            }
        }
    }

    private struct TableDTO: Encodable {
        let alignments: [String?]
        let header: [[InlineDTO]]
        let rows: [[[InlineDTO]]]

        init(_ table: MarkdownTable) {
            self.alignments = table.alignments.map { $0?.rawValue }
            self.header = table.header.map { $0.map(InlineDTO.init) }
            self.rows = table.rows.map { row in row.map { $0.map(InlineDTO.init) } }
        }
    }

    /// The table as GFM Markdown, inline formatting kept.
    public static func markdown(_ table: MarkdownTable) -> String {
        let json = knEditorCall(op: "markdown_table_export.markdown", inputJson: RustBridge.encode(TableDTO(table)))
        return RustBridge.decode(String.self, from: json, fallback: "")
    }

    /// The table as RFC 4180 CSV of each cell's plain text, header first.
    public static func csv(_ table: MarkdownTable) -> String {
        let json = knEditorCall(op: "markdown_table_export.csv", inputJson: RustBridge.encode(TableDTO(table)))
        return RustBridge.decode(String.self, from: json, fallback: "")
    }

    /// A cell's text without formatting: what a spreadsheet or a column label shows.
    public static func plainText(_ inlines: [MarkdownInline]) -> String {
        struct Req: Encodable { let inlines: [InlineDTO] }
        let json = knEditorCall(
            op: "markdown_table_export.plain_text",
            inputJson: RustBridge.encode(Req(inlines: inlines.map(InlineDTO.init)))
        )
        return RustBridge.decode(String.self, from: json, fallback: "")
    }

    public static func columnCount(_ table: MarkdownTable) -> Int {
        let json = knEditorCall(op: "markdown_table_export.column_count", inputJson: RustBridge.encode(TableDTO(table)))
        return RustBridge.decode(Int.self, from: json, fallback: 0)
    }
}

/// How wide each column of a chat table is.
///
/// A column's natural width is its widest cell on one line, within `range`. It can shrink to
/// `comfortable` (or its natural width, if smaller) before the table no longer fits and the
/// chat shows it as cards instead.
public struct MarkdownTableColumnWidths: Sendable, Equatable {
    public var natural: [Double]
    public var minimum: [Double]

    private struct InitReq: Encodable {
        let ideal_widths: [Double]
        let min_bound: Double
        let max_bound: Double
        let comfortable: Double
    }

    private struct InitDTO: Decodable {
        let natural: [Double]
        let minimum: [Double]
    }

    public init(idealWidths: [Double], range: ClosedRange<Double>, comfortable: Double) {
        let json = knEditorCall(
            op: "markdown_table_export.column_widths_init",
            inputJson: RustBridge.encode(InitReq(
                ideal_widths: idealWidths,
                min_bound: range.lowerBound,
                max_bound: range.upperBound,
                comfortable: comfortable
            ))
        )
        if let dto = RustBridge.decode(InitDTO.self, from: json) {
            self.natural = dto.natural
            self.minimum = dto.minimum
        } else {
            self.natural = idealWidths
            self.minimum = idealWidths
        }
    }

    /// The narrowest the table can be and still read as a table.
    public var minimumTotal: Double { minimum.reduce(0, +) }

    /// The widths for `available` points: the natural widths grown to fill extra room, shrunk
    /// toward the minimums when short of it, or the minimums when even those don't fit (the
    /// table then scrolls). Nil `available` (an unbounded proposal) gives the natural widths.
    public func resolve(available: Double?) -> [Double] {
        struct Req: Encodable {
            let natural: [Double]
            let minimum: [Double]
            let available: Double?
        }
        let finiteAvailable = available.flatMap { $0.isFinite ? $0 : nil }
        let json = knEditorCall(
            op: "markdown_table_export.column_widths_resolve",
            inputJson: RustBridge.encode(Req(natural: natural, minimum: minimum, available: finiteAvailable))
        )
        return RustBridge.decode([Double].self, from: json, fallback: natural)
    }
}
