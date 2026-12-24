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

    public static func deleteFolder(id: String) -> APIRequest<APIEmpty> {
        .delete(rustPath("folder", id: id, fallback: "/api/v1/http/folders/\(APIPath.escape(id))"), template: "/http/folders/{id}", decode: .empty)
    }
}
