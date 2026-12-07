import Foundation
import VesperClient

// MARK: - Docs Review, Outline, Quote Matching & Export Logic

public enum DocReviewDecision: String, Sendable, Equatable, Codable {
    case accept
    case reject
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
    private struct VersionDTO: Encodable { let authorType: String; let seq: Int }
    private struct ReviewBaseReq: Encodable { let versions: [VersionDTO]; let reviewedSeq: Int }
    private struct SeqRes: Decodable { let seq: Int }
    private struct MdReq: Encodable { let markdown: String }
    private struct TextRes: Decodable { let text: String }
    private struct MdRes: Decodable { let markdown: String }
    private struct NoteRes: Decodable { let note: String }
    private struct BaseHeadReq: Encodable { let base: String; let head: String }
    private struct SegmentDTO: Codable {
        let kind: String
        let index: Int?
        let blocks: [String]?
        let id: Int?
        let before: [String]?
        let after: [String]?
    }
    private struct ResolveReq: Encodable { let segments: [SegmentDTO]; let decisions: [String: String] }
    private struct ReviewNoteReq: Encodable { let segments: [SegmentDTO]; let decisions: [String: String]; let persona: String }
    private struct LocateQuoteReq: Encodable { let markdown: String; let quote: String; let nearUtf16: Int }
    private struct MentionReq: Encodable { let text: String; let cursorUtf16: Int; let personaName: String }
    private struct MentionRes: Decodable { let instruction: String; let afterContext: String; let lineLocation: Int; let lineLength: Int }
    private struct FileNameReq: Encodable { let title: String; let ext: String }
    private struct FileNameRes: Decodable { let fileName: String }
    private struct RenderReq: Encodable { let markdown: String; let title: String }
    private struct HtmlRes: Decodable { let html: String }
    private struct DocxRes: Decodable { let docxBase64: String }

    private static func encodeSegments(_ segments: [DocReviewSegment]) -> [SegmentDTO] {
        segments.map { seg in
            switch seg {
            case .same(let idx, let blocks):
                return SegmentDTO(kind: "same", index: idx, blocks: blocks, id: nil, before: nil, after: nil)
            case .change(let cid, let before, let after):
                return SegmentDTO(kind: "change", index: nil, blocks: nil, id: cid, before: before, after: after)
            }
        }
    }

    private static func encodeDecisions(_ decisions: [Int: DocReviewDecision]) -> [String: String] {
        Dictionary(uniqueKeysWithValues: decisions.map { (String($0.key), $0.value.rawValue) })
    }

    /// The version a persona's changes are counted from: the person's own last edit, or the last
    /// version they finished reviewing, whichever is newer.
    public static func reviewBase(versions: [API.ChatCanvasVersion], reviewedSeq: Int = 0) -> Int {
        let req = ReviewBaseReq(
            versions: versions.map { VersionDTO(authorType: $0.authorType.rawValue, seq: $0.seq) },
            reviewedSeq: reviewedSeq
        )
        let json = knPanelsCall(op: "doc.review_base", inputJson: RustBridge.encode(req))
        return RustBridge.decode(SeqRes.self, from: json)?.seq ?? reviewedSeq
    }

    /// Splits a Markdown document into top-level blocks (headings, paragraphs, lists, tables,
    /// fenced code blocks, blockquotes, horizontal rules) so review changes group naturally.
    public static func splitMarkdownBlocks(_ markdown: String) -> [String] {
        let json = knPanelsCall(op: "doc.split_markdown_blocks", inputJson: RustBridge.encode(MdReq(markdown: markdown)))
        return RustBridge.decode([String].self, from: json, fallback: [])
    }

    /// Computes block-level diff segments between `base` and `head`, matching `web/lib/doc-review.ts`.
    public static func reviewSegments(base: String, head: String) -> [DocReviewSegment] {
        let json = knPanelsCall(op: "doc.review_segments", inputJson: RustBridge.encode(BaseHeadReq(base: base, head: head)))
        let dtos = RustBridge.decode([SegmentDTO].self, from: json, fallback: [])
        return dtos.compactMap { dto in
            switch dto.kind {
            case "same":
                return .same(index: dto.index ?? 0, blocks: dto.blocks ?? [])
            case "change":
                return .change(id: dto.id ?? 0, before: dto.before ?? [], after: dto.after ?? [])
            default:
                return nil
            }
        }
    }

    public static func resolveReview(
        segments: [DocReviewSegment],
        decisions: [Int: DocReviewDecision]
    ) -> String {
        let req = ResolveReq(segments: encodeSegments(segments), decisions: encodeDecisions(decisions))
        let json = knPanelsCall(op: "doc.resolve_review", inputJson: RustBridge.encode(req))
        return RustBridge.decode(MdRes.self, from: json)?.markdown ?? ""
    }

    public static func reviewNote(
        segments: [DocReviewSegment],
        decisions: [Int: DocReviewDecision],
        persona: String
    ) -> String {
        let req = ReviewNoteReq(segments: encodeSegments(segments), decisions: encodeDecisions(decisions), persona: persona)
        let json = knPanelsCall(op: "doc.review_note", inputJson: RustBridge.encode(req))
        return RustBridge.decode(NoteRes.self, from: json)?.note ?? ""
    }

    /// Plain-text headings in document order.
    public static func outlineOf(_ body: String) -> [DocHeadingItem] {
        let json = knPanelsCall(op: "doc.outline_of", inputJson: RustBridge.encode(MdReq(markdown: body)))
        return RustBridge.decode([DocHeadingItem].self, from: json, fallback: [])
    }

    public static func stripInlineMarkdown(_ md: String) -> String {
        let json = knPanelsCall(op: "doc.strip_inline_markdown", inputJson: RustBridge.encode(MdReq(markdown: md)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? md
    }

    /// Locates a plain-text selection inside Markdown source (skipping inline syntax markers),
    /// returning UTF-16 offsets (matching the server's `ChatCanvasAnchor` UTF-16 convention).
    public static func locateQuote(in markdown: String, quote: String, nearUTF16: Int = 0) -> DocQuoteRange? {
        let req = LocateQuoteReq(markdown: markdown, quote: quote, nearUtf16: nearUTF16)
        let json = knPanelsCall(op: "doc.locate_quote", inputJson: RustBridge.encode(req))
        return RustBridge.decode(DocQuoteRange?.self, from: json) ?? nil
    }

    /// Detects a standalone `@PersonaName instruction` paragraph on the current line.
    public static func detectPersonaMention(in text: String, cursorUTF16: Int, personaName: String) -> DocPersonaMention? {
        let req = MentionReq(text: text, cursorUtf16: cursorUTF16, personaName: personaName)
        let json = knPanelsCall(op: "doc.detect_persona_mention", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(MentionRes?.self, from: json) ?? nil else { return nil }
        return DocPersonaMention(
            instruction: res.instruction,
            afterContext: res.afterContext,
            lineRange: NSRange(location: res.lineLocation, length: res.lineLength)
        )
    }

    /// Sanitizes a document title for saving to disk.
    public static func sanitizedFileName(_ title: String, ext: String) -> String {
        let json = knPanelsCall(op: "doc.sanitized_file_name", inputJson: RustBridge.encode(FileNameReq(title: title, ext: ext)))
        return RustBridge.decode(FileNameRes.self, from: json)?.fileName ?? "document.\(ext)"
    }

    /// Renders basic semantic HTML from Markdown for rich-text clipboard copy and print/PDF export.
    public static func renderHTML(markdown: String, title: String) -> String {
        let json = knPanelsCall(op: "doc.render_html", inputJson: RustBridge.encode(RenderReq(markdown: markdown, title: title)))
        return RustBridge.decode(HtmlRes.self, from: json)?.html ?? ""
    }

    // MARK: - DOCX Export (Rust OpenXML + ZIP)

    /// Exports a Markdown document to a valid Word `.docx` binary archive (headings, inline marks,
    /// links, bullet/ordered/task lists, blockquotes, code blocks, tables, horizontal rules).
    public static func exportDocx(markdown: String, title: String) -> Data {
        let json = knPanelsCall(op: "doc.export_docx", inputJson: RustBridge.encode(RenderReq(markdown: markdown, title: title)))
        if let res = RustBridge.decode(DocxRes.self, from: json),
           let data = Data(base64Encoded: res.docxBase64) {
            return data
        }
        return Data()
    }
}
