import Foundation
import VesperClient

// MARK: - Provider Kind

public enum LocalModelProviderKind: String, CaseIterable, Codable, Sendable, Equatable, Hashable, Identifiable {
    case ollama = "ollama"
    case mlx = "mlx"
    case openaiCompat = "openai_compat"
    case appleFoundation = "apple_foundation"

    public var id: String { rawValue }

    public var label: String {
        LocalModelsLogic.kindLabel(self)
    }

    public var defaultBaseURL: String {
        LocalModelsLogic.defaultBaseURL(for: self)
    }
}

// MARK: - Models

public struct DiscoveredLocalModel: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var ownedBy: String
    public var contextWindow: Int

    enum CodingKeys: String, CodingKey {
        case id
        case ownedBy = "owned_by"
        case contextWindow = "context_window"
    }

    public init(id: String, ownedBy: String = "", contextWindow: Int = 0) {
        self.id = id
        self.ownedBy = ownedBy
        self.contextWindow = contextWindow
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        ownedBy = try c.decodeIfPresent(String.self, forKey: .ownedBy) ?? ""
        contextWindow = try c.decodeIfPresent(Int.self, forKey: .contextWindow) ?? 0
    }
}

public struct LocalModelProvider: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var name: String
    public var kind: String
    public var baseURL: String
    public var hasAPIKey: Bool
    public var defaultModel: String
    public var fastModel: String
    public var deepModel: String
    public var enabled: Bool
    public var autoFallback: Bool
    public var backgroundTasksLocal: Bool
    public var discoveredModels: [DiscoveredLocalModel]
    public var lastCheckedAt: String?
    public var lastStatus: String
    public var lastError: String
    public var createdAt: String
    public var updatedAt: String

    public var providerKind: LocalModelProviderKind? {
        LocalModelProviderKind(rawValue: kind)
    }

    enum CodingKeys: String, CodingKey {
        case id, name, kind, enabled
        case workspaceId = "workspace_id"
        case baseURL = "base_url"
        case hasAPIKey = "has_api_key"
        case defaultModel = "default_model"
        case fastModel = "fast_model"
        case deepModel = "deep_model"
        case autoFallback = "auto_fallback"
        case backgroundTasksLocal = "background_tasks_local"
        case discoveredModels = "discovered_models"
        case lastCheckedAt = "last_checked_at"
        case lastStatus = "last_status"
        case lastError = "last_error"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        name: String = "",
        kind: String = LocalModelProviderKind.ollama.rawValue,
        baseURL: String = "",
        hasAPIKey: Bool = false,
        defaultModel: String = "",
        fastModel: String = "",
        deepModel: String = "",
        enabled: Bool = true,
        autoFallback: Bool = false,
        backgroundTasksLocal: Bool = false,
        discoveredModels: [DiscoveredLocalModel] = [],
        lastCheckedAt: String? = nil,
        lastStatus: String = "",
        lastError: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.name = name
        self.kind = kind
        self.baseURL = baseURL
        self.hasAPIKey = hasAPIKey
        self.defaultModel = defaultModel
        self.fastModel = fastModel
        self.deepModel = deepModel
        self.enabled = enabled
        self.autoFallback = autoFallback
        self.backgroundTasksLocal = backgroundTasksLocal
        self.discoveredModels = discoveredModels
        self.lastCheckedAt = lastCheckedAt
        self.lastStatus = lastStatus
        self.lastError = lastError
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? LocalModelProviderKind.ollama.rawValue
        baseURL = try c.decodeIfPresent(String.self, forKey: .baseURL) ?? ""
        hasAPIKey = try c.decodeIfPresent(Bool.self, forKey: .hasAPIKey) ?? false
        defaultModel = try c.decodeIfPresent(String.self, forKey: .defaultModel) ?? ""
        fastModel = try c.decodeIfPresent(String.self, forKey: .fastModel) ?? ""
        deepModel = try c.decodeIfPresent(String.self, forKey: .deepModel) ?? ""
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        autoFallback = try c.decodeIfPresent(Bool.self, forKey: .autoFallback) ?? false
        backgroundTasksLocal = try c.decodeIfPresent(Bool.self, forKey: .backgroundTasksLocal) ?? false
        discoveredModels = try c.decodeIfPresent([DiscoveredLocalModel].self, forKey: .discoveredModels) ?? []
        lastCheckedAt = try c.decodeIfPresent(String.self, forKey: .lastCheckedAt)
        lastStatus = try c.decodeIfPresent(String.self, forKey: .lastStatus) ?? ""
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct CatalogLocalModel: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(providerId):\(modelId)" }
    public var providerId: String
    public var providerName: String
    public var providerKind: String
    public var modelId: String
    public var ownedBy: String
    public var contextWindow: Int
    public var tiers: [String]

    enum CodingKeys: String, CodingKey {
        case tiers
        case providerId = "provider_id"
        case providerName = "provider_name"
        case providerKind = "provider_kind"
        case modelId = "model_id"
        case ownedBy = "owned_by"
        case contextWindow = "context_window"
    }

    public init(
        providerId: String = "",
        providerName: String = "",
        providerKind: String = "",
        modelId: String = "",
        ownedBy: String = "",
        contextWindow: Int = 0,
        tiers: [String] = []
    ) {
        self.providerId = providerId
        self.providerName = providerName
        self.providerKind = providerKind
        self.modelId = modelId
        self.ownedBy = ownedBy
        self.contextWindow = contextWindow
        self.tiers = tiers
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        providerId = try c.decodeIfPresent(String.self, forKey: .providerId) ?? ""
        providerName = try c.decodeIfPresent(String.self, forKey: .providerName) ?? ""
        providerKind = try c.decodeIfPresent(String.self, forKey: .providerKind) ?? ""
        modelId = try c.decodeIfPresent(String.self, forKey: .modelId) ?? ""
        ownedBy = try c.decodeIfPresent(String.self, forKey: .ownedBy) ?? ""
        contextWindow = try c.decodeIfPresent(Int.self, forKey: .contextWindow) ?? 0
        tiers = try c.decodeIfPresent([String].self, forKey: .tiers) ?? []
    }
}

public struct LocalModelsStatusResponse: Codable, Sendable, Equatable, Hashable {
    public var providers: [LocalModelProvider]
    public var models: [CatalogLocalModel]
    public var autoFallback: Bool
    public var backgroundTasksLocal: Bool
    public var hasHealthyProvider: Bool

    enum CodingKeys: String, CodingKey {
        case providers, models
        case autoFallback = "auto_fallback"
        case backgroundTasksLocal = "background_tasks_local"
        case hasHealthyProvider = "has_healthy_provider"
    }

    public init(
        providers: [LocalModelProvider] = [],
        models: [CatalogLocalModel] = [],
        autoFallback: Bool = false,
        backgroundTasksLocal: Bool = false,
        hasHealthyProvider: Bool = false
    ) {
        self.providers = providers
        self.models = models
        self.autoFallback = autoFallback
        self.backgroundTasksLocal = backgroundTasksLocal
        self.hasHealthyProvider = hasHealthyProvider
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        providers = try c.decodeIfPresent([LocalModelProvider].self, forKey: .providers) ?? []
        models = try c.decodeIfPresent([CatalogLocalModel].self, forKey: .models) ?? []
        autoFallback = try c.decodeIfPresent(Bool.self, forKey: .autoFallback) ?? false
        backgroundTasksLocal = try c.decodeIfPresent(Bool.self, forKey: .backgroundTasksLocal) ?? false
        hasHealthyProvider = try c.decodeIfPresent(Bool.self, forKey: .hasHealthyProvider) ?? false
    }
}

public struct LocalModelsProvidersResponse: Codable, Sendable, Equatable, Hashable {
    public var providers: [LocalModelProvider]

    enum CodingKeys: String, CodingKey {
        case providers
    }

    public init(providers: [LocalModelProvider] = []) {
        self.providers = providers
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        providers = try c.decodeIfPresent([LocalModelProvider].self, forKey: .providers) ?? []
    }
}

public struct LocalModelProviderResponse: Codable, Sendable, Equatable, Hashable {
    public var provider: LocalModelProvider

    enum CodingKeys: String, CodingKey {
        case provider
    }

    public init(provider: LocalModelProvider) {
        self.provider = provider
    }
}

public struct LocalPrivacyLockItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var localOnly: Bool

    enum CodingKeys: String, CodingKey {
        case id, name
        case localOnly = "local_only"
    }

    public init(id: String, name: String = "", localOnly: Bool = true) {
        self.id = id
        self.name = name
        self.localOnly = localOnly
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        localOnly = try c.decodeIfPresent(Bool.self, forKey: .localOnly) ?? false
    }
}

public struct LocalPrivacyLocksResponse: Codable, Sendable, Equatable, Hashable {
    public var spaces: [LocalPrivacyLockItem]
    public var personas: [LocalPrivacyLockItem]

    enum CodingKeys: String, CodingKey {
        case spaces, personas
    }

    public init(spaces: [LocalPrivacyLockItem] = [], personas: [LocalPrivacyLockItem] = []) {
        self.spaces = spaces
        self.personas = personas
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        spaces = try c.decodeIfPresent([LocalPrivacyLockItem].self, forKey: .spaces) ?? []
        personas = try c.decodeIfPresent([LocalPrivacyLockItem].self, forKey: .personas) ?? []
    }
}

public struct LocalOnlyToggleResponse: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var localOnly: Bool

    enum CodingKeys: String, CodingKey {
        case id
        case localOnly = "local_only"
    }

    public init(id: String, localOnly: Bool) {
        self.id = id
        self.localOnly = localOnly
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        localOnly = try c.decodeIfPresent(Bool.self, forKey: .localOnly) ?? false
    }
}

// MARK: - Request Bodies

public struct CreateLocalModelProviderBody: Codable, Sendable, Equatable {
    public var name: String
    public var kind: String
    public var baseURL: String
    public var apiKey: String?
    public var defaultModel: String
    public var fastModel: String
    public var deepModel: String
    public var enabled: Bool?
    public var autoFallback: Bool?
    public var backgroundTasksLocal: Bool?

    enum CodingKeys: String, CodingKey {
        case name, kind, enabled
        case baseURL = "base_url"
        case apiKey = "api_key"
        case defaultModel = "default_model"
        case fastModel = "fast_model"
        case deepModel = "deep_model"
        case autoFallback = "auto_fallback"
        case backgroundTasksLocal = "background_tasks_local"
    }

    public init(
        name: String,
        kind: LocalModelProviderKind,
        baseURL: String,
        apiKey: String? = nil,
        defaultModel: String = "",
        fastModel: String = "",
        deepModel: String = "",
        enabled: Bool? = true,
        autoFallback: Bool? = false,
        backgroundTasksLocal: Bool? = false
    ) {
        self.name = name
        self.kind = kind.rawValue
        self.baseURL = baseURL
        self.apiKey = apiKey
        self.defaultModel = defaultModel
        self.fastModel = fastModel
        self.deepModel = deepModel
        self.enabled = enabled
        self.autoFallback = autoFallback
        self.backgroundTasksLocal = backgroundTasksLocal
    }

    public init(
        name: String,
        kind: String,
        baseURL: String,
        apiKey: String? = nil,
        defaultModel: String = "",
        fastModel: String = "",
        deepModel: String = "",
        enabled: Bool? = true,
        autoFallback: Bool? = false,
        backgroundTasksLocal: Bool? = false
    ) {
        self.name = name
        self.kind = kind
        self.baseURL = baseURL
        self.apiKey = apiKey
        self.defaultModel = defaultModel
        self.fastModel = fastModel
        self.deepModel = deepModel
        self.enabled = enabled
        self.autoFallback = autoFallback
        self.backgroundTasksLocal = backgroundTasksLocal
    }
}

public struct PatchLocalModelProviderBody: Codable, Sendable, Equatable {
    public var name: String?
    public var kind: String?
    public var baseURL: String?
    public var apiKey: String?
    public var defaultModel: String?
    public var fastModel: String?
    public var deepModel: String?
    public var enabled: Bool?
    public var autoFallback: Bool?
    public var backgroundTasksLocal: Bool?

    enum CodingKeys: String, CodingKey {
        case name, kind, enabled
        case baseURL = "base_url"
        case apiKey = "api_key"
        case defaultModel = "default_model"
        case fastModel = "fast_model"
        case deepModel = "deep_model"
        case autoFallback = "auto_fallback"
        case backgroundTasksLocal = "background_tasks_local"
    }

    public init(
        name: String? = nil,
        kind: String? = nil,
        baseURL: String? = nil,
        apiKey: String? = nil,
        defaultModel: String? = nil,
        fastModel: String? = nil,
        deepModel: String? = nil,
        enabled: Bool? = nil,
        autoFallback: Bool? = nil,
        backgroundTasksLocal: Bool? = nil
    ) {
        self.name = name
        self.kind = kind
        self.baseURL = baseURL
        self.apiKey = apiKey
        self.defaultModel = defaultModel
        self.fastModel = fastModel
        self.deepModel = deepModel
        self.enabled = enabled
        self.autoFallback = autoFallback
        self.backgroundTasksLocal = backgroundTasksLocal
    }
}

public struct SetLocalOnlyBody: Codable, Sendable, Equatable {
    public var localOnly: Bool

    enum CodingKeys: String, CodingKey {
        case localOnly = "local_only"
    }

    public init(localOnly: Bool) {
        self.localOnly = localOnly
    }
}

private struct LMRouteReq: Encodable { let route: String; let id: String? }
private struct LMPathResp: Decodable { let path: String }
private struct LMKindReq: Encodable { let kind: String }
private struct LMURLResp: Decodable { let url: String }
private struct LMLabelResp: Decodable { let label: String }
private struct LMStatusReq: Encodable { let lastStatus: String }
private struct LMToneResp: Decodable { let tone: String }
private struct LMProviderSummaryItem: Encodable { let enabled: Bool; let lastStatus: String }
private struct LMSummaryReq: Encodable {
    let providers: [LMProviderSummaryItem]
    let modelCount: Int
    let autoFallback: Bool
    let backgroundTasksLocal: Bool
}
private struct LMSummaryResp: Decodable { let summary: String }

// MARK: - API Request Builders

public enum LocalModelsAPI {
    public static let invalidation = QueryInvalidation(
        resources: ["chat-models", "bootstrap"],
        prefixes: [["local-models"]]
    )

    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        let json = peAgentsCall(
            op: "local_models.route_path",
            inputJson: RustBridge.encode(LMRouteReq(route: route, id: id))
        )
        return RustBridge.decode(LMPathResp.self, from: json)?.path ?? fallback
    }

    /// GET /api/v1/local-models/providers
    public static func listProviders() -> APIRequest<LocalModelsProvidersResponse> {
        .get(routePath("providers", fallback: "/local-models/providers"))
    }

    /// POST /api/v1/local-models/providers
    public static func createProvider(_ body: CreateLocalModelProviderBody) -> APIRequest<LocalModelProviderResponse> {
        .post(routePath("providers", fallback: "/local-models/providers"), body: .json(body))
    }

    /// POST /api/v1/local-models/providers
    public static func createProvider(
        name: String,
        kind: LocalModelProviderKind,
        baseURL: String,
        apiKey: String? = nil,
        defaultModel: String = "",
        fastModel: String = "",
        deepModel: String = "",
        enabled: Bool? = true,
        autoFallback: Bool? = false,
        backgroundTasksLocal: Bool? = false
    ) -> APIRequest<LocalModelProviderResponse> {
        createProvider(
            CreateLocalModelProviderBody(
                name: name,
                kind: kind,
                baseURL: baseURL,
                apiKey: apiKey,
                defaultModel: defaultModel,
                fastModel: fastModel,
                deepModel: deepModel,
                enabled: enabled,
                autoFallback: autoFallback,
                backgroundTasksLocal: backgroundTasksLocal
            )
        )
    }

    /// PATCH /api/v1/local-models/providers/{id}
    public static func patchProvider(id: String, _ body: PatchLocalModelProviderBody) -> APIRequest<LocalModelProviderResponse> {
        .patch(routePath("provider", id: id, fallback: "/local-models/providers/\(APIPath.escape(id))"), template: "/local-models/providers/{id}", body: .json(body))
    }

    /// PATCH /api/v1/local-models/providers/{id}
    public static func patchProvider(
        id: String,
        name: String? = nil,
        kind: LocalModelProviderKind? = nil,
        baseURL: String? = nil,
        apiKey: String? = nil,
        defaultModel: String? = nil,
        fastModel: String? = nil,
        deepModel: String? = nil,
        enabled: Bool? = nil,
        autoFallback: Bool? = nil,
        backgroundTasksLocal: Bool? = nil
    ) -> APIRequest<LocalModelProviderResponse> {
        patchProvider(
            id: id,
            PatchLocalModelProviderBody(
                name: name,
                kind: kind?.rawValue,
                baseURL: baseURL,
                apiKey: apiKey,
                defaultModel: defaultModel,
                fastModel: fastModel,
                deepModel: deepModel,
                enabled: enabled,
                autoFallback: autoFallback,
                backgroundTasksLocal: backgroundTasksLocal
            )
        )
    }

    /// DELETE /api/v1/local-models/providers/{id} (204 No Content)
    public static func deleteProvider(id: String) -> APIRequest<APIEmpty> {
        .delete(routePath("provider", id: id, fallback: "/local-models/providers/\(APIPath.escape(id))"), template: "/local-models/providers/{id}", decode: .empty)
    }

    /// POST /api/v1/local-models/providers/{id}/probe
    public static func probeProvider(id: String) -> APIRequest<LocalModelProviderResponse> {
        .post(routePath("probe_provider", id: id, fallback: "/local-models/providers/\(APIPath.escape(id))/probe"), template: "/local-models/providers/{id}/probe")
    }

    /// GET /api/v1/local-models/status
    public static func getStatus() -> APIRequest<LocalModelsStatusResponse> {
        .get(routePath("status", fallback: "/local-models/status"))
    }

    /// PUT /api/v1/spaces/{id}/local-only
    public static func setSpaceLocalOnly(spaceId: String, localOnly: Bool) -> APIRequest<LocalOnlyToggleResponse> {
        .put(
            routePath("space_local_only", id: spaceId, fallback: "/spaces/\(APIPath.escape(spaceId))/local-only"),
            template: "/spaces/{id}/local-only",
            body: .json(SetLocalOnlyBody(localOnly: localOnly))
        )
    }

    /// PUT /api/v1/personas/{id}/local-only
    public static func setPersonaLocalOnly(personaId: String, localOnly: Bool) -> APIRequest<LocalOnlyToggleResponse> {
        .put(
            routePath("persona_local_only", id: personaId, fallback: "/personas/\(APIPath.escape(personaId))/local-only"),
            template: "/personas/{id}/local-only",
            body: .json(SetLocalOnlyBody(localOnly: localOnly))
        )
    }

    /// PUT /api/v1/chats/{id}/local-only
    public static func setChatLocalOnly(chatId: String, localOnly: Bool) -> APIRequest<LocalOnlyToggleResponse> {
        .put(
            routePath("chat_local_only", id: chatId, fallback: "/chats/\(APIPath.escape(chatId))/local-only"),
            template: "/chats/{id}/local-only",
            body: .json(SetLocalOnlyBody(localOnly: localOnly))
        )
    }

    /// GET /api/v1/local-models/privacy-locks
    public static func getPrivacyLocks() -> APIRequest<LocalPrivacyLocksResponse> {
        .get(routePath("privacy_locks", fallback: "/local-models/privacy-locks"))
    }
}

// MARK: - Pure Logic Helpers

public enum LocalModelsLogic: Sendable {
    public static func defaultBaseURL(for kind: LocalModelProviderKind) -> String {
        let json = peAgentsCall(
            op: "local_models.default_base_url",
            inputJson: RustBridge.encode(LMKindReq(kind: kind.rawValue))
        )
        return RustBridge.decode(LMURLResp.self, from: json)?.url ?? "http://127.0.0.1:11434/v1"
    }

    public static func kindLabel(_ kind: LocalModelProviderKind) -> String {
        kindLabel(rawKind: kind.rawValue)
    }

    public static func kindLabel(rawKind: String) -> String {
        let json = peAgentsCall(
            op: "local_models.kind_label",
            inputJson: RustBridge.encode(LMKindReq(kind: rawKind))
        )
        return RustBridge.decode(LMLabelResp.self, from: json)?.label ?? (rawKind.isEmpty ? "Local" : rawKind)
    }

    public static func statusTone(for provider: LocalModelProvider) -> String {
        let json = peAgentsCall(
            op: "local_models.status_tone",
            inputJson: RustBridge.encode(LMStatusReq(lastStatus: provider.lastStatus))
        )
        return RustBridge.decode(LMToneResp.self, from: json)?.tone ?? "muted"
    }

    public static func summaryLine(status: LocalModelsStatusResponse) -> String {
        let req = LMSummaryReq(
            providers: status.providers.map { LMProviderSummaryItem(enabled: $0.enabled, lastStatus: $0.lastStatus) },
            modelCount: status.models.count,
            autoFallback: status.autoFallback,
            backgroundTasksLocal: status.backgroundTasksLocal
        )
        let json = peAgentsCall(op: "local_models.summary_line", inputJson: RustBridge.encode(req))
        return RustBridge.decode(LMSummaryResp.self, from: json)?.summary ?? "No local model providers configured."
    }
}
