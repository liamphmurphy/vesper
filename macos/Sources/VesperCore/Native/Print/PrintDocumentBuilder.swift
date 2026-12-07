import Foundation
import VesperClient

/// What the native `/print/knowledge/:id` and `/print/artifacts/:id` screens print, as a
/// `PrintDocument`: the header fields, a saved query's rows and the body split into markdown,
/// callouts and embeds. Core parsing & segmentation delegated to Rust (`domains::knowledge::panels::print_doc`).
public enum PrintDocumentBuilder {

    // MARK: - Callout Tones & Print Segments

    public enum CalloutTone: String, Sendable, Equatable {
        case note, tip, warning, danger, quote

        public static func from(type: String) -> CalloutTone {
            let json = knPanelsCall(op: "print.callout_tone", inputJson: RustBridge.encode(StrReq(text: type)))
            let raw = RustBridge.decode(ToneRes.self, from: json)?.tone ?? "note"
            return CalloutTone(rawValue: raw) ?? .note
        }
    }

    public enum PrintSegment: Sendable, Equatable {
        case markdown(String)
        case callout(calloutType: String, tone: CalloutTone, title: String, body: String)
        case embed(raw: String, fallbackLabel: String, embed: KnowledgeEmbed?)
    }

    private struct StrReq: Encodable { let text: String }
    private struct TextRes: Decodable { let text: String }
    private struct ToneRes: Decodable { let tone: String }
    private struct BoolRes: Decodable { let result: Bool }
    private struct ValReq: Encodable { let value: JSONValue }
    private struct StripHeadingReq: Encodable { let md: String; let title: String }
    private struct EmbedDTO: Encodable {
        let ref: String; let kind: String; let title: String?; let url: String?
        let contentType: String?; let available: Bool
    }
    private struct PrepareReq: Encodable {
        let body: String; let title: String; let embeds: [EmbedDTO]; let stripTitle: Bool
    }
    private struct SegmentDTO: Decodable {
        let kind: String
        let content: String?
        let calloutType: String?
        let tone: String?
        let title: String?
        let body: String?
        let raw: String?
        let fallbackLabel: String?
        let embedIndex: Int?
    }
    private struct PropsReq: Encodable { let properties: [String: JSONValue] }
    private struct KVPairDTO: Decodable { let key: String; let value: JSONValue }
    private struct QueryRowDTO: Encodable { let title: String; let audience: String; let properties: [String: JSONValue] }
    private struct QueryTableReq: Encodable { let rows: [QueryRowDTO]; let hasMore: Bool }
    private struct QueryTableRes: Decodable { let columns: [String]; let rows: [[String]]; let footnote: String? }

    // MARK: - Text Helpers

    public static func formatPropertyValue(_ v: JSONValue) -> String {
        let json = knPanelsCall(op: "print.format_property_value", inputJson: RustBridge.encode(ValReq(value: v)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? ""
    }

    /// Replaces `[[target|label]]` with `label` and `[[folder/Page]]` with `Page`.
    public static func stripWikiBrackets(_ text: String) -> String {
        let json = knPanelsCall(op: "print.strip_wiki_brackets", inputJson: RustBridge.encode(StrReq(text: text)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? text
    }

    /// Drops a leading `# Title` line when it repeats the document's own title header.
    public static func stripDuplicateLeadingHeading(_ md: String, title: String) -> String {
        let json = knPanelsCall(
            op: "print.strip_duplicate_leading_heading",
            inputJson: RustBridge.encode(StripHeadingReq(md: md, title: title))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? md
    }

    /// Strips Obsidian `^block-id` suffixes outside fenced code blocks and inline code spans.
    public static func stripObsidianBlockIds(_ md: String) -> String {
        let json = knPanelsCall(op: "print.strip_obsidian_block_ids", inputJson: RustBridge.encode(StrReq(text: md)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? md
    }

    public static func embedFallbackLabel(_ raw: String) -> String {
        let json = knPanelsCall(op: "print.embed_fallback_label", inputJson: RustBridge.encode(StrReq(text: raw)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? raw
    }

    // MARK: - Knowledge Print Segmentation

    public static func prepareKnowledgePrint(
        body: String,
        title: String,
        embeds: [KnowledgeEmbed] = [],
        stripTitle: Bool = true
    ) -> [PrintSegment] {
        let req = PrepareReq(
            body: body,
            title: title,
            embeds: embeds.map {
                EmbedDTO(
                    ref: $0.ref,
                    kind: $0.kind,
                    title: $0.title,
                    url: $0.url,
                    contentType: $0.contentType,
                    available: $0.available
                )
            },
            stripTitle: stripTitle
        )
        let json = knPanelsCall(op: "print.prepare_knowledge_print", inputJson: RustBridge.encode(req))
        let segs = RustBridge.decode([SegmentDTO].self, from: json, fallback: [])
        return segs.compactMap { s in
            switch s.kind {
            case "markdown":
                return .markdown(s.content ?? "")
            case "callout":
                return .callout(
                    calloutType: s.calloutType ?? "note",
                    tone: CalloutTone(rawValue: s.tone ?? "note") ?? .note,
                    title: s.title ?? "",
                    body: s.body ?? ""
                )
            case "embed":
                let embed: KnowledgeEmbed? = s.embedIndex.flatMap { $0 < embeds.count ? embeds[$0] : nil }
                return .embed(
                    raw: s.raw ?? "",
                    fallbackLabel: s.fallbackLabel ?? "",
                    embed: embed
                )
            default:
                return nil
            }
        }
    }

    // MARK: - Documents

    public static func visibleProperties(_ props: [String: JSONValue]) -> [(String, JSONValue)] {
        let json = knPanelsCall(op: "print.visible_properties", inputJson: RustBridge.encode(PropsReq(properties: props)))
        return RustBridge.decode([KVPairDTO].self, from: json, fallback: []).map { ($0.key, $0.value) }
    }

    /// A Knowledge page in one of its four paper styles. Metadata (the folder and properties) only
    /// when asked for; a saved query's rows print above the body, as they show on the page.
    public static func knowledgeDocument(
        page: KnowledgePage,
        style: KnowledgePrintStyle,
        showMetadata: Bool = false,
        savedQuery: KnowledgePageTable? = nil
    ) -> PrintDocument {
        let title = page.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Untitled" : page.title
        let crumbs = (page.path ?? title).split(separator: "/").map(String.init).filter { !$0.isEmpty }
        var header = PrintHeader(title: title)
        if showMetadata {
            if crumbs.count > 1 { header.folder = crumbs.dropLast().joined(separator: " / ") }
            header.properties = visibleProperties(page.properties).map { key, value in
                if key == "tags", case .array(let tags) = value {
                    return PrintProperty(key: key, value: .tags(tags.map(formatPropertyValue).filter { !$0.isEmpty }))
                }
                let formatted = formatPropertyValue(value)
                return PrintProperty(key: key, value: .text(formatted.isEmpty ? "—" : formatted))
            }
        }
        let query = savedQuery.flatMap { $0.rows.isEmpty ? nil : queryTable($0) }
        let segments = prepareKnowledgePrint(body: page.bodyMd ?? "", title: title, embeds: page.embeds)
        return PrintDocument(title: title, style: style, header: header, query: query, body: blocks(segments))
    }

    /// An artifact version in the Clean style. When the body opens with the title as its own `#`
    /// heading, that heading is the title and the header doesn't repeat it.
    public static func artifactDocument(
        title: String,
        versionLabel: String,
        authorName: String,
        createdAt: String,
        summary: String,
        bodyMarkdown: String
    ) -> PrintDocument {
        let displayTitle = title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Untitled" : title
        let ownTitle = stripDuplicateLeadingHeading(bodyMarkdown, title: displayTitle) != bodyMarkdown
        let metaLine = [versionLabel, authorName, createdAt].filter { !$0.isEmpty }.joined(separator: " · ")
        let trimmedSummary = summary.trimmingCharacters(in: .whitespacesAndNewlines)
        let header = PrintHeader(
            title: ownTitle ? nil : displayTitle,
            metaLine: metaLine.isEmpty ? nil : metaLine,
            summary: trimmedSummary.isEmpty ? nil : trimmedSummary
        )
        return PrintDocument(title: displayTitle, style: .clean, header: header, body: [.markdown(MarkdownParser.parse(bodyMarkdown))])
    }

    static func blocks(_ segments: [PrintSegment]) -> [PrintBlock] {
        segments.map { segment -> PrintBlock in
            switch segment {
            case .markdown(let content):
                return .markdown(MarkdownParser.parse(content))
            case .callout(_, let tone, let title, let body):
                return .callout(tone: tone, title: title, body: MarkdownParser.parse(body))
            case .embed(_, let fallbackLabel, let embed):
                return block(embed: embed, fallbackLabel: fallbackLabel)
            }
        }
    }

    private static func block(embed: KnowledgeEmbed?, fallbackLabel: String) -> PrintBlock {
        guard let e = embed, e.available else {
            return .notice("Embedded reference unavailable: \(fallbackLabel)")
        }
        if let url = e.url, !url.isEmpty, e.kind == "image" || (e.contentType?.hasPrefix("image/") ?? false), isPrintableImageURL(url) {
            return .image(url: url, alt: e.title ?? fallbackLabel)
        }
        if e.kind == "page", let markdown = e.markdown {
            let nested = blocks(prepareKnowledgePrint(body: markdown, title: e.title ?? "", embeds: [], stripTitle: true))
            return .page(caption: e.title, body: nested.isEmpty ? [.notice("Empty page")] : nested)
        }
        let kind: String
        if let ct = e.contentType?.lowercased(), ct == "application/pdf" || ct.hasSuffix("+pdf") {
            kind = "PDF"
        } else if e.kind == "video" || (e.contentType?.hasPrefix("video/") ?? false) {
            kind = "Video"
        } else if e.contentType?.hasPrefix("audio/") ?? false {
            kind = "Audio"
        } else if e.kind == "design" {
            kind = "Design"
        } else {
            kind = "Attachment"
        }
        return .reference(kind: kind, name: e.title ?? fallbackLabel)
    }

    /// The saved query's table as the page shows it: Name, its four most-used properties, Tags
    /// (the first three) and Audience.
    static func queryTable(_ table: KnowledgePageTable) -> PrintQueryTable {
        let req = QueryTableReq(
            rows: table.rows.map {
                QueryRowDTO(title: $0.title, audience: $0.audience.rawValue, properties: $0.properties)
            },
            hasMore: table.hasMore
        )
        let json = knPanelsCall(op: "print.query_table", inputJson: RustBridge.encode(req))
        if let res = RustBridge.decode(QueryTableRes.self, from: json) {
            return PrintQueryTable(columns: res.columns, rows: res.rows, footnote: res.footnote)
        }
        return PrintQueryTable(columns: ["Name", "Tags", "Audience"], rows: [], footnote: nil)
    }

    /// Images the printout can fetch: the server's own paths, the web and inline data. Anything
    /// else (a `file:` URL in pasted markdown) prints as its alt text.
    public static func isPrintableImageURL(_ url: String) -> Bool {
        let json = knPanelsCall(op: "print.is_printable_image_url", inputJson: RustBridge.encode(StrReq(text: url)))
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }
}

// MARK: - Model

/// A printable document: what is printed and in which order, without fonts or colours.
public struct PrintDocument: Sendable, Equatable {
    /// The print job's name and the running header on every page.
    public var title: String
    public var style: KnowledgePrintStyle
    public var header: PrintHeader
    public var query: PrintQueryTable?
    public var body: [PrintBlock]

    public init(title: String, style: KnowledgePrintStyle, header: PrintHeader, query: PrintQueryTable? = nil, body: [PrintBlock]) {
        self.title = title
        self.style = style
        self.header = header
        self.query = query
        self.body = body
    }

    /// Every image the body shows, in order and without repeats, to fetch before laying it out.
    public var imageURLs: [String] {
        var seen = Set<String>()
        var out: [String] = []
        func visit(_ blocks: [PrintBlock]) {
            for block in blocks {
                switch block {
                case .markdown(let doc), .callout(_, _, let doc):
                    for url in doc.imageURLs where PrintDocumentBuilder.isPrintableImageURL(url) && seen.insert(url).inserted { out.append(url) }
                case .image(let url, _):
                    if seen.insert(url).inserted { out.append(url) }
                case .page(_, let nested):
                    visit(nested)
                case .reference, .notice:
                    break
                }
            }
        }
        visit(body)
        return out
    }
}

/// The block above the body. `title` is nil when the body opens with its own title heading.
public struct PrintHeader: Sendable, Equatable {
    public var folder: String?
    public var title: String?
    public var metaLine: String?
    public var summary: String?
    public var properties: [PrintProperty]

    public init(folder: String? = nil, title: String?, metaLine: String? = nil, summary: String? = nil, properties: [PrintProperty] = []) {
        self.folder = folder
        self.title = title
        self.metaLine = metaLine
        self.summary = summary
        self.properties = properties
    }
}

public struct PrintProperty: Sendable, Equatable {
    public enum Value: Sendable, Equatable {
        case text(String)
        case tags([String])
    }

    public var key: String
    public var value: Value

    public init(key: String, value: Value) {
        self.key = key
        self.value = value
    }
}

/// A saved query's rows as plain strings, one per column, header included in `columns`.
public struct PrintQueryTable: Sendable, Equatable {
    public var columns: [String]
    public var rows: [[String]]
    /// Said under the table when the server returned only the first rows.
    public var footnote: String?

    public init(columns: [String], rows: [[String]], footnote: String? = nil) {
        self.columns = columns
        self.rows = rows
        self.footnote = footnote
    }
}

public indirect enum PrintBlock: Sendable, Equatable {
    case markdown(MarkdownDocument)
    /// An Obsidian `> [!type] Title` callout, its body parsed on its own.
    case callout(tone: PrintDocumentBuilder.CalloutTone, title: String, body: MarkdownDocument)
    /// A standalone `![[image]]` embed.
    case image(url: String, alt: String)
    /// An embedded page, its body split the same way as the page's own.
    case page(caption: String?, body: [PrintBlock])
    /// An embed that prints as a labelled reference (a PDF, a video, a design).
    case reference(kind: String, name: String)
    /// A muted line in place of something that can't print ("Empty page", a missing embed).
    case notice(String)
}
