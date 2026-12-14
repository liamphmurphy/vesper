import Foundation
import VesperClient

// MARK: - Docs Review, Outline, Quote Matching & Export Logic

public typealias DocReviewDecision = KlDocReviewDecision

extension KlDocReviewDecision: RawRepresentable {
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

extension DocHeadingItem: Identifiable {
    public var id: String { "doc-h-\(index)" }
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

    /// Computes block-level diff segments between `base` and `head`.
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
}
