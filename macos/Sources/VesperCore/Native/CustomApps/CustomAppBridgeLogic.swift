import Foundation
import VesperClient

/// Pure logic for running sandboxed Custom Apps natively in SwiftUI without React/Vite:
/// slug validation, sandboxed `srcdoc` CSP HTML generation, host container HTML (with
/// proxy WebSockets, proxy Images, and native WebKit AirPlay/HLS/YouTube/Twitch player),
/// bridge message parsing, video embed resolution, and validation helpers.
public enum CustomAppBridgeLogic: Sendable {
    public static let reservedSlugs: Set<String> = ["new", "api", "slides", "designs", "docs"]
    public static let maxBridgeURLChars = 4000
    public static let maxOSNotifyTitleChars = 120
    public static let maxOSNotifySubtitleChars = 120
    public static let maxOSNotifyBodyChars = 500
    public static let maxOSClipboardChars = 1_000_000
    public static let maxOSFilePickerTitleChars = 120
    public static let maxOSFilePickerExtensions = 20
    public static let maxAskDockPromptChars = 4_000

    public struct NavSpec: Sendable, Equatable, Identifiable {
        public let id: String
        public let label: String
        public let icon: String?

        public init(id: String, label: String, icon: String? = nil) {
            self.id = id
            self.label = label
            self.icon = icon
        }
    }

    public struct VideoEmbed: Sendable, Equatable {
        public enum Provider: String, Sendable, Equatable {
            case youtube, twitch, local, hls

            fileprivate var rust: ShBrVideoProvider {
                switch self {
                case .youtube: .youtube
                case .twitch: .twitch
                case .local: .local
                case .hls: .hls
                }
            }

            fileprivate init(rust: ShBrVideoProvider) {
                switch rust {
                case .youtube: self = .youtube
                case .twitch: self = .twitch
                case .local: self = .local
                case .hls: self = .hls
                }
            }
        }

        public let provider: Provider
        public let embedURL: String
        public let externalURL: String
        public let titleFallback: String
        public let streamId: String?
        public let relayId: String?

        public init(
            provider: Provider,
            embedURL: String,
            externalURL: String,
            titleFallback: String,
            streamId: String? = nil,
            relayId: String? = nil
        ) {
            self.provider = provider
            self.embedURL = embedURL
            self.externalURL = externalURL
            self.titleFallback = titleFallback
            self.streamId = streamId
            self.relayId = relayId
        }

        fileprivate init(rust: ShBrVideoEmbed) {
            self.init(
                provider: Provider(rust: rust.provider),
                embedURL: rust.embedUrl,
                externalURL: rust.externalUrl,
                titleFallback: rust.titleFallback,
                streamId: rust.streamId,
                relayId: rust.relayId
            )
        }
    }

    public enum BridgeMessage: Sendable, Equatable {
        case sql(id: String, query: String, params: [JSONValue])
        case sqlBatch(id: String, statements: [API.CustomAppSQLStatement])
        case api(id: String, method: String, path: String, body: JSONValue?)
        case mcp(id: String, connector: String, tool: String, arguments: [String: JSONValue])
        case image(id: String, url: String)
        case osNotify(id: String, title: String, subtitle: String?, body: String?, silent: Bool)
        case osClipboardRead(id: String)
        case osClipboardWrite(id: String, text: String)
        case osFilePick(id: String, multiple: Bool, extensions: [String], title: String?)
        case wsOpen(connId: String, url: String, protocols: [String])
        case wsSend(connId: String, data: String)
        case wsClose(connId: String, code: Int?, reason: String?)
        case setNav(items: [NavSpec], activeId: String?)
        case askDock(prompt: String)
        case openURL(url: String)
        case playVideo(url: String, title: String?, theater: Bool?, sidePanel: Bool, externalURL: String?)
        case appError(message: String)
        case playerClosed
        case playerTheaterChanged(theater: Bool)

        public var osCapability: CustomAppOSCapability? {
            switch self {
            case .osNotify: .notifications
            case .osClipboardRead, .osClipboardWrite: .clipboard
            case .osFilePick: .filePicker
            default: nil
            }
        }

        public var osApprovalSummary: String? {
            switch self {
            case .osNotify(_, let title, _, _, _):
                return "Send macOS notification: \u{201C}\(title)\u{201D}"
            case .osClipboardRead:
                return "Read plain text from the macOS clipboard"
            case .osClipboardWrite:
                return "Copy text to the macOS clipboard"
            case .osFilePick(_, let multiple, _, _):
                return multiple
                    ? "Choose files using the macOS file picker"
                    : "Choose a file using the macOS file picker"
            default:
                return nil
            }
        }
    }

    // MARK: - Slug & Input Validation

    public static func validateSlug(_ slug: String) -> String? {
        shBrCaValidateSlug(slug: slug)
    }

    public static func isValidNixPackage(_ name: String) -> Bool {
        shBrCaIsValidNixPackage(name: name)
    }

    public static func isValidMountName(_ name: String) -> Bool {
        shBrCaIsValidMountName(name: name)
    }

    public static func isValidHostMountPath(_ path: String) -> Bool {
        shBrCaIsValidHostMountPath(path: path)
    }

    public static func formatBytes(_ bytes: Int) -> String {
        shBrCaFormatBytes(bytes: Int64(bytes))
    }

    // MARK: - Theme CSS Variables

    public static func themeVars(from theme: ThemeTokens) -> [String: String] {
        shBrCaThemeVars(isDark: theme.mode == .dark, colors: theme.colors)
    }

    public static func formatThemeVarsCSS(_ vars: [String: String]) -> String {
        shBrCaFormatThemeVarsCss(vars: vars)
    }

    // MARK: - Sandboxed srcDoc + Host Container HTML

    public static func buildCustomAppSrcDoc(
        slug: String,
        seq: Int,
        bundleJS: String,
        bundleCSS: String?,
        themeVars: [String: String]
    ) -> String {
        shBrCaBuildSrcDoc(
            slug: slug,
            seq: Int64(seq),
            bundleJs: bundleJS,
            bundleCss: bundleCSS,
            themeVars: themeVars
        )
    }

    /// Tiny self-contained host HTML document loaded in `WKWebView` at the Vesper server origin.
    /// Hosts the sandboxed `<iframe sandbox="allow-scripts">` (opaque origin) plus the host-layer
    /// video player stage (native WebKit AirPlay/HLS/Local `<video>` + YouTube/Twitch embeds)
    /// and same-origin proxy WebSocket/Image relays, forwarding all bridge traffic to Swift.
    public static func buildHostHTML(
        slug: String,
        name: String,
        srcDoc: String,
        themeVars: [String: String],
        bridgeToken: String? = nil
    ) -> String {
        shBrCaBuildHostHtml(
            slug: slug,
            name: name,
            srcDoc: srcDoc,
            themeVars: themeVars,
            bridgeToken: bridgeToken
        )
    }

    // MARK: - URL & Video Embed Resolution

    public static func parseSafeURL(_ raw: String?, allowedSchemes: Set<String>) -> String? {
        shBrCaParseSafeUrl(raw: raw, allowedSchemes: Array(allowedSchemes))
    }

    public static func parseSafeExternalURL(_ raw: String?) -> String? {
        parseSafeURL(raw, allowedSchemes: ["https", "http"])
    }

    public static func parseSafeHttpsURL(_ raw: String?) -> String? {
        parseSafeURL(raw, allowedSchemes: ["https"])
    }

    public static func parseSafeWssURL(_ raw: String?) -> String? {
        parseSafeURL(raw, allowedSchemes: ["wss"])
    }

    public static func localMediaId(_ raw: String?) -> String? {
        shBrCaLocalMediaId(raw: raw)
    }

    public static func hlsRelayStreamId(_ raw: String?) -> String? {
        shBrCaHlsRelayStreamId(raw: raw)
    }

    public static func localMediaEmbed(rawURL: String, slug: String) -> VideoEmbed? {
        shBrCaLocalMediaEmbed(rawUrl: rawURL, slug: slug).map(VideoEmbed.init(rust:))
    }

    public static func resolveVideoEmbed(rawURL: String, parentHost: String = "localhost") -> VideoEmbed? {
        shBrCaResolveVideoEmbed(rawUrl: rawURL, parentHost: parentHost).map(VideoEmbed.init(rust:))
    }

    public static func externalLinkLabel(provider: VideoEmbed.Provider, externalURL: String) -> String {
        shBrCaExternalLinkLabel(provider: provider.rust, externalUrl: externalURL)
    }

    // MARK: - Bridge Message Parsing

    public static func parseBridgeMessage(_ raw: Any, expectedToken: String? = nil) -> BridgeMessage? {
        guard JSONSerialization.isValidJSONObject(raw),
              let data = try? JSONSerialization.data(withJSONObject: raw) else { return nil }
        let json = String(decoding: data, as: UTF8.self)
        guard let parsed = shBrCaParseBridgeMessage(json: json, expectedToken: expectedToken) else {
            return nil
        }
        let decoder = JSONDecoder()
        switch parsed {
        case .sql(let id, let query, let paramsJson):
            let params = (try? decoder.decode([JSONValue].self, from: Data(paramsJson.utf8))) ?? []
            return .sql(id: id, query: query, params: params)
        case .sqlBatch(let id, let statements):
            let mapped = statements.map { stmt in
                let params = stmt.paramsJson.flatMap { try? decoder.decode([JSONValue].self, from: Data($0.utf8)) }
                return API.CustomAppSQLStatement(params: params, query: stmt.query)
            }
            return .sqlBatch(id: id, statements: mapped)
        case .api(let id, let method, let path, let bodyJson):
            let body = bodyJson.flatMap { try? decoder.decode(JSONValue.self, from: Data($0.utf8)) }
            return .api(id: id, method: method, path: path, body: body)
        case .mcp(let id, let connector, let tool, let argumentsJson):
            let args = (try? decoder.decode([String: JSONValue].self, from: Data(argumentsJson.utf8))) ?? [:]
            return .mcp(id: id, connector: connector, tool: tool, arguments: args)
        case .image(let id, let url):
            return .image(id: id, url: url)
        case .osNotify(let id, let title, let subtitle, let body, let silent):
            return .osNotify(id: id, title: title, subtitle: subtitle, body: body, silent: silent)
        case .osClipboardRead(let id):
            return .osClipboardRead(id: id)
        case .osClipboardWrite(let id, let text):
            return .osClipboardWrite(id: id, text: text)
        case .osFilePick(let id, let multiple, let extensions, let title):
            return .osFilePick(id: id, multiple: multiple, extensions: extensions, title: title)
        case .wsOpen(let connId, let url, let protocols):
            return .wsOpen(connId: connId, url: url, protocols: protocols)
        case .wsSend(let connId, let data):
            return .wsSend(connId: connId, data: data)
        case .wsClose(let connId, let code, let reason):
            return .wsClose(connId: connId, code: code.map(Int.init), reason: reason)
        case .setNav(let items, let activeId):
            return .setNav(
                items: items.map { NavSpec(id: $0.id, label: $0.label, icon: $0.icon) },
                activeId: activeId
            )
        case .askDock(let prompt):
            return .askDock(prompt: prompt)
        case .openUrl(let url):
            return .openURL(url: url)
        case .playVideo(let url, let title, let theater, let sidePanel, let externalUrl):
            return .playVideo(url: url, title: title, theater: theater, sidePanel: sidePanel, externalURL: externalUrl)
        case .appError(let message):
            return .appError(message: message)
        case .playerClosed:
            return .playerClosed
        case .playerTheaterChanged(let theater):
            return .playerTheaterChanged(theater: theater)
        }
    }

    public static func withCustomAppContext(
        _ body: String,
        slug: String,
        name: String,
        seq: Int,
        activeNav: String?,
        error: String?
    ) -> String {
        shBrCaWithContext(
            body: body,
            slug: slug,
            name: name,
            seq: Int64(seq),
            activeNav: activeNav,
            error: error
        )
    }

    // MARK: - Host WebView Origin, Navigation & Ask-Dock Security Guards

    public struct BridgeOrigin: Sendable, Equatable {
        public let scheme: String
        public let host: String
        public let port: Int

        public init?(url: URL) {
            guard let parsed = shBrCaParseBridgeOriginUrl(url: url.absoluteString) else { return nil }
            self.scheme = parsed.scheme
            self.host = parsed.host
            self.port = Int(parsed.port)
        }

        public init?(protocol rawProtocol: String, host rawHost: String, port rawPort: Int) {
            guard let parsed = shBrCaParseBridgeOriginParts(
                protocol: rawProtocol,
                host: rawHost,
                port: Int64(rawPort)
            ) else { return nil }
            self.scheme = parsed.scheme
            self.host = parsed.host
            self.port = Int(parsed.port)
        }
    }

    public enum NavigationDecision: Sendable, Equatable {
        case allow
        case cancel
        case openExternally(URL)
    }

    public enum AskDockDecision: Sendable, Equatable {
        /// Prompt must be shown to the user for explicit confirmation before sending to chat.
        case requireUserConfirmation(prompt: String)
        /// Drop empty prompts or concurrent requests while a confirmation banner is already pending.
        case ignore
    }

    public static func sanitizeAskDockPrompt(_ raw: String) -> String? {
        shBrCaSanitizeAskDockPrompt(raw: raw)
    }

    /// Custom Apps must never autonomously submit prompts to a live persona turn.
    /// Every `ask-dock` bridge message requires explicit user confirmation, and new
    /// requests are ignored while one is already pending to prevent flooding or TOCTOU swaps.
    public static func evaluateAskDockBridgeRequest(
        prompt: String,
        hasPendingConfirmation: Bool
    ) -> AskDockDecision {
        switch shBrCaEvaluateAskDock(prompt: prompt, hasPendingConfirmation: hasPendingConfirmation) {
        case .requireUserConfirmation(let sanitized):
            return .requireUserConfirmation(prompt: sanitized)
        case .ignore:
            return .ignore
        }
    }

    /// Verifies that an incoming `WKScriptMessage` originates from the trusted main-frame
    /// Custom App host document at the expected `http`/`https` origin.
    public static func isTrustedBridgeFrame(
        isMainFrame: Bool,
        originProtocol: String,
        originHost: String,
        originPort: Int,
        frameURL: URL?,
        expectedAppURL: URL?
    ) -> Bool {
        shBrCaIsTrustedBridgeFrame(
            isMainFrame: isMainFrame,
            originProtocol: originProtocol,
            originHost: originHost,
            originPort: Int64(originPort),
            frameUrl: frameURL?.absoluteString,
            expectedAppUrl: expectedAppURL?.absoluteString
        )
    }

    /// Navigation policy for the privileged Custom App host `WKWebView`.
    /// Permits only the initial host document load (exact app host origin & path or `about:blank`),
    /// sandboxed `srcdoc` / `about:blank` subframes, and trusted HTTPS video embed subframes.
    /// Blocks all arbitrary top-level navigations; user-activated external links open outside the host WebView.
    public static func navigationDecision(
        url: URL?,
        isMainFrame: Bool,
        isNewWindow: Bool,
        isLinkActivated: Bool,
        expectedAppURL: URL?
    ) -> NavigationDecision {
        switch shBrCaNavigationDecision(
            url: url?.absoluteString,
            isMainFrame: isMainFrame,
            isNewWindow: isNewWindow,
            isLinkActivated: isLinkActivated,
            expectedAppUrl: expectedAppURL?.absoluteString
        ) {
        case .allow:
            return .allow
        case .cancel:
            return .cancel
        case .openExternally(let safe):
            if let safeURL = URL(string: safe) {
                return .openExternally(safeURL)
            }
            return .cancel
        }
    }
}
