import Foundation
import VesperClient

/// One pending PR push request surfaced across all chats in Mission Control.


public enum MissionAPI {
    public static func listPendingPushRequests() -> APIRequest<MissionPushRequestsResponse> {
        APIRequest(
            method: "GET",
            template: "/mission/push-requests",
            path: shWsMissionApiPath(endpoint: "push_requests"),
            decode: .json
        )
    }

    public static func clear(_ body: MissionClearRequest) -> APIRequest<MissionClearResponse> {
        APIRequest(
            method: "POST",
            template: "/mission/clear",
            path: shWsMissionApiPath(endpoint: "clear"),
            body: .json(body),
            decode: .json
        )
    }
}
