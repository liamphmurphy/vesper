import Foundation
import VesperClient

/// Shared filtering, search-hit routing, and mid-turn send mode helpers for the iOS Companion chat UI.
public enum CompanionChatFilterLogic {
    public struct NavigationTarget: Hashable, Sendable {
        public let chatId: String
        public let initialTitle: String
        public let focusMessageId: String?

        public init(chatId: String, initialTitle: String, focusMessageId: String? = nil) {
            self.chatId = chatId
            self.initialTitle = initialTitle
            self.focusMessageId = focusMessageId
        }
    }

    public enum MidTurnSendMode: String, CaseIterable, Sendable, Identifiable {
        case queue
        case steer

        public var id: String { rawValue }

        private var rustMode: CcChatMidTurnSendMode {
            switch self {
            case .queue: .queue
            case .steer: .steer
            }
        }

        public var label: String {
            ccChatCompanionMidTurnModeMeta(mode: rustMode).label
        }

        public var placeholder: String {
            ccChatCompanionMidTurnModeMeta(mode: rustMode).placeholder
        }
    }

    /// Builds a typed `GET /chats` request using `ChatNav.listPersonaQuery` so "All" sends `persona_id=all`.
    public static func listRequest(
        archived: Bool,
        personaId: String,
        spaceId: String
    ) -> APIRequest<API.ListChatsResponse> {
        API.listChats(
            archived: archived,
            personaId: ChatNav.listPersonaQuery(personaId),
            space: spaceId.isEmpty ? nil : spaceId
        )
    }

    /// Fast client-side filter for short search queries (< 2 chars) or instant narrowing.
    public static func localFilter(_ chats: [API.ChatSession], query: String) -> [API.ChatSession] {
        let matching = Set(ccChatCompanionFilterSessionIds(
            sessions: chats.map {
                CcChatFilterableSession(
                    id: $0.id,
                    title: $0.title,
                    personaName: $0.persona?.name,
                    agentName: $0.agent.name,
                    spaceName: $0.space?.name,
                    preview: $0.preview
                )
            },
            query: query
        ))
        return chats.filter { matching.contains($0.id) }
    }

    /// Strips server highlight sentinel markers (`\u{E000}` / `\u{E001}`) from search hit snippets.
    public static func cleanSearchSnippet(_ raw: String) -> String {
        ccChatCompanionCleanSearchSnippet(raw: raw)
    }
}
