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

/// Decay/freshness telemetry for one live memory from the Living Memory Engine.
public struct MemoryFreshness: Codable, Sendable, Equatable {
    public var score: Double
    public var label: String // "fresh", "aging", "stale"
    public var stale: Bool
    public var daysSinceActive: Int
    public var thresholdDays: Int
    public var recallCount: Int

    enum CodingKeys: String, CodingKey {
        case score, label, stale
        case daysSinceActive = "days_since_active"
        case thresholdDays = "threshold_days"
        case recallCount = "recall_count"
    }

    public init(
        score: Double = 1.0,
        label: String = "fresh",
        stale: Bool = false,
        daysSinceActive: Int = 0,
        thresholdDays: Int = 0,
        recallCount: Int = 0
    ) {
        self.score = score
        self.label = label
        self.stale = stale
        self.daysSinceActive = daysSinceActive
        self.thresholdDays = thresholdDays
        self.recallCount = recallCount
    }
}

public struct MemoryInsightRef: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var kind: String
    public var id: String
    public var title: String
    public var subtitle: String?
    public var snippet: String?
    public var href: String
    public var role: String?

    public init(
        kind: String,
        id: String,
        title: String,
        subtitle: String? = nil,
        snippet: String? = nil,
        href: String = "",
        role: String? = nil
    ) {
        self.kind = kind
        self.id = id
        self.title = title
        self.subtitle = subtitle
        self.snippet = snippet
        self.href = href
        self.role = role
    }
}

public struct MemoryInsight: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var personaId: String?
    public var kind: String // "contradiction", "stale", "synthesis"
    public var status: String // "open", "accepted", "dismissed"
    public var title: String
    public var summary: String
    public var detail: String
    public var sourceRefs: [MemoryInsightRef]
    public var confidence: Double
    public var createdAt: String
    public var updatedAt: String
    public var resolvedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, kind, status, title, summary, detail, confidence
        case personaId = "persona_id"
        case sourceRefs = "source_refs"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case resolvedAt = "resolved_at"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "stale"
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "open"
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        summary = try c.decodeIfPresent(String.self, forKey: .summary) ?? ""
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
        sourceRefs = try c.decodeIfPresent([MemoryInsightRef].self, forKey: .sourceRefs) ?? []
        confidence = try c.decodeIfPresent(Double.self, forKey: .confidence) ?? 0
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
        resolvedAt = try c.decodeIfPresent(String.self, forKey: .resolvedAt)
    }
}

public struct MemoryInsightCounts: Codable, Sendable, Equatable {
    public var contradiction: Int
    public var stale: Int
    public var synthesis: Int
    public var total: Int

    public init(contradiction: Int = 0, stale: Int = 0, synthesis: Int = 0, total: Int = 0) {
        self.contradiction = contradiction
        self.stale = stale
        self.synthesis = synthesis
        self.total = total
    }
}

public struct MemoryInsightsResponse: Codable, Sendable, Equatable {
    public var insights: [MemoryInsight]
    public var counts: MemoryInsightCounts
    public var freshness: [String: MemoryFreshness]

    public init(
        insights: [MemoryInsight] = [],
        counts: MemoryInsightCounts = MemoryInsightCounts(),
        freshness: [String: MemoryFreshness] = [:]
    ) {
        self.insights = insights
        self.counts = counts
        self.freshness = freshness
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        insights = try c.decodeIfPresent([MemoryInsight].self, forKey: .insights) ?? []
        counts = try c.decodeIfPresent(MemoryInsightCounts.self, forKey: .counts) ?? MemoryInsightCounts()
        freshness = try c.decodeIfPresent([String: MemoryFreshness].self, forKey: .freshness) ?? [:]
    }

    enum CodingKeys: String, CodingKey {
        case insights, counts, freshness
    }
}

public struct SleepPassStats: Codable, Sendable, Equatable {
    public var contradictions: Int
    public var stale: Int
    public var synthesis: Int
    public var upserted: Int
}

public struct SleepPassResponse: Codable, Sendable, Equatable {
    public var stats: SleepPassStats
    public var insights: [MemoryInsight]
    public var counts: MemoryInsightCounts
    public var freshness: [String: MemoryFreshness]
}

public struct ResolveMemoryInsightBody: Encodable, Sendable, Equatable {
    public var action: String

    public init(action: String) {
        self.action = action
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

    public static func memoryInsights(status: String = "open", kind: String? = nil) -> APIRequest<MemoryInsightsResponse> {
        var query = [URLQueryItem(name: "status", value: status)]
        if let kind, !kind.isEmpty {
            query.append(URLQueryItem(name: "kind", value: kind))
        }
        return APIRequest(
            method: "GET",
            template: "/memories/insights",
            path: "/api/v1/memories/insights",
            query: query,
            decode: .json
        )
    }

    public static func runMemorySleepPass() -> APIRequest<SleepPassResponse> {
        APIRequest(
            method: "POST",
            template: "/memories/insights/run",
            path: "/api/v1/memories/insights/run",
            decode: .json
        )
    }

    public static func resolveMemoryInsight(id: String, action: String) -> APIRequest<MemoryInsight> {
        APIRequest(
            method: "POST",
            template: "/memories/insights/{id}/resolve",
            path: "/api/v1/memories/insights/\(APIPath.escape(id))/resolve",
            body: .json(ResolveMemoryInsightBody(action: action)),
            decode: .json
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
        case "bge-small-en-v1.5": return "BGE Small v1.5 (On-Device)"
        case "snowflake-arctic-embed-xs": return "Arctic Embed XS (On-Device)"
        case "apple-nl-en-v1": return "Apple On-Device NL"
        case "local-concept-v1": return "Local Private Vectors"
        case "": return "Local Index"
        default: return model
        }
    }

    /// Local UI override state for a recalled-context pill after the person pins,
    /// mutes, or clears a rule during the current session (persisted turn payloads
    /// are immutable, so unpinning a server-pinned item requires an explicit `.cleared`
    /// override rather than only removing from a local set).
    public enum RecalledContextPrefOverride: Sendable, Equatable {
        case pinned(chatScoped: Bool)
        case muted(chatScoped: Bool)
        case cleared
    }

    public static func isPinned(
        item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?
    ) -> Bool {
        switch override {
        case .pinned: return true
        case .muted, .cleared: return false
        case nil: return item.pinned
        }
    }

    public static func isMuted(override: RecalledContextPrefOverride?) -> Bool {
        if case .muted = override { return true }
        return false
    }

    public static func pinScopeLabel(
        item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?
    ) -> String? {
        switch override {
        case .pinned(let chatScoped):
            return chatScoped ? "This chat" : "All chats"
        case .muted, .cleared:
            return nil
        case nil:
            guard item.pinned else { return nil }
            switch item.pinScope {
            case "chat": return "This chat"
            case "global": return "All chats"
            default: return nil
            }
        }
    }

    /// Returns the `chatId` scope targets (`nil` = global) to `DELETE` when clearing
    /// a pill's pin or mute preference. Exact scopes avoid wiping unrelated rules;
    /// legacy persisted items without `pinScope` clear both scopes.
    public static func clearChatScopes(
        for item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?,
        chatId: String
    ) -> [String?] {
        switch override {
        case .pinned(let chatScoped), .muted(let chatScoped):
            return [chatScoped ? chatId : nil]
        case .cleared:
            return []
        case nil:
            switch item.pinScope {
            case "chat": return [chatId]
            case "global": return [nil]
            default: return [chatId, nil]
            }
        }
    }

    /// Returns the local override to store after `clearChatScopes` succeeds.
    /// Clearing a chat-scoped mute over a globally-pinned item restores the
    /// underlying server global pin (`nil` override); otherwise `.cleared`.
    public static func overrideAfterClearing(
        item: ChatRecalledContextItem,
        previousOverride: RecalledContextPrefOverride?
    ) -> RecalledContextPrefOverride? {
        if case .muted(let chatScoped) = previousOverride,
           chatScoped,
           item.pinned,
           item.pinScope == "global" {
            return nil
        }
        return .cleared
    }
}
