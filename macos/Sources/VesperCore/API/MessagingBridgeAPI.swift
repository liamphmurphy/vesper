import Foundation
import VesperClient

private struct MessagingRouteReq: Encodable { let route: String }
private struct MessagingPathResp: Decodable { let path: String }

public struct MessagingBridgeConfig: Codable, Sendable, Equatable {
    public var workspaceId: String?
    public var enabled: Bool
    public var transport: String
    public var allowlistedSenders: [String]
    public var defaultSpaceId: String?
    public var quietHoursEnabled: Bool
    public var quietHoursStart: String
    public var quietHoursEnd: String
    public var coalesceWindowSec: Int
    public var highRiskConfirm: Bool
    public var updatedAt: String?

    enum CodingKeys: String, CodingKey {
        case workspaceId = "workspace_id"
        case enabled
        case transport
        case allowlistedSenders = "allowlisted_senders"
        case defaultSpaceId = "default_space_id"
        case quietHoursEnabled = "quiet_hours_enabled"
        case quietHoursStart = "quiet_hours_start"
        case quietHoursEnd = "quiet_hours_end"
        case coalesceWindowSec = "coalesce_window_sec"
        case highRiskConfirm = "high_risk_confirm"
        case updatedAt = "updated_at"
    }

    public init(
        workspaceId: String? = nil,
        enabled: Bool = false,
        transport: String = "imessage",
        allowlistedSenders: [String] = [],
        defaultSpaceId: String? = nil,
        quietHoursEnabled: Bool = true,
        quietHoursStart: String = "22:00",
        quietHoursEnd: String = "07:00",
        coalesceWindowSec: Int = 45,
        highRiskConfirm: Bool = true,
        updatedAt: String? = nil
    ) {
        self.workspaceId = workspaceId
        self.enabled = enabled
        self.transport = transport
        self.allowlistedSenders = allowlistedSenders
        self.defaultSpaceId = defaultSpaceId
        self.quietHoursEnabled = quietHoursEnabled
        self.quietHoursStart = quietHoursStart
        self.quietHoursEnd = quietHoursEnd
        self.coalesceWindowSec = coalesceWindowSec
        self.highRiskConfirm = highRiskConfirm
        self.updatedAt = updatedAt
    }
}

public struct MessagingBridgeTransportHealth: Codable, Sendable, Equatable, Identifiable {
    public var id: String { name }
    public let name: String
    public let available: Bool
    public let status: String
    public let detail: String?
}

public struct MessagingBridgeConfigResponse: Codable, Sendable, Equatable {
    public let config: MessagingBridgeConfig
    public let transports: [MessagingBridgeTransportHealth]
}

public struct MessagingBridgeTriageItem: Codable, Sendable, Equatable, Identifiable {
    public let id: String
    public let code: String
    public let itemKind: String
    public let itemId: String
    public let title: String
    public let highRisk: Bool
    public let pendingConfirm: Bool
    public let snoozedUntil: String?
    public let createdAt: String

    enum CodingKeys: String, CodingKey {
        case id, code, title
        case itemKind = "item_kind"
        case itemId = "item_id"
        case highRisk = "high_risk"
        case pendingConfirm = "pending_confirm"
        case snoozedUntil = "snoozed_until"
        case createdAt = "created_at"
    }
}

public struct MessagingBridgeTriageListResponse: Codable, Sendable, Equatable {
    public let items: [MessagingBridgeTriageItem]
}

public struct MessagingBridgeTestResponse: Codable, Sendable, Equatable {
    public let sent: Bool
    public let externalId: String?

    enum CodingKeys: String, CodingKey {
        case sent
        case externalId = "external_id"
    }
}

public enum MessagingBridgeAPI {
    private static func routePath(_ route: String, fallback: String) -> String {
        let json = peAgentsCall(
            op: "messaging.route_path",
            inputJson: RustBridge.encode(MessagingRouteReq(route: route))
        )
        return RustBridge.decode(MessagingPathResp.self, from: json)?.path ?? fallback
    }

    public static func getConfig() -> APIRequest<MessagingBridgeConfigResponse> {
        .get(routePath("config", fallback: "/messaging-bridge/config"))
    }

    public static func updateConfig(_ config: MessagingBridgeConfig) -> APIRequest<MessagingBridgeConfigResponse> {
        .put(routePath("config", fallback: "/messaging-bridge/config"), body: .json(config))
    }

    public static func sendTestAlert() -> APIRequest<MessagingBridgeTestResponse> {
        .post(routePath("test", fallback: "/messaging-bridge/test"))
    }

    public static func listTriage() -> APIRequest<MessagingBridgeTriageListResponse> {
        .get(routePath("triage", fallback: "/messaging-bridge/triage"))
    }
}

extension APIClient {
    public func getMessagingBridgeConfig() async throws -> MessagingBridgeConfigResponse {
        try await send(MessagingBridgeAPI.getConfig())
    }

    public func updateMessagingBridgeConfig(_ config: MessagingBridgeConfig) async throws -> MessagingBridgeConfigResponse {
        try await send(MessagingBridgeAPI.updateConfig(config))
    }

    public func sendMessagingBridgeTestAlert() async throws -> MessagingBridgeTestResponse {
        try await send(MessagingBridgeAPI.sendTestAlert())
    }

    public func listMessagingBridgeTriage() async throws -> [MessagingBridgeTriageItem] {
        try await send(MessagingBridgeAPI.listTriage()).items
    }
}
