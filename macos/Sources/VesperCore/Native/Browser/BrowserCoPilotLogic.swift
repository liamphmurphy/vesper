import Foundation
import VesperClient

// MARK: - Browser Co-Pilot Models (matches server/internal/browserext/copilot.go & httpapi/browser_copilot.go)


extension BrowserCoPilotCommand {
    public var markId: Int? {
        intArg("mark_id")
    }
    public var textArg: String? {
        payload["text"]?.stringValue
    }
    public var valueArg: String? {
        payload["value"]?.stringValue
    }
    public var urlArg: String? {
        payload["url"]?.stringValue
    }
    public var reasonArg: String? {
        payload["reason"]?.stringValue
    }
    public var submitArg: Bool {
        if case .bool(let b) = payload["submit"] { return b }
        return false
    }
    public var deltaYArg: Int? {
        intArg("delta_y")
    }
    public var waitMsArg: Int? {
        intArg("wait_ms")
    }
    public var includeScreenshotArg: Bool {
        if case .bool(let b) = payload["include_screenshot"] { return b }
        return true
    }
    public var explicitMaxElementsArg: Int? {
        brCopilotClampExplicitMaxElements(raw: intArg("max_elements").map(Int64.init)).map(Int.init)
    }
    public var maxElementsArg: Int {
        explicitMaxElementsArg ?? BrowserCoPilotLogic.defaultMaxElements
    }
    private func intArg(_ key: String) -> Int? {
        switch payload[key] {
        case .int(let v): return v
        case .double(let v): return Int(v)
        default: return nil
        }
    }
}


/// Decoded JSON payload returned by `BrowserCoPilotLogic.observeJavaScript`.

/// Decoded JSON payload returned by `BrowserCoPilotLogic.executeActionJavaScript`.

// MARK: - Browser Co-Pilot API (session-authenticated person routes)

public enum BrowserCoPilotAPI {
    private static func apiPath(_ route: String, id: String? = nil) -> String {
        brCopilotApiPath(route: route, id: id)
    }

    public static func setCoPilot(
        chatId: String,
        request: BrowserCoPilotToggleRequest
    ) -> APIRequest<BrowserCoPilotStateResponse> {
        APIRequest(
            method: "POST",
            template: "/chats/{id}/browser-copilot",
            path: apiPath("set_copilot", id: chatId),
            body: .json(request),
            decode: .json
        )
    }

    public static func pending(tabId: String? = nil) -> APIRequest<BrowserCoPilotPendingResponse> {
        var query: [URLQueryItem] = []
        if let tabId, !tabId.isEmpty {
            query.append(URLQueryItem(name: "tab_id", value: tabId))
        }
        return APIRequest(
            method: "GET",
            template: "/browser-copilot/pending",
            path: apiPath("pending"),
            query: query,
            decode: .json
        )
    }

    public static func submitResult(
        commandId: String,
        result: BrowserCoPilotCommandResult
    ) -> APIRequest<BrowserCoPilotCommandResponse> {
        APIRequest(
            method: "POST",
            template: "/browser-copilot/commands/{id}/result",
            path: apiPath("submit_result", id: commandId),
            body: .json(result),
            decode: .json
        )
    }

    public static func decide(
        commandId: String,
        approved: Bool,
        note: String? = nil
    ) -> APIRequest<BrowserCoPilotCommandResponse> {
        APIRequest(
            method: "POST",
            template: "/browser-copilot/commands/{id}/decision",
            path: apiPath("decide", id: commandId),
            body: .json(BrowserCoPilotDecisionRequest(approved: approved, note: note)),
            decode: .json
        )
    }

    public static func takeOver(
        _ request: BrowserCoPilotTakeOverRequest
    ) -> APIRequest<BrowserCoPilotStateResponse> {
        APIRequest(
            method: "POST",
            template: "/browser-copilot/takeover",
            path: apiPath("takeover"),
            body: .json(request),
            decode: .json
        )
    }
}

// MARK: - Pure Co-Pilot Gate & DOM Script Logic

public enum BrowserCoPilotLogic {
    public static let defaultMaxElements = 120
    public static let maxElementsLimit = 200

    public static func gateDescription(reason: String, summary: String) -> (title: String, icon: String, tint: String) {
        let desc = brCopilotGateDescription(reason: reason, summary: summary)
        return (desc.title, desc.icon, desc.tint)
    }

    public static func actionStatusText(for command: BrowserCoPilotCommand) -> String {
        brCopilotActionStatusText(kind: command.kind, markId: command.markId.map(Int64.init))
    }

    public static func observeJavaScript(maxElements: Int = BrowserCoPilotLogic.defaultMaxElements) -> String {
        brCopilotObserveJavascript(maxElements: Int64(maxElements))
    }

    public static func executeActionJavaScript(
        kind: String,
        markId: Int?,
        text: String?,
        value: String?,
        submit: Bool = false,
        deltaY: Int? = nil
    ) -> String {
        brCopilotExecuteActionJavascript(
            kind: kind,
            markId: markId.map(Int64.init),
            text: text,
            value: value,
            submit: submit,
            deltaY: deltaY.map(Int64.init)
        )
    }

    public static func clearOverlayJavaScript() -> String {
        brCopilotClearOverlayJavascript()
    }
}
