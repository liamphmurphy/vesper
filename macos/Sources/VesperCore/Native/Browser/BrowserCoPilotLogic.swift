import Foundation
import VesperClient

// MARK: - Browser Co-Pilot Models (matches server/internal/browserext/copilot.go & httpapi/browser_copilot.go)

public struct BrowserCoPilotRect: Codable, Sendable, Equatable, Hashable {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public init(x: Double = 0, y: Double = 0, width: Double = 0, height: Double = 0) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        x = try c.decodeIfPresent(Double.self, forKey: .x) ?? 0
        y = try c.decodeIfPresent(Double.self, forKey: .y) ?? 0
        width = try c.decodeIfPresent(Double.self, forKey: .width) ?? 0
        height = try c.decodeIfPresent(Double.self, forKey: .height) ?? 0
    }
}

public struct BrowserCoPilotElement: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var tag: String
    public var role: String
    public var label: String
    public var type: String
    public var href: String
    public var placeholder: String
    public var valuePresent: Bool
    public var checked: Bool?
    public var expanded: Bool?
    public var sensitive: Bool
    public var gatedReason: String
    public var inForm: Bool
    public var rect: BrowserCoPilotRect

    enum CodingKeys: String, CodingKey {
        case id, tag, role, label, type, href, placeholder
        case valuePresent = "value_present"
        case checked
        case expanded
        case sensitive
        case gatedReason = "gated_reason"
        case inForm = "in_form"
        case rect
    }

    public init(
        id: Int,
        tag: String = "",
        role: String = "",
        label: String = "",
        type: String = "",
        href: String = "",
        placeholder: String = "",
        valuePresent: Bool = false,
        checked: Bool? = nil,
        expanded: Bool? = nil,
        sensitive: Bool = false,
        gatedReason: String = "",
        inForm: Bool = false,
        rect: BrowserCoPilotRect = BrowserCoPilotRect()
    ) {
        self.id = id
        self.tag = tag
        self.role = role
        self.label = label
        self.type = type
        self.href = href
        self.placeholder = placeholder
        self.valuePresent = valuePresent
        self.checked = checked
        self.expanded = expanded
        self.sensitive = sensitive
        self.gatedReason = gatedReason
        self.inForm = inForm
        self.rect = rect
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(Int.self, forKey: .id) ?? 0
        tag = try c.decodeIfPresent(String.self, forKey: .tag) ?? ""
        role = try c.decodeIfPresent(String.self, forKey: .role) ?? ""
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        type = try c.decodeIfPresent(String.self, forKey: .type) ?? ""
        href = try c.decodeIfPresent(String.self, forKey: .href) ?? ""
        placeholder = try c.decodeIfPresent(String.self, forKey: .placeholder) ?? ""
        valuePresent = try c.decodeIfPresent(Bool.self, forKey: .valuePresent) ?? false
        checked = try c.decodeIfPresent(Bool.self, forKey: .checked)
        expanded = try c.decodeIfPresent(Bool.self, forKey: .expanded)
        sensitive = try c.decodeIfPresent(Bool.self, forKey: .sensitive) ?? false
        gatedReason = try c.decodeIfPresent(String.self, forKey: .gatedReason) ?? ""
        inForm = try c.decodeIfPresent(Bool.self, forKey: .inForm) ?? false
        rect = try c.decodeIfPresent(BrowserCoPilotRect.self, forKey: .rect) ?? BrowserCoPilotRect()
    }
}

public struct BrowserCoPilotState: Codable, Sendable, Equatable, Hashable {
    public var shareId: String
    public var chatId: String
    public var chatTitle: String
    public var tabId: String
    public var url: String
    public var title: String
    public var originHost: String
    public var enabled: Bool
    public var paused: Bool
    public var pauseReason: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case shareId = "share_id"
        case chatId = "chat_id"
        case chatTitle = "chat_title"
        case tabId = "tab_id"
        case url, title
        case originHost = "origin_host"
        case enabled, paused
        case pauseReason = "pause_reason"
        case updatedAt = "updated_at"
    }

    public init(
        shareId: String = "",
        chatId: String = "",
        chatTitle: String = "",
        tabId: String = "",
        url: String = "",
        title: String = "",
        originHost: String = "",
        enabled: Bool = false,
        paused: Bool = false,
        pauseReason: String = "",
        updatedAt: String = ""
    ) {
        self.shareId = shareId
        self.chatId = chatId
        self.chatTitle = chatTitle
        self.tabId = tabId
        self.url = url
        self.title = title
        self.originHost = originHost
        self.enabled = enabled
        self.paused = paused
        self.pauseReason = pauseReason
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        shareId = try c.decodeIfPresent(String.self, forKey: .shareId) ?? ""
        chatId = try c.decodeIfPresent(String.self, forKey: .chatId) ?? ""
        chatTitle = try c.decodeIfPresent(String.self, forKey: .chatTitle) ?? ""
        tabId = try c.decodeIfPresent(String.self, forKey: .tabId) ?? ""
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        originHost = try c.decodeIfPresent(String.self, forKey: .originHost) ?? ""
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? false
        paused = try c.decodeIfPresent(Bool.self, forKey: .paused) ?? false
        pauseReason = try c.decodeIfPresent(String.self, forKey: .pauseReason) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct BrowserCoPilotCommand: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var shareId: String
    public var chatId: String
    public var tabId: String
    public var kind: String
    public var payload: [String: JSONValue]
    public var status: String
    public var gateReason: String
    public var gateSummary: String
    public var error: String
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id
        case shareId = "share_id"
        case chatId = "chat_id"
        case tabId = "tab_id"
        case kind, payload, status
        case gateReason = "gate_reason"
        case gateSummary = "gate_summary"
        case error
        case createdAt = "created_at"
    }

    public init(
        id: String,
        shareId: String = "",
        chatId: String = "",
        tabId: String = "",
        kind: String,
        payload: [String: JSONValue] = [:],
        status: String = "pending",
        gateReason: String = "",
        gateSummary: String = "",
        error: String = "",
        createdAt: String = ""
    ) {
        self.id = id
        self.shareId = shareId
        self.chatId = chatId
        self.tabId = tabId
        self.kind = kind
        self.payload = payload
        self.status = status
        self.gateReason = gateReason
        self.gateSummary = gateSummary
        self.error = error
        self.createdAt = createdAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        shareId = try c.decodeIfPresent(String.self, forKey: .shareId) ?? ""
        chatId = try c.decodeIfPresent(String.self, forKey: .chatId) ?? ""
        tabId = try c.decodeIfPresent(String.self, forKey: .tabId) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        payload = try c.decodeIfPresent([String: JSONValue].self, forKey: .payload) ?? [:]
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "pending"
        gateReason = try c.decodeIfPresent(String.self, forKey: .gateReason) ?? ""
        gateSummary = try c.decodeIfPresent(String.self, forKey: .gateSummary) ?? ""
        error = try c.decodeIfPresent(String.self, forKey: .error) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    }

    // MARK: Typed Payload Accessors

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
        struct Req: Encodable { let raw: Int? }
        struct Resp: Decodable { let value: Int? }
        let json = brCoreCall(
            op: "copilot.clamp_explicit_max_elements",
            inputJson: RustBridge.encode(Req(raw: intArg("max_elements")))
        )
        return RustBridge.decode(Resp.self, from: json)?.value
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

public struct BrowserCoPilotStateResponse: Codable, Sendable, Equatable {
    public var copilot: BrowserCoPilotState

    public init(copilot: BrowserCoPilotState) {
        self.copilot = copilot
    }
}

public struct BrowserCoPilotCommandResponse: Codable, Sendable, Equatable {
    public var command: BrowserCoPilotCommand

    public init(command: BrowserCoPilotCommand) {
        self.command = command
    }
}

public struct BrowserCoPilotPendingResponse: Codable, Sendable, Equatable {
    public var sessions: [BrowserCoPilotState]
    public var commands: [BrowserCoPilotCommand]

    public init(sessions: [BrowserCoPilotState] = [], commands: [BrowserCoPilotCommand] = []) {
        self.sessions = sessions
        self.commands = commands
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sessions = try c.decodeIfPresent([BrowserCoPilotState].self, forKey: .sessions) ?? []
        commands = try c.decodeIfPresent([BrowserCoPilotCommand].self, forKey: .commands) ?? []
    }
}

public struct BrowserCoPilotToggleRequest: Codable, Sendable, Equatable {
    public var enabled: Bool
    public var paused: Bool?
    public var pauseReason: String?
    public var shareId: String?
    public var tabId: String?
    public var url: String?
    public var title: String?

    enum CodingKeys: String, CodingKey {
        case enabled, paused
        case pauseReason = "pause_reason"
        case shareId = "share_id"
        case tabId = "tab_id"
        case url, title
    }

    public init(
        enabled: Bool,
        paused: Bool? = nil,
        pauseReason: String? = nil,
        shareId: String? = nil,
        tabId: String? = nil,
        url: String? = nil,
        title: String? = nil
    ) {
        self.enabled = enabled
        self.paused = paused
        self.pauseReason = pauseReason
        self.shareId = shareId
        self.tabId = tabId
        self.url = url
        self.title = title
    }
}

public struct BrowserCoPilotCommandResult: Codable, Sendable, Equatable {
    public var ok: Bool
    public var url: String
    public var title: String
    public var text: String
    public var screenshot: String?
    public var elements: [BrowserCoPilotElement]
    public var captchaDetected: Bool
    public var captchaReason: String
    public var actionSummary: String
    public var error: String

    enum CodingKeys: String, CodingKey {
        case ok, url, title, text, screenshot, elements
        case captchaDetected = "captcha_detected"
        case captchaReason = "captcha_reason"
        case actionSummary = "action_summary"
        case error
    }

    public init(
        ok: Bool,
        url: String = "",
        title: String = "",
        text: String = "",
        screenshot: String? = nil,
        elements: [BrowserCoPilotElement] = [],
        captchaDetected: Bool = false,
        captchaReason: String = "",
        actionSummary: String = "",
        error: String = ""
    ) {
        self.ok = ok
        self.url = url
        self.title = title
        self.text = text
        self.screenshot = screenshot
        self.elements = elements
        self.captchaDetected = captchaDetected
        self.captchaReason = captchaReason
        self.actionSummary = actionSummary
        self.error = error
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ok = try c.decodeIfPresent(Bool.self, forKey: .ok) ?? false
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
        screenshot = try c.decodeIfPresent(String.self, forKey: .screenshot)
        elements = try c.decodeIfPresent([BrowserCoPilotElement].self, forKey: .elements) ?? []
        captchaDetected = try c.decodeIfPresent(Bool.self, forKey: .captchaDetected) ?? false
        captchaReason = try c.decodeIfPresent(String.self, forKey: .captchaReason) ?? ""
        actionSummary = try c.decodeIfPresent(String.self, forKey: .actionSummary) ?? ""
        error = try c.decodeIfPresent(String.self, forKey: .error) ?? ""
    }
}

public struct BrowserCoPilotDecisionRequest: Codable, Sendable, Equatable {
    public var approved: Bool
    public var note: String?

    public init(approved: Bool, note: String? = nil) {
        self.approved = approved
        self.note = note
    }
}

public struct BrowserCoPilotTakeOverRequest: Codable, Sendable, Equatable {
    public var shareId: String?
    public var chatId: String?
    public var tabId: String?
    public var resume: Bool

    enum CodingKeys: String, CodingKey {
        case shareId = "share_id"
        case chatId = "chat_id"
        case tabId = "tab_id"
        case resume
    }

    public init(
        shareId: String? = nil,
        chatId: String? = nil,
        tabId: String? = nil,
        resume: Bool
    ) {
        self.shareId = shareId
        self.chatId = chatId
        self.tabId = tabId
        self.resume = resume
    }
}

/// Decoded JSON payload returned by `BrowserCoPilotLogic.observeJavaScript`.
public struct BrowserCoPilotObserveOutput: Codable, Sendable, Equatable {
    public var url: String
    public var title: String
    public var text: String
    public var elements: [BrowserCoPilotElement]
    public var captchaDetected: Bool
    public var captchaReason: String

    enum CodingKeys: String, CodingKey {
        case url, title, text, elements
        case captchaDetected = "captcha_detected"
        case captchaReason = "captcha_reason"
    }

    public init(
        url: String = "",
        title: String = "",
        text: String = "",
        elements: [BrowserCoPilotElement] = [],
        captchaDetected: Bool = false,
        captchaReason: String = ""
    ) {
        self.url = url
        self.title = title
        self.text = text
        self.elements = elements
        self.captchaDetected = captchaDetected
        self.captchaReason = captchaReason
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
        elements = try c.decodeIfPresent([BrowserCoPilotElement].self, forKey: .elements) ?? []
        captchaDetected = try c.decodeIfPresent(Bool.self, forKey: .captchaDetected) ?? false
        captchaReason = try c.decodeIfPresent(String.self, forKey: .captchaReason) ?? ""
    }
}

/// Decoded JSON payload returned by `BrowserCoPilotLogic.executeActionJavaScript`.
public struct BrowserCoPilotActionOutput: Codable, Sendable, Equatable {
    public var ok: Bool
    public var actionSummary: String
    public var error: String

    enum CodingKeys: String, CodingKey {
        case ok
        case actionSummary = "action_summary"
        case error
    }

    public init(ok: Bool = false, actionSummary: String = "", error: String = "") {
        self.ok = ok
        self.actionSummary = actionSummary
        self.error = error
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ok = try c.decodeIfPresent(Bool.self, forKey: .ok) ?? false
        actionSummary = try c.decodeIfPresent(String.self, forKey: .actionSummary) ?? ""
        error = try c.decodeIfPresent(String.self, forKey: .error) ?? ""
    }
}

// MARK: - Browser Co-Pilot API (session-authenticated person routes)

public enum BrowserCoPilotAPI {
    private static func apiPath(_ route: String, id: String? = nil) -> String {
        struct Req: Encodable { let route: String; let id: String? }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(op: "copilot.api_path", inputJson: RustBridge.encode(Req(route: route, id: id)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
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

    /// Maps a server action-gate reason to a user-facing title, SF Symbol icon, and semantic tint name.
    public static func gateDescription(reason: String, summary: String) -> (title: String, icon: String, tint: String) {
        struct Req: Encodable { let reason: String; let summary: String }
        struct Resp: Decodable { let title: String; let icon: String; let tint: String }
        let json = brCoreCall(
            op: "copilot.gate_description",
            inputJson: RustBridge.encode(Req(reason: reason, summary: summary))
        )
        guard let resp = RustBridge.decode(Resp.self, from: json) else {
            return ("Approval Required", "shield.lefthalf.filled", "orange")
        }
        return (resp.title, resp.icon, resp.tint)
    }

    /// Short live status text shown in `BrowserCoPilotBanner` while executing a command.
    public static func actionStatusText(for command: BrowserCoPilotCommand) -> String {
        struct Req: Encodable { let kind: String; let markId: Int? }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "copilot.action_status_text",
            inputJson: RustBridge.encode(Req(kind: command.kind, markId: command.markId))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? "Working…"
    }

    /// Self-contained JavaScript that walks visible interactive DOM elements (including open
    /// Shadow DOM roots and accessible same-origin iframes), resolves visually hidden checkboxes,
    /// radios, and file inputs to their visible `<label>`, prioritizes open dropdown overlays,
    /// active modals, and main-content controls ahead of toolbars and header/footer chrome, flags
    /// sensitive inputs without ever reading their `.value`, detects CAPTCHA / anti-bot challenges,
    /// renders numbered Set-of-Mark badges `[1]`, `[2]`, …, and returns a JSON string matching
    /// `BrowserCoPilotObserveOutput`.
    public static func observeJavaScript(maxElements: Int = BrowserCoPilotLogic.defaultMaxElements) -> String {
        struct Req: Encodable { let maxElements: Int }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "copilot.observe_javascript",
            inputJson: RustBridge.encode(Req(maxElements: maxElements))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }

    /// Self-contained JavaScript that highlights and executes one Co-Pilot DOM action
    /// (`click`, `type`, `select`, `scroll`), defensively refusing sensitive/password fields,
    /// dispatching full pointer/mouse sequences for legacy and modern custom widgets (such as
    /// Select2 v3), and returns a JSON string matching `BrowserCoPilotActionOutput`.
    public static func executeActionJavaScript(
        kind: String,
        markId: Int?,
        text: String?,
        value: String?,
        submit: Bool = false,
        deltaY: Int? = nil
    ) -> String {
        struct Req: Encodable {
            let kind: String
            let markId: Int?
            let text: String?
            let value: String?
            let submit: Bool
            let deltaY: Int?
        }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "copilot.execute_action_javascript",
            inputJson: RustBridge.encode(Req(
                kind: kind,
                markId: markId,
                text: text,
                value: value,
                submit: submit,
                deltaY: deltaY
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }

    /// Removes the Set-of-Mark overlay, active highlight ring, and `data-vesper-som-id` markers.
    public static func clearOverlayJavaScript() -> String {
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(op: "copilot.clear_overlay_javascript", inputJson: "{}")
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }
}
