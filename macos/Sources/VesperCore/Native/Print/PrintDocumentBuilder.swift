import Foundation
import VesperClient

/// What the native `/print/knowledge/:id` and `/print/artifacts/:id` screens print, as a
/// `PrintDocument`: the header fields, a saved query's rows and the body split into markdown,
/// callouts and embeds. Core parsing & segmentation delegated to Rust (`domains::knowledge::panels::print_doc`).
public enum PrintDocumentBuilder {

    // MARK: - Callout Tones & Print Segments

    public typealias CalloutTone = KlCalloutTone

    public enum PrintSegment: Sendable, Equatable {
        case markdown(String)
        case callout(calloutType: String, tone: CalloutTone, title: String, body: String)
        case embed(raw: String, fallbackLabel: String, embed: KnowledgeEmbed?)
    }

    private static func encodeJSON<T: Encodable>(_ value: T, fallback: String) -> String {
        guard let data = try? JSONEncoder().encode(value),
              let str = String(data: data, encoding: .utf8) else {
            return fallback
        }
        return str
    }

    // MARK: - Text Helpers

    public static func formatPropertyValue(_ v: JSONValue) -> String {
        klPrintFormatPropertyValue(valueJson: encodeJSON(v, fallback: "null"))
    }

    /// Replaces `[[target|label]]` with `label` and `[[folder/Page]]` with `Page`.
    public static func stripWikiBrackets(_ text: String) -> String {
        klPrintStripWikiBrackets(text: text)
    }

    /// Drops a leading `# Title` line when it repeats the document's own title header.
    public static func stripDuplicateLeadingHeading(_ md: String, title: String) -> String {
        klPrintStripDuplicateLeadingHeading(md: md, title: title)
    }

    /// Strips Obsidian `^block-id` suffixes outside fenced code blocks and inline code spans.
    public static func stripObsidianBlockIds(_ md: String) -> String {
        klPrintStripObsidianBlockIds(md: md)
    }

    public static func embedFallbackLabel(_ raw: String) -> String {
        klPrintEmbedFallbackLabel(raw: raw)
    }

    // MARK: - Knowledge Print Segmentation

    public static func prepareKnowledgePrint(
        body: String,
        title: String,
        embeds: [KnowledgeEmbed] = [],
        stripTitle: Bool = true
    ) -> [PrintSegment] {
        let rustEmbeds = embeds.map {
            KlPrintEmbedInput(
                embedRef: $0.ref,
                kind: $0.kind,
                title: $0.title,
                url: $0.url,
                contentType: $0.contentType,
                available: $0.available
            )
        }
        return klPrintPrepareKnowledgePrint(
            body: body,
            title: title,
            embeds: rustEmbeds,
            stripTitle: stripTitle
        ).map { seg in
            switch seg {
            case .markdown(let content):
                return .markdown(content)
            case .callout(let calloutType, let tone, let title, let body):
                return .callout(calloutType: calloutType, tone: tone, title: title, body: body)
            case .embed(let raw, let fallbackLabel, let embedIndex):
                let embed: KnowledgeEmbed? = embedIndex.flatMap { idx in
                    let i = Int(idx)
                    return i < embeds.count ? embeds[i] : nil
                }
                return .embed(raw: raw, fallbackLabel: fallbackLabel, embed: embed)
            }
        }
    }

    // MARK: - Documents

    public static func visibleProperties(_ props: [String: JSONValue]) -> [(String, JSONValue)] {
        klPrintVisiblePropertyKeys(keys: Array(props.keys)).compactMap { k in
            props[k].map { (k, $0) }
        }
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
        let rustRows = table.rows.map {
            KlPrintQueryRowInput(
                title: $0.title,
                audience: $0.audience.rawValue,
                propertiesJson: encodeJSON($0.properties, fallback: "{}")
            )
        }
        return klPrintQueryTable(rows: rustRows, hasMore: table.hasMore)
    }

    /// Images the printout can fetch: the server's own paths, the web and inline data. Anything
    /// else (a `file:` URL in pasted markdown) prints as its alt text.
    public static func isPrintableImageURL(_ url: String) -> Bool {
        klPrintIsPrintableImageUrl(url: url)
    }
}

extension KlCalloutTone: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .note: "note"
        case .tip: "tip"
        case .warning: "warning"
        case .danger: "danger"
        case .quote: "quote"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "note": self = .note
        case "tip": self = .tip
        case "warning": self = .warning
        case "danger": self = .danger
        case "quote": self = .quote
        default: return nil
        }
    }

    public static func from(type: String) -> KlCalloutTone {
        klPrintCalloutTone(rawType: type)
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
public typealias PrintQueryTable = KlPrintQueryTable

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
