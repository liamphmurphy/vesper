import Foundation
import VesperClient

// MARK: - Docs Review, Outline, Quote Matching & Export Logic

public typealias DocReviewDecision = KlDocReviewDecision

extension KlDocReviewDecision: RawRepresentable, Codable {
    public var rawValue: String {
        switch self {
        case .accept: "accept"
        case .reject: "reject"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "accept": self = .accept
        case "reject": self = .reject
        default: return nil
        }
    }
}

public enum DocReviewSegment: Sendable, Equatable, Identifiable {
    case same(index: Int, blocks: [String])
    case change(id: Int, before: [String], after: [String])

    public var id: String {
        switch self {
        case .same(let idx, _): "same-\(idx)"
        case .change(let cid, _, _): "change-\(cid)"
        }
    }
}

public struct DocHeadingItem: Sendable, Equatable, Hashable, Identifiable, Codable {
    public let index: Int
    public let level: Int
    public let text: String

    public var id: String { "doc-h-\(index)" }

    public init(index: Int, level: Int, text: String) {
        self.index = index
        self.level = level
        self.text = text
    }
}

public struct DocQuoteRange: Sendable, Equatable, Codable {
    public let start: Int
    public let end: Int

    public init(start: Int, end: Int) {
        self.start = start
        self.end = end
    }
}

public struct DocPersonaMention: Sendable, Equatable {
    public let instruction: String
    public let afterContext: String
    public let lineRange: NSRange

    public init(instruction: String, afterContext: String, lineRange: NSRange) {
        self.instruction = instruction
        self.afterContext = afterContext
        self.lineRange = lineRange
    }
}

public enum DocEditorLogic: Sendable {
    private static func toRustSegments(_ segments: [DocReviewSegment]) -> [KlDocReviewSegment] {
        segments.map { seg in
            switch seg {
            case .same(let idx, let blocks):
                return .same(index: Int64(idx), blocks: blocks)
            case .change(let cid, let before, let after):
                return .change(id: Int64(cid), before: before, after: after)
            }
        }
    }

    private static func toRustDecisions(_ decisions: [Int: DocReviewDecision]) -> [KlDocReviewDecisionEntry] {
        decisions.map { KlDocReviewDecisionEntry(id: Int64($0.key), decision: $0.value) }
    }

    /// The version a persona's changes are counted from: the person's own last edit, or the last
    /// version they finished reviewing, whichever is newer.
    public static func reviewBase(versions: [API.ChatCanvasVersion], reviewedSeq: Int = 0) -> Int {
        Int(klDocReviewBase(
            versions: versions.map { KlDocVersionInput(authorType: $0.authorType.rawValue, seq: Int64($0.seq)) },
            reviewedSeq: Int64(reviewedSeq)
        ))
    }

    /// Splits a Markdown document into top-level blocks (headings, paragraphs, lists, tables,
    /// fenced code blocks, blockquotes, horizontal rules) so review changes group naturally.
    public static func splitMarkdownBlocks(_ markdown: String) -> [String] {
        klDocSplitMarkdownBlocks(markdown: markdown)
    }

    /// Computes block-level diff segments between `base` and `head`, matching `web/lib/doc-review.ts`.
    public static func reviewSegments(base: String, head: String) -> [DocReviewSegment] {
        klDocReviewSegments(base: base, head: head).map { seg in
            switch seg {
            case .same(let idx, let blocks):
                return .same(index: Int(idx), blocks: blocks)
            case .change(let cid, let before, let after):
                return .change(id: Int(cid), before: before, after: after)
            }
        }
    }

    public static func resolveReview(
        segments: [DocReviewSegment],
        decisions: [Int: DocReviewDecision]
    ) -> String {
        klDocResolveReview(segments: toRustSegments(segments), decisions: toRustDecisions(decisions))
    }

    public static func reviewNote(
        segments: [DocReviewSegment],
        decisions: [Int: DocReviewDecision],
        persona: String
    ) -> String {
        klDocReviewNote(segments: toRustSegments(segments), decisions: toRustDecisions(decisions), persona: persona)
    }

    /// Plain-text headings in document order.
    public static func outlineOf(_ body: String) -> [DocHeadingItem] {
        klDocOutlineOf(body: body).map {
            DocHeadingItem(index: Int($0.index), level: Int($0.level), text: $0.text)
        }
    }

    public static func stripInlineMarkdown(_ md: String) -> String {
        klDocStripInlineMarkdown(md: md)
    }

    /// Locates a plain-text selection inside Markdown source (skipping inline syntax markers),
    /// returning UTF-16 offsets (matching the server's `ChatCanvasAnchor` UTF-16 convention).
    public static func locateQuote(in markdown: String, quote: String, nearUTF16: Int = 0) -> DocQuoteRange? {
        klDocLocateQuote(markdown: markdown, quote: quote, nearUtf16: Int64(nearUTF16)).map {
            DocQuoteRange(start: Int($0.start), end: Int($0.end))
        }
    }

    /// Detects a standalone `@PersonaName instruction` paragraph on the current line.
    public static func detectPersonaMention(in text: String, cursorUTF16: Int, personaName: String) -> DocPersonaMention? {
        klDocDetectPersonaMention(text: text, cursorUtf16: Int64(cursorUTF16), personaName: personaName).map {
            DocPersonaMention(
                instruction: $0.instruction,
                afterContext: $0.afterContext,
                lineRange: NSRange(location: Int($0.lineLocation), length: Int($0.lineLength))
            )
        }
    }

    /// Sanitizes a document title for saving to disk.
    public static func sanitizedFileName(_ title: String, ext: String) -> String {
        klDocSanitizedFileName(title: title, ext: ext)
    }

    /// Renders basic semantic HTML from Markdown for rich-text clipboard copy and print/PDF export.
    public static func renderHTML(markdown: String, title: String) -> String {
        klDocRenderHtml(markdown: markdown, title: title)
    }

    // MARK: - DOCX Export (Rust OpenXML + ZIP)

    /// Exports a Markdown document to a valid Word `.docx` binary archive (headings, inline marks,
    /// links, bullet/ordered/task lists, blockquotes, code blocks, tables, horizontal rules).
    public static func exportDocx(markdown: String, title: String) -> Data {
        klDocExportDocx(markdown: markdown, title: title)
    }
}
