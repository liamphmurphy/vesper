import Foundation

/// Parsed markdown, in the shape `web/components/domain/markdown.tsx` renders: GFM blocks and
/// inlines, `$$` math, and footnotes gathered at the end numbered by first reference (as
/// remark-rehype lists them). Wiki links, ticket keys and citations are links with the
/// `wikilink:` and `cite:` schemes (`MarkdownSource`).
public struct MarkdownDocument: Sendable, Equatable {
    public var blocks: [MarkdownBlock]
    /// Footnote definitions in reference order; `number` is what the reference shows.
    public var footnotes: [MarkdownFootnote]

    public init(blocks: [MarkdownBlock], footnotes: [MarkdownFootnote] = []) {
        self.blocks = blocks
        self.footnotes = footnotes
    }
}

public struct MarkdownFootnote: Sendable, Equatable {
    public var number: Int
    public var blocks: [MarkdownBlock]

    public init(number: Int, blocks: [MarkdownBlock]) {
        self.number = number
        self.blocks = blocks
    }
}

public indirect enum MarkdownBlock: Sendable, Equatable {
    case paragraph([MarkdownInline])
    case heading(level: Int, [MarkdownInline])
    case blockquote([MarkdownBlock])
    case list(MarkdownList)
    /// A fenced or indented block; `info` is the fence's info string ("go", "ts title").
    case code(info: String, code: String)
    /// A `$$` display formula, shown as its TeX source.
    case math(String)
    /// Raw HTML, which the web escapes and shows as text.
    case html(String)
    case thematicBreak
    case table(MarkdownTable)
}

public struct MarkdownList: Sendable, Equatable {
    public var ordered: Bool
    public var start: Int
    public var items: [MarkdownListItem]

    public init(ordered: Bool, start: Int = 1, items: [MarkdownListItem]) {
        self.ordered = ordered
        self.start = start
        self.items = items
    }
}

public struct MarkdownListItem: Sendable, Equatable {
    /// A task list item's checkbox; nil for an ordinary item.
    public var checked: Bool?
    public var blocks: [MarkdownBlock]

    public init(checked: Bool? = nil, blocks: [MarkdownBlock]) {
        self.checked = checked
        self.blocks = blocks
    }
}

public enum MarkdownAlignment: String, Sendable, Equatable {
    case left, center, right
}

public struct MarkdownTable: Sendable, Equatable {
    /// One per column; nil leaves the column's text at its natural (leading) alignment.
    public var alignments: [MarkdownAlignment?]
    public var header: [[MarkdownInline]]
    public var rows: [[[MarkdownInline]]]

    public init(alignments: [MarkdownAlignment?], header: [[MarkdownInline]], rows: [[[MarkdownInline]]]) {
        self.alignments = alignments
        self.header = header
        self.rows = rows
    }
}

public indirect enum MarkdownInline: Sendable, Equatable {
    /// Text; a soft line break is a "\n" in it.
    case text(String)
    case emphasis([MarkdownInline])
    case strong([MarkdownInline])
    case strikethrough([MarkdownInline])
    case code(String)
    case math(String)
    case link(url: String, title: String?, [MarkdownInline])
    case image(url: String, alt: String, title: String?)
    case lineBreak
    case html(String)
    case footnoteReference(Int)
}

/// A code block, for highlighting and Copy.
/// A piece of math in a document: display (a `$$` block) or inline (a `$$x$$` span).
public struct MarkdownMath: Sendable, Hashable {
    public var tex: String
    public var display: Bool

    public init(tex: String, display: Bool) {
        self.tex = tex
        self.display = display
    }
}

public struct MarkdownCodeBlock: Sendable, Hashable {
    public var code: String
    /// Shiki's language from the fence, nil for plain text.
    public var language: String?

    public init(code: String, language: String?) {
        self.code = code
        self.language = language
    }
}

extension MarkdownDocument {
    /// Every block, depth first in reading order, footnotes last: the order the renderer numbers
    /// code blocks in.
    public var allBlocks: [MarkdownBlock] {
        func walk(_ blocks: [MarkdownBlock]) -> [MarkdownBlock] {
            blocks.flatMap { block -> [MarkdownBlock] in
                switch block {
                case .blockquote(let inner): return [block] + walk(inner)
                case .list(let list): return [block] + list.items.flatMap { walk($0.blocks) }
                default: return [block]
                }
            }
        }
        return walk(blocks) + footnotes.flatMap { walk($0.blocks) }
    }

    /// The code blocks, indexed as `MarkdownRenderOptions.highlights` keys them.
    public var codeBlocks: [MarkdownCodeBlock] {
        allBlocks.compactMap { block in
            guard case .code(let info, let code) = block else { return nil }
            return MarkdownCodeBlock(code: code, language: MarkdownSource.language(fromFence: info))
        }
    }

    /// Every inline, depth first (paragraphs, headings, table cells, link text).
    public var allInlines: [MarkdownInline] {
        func walk(_ inlines: [MarkdownInline]) -> [MarkdownInline] {
            inlines.flatMap { inline -> [MarkdownInline] in
                switch inline {
                case .emphasis(let c), .strong(let c), .strikethrough(let c), .link(_, _, let c): return [inline] + walk(c)
                default: return [inline]
                }
            }
        }
        return allBlocks.flatMap { block -> [MarkdownInline] in
            switch block {
            case .paragraph(let inlines), .heading(_, let inlines): return walk(inlines)
            case .table(let table): return ([table.header] + table.rows).flatMap { $0.flatMap(walk) }
            default: return []
            }
        }
    }

    /// The `[[refs]]` to resolve with GET /knowledge/resolve, each once, in order.
    public var wikiRefs: [String] {
        var out: [String] = []
        for case .link(let url, _, _) in allInlines where url.hasPrefix(MarkdownSource.wikiLinkScheme) {
            let ref = String(url.dropFirst(MarkdownSource.wikiLinkScheme.count)).removingPercentEncoding ?? ""
            if !ref.isEmpty && !out.contains(ref) { out.append(ref) }
        }
        return out
    }

    /// Image URLs, each once, in order.
    public var imageURLs: [String] {
        var out: [String] = []
        for case .image(let url, _, _) in allInlines where !out.contains(url) { out.append(url) }
        return out
    }

    /// The math to draw, each once, in order: `$$` blocks (display) then `$$x$$` spans (inline).
    public var mathExpressions: [MarkdownMath] {
        var out: [MarkdownMath] = []
        for case .math(let tex) in allBlocks where !out.contains(MarkdownMath(tex: tex, display: true)) {
            out.append(MarkdownMath(tex: tex, display: true))
        }
        for case .math(let tex) in allInlines where !out.contains(MarkdownMath(tex: tex, display: false)) {
            out.append(MarkdownMath(tex: tex, display: false))
        }
        return out
    }

    /// Whether `MarkdownRenderer.render` produces width-dependent attributed text that cannot be
    /// adjusted in-place via code-header tab stops alone (tables, loaded images, or loaded display math).
    /// Plain prose, headings, lists, blockquotes, inline code, links, footnotes, and code blocks
    /// produce identical attributed text across container widths so split-view/window resizes do not
    /// need to rebuild `NSAttributedString` or replace TextKit storage.
    public func requiresRerenderOnWidthChange(
        loadedImageURLs: Set<String>,
        loadedDisplayMath: Set<String>
    ) -> Bool {
        for block in allBlocks {
            switch block {
            case .table:
                return true
            case .math(let tex):
                if loadedDisplayMath.contains(tex) { return true }
            default:
                break
            }
        }
        if !loadedImageURLs.isEmpty {
            for case .image(let url, _, _) in allInlines {
                if loadedImageURLs.contains(url) { return true }
            }
        }
        return false
    }
}

// MARK: - Block Segmentation for Native Overflow Views

/// Segment of a `MarkdownDocument` used by `MarkdownView` so wide code fences and tables can
/// render in horizontally scrollable native cards without disturbing surrounding TextKit 2 prose.
public enum MarkdownViewSegment: Sendable, Equatable {
    /// Contiguous rich-text blocks rendered in `MarkdownTextView`, with `codeIndexMap[local]`
    /// mapping each code block inside `document` back to its index in the parent document.
    case rich(document: MarkdownDocument, codeIndexMap: [Int])
    case codeBlock(index: Int, info: String, code: String)
    case table(MarkdownTable)
    case baseBlock(spec: String)
    case sheetRangeBlock(spec: String)
    case sheetChartBlock(spec: String)
}

public enum MarkdownViewSegmenter: Sendable {
    /// Splits top-level code fences, tables, and/or ```base / ```sheet-range / ```sheet-chart blocks
    /// out of `document` while keeping exact global code-block indices so Shiki highlights, Copy,
    /// and fold toggles line up across all segments.
    public static func segment(
        _ document: MarkdownDocument,
        extractCodeBlocks: Bool,
        extractTables: Bool,
        extractBaseBlocks: Bool = false
    ) -> [MarkdownViewSegment] {
        guard extractCodeBlocks || extractTables || extractBaseBlocks else {
            return [.rich(document: document, codeIndexMap: Array(0..<document.codeBlocks.count))]
        }
        let hasExtractable = document.blocks.contains { block in
            switch block {
            case .code(let info, _): return extractCodeBlocks || (extractBaseBlocks && (isBaseFence(info) || isSheetRangeFence(info) || isSheetChartFence(info)))
            case .table: return extractTables
            default: return false
            }
        }
        guard hasExtractable else {
            return [.rich(document: document, codeIndexMap: Array(0..<document.codeBlocks.count))]
        }

        var segments: [MarkdownViewSegment] = []
        var pendingBlocks: [MarkdownBlock] = []
        var pendingCodeIndices: [Int] = []
        var nextCodeIndex = 0

        func flushRich(footnotes: [MarkdownFootnote] = []) {
            guard !pendingBlocks.isEmpty || !footnotes.isEmpty else { return }
            var indices = pendingCodeIndices
            if !footnotes.isEmpty {
                for note in footnotes {
                    for b in note.blocks {
                        let count = codeBlockCount(in: b)
                        if count > 0 {
                            indices.append(contentsOf: nextCodeIndex..<(nextCodeIndex + count))
                            nextCodeIndex += count
                        }
                    }
                }
            }
            segments.append(.rich(
                document: MarkdownDocument(blocks: pendingBlocks, footnotes: footnotes),
                codeIndexMap: indices
            ))
            pendingBlocks = []
            pendingCodeIndices = []
        }

        for block in document.blocks {
            switch block {
            case .code(let info, let code) where extractBaseBlocks && isBaseFence(info):
                flushRich()
                segments.append(.baseBlock(spec: code))
                nextCodeIndex += 1
            case .code(let info, let code) where extractBaseBlocks && isSheetRangeFence(info):
                flushRich()
                segments.append(.sheetRangeBlock(spec: code))
                nextCodeIndex += 1
            case .code(let info, let code) where extractBaseBlocks && isSheetChartFence(info):
                flushRich()
                segments.append(.sheetChartBlock(spec: code))
                nextCodeIndex += 1
            case .code(let info, let code) where extractCodeBlocks:
                flushRich()
                segments.append(.codeBlock(index: nextCodeIndex, info: info, code: code))
                nextCodeIndex += 1
            case .table(let table) where extractTables:
                flushRich()
                segments.append(.table(table))
            default:
                let count = codeBlockCount(in: block)
                if count > 0 {
                    pendingCodeIndices.append(contentsOf: nextCodeIndex..<(nextCodeIndex + count))
                    nextCodeIndex += count
                }
                pendingBlocks.append(block)
            }
        }
        flushRich(footnotes: document.footnotes)
        return segments
    }

    private static func fenceLang(_ info: String) -> String? {
        info
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: \.isWhitespace)
            .first
            .map { String($0).lowercased() }
    }

    private static func isBaseFence(_ info: String) -> Bool {
        fenceLang(info) == "base"
    }

    private static func isSheetRangeFence(_ info: String) -> Bool {
        fenceLang(info) == "sheet-range"
    }

    private static func isSheetChartFence(_ info: String) -> Bool {
        fenceLang(info) == "sheet-chart"
    }

    private static func codeBlockCount(in block: MarkdownBlock) -> Int {
        switch block {
        case .code: return 1
        case .blockquote(let inner): return inner.reduce(0) { $0 + codeBlockCount(in: $1) }
        case .list(let list): return list.items.reduce(0) { $0 + $1.blocks.reduce(0) { $0 + codeBlockCount(in: $1) } }
        default: return 0
        }
    }
}

// MARK: - Snapshots

extension MarkdownDocument {
    /// The document as JSON-compatible values in the normalized mdast shape
    /// `web/scripts/markdown-fixtures.mjs` writes, so tests compare the two renderers' structure.
    public func snapshot() -> [String: Any] {
        [
            "type": "root",
            "children": blocks.map(\.snapshot),
            "footnotes": footnotes.map { ["type": "footnote", "n": $0.number, "children": $0.blocks.map(\.snapshot)] as [String: Any] },
        ]
    }
}

extension MarkdownBlock {
    var snapshot: [String: Any] {
        switch self {
        case .paragraph(let inlines): return ["type": "paragraph", "children": inlines.map(\.snapshot)]
        case .heading(let level, let inlines): return ["type": "heading", "depth": level, "children": inlines.map(\.snapshot)]
        case .blockquote(let blocks): return ["type": "blockquote", "children": blocks.map(\.snapshot)]
        case .list(let list):
            var node: [String: Any] = ["type": "list", "ordered": list.ordered]
            if list.ordered { node["start"] = list.start }
            node["children"] = list.items.map { item -> [String: Any] in
                var node: [String: Any] = ["type": "listItem", "children": item.blocks.map(\.snapshot)]
                if let checked = item.checked { node["checked"] = checked }
                return node
            }
            return node
        case .code(let info, let code): return ["type": "code", "info": info, "value": code]
        case .math(let tex): return ["type": "math", "value": tex]
        case .html(let html): return ["type": "html", "value": html]
        case .thematicBreak: return ["type": "thematicBreak"]
        case .table(let table):
            let row = { (cells: [[MarkdownInline]]) -> [String: Any] in
                ["type": "tableRow", "children": cells.map { ["type": "tableCell", "children": $0.map(\.snapshot)] as [String: Any] }]
            }
            return [
                "type": "table",
                "align": table.alignments.map { $0.map { $0.rawValue as Any } ?? NSNull() },
                "children": [row(table.header)] + table.rows.map(row),
            ]
        }
    }
}

extension MarkdownInline {
    var snapshot: [String: Any] {
        switch self {
        case .text(let text): return ["type": "text", "value": text]
        case .emphasis(let inlines): return ["type": "emphasis", "children": inlines.map(\.snapshot)]
        case .strong(let inlines): return ["type": "strong", "children": inlines.map(\.snapshot)]
        case .strikethrough(let inlines): return ["type": "delete", "children": inlines.map(\.snapshot)]
        case .code(let code): return ["type": "inlineCode", "value": code]
        case .math(let tex): return ["type": "inlineMath", "value": tex]
        case .link(let url, let title, let inlines):
            var node: [String: Any] = ["type": "link", "url": url, "children": inlines.map(\.snapshot)]
            if let title, !title.isEmpty { node["title"] = title }
            return node
        case .image(let url, let alt, let title):
            var node: [String: Any] = ["type": "image", "url": url, "alt": alt]
            if let title, !title.isEmpty { node["title"] = title }
            return node
        case .lineBreak: return ["type": "break"]
        case .html(let html): return ["type": "html", "value": html]
        case .footnoteReference(let number): return ["type": "footnoteReference", "n": number]
        }
    }
}
