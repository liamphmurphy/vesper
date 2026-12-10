import Foundation
import VesperClient

/// Shared APNs category identifiers mirrored by `rust/crates/vesper-realtime/src/push/dispatcher.rs`.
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
public typealias CompanionPushPayload = CcCompPushPayload

extension CcCompPushPayload {
    public var itemID: String {
        get { itemId }
        set { itemId = newValue }
    }

    public var runID: String? {
        get { runId }
        set { runId = newValue }
    }

    public var pushRequestID: String? {
        get { pushRequestId }
        set { pushRequestId = newValue }
    }

    public init(
        itemID: String = "",
        kind: String = "",
        href: String = "",
        runID: String? = nil,
        agentHandle: String? = nil,
        pushRequestID: String? = nil
    ) {
        self.init(
            itemId: itemID,
            kind: kind,
            href: href,
            runId: runID,
            agentHandle: agentHandle,
            pushRequestId: pushRequestID
        )
    }

    public init?(userInfo: [AnyHashable: Any]) {
        guard let vesper = userInfo["vesper"] as? [String: Any] else { return nil }
        self = ccCompPushNormalizePayload(
            itemId: vesper["item_id"] as? String,
            kind: vesper["kind"] as? String,
            href: vesper["href"] as? String,
            runId: vesper["run_id"] as? String,
            agentHandle: vesper["agent_handle"] as? String,
            pushRequestId: vesper["push_request_id"] as? String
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
        ccCompPushRegisterTokenRequest(token: token, environment: environment).apiCall
    }

    /// API call to clear this paired device's APNs token on the Mac.
    public static func clearTokenRequest() -> APICall {
        ccCompPushClearTokenRequest().apiCall
    }

    /// Maps an iOS/Watch notification action (Approve, Decline, or inline Reply) to
    /// the companion-callable API call on the Mac, or nil if invalid/unsupported.
    public static func actionRequest(
        for payload: CompanionPushPayload,
        actionIdentifier: String,
        replyText: String? = nil
    ) -> APICall? {
        ccCompPushActionRequest(
            payload: payload,
            actionIdentifier: actionIdentifier,
            replyText: replyText
        )?.apiCall
    }

    /// Converts a server `href` inside an APNs payload into a `vesper://` deep link
    /// understood by `AppRouter.open(url:)`.
    public static func deepLinkURL(for payload: CompanionPushPayload) -> URL? {
        URL(string: ccCompPushDeepLink(href: payload.href))
    }
}
