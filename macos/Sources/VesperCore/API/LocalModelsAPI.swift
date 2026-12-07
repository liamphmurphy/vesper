import Foundation
import VesperClient

// MARK: - Provider Kind

extension LocalModelProviderKind: Identifiable {
    public var id: String { rawValue }
    public var label: String {
        LocalModelsLogic.kindLabel(self)
    }
    public var defaultBaseURL: String {
        LocalModelsLogic.defaultBaseURL(for: self)
    }
}

// MARK: - Models


extension LocalModelProvider {
    public var providerKind: LocalModelProviderKind? {
        LocalModelProviderKind(rawValue: kind)
    }
}

extension CatalogLocalModel: Identifiable {
    public var id: String { "\(providerId):\(modelId)" }
}


// MARK: - Request Bodies

extension CreateLocalModelProviderBody {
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
        self.init(
            name: name,
            kind: kind.rawValue,
            baseURL: baseURL,
            apiKey: apiKey,
            defaultModel: defaultModel,
            fastModel: fastModel,
            deepModel: deepModel,
            enabled: enabled,
            autoFallback: autoFallback,
            backgroundTasksLocal: backgroundTasksLocal
        )
    }
}


// MARK: - API Request Builders

public enum LocalModelsAPI {
    public static let invalidation = QueryInvalidation(
        resources: ["chat-models", "bootstrap"],
        prefixes: [["local-models"]]
    )

    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peLlmRoutePath(route: route, id: id) ?? fallback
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
        peLlmDefaultBaseUrl(kind: kind.rawValue)
    }

    public static func kindLabel(_ kind: LocalModelProviderKind) -> String {
        kindLabel(rawKind: kind.rawValue)
    }

    public static func kindLabel(rawKind: String) -> String {
        peLlmKindLabel(rawKind: rawKind)
    }

    public static func statusTone(for provider: LocalModelProvider) -> String {
        peLlmStatusTone(lastStatus: provider.lastStatus)
    }

    public static func summaryLine(status: LocalModelsStatusResponse) -> String {
        peLlmSummaryLine(
            providers: status.providers.map {
                PeLlmProviderSummaryInput(enabled: $0.enabled, lastStatus: $0.lastStatus)
            },
            modelCount: Int64(status.models.count),
            autoFallback: status.autoFallback,
            backgroundTasksLocal: status.backgroundTasksLocal
        )
    }
}
