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
        if let url = e.url, !url.isEmpty, e.kind == "image" || (e.contentType?.hasPrefix("image/") ?? false), klPrintIsPrintableImageUrl(url: url) {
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
}

// MARK: - Model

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
