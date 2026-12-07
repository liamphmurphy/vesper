import Foundation
import VesperClient

// MARK: - Browser Extension API Models (matches server/internal/httpapi/browser_extension.go)


public struct BrowserExtensionConfig: Codable, Sendable, Equatable {
    public var personas: [BrowserExtensionPersona]
    public var chats: [BrowserExtensionChat]
    public var neverShare: BrowserNeverShareLists
    public var shares: [BrowserShare]

    enum CodingKeys: String, CodingKey {
        case personas, chats
        case neverShare = "never_share"
        case shares
    }

    public init(
        personas: [BrowserExtensionPersona] = [],
        chats: [BrowserExtensionChat] = [],
        neverShare: BrowserNeverShareLists = BrowserNeverShareLists(),
        shares: [BrowserShare] = []
    ) {
        self.personas = personas
        self.chats = chats
        self.neverShare = neverShare
        self.shares = shares
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        personas = try c.decodeIfPresent([BrowserExtensionPersona].self, forKey: .personas) ?? []
        chats = try c.decodeIfPresent([BrowserExtensionChat].self, forKey: .chats) ?? []
        neverShare = try c.decodeIfPresent(BrowserNeverShareLists.self, forKey: .neverShare) ?? BrowserNeverShareLists()
        shares = try c.decodeIfPresent([BrowserShare].self, forKey: .shares) ?? []
    }
}


extension BrowserShareStartRequest {
    public init(
        snapshot: BrowserSnapshotPayload,
        chatId: String? = nil,
        personaId: String? = nil,
        tabId: String,
        until: String = "page",
        includeScreenshot: Bool = false
    ) {
        self.init(
            url: snapshot.url,
            title: snapshot.title,
            text: snapshot.text,
            screenshot: snapshot.screenshot,
            incognito: snapshot.incognito,
            chatId: chatId,
            personaId: personaId,
            tabId: tabId,
            until: until,
            includeScreenshot: includeScreenshot
        )
    }
}


public struct BrowserClipRequest: Encodable, Sendable, Equatable {
    public var `as`: BrowserClipKind
    public var url: String
    public var title: String
    public var selection: String
    public var incognito: Bool

    public init(as kind: BrowserClipKind, url: String, title: String, selection: String = "", incognito: Bool = false) {
        self.as = kind
        self.url = url
        self.title = title
        self.selection = selection
        self.incognito = incognito
    }
}


// MARK: - Browser Extension API Client

/// Calls `/api/v1/browser-extension/*` using a bearer token supplied by `tokenProvider`.
/// Because `APIClient` sends the session cookie, we create a bearer-scoped `APIClient` for
/// extension routes (which specifically authenticate via the extension bearer token).
public struct BrowserExtensionClient: Sendable {
    public typealias TokenProvider = @Sendable (_ forceRefresh: Bool) async throws -> String

    private let baseURL: URL
    private let transport: HTTPTransport?
    private let tokenProvider: TokenProvider

    public init(baseURL: URL, transport: HTTPTransport? = nil, tokenProvider: @escaping TokenProvider) {
        self.baseURL = baseURL
        self.transport = transport
        self.tokenProvider = tokenProvider
    }

    private func performRaw(
        _ method: String,
        _ route: String,
        id: String? = nil,
        body: Data? = nil,
        timeout: TimeInterval = 20
    ) async throws -> Data {
        let path = Self.routePath(route, id: id)
        let token = try await tokenProvider(false)
        do {
            let client = APIClient(baseURL: baseURL, auth: .bearer(token), transport: transport)
            return try await client.request(method, path, body: body, timeout: timeout)
        } catch APIError.unauthorized {
            // Token may have been rotated; mint once and retry.
            let fresh = try await tokenProvider(true)
            let client = APIClient(baseURL: baseURL, auth: .bearer(fresh), transport: transport)
            return try await client.request(method, path, body: body, timeout: timeout)
        }
    }

    private func perform<T: Decodable>(
        _ method: String,
        _ route: String,
        id: String? = nil,
        body: Data? = nil,
        timeout: TimeInterval = 20
    ) async throws -> T {
        let data = try await performRaw(method, route, id: id, body: body, timeout: timeout)
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            throw APIError.decoding("\(error)")
        }
    }

    private static func routePath(_ route: String, id: String? = nil) -> String {
        brApiExtensionRoutePath(route: route, id: id) ?? "/api/v1/browser-extension/\(route)"
    }

    public func fetchConfig() async throws -> BrowserExtensionConfig {
        try await perform("GET", "config")
    }

    public func startShare(_ req: BrowserShareStartRequest) async throws -> BrowserShare {
        let data = try JSONEncoder().encode(req)
        return try await perform("POST", "shares", body: data, timeout: 30)
    }

    public func getShare(id: String) async throws -> BrowserShare {
        try await perform("GET", "get_share", id: id)
    }

    public func sendSnapshot(shareId: String, snapshot: BrowserSnapshotPayload) async throws -> BrowserShare {
        let data = try JSONEncoder().encode(snapshot)
        return try await perform("POST", "send_snapshot", id: shareId, body: data, timeout: 30)
    }

    public func stopShare(shareId: String, reason: String = "person") async throws -> BrowserShare {
        let bodyStr = brApiStopShareBody(reason: reason)
        return try await perform("POST", "stop_share", id: shareId, body: Data(bodyStr.utf8))
    }

    public func ask(_ req: BrowserAskRequest) async throws -> BrowserAskResponse {
        let data = try JSONEncoder().encode(req)
        return try await perform("POST", "ask", body: data, timeout: 30)
    }

    public func clip(_ req: BrowserClipRequest) async throws -> BrowserClipResponse {
        let data = try JSONEncoder().encode(req)
        return try await perform("POST", "clip", body: data, timeout: 30)
    }

    public func addNeverShare(host: String) async throws -> BrowserExtensionConfig {
        let bodyStr = brApiAddNeverShareBody(host: host)
        return try await perform("POST", "add_never_share", body: Data(bodyStr.utf8))
    }

    public func removeNeverShare(host: String) async throws -> BrowserExtensionConfig {
        try await perform("DELETE", "remove_never_share", id: host)
    }
}
