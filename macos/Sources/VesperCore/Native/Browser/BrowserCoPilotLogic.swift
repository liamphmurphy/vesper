import Foundation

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
        guard let raw = intArg("max_elements"), raw > 0 else { return nil }
        return max(1, min(BrowserCoPilotLogic.maxElementsLimit, raw))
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
    public static func setCoPilot(
        chatId: String,
        request: BrowserCoPilotToggleRequest
    ) -> APIRequest<BrowserCoPilotStateResponse> {
        APIRequest(
            method: "POST",
            template: "/chats/{id}/browser-copilot",
            path: "/api/v1/chats/\(APIPath.escape(chatId))/browser-copilot",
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
            path: "/api/v1/browser-copilot/pending",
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
            path: "/api/v1/browser-copilot/commands/\(APIPath.escape(commandId))/result",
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
            path: "/api/v1/browser-copilot/commands/\(APIPath.escape(commandId))/decision",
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
            path: "/api/v1/browser-copilot/takeover",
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
        switch reason.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "form_submit":
            return ("Form Submit", "paperplane.fill", "orange")
        case "external_navigation":
            return ("External Domain", "arrow.up.right.square.fill", "orange")
        case "file_upload":
            return ("File Upload", "doc.badge.arrow.up.fill", "red")
        case "destructive_action":
            return ("High-Impact Action", "exclamationmark.triangle.fill", "red")
        case "captcha":
            return ("Human Verification", "hand.raised.fill", "orange")
        default:
            let fallbackTitle = summary.isEmpty ? "Approval Required" : "High-Impact Action"
            return (fallbackTitle, "shield.lefthalf.filled", "orange")
        }
    }

    /// Short live status text shown in `BrowserCoPilotBanner` while executing a command.
    public static func actionStatusText(for command: BrowserCoPilotCommand) -> String {
        switch command.kind.lowercased() {
        case "observe":
            return "Observing page…"
        case "click":
            if let id = command.markId {
                return "Clicking [\(id)]…"
            }
            return "Clicking element…"
        case "type":
            if let id = command.markId {
                return "Typing in [\(id)]…"
            }
            return "Typing…"
        case "select":
            if let id = command.markId {
                return "Selecting option in [\(id)]…"
            }
            return "Selecting option…"
        case "scroll":
            return "Scrolling page…"
        case "wait":
            return "Waiting for page…"
        case "navigate":
            return "Navigating…"
        default:
            return "Working…"
        }
    }

    /// Self-contained JavaScript that walks visible interactive DOM elements (including open
    /// Shadow DOM roots and accessible same-origin iframes), resolves visually hidden checkboxes,
    /// radios, and file inputs to their visible `<label>`, prioritizes open dropdown overlays,
    /// active modals, and main-content controls ahead of toolbars and header/footer chrome, flags
    /// sensitive inputs without ever reading their `.value`, detects CAPTCHA / anti-bot challenges,
    /// renders numbered Set-of-Mark badges `[1]`, `[2]`, …, and returns a JSON string matching
    /// `BrowserCoPilotObserveOutput`.
    public static func observeJavaScript(maxElements: Int = BrowserCoPilotLogic.defaultMaxElements) -> String {
        let clamped = max(1, min(maxElementsLimit, maxElements))
        return """
        (() => {
          const MAX_ELEMENTS = \(clamped);
          const MAX_SCAN = Math.max(MAX_ELEMENTS * 5, 600);
          const MAX_TEXT = 100000;
          const OVERLAY_ID = '__vesper_som_overlay';
          const HIGHLIGHT_ID = '__vesper_som_highlight';
          const PRIMARY_SELECTOR = [
            'a[href]', 'button', 'input', 'select', 'textarea', 'summary',
            '[role="button"]', '[role="link"]', '[role="tab"]', '[role="menuitem"]',
            '[role="menuitemcheckbox"]', '[role="menuitemradio"]', '[role="option"]',
            '[role="checkbox"]', '[role="radio"]', '[role="switch"]', '[role="combobox"]',
            '[role="textbox"]', '[role="treeitem"]', '[role="slider"]', '[role="spinbutton"]',
            '[role="listbox"] > :not([role="presentation"]):not([role="separator"]):not([role="group"])',
            '[aria-expanded]',
            '[contenteditable="true"]', '[contenteditable=""]', '[contenteditable="plaintext-only"]',
            '.select2-choice', '.select2-selection', '.select2-search-choice-close',
            '.select2-result-selectable > .select2-result-label', '.select2-results__option'
          ].join(', ');
          const PRIMARY_ANCESTOR_SELECTOR = [
            'a[href]', 'button', 'input', 'select', 'textarea', 'summary',
            '[role="button"]', '[role="link"]', '[role="tab"]', '[role="menuitem"]',
            '[role="menuitemcheckbox"]', '[role="menuitemradio"]', '[role="option"]',
            '[role="checkbox"]', '[role="radio"]', '[role="switch"]', '[role="combobox"]',
            '[role="textbox"]', '[role="treeitem"]',
            '[contenteditable="true"]', '[contenteditable=""]', '[contenteditable="plaintext-only"]'
          ].join(', ');
          const MODAL_SELECTOR = 'dialog[open], [aria-modal="true"], [role="dialog"], [role="alertdialog"], .tox-dialog, .mce-window, .modal.show, .modal.in';
          const TOOLBAR_SELECTOR = '[role="toolbar"], .tox-toolbar, .tox-toolbar-overlord, .tox-menubar, .tox-editor-header, .mce-toolbar, .mce-menubar';
          const CHROME_SELECTOR = 'header, nav, footer, [role="navigation"], [role="banner"], [role="contentinfo"]';
          const SKIP_POINTER_TAGS = new Set([
            'script', 'style', 'noscript', 'template', 'meta', 'link', 'head', 'html', 'body',
            'br', 'hr', 'col', 'colgroup', 'source', 'track',
            'ul', 'ol', 'dl', 'nav', 'main', 'form', 'table', 'thead', 'tbody', 'tfoot', 'fieldset'
          ]);
          const SENSITIVE_RE = /\\b(password|passcode|passphrase|pin|cvv|cvc|security[\\s_-]*code|card[\\s_-]*number|credit[\\s_-]*card|debit[\\s_-]*card|ssn|social[\\s_-]*security|routing[\\s_-]*number|account[\\s_-]*number|one[\\s_-]?time[\\s_-]?(code|password)|otp|2fa|secret|api[\\s_-]*key)\\b/i;

          const vw = window.innerWidth || document.documentElement.clientWidth || 1280;
          const vh = window.innerHeight || document.documentElement.clientHeight || 800;

          const existingOverlay = document.getElementById(OVERLAY_ID);
          if (existingOverlay) existingOverlay.remove();
          const existingHighlight = document.getElementById(HIGHLIGHT_ID);
          if (existingHighlight) existingHighlight.remove();

          const clearMarks = (root) => {
            if (!root || !root.querySelectorAll) return;
            for (const el of root.querySelectorAll('[data-vesper-som-id]')) {
              el.removeAttribute('data-vesper-som-id');
            }
            for (const el of root.querySelectorAll('*')) {
              if (el.shadowRoot) clearMarks(el.shadowRoot);
            }
            for (const frame of root.querySelectorAll('iframe')) {
              try {
                if (frame.contentDocument) clearMarks(frame.contentDocument);
              } catch (_) {}
            }
          };
          clearMarks(document);

          const clean = (s, limit = 160) => {
            if (!s) return '';
            const collapsed = String(s).replace(/\\s+/g, ' ').trim();
            return collapsed.length > limit ? collapsed.slice(0, limit) : collapsed;
          };

          const docOf = (el) => (el && el.ownerDocument) || document;
          const winOf = (el) => docOf(el).defaultView || window;

          const isClipHidden = (style) => {
            if (!style) return false;
            const clip = style.clip || '';
            if (/^rect\\(\\s*0(?:px)?\\s*,?\\s*0(?:px)?\\s*,?\\s*0(?:px)?\\s*,?\\s*0(?:px)?\\s*\\)$/i.test(clip)) return true;
            const cp = style.clipPath || '';
            if (/^(?:inset\\(\\s*(?:50|100)%\\s*\\)|circle\\(\\s*0(?:px|%)?\\b|polygon\\(\\s*0(?:px)?\\s+0(?:px)?(?:\\s*,\\s*0(?:px)?\\s+0(?:px)?)+\\s*\\))/i.test(cp)) return true;
            return false;
          };

          const isDisabled = (el) => {
            if (!el || el.nodeType !== 1) return true;
            if (el.disabled === true || el.hasAttribute('disabled') || el.getAttribute('aria-disabled') === 'true') return true;
            try {
              if (el.matches && el.matches(':disabled')) return true;
            } catch (_) {}
            if (el.closest && (el.closest('.select2-disabled') || el.closest('.select2-result-unselectable'))) return true;
            return false;
          };

          const isOffscreenHelper = (el) => {
            if (!el || !el.classList) return false;
            return el.classList.contains('select2-offscreen')
              || el.classList.contains('select2-hidden-accessible')
              || el.classList.contains('select2-focusser');
          };

          const topRectOf = (el, frameOffset) => {
            const rect = el.getBoundingClientRect();
            const ox = frameOffset ? frameOffset.x : 0;
            const oy = frameOffset ? frameOffset.y : 0;
            return {
              raw: rect,
              left: rect.left + ox,
              top: rect.top + oy,
              right: rect.right + ox,
              bottom: rect.bottom + oy,
              width: rect.width,
              height: rect.height
            };
          };

          const isVisible = (el, frameOffset) => {
            if (!el || el.nodeType !== 1) return false;
            if (el.id === OVERLAY_ID || el.id === HIGHLIGHT_ID) return false;
            if (el.closest && (el.closest('#' + OVERLAY_ID) || el.closest('#' + HIGHLIGHT_ID))) return false;
            if (isDisabled(el) || isOffscreenHelper(el)) return false;
            if (el.getAttribute('aria-hidden') === 'true' || el.hasAttribute('inert') || el.hasAttribute('hidden')) return false;
            const tag = (el.tagName || '').toLowerCase();
            if (tag === 'input' && (el.getAttribute('type') || '').toLowerCase() === 'hidden') return false;

            const win = winOf(el);
            const doc = docOf(el);
            const style = win.getComputedStyle(el);
            if (!style || style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') return false;
            if (parseFloat(style.opacity || '1') <= 0.01) return false;
            if (style.pointerEvents === 'none') return false;
            if (isClipHidden(style)) return false;
            if (typeof el.checkVisibility === 'function') {
              try {
                if (!el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
              } catch (_) {}
            }

            const tr = topRectOf(el, frameOffset);
            if (!tr.raw || tr.width < 2 || tr.height < 2) return false;
            if (frameOffset && frameOffset.clipRect) {
              const c = frameOffset.clipRect;
              if (tr.bottom <= c.top + 1 || tr.top >= c.bottom - 1 || tr.right <= c.left + 1 || tr.left >= c.right - 1) return false;
            }
            if (tr.bottom <= 0 || tr.top >= vh || tr.right <= 0 || tr.left >= vw) return false;

            const rect = tr.raw;
            let stopOverflowClip = style.position === 'fixed';
            let pendingAbsolute = style.position === 'absolute';
            let cur = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
            let hops = 0;
            while (cur && cur.nodeType === 1 && hops < 40) {
              hops++;
              if (cur.getAttribute('aria-hidden') === 'true' || cur.hasAttribute('inert') || cur.hasAttribute('hidden')) return false;
              const cStyle = win.getComputedStyle(cur);
              if (!cStyle || cStyle.display === 'none' || cStyle.visibility === 'hidden' || cStyle.visibility === 'collapse') return false;
              if (parseFloat(cStyle.opacity || '1') <= 0.01) return false;
              if (isClipHidden(cStyle)) return false;

              if (!stopOverflowClip && cur !== doc.body && cur !== doc.documentElement) {
                const isCB = cStyle.position !== 'static'
                  || (cStyle.transform && cStyle.transform !== 'none')
                  || (cStyle.filter && cStyle.filter !== 'none')
                  || (cStyle.perspective && cStyle.perspective !== 'none')
                  || /paint|layout|strict|content/.test(cStyle.contain || '');
                const ox = cStyle.overflowX || cStyle.overflow || 'visible';
                const oy = cStyle.overflowY || cStyle.overflow || 'visible';
                const clipsY = oy === 'clip' || ((!pendingAbsolute || isCB) && (oy === 'hidden' || oy === 'scroll' || oy === 'auto'));
                const clipsX = ox === 'clip' || ((!pendingAbsolute || isCB) && (ox === 'hidden' || ox === 'scroll' || ox === 'auto'));
                if (clipsY || clipsX) {
                  const ancRect = cur.getBoundingClientRect();
                  if (clipsY && (ancRect.height < 2 || rect.bottom <= ancRect.top + 1 || rect.top >= ancRect.bottom - 1)) return false;
                  if (clipsX && (ancRect.width < 2 || rect.right <= ancRect.left + 1 || rect.left >= ancRect.right - 1)) return false;
                }
                if (isCB) pendingAbsolute = false;
              }
              if (cStyle.position === 'fixed') {
                stopOverflowClip = true;
                pendingAbsolute = false;
              } else if (cStyle.position === 'absolute' && !stopOverflowClip) {
                pendingAbsolute = true;
              }
              cur = cur.parentElement || (cur.getRootNode && cur.getRootNode().host) || null;
            }
            return true;
          };

          const isContainerVisible = (el) => {
            if (!el || el.nodeType !== 1) return false;
            if (el.getAttribute('aria-hidden') === 'true' || el.hasAttribute('inert') || el.hasAttribute('hidden')) return false;
            const win = winOf(el);
            const style = win.getComputedStyle(el);
            if (!style || style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') return false;
            if (parseFloat(style.opacity || '1') <= 0.01) return false;
            if (typeof el.checkVisibility === 'function') {
              try {
                if (!el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
              } catch (_) {}
            }
            const rect = el.getBoundingClientRect();
            if (!rect || rect.width < 16 || rect.height < 16) return false;
            if (rect.bottom <= 0 || rect.top >= vh || rect.right <= 0 || rect.left >= vw) return false;
            return true;
          };

          const resolveUnderlyingSelect = (el) => {
            if (!el || el.nodeType !== 1) return null;
            const tag = (el.tagName || '').toLowerCase();
            if (tag === 'select') return el;
            const doc = docOf(el);
            const s2 = el.closest ? el.closest('.select2-container, .select2') : null;
            if (!s2) return null;
            if (s2.id && s2.id.startsWith('s2id_')) {
              const origId = s2.id.slice(5);
              if (origId) {
                const byId = doc.getElementById(origId);
                if (byId && (byId.tagName || '').toLowerCase() === 'select') return byId;
              }
            }
            for (const sib of [s2.nextElementSibling, s2.previousElementSibling]) {
              if (sib && (sib.tagName || '').toLowerCase() === 'select') return sib;
            }
            if (s2.parentElement) {
              const sel = s2.parentElement.querySelector('select.select2-offscreen, select.select2-hidden-accessible, select[aria-hidden="true"]');
              if (sel) return sel;
            }
            return null;
          };

          const labelFor = (el) => {
            const doc = docOf(el);
            const root = (el.getRootNode && el.getRootNode()) || doc;
            const aria = el.getAttribute('aria-label');
            if (aria && aria.trim()) return clean(aria);
            const labelledBy = el.getAttribute('aria-labelledby');
            if (labelledBy) {
              const parts = labelledBy.split(/\\s+/).map((id) => {
                const ref = (root.getElementById && root.getElementById(id)) || doc.getElementById(id);
                return ref ? clean(ref.innerText || ref.textContent || '') : '';
              }).filter(Boolean);
              if (parts.length) return clean(parts.join(' '));
            }
            if (el.labels && el.labels.length > 0) {
              for (const lbl of Array.from(el.labels)) {
                const t = clean(lbl.innerText || lbl.textContent || '');
                if (t) return t;
              }
            }
            if (el.id) {
              try {
                const sel = 'label[for="' + CSS.escape(el.id) + '"]';
                const lbl = (root.querySelector && root.querySelector(sel)) || doc.querySelector(sel);
                if (lbl) {
                  const t = clean(lbl.innerText || lbl.textContent || '');
                  if (t) return t;
                }
              } catch (_) {}
            }
            const parentLabel = el.closest ? el.closest('label') : null;
            if (parentLabel && parentLabel !== el) {
              const t = clean(parentLabel.innerText || parentLabel.textContent || '');
              if (t) return t;
            }
            const tag = (el.tagName || '').toLowerCase();
            const type = (el.getAttribute('type') || '').toLowerCase();
            if (tag === 'input' && (type === 'submit' || type === 'button' || type === 'reset')) {
              const btnCaption = clean(el.value || el.getAttribute('value') || el.getAttribute('title') || el.getAttribute('name') || '');
              if (btnCaption) return btnCaption;
            }
            if (tag === 'input' || tag === 'textarea' || tag === 'select') {
              return clean(el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('name') || '');
            }
            const ownText = clean(el.innerText || el.textContent || el.getAttribute('title') || el.getAttribute('alt') || '');
            if (el.classList && (el.classList.contains('select2-choice') || el.classList.contains('select2-selection'))) {
              const underlying = resolveUnderlyingSelect(el);
              if (underlying) {
                const fieldLabel = labelFor(underlying);
                if (fieldLabel) {
                  if (!ownText || ownText.toLowerCase().includes(fieldLabel.toLowerCase())) return ownText || fieldLabel;
                  return clean(fieldLabel + ' (' + ownText + ')');
                }
              }
            }
            return ownText;
          };

          const isSensitive = (el, label) => {
            const tag = (el.tagName || '').toLowerCase();
            const type = (el.getAttribute('type') || '').toLowerCase();
            if (type === 'password') return true;
            const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
            if (ac.includes('password') || ac.includes('cc-') || ac.includes('one-time-code')) return true;
            if (tag === 'input' || tag === 'textarea' || el.isContentEditable) {
              const probe = [
                label,
                el.getAttribute('placeholder') || '',
                el.getAttribute('name') || '',
                el.id || '',
                el.getAttribute('aria-label') || ''
              ].join(' ');
              if (SENSITIVE_RE.test(probe)) return true;
            }
            return false;
          };

          const gatedReasonFor = (el, proxiedControl) => {
            const checkControl = (node) => {
              if (!node || node.nodeType !== 1) return '';
              const tag = (node.tagName || '').toLowerCase();
              const type = (node.getAttribute('type') || '').toLowerCase();
              if (tag === 'input' && type === 'file') return 'file_upload';
              const inForm = Boolean(node.form || (node.closest && node.closest('form')));
              if (type === 'submit'
                || (tag === 'input' && type === 'image')
                || (tag === 'button' && inForm && type !== 'button' && type !== 'reset')) {
                return 'form_submit';
              }
              return '';
            };
            const direct = checkControl(el);
            if (direct) return direct;
            if (proxiedControl) {
              const fromProxy = checkControl(proxiedControl);
              if (fromProxy) return fromProxy;
            }
            if ((el.tagName || '').toLowerCase() === 'label' && el.control) {
              return checkControl(el.control);
            }
            return '';
          };

          const resolveHiddenInputLabel = (inputEl, root, frameOffset) => {
            const candidates = [];
            if (inputEl.labels && inputEl.labels.length > 0) {
              for (const lbl of Array.from(inputEl.labels)) candidates.push(lbl);
            }
            if (inputEl.id) {
              try {
                const sel = 'label[for="' + CSS.escape(inputEl.id) + '"]';
                if (root && root.querySelector) {
                  const found = root.querySelector(sel);
                  if (found) candidates.push(found);
                }
                const docFound = docOf(inputEl).querySelector(sel);
                if (docFound) candidates.push(docFound);
              } catch (_) {}
            }
            const wrapping = inputEl.closest ? inputEl.closest('label') : null;
            if (wrapping) candidates.push(wrapping);
            for (const lbl of candidates) {
              if (isVisible(lbl, frameOffset)) return lbl;
            }
            return null;
          };

          // Detect CAPTCHA / anti-bot / human-verification challenges.
          let captchaDetected = false;
          let captchaReason = '';
          const checkCaptchaRoot = (root) => {
            if (captchaDetected || !root || !root.querySelectorAll) return;
            for (const frame of root.querySelectorAll('iframe')) {
              const src = (frame.getAttribute('src') || '').toLowerCase();
              const title = (frame.getAttribute('title') || '').toLowerCase();
              if (/recaptcha|hcaptcha|challenges\\.cloudflare\\.com|cf-turnstile|turnstile|arkoselabs|funcaptcha|geetest|captcha/.test(src + ' ' + title)) {
                if (isVisible(frame) || src.includes('challenges.cloudflare.com')) {
                  captchaDetected = true;
                  captchaReason = 'Detected embedded CAPTCHA or human verification iframe.';
                  return;
                }
              }
            }
            for (const el of root.querySelectorAll('.g-recaptcha, .h-captcha, .cf-turnstile, [data-sitekey], altcha-widget, #cf-turnstile, #turnstile-wrapper')) {
              if (isVisible(el)) {
                captchaDetected = true;
                captchaReason = 'Detected CAPTCHA or anti-bot verification widget.';
                return;
              }
            }
            for (const el of root.querySelectorAll('*')) {
              if (el.shadowRoot) checkCaptchaRoot(el.shadowRoot);
            }
          };
          checkCaptchaRoot(document);
          if (!captchaDetected && document.body) {
            const bodySnippet = (document.body.innerText || '').slice(0, 4000).toLowerCase();
            if (/verify you are human|i'm not a robot|i am not a robot|checking if the site connection is secure|complete the security check to access/.test(bodySnippet)) {
              captchaDetected = true;
              captchaReason = 'Page displays a human verification / anti-bot challenge.';
            }
          }

          // Detect open detached dropdown overlays and the active top-most modal/dialog.
          const activeDropdowns = [];
          for (const el of document.querySelectorAll('#select2-drop, .select2-dropdown, .tox-menu, .mce-menu, .dropdown-menu.show')) {
            if (isContainerVisible(el)) activeDropdowns.push(el);
          }
          for (const el of document.querySelectorAll('[role="listbox"], [role="menu"]')) {
            if (!isContainerVisible(el)) continue;
            const pos = window.getComputedStyle(el).position;
            if (pos === 'fixed' || pos === 'absolute') activeDropdowns.push(el);
          }

          let topModal = null;
          let topModalZ = -Infinity;
          for (const el of document.querySelectorAll(MODAL_SELECTOR)) {
            if (!isContainerVisible(el)) continue;
            const zRaw = parseInt(window.getComputedStyle(el).zIndex, 10);
            const z = Number.isFinite(zRaw) ? zRaw : 0;
            if (!topModal || z >= topModalZ) {
              topModal = el;
              topModalZ = z;
            }
          }

          // Collect interactive elements across document, open Shadow DOM roots, and accessible same-origin iframes.
          const seen = new Set();
          const proxyControlMap = new WeakMap();
          const candidates = [];

          const hasSeenAncestor = (el) => {
            let cur = el.parentElement;
            while (cur) {
              if (seen.has(cur)) return true;
              cur = cur.parentElement;
            }
            return false;
          };

          const addCandidate = (el, frameOffset, frameEl, secondary) => {
            if (candidates.length >= MAX_SCAN || seen.has(el)) return;
            seen.add(el);
            candidates.push({ el, frameOffset, frameEl, secondary, order: candidates.length });
          };

          const walk = (root, frameOffset, frameEl) => {
            if (!root || !root.querySelectorAll || candidates.length >= MAX_SCAN) return;

            // Pass 1: semantic interactive elements + hidden checkbox/radio/file label resolution.
            for (const el of root.querySelectorAll(PRIMARY_SELECTOR)) {
              if (candidates.length >= MAX_SCAN) break;
              if (seen.has(el)) continue;
              const tag = (el.tagName || '').toLowerCase();
              const inputType = tag === 'input' ? (el.getAttribute('type') || '').toLowerCase() : '';
              if (isVisible(el, frameOffset)) {
                addCandidate(el, frameOffset, frameEl, false);
              } else if (tag === 'input' && (inputType === 'checkbox' || inputType === 'radio' || inputType === 'file') && !isDisabled(el)) {
                const visibleLabel = resolveHiddenInputLabel(el, root, frameOffset);
                if (visibleLabel && !seen.has(visibleLabel)) {
                  proxyControlMap.set(visibleLabel, el);
                  addCandidate(visibleLabel, frameOffset, frameEl, false);
                }
              }
            }

            // Pass 2: non-semantic clickable disclosure/accordion headers (cursor: pointer / onclick).
            if (candidates.length < MAX_SCAN) {
              const doc = (root.nodeType === 9 ? root : root.ownerDocument) || document;
              const win = doc.defaultView || window;
              for (const el of root.querySelectorAll('*')) {
                if (candidates.length >= MAX_SCAN) break;
                if (seen.has(el)) continue;
                const tag = (el.tagName || '').toLowerCase();
                if (SKIP_POINTER_TAGS.has(tag)) continue;
                if (el.id === OVERLAY_ID || el.id === HIGHLIGHT_ID) continue;
                if (hasSeenAncestor(el)) continue;
                if (el.closest && el.closest(PRIMARY_ANCESTOR_SELECTOR)) continue;

                const tr = topRectOf(el, frameOffset);
                if (!tr.raw || tr.width < 8 || tr.height < 8 || tr.height > 180) continue;
                if (tr.width * tr.height > vw * vh * 0.45) continue;
                if (tr.bottom <= 0 || tr.top >= vh || tr.right <= 0 || tr.left >= vw) continue;

                const hasExplicit = el.hasAttribute('onclick');
                const style = win.getComputedStyle(el);
                if (!style || (!hasExplicit && style.cursor !== 'pointer')) continue;

                if (tag === 'label' && el.control && (seen.has(el.control) || isDisabled(el.control))) continue;
                if (!hasExplicit && el.querySelector && el.querySelector(PRIMARY_ANCESTOR_SELECTOR)) continue;
                if (!isVisible(el, frameOffset)) continue;

                const lbl = labelFor(el);
                if (!lbl || lbl.length > 120) continue;
                addCandidate(el, frameOffset, frameEl, true);
              }
            }

            // Recurse into open Shadow DOM roots.
            if (candidates.length < MAX_SCAN) {
              for (const el of root.querySelectorAll('*')) {
                if (candidates.length >= MAX_SCAN) break;
                if (el.shadowRoot) walk(el.shadowRoot, frameOffset, frameEl);
              }
            }

            // Recurse into visible same-origin iframes (e.g. TinyMCE WYSIWYG body).
            if (candidates.length < MAX_SCAN && !frameEl) {
              for (const frame of root.querySelectorAll('iframe')) {
                if (candidates.length >= MAX_SCAN) break;
                if (!isContainerVisible(frame)) continue;
                try {
                  const childDoc = frame.contentDocument;
                  if (!childDoc || !childDoc.body) continue;
                  const fRect = frame.getBoundingClientRect();
                  walk(childDoc, { x: fRect.left, y: fRect.top, clipRect: fRect }, frame);
                } catch (_) {}
              }
            }
          };
          walk(document, null, null);

          // Rank candidates: active dropdowns/modals > main-content controls > disclosures > editor toolbars > page chrome.
          const priorityFor = (entry) => {
            const el = entry.el;
            const topEl = entry.frameEl || el;
            if (!entry.frameEl && activeDropdowns.some((d) => d.contains(el))) return 0;
            if (topModal && topModal.contains(topEl)) return 0;
            const inToolbar = Boolean(topEl.closest && topEl.closest(TOOLBAR_SELECTOR));
            if (inToolbar) return entry.secondary ? 4 : 3;
            const chromeEl = topEl.closest ? topEl.closest(CHROME_SELECTOR) : null;
            const inChrome = Boolean(chromeEl && !chromeEl.querySelector('main') && chromeEl.getBoundingClientRect().height < vh * 0.65);
            if (inChrome) return entry.secondary ? 6 : 5;
            return entry.secondary ? 2 : 1;
          };

          candidates.sort((a, b) => {
            const pa = priorityFor(a);
            const pb = priorityFor(b);
            return pa !== pb ? pa - pb : a.order - b.order;
          });
          const selected = candidates.slice(0, MAX_ELEMENTS);

          const overlay = document.createElement('div');
          overlay.id = OVERLAY_ID;
          overlay.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483646;overflow:hidden;';

          const elements = [];
          let nextId = 1;
          for (const entry of selected) {
            const el = entry.el;
            const proxied = proxyControlMap.get(el) || null;
            const id = nextId++;
            el.setAttribute('data-vesper-som-id', String(id));
            const tr = topRectOf(el, entry.frameOffset);
            const tag = (el.tagName || '').toLowerCase();
            const proxiedType = proxied ? clean(proxied.getAttribute('type') || '', 40).toLowerCase() : '';
            const type = proxiedType || clean(el.getAttribute('type') || '', 40);
            let role = clean(el.getAttribute('role') || '', 40);
            if (!role) {
              if (proxiedType === 'checkbox' || proxiedType === 'radio') role = proxiedType;
              else if (el.classList && (el.classList.contains('select2-choice') || el.classList.contains('select2-selection'))) role = 'combobox';
              else if (el.classList && (el.classList.contains('select2-result-label') || el.classList.contains('select2-results__option'))) role = 'option';
              else if (el.hasAttribute('aria-expanded') || entry.secondary) role = 'button';
            }
            let label = labelFor(el);
            if (!label && proxied) label = labelFor(proxied);
            const href = tag === 'a' ? clean(el.getAttribute('href') || '', 300) : '';
            const placeholder = clean(el.getAttribute('placeholder') || (proxied ? (proxied.getAttribute('placeholder') || '') : ''), 120);
            const sensitive = isSensitive(el, label) || (proxied ? isSensitive(proxied, label) : false);

            let checked = null;
            const checkTarget = proxied || el;
            const checkTag = (checkTarget.tagName || '').toLowerCase();
            const checkType = (checkTarget.getAttribute('type') || '').toLowerCase();
            if (checkTag === 'input' && (checkType === 'checkbox' || checkType === 'radio')) {
              checked = Boolean(checkTarget.checked);
            } else {
              const ariaChecked = el.getAttribute('aria-checked');
              if (ariaChecked === 'true' || ariaChecked === 'false') checked = ariaChecked === 'true';
            }

            let expanded = null;
            const ariaExpanded = el.getAttribute('aria-expanded');
            if (ariaExpanded === 'true' || ariaExpanded === 'false') {
              expanded = ariaExpanded === 'true';
            } else if (tag === 'summary' && el.parentElement && (el.parentElement.tagName || '').toLowerCase() === 'details') {
              expanded = Boolean(el.parentElement.open);
            }

            // Never read .value on sensitive/password inputs.
            let valuePresent = false;
            if (checked !== null) {
              valuePresent = checked;
            } else if (!sensitive && (tag === 'input' || tag === 'textarea' || tag === 'select')) {
              try {
                const rawVal = el.value;
                valuePresent = typeof rawVal === 'string' && rawVal.length > 0;
              } catch (_) {
                valuePresent = false;
              }
            }
            const inForm = Boolean(
              el.form
              || (el.closest && el.closest('form'))
              || (proxied && (proxied.form || (proxied.closest && proxied.closest('form'))))
              || (entry.frameEl && entry.frameEl.closest && entry.frameEl.closest('form'))
            );
            const gatedReason = gatedReasonFor(el, proxied);

            const item = {
              id,
              tag,
              role,
              label,
              type,
              href,
              placeholder,
              value_present: valuePresent,
              sensitive,
              gated_reason: gatedReason,
              in_form: inForm,
              rect: {
                x: Math.round(tr.left * 10) / 10,
                y: Math.round(tr.top * 10) / 10,
                width: Math.round(tr.width * 10) / 10,
                height: Math.round(tr.height * 10) / 10
              }
            };
            if (checked !== null) item.checked = checked;
            if (expanded !== null) item.expanded = expanded;
            elements.push(item);

            const badge = document.createElement('div');
            badge.textContent = String(id);
            const top = Math.max(2, Math.min(vh - 18, tr.top - 6));
            const left = Math.max(2, Math.min(vw - 26, tr.left - 6));
            const bg = sensitive ? '#dc2626' : (gatedReason ? '#d97706' : '#0f172a');
            badge.style.cssText = 'position:fixed;top:' + top + 'px;left:' + left + 'px;'
              + 'background:' + bg + ';color:#fff;font:700 10px/14px -apple-system,BlinkMacSystemFont,monospace;'
              + 'padding:0 4px;border-radius:4px;border:1px solid rgba(255,255,255,0.85);'
              + 'box-shadow:0 1px 4px rgba(0,0,0,0.35);pointer-events:none;white-space:nowrap;';
            overlay.appendChild(badge);
          }

          if (document.documentElement) {
            document.documentElement.appendChild(overlay);
          }

          // Extract readable page text without overlay badges or input values.
          let pageText = '';
          try {
            const raw = document.body ? (document.body.innerText || '') : '';
            pageText = raw.length > MAX_TEXT ? raw.slice(0, MAX_TEXT) : raw;
          } catch (_) {
            pageText = '';
          }

          return JSON.stringify({
            url: String(window.location.href || ''),
            title: String(document.title || ''),
            text: pageText,
            elements,
            captcha_detected: captchaDetected,
            captcha_reason: captchaReason
          });
        })();
        """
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
        let kindJS = jsStringLiteral(kind.lowercased())
        let markJS = markId.map(String.init) ?? "null"
        let textJS = text.map(jsStringLiteral) ?? "null"
        let valueJS = value.map(jsStringLiteral) ?? "null"
        let submitJS = submit ? "true" : "false"
        let deltaYJS = String(deltaY ?? 600)

        return """
        (() => {
          const KIND = \(kindJS);
          const MARK_ID = \(markJS);
          const TEXT = \(textJS);
          const VALUE = \(valueJS);
          const SUBMIT = \(submitJS);
          const DELTA_Y = \(deltaYJS);
          const HIGHLIGHT_ID = '__vesper_som_highlight';
          const SENSITIVE_RE = /\\b(password|passcode|passphrase|pin|cvv|cvc|security[\\s_-]*code|card[\\s_-]*number|credit[\\s_-]*card|debit[\\s_-]*card|ssn|social[\\s_-]*security|routing[\\s_-]*number|account[\\s_-]*number|one[\\s_-]?time[\\s_-]?(code|password)|otp|2fa|secret|api[\\s_-]*key)\\b/i;

          const reply = (ok, action_summary, error) => JSON.stringify({
            ok: Boolean(ok),
            action_summary: action_summary || '',
            error: error || ''
          });

          const clean = (s, limit = 80) => {
            if (!s) return '';
            const c = String(s).replace(/\\s+/g, ' ').trim();
            return c.length > limit ? c.slice(0, limit) : c;
          };

          const docOf = (el) => (el && el.ownerDocument) || document;
          const winOf = (el) => docOf(el).defaultView || window;

          const findByMark = (root, id, frameEl) => {
            if (!root || !root.querySelector) return null;
            const direct = root.querySelector('[data-vesper-som-id="' + id + '"]');
            if (direct) return { el: direct, frameEl: frameEl || null };
            for (const el of root.querySelectorAll('*')) {
              if (el.shadowRoot) {
                const found = findByMark(el.shadowRoot, id, frameEl);
                if (found) return found;
              }
            }
            if (!frameEl) {
              for (const frame of root.querySelectorAll('iframe')) {
                try {
                  if (frame.contentDocument) {
                    const found = findByMark(frame.contentDocument, id, frame);
                    if (found) return found;
                  }
                } catch (_) {}
              }
            }
            return null;
          };

          const frameOffsetOf = (frameEl) => {
            if (!frameEl || !frameEl.getBoundingClientRect) return { x: 0, y: 0 };
            const fr = frameEl.getBoundingClientRect();
            return { x: fr.left, y: fr.top };
          };

          const clearHighlight = () => {
            const old = document.getElementById(HIGHLIGHT_ID);
            if (old) old.remove();
          };

          const showHighlight = (el, frameOffset) => {
            clearHighlight();
            if (!el || !el.getBoundingClientRect) return;
            const rect = el.getBoundingClientRect();
            const ox = frameOffset ? frameOffset.x : 0;
            const oy = frameOffset ? frameOffset.y : 0;
            const ring = document.createElement('div');
            ring.id = HIGHLIGHT_ID;
            ring.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;'
              + 'top:' + Math.max(0, rect.top + oy - 3) + 'px;'
              + 'left:' + Math.max(0, rect.left + ox - 3) + 'px;'
              + 'width:' + (rect.width + 6) + 'px;'
              + 'height:' + (rect.height + 6) + 'px;'
              + 'border:2px solid #f97316;border-radius:6px;'
              + 'box-shadow:0 0 0 4px rgba(249,115,22,0.28);';
            if (document.documentElement) document.documentElement.appendChild(ring);
          };

          const labelOf = (el) => {
            const doc = docOf(el);
            const root = (el.getRootNode && el.getRootNode()) || doc;
            if (el.labels && el.labels.length > 0) {
              for (const lbl of Array.from(el.labels)) {
                const t = clean(lbl.innerText || lbl.textContent || '');
                if (t) return t;
              }
            }
            const labelledBy = el.getAttribute('aria-labelledby');
            if (labelledBy) {
              const parts = labelledBy.split(/\\s+/).map((id) => {
                const ref = (root.getElementById && root.getElementById(id)) || doc.getElementById(id);
                return ref ? clean(ref.innerText || ref.textContent || '') : '';
              }).filter(Boolean);
              if (parts.length) return clean(parts.join(' '));
            }
            return clean(el.getAttribute('aria-label') || el.innerText || el.textContent || el.getAttribute('placeholder') || el.getAttribute('name') || el.tagName || '');
          };

          const isSensitiveTarget = (el) => {
            const type = (el.getAttribute('type') || '').toLowerCase();
            if (type === 'password') return true;
            const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
            if (ac.includes('password') || ac.includes('cc-') || ac.includes('one-time-code')) return true;
            const probe = [
              labelOf(el),
              el.getAttribute('aria-label') || '',
              el.getAttribute('placeholder') || '',
              el.getAttribute('name') || '',
              el.id || ''
            ].join(' ');
            return SENSITIVE_RE.test(probe);
          };

          const resolveUnderlyingSelect = (el) => {
            if (!el || el.nodeType !== 1) return null;
            const tag = (el.tagName || '').toLowerCase();
            if (tag === 'select') return el;
            const doc = docOf(el);
            const s2 = el.closest ? el.closest('.select2-container, .select2') : null;
            if (s2) {
              if (s2.id && s2.id.startsWith('s2id_')) {
                const origId = s2.id.slice(5);
                if (origId) {
                  const byId = doc.getElementById(origId);
                  if (byId && (byId.tagName || '').toLowerCase() === 'select') return byId;
                }
              }
              for (const sib of [s2.nextElementSibling, s2.previousElementSibling]) {
                if (sib && (sib.tagName || '').toLowerCase() === 'select') return sib;
              }
              if (s2.parentElement) {
                const sel = s2.parentElement.querySelector('select.select2-offscreen, select.select2-hidden-accessible, select[aria-hidden="true"]');
                if (sel) return sel;
              }
            }
            if (tag === 'label' && el.control && (el.control.tagName || '').toLowerCase() === 'select') {
              return el.control;
            }
            return null;
          };

          if (KIND === 'scroll') {
            const beforeY = window.scrollY;
            try {
              window.scrollBy({ top: DELTA_Y, behavior: 'instant' });
            } catch (_) {
              window.scrollBy(0, DELTA_Y);
            }
            if (Math.abs(window.scrollY - beforeY) < 1) {
              // Fall back to scrolling the active modal/dropdown or largest visible scrollable container.
              const canScroll = (node) => {
                if (!node || node.nodeType !== 1) return false;
                const st = window.getComputedStyle(node);
                if (!st || st.display === 'none' || st.visibility === 'hidden') return false;
                if (!/(auto|scroll)/.test(st.overflowY || st.overflow || '')) return false;
                if (node.scrollHeight <= node.clientHeight + 4) return false;
                if (DELTA_Y > 0 && node.scrollTop + node.clientHeight >= node.scrollHeight - 1) return false;
                if (DELTA_Y < 0 && node.scrollTop <= 1) return false;
                const r = node.getBoundingClientRect();
                return r.width >= 40 && r.height >= 40;
              };
              let scrollTarget = null;
              for (const prioritySel of ['#select2-drop .select2-results', 'dialog[open]', '[aria-modal="true"]', '[role="dialog"]', '.tox-dialog', '.mce-window']) {
                for (const root of document.querySelectorAll(prioritySel)) {
                  if (canScroll(root)) { scrollTarget = root; break; }
                  for (const child of root.querySelectorAll('*')) {
                    if (canScroll(child)) { scrollTarget = child; break; }
                  }
                  if (scrollTarget) break;
                }
                if (scrollTarget) break;
              }
              if (!scrollTarget) {
                let bestArea = 0;
                for (const el of document.querySelectorAll('*')) {
                  if (!canScroll(el)) continue;
                  const r = el.getBoundingClientRect();
                  const area = r.width * r.height;
                  if (area > bestArea) { bestArea = area; scrollTarget = el; }
                }
              }
              if (scrollTarget) {
                scrollTarget.scrollTop += DELTA_Y;
              }
            }
            return reply(true, 'Scrolled ' + (DELTA_Y >= 0 ? 'down' : 'up') + ' ' + Math.abs(DELTA_Y) + 'px', '');
          }

          if (MARK_ID === null || MARK_ID === undefined) {
            return reply(false, '', 'Missing mark_id for ' + KIND);
          }

          const found = findByMark(document, MARK_ID, null);
          if (!found || !found.el) {
            return reply(false, '', 'Element [' + MARK_ID + '] not found on page. Call browser_observe to refresh markers.');
          }
          const target = found.el;
          const frameEl = found.frameEl;
          const win = winOf(target);

          // Only scroll when the target is outside the visible viewport (avoids shifting/dismissing popups).
          const vw = window.innerWidth || document.documentElement.clientWidth || 1280;
          const vh = window.innerHeight || document.documentElement.clientHeight || 800;
          const preFrameOffset = frameOffsetOf(frameEl);
          const preRect = target.getBoundingClientRect();
          const outOfView = (preRect.top + preFrameOffset.y < 8)
            || (preRect.bottom + preFrameOffset.y > vh - 8)
            || (preRect.left + preFrameOffset.x < 8)
            || (preRect.right + preFrameOffset.x > vw - 8);
          if (outOfView) {
            try {
              target.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
            } catch (_) {
              try { target.scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
            }
          }
          showHighlight(target, frameOffsetOf(frameEl));

          const label = labelOf(target);

          if (KIND === 'click') {
            try {
              const rect = target.getBoundingClientRect();
              const cx = rect.left + rect.width / 2;
              const cy = rect.top + rect.height / 2;
              const pointerBase = {
                bubbles: true, cancelable: true, composed: true, view: win,
                clientX: cx, clientY: cy, button: 0, pointerId: 1, pointerType: 'mouse', isPrimary: true
              };
              const mouseBase = {
                bubbles: true, cancelable: true, composed: true, view: win,
                detail: 1, clientX: cx, clientY: cy, button: 0, which: 1
              };

              if (typeof win.PointerEvent === 'function') {
                target.dispatchEvent(new win.PointerEvent('pointerdown', Object.assign({}, pointerBase, { buttons: 1 })));
              }
              const mousedownEvent = new win.MouseEvent('mousedown', Object.assign({}, mouseBase, { buttons: 1 }));
              const mousedownAllowed = target.dispatchEvent(mousedownEvent);
              if (mousedownAllowed && typeof target.focus === 'function') {
                try { target.focus({ preventScroll: true }); } catch (_) { target.focus(); }
              }
              if (typeof win.PointerEvent === 'function') {
                target.dispatchEvent(new win.PointerEvent('pointerup', Object.assign({}, pointerBase, { buttons: 0 })));
              }
              target.dispatchEvent(new win.MouseEvent('mouseup', Object.assign({}, mouseBase, { buttons: 0 })));

              if (target.isConnected) {
                const afterRect = target.getBoundingClientRect();
                if (afterRect.width > 0 && afterRect.height > 0) {
                  if (typeof target.click === 'function') {
                    target.click();
                  } else {
                    target.dispatchEvent(new win.MouseEvent('click', Object.assign({}, mouseBase, { buttons: 0 })));
                  }
                }
              }
              return reply(true, 'Clicked [' + MARK_ID + '] ' + label, '');
            } catch (err) {
              clearHighlight();
              return reply(false, '', 'Click failed: ' + String(err));
            }
          }

          if (KIND === 'type') {
            if (isSensitiveTarget(target)) {
              clearHighlight();
              return reply(false, '', 'Refused to type into sensitive or password field [' + MARK_ID + ']. Ask the person to enter it directly.');
            }
            const nextText = TEXT === null ? '' : String(TEXT);
            const tag = (target.tagName || '').toLowerCase();
            try {
              if (typeof target.focus === 'function') {
                try { target.focus({ preventScroll: true }); } catch (_) { target.focus(); }
              }
              if (tag === 'input') {
                const setter = Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, 'value')?.set;
                if (setter) setter.call(target, nextText);
                else target.value = nextText;
              } else if (tag === 'textarea') {
                const setter = Object.getOwnPropertyDescriptor(win.HTMLTextAreaElement.prototype, 'value')?.set;
                if (setter) setter.call(target, nextText);
                else target.value = nextText;
              } else if (target.isContentEditable) {
                target.textContent = nextText;
              } else {
                clearHighlight();
                return reply(false, '', 'Element [' + MARK_ID + '] is not a text input.');
              }
              const lastChar = nextText.length > 0 ? nextText[nextText.length - 1] : '';
              target.dispatchEvent(new win.KeyboardEvent('keydown', { key: lastChar || 'Unidentified', bubbles: true, cancelable: true }));
              try {
                target.dispatchEvent(new win.InputEvent('input', { bubbles: true, inputType: 'insertText', data: nextText }));
              } catch (_) {
                target.dispatchEvent(new win.Event('input', { bubbles: true }));
              }
              target.dispatchEvent(new win.KeyboardEvent('keyup', { key: lastChar || 'Unidentified', bubbles: true }));
              target.dispatchEvent(new win.Event('change', { bubbles: true }));
              if (SUBMIT) {
                const kd = new win.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true });
                const enterAllowed = target.dispatchEvent(kd);
                target.dispatchEvent(new win.KeyboardEvent('keypress', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true }));
                target.dispatchEvent(new win.KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }));
                if (enterAllowed && target.isConnected) {
                  const form = target.form || (target.closest ? target.closest('form') : null);
                  if (form) {
                    if (typeof form.requestSubmit === 'function') form.requestSubmit();
                    else form.submit();
                  }
                }
              }
              return reply(true, 'Typed into [' + MARK_ID + '] ' + label + (SUBMIT ? ' and submitted' : ''), '');
            } catch (err) {
              clearHighlight();
              return reply(false, '', 'Type failed: ' + String(err));
            }
          }

          if (KIND === 'select') {
            const selectEl = resolveUnderlyingSelect(target);
            if (!selectEl) {
              clearHighlight();
              return reply(false, '', 'Element [' + MARK_ID + '] is not a <select> menu.');
            }
            const selectWin = winOf(selectEl);
            const want = VALUE === null ? '' : String(VALUE).trim();
            const wantClean = clean(want, 300).toLowerCase();
            const opts = Array.from(selectEl.options || []).filter((opt) => !opt.disabled);
            let matched = opts.find((opt) => opt.value === want)
              || opts.find((opt) => clean(opt.text || '', 300).toLowerCase() === wantClean)
              || opts.find((opt) => String(opt.value || '').trim().toLowerCase() === wantClean);
            if (!matched) {
              clearHighlight();
              return reply(false, '', 'Option "' + want + '" not found in [' + MARK_ID + '] ' + label);
            }
            try {
              if (typeof selectEl.focus === 'function' && selectEl === target) {
                try { selectEl.focus({ preventScroll: true }); } catch (_) { selectEl.focus(); }
              }
              const setter = Object.getOwnPropertyDescriptor(selectWin.HTMLSelectElement.prototype, 'value')?.set;
              if (setter) setter.call(selectEl, matched.value);
              else selectEl.value = matched.value;
              matched.selected = true;
              selectEl.dispatchEvent(new selectWin.Event('input', { bubbles: true }));
              selectEl.dispatchEvent(new selectWin.Event('change', { bubbles: true }));
              // Keep Select2 v3 UI synchronized without double-firing application change handlers.
              if (selectEl !== target && typeof selectWin.jQuery === 'function') {
                try {
                  const $sel = selectWin.jQuery(selectEl);
                  if ($sel && typeof $sel.data === 'function' && $sel.data('select2')) {
                    $sel.trigger('change.select2');
                  }
                } catch (_) {}
              }
              return reply(true, 'Selected "' + clean(matched.text || matched.value, 80) + '" in [' + MARK_ID + '] ' + label, '');
            } catch (err) {
              clearHighlight();
              return reply(false, '', 'Select failed: ' + String(err));
            }
          }

          clearHighlight();
          return reply(false, '', 'Unsupported Co-Pilot action: ' + KIND);
        })();
        """
    }

    /// Removes the Set-of-Mark overlay, active highlight ring, and `data-vesper-som-id` markers.
    public static func clearOverlayJavaScript() -> String {
        """
        (() => {
          const overlay = document.getElementById('__vesper_som_overlay');
          if (overlay) overlay.remove();
          const highlight = document.getElementById('__vesper_som_highlight');
          if (highlight) highlight.remove();
          const clearMarks = (root) => {
            if (!root || !root.querySelectorAll) return;
            for (const el of root.querySelectorAll('[data-vesper-som-id]')) {
              el.removeAttribute('data-vesper-som-id');
            }
            for (const el of root.querySelectorAll('*')) {
              if (el.shadowRoot) clearMarks(el.shadowRoot);
            }
            for (const frame of root.querySelectorAll('iframe')) {
              try {
                if (frame.contentDocument) clearMarks(frame.contentDocument);
              } catch (_) {}
            }
          };
          clearMarks(document);
          return true;
        })();
        """
    }

    private static func jsStringLiteral(_ raw: String) -> String {
        if let data = try? JSONEncoder().encode(raw),
           let encoded = String(data: data, encoding: .utf8)
        {
            return encoded
        }
        return "\"\""
    }
}
