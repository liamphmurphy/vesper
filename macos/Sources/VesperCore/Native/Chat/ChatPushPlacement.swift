import Foundation
import VesperClient

// MARK: - Push Request Placement (`web/lib/code-review.ts` placePushRequests)

/// What placement needs from a push request.
public protocol ChatPlaceablePush {
    var id: String { get }
    var stateRaw: String { get }
    var error: String? { get }
    var createdAt: String { get }
    var runId: String? { get }
    var messageId: String? { get }
}

/// What placement needs from a chat message.
public protocol ChatPushAnchorMessage {
    var id: String { get }
    var isUser: Bool { get }
    var isAssistant: Bool { get }
    var createdAt: String { get }
    var runId: String? { get }
    var turnSeq: Int? { get }
}

extension API.PushRequest: ChatPlaceablePush {
    public var stateRaw: String { state.rawValue }
}

extension API.ChatMessage: ChatPushAnchorMessage {
    public var isUser: Bool { role == .user }
    public var isAssistant: Bool { role.rawValue == "assistant" }
}

/// Where each push request card sits in the transcript.
public struct ChatPlacedPushRequests<P: ChatPlaceablePush> {
    /// Shown under the message with this id: the turn that asked for the push.
    public var byMessage: [String: [P]] = [:]
    /// Shown right after this user message, for unlinked requests between two user messages.
    public var afterMessage: [String: [P]] = [:]
    /// Before the first loaded message.
    public var leading: [P] = []
    /// After the last message, for unlinked requests the running turn hasn't replied to yet.
    public var trailing: [P] = []
    /// With the running turn's live activity.
    public var live: [P] = []

    public init() {}
}

public enum ChatPushPlacement {
    /// Anchors each shown push request to its place in the chat log so open, pushed and failed
    /// cards stay with the turn that requested them instead of stacking at the bottom.
    public static func place<P: ChatPlaceablePush, M: ChatPushAnchorMessage>(
        _ requests: [P],
        messages: [M],
        running: Bool,
        currentRunId: String?,
        hasMore: Bool
    ) -> ChatPlacedPushRequests<P> {
        var placed = ChatPlacedPushRequests<P>()
        guard !requests.isEmpty else { return placed }

        let byId = Dictionary(requests.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let rustResult = ccChatPushPlacementPlace(
            requests: requests.map {
                CcChatPlaceablePushInput(
                    id: $0.id,
                    stateRaw: $0.stateRaw,
                    error: $0.error,
                    createdAt: $0.createdAt,
                    runId: $0.runId,
                    messageId: $0.messageId
                )
            },
            messages: messages.map {
                CcChatPushAnchorMessageInput(
                    id: $0.id,
                    isUser: $0.isUser,
                    isAssistant: $0.isAssistant,
                    createdAt: $0.createdAt,
                    runId: $0.runId,
                    turnSeq: $0.turnSeq.map(Int64.init)
                )
            },
            running: running,
            currentRunId: currentRunId,
            hasMore: hasMore
        )

        for bucket in rustResult.byMessage {
            let items = bucket.pushIds.compactMap { byId[$0] }
            if !items.isEmpty {
                placed.byMessage[bucket.messageId] = items
            }
        }
        for bucket in rustResult.afterMessage {
            let items = bucket.pushIds.compactMap { byId[$0] }
            if !items.isEmpty {
                placed.afterMessage[bucket.messageId] = items
            }
        }
        placed.leading = rustResult.leading.compactMap { byId[$0] }
        placed.trailing = rustResult.trailing.compactMap { byId[$0] }
        placed.live = rustResult.live.compactMap { byId[$0] }
        return placed
    }
}
