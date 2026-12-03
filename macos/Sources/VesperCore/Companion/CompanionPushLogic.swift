import Foundation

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
    public var ticketKey: String?
    public var agentHandle: String?
    public var pushRequestID: String?

    public init(
        itemID: String = "",
        kind: String = "",
        href: String = "",
        runID: String? = nil,
        ticketKey: String? = nil,
        agentHandle: String? = nil,
        pushRequestID: String? = nil
    ) {
        self.itemID = itemID
        self.kind = kind
        self.href = href
        self.runID = runID
        self.ticketKey = ticketKey
        self.agentHandle = agentHandle
        self.pushRequestID = pushRequestID
    }

    public init?(userInfo: [AnyHashable: Any]) {
        guard let vesper = userInfo["vesper"] as? [String: Any] else { return nil }
        let nonEmpty: (String) -> String? = { key in
            guard let raw = vesper[key] as? String else { return nil }
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : trimmed
        }
        self.init(
            itemID: nonEmpty("item_id") ?? "",
            kind: nonEmpty("kind") ?? "",
            href: nonEmpty("href") ?? "/inbox",
            runID: nonEmpty("run_id"),
            ticketKey: nonEmpty("ticket_key"),
            agentHandle: nonEmpty("agent_handle"),
            pushRequestID: nonEmpty("push_request_id")
        )
    }
}

/// Pure APNs token, action-routing, and deep-link logic shared between the iPhone
/// companion app and unit tests.
public enum CompanionPushLogic {
    private static let uuidRegex = #"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\z"#

    /// Lowercase hex encoding of raw APNs device token bytes.
    public static func hexToken(from data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    /// API call to register this paired device's APNs token on the Mac.
    public static func registerTokenRequest(token: String, environment: String) -> APICall {
        APICall(
            method: "PUT",
            path: "/api/v1/companion/push-token",
            body: [
                "token": .string(token),
                "environment": .string(environment),
            ]
        )
    }

    /// API call to clear this paired device's APNs token on the Mac.
    public static func clearTokenRequest() -> APICall {
        APICall(method: "DELETE", path: "/api/v1/companion/push-token", body: [:])
    }

    /// Maps an iOS/Watch notification action (Approve, Decline, or inline Reply) to
    /// the companion-callable API call on the Mac, or nil if invalid/unsupported.
    public static func actionRequest(
        for payload: CompanionPushPayload,
        actionIdentifier: String,
        replyText: String? = nil
    ) -> APICall? {
        switch actionIdentifier {
        case CompanionPushAction.approve, CompanionPushAction.decline:
            let approve = actionIdentifier == CompanionPushAction.approve
            if payload.kind == "push_request",
               let prID = payload.pushRequestID,
               prID.range(of: uuidRegex, options: .regularExpression) != nil
            {
                return APICall(
                    method: "POST",
                    path: "/api/v1/push-requests/\(prID)/decision",
                    body: ["decision": .string(approve ? "approve" : "decline")]
                )
            }
            let alert = desktopAlert(for: payload)
            return NotificationLogic.decisionRequest(alert, approve ? .approve : .deny)

        case CompanionPushAction.reply:
            guard let replyText else { return nil }
            let alert = desktopAlert(for: payload)
            return NotificationLogic.replyRequest(alert, replyText)

        default:
            return nil
        }
    }

    /// Converts a server `href` inside an APNs payload into a `vesper://` deep link
    /// understood by `AppRouter.open(url:)`.
    public static func deepLinkURL(for payload: CompanionPushPayload) -> URL? {
        let clean = payload.href.split(separator: "?", maxSplits: 1).first.map(String.init) ?? "/inbox"
        let parts = clean.split(separator: "/").map(String.init)
        switch (parts.first, parts.count) {
        case ("chat", 2):
            return URL(string: "vesper://chat/\(parts[1])")
        case ("runs", 2):
            return URL(string: "vesper://run/\(parts[1])")
        case ("knowledge", 2):
            return URL(string: "vesper://page/\(parts[1])")
        case ("mission", 1):
            return URL(string: "vesper://mission")
        default:
            return URL(string: "vesper://inbox")
        }
    }

    private static func desktopAlert(for payload: CompanionPushPayload) -> DesktopAlert {
        DesktopAlert(
            title: "",
            body: "",
            href: payload.href,
            signature: payload.itemID,
            kind: payload.kind,
            itemId: payload.itemID,
            runId: payload.runID,
            ticketKey: payload.ticketKey,
            agentHandle: payload.agentHandle
        )
    }
}
