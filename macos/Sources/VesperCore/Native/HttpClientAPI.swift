import Foundation
import VesperClient

private func decodeNormalizedRaw(_ decoder: any Decoder) -> String {
    (try? decoder.singleValueContainer().decode(String.self))?
        .trimmingCharacters(in: .whitespacesAndNewlines)
        .lowercased() ?? ""
}

// MARK: - Enums

public enum HttpAuthType: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case inherit, none, bearer, basic, apikey, oauth2
    public var id: String { rawValue }
    public init(from decoder: any Decoder) throws { self = HttpAuthType(rawValue: decodeNormalizedRaw(decoder)) ?? .none }
}

public enum HttpAPIKeyPlacement: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case header, query
    public var id: String { rawValue }
    public init(from decoder: any Decoder) throws { self = HttpAPIKeyPlacement(rawValue: decodeNormalizedRaw(decoder)) ?? .header }
}

public enum HttpBodyMode: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case none, json, raw
    case formUrlencoded = "form_urlencoded"
    case multipart

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .none: "None"
        case .json: "JSON"
        case .raw: "Raw text"
        case .formUrlencoded: "Form URL-encoded"
        case .multipart: "Multipart form"
        }
    }

    public init(from decoder: any Decoder) throws { self = HttpBodyMode(rawValue: decodeNormalizedRaw(decoder)) ?? .none }
}

public enum HttpEnvColor: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case green, amber, red, blue, purple, gray

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .green: "Green (nonprod/dev)"
        case .amber: "Amber (staging)"
        case .red: "Red (prod)"
        case .blue: "Blue"
        case .purple: "Purple"
        case .gray: "Gray"
        }
    }

    public init(from decoder: any Decoder) throws { self = HttpEnvColor(rawValue: decodeNormalizedRaw(decoder)) ?? .green }
}

extension HttpImportFormat: Identifiable {
    public var id: String { rawValue }
    public var label: String {
        switch self {
        case .bru: "Bruno (.bru / .zip)"
        case .curl: "cURL"
        case .openapi: "OpenAPI 3"
        }
    }
}

// MARK: - Core Value Types

public struct HttpEnvVar: Codable, Sendable, Equatable, Hashable {
    public var key: String
    public var value: String
    public var secretHandle: String
    public var enabled: Bool

    public init(key: String = "", value: String = "", secretHandle: String = "", enabled: Bool = true) {
        self.key = key
        self.value = value
        self.secretHandle = secretHandle
        self.enabled = enabled
    }

    enum CodingKeys: String, CodingKey {
        case key, value, enabled
        case secretHandle = "secret_handle"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.key = try c.decodeIfPresent(String.self, forKey: .key) ?? ""
        self.value = try c.decodeIfPresent(String.self, forKey: .value) ?? ""
        self.secretHandle = try c.decodeIfPresent(String.self, forKey: .secretHandle) ?? ""
        self.enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
    }
}

public struct HttpOAuth2Config: Codable, Sendable, Equatable, Hashable {
    public var grantType: String
    public var tokenUrl: String
    public var clientId: String
    public var clientSecret: String
    public var scope: String
    public var audience: String

    public init(
        grantType: String = "client_credentials",
        tokenUrl: String = "",
        clientId: String = "",
        clientSecret: String = "",
        scope: String = "",
        audience: String = ""
    ) {
        self.grantType = grantType.isEmpty ? "client_credentials" : grantType
        self.tokenUrl = tokenUrl
        self.clientId = clientId
        self.clientSecret = clientSecret
        self.scope = scope
        self.audience = audience
    }

    enum CodingKeys: String, CodingKey {
        case grantType = "grant_type", tokenUrl = "token_url"
        case clientId = "client_id", clientSecret = "client_secret"
        case scope, audience
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let gt = try c.decodeIfPresent(String.self, forKey: .grantType) ?? ""
        self.grantType = gt.isEmpty ? "client_credentials" : gt
        self.tokenUrl = try c.decodeIfPresent(String.self, forKey: .tokenUrl) ?? ""
        self.clientId = try c.decodeIfPresent(String.self, forKey: .clientId) ?? ""
        self.clientSecret = try c.decodeIfPresent(String.self, forKey: .clientSecret) ?? ""
        self.scope = try c.decodeIfPresent(String.self, forKey: .scope) ?? ""
        self.audience = try c.decodeIfPresent(String.self, forKey: .audience) ?? ""
    }
}

public struct HttpAuthConfig: Codable, Sendable, Equatable, Hashable {
    public var type: HttpAuthType
    public var token: String?
    public var username: String?
    public var password: String?
    public var apiKeyName: String?
    public var apiKeyValue: String?
    public var apiKeyIn: HttpAPIKeyPlacement?
    public var oauth2: HttpOAuth2Config?

    public static let none = HttpAuthConfig(type: .none)
    public static let inherit = HttpAuthConfig(type: .inherit)

    public init(
        type: HttpAuthType = .none,
        token: String? = nil,
        username: String? = nil,
        password: String? = nil,
        apiKeyName: String? = nil,
        apiKeyValue: String? = nil,
        apiKeyIn: HttpAPIKeyPlacement? = nil,
        oauth2: HttpOAuth2Config? = nil
    ) {
        self.type = type
        self.token = token
        self.username = username
        self.password = password
        self.apiKeyName = apiKeyName
        self.apiKeyValue = apiKeyValue
        self.apiKeyIn = apiKeyIn
        self.oauth2 = oauth2
    }

    enum CodingKeys: String, CodingKey {
        case type, token, username, password, oauth2
        case apiKeyName = "api_key_name", apiKeyValue = "api_key_value", apiKeyIn = "api_key_in"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.type = try c.decodeIfPresent(HttpAuthType.self, forKey: .type) ?? .none
        self.token = try c.decodeIfPresent(String.self, forKey: .token)
        self.username = try c.decodeIfPresent(String.self, forKey: .username)
        self.password = try c.decodeIfPresent(String.self, forKey: .password)
        self.apiKeyName = try c.decodeIfPresent(String.self, forKey: .apiKeyName)
        self.apiKeyValue = try c.decodeIfPresent(String.self, forKey: .apiKeyValue)
        if let rawIn = try c.decodeIfPresent(String.self, forKey: .apiKeyIn)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased(), !rawIn.isEmpty
        {
            self.apiKeyIn = HttpAPIKeyPlacement(rawValue: rawIn) ?? .header
        } else {
            self.apiKeyIn = nil
        }
        self.oauth2 = try c.decodeIfPresent(HttpOAuth2Config.self, forKey: .oauth2)
    }
}

// MARK: - Domain Entities

public struct HttpWorkspace: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var description: String
    public var activeEnvironmentId: String?
    public var defaultAuth: HttpAuthConfig
    public var defaultHeaders: [HttpKeyValue]
    public var defaultVars: [HttpEnvVar]
    public var createdAt: String
    public var updatedAt: String

    public init(
        id: String,
        name: String,
        description: String = "",
        activeEnvironmentId: String? = nil,
        defaultAuth: HttpAuthConfig = .none,
        defaultHeaders: [HttpKeyValue] = [],
        defaultVars: [HttpEnvVar] = [],
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.name = name
        self.description = description
        self.activeEnvironmentId = activeEnvironmentId
        self.defaultAuth = defaultAuth
        self.defaultHeaders = defaultHeaders
        self.defaultVars = defaultVars
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    enum CodingKeys: String, CodingKey {
        case id, name, description
        case activeEnvironmentId = "active_environment_id"
        case defaultAuth = "default_auth", defaultHeaders = "default_headers", defaultVars = "default_vars"
        case createdAt = "created_at", updatedAt = "updated_at"
    }
}

public struct HttpEnvironment: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var httpWorkspaceId: String
    public var name: String
    public var color: HttpEnvColor
    public var variables: [HttpEnvVar]
    public var sortOrder: Int
    public var createdAt: String
    public var updatedAt: String

    public init(
        id: String,
        httpWorkspaceId: String,
        name: String,
        color: HttpEnvColor = .green,
        variables: [HttpEnvVar] = [],
        sortOrder: Int = 0,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.httpWorkspaceId = httpWorkspaceId
        self.name = name
        self.color = color
        self.variables = variables
        self.sortOrder = sortOrder
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    enum CodingKeys: String, CodingKey {
        case id, name, color, variables
        case httpWorkspaceId = "http_workspace_id", sortOrder = "sort_order"
        case createdAt = "created_at", updatedAt = "updated_at"
    }
}

public struct HttpFolder: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var httpWorkspaceId: String
    public var parentFolderId: String?
    public var name: String
    public var defaultAuth: HttpAuthConfig
    public var defaultHeaders: [HttpKeyValue]
    public var sortOrder: Int
    public var createdAt: String
    public var updatedAt: String

    public init(
        id: String,
        httpWorkspaceId: String,
        parentFolderId: String? = nil,
        name: String,
        defaultAuth: HttpAuthConfig = .inherit,
        defaultHeaders: [HttpKeyValue] = [],
        sortOrder: Int = 0,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.httpWorkspaceId = httpWorkspaceId
        self.parentFolderId = parentFolderId
        self.name = name
        self.defaultAuth = defaultAuth
        self.defaultHeaders = defaultHeaders
        self.sortOrder = sortOrder
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    enum CodingKeys: String, CodingKey {
        case id, name
        case httpWorkspaceId = "http_workspace_id", parentFolderId = "parent_folder_id"
        case defaultAuth = "default_auth", defaultHeaders = "default_headers", sortOrder = "sort_order"
        case createdAt = "created_at", updatedAt = "updated_at"
    }
}

public struct HttpRequest: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var httpWorkspaceId: String
    public var folderId: String?
    public var name: String
    public var method: String
    public var url: String
    public var params: [HttpKeyValue]
    public var headers: [HttpKeyValue]
    public var auth: HttpAuthConfig
    public var bodyMode: HttpBodyMode
    public var body: String
    public var bodyForm: [HttpKeyValue]
    public var timeoutMs: Int
    public var followRedirects: Bool
    public var sortOrder: Int
    public var createdAt: String
    public var updatedAt: String

    public init(
        id: String,
        httpWorkspaceId: String,
        folderId: String? = nil,
        name: String,
        method: String = "GET",
        url: String = "",
        params: [HttpKeyValue] = [],
        headers: [HttpKeyValue] = [],
        auth: HttpAuthConfig = .inherit,
        bodyMode: HttpBodyMode = .none,
        body: String = "",
        bodyForm: [HttpKeyValue] = [],
        timeoutMs: Int = 30000,
        followRedirects: Bool = true,
        sortOrder: Int = 0,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.httpWorkspaceId = httpWorkspaceId
        self.folderId = folderId
        self.name = name
        self.method = method
        self.url = url
        self.params = params
        self.headers = headers
        self.auth = auth
        self.bodyMode = bodyMode
        self.body = body
        self.bodyForm = bodyForm
        self.timeoutMs = timeoutMs
        self.followRedirects = followRedirects
        self.sortOrder = sortOrder
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    enum CodingKeys: String, CodingKey {
        case id, name, method, url, params, headers, auth, body
        case httpWorkspaceId = "http_workspace_id", folderId = "folder_id"
        case bodyMode = "body_mode", bodyForm = "body_form"
        case timeoutMs = "timeout_ms", followRedirects = "follow_redirects", sortOrder = "sort_order"
        case createdAt = "created_at", updatedAt = "updated_at"
    }
}

public struct HttpExecution: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var httpWorkspaceId: String
    public var requestId: String?
    public var environmentId: String?
    public var environmentName: String
    public var method: String
    public var resolvedUrl: String
    public var requestHeaders: [String: String]
    public var requestBody: String
    public var statusCode: Int
    public var statusText: String
    public var durationMs: Int
    public var sizeBytes: Int
    public var responseHeaders: [String: [String]]
    public var responseBody: String
    public var responseTruncated: Bool
    public var error: String?
    public var createdAt: String

    public init(
        id: String,
        httpWorkspaceId: String,
        requestId: String? = nil,
        environmentId: String? = nil,
        environmentName: String = "",
        method: String = "GET",
        resolvedUrl: String = "",
        requestHeaders: [String: String] = [:],
        requestBody: String = "",
        statusCode: Int = 0,
        statusText: String = "",
        durationMs: Int = 0,
        sizeBytes: Int = 0,
        responseHeaders: [String: [String]] = [:],
        responseBody: String = "",
        responseTruncated: Bool = false,
        error: String? = nil,
        createdAt: String = ""
    ) {
        self.id = id
        self.httpWorkspaceId = httpWorkspaceId
        self.requestId = requestId
        self.environmentId = environmentId
        self.environmentName = environmentName
        self.method = method
        self.resolvedUrl = resolvedUrl
        self.requestHeaders = requestHeaders
        self.requestBody = requestBody
        self.statusCode = statusCode
        self.statusText = statusText
        self.durationMs = durationMs
        self.sizeBytes = sizeBytes
        self.responseHeaders = responseHeaders
        self.responseBody = responseBody
        self.responseTruncated = responseTruncated
        self.error = error.flatMap { $0.isEmpty ? nil : $0 }
        self.createdAt = createdAt
    }

    enum CodingKeys: String, CodingKey {
        case id, method, error
        case httpWorkspaceId = "http_workspace_id", requestId = "request_id"
        case environmentId = "environment_id", environmentName = "environment_name"
        case resolvedUrl = "resolved_url", requestHeaders = "request_headers", requestBody = "request_body"
        case statusCode = "status_code", statusText = "status_text"
        case durationMs = "duration_ms", sizeBytes = "size_bytes"
        case responseHeaders = "response_headers", responseBody = "response_body", responseTruncated = "response_truncated"
        case createdAt = "created_at"
    }
}

public struct HttpWorkspaceBundle: Codable, Sendable, Equatable {
    public var workspace: HttpWorkspace
    public var environments: [HttpEnvironment]
    public var folders: [HttpFolder]
    public var requests: [HttpRequest]

    public init(
        workspace: HttpWorkspace,
        environments: [HttpEnvironment] = [],
        folders: [HttpFolder] = [],
        requests: [HttpRequest] = []
    ) {
        self.workspace = workspace
        self.environments = environments
        self.folders = folders
        self.requests = requests
    }
}

public struct HttpWorkspaceList: Codable, Sendable, Equatable {
    public var workspaces: [HttpWorkspace]
    public init(workspaces: [HttpWorkspace] = []) { self.workspaces = workspaces }
}

public struct HttpExecutionList: Codable, Sendable, Equatable {
    public var executions: [HttpExecution]
    public init(executions: [HttpExecution] = []) { self.executions = executions }
}

// MARK: - Mutation Inputs

public struct HttpWorkspaceInput: Codable, Sendable, Equatable {
    public var name: String
    public var description: String
    public var activeEnvironmentId: String?
    public var defaultAuth: HttpAuthConfig
    public var defaultHeaders: [HttpKeyValue]
    public var defaultVars: [HttpEnvVar]
    public var seedEnvironments: Bool?

    public init(
        name: String,
        description: String = "",
        activeEnvironmentId: String? = nil,
        defaultAuth: HttpAuthConfig = .none,
        defaultHeaders: [HttpKeyValue] = [],
        defaultVars: [HttpEnvVar] = [],
        seedEnvironments: Bool? = nil
    ) {
        self.name = name
        self.description = description
        self.activeEnvironmentId = activeEnvironmentId
        self.defaultAuth = defaultAuth
        self.defaultHeaders = defaultHeaders
        self.defaultVars = defaultVars
        self.seedEnvironments = seedEnvironments
    }

    enum CodingKeys: String, CodingKey {
        case name, description
        case activeEnvironmentId = "active_environment_id"
        case defaultAuth = "default_auth", defaultHeaders = "default_headers", defaultVars = "default_vars"
        case seedEnvironments = "seed_environments"
    }
}

public struct HttpActiveEnvironmentPatch: Codable, Sendable, Equatable {
    public var environmentId: String?
    public init(environmentId: String?) { self.environmentId = environmentId }
    enum CodingKeys: String, CodingKey { case environmentId = "environment_id" }
    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(environmentId, forKey: .environmentId)
    }
}

public struct HttpEnvironmentInput: Codable, Sendable, Equatable {
    public var name: String
    public var color: HttpEnvColor
    public var variables: [HttpEnvVar]
    public var sortOrder: Int

    public init(name: String, color: HttpEnvColor = .green, variables: [HttpEnvVar] = [], sortOrder: Int = 0) {
        self.name = name
        self.color = color
        self.variables = variables
        self.sortOrder = sortOrder
    }

    enum CodingKeys: String, CodingKey {
        case name, color, variables
        case sortOrder = "sort_order"
    }
}

public struct HttpFolderInput: Codable, Sendable, Equatable {
    public var parentFolderId: String?
    public var name: String
    public var defaultAuth: HttpAuthConfig
    public var defaultHeaders: [HttpKeyValue]
    public var sortOrder: Int

    public init(
        parentFolderId: String? = nil,
        name: String,
        defaultAuth: HttpAuthConfig = .inherit,
        defaultHeaders: [HttpKeyValue] = [],
        sortOrder: Int = 0
    ) {
        self.parentFolderId = parentFolderId
        self.name = name
        self.defaultAuth = defaultAuth
        self.defaultHeaders = defaultHeaders
        self.sortOrder = sortOrder
    }

    enum CodingKeys: String, CodingKey {
        case name
        case parentFolderId = "parent_folder_id"
        case defaultAuth = "default_auth", defaultHeaders = "default_headers", sortOrder = "sort_order"
    }
}

public struct HttpRequestDraftInput: Codable, Sendable, Equatable {
    public var folderId: String?
    public var name: String
    public var method: String
    public var url: String
    public var params: [HttpKeyValue]
    public var headers: [HttpKeyValue]
    public var auth: HttpAuthConfig
    public var bodyMode: HttpBodyMode
    public var body: String
    public var bodyForm: [HttpKeyValue]
    public var timeoutMs: Int
    public var followRedirects: Bool
    public var sortOrder: Int

    public init(
        folderId: String? = nil,
        name: String,
        method: String = "GET",
        url: String = "",
        params: [HttpKeyValue] = [],
        headers: [HttpKeyValue] = [],
        auth: HttpAuthConfig = .inherit,
        bodyMode: HttpBodyMode = .none,
        body: String = "",
        bodyForm: [HttpKeyValue] = [],
        timeoutMs: Int = 30000,
        followRedirects: Bool = true,
        sortOrder: Int = 0
    ) {
        self.folderId = folderId
        self.name = name
        self.method = method
        self.url = url
        self.params = params
        self.headers = headers
        self.auth = auth
        self.bodyMode = bodyMode
        self.body = body
        self.bodyForm = bodyForm
        self.timeoutMs = timeoutMs
        self.followRedirects = followRedirects
        self.sortOrder = sortOrder
    }

    enum CodingKeys: String, CodingKey {
        case name, method, url, params, headers, auth, body
        case folderId = "folder_id", bodyMode = "body_mode", bodyForm = "body_form"
        case timeoutMs = "timeout_ms", followRedirects = "follow_redirects", sortOrder = "sort_order"
    }
}

public typealias HttpRequestDraft = HttpRequestDraftInput

public struct HttpRunRequestOptions: Codable, Sendable, Equatable {
    public var environmentId: String?
    public var override: HttpRequestDraftInput?

    public init(environmentId: String? = nil, override: HttpRequestDraftInput? = nil) {
        self.environmentId = environmentId
        self.override = override
    }

    enum CodingKeys: String, CodingKey {
        case environmentId = "environment_id", override
    }
}

// MARK: - API Request Builders

/// Typed endpoints for `/api/v1/http/...` (backed by Rust `vesper-client-api` `api_http_client_*`).
public enum HttpClientAPI {
    private static func rustPath(_ route: String, id: String? = nil, fallback: String) -> String {
        enApiHttpPath(route: route, id: id) ?? fallback
    }

    public static func listWorkspaces() -> APIRequest<HttpWorkspaceList> {
        .get(rustPath("workspaces", fallback: "/api/v1/http/workspaces"), template: "/http/workspaces")
    }

    public static func getWorkspaceBundle(id: String) -> APIRequest<HttpWorkspaceBundle> {
        .get(rustPath("workspace", id: id, fallback: "/api/v1/http/workspaces/\(APIPath.escape(id))"), template: "/http/workspaces/{id}")
    }

    public static func createWorkspace(_ body: HttpWorkspaceInput) -> APIRequest<HttpWorkspaceBundle> {
        .post(rustPath("workspaces", fallback: "/api/v1/http/workspaces"), template: "/http/workspaces", body: .json(body))
    }

    public static func updateWorkspace(id: String, body: HttpWorkspaceInput) -> APIRequest<HttpWorkspace> {
        .put(rustPath("workspace", id: id, fallback: "/api/v1/http/workspaces/\(APIPath.escape(id))"), template: "/http/workspaces/{id}", body: .json(body))
    }

    public static func setActiveEnvironment(workspaceId: String, environmentId: String?) -> APIRequest<HttpWorkspace> {
        .patch(
            rustPath("active_environment", id: workspaceId, fallback: "/api/v1/http/workspaces/\(APIPath.escape(workspaceId))/active-environment"),
            template: "/http/workspaces/{id}/active-environment",
            body: .json(HttpActiveEnvironmentPatch(environmentId: environmentId))
        )
    }

    public static func deleteWorkspace(id: String) -> APIRequest<APIEmpty> {
        .delete(rustPath("workspace", id: id, fallback: "/api/v1/http/workspaces/\(APIPath.escape(id))"), template: "/http/workspaces/{id}", decode: .empty)
    }

    public static func createEnvironment(workspaceId: String, body: HttpEnvironmentInput) -> APIRequest<HttpEnvironment> {
        .post(rustPath("workspace_environments", id: workspaceId, fallback: "/api/v1/http/workspaces/\(APIPath.escape(workspaceId))/environments"), template: "/http/workspaces/{id}/environments", body: .json(body))
    }

    public static func updateEnvironment(id: String, body: HttpEnvironmentInput) -> APIRequest<HttpEnvironment> {
        .put(rustPath("environment", id: id, fallback: "/api/v1/http/environments/\(APIPath.escape(id))"), template: "/http/environments/{id}", body: .json(body))
    }

    public static func deleteEnvironment(id: String) -> APIRequest<APIEmpty> {
        .delete(rustPath("environment", id: id, fallback: "/api/v1/http/environments/\(APIPath.escape(id))"), template: "/http/environments/{id}", decode: .empty)
    }

    public static func createFolder(workspaceId: String, body: HttpFolderInput) -> APIRequest<HttpFolder> {
        .post(rustPath("workspace_folders", id: workspaceId, fallback: "/api/v1/http/workspaces/\(APIPath.escape(workspaceId))/folders"), template: "/http/workspaces/{id}/folders", body: .json(body))
    }

    public static func updateFolder(id: String, body: HttpFolderInput) -> APIRequest<HttpFolder> {
        .put(rustPath("folder", id: id, fallback: "/api/v1/http/folders/\(APIPath.escape(id))"), template: "/http/folders/{id}", body: .json(body))
    }

    public static func deleteFolder(id: String) -> APIRequest<APIEmpty> {
        .delete(rustPath("folder", id: id, fallback: "/api/v1/http/folders/\(APIPath.escape(id))"), template: "/http/folders/{id}", decode: .empty)
    }

    public static func createRequest(workspaceId: String, body: HttpRequestDraftInput) -> APIRequest<HttpRequest> {
        .post(rustPath("workspace_requests", id: workspaceId, fallback: "/api/v1/http/workspaces/\(APIPath.escape(workspaceId))/requests"), template: "/http/workspaces/{id}/requests", body: .json(body))
    }

    public static func updateRequest(id: String, body: HttpRequestDraftInput) -> APIRequest<HttpRequest> {
        .put(rustPath("request", id: id, fallback: "/api/v1/http/requests/\(APIPath.escape(id))"), template: "/http/requests/{id}", body: .json(body))
    }

    public static func deleteRequest(id: String) -> APIRequest<APIEmpty> {
        .delete(rustPath("request", id: id, fallback: "/api/v1/http/requests/\(APIPath.escape(id))"), template: "/http/requests/{id}", decode: .empty)
    }

    public static func listRequestExecutions(requestId: String, limit: Int = 25) -> APIRequest<HttpExecutionList> {
        .get(
            rustPath("request_executions", id: requestId, fallback: "/api/v1/http/requests/\(APIPath.escape(requestId))/executions"),
            template: "/http/requests/{id}/executions",
            query: APIQuery.items(("limit", limit))
        )
    }

    public static func runRequest(requestId: String, options: HttpRunRequestOptions = HttpRunRequestOptions()) -> APIRequest<HttpExecution> {
        .post(rustPath("run_request", id: requestId, fallback: "/api/v1/http/requests/\(APIPath.escape(requestId))/run"), template: "/http/requests/{id}/run", body: .json(options))
    }

    public static func importCollection(workspaceId: String, body: HttpImportInput) -> APIRequest<HttpImportResult> {
        .post(rustPath("import", id: workspaceId, fallback: "/api/v1/http/workspaces/\(APIPath.escape(workspaceId))/import"), template: "/http/workspaces/{id}/import", body: .json(body))
    }

    // MARK: Cache Invalidation

    public static let workspacesInvalidation = QueryInvalidation(prefixes: [["http", "workspaces"]])

    public static func bundleInvalidation(workspaceId: String) -> QueryInvalidation {
        QueryInvalidation(prefixes: [["http", "workspaces", workspaceId]])
    }

    public static func executionsInvalidation(requestId: String) -> QueryInvalidation {
        QueryInvalidation(prefixes: [["http", "requests", requestId, "executions"]])
    }
}
