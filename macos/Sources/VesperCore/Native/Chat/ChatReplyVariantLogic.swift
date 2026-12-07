import Foundation
import VesperClient

/// A preserved assistant reply captured before regenerating the last turn so the user
/// can compare earlier tries via a `< 1 / N >` switcher without losing the original text.
public typealias ChatReplyVariant = CcChatReplyVariant

extension CcChatReplyVariant: Identifiable {
    /// The id per-message state belongs to: the variant on screen when a reply has several, else
    /// the message's own.
    public static func displayedId(messageId: String, variants: [ChatReplyVariant], activeIndex: Int) -> String {
        ccChatReplyVariantDisplayedId(
            messageId: messageId,
            variants: variants,
            activeIndex: Int64(activeIndex)
        )
    }
}

/// Pure in-memory store for regenerated reply variants keyed by `(chatId, userMessageId)`.
public struct ChatReplyVariantStore: Sendable, Equatable {
    private var archivedByTurn: [String: [ChatReplyVariant]] = [:]
    private var selectedIndexByTurn: [String: Int] = [:]

    public init() {}

    public static func turnKey(chatId: String, userMessageId: String) -> String {
        ccChatReplyVariantTurnKey(chatId: chatId, userMessageId: userMessageId)
    }

    /// Saves a reply that is about to be replaced by regeneration, deduplicating by message id
    /// and resetting the selection to the newest (live) reply once it lands.
    public mutating func archiveBeforeRegenerate(
        chatId: String,
        userMessageId: String,
        reply: ChatReplyVariant
    ) {
        let key = Self.turnKey(chatId: chatId, userMessageId: userMessageId)
        archivedByTurn[key] = ccChatReplyVariantArchive(
            existing: archivedByTurn[key] ?? [],
            reply: reply
        )
        selectedIndexByTurn[key] = nil
    }

    /// Returns all variants in chronological order (archived tries followed by the current live reply)
    /// along with the active 0-based index.
    public func variants(
        chatId: String,
        userMessageId: String,
        liveReply: ChatReplyVariant
    ) -> (items: [ChatReplyVariant], activeIndex: Int) {
        let key = Self.turnKey(chatId: chatId, userMessageId: userMessageId)
        let resolved = ccChatReplyVariantResolve(
            archived: archivedByTurn[key] ?? [],
            liveReply: liveReply,
            selectedIndex: selectedIndexByTurn[key].map(Int64.init)
        )
        return (resolved.items, Int(resolved.activeIndex))
    }

    public mutating func select(chatId: String, userMessageId: String, index: Int) {
        let key = Self.turnKey(chatId: chatId, userMessageId: userMessageId)
        selectedIndexByTurn[key] = max(0, index)
    }

    public mutating func clear(chatId: String) {
        let prefix = "\(chatId)::"
        archivedByTurn = archivedByTurn.filter { !$0.key.hasPrefix(prefix) }
        selectedIndexByTurn = selectedIndexByTurn.filter { !$0.key.hasPrefix(prefix) }
    }
}
