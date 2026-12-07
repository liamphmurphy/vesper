import Foundation
import VesperClient

/// Parses markdown into a `MarkdownDocument` with the Rust client core (`rust/vesper-client`,
/// `markdown` module): the web's source rewrites, then a GFM parse with the extensions remark-gfm
/// gives the web (tables, task lists, strikethrough, autolink literals, footnotes).
public enum MarkdownParser {
    /// Parses markdown as the web renders it. In chat, bare ticket keys become `[[links]]` and `[n]`
    /// becomes a citation for the numbers in `citations`.
    public static func parse(_ markdown: String, chat: Bool = false, citations: [Int] = []) -> MarkdownDocument {
        let doc = parseMarkdown(markdown: markdown, chat: chat, citations: citations.map(Int64.init))
        return MarkdownDocument(
            blocks: doc.blocks.map(block),
            footnotes: doc.footnotes.map { MarkdownFootnote(number: Int($0.number), blocks: $0.blocks.map(block)) }
        )
    }

    // MARK: Rust records to the Swift model

    private static func block(_ b: MdBlock) -> MarkdownBlock {
        switch b {
        case .paragraph(let inlines): return .paragraph(inlines.map(inline))
        case .heading(let level, let inlines): return .heading(level: Int(level), inlines.map(inline))
        case .blockquote(let blocks): return .blockquote(blocks.map(block))
        case .list(let list):
            return .list(MarkdownList(
                ordered: list.ordered,
                start: Int(list.start),
                items: list.items.map { MarkdownListItem(checked: $0.checked, blocks: $0.blocks.map(block)) }
            ))
        case .code(let info, let code): return .code(info: info, code: code)
        case .math(let tex): return .math(tex)
        case .html(let html): return .html(html)
        case .thematicBreak: return .thematicBreak
        case .table(let table):
            return .table(MarkdownTable(
                alignments: table.alignments.map { $0.map(alignment) },
                header: table.header.map { $0.map(inline) },
                rows: table.rows.map { $0.map { $0.map(inline) } }
            ))
        }
    }

    private static func alignment(_ a: MdAlignment) -> MarkdownAlignment {
        switch a {
        case .left: return .left
        case .center: return .center
        case .right: return .right
        }
    }

    private static func inline(_ i: MdInline) -> MarkdownInline {
        switch i {
        case .text(let text): return .text(text)
        case .emphasis(let children): return .emphasis(children.map(inline))
        case .strong(let children): return .strong(children.map(inline))
        case .strikethrough(let children): return .strikethrough(children.map(inline))
        case .code(let code): return .code(code)
        case .math(let tex): return .math(tex)
        case .link(let url, let title, let children): return .link(url: url, title: title, children.map(inline))
        case .image(let url, let alt, let title): return .image(url: url, alt: alt, title: title)
        case .lineBreak: return .lineBreak
        case .html(let html): return .html(html)
        case .footnoteReference(let number): return .footnoteReference(Int(number))
        }
    }
}
