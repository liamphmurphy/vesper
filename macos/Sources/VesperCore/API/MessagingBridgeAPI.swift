import Foundation
import VesperClient


extension MessagingBridgeTransportHealth: Identifiable {
    public var id: String { name }
}


public enum MessagingBridgeAPI {
    private static func routePath(_ route: String, fallback: String) -> String {
        peMsgRoutePath(route: route) ?? fallback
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
