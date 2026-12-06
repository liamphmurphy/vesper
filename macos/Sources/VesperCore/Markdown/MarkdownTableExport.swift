import Foundation

/// A status a table cell opens with: ✅, ⚠️ or ❌ (and their look-alikes) at the very start.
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

    private static let markers: [(String, MarkdownTableCellStatus)] = [
        ("✅", .yes), ("✔️", .yes), ("✔", .yes), ("☑️", .yes), ("🟢", .yes),
        ("⚠️", .partial), ("⚠", .partial), ("🟡", .partial), ("🟠", .partial),
        ("❌", .no), ("✖️", .no), ("✖", .no), ("⛔", .no), ("🚫", .no), ("🔴", .no),
    ]

    /// The status a cell opens with, and the cell without its marker; nil when it opens with none.
    public static func split(_ cell: [MarkdownInline]) -> (status: MarkdownTableCellStatus, rest: [MarkdownInline])? {
        guard case .text(let first)? = cell.first else { return nil }
        let trimmed = first.drop(while: \.isWhitespace)
        for (marker, status) in markers where trimmed.hasPrefix(marker) {
            let remainder = String(trimmed.dropFirst(marker.count).drop(while: \.isWhitespace))
            let rest = remainder.isEmpty ? Array(cell.dropFirst()) : [.text(remainder)] + cell.dropFirst()
            return (status, rest)
        }
        return nil
    }
}

/// A Markdown table as text to copy: GFM source, CSV, and plain cell text.
public enum MarkdownTableExport {
    /// The table as GFM Markdown, inline formatting kept.
    public static func markdown(_ table: MarkdownTable) -> String {
        let columns = columnCount(table)
        guard columns > 0 else { return "" }
        func row(_ cells: [[MarkdownInline]]) -> String {
            let parts = (0..<columns).map { col in
                col < cells.count ? markdownInline(cells[col]).replacingOccurrences(of: "|", with: "\\|") : ""
            }
            return "| " + parts.joined(separator: " | ") + " |"
        }
        let rule = (0..<columns).map { col -> String in
            switch col < table.alignments.count ? table.alignments[col] : nil {
            case .left?: ":---"
            case .center?: ":---:"
            case .right?: "---:"
            case nil: "---"
            }
        }
        return ([row(table.header), "| " + rule.joined(separator: " | ") + " |"] + table.rows.map(row))
            .joined(separator: "\n")
    }

    /// The table as RFC 4180 CSV of each cell's plain text, header first.
    public static func csv(_ table: MarkdownTable) -> String {
        let columns = columnCount(table)
        guard columns > 0 else { return "" }
        func field(_ text: String) -> String {
            guard text.contains(where: { $0 == "," || $0 == "\"" || $0 == "\n" || $0 == "\r" }) else { return text }
            return "\"" + text.replacingOccurrences(of: "\"", with: "\"\"") + "\""
        }
        return ([table.header] + table.rows).map { cells in
            (0..<columns).map { col in field(col < cells.count ? plainText(cells[col]) : "") }.joined(separator: ",")
        }.joined(separator: "\r\n") + "\r\n"
    }

    /// A cell's text without formatting: what a spreadsheet or a column label shows.
    public static func plainText(_ inlines: [MarkdownInline]) -> String {
        inlines.map { inline in
            switch inline {
            case .text(let s), .code(let s), .math(let s), .html(let s): s
            case .emphasis(let c), .strong(let c), .strikethrough(let c), .link(_, _, let c): plainText(c)
            case .image(_, let alt, _): alt
            case .lineBreak: " "
            case .footnoteReference(let n): "[\(n)]"
            }
        }.joined()
    }

    public static func columnCount(_ table: MarkdownTable) -> Int {
        max(table.header.count, table.rows.map(\.count).max() ?? 0)
    }

    private static func markdownInline(_ inlines: [MarkdownInline]) -> String {
        inlines.map { inline in
            switch inline {
            case .text(let s): s.replacingOccurrences(of: "\n", with: " ")
            case .emphasis(let c): "*\(markdownInline(c))*"
            case .strong(let c): "**\(markdownInline(c))**"
            case .strikethrough(let c): "~~\(markdownInline(c))~~"
            case .code(let s): "`\(s)`"
            case .math(let s): "$$\(s)$$"
            case .html(let s): s
            case .image(let url, let alt, _): "![\(alt)](\(url))"
            case .lineBreak: "<br>"
            case .footnoteReference(let n): "[^\(n)]"
            case .link(let url, _, let c):
                if url.hasPrefix(MarkdownSource.citeScheme) {
                    "[\(url.dropFirst(MarkdownSource.citeScheme.count))]"
                } else if url.hasPrefix(MarkdownSource.wikiLinkScheme) {
                    "[[\(String(url.dropFirst(MarkdownSource.wikiLinkScheme.count)).removingPercentEncoding ?? markdownInline(c))]]"
                } else if url.hasPrefix(MarkdownSource.workspaceFileScheme) {
                    markdownInline(c)
                } else {
                    "[\(markdownInline(c))](\(url))"
                }
            }
        }.joined()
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

    public init(idealWidths: [Double], range: ClosedRange<Double>, comfortable: Double) {
        natural = idealWidths.map { min(max($0, range.lowerBound), range.upperBound) }
        minimum = natural.map { min($0, comfortable) }
    }

    /// The narrowest the table can be and still read as a table.
    public var minimumTotal: Double { minimum.reduce(0, +) }

    /// The widths for `available` points: the natural widths grown to fill extra room, shrunk
    /// toward the minimums when short of it, or the minimums when even those don't fit (the
    /// table then scrolls). Nil `available` (an unbounded proposal) gives the natural widths.
    public func resolve(available: Double?) -> [Double] {
        guard let available, available.isFinite else { return natural }
        let naturalTotal = natural.reduce(0, +)
        if available >= naturalTotal {
            guard naturalTotal > 0 else { return natural }
            return natural.map { $0 + ($0 / naturalTotal) * (available - naturalTotal) }
        }
        let slack = zip(natural, minimum).map { $0 - $1 }
        let slackTotal = slack.reduce(0, +)
        guard available > minimumTotal, slackTotal > 0 else { return minimum }
        let deficit = naturalTotal - available
        return zip(natural, slack).map { $0 - deficit * ($1 / slackTotal) }
    }
}
