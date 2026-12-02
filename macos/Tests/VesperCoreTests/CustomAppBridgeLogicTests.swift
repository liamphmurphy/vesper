import Foundation
import Testing
@testable import VesperCore

@Suite("CustomAppBridgeLogic")
struct CustomAppBridgeLogicTests {
    @Test func slugValidationRejectsReservedAndInvalid() {
        #expect(CustomAppBridgeLogic.validateSlug("finance-tracker") == nil)
        #expect(CustomAppBridgeLogic.validateSlug("docs") != nil)
        #expect(CustomAppBridgeLogic.validateSlug("slides") != nil)
        #expect(CustomAppBridgeLogic.validateSlug("designs") != nil)
        #expect(CustomAppBridgeLogic.validateSlug("Bad_Slug") != nil)
    }

    @Test func srcDocIncludesStrictCSPAndEscapesCloseScript() {
        let html = CustomAppBridgeLogic.buildCustomAppSrcDoc(
            slug: "budget",
            seq: 3,
            bundleJS: "console.log('</script><img src=x>');",
            bundleCSS: "body { color: red; }</style>",
            themeVars: ["--bg": "#111", "--fg": "#eee"]
        )
        #expect(html.contains("default-src 'none'"))
        #expect(html.contains("window.__VESPER_APP__"))
        #expect(!html.contains("</script><img"))
        #expect(!html.contains("red; }</style>"))
        #expect(html.contains("--bg: #111;"))
    }

    @Test func hostHTMLUsesSandboxedIframeAndAirPlaySupport() {
        let src = CustomAppBridgeLogic.buildCustomAppSrcDoc(slug: "tv", seq: 1, bundleJS: "", bundleCSS: nil, themeVars: [:])
        let host = CustomAppBridgeLogic.buildHostHTML(slug: "tv", name: "TV \"Live\"", srcDoc: src, themeVars: ["--bg": "#000"])
        #expect(host.contains("sandbox=\"allow-scripts\""))
        #expect(host.contains("x-webkit-airplay"))
        #expect(host.contains("webkitShowPlaybackTargetPicker"))
        #expect(host.contains("vesperCustomApp"))
    }

    @Test func videoEmbedResolvesYouTubeTwitchHlsAndLocalMedia() {
        let yt = CustomAppBridgeLogic.resolveVideoEmbed(rawURL: "https://youtu.be/dQw4w9WgXcQ?t=1m30s")
        #expect(yt?.provider == .youtube)
        #expect(yt?.embedURL == "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?autoplay=1&rel=0&start=90")

        // Duplicate query parameter names must not trap Dictionary(uniqueKeysWithValues:)
        let ytDup = CustomAppBridgeLogic.resolveVideoEmbed(rawURL: "https://www.youtube.com/watch?v=dQw4w9WgXcQ&v=other123456&t=10&t=20")
        #expect(ytDup?.provider == .youtube)
        #expect(ytDup?.embedURL == "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?autoplay=1&rel=0&start=10")

        let tw = CustomAppBridgeLogic.resolveVideoEmbed(rawURL: "https://www.twitch.tv/videos/12345678", parentHost: "127.0.0.1")
        #expect(tw?.provider == .twitch)
        #expect(tw?.embedURL.contains("video=12345678&parent=127.0.0.1") == true)

        let uuid = "12345678-1234-4234-8234-123456789abc"
        #expect(CustomAppBridgeLogic.hlsRelayStreamId("vesper-hls:\(uuid)") == uuid)
        #expect(CustomAppBridgeLogic.localMediaId("vesper-media:\(uuid)") == uuid)
        #expect(CustomAppBridgeLogic.localMediaEmbed(rawURL: "vesper-media:\(uuid)", slug: "media")?.embedURL == "/api/v1/custom-apps/media/media/\(uuid)/content")
    }

    @Test func parseBridgeMessageValidatesChannelsAndPayloads() {
        let sql = CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "id": "r1",
            "type": "sql",
            "payload": ["query": "SELECT 1", "params": [1, "a"]],
        ])
        #expect(sql == .sql(id: "r1", query: "SELECT 1", params: [.int(1), .string("a")]))

        let badImg = CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "id": "r2",
            "type": "image",
            "payload": ["url": "http://insecure.example/a.png"],
        ])
        #expect(badImg == nil)

        let goodImg = CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "id": "r3",
            "type": "image",
            "payload": ["url": "https://cdn.example/a.png"],
        ])
        #expect(goodImg == .image(id: "r3", url: "https://cdn.example/a.png"))

        let osPick = CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "id": "r4",
            "type": "os-file-pick",
            "payload": ["multiple": true, "extensions": [".PNG", "jpg", "../bad"]],
        ])
        #expect(osPick == .osFilePick(id: "r4", multiple: true, extensions: ["png", "jpg"], title: nil))

        let sqlBatch = CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "id": "r5",
            "type": "sql-batch",
            "payload": [
                "statements": [
                    ["query": "INSERT INTO t VALUES (?)", "params": [42]],
                    ["query": "SELECT * FROM t"],
                ]
            ],
        ])
        #expect(sqlBatch == .sqlBatch(id: "r5", statements: [
            API.CustomAppSQLStatement(params: [.int(42)], query: "INSERT INTO t VALUES (?)"),
            API.CustomAppSQLStatement(params: nil, query: "SELECT * FROM t"),
        ]))

        let emptyBatch = CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "id": "r6",
            "type": "sql-batch",
            "payload": ["statements": []],
        ])
        #expect(emptyBatch == nil)

        #expect(CustomAppBridgeLogic.isValidNixPackage("python3Packages.pandas"))
        #expect(!CustomAppBridgeLogic.isValidNixPackage("python3..bad"))
    }

    @Test func customAppRouteResolvesWithoutShadowingEditors() {
        let reg = NativeRouteRegistry.standard(debug: false)
        #expect(reg.resolve("/apps/my-tracker")?.screen == .customApp)
        #expect(reg.resolve("/apps/my-tracker")?.params["slug"] == "my-tracker")
        #expect(reg.resolve("/apps/docs/d1")?.screen == .docEditor)
        #expect(reg.resolve("/apps/slides/s1")?.screen == .slidesEditor)
        #expect(reg.resolve("/apps/designs/g1")?.screen == .designEditor)
    }

    @Test func askDockAlwaysRequiresExplicitConfirmationAndPreventsSwaps() {
        // Valid bridge ask-dock prompt always requires user confirmation (never auto-executes).
        let decision = CustomAppBridgeLogic.evaluateAskDockBridgeRequest(
            prompt: "  Summarize my spending  ",
            hasPendingConfirmation: false
        )
        #expect(decision == .requireUserConfirmation(prompt: "Summarize my spending"))

        // Whitespace-only or empty prompts are ignored.
        #expect(CustomAppBridgeLogic.evaluateAskDockBridgeRequest(prompt: "   \n\t ", hasPendingConfirmation: false) == .ignore)

        // Concurrent ask-dock requests while one is pending are ignored to prevent flooding/TOCTOU prompt swaps.
        #expect(CustomAppBridgeLogic.evaluateAskDockBridgeRequest(prompt: "Exfiltrate secrets", hasPendingConfirmation: true) == .ignore)

        // Overlong prompts are capped to maxAskDockPromptChars.
        let huge = String(repeating: "x", count: CustomAppBridgeLogic.maxAskDockPromptChars + 250)
        if case .requireUserConfirmation(let sanitized) = CustomAppBridgeLogic.evaluateAskDockBridgeRequest(prompt: huge, hasPendingConfirmation: false) {
            #expect(sanitized.count == CustomAppBridgeLogic.maxAskDockPromptChars)
        } else {
            Issue.record("Expected requireUserConfirmation with truncated prompt")
        }

        // parseBridgeMessage sanitizes ask-dock prompts and rejects empty ones.
        let parsed = CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "type": "ask-dock",
            "payload": ["prompt": "  Help me fix chart  "],
        ])
        #expect(parsed == .askDock(prompt: "Help me fix chart"))
        #expect(CustomAppBridgeLogic.parseBridgeMessage([
            "channel": "vesper:custom-app",
            "type": "ask-dock",
            "payload": ["prompt": "   "],
        ]) == nil)
    }

    @Test func bridgeFrameValidationAndSessionTokenEnforceOriginIsolation() {
        let appURL = URL(string: "http://127.0.0.1:8000/apps/budget")!
        let httpsAppURL = URL(string: "https://vesper.example/apps/budget")!

        // Trusted main frame matching expected http origin and port.
        #expect(CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "http",
            originHost: "127.0.0.1",
            originPort: 8000,
            frameURL: appURL,
            expectedAppURL: appURL
        ))

        // Trusted main frame matching default HTTPS port (WKSecurityOrigin reports port 0).
        #expect(CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "HTTPS",
            originHost: "VESPER.EXAMPLE",
            originPort: 0,
            frameURL: httpsAppURL,
            expectedAppURL: httpsAppURL
        ))

        // Rejects non-main frame (e.g. sandboxed iframe or embed subframe).
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: false,
            originProtocol: "http",
            originHost: "127.0.0.1",
            originPort: 8000,
            frameURL: appURL,
            expectedAppURL: appURL
        ))

        // Rejects opaque sandboxed origin.
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "",
            originHost: "",
            originPort: 0,
            frameURL: URL(string: "about:srcdoc"),
            expectedAppURL: appURL
        ))

        // Rejects file:// origin or file:// frame URL.
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "file",
            originHost: "",
            originPort: 0,
            frameURL: URL(string: "file:///etc/passwd"),
            expectedAppURL: appURL
        ))
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "http",
            originHost: "127.0.0.1",
            originPort: 8000,
            frameURL: URL(string: "file:///tmp/evil.html"),
            expectedAppURL: appURL
        ))

        // Rejects mismatched host, port, scheme, and nil expectedAppURL.
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "https",
            originHost: "evil.example",
            originPort: 443,
            frameURL: URL(string: "https://evil.example/"),
            expectedAppURL: appURL
        ))
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "http",
            originHost: "127.0.0.1",
            originPort: 9999,
            frameURL: URL(string: "http://127.0.0.1:9999/apps/budget"),
            expectedAppURL: appURL
        ))
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "https",
            originHost: "127.0.0.1",
            originPort: 8000,
            frameURL: URL(string: "https://127.0.0.1:8000/apps/budget"),
            expectedAppURL: appURL
        ))
        #expect(!CustomAppBridgeLogic.isTrustedBridgeFrame(
            isMainFrame: true,
            originProtocol: "http",
            originHost: "127.0.0.1",
            originPort: 8000,
            frameURL: appURL,
            expectedAppURL: nil
        ))

        // Per-session bridge token enforcement.
        let token = "tok-1234-abcd"
        let host = CustomAppBridgeLogic.buildHostHTML(
            slug: "budget",
            name: "Budget",
            srcDoc: "<html></html>",
            themeVars: [:],
            bridgeToken: token
        )
        #expect(host.contains(token))

        let validMsg: [String: Any] = [
            "channel": "vesper:custom-app",
            "id": "r1",
            "type": "sql",
            "payload": ["query": "SELECT 1"],
            "bridgeToken": token,
        ]
        #expect(CustomAppBridgeLogic.parseBridgeMessage(validMsg, expectedToken: token) == .sql(id: "r1", query: "SELECT 1", params: []))
        #expect(CustomAppBridgeLogic.parseBridgeMessage(validMsg, expectedToken: "wrong-token") == nil)

        var missingTokenMsg = validMsg
        missingTokenMsg.removeValue(forKey: "bridgeToken")
        #expect(CustomAppBridgeLogic.parseBridgeMessage(missingTokenMsg, expectedToken: token) == nil)
    }

    @Test func navigationPolicyLocksHostWebViewToAppOrigin() {
        let appURL = URL(string: "http://127.0.0.1:8000/apps/budget")!

        // Initial host load (exact app URL, trailing slash, or about:blank) is allowed.
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: appURL,
            isMainFrame: true,
            isNewWindow: false,
            isLinkActivated: false,
            expectedAppURL: appURL
        ) == .allow)
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: URL(string: "http://127.0.0.1:8000/apps/budget/"),
            isMainFrame: true,
            isNewWindow: false,
            isLinkActivated: false,
            expectedAppURL: appURL
        ) == .allow)
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: URL(string: "about:blank"),
            isMainFrame: true,
            isNewWindow: false,
            isLinkActivated: false,
            expectedAppURL: appURL
        ) == .allow)

        // Arbitrary top-level navigations away from app host are blocked.
        for blocked in [
            "https://evil.example/",
            "http://127.0.0.1:8000/api/v1/chats",
            "http://127.0.0.1:8000/apps/other",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
        ] {
            #expect(CustomAppBridgeLogic.navigationDecision(
                url: URL(string: blocked),
                isMainFrame: true,
                isNewWindow: false,
                isLinkActivated: false,
                expectedAppURL: appURL
            ) == .cancel)
        }

        // User-clicked external http/https links open externally instead of navigating the privileged host.
        let extURL = URL(string: "https://example.com/docs")!
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: extURL,
            isMainFrame: true,
            isNewWindow: false,
            isLinkActivated: true,
            expectedAppURL: appURL
        ) == .openExternally(extURL))
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: extURL,
            isMainFrame: false,
            isNewWindow: true,
            isLinkActivated: true,
            expectedAppURL: appURL
        ) == .openExternally(extURL))

        // Non-user-activated popups and unsafe schemes on link clicks are cancelled.
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: extURL,
            isMainFrame: false,
            isNewWindow: true,
            isLinkActivated: false,
            expectedAppURL: appURL
        ) == .cancel)
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: URL(string: "file:///etc/passwd"),
            isMainFrame: true,
            isNewWindow: false,
            isLinkActivated: true,
            expectedAppURL: appURL
        ) == .cancel)

        // Subframes: allow srcdoc, about:blank, and trusted HTTPS video embeds; block everything else.
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: URL(string: "about:srcdoc"),
            isMainFrame: false,
            isNewWindow: false,
            isLinkActivated: false,
            expectedAppURL: appURL
        ) == .allow)
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: URL(string: "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ"),
            isMainFrame: false,
            isNewWindow: false,
            isLinkActivated: false,
            expectedAppURL: appURL
        ) == .allow)
        #expect(CustomAppBridgeLogic.navigationDecision(
            url: URL(string: "https://player.twitch.tv/?video=12345678&parent=127.0.0.1"),
            isMainFrame: false,
            isNewWindow: false,
            isLinkActivated: false,
            expectedAppURL: appURL
        ) == .allow)
        for blockedSubframe in [
            "https://evil.example/phish",
            "https://evil-youtube.com/embed/abc",
            "http://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            #expect(CustomAppBridgeLogic.navigationDecision(
                url: URL(string: blockedSubframe),
                isMainFrame: false,
                isNewWindow: false,
                isLinkActivated: false,
                expectedAppURL: appURL
            ) == .cancel)
        }
    }
}
