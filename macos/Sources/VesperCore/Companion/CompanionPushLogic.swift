import Foundation
import VesperClient

/// Shared APNs category identifiers mirrored by `server/internal/push/notifier.go`.
public enum CompanionPushCategory {
    public static let approval = "VESPER_APPROVAL"
    public static let pushRequest = "VESPER_PUSH_REQUEST"
    public static let question = "VESPER_QUESTION"
    public static let info = "VESPER_INFO"
}

/// Shared iOS / Apple Watch notification action identifiers.
public enum CompanionPushAction {
    public static let approve = "VESPER_ACTION_APPROVE"
    public static let decline = "VESPER_ACTION_DECLINE"
    public static let reply = "VESPER_ACTION_REPLY"
}

/// Structured Vesper payload carried inside APNs `userInfo["vesper"]`.
public struct CompanionPushPayload: Equatable, Sendable {
    public var itemID: String
    public var kind: String
    public var href: String
    public var runID: String?
    public var agentHandle: String?
    public var pushRequestID: String?

    public init(
        itemID: String = "",
        kind: String = "",
        href: String = "",
        runID: String? = nil,
        agentHandle: String? = nil,
        pushRequestID: String? = nil
    ) {
        self.itemID = itemID
        self.kind = kind
        self.href = href
        self.runID = runID
        self.agentHandle = agentHandle
        self.pushRequestID = pushRequestID
    }

    public init?(userInfo: [AnyHashable: Any]) {
        guard let vesper = userInfo["vesper"] as? [String: Any] else { return nil }
        let normalized = ccCompPushNormalizePayload(
            itemId: vesper["item_id"] as? String,
            kind: vesper["kind"] as? String,
            href: vesper["href"] as? String,
            runId: vesper["run_id"] as? String,
            agentHandle: vesper["agent_handle"] as? String,
            pushRequestId: vesper["push_request_id"] as? String
        )
        self.init(
            itemID: normalized.itemId,
            kind: normalized.kind,
            href: normalized.href,
            runID: normalized.runId,
            agentHandle: normalized.agentHandle,
            pushRequestID: normalized.pushRequestId
        )
    }
}

/// Pure APNs token, action-routing, and deep-link logic shared between the iPhone
/// companion app and unit tests.
public enum CompanionPushLogic {
    /// Lowercase hex encoding of raw APNs device token bytes.
    public static func hexToken(from data: Data) -> String {
        ccCompPushHexToken(bytes: data)
    }

    /// API call to register this paired device's APNs token on the Mac.
    public static func registerTokenRequest(token: String, environment: String) -> APICall {
        decodeAPICall(ccCompPushRegisterTokenRequest(token: token, environment: environment))
    }

    /// API call to clear this paired device's APNs token on the Mac.
    public static func clearTokenRequest() -> APICall {
        decodeAPICall(ccCompPushClearTokenRequest())
    }

    /// Maps an iOS/Watch notification action (Approve, Decline, or inline Reply) to
    /// the companion-callable API call on the Mac, or nil if invalid/unsupported.
    public static func actionRequest(
        for payload: CompanionPushPayload,
        actionIdentifier: String,
        replyText: String? = nil
    ) -> APICall? {
        let rustPayload = CcCompPushPayload(
            itemId: payload.itemID,
            kind: payload.kind,
            href: payload.href,
            runId: payload.runID,
            agentHandle: payload.agentHandle,
            pushRequestId: payload.pushRequestID
        )
        return ccCompPushActionRequest(
            payload: rustPayload,
            actionIdentifier: actionIdentifier,
            replyText: replyText
        ).map(decodeAPICall)
    }

    /// Converts a server `href` inside an APNs payload into a `vesper://` deep link
    /// understood by `AppRouter.open(url:)`.
    public static func deepLinkURL(for payload: CompanionPushPayload) -> URL? {
        URL(string: ccCompPushDeepLink(href: payload.href))
    }

    private static func decodeAPICall(_ call: CcCompApiCall) -> APICall {
        let body = (try? JSONDecoder().decode(APIBody.self, from: Data(call.bodyJson.utf8))) ?? [:]
        return APICall(method: call.method, path: call.path, body: body)
    }
}
