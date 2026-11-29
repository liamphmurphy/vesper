import XCTest
@testable import VesperCore

final class BrowserCoPilotTests: XCTestCase {

    // MARK: - Codable Round-Trips

    func testCoPilotStateRoundTrip() throws {
        let state = BrowserCoPilotState(
            shareId: "share-1",
            chatId: "chat-1",
            chatTitle: "Book flight",
            tabId: "tab-42",
            url: "https://example.com/search",
            title: "Search",
            originHost: "example.com",
            enabled: true,
            paused: true,
            pauseReason: "captcha",
            updatedAt: "2026-11-29T07:00:00Z"
        )
        let data = try JSONEncoder().encode(state)
        let decoded = try JSONDecoder().decode(BrowserCoPilotState.self, from: data)
        XCTAssertEqual(decoded, state)

        let raw = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(raw["share_id"] as? String, "share-1")
        XCTAssertEqual(raw["chat_id"] as? String, "chat-1")
        XCTAssertEqual(raw["origin_host"] as? String, "example.com")
        XCTAssertEqual(raw["pause_reason"] as? String, "captcha")
    }

    func testCoPilotElementAndRectRoundTrip() throws {
        let el = BrowserCoPilotElement(
            id: 14,
            tag: "input",
            role: "textbox",
            label: "Email address",
            type: "email",
            href: "",
            placeholder: "you@example.com",
            valuePresent: true,
            checked: true,
            expanded: false,
            sensitive: false,
            gatedReason: "form_submit",
            inForm: true,
            rect: BrowserCoPilotRect(x: 120.5, y: 240.0, width: 320.0, height: 36.5)
        )
        let data = try JSONEncoder().encode(el)
        let decoded = try JSONDecoder().decode(BrowserCoPilotElement.self, from: data)
        XCTAssertEqual(decoded, el)

        let raw = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(raw["value_present"] as? Bool, true)
        XCTAssertEqual(raw["checked"] as? Bool, true)
        XCTAssertEqual(raw["expanded"] as? Bool, false)
        XCTAssertEqual(raw["gated_reason"] as? String, "form_submit")
        XCTAssertEqual(raw["in_form"] as? Bool, true)
    }

    func testCoPilotCommandRoundTripAndPayloadAccessors() throws {
        let json = """
        {
          "id": "cmd-99",
          "share_id": "share-1",
          "chat_id": "chat-1",
          "tab_id": "tab-42",
          "kind": "type",
          "payload": {
            "mark_id": 7,
            "text": "Portland, OR",
            "submit": true,
            "reason": "Enter destination",
            "max_elements": 60,
            "include_screenshot": false
          },
          "status": "awaiting_approval",
          "gate_reason": "form_submit",
          "gate_summary": "Type and submit form in \\"Destination\\"",
          "error": "",
          "created_at": "2026-11-29T07:01:00Z"
        }
        """
        let cmd = try JSONDecoder().decode(BrowserCoPilotCommand.self, from: Data(json.utf8))
        XCTAssertEqual(cmd.id, "cmd-99")
        XCTAssertEqual(cmd.kind, "type")
        XCTAssertEqual(cmd.status, "awaiting_approval")
        XCTAssertEqual(cmd.gateReason, "form_submit")
        XCTAssertEqual(cmd.markId, 7)
        XCTAssertEqual(cmd.textArg, "Portland, OR")
        XCTAssertTrue(cmd.submitArg)
        XCTAssertEqual(cmd.reasonArg, "Enter destination")
        XCTAssertEqual(cmd.explicitMaxElementsArg, 60)
        XCTAssertEqual(cmd.maxElementsArg, 60)
        XCTAssertFalse(cmd.includeScreenshotArg)

        let defaultCmd = BrowserCoPilotCommand(id: "cmd-default", kind: "click")
        XCTAssertNil(defaultCmd.explicitMaxElementsArg)
        XCTAssertEqual(defaultCmd.maxElementsArg, BrowserCoPilotLogic.defaultMaxElements)

        let encoded = try JSONEncoder().encode(cmd)
        let roundTripped = try JSONDecoder().decode(BrowserCoPilotCommand.self, from: encoded)
        XCTAssertEqual(roundTripped, cmd)
    }

    func testCoPilotCommandResultRoundTrip() throws {
        let result = BrowserCoPilotCommandResult(
            ok: true,
            url: "https://example.com/step2",
            title: "Step 2",
            text: "Confirm details",
            screenshot: "AAECAw==",
            elements: [
                BrowserCoPilotElement(id: 1, tag: "button", label: "Next", inForm: true)
            ],
            captchaDetected: true,
            captchaReason: "Cloudflare Turnstile detected",
            actionSummary: "Clicked [1] Next",
            error: ""
        )
        let data = try JSONEncoder().encode(result)
        let decoded = try JSONDecoder().decode(BrowserCoPilotCommandResult.self, from: data)
        XCTAssertEqual(decoded, result)

        let raw = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(raw["captcha_detected"] as? Bool, true)
        XCTAssertEqual(raw["captcha_reason"] as? String, "Cloudflare Turnstile detected")
        XCTAssertEqual(raw["action_summary"] as? String, "Clicked [1] Next")
    }

    func testBrowserShareBackwardCompatibleDecoding() throws {
        let legacyJSON = """
        {
          "id": "share-legacy",
          "chat_id": "chat-1",
          "chat_title": "Research",
          "tab_id": "tab-1",
          "url": "https://example.com",
          "title": "Example",
          "until": "page",
          "include_screenshot": true
        }
        """
        let legacy = try JSONDecoder().decode(BrowserShare.self, from: Data(legacyJSON.utf8))
        XCTAssertEqual(legacy.id, "share-legacy")
        XCTAssertFalse(legacy.copilotEnabled)
        XCTAssertFalse(legacy.copilotPaused)
        XCTAssertEqual(legacy.copilotPauseReason, "")
        XCTAssertEqual(legacy.originHost, "")

        let copilotJSON = """
        {
          "id": "share-cp",
          "chat_id": "chat-2",
          "tab_id": "tab-2",
          "url": "https://docs.swift.org",
          "title": "Swift Docs",
          "until": "stop",
          "include_screenshot": true,
          "copilot_enabled": true,
          "copilot_paused": true,
          "copilot_pause_reason": "takeover",
          "origin_host": "docs.swift.org"
        }
        """
        let modern = try JSONDecoder().decode(BrowserShare.self, from: Data(copilotJSON.utf8))
        XCTAssertTrue(modern.copilotEnabled)
        XCTAssertTrue(modern.copilotPaused)
        XCTAssertEqual(modern.copilotPauseReason, "takeover")
        XCTAssertEqual(modern.originHost, "docs.swift.org")
    }

    // MARK: - API Request Builders

    func testCoPilotAPIEndpointsAndMethods() {
        let toggleReq = BrowserCoPilotAPI.setCoPilot(
            chatId: "chat-abc",
            request: BrowserCoPilotToggleRequest(enabled: true, tabId: "tab-1", url: "https://example.com")
        )
        XCTAssertEqual(toggleReq.method, "POST")
        XCTAssertEqual(toggleReq.path, "/api/v1/chats/chat-abc/browser-copilot")

        let pendingAll = BrowserCoPilotAPI.pending()
        XCTAssertEqual(pendingAll.method, "GET")
        XCTAssertEqual(pendingAll.path, "/api/v1/browser-copilot/pending")
        XCTAssertTrue(pendingAll.query.isEmpty)

        let pendingTab = BrowserCoPilotAPI.pending(tabId: "tab-1")
        XCTAssertEqual(pendingTab.method, "GET")
        XCTAssertEqual(pendingTab.path, "/api/v1/browser-copilot/pending")
        XCTAssertEqual(pendingTab.query, [URLQueryItem(name: "tab_id", value: "tab-1")])

        let submitReq = BrowserCoPilotAPI.submitResult(
            commandId: "cmd-123",
            result: BrowserCoPilotCommandResult(ok: true)
        )
        XCTAssertEqual(submitReq.method, "POST")
        XCTAssertEqual(submitReq.path, "/api/v1/browser-copilot/commands/cmd-123/result")

        let decideReq = BrowserCoPilotAPI.decide(commandId: "cmd-123", approved: true, note: "ok")
        XCTAssertEqual(decideReq.method, "POST")
        XCTAssertEqual(decideReq.path, "/api/v1/browser-copilot/commands/cmd-123/decision")

        let takeOverReq = BrowserCoPilotAPI.takeOver(
            BrowserCoPilotTakeOverRequest(shareId: "share-1", resume: false)
        )
        XCTAssertEqual(takeOverReq.method, "POST")
        XCTAssertEqual(takeOverReq.path, "/api/v1/browser-copilot/takeover")
    }

    // MARK: - Gate Descriptions & DOM Scripts

    func testGateDescriptionsForAllGateTypes() {
        let form = BrowserCoPilotLogic.gateDescription(reason: "form_submit", summary: "Submit")
        XCTAssertEqual(form.title, "Form Submit")
        XCTAssertEqual(form.tint, "orange")

        let ext = BrowserCoPilotLogic.gateDescription(reason: "external_navigation", summary: "Navigate")
        XCTAssertEqual(ext.title, "External Domain")
        XCTAssertEqual(ext.tint, "orange")

        let upload = BrowserCoPilotLogic.gateDescription(reason: "file_upload", summary: "Upload")
        XCTAssertEqual(upload.title, "File Upload")
        XCTAssertEqual(upload.tint, "red")

        let destructive = BrowserCoPilotLogic.gateDescription(reason: "destructive_action", summary: "Delete")
        XCTAssertEqual(destructive.title, "High-Impact Action")
        XCTAssertEqual(destructive.tint, "red")

        let captcha = BrowserCoPilotLogic.gateDescription(reason: "captcha", summary: "CAPTCHA")
        XCTAssertEqual(captcha.title, "Human Verification")
        XCTAssertEqual(captcha.tint, "orange")

        let unknown = BrowserCoPilotLogic.gateDescription(reason: "other", summary: "")
        XCTAssertEqual(unknown.title, "Approval Required")
    }

    func testObserveScriptIncludesSetOfMarkPasswordGuardAndCaptchaChecks() {
        let js = BrowserCoPilotLogic.observeJavaScript(maxElements: 50)
        XCTAssertTrue(js.contains("MAX_ELEMENTS = 50"))
        XCTAssertTrue(js.contains("data-vesper-som-id"))
        XCTAssertTrue(js.contains("__vesper_som_overlay"))
        XCTAssertTrue(js.contains("shadowRoot"))
        XCTAssertTrue(js.contains("type === 'password'"))
        XCTAssertTrue(js.contains("if (!sensitive &&"))
        XCTAssertTrue(js.contains("recaptcha"))
        XCTAssertTrue(js.contains("hcaptcha"))
        XCTAssertTrue(js.contains("challenges\\.cloudflare\\.com"))
        XCTAssertTrue(js.contains("cf-turnstile"))
        XCTAssertTrue(js.contains("altcha-widget"))
        XCTAssertTrue(js.contains("verify you are human"))
    }

    func testExecuteActionAndClearOverlayScripts() {
        let typeJS = BrowserCoPilotLogic.executeActionJavaScript(
            kind: "type",
            markId: 12,
            text: "Hello \"world\"\nline2",
            value: nil,
            submit: true,
            deltaY: nil
        )
        XCTAssertTrue(typeJS.contains("__vesper_som_highlight"))
        XCTAssertTrue(typeJS.contains("HTMLInputElement.prototype"))
        XCTAssertTrue(typeJS.contains("HTMLTextAreaElement.prototype"))
        XCTAssertTrue(typeJS.contains("isSensitiveTarget"))
        XCTAssertTrue(typeJS.contains("Refused to type into sensitive or password field"))
        XCTAssertTrue(typeJS.contains("Hello \\\"world\\\"\\nline2"))

        let clearJS = BrowserCoPilotLogic.clearOverlayJavaScript()
        XCTAssertTrue(clearJS.contains("__vesper_som_overlay"))
        XCTAssertTrue(clearJS.contains("__vesper_som_highlight"))
        XCTAssertTrue(clearJS.contains("data-vesper-som-id"))
    }
}
