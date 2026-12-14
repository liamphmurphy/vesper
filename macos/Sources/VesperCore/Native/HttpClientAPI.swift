import Foundation
import VesperClient

// MARK: - Enum Extensions

extension HttpAuthType: Identifiable {
    public var id: String { rawValue }
}

extension HttpAPIKeyPlacement: Identifiable {
    public var id: String { rawValue }
}

extension HttpBodyMode: Identifiable {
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
}

extension HttpEnvColor: Identifiable {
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

// MARK: - Value Type Extensions & Custom-Encoded DTOs

extension HttpAuthConfig {
    public static let none = HttpAuthConfig(type: .none)
    public static let inherit = HttpAuthConfig(type: .inherit)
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

public typealias HttpRequestDraft = HttpRequestDraftInput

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
