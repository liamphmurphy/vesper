import Foundation
import VesperClient

// MARK: - Live Entity References in Chat (LAZYAGENTS-317)

public enum ChatEntityRef: Sendable, Equatable, Hashable, Identifiable {
    case page(ref: String)

    public var id: String {
        switch self {
        case .page(let ref): "page:\(ref.lowercased())"
        }
    }

    public var displayLabel: String {
        switch self {
        case .page(let ref): ref
        }
    }

    fileprivate init(_ rust: CcChatEntityRef) {
        switch rust {
        case .page(let refPath):
            self = .page(ref: refPath)
        }
    }
}

public enum ChatEntityRefExtractor {
    public static let maxRefsPerMessage = 12

    /// Extracts Knowledge page entity refs (`[[page:Path]]`, `[[Wiki Page]]`) outside fenced code blocks
    /// and inline code spans. Preserves first-seen order and deduplicates.
    public static func extract(from markdown: String) -> [ChatEntityRef] {
        ccChatEntityRefExtract(markdown: markdown).map(ChatEntityRef.init)
    }

    public static func parseBracketRef(_ inner: String) -> ChatEntityRef? {
        ccChatEntityRefParseBracket(inner: inner).map(ChatEntityRef.init)
    }

    /// Formats total token count compactly (e.g. `14.2k tok`).
    public static func compactTokens(_ total: Int) -> String {
        ccChatEntityRefCompactTokens(total: Int64(total))
    }

    /// Formats a USD cost cleanly (`$0.04`, `<$0.01`).
    public static func compactCost(_ cost: Double) -> String? {
        ccChatEntityRefCompactCost(cost: cost)
    }

    /// Extracts folder prefix from a wiki page path (`Architecture/ADR/Chat` -> `Architecture/ADR`).
    public static func folderPath(from pagePath: String?) -> String? {
        ccChatEntityRefFolderPath(pagePath: pagePath)
    }
}
