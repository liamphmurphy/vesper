import Foundation
import VesperClient

// MARK: - Rich reply blocks

/// The fence tags drawn as rich blocks. They share one transcript segment (`.richBlock`) so each
/// platform's exhaustive segment switch handles them in one place, and a new kind is added here,
/// in `ChatRichBlock`, and in its group's spec and view files.
public typealias ChatRichBlockKind = CcChatRichBlockKind

extension CcChatRichBlockKind: RawRepresentable {
    public var rawValue: String { fenceTag() }

    public init?(rawValue: String) {
        guard let match = Self.allCases.first(where: { $0.rawValue == rawValue }) else { return nil }
        self = match
    }

    /// Every fence tag, for the streaming and outline sets that key on the raw tag.
    public static var fenceTags: [String] { allCases.map(\.rawValue) }

    /// The card's fallback title and the outline's noun.
    public var displayName: String {
        ccChatRichBlockMeta(kind: self).displayName
    }

    /// SF Symbol for the card header and the outline row.
    public var symbol: String {
        ccChatRichBlockMeta(kind: self).symbol
    }

    /// Shown in place of the block while its fence is still streaming.
    public var placeholderLabel: String {
        ccChatRichBlockMeta(kind: self).placeholderLabel
    }

    /// The live status line while a persona writes the block.
    public var status: ChatStatusInfo {
        let meta = ccChatRichBlockMeta(kind: self)
        return ChatStatusInfo(kind: meta.statusSceneRaw, phrase: meta.statusPhrase)
    }
}

/// One parsed rich block: the Rust core parses the fence body into its kind's record, and the app
/// draws each record as a native card.
public typealias ChatRichBlock = CcChatRichBlock

extension CcChatRichBlock {
    public static func parse(kind: ChatRichBlockKind, source: String) -> Result<ChatRichBlock, ChatVisualizationError> {
        RustRichBlock.parse { try ccChatRichBlockParse(kind: kind, source: source) }
    }

    /// The block as ordinary markdown: readable anywhere that can't draw the native card (the iOS
    /// companion today) or when the block is exported as text. A week is laid out with the zone
    /// database and a gauge formats currencies, so those two are written here.
    public var markdownFallback: String {
        if let portable = portableMarkdownFallback() { return portable }
        switch self {
        case .week(let week): return ChatWeekSpec(week)?.markdownFallback ?? ""
        case .gauge(let gauge): return gauge.markdownFallback
        case .estimate(let s): return s.markdownFallback
        case .palette(let s): return s.markdownFallback
        case .ask(let s): return s.markdownFallback
        case .quiz(let s): return s.markdownFallback
        case .workout(let s): return s.markdownFallback
        case .recipe(let s): return s.markdownFallback
        case .itinerary(let s): return s.markdownFallback
        case .briefing(let s): return s.markdownFallback
        case .statblock(let s): return s.markdownFallback
        case .initiative(let s): return ChatInitiativeSpec(s).markdownFallback
        case .handout(let s): return s.markdownFallback
        case .scene(let s): return s.markdownFallback
        default: return ""
        }
    }
}

// MARK: - Saving to Knowledge

/// Page paths for cards that save themselves to Knowledge (decision, statblock). It follows the
/// server's rules (artifacts.NoteSegment, ValidNotePath), so a title with `#` or `[` in it saves
/// instead of being refused.
public enum ChatRichBlockKnowledgePath {
    /// The server allows nine levels.
    static let maxSegments = 9

    /// The path to try on the given attempt when the first is taken: "Decisions/Name 2", " 3"…
    public static func candidate(_ path: String, attempt: Int) -> String {
        ccChatRichBlockKnowledgeCandidate(path: path, attempt: Int64(attempt))
    }

    /// Whether a create failed only because a page already has that path, so the next candidate
    /// may work.
    public static func isPathTaken(_ error: Error) -> Bool {
        guard case APIError.http(let status, let message)? = error as? APIError else { return false }
        return ccChatRichBlockIsPathTaken(statusCode: Int64(status), message: message)
    }
}
