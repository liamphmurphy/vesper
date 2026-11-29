import Foundation

/// One semantically related Knowledge page, Memory, or Chat surfaced by the local vector index.
public struct SemanticRelatedItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var kind: String
    public var id: String
    public var title: String
    public var subtitle: String?
    public var snippet: String
    public var href: String
    public var score: Double
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case kind, id, title, subtitle, snippet, href, score
        case updatedAt = "updated_at"
    }

    public init(
        kind: String,
        id: String,
        title: String,
        subtitle: String? = nil,
        snippet: String = "",
        href: String = "",
        score: Double = 0,
        updatedAt: String = ""
    ) {
        self.kind = kind
        self.id = id
        self.title = title
        self.subtitle = subtitle
        self.snippet = snippet
        self.href = href
        self.score = score
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "page"
        id = try c.decode(String.self, forKey: .id)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        subtitle = try c.decodeIfPresent(String.self, forKey: .subtitle)
        snippet = try c.decodeIfPresent(String.self, forKey: .snippet) ?? ""
        href = try c.decodeIfPresent(String.self, forKey: .href) ?? ""
        score = try c.decodeIfPresent(Double.self, forKey: .score) ?? 0
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct SemanticRelatedResponse: Codable, Sendable, Equatable {
    public var items: [SemanticRelatedItem]
    public var model: String
    public var enabled: Bool

    public init(items: [SemanticRelatedItem] = [], model: String = "", enabled: Bool = false) {
        self.items = items
        self.model = model
        self.enabled = enabled
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        items = try c.decodeIfPresent([SemanticRelatedItem].self, forKey: .items) ?? []
        model = try c.decodeIfPresent(String.self, forKey: .model) ?? ""
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? false
    }

    enum CodingKeys: String, CodingKey {
        case items, model, enabled
    }
}

public struct SemanticSearchStatus: Codable, Sendable, Equatable {
    public var model: String
    public var dim: Int
    public var throttled: Bool
    public var docs: [String: Int]
    public var chunks: [String: Int]

    public init(
        model: String = "",
        dim: Int = 0,
        throttled: Bool = false,
        docs: [String: Int] = [:],
        chunks: [String: Int] = [:]
    ) {
        self.model = model
        self.dim = dim
        self.throttled = throttled
        self.docs = docs
        self.chunks = chunks
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        model = try c.decodeIfPresent(String.self, forKey: .model) ?? ""
        dim = try c.decodeIfPresent(Int.self, forKey: .dim) ?? 0
        throttled = try c.decodeIfPresent(Bool.self, forKey: .throttled) ?? false
        docs = try c.decodeIfPresent([String: Int].self, forKey: .docs) ?? [:]
        chunks = try c.decodeIfPresent([String: Int].self, forKey: .chunks) ?? [:]
    }

    enum CodingKeys: String, CodingKey {
        case model, dim, throttled, docs, chunks
    }
}

public struct SemanticPowerStateBody: Encodable, Sendable, Equatable {
    public var throttled: Bool

    public init(throttled: Bool) {
        self.throttled = throttled
    }
}

public struct SemanticPowerStateResponse: Codable, Sendable, Equatable {
    public var throttled: Bool
}

/// One pinned or muted Auto-RAG source preference (global or chat-scoped).
public struct ContextPreference: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var chatId: String?
    public var kind: String
    public var sourceId: String
    public var mode: String // "pin" or "mute"
    public var title: String
    public var subtitle: String?
    public var href: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, kind, mode, title, subtitle, href
        case chatId = "chat_id"
        case sourceId = "source_id"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        chatId: String? = nil,
        kind: String,
        sourceId: String,
        mode: String,
        title: String = "",
        subtitle: String? = nil,
        href: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.chatId = chatId
        self.kind = kind
        self.sourceId = sourceId
        self.mode = mode
        self.title = title
        self.subtitle = subtitle
        self.href = href
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        chatId = try c.decodeIfPresent(String.self, forKey: .chatId)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "page"
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId) ?? ""
        mode = try c.decodeIfPresent(String.self, forKey: .mode) ?? "pin"
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        subtitle = try c.decodeIfPresent(String.self, forKey: .subtitle)
        href = try c.decodeIfPresent(String.self, forKey: .href) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct ContextPreferencesResponse: Codable, Sendable, Equatable {
    public var preferences: [ContextPreference]

    public init(preferences: [ContextPreference] = []) {
        self.preferences = preferences
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        preferences = try c.decodeIfPresent([ContextPreference].self, forKey: .preferences) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case preferences
    }
}

public struct SetContextPreferenceBody: Encodable, Sendable, Equatable {
    public var chatId: String?
    public var kind: String
    public var id: String
    public var mode: String

    enum CodingKeys: String, CodingKey {
        case chatId = "chat_id"
        case kind, id, mode
    }

    public init(chatId: String? = nil, kind: String, id: String, mode: String) {
        self.chatId = chatId
        self.kind = kind
        self.id = id
        self.mode = mode
    }
}

public struct ContextPreferenceMutationResponse: Codable, Sendable, Equatable {
    public var id: String
    public var chatId: String?
    public var kind: String
    public var sourceId: String
    public var mode: String

    enum CodingKeys: String, CodingKey {
        case id, kind, mode
        case chatId = "chat_id"
        case sourceId = "source_id"
    }
}

public enum SemanticSearchAPI {
    public static func related(
        kind: String,
        id: String,
        limit: Int = 10,
        includeAgent: Bool = false
    ) -> APIRequest<SemanticRelatedResponse> {
        var query: [URLQueryItem] = [
            URLQueryItem(name: "kind", value: kind),
            URLQueryItem(name: "id", value: id),
            URLQueryItem(name: "limit", value: String(limit)),
        ]
        if includeAgent {
            query.append(URLQueryItem(name: "include_agent", value: "true"))
        }
        return APIRequest(
            method: "GET",
            template: "/search/related",
            path: "/api/v1/search/related",
            query: query,
            decode: .json
        )
    }

    public static func status() -> APIRequest<SemanticSearchStatus> {
        APIRequest(
            method: "GET",
            template: "/search/status",
            path: "/api/v1/search/status",
            decode: .json
        )
    }

    public static func setPowerState(throttled: Bool) -> APIRequest<SemanticPowerStateResponse> {
        APIRequest(
            method: "POST",
            template: "/search/power-state",
            path: "/api/v1/search/power-state",
            body: .json(SemanticPowerStateBody(throttled: throttled)),
            decode: .json
        )
    }

    public static func contextPreferences(chatId: String? = nil) -> APIRequest<ContextPreferencesResponse> {
        var query: [URLQueryItem] = []
        if let chatId, !chatId.isEmpty {
            query.append(URLQueryItem(name: "chat_id", value: chatId))
        }
        return APIRequest(
            method: "GET",
            template: "/search/context-preferences",
            path: "/api/v1/search/context-preferences",
            query: query,
            decode: .json
        )
    }

    public static func setContextPreference(
        kind: String,
        id: String,
        mode: String,
        chatId: String? = nil
    ) -> APIRequest<ContextPreferenceMutationResponse> {
        APIRequest(
            method: "PUT",
            template: "/search/context-preferences",
            path: "/api/v1/search/context-preferences",
            body: .json(SetContextPreferenceBody(chatId: chatId, kind: kind, id: id, mode: mode)),
            decode: .json
        )
    }

    public static func deleteContextPreference(
        kind: String,
        id: String,
        chatId: String? = nil
    ) -> APIRequest<APIEmpty> {
        var query: [URLQueryItem] = [
            URLQueryItem(name: "kind", value: kind),
            URLQueryItem(name: "id", value: id),
        ]
        if let chatId, !chatId.isEmpty {
            query.append(URLQueryItem(name: "chat_id", value: chatId))
        }
        return APIRequest(
            method: "DELETE",
            template: "/search/context-preferences",
            path: "/api/v1/search/context-preferences",
            query: query,
            decode: .empty
        )
    }
}

/// Pure grouping and formatting helpers for the opt-in Related Context inspector drawer.
public enum RelatedContextLogic {
    public static let enabledDefaultsKey = "VesperRelatedContextDrawerEnabled"

    public struct Section: Sendable, Equatable, Identifiable {
        public let id: String
        public let title: String
        public let icon: String
        public let items: [SemanticRelatedItem]
    }

    public static func sections(from items: [SemanticRelatedItem]) -> [Section] {
        let pages = items.filter { $0.kind == "page" }
        let memories = items.filter { $0.kind == "memory" }
        let chats = items.filter { $0.kind == "chat" }
        let library = items.filter { $0.kind == "library" }
        var out: [Section] = []
        if !pages.isEmpty {
            out.append(Section(id: "page", title: "Knowledge Pages", icon: "doc.text", items: pages))
        }
        if !memories.isEmpty {
            out.append(Section(id: "memory", title: "Memories", icon: "bookmark", items: memories))
        }
        if !chats.isEmpty {
            out.append(Section(id: "chat", title: "Related Chats", icon: "bubble.left", items: chats))
        }
        if !library.isEmpty {
            out.append(Section(id: "library", title: "Library Files", icon: "doc.richtext", items: library))
        }
        return out
    }

    public static func similarityBadge(_ score: Double) -> String {
        let clamped = max(0, min(1, score))
        return "\(Int((clamped * 100).rounded()))%"
    }

    public static func modelDisplayName(_ model: String) -> String {
        switch model {
        case "apple-nl-en-v1": return "Apple On-Device NL"
        case "local-concept-v1": return "Local Private Vectors"
        case "": return "Local Index"
        default: return model
        }
    }
}
