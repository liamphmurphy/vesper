import Foundation
import VesperClient

/// Pure logic for running sandboxed Custom Apps natively in SwiftUI without React/Vite:
/// slug validation, sandboxed `srcdoc` CSP HTML generation, host container HTML (with
/// proxy WebSockets, proxy Images, and native WebKit AirPlay/HLS/YouTube/Twitch player),
/// bridge message parsing, video embed resolution, and validation helpers.
public enum CustomAppBridgeLogic: Sendable {
    public static let reservedSlugs: Set<String> = ["new", "api", "slides", "designs", "docs"]

    public typealias NavSpec = ShBrCustomAppNavSpec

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
    }

    // MARK: - Slug & Input Validation

    public static func formatBytes(_ bytes: Int) -> String {
        shBrCaFormatBytes(bytes: Int64(bytes))
    }

    // MARK: - Theme CSS Variables

    public static func themeVars(from theme: ThemeTokens) -> [String: String] {
        shBrCaThemeVars(isDark: theme.mode == .dark, colors: theme.colors)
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
            return .setNav(items: items, activeId: activeId)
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

    // MARK: - Host WebView Origin, Navigation & Ask-Dock Security Guards

    public typealias BridgeOrigin = ShBrCustomAppBridgeOrigin
}

extension ShBrCustomAppNavSpec: Identifiable {
    public init(id: String, label: String) {
        self.init(id: id, label: label, icon: nil)
    }
}

extension ShBrVideoEmbed {
    public typealias Provider = ShBrVideoProvider
    public var embedURL: String { embedUrl }
    public var externalURL: String { externalUrl }

    public init(
        provider: Provider,
        embedURL: String,
        externalURL: String,
        titleFallback: String,
        streamId: String? = nil,
        relayId: String? = nil
    ) {
        self.init(
            provider: provider,
            embedUrl: embedURL,
            externalUrl: externalURL,
            titleFallback: titleFallback,
            streamId: streamId,
            relayId: relayId
        )
    }
}

extension ShBrVideoProvider {
    public var rawValue: String {
        switch self {
        case .youtube: "youtube"
        case .twitch: "twitch"
        case .local: "local"
        case .hls: "hls"
        }
    }
}

extension ShBrCustomAppBridgeOrigin {
    public init?(url: URL) {
        guard let parsed = shBrCaParseBridgeOriginUrl(url: url.absoluteString) else { return nil }
        self = parsed
    }

    public init?(protocol rawProtocol: String, host rawHost: String, port rawPort: Int) {
        guard let parsed = shBrCaParseBridgeOriginParts(
            protocol: rawProtocol,
            host: rawHost,
            port: Int64(rawPort)
        ) else { return nil }
        self = parsed
    }
}
