import Foundation
import VesperClient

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

/// Per-source Auto-RAG recall privacy setting combined with live index counts.
public struct SemanticSourceSetting: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { sourceKind }
    public var sourceKind: String
    public var label: String
    public var description: String
    public var enabled: Bool
    public var localOnly: Bool
    public var excludedFolders: [String]
    public var docs: Int
    public var chunks: Int
    public var updatedAt: String?

    enum CodingKeys: String, CodingKey {
        case sourceKind = "source_kind"
        case label, description, enabled
        case localOnly = "local_only"
        case excludedFolders = "excluded_folders"
        case docs, chunks
        case updatedAt = "updated_at"
    }

    public init(
        sourceKind: String,
        label: String = "",
        description: String = "",
        enabled: Bool = true,
        localOnly: Bool = false,
        excludedFolders: [String] = [],
        docs: Int = 0,
        chunks: Int = 0,
        updatedAt: String? = nil
    ) {
        self.sourceKind = sourceKind
        self.label = label
        self.description = description
        self.enabled = enabled
        self.localOnly = localOnly
        self.excludedFolders = excludedFolders
        self.docs = docs
        self.chunks = chunks
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sourceKind = try c.decode(String.self, forKey: .sourceKind)
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? sourceKind.capitalized
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        localOnly = try c.decodeIfPresent(Bool.self, forKey: .localOnly) ?? false
        excludedFolders = try c.decodeIfPresent([String].self, forKey: .excludedFolders) ?? []
        docs = try c.decodeIfPresent(Int.self, forKey: .docs) ?? 0
        chunks = try c.decodeIfPresent(Int.self, forKey: .chunks) ?? 0
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt)
    }
}

public struct SemanticSourceSettingsResponse: Codable, Sendable, Equatable {
    public var sources: [SemanticSourceSetting]

    public init(sources: [SemanticSourceSetting] = []) {
        self.sources = sources
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sources = try c.decodeIfPresent([SemanticSourceSetting].self, forKey: .sources) ?? []
    }

    enum CodingKeys: String, CodingKey { case sources }
}

public struct UpdateSemanticSourceSettingBody: Encodable, Sendable, Equatable {
    public var sourceKind: String
    public var enabled: Bool
    public var localOnly: Bool
    public var excludedFolders: [String]

    enum CodingKeys: String, CodingKey {
        case sourceKind = "source_kind"
        case enabled
        case localOnly = "local_only"
        case excludedFolders = "excluded_folders"
    }

    public init(sourceKind: String, enabled: Bool, localOnly: Bool, excludedFolders: [String]) {
        self.sourceKind = sourceKind
        self.enabled = enabled
        self.localOnly = localOnly
        self.excludedFolders = excludedFolders
    }
}

public struct SemanticWorkspaceSearchResponse: Codable, Sendable, Equatable {
    public var items: [SemanticRelatedItem]
    public var model: String

    public init(items: [SemanticRelatedItem] = [], model: String = "") {
        self.items = items
        self.model = model
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        items = try c.decodeIfPresent([SemanticRelatedItem].self, forKey: .items) ?? []
        model = try c.decodeIfPresent(String.self, forKey: .model) ?? ""
    }

    enum CodingKeys: String, CodingKey { case items, model }
}

public struct SemanticReindexResponse: Codable, Sendable, Equatable {
    public var embedded: Int
    public var skipped: Int
    public var status: SemanticSearchStatus?

    public init(embedded: Int = 0, skipped: Int = 0, status: SemanticSearchStatus? = nil) {
        self.embedded = embedded
        self.skipped = skipped
        self.status = status
    }
}

private struct SearchRouteReq: Encodable { let route: String; let id: String? }
private struct SearchPathResp: Decodable { let path: String }
private struct SearchKindsReq: Encodable { let kinds: [String] }
private struct SearchSectionDec: Decodable { let id: String; let title: String; let icon: String; let indices: [Int] }
private struct SearchSectionsResp: Decodable { let sections: [SearchSectionDec] }
private struct SearchValueReq: Encodable { let value: String }
private struct SearchNameResp: Decodable { let name: String }
private struct SearchIconResp: Decodable { let icon: String }
private struct SearchScoreReq: Encodable { let score: Double? }
private struct SearchBadgeResp: Decodable { let badge: String }
private struct SearchPrefOverrideDTO: Codable {
    let kind: String
    let chatScoped: Bool?
}
private struct SearchPinStateReq: Encodable {
    let itemPinned: Bool
    let itemPinScope: String?
    let prefOverride: SearchPrefOverrideDTO?
}
private struct SearchPinStateResp: Decodable {
    let isPinned: Bool
    let isMuted: Bool
    let pinScopeLabel: String?
    let overrideAfterClearing: SearchPrefOverrideDTO?
}
private struct SearchClearScopesReq: Encodable {
    let itemPinScope: String?
    let prefOverride: SearchPrefOverrideDTO?
    let chatId: String
}
private struct SearchClearScopesResp: Decodable {
    let scopes: [String?]
}

public enum SemanticSearchAPI {
    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        let json = peAgentsCall(
            op: "search.route_path",
            inputJson: RustBridge.encode(SearchRouteReq(route: route, id: id))
        )
        return RustBridge.decode(SearchPathResp.self, from: json)?.path ?? fallback
    }

    public static func related(
        kind: String,
        id: String,
        limit: Int = 10,
        includeAgent: Bool = false
    ) -> APIRequest<SemanticRelatedResponse> {
        .get(routePath("related", fallback: "/search/related"), query: APIQuery.items(
            ("kind", kind),
            ("id", id),
            ("limit", limit),
            ("include_agent", includeAgent ? true : nil)
        ))
    }

    public static func status() -> APIRequest<SemanticSearchStatus> {
        .get(routePath("status", fallback: "/search/status"))
    }

    public static func setPowerState(throttled: Bool) -> APIRequest<SemanticPowerStateResponse> {
        .post(routePath("power_state", fallback: "/search/power-state"), body: .json(SemanticPowerStateBody(throttled: throttled)))
    }

    public static func contextPreferences(chatId: String? = nil) -> APIRequest<ContextPreferencesResponse> {
        .get(routePath("context_preferences", fallback: "/search/context-preferences"), query: APIQuery.items(
            ("chat_id", chatId.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }

    public static func setContextPreference(
        kind: String,
        id: String,
        mode: String,
        chatId: String? = nil
    ) -> APIRequest<ContextPreferenceMutationResponse> {
        .put(routePath("context_preferences", fallback: "/search/context-preferences"), body: .json(SetContextPreferenceBody(chatId: chatId, kind: kind, id: id, mode: mode)))
    }

    public static func deleteContextPreference(
        kind: String,
        id: String,
        chatId: String? = nil
    ) -> APIRequest<APIEmpty> {
        .delete(
            routePath("context_preferences", fallback: "/search/context-preferences"),
            query: APIQuery.items(
                ("kind", kind),
                ("id", id),
                ("chat_id", chatId.flatMap { $0.isEmpty ? nil : $0 })
            ),
            decode: .empty
        )
    }

    public static func memoryInsights(status: String = "open", kind: String? = nil) -> APIRequest<MemoryInsightsResponse> {
        .get(routePath("memory_insights", fallback: "/memories/insights"), query: APIQuery.items(
            ("status", status),
            ("kind", kind.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }

    public static func runMemorySleepPass() -> APIRequest<SleepPassResponse> {
        .post(routePath("run_memory_sleep_pass", fallback: "/memories/insights/run"))
    }

    public static func resolveMemoryInsight(id: String, action: String) -> APIRequest<MemoryInsight> {
        .post(
            routePath("resolve_memory_insight", id: id, fallback: "/memories/insights/\(APIPath.escape(id))/resolve"),
            template: "/memories/insights/{id}/resolve",
            body: .json(ResolveMemoryInsightBody(action: action))
        )
    }

    public static func workspaceSearch(
        query: String,
        kinds: [String] = [],
        spaceId: String? = nil,
        limit: Int = 15
    ) -> APIRequest<SemanticWorkspaceSearchResponse> {
        .get(routePath("workspace_search", fallback: "/search/workspace"), query: APIQuery.items(
            ("q", query),
            ("limit", limit),
            ("kinds", kinds.isEmpty ? nil : kinds.joined(separator: ",")),
            ("space_id", spaceId.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }

    public static func sourceSettings() -> APIRequest<SemanticSourceSettingsResponse> {
        .get(routePath("source_settings", fallback: "/search/source-settings"))
    }

    public static func updateSourceSetting(
        sourceKind: String,
        enabled: Bool,
        localOnly: Bool,
        excludedFolders: [String]
    ) -> APIRequest<SemanticSourceSetting> {
        .put(routePath("source_settings", fallback: "/search/source-settings"), body: .json(UpdateSemanticSourceSettingBody(
            sourceKind: sourceKind,
            enabled: enabled,
            localOnly: localOnly,
            excludedFolders: excludedFolders
        )))
    }

    public static func reindex() -> APIRequest<SemanticReindexResponse> {
        .post(routePath("reindex", fallback: "/search/reindex"))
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
        let json = peAgentsCall(
            op: "search.sections",
            inputJson: RustBridge.encode(SearchKindsReq(kinds: items.map(\.kind)))
        )
        guard let resp = RustBridge.decode(SearchSectionsResp.self, from: json) else { return [] }
        return resp.sections.map { sec in
            let grouped = sec.indices.compactMap { $0 >= 0 && $0 < items.count ? items[$0] : nil }
            return Section(id: sec.id, title: sec.title, icon: sec.icon, items: grouped)
        }
    }

    public static func kindDisplayName(_ kind: String) -> String {
        let json = peAgentsCall(op: "search.kind_display_name", inputJson: RustBridge.encode(SearchValueReq(value: kind)))
        return RustBridge.decode(SearchNameResp.self, from: json)?.name ?? kind.capitalized
    }

    public static func kindIcon(_ kind: String) -> String {
        let json = peAgentsCall(op: "search.kind_icon", inputJson: RustBridge.encode(SearchValueReq(value: kind)))
        return RustBridge.decode(SearchIconResp.self, from: json)?.icon ?? "sparkles"
    }

    public static func similarityBadge(_ score: Double) -> String {
        let safe: Double? = score.isFinite ? score : nil
        let json = peAgentsCall(op: "search.similarity_badge", inputJson: RustBridge.encode(SearchScoreReq(score: safe)))
        return RustBridge.decode(SearchBadgeResp.self, from: json)?.badge ?? "0%"
    }

    public static func modelDisplayName(_ model: String) -> String {
        let json = peAgentsCall(op: "search.model_display_name", inputJson: RustBridge.encode(SearchValueReq(value: model)))
        return RustBridge.decode(SearchNameResp.self, from: json)?.name ?? model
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

    private static func encodeOverride(_ override: RecalledContextPrefOverride?) -> SearchPrefOverrideDTO? {
        switch override {
        case .pinned(let chatScoped): return SearchPrefOverrideDTO(kind: "pinned", chatScoped: chatScoped)
        case .muted(let chatScoped): return SearchPrefOverrideDTO(kind: "muted", chatScoped: chatScoped)
        case .cleared: return SearchPrefOverrideDTO(kind: "cleared", chatScoped: nil)
        case nil: return nil
        }
    }

    private static func decodeOverride(_ dto: SearchPrefOverrideDTO?) -> RecalledContextPrefOverride? {
        guard let dto else { return nil }
        switch dto.kind {
        case "pinned": return .pinned(chatScoped: dto.chatScoped ?? false)
        case "muted": return .muted(chatScoped: dto.chatScoped ?? false)
        case "cleared": return .cleared
        default: return nil
        }
    }

    private static func pinState(
        itemPinned: Bool,
        itemPinScope: String?,
        override: RecalledContextPrefOverride?
    ) -> SearchPinStateResp {
        let json = peAgentsCall(
            op: "search.pin_state",
            inputJson: RustBridge.encode(SearchPinStateReq(
                itemPinned: itemPinned,
                itemPinScope: itemPinScope,
                prefOverride: encodeOverride(override)
            ))
        )
        return RustBridge.decode(
            SearchPinStateResp.self,
            from: json,
            fallback: SearchPinStateResp(isPinned: itemPinned, isMuted: false, pinScopeLabel: nil, overrideAfterClearing: SearchPrefOverrideDTO(kind: "cleared", chatScoped: nil))
        )
    }

    public static func isPinned(
        item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?
    ) -> Bool {
        pinState(itemPinned: item.pinned, itemPinScope: item.pinScope, override: override).isPinned
    }

    public static func isMuted(override: RecalledContextPrefOverride?) -> Bool {
        pinState(itemPinned: false, itemPinScope: nil, override: override).isMuted
    }

    public static func pinScopeLabel(
        item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?
    ) -> String? {
        pinState(itemPinned: item.pinned, itemPinScope: item.pinScope, override: override).pinScopeLabel
    }

    /// Returns the `chatId` scope targets (`nil` = global) to `DELETE` when clearing
    /// a pill's pin or mute preference. Exact scopes avoid wiping unrelated rules;
    /// legacy persisted items without `pinScope` clear both scopes.
    public static func clearChatScopes(
        for item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?,
        chatId: String
    ) -> [String?] {
        let json = peAgentsCall(
            op: "search.clear_chat_scopes",
            inputJson: RustBridge.encode(SearchClearScopesReq(
                itemPinScope: item.pinScope,
                prefOverride: encodeOverride(override),
                chatId: chatId
            ))
        )
        return RustBridge.decode(SearchClearScopesResp.self, from: json)?.scopes ?? []
    }

    /// Returns the local override to store after `clearChatScopes` succeeds.
    /// Clearing a chat-scoped mute over a globally-pinned item restores the
    /// underlying server global pin (`nil` override); otherwise `.cleared`.
    public static func overrideAfterClearing(
        item: ChatRecalledContextItem,
        previousOverride: RecalledContextPrefOverride?
    ) -> RecalledContextPrefOverride? {
        decodeOverride(pinState(itemPinned: item.pinned, itemPinScope: item.pinScope, override: previousOverride).overrideAfterClearing)
    }
}
