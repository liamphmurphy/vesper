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
    public var sensitive: Bool
    public var gatedReason: String
    public var inForm: Bool
    public var rect: BrowserCoPilotRect

    enum CodingKeys: String, CodingKey {
        case id, tag, role, label, type, href, placeholder
        case valuePresent = "value_present"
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

    public var maxElementsArg: Int {
        let raw = intArg("max_elements") ?? 80
        return max(1, min(200, raw))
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
    /// Shadow DOM roots), flags sensitive inputs without ever reading their `.value`, detects
    /// CAPTCHA / anti-bot challenges, renders numbered Set-of-Mark badges `[1]`, `[2]`, …,
    /// and returns a JSON string matching `BrowserCoPilotObserveOutput`.
    public static func observeJavaScript(maxElements: Int = 80) -> String {
        let clamped = max(1, min(200, maxElements))
        return """
        (() => {
          const MAX_ELEMENTS = \(clamped);
          const MAX_TEXT = 100000;
          const OVERLAY_ID = '__vesper_som_overlay';
          const HIGHLIGHT_ID = '__vesper_som_highlight';
          const SELECTOR = 'a[href], button, input, select, textarea, [role="button"], [role="link"], [role="tab"], [role="menuitem"], [role="checkbox"], [role="radio"], [role="combobox"], [role="textbox"], [contenteditable="true"]';
          const SENSITIVE_RE = /\\b(password|passcode|passphrase|pin|cvv|cvc|security[\\s_-]*code|card[\\s_-]*number|credit[\\s_-]*card|debit[\\s_-]*card|ssn|social[\\s_-]*security|routing[\\s_-]*number|account[\\s_-]*number|one[\\s_-]?time[\\s_-]?(code|password)|otp|2fa|secret|api[\\s_-]*key)\\b/i;

          const existingOverlay = document.getElementById(OVERLAY_ID);
          if (existingOverlay) existingOverlay.remove();

          const clearMarks = (root) => {
            if (!root || !root.querySelectorAll) return;
            for (const el of root.querySelectorAll('[data-vesper-som-id]')) {
              el.removeAttribute('data-vesper-som-id');
            }
            for (const el of root.querySelectorAll('*')) {
              if (el.shadowRoot) clearMarks(el.shadowRoot);
            }
          };
          clearMarks(document);

          const clean = (s, limit = 160) => {
            if (!s) return '';
            const collapsed = String(s).replace(/\\s+/g, ' ').trim();
            return collapsed.length > limit ? collapsed.slice(0, limit) : collapsed;
          };

          const isVisible = (el) => {
            if (!el || el.nodeType !== 1) return false;
            if (el.id === OVERLAY_ID || el.id === HIGHLIGHT_ID) return false;
            if (el.closest && (el.closest('#' + OVERLAY_ID) || el.closest('#' + HIGHLIGHT_ID))) return false;
            if (el.hasAttribute('disabled') || el.getAttribute('aria-disabled') === 'true') return false;
            if (el.getAttribute('aria-hidden') === 'true') return false;
            const tag = (el.tagName || '').toLowerCase();
            if (tag === 'input' && (el.getAttribute('type') || '').toLowerCase() === 'hidden') return false;
            const style = window.getComputedStyle(el);
            if (!style || style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') === 0) return false;
            const rect = el.getBoundingClientRect();
            if (!rect || rect.width < 2 || rect.height < 2) return false;
            const vw = window.innerWidth || document.documentElement.clientWidth || 1280;
            const vh = window.innerHeight || document.documentElement.clientHeight || 800;
            if (rect.bottom < -40 || rect.top > vh + 40 || rect.right < -40 || rect.left > vw + 40) return false;
            return true;
          };

          const labelFor = (el) => {
            const aria = el.getAttribute('aria-label');
            if (aria && aria.trim()) return clean(aria);
            const labelledBy = el.getAttribute('aria-labelledby');
            if (labelledBy) {
              const parts = labelledBy.split(/\\s+/).map((id) => {
                const ref = document.getElementById(id);
                return ref ? clean(ref.innerText || ref.textContent || '') : '';
              }).filter(Boolean);
              if (parts.length) return clean(parts.join(' '));
            }
            if (el.id) {
              try {
                const lbl = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
                if (lbl) {
                  const t = clean(lbl.innerText || lbl.textContent || '');
                  if (t) return t;
                }
              } catch (_) {}
            }
            const parentLabel = el.closest ? el.closest('label') : null;
            if (parentLabel) {
              const t = clean(parentLabel.innerText || parentLabel.textContent || '');
              if (t) return t;
            }
            const tag = (el.tagName || '').toLowerCase();
            if (tag === 'input' || tag === 'textarea' || tag === 'select') {
              return clean(el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('name') || '');
            }
            return clean(el.innerText || el.textContent || el.getAttribute('title') || el.getAttribute('alt') || '');
          };

          const isSensitive = (el, label) => {
            const tag = (el.tagName || '').toLowerCase();
            const type = (el.getAttribute('type') || '').toLowerCase();
            if (type === 'password') return true;
            const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
            if (ac.includes('password') || ac.includes('cc-') || ac.includes('one-time-code')) return true;
            if (tag === 'input' || tag === 'textarea' || el.getAttribute('contenteditable') === 'true') {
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

          const gatedReasonFor = (el) => {
            const tag = (el.tagName || '').toLowerCase();
            const type = (el.getAttribute('type') || '').toLowerCase();
            if (tag === 'input' && type === 'file') return 'file_upload';
            const inForm = Boolean(el.closest && el.closest('form'));
            if (type === 'submit' || (tag === 'button' && inForm && type !== 'button' && type !== 'reset')) {
              return 'form_submit';
            }
            return '';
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

          // Collect interactive elements across document + open Shadow DOM roots.
          const seen = new Set();
          const candidates = [];
          const walk = (root) => {
            if (!root || !root.querySelectorAll || candidates.length >= MAX_ELEMENTS) return;
            for (const el of root.querySelectorAll(SELECTOR)) {
              if (candidates.length >= MAX_ELEMENTS) break;
              if (seen.has(el)) continue;
              seen.add(el);
              if (isVisible(el)) candidates.push(el);
            }
            if (candidates.length >= MAX_ELEMENTS) return;
            for (const el of root.querySelectorAll('*')) {
              if (candidates.length >= MAX_ELEMENTS) break;
              if (el.shadowRoot) walk(el.shadowRoot);
            }
          };
          walk(document);

          const overlay = document.createElement('div');
          overlay.id = OVERLAY_ID;
          overlay.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483646;overflow:hidden;';

          const elements = [];
          let nextId = 1;
          for (const el of candidates) {
            const id = nextId++;
            el.setAttribute('data-vesper-som-id', String(id));
            const rect = el.getBoundingClientRect();
            const tag = (el.tagName || '').toLowerCase();
            const role = clean(el.getAttribute('role') || '', 40);
            const type = clean(el.getAttribute('type') || '', 40);
            const label = labelFor(el);
            const href = tag === 'a' ? clean(el.getAttribute('href') || '', 300) : '';
            const placeholder = clean(el.getAttribute('placeholder') || '', 120);
            const sensitive = isSensitive(el, label);
            // Never read .value on sensitive/password inputs.
            let valuePresent = false;
            if (!sensitive && (tag === 'input' || tag === 'textarea' || tag === 'select')) {
              try {
                const rawVal = el.value;
                valuePresent = typeof rawVal === 'string' && rawVal.length > 0;
              } catch (_) {
                valuePresent = false;
              }
            }
            const inForm = Boolean(el.closest && el.closest('form'));
            const gatedReason = gatedReasonFor(el);

            elements.push({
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
                x: Math.round(rect.left * 10) / 10,
                y: Math.round(rect.top * 10) / 10,
                width: Math.round(rect.width * 10) / 10,
                height: Math.round(rect.height * 10) / 10
              }
            });

            const badge = document.createElement('div');
            badge.textContent = String(id);
            const top = Math.max(2, Math.min((window.innerHeight || 800) - 18, rect.top - 6));
            const left = Math.max(2, Math.min((window.innerWidth || 1280) - 26, rect.left - 6));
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
    /// and returns a JSON string matching `BrowserCoPilotActionOutput`.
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

          const findByMark = (root, id) => {
            if (!root || !root.querySelector) return null;
            const direct = root.querySelector('[data-vesper-som-id="' + id + '"]');
            if (direct) return direct;
            for (const el of root.querySelectorAll('*')) {
              if (el.shadowRoot) {
                const found = findByMark(el.shadowRoot, id);
                if (found) return found;
              }
            }
            return null;
          };

          const showHighlight = (el) => {
            const old = document.getElementById(HIGHLIGHT_ID);
            if (old) old.remove();
            if (!el || !el.getBoundingClientRect) return;
            const rect = el.getBoundingClientRect();
            const ring = document.createElement('div');
            ring.id = HIGHLIGHT_ID;
            ring.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;'
              + 'top:' + Math.max(0, rect.top - 3) + 'px;'
              + 'left:' + Math.max(0, rect.left - 3) + 'px;'
              + 'width:' + (rect.width + 6) + 'px;'
              + 'height:' + (rect.height + 6) + 'px;'
              + 'border:2px solid #f97316;border-radius:6px;'
              + 'box-shadow:0 0 0 4px rgba(249,115,22,0.28);';
            if (document.documentElement) document.documentElement.appendChild(ring);
          };

          const labelOf = (el) => {
            const s = (el.getAttribute('aria-label') || el.innerText || el.textContent || el.getAttribute('placeholder') || el.getAttribute('name') || el.tagName || '').replace(/\\s+/g, ' ').trim();
            return s.length > 80 ? s.slice(0, 80) : s;
          };

          const isSensitiveTarget = (el) => {
            const type = (el.getAttribute('type') || '').toLowerCase();
            if (type === 'password') return true;
            const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
            if (ac.includes('password') || ac.includes('cc-') || ac.includes('one-time-code')) return true;
            const probe = [
              el.getAttribute('aria-label') || '',
              el.getAttribute('placeholder') || '',
              el.getAttribute('name') || '',
              el.id || ''
            ].join(' ');
            return SENSITIVE_RE.test(probe);
          };

          if (KIND === 'scroll') {
            window.scrollBy({ top: DELTA_Y, behavior: 'smooth' });
            return reply(true, 'Scrolled ' + (DELTA_Y >= 0 ? 'down' : 'up') + ' ' + Math.abs(DELTA_Y) + 'px', '');
          }

          if (MARK_ID === null || MARK_ID === undefined) {
            return reply(false, '', 'Missing mark_id for ' + KIND);
          }

          const target = findByMark(document, MARK_ID);
          if (!target) {
            return reply(false, '', 'Element [' + MARK_ID + '] not found on page. Call browser_observe to refresh markers.');
          }

          try {
            target.scrollIntoView({ block: 'center', inline: 'center', behavior: 'smooth' });
          } catch (_) {}
          showHighlight(target);

          const label = labelOf(target);

          if (KIND === 'click') {
            try {
              if (typeof target.focus === 'function') target.focus();
              target.click();
              return reply(true, 'Clicked [' + MARK_ID + '] ' + label, '');
            } catch (err) {
              return reply(false, '', 'Click failed: ' + String(err));
            }
          }

          if (KIND === 'type') {
            if (isSensitiveTarget(target)) {
              return reply(false, '', 'Refused to type into sensitive or password field [' + MARK_ID + ']. Ask the person to enter it directly.');
            }
            const nextText = TEXT === null ? '' : String(TEXT);
            const tag = (target.tagName || '').toLowerCase();
            try {
              if (typeof target.focus === 'function') target.focus();
              if (tag === 'input') {
                const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
                if (setter) setter.call(target, nextText);
                else target.value = nextText;
              } else if (tag === 'textarea') {
                const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value')?.set;
                if (setter) setter.call(target, nextText);
                else target.value = nextText;
              } else if (target.isContentEditable) {
                target.textContent = nextText;
              } else {
                return reply(false, '', 'Element [' + MARK_ID + '] is not a text input.');
              }
              target.dispatchEvent(new Event('input', { bubbles: true }));
              target.dispatchEvent(new Event('change', { bubbles: true }));
              if (SUBMIT) {
                target.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }));
                target.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }));
                const form = target.closest ? target.closest('form') : null;
                if (form) {
                  if (typeof form.requestSubmit === 'function') form.requestSubmit();
                  else form.submit();
                }
              }
              return reply(true, 'Typed into [' + MARK_ID + '] ' + label + (SUBMIT ? ' and submitted' : ''), '');
            } catch (err) {
              return reply(false, '', 'Type failed: ' + String(err));
            }
          }

          if (KIND === 'select') {
            const tag = (target.tagName || '').toLowerCase();
            if (tag !== 'select') {
              return reply(false, '', 'Element [' + MARK_ID + '] is not a <select> menu.');
            }
            const want = VALUE === null ? '' : String(VALUE).trim();
            const wantLower = want.toLowerCase();
            let matched = null;
            for (const opt of Array.from(target.options || [])) {
              if (opt.value === want || (opt.text || '').trim().toLowerCase() === wantLower) {
                matched = opt;
                break;
              }
            }
            if (!matched) {
              return reply(false, '', 'Option "' + want + '" not found in [' + MARK_ID + '] ' + label);
            }
            try {
              target.focus();
              target.value = matched.value;
              target.dispatchEvent(new Event('input', { bubbles: true }));
              target.dispatchEvent(new Event('change', { bubbles: true }));
              return reply(true, 'Selected "' + (matched.text || matched.value) + '" in [' + MARK_ID + '] ' + label, '');
            } catch (err) {
              return reply(false, '', 'Select failed: ' + String(err));
            }
          }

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
