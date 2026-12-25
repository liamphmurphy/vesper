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
}

// MARK: - Pure Logic Helpers

public enum LocalModelsLogic: Sendable {
    public static func defaultBaseURL(for kind: LocalModelProviderKind) -> String {
        peLlmDefaultBaseUrl(kind: kind.rawValue)
    }

    public static func kindLabel(_ kind: LocalModelProviderKind) -> String {
        peLlmKindLabel(rawKind: kind.rawValue)
    }

    public static func statusTone(for provider: LocalModelProvider) -> String {
        peLlmStatusTone(lastStatus: provider.lastStatus)
    }
}
