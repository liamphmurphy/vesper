import Foundation
import VesperClient

/// API client helpers for `/api/v1/dock-chats`, which records recent chats per dock scope
/// (e.g. `app:work`, `app:knowledge`, `page:<id>`).
public enum DockChatsAPI {
    public struct ListResponse: Codable, Sendable, Equatable {
        public var chats: [API.ChatSession]
        public init(chats: [API.ChatSession] = []) {
            self.chats = chats
        }
    }

    private struct AddBody: Encodable, Sendable {
        let scope: String
        let chatId: String
        enum CodingKeys: String, CodingKey {
            case scope
            case chatId = "chat_id"
        }
    }

    public static func list(scope: String) -> APIRequest<ListResponse> {
        let spec = ccChatDockChatsListSpec(scope: scope)
        var query: [URLQueryItem] = []
        APIQuery.append(&query, "scope", spec.scope)
        return APIRequest(
            method: spec.method,
            template: spec.template,
            path: spec.path,
            query: query,
            decode: .json
        )
    }

    public static func add(scope: String, chatId: String) -> APIRequest<APIEmpty> {
        let spec = ccChatDockChatsAddSpec(scope: scope, chatId: chatId)
        return APIRequest(
            method: spec.method,
            template: spec.template,
            path: spec.path,
            body: .json(AddBody(scope: spec.scope, chatId: spec.chatId)),
            decode: .empty
        )
    }
}
