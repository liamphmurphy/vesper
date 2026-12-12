import Foundation
import VesperClient

/// How requests reach the network. Tests inject a stub.
public typealias HTTPTransport = @Sendable (URLRequest) async throws -> (Data, HTTPURLResponse)

/// Authentication method used by `APIClient` and `EventStream`.
public enum APIAuth: Sendable, Equatable {
    case cookie(String)
    case bearer(String)

    public var rawToken: String {
        switch self {
        case .cookie(let token), .bearer(let token): return token
        }
    }
}

/// Calls the Vesper API with either the desktop shell's session cookie or a paired companion
/// device's bearer token. Paths are built by the validated request builders and must start with `/api/v1/`.
public final class APIClient: Sendable {
    public let baseURL: URL
    public let auth: APIAuth
    public var sessionToken: String { auth.rawToken }
    private let transport: HTTPTransport

    public init(baseURL: URL, auth: APIAuth, transport: HTTPTransport? = nil) {
        self.baseURL = baseURL
        self.auth = auth
        self.transport = transport ?? APIClient.urlSessionTransport
    }

    public convenience init(baseURL: URL, sessionToken: String, transport: HTTPTransport? = nil) {
        self.init(baseURL: baseURL, auth: .cookie(sessionToken), transport: transport)
    }

    public convenience init(session: StackSession, transport: HTTPTransport? = nil) {
        self.init(baseURL: session.baseURL, auth: .cookie(session.sessionToken), transport: transport)
    }

    /// Builds an `HTTPTransport` backed by a custom `URLSession` (e.g. a TLS-pinned companion session).
    public static func transport(session: URLSession) -> HTTPTransport {
        { request in
            let (data, response) = try await session.data(for: request)
            guard let http = response as? HTTPURLResponse else { throw URLError(.badServerResponse) }
            return (data, http)
        }
    }

    static let urlSession: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.waitsForConnectivity = false
        return URLSession(configuration: config)
    }()

    static let urlSessionTransport: HTTPTransport = { request in
        let (data, response) = try await urlSession.data(for: request)
        guard let http = response as? HTTPURLResponse else { throw URLError(.badServerResponse) }
        return (data, http)
    }

    // MARK: Requests

    public func makeURL(_ path: String) throws -> URL {
        let built: String
        do {
            built = try apiBuildUrl(baseUrl: baseURL.absoluteString, path: path)
        } catch {
            throw APIError.invalidPath(path)
        }
        guard let url = URL(string: built) else { throw APIError.invalidPath(path) }
        return url
    }

    /// Adds the session cookie or companion bearer token to a request (also used by the SSE stream).
    public func authorize(_ request: inout URLRequest) {
        let header: ApiHeaderPair
        switch auth {
        case .cookie(let token):
            header = apiAuthHeader(auth: .cookie(cookieName: StackSession.cookieName, token: token))
        case .bearer(let token):
            header = apiAuthHeader(auth: .bearer(token: token))
        }
        request.setValue(header.value, forHTTPHeaderField: header.name)
    }

    /// Executes a prebuilt URLRequest through this client's transport (used by `OwnerAuthAPI` where
    /// 401/400 bodies carry user-facing validation errors rather than an expired shell session).
    func rawRequest(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        try await transport(request)
    }

    /// Sends one request and returns the body of a 2xx answer.
    @discardableResult
    public func request(
        _ method: String, _ path: String, body: Data? = nil, contentType: String? = nil, headers: [String: String] = [:],
        timeout: TimeInterval = 15
    ) async throws -> Data {
        var req = URLRequest(url: try makeURL(path), timeoutInterval: timeout)
        req.httpMethod = method
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        for (name, value) in headers { req.setValue(value, forHTTPHeaderField: name) }
        if let body {
            req.httpBody = body
            req.setValue(contentType ?? "application/json", forHTTPHeaderField: "Content-Type")
        }
        authorize(&req)
        let data: Data
        let response: HTTPURLResponse
        do {
            (data, response) = try await transport(req)
        } catch let error as URLError where error.code == .timedOut {
            throw APIError.timeout
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw APIError.unreachable
        }
        switch apiClassifyHttpError(status: Int32(response.statusCode), body: data) {
        case .success:
            return data
        case .unauthorized:
            throw APIError.unauthorized
        case .httpError(let status, let message):
            throw APIError.http(status: Int(status), message: message)
        }
    }

    public func get<T: Decodable>(_ path: String, as type: T.Type = T.self, timeout: TimeInterval = 15) async throws -> T {
        let data = try await request("GET", path, timeout: timeout)
        do { return try JSONDecoder().decode(T.self, from: data) } catch { throw APIError.decoding("\(error)") }
    }

    /// Sends a policy-built call (method, path and JSON body) and returns the parsed JSON answer (nil when empty).
    @discardableResult
    public func send(_ call: APICall, timeout: TimeInterval = 15) async throws -> Any? {
        let body = try JSONEncoder().encode(call.body)
        let data = try await request(call.method, call.path, body: body, timeout: timeout)
        return data.isEmpty ? nil : try? JSONSerialization.jsonObject(with: data)
    }

    /// POST /api/v1/chat-attachments: one file as multipart. Returns the new attachment id.
    public func uploadAttachment(fileName: String, mime: String, data: Data, timeout: TimeInterval = 120) async throws -> String {
        let (body, contentType) = Drop.buildMultipartBody(fileName: fileName, mime: mime, data: data)
        let answer = try await request("POST", "/api/v1/chat-attachments", body: body, contentType: contentType, timeout: timeout)
        guard let object = try? JSONSerialization.jsonObject(with: answer) as? [String: Any], let id = object["id"] as? String else {
            throw APIError.decoding("chat-attachments answer has no id")
        }
        return id
    }

    /// POST /api/v1/library: one file as multipart. Returns the created library item.
    public func uploadLibraryItem(fileName: String, mime: String, data: Data, timeout: TimeInterval = 120) async throws -> API.LibraryItem {
        let (body, contentType) = Drop.buildMultipartBody(fileName: fileName, mime: mime, data: data)
        let answer = try await request("POST", "/api/v1/library", body: body, contentType: contentType, timeout: timeout)
        do {
            return try JSONDecoder().decode(API.LibraryItem.self, from: answer)
        } catch {
            throw APIError.decoding("\(error)")
        }
    }

    /// GET a binary API path (e.g. `/api/v1/chat-attachments/{id}/content` or `/api/v1/library/{id}/content`).
    public func fetchRaw(_ path: String, accept: String = "*/*", timeout: TimeInterval = 30) async throws -> Data {
        try await request("GET", path, headers: ["Accept": accept], timeout: timeout)
    }

    /// The API's error body is { code, message }; fall back to the status.
    public static func errorMessage(status: Int, body: Data) -> String {
        apiErrorMessage(status: Int32(status), body: body)
    }

    // MARK: Sending

    /// Sends a generated request and returns both the decoded answer and its raw response bytes.
    public func sendWithRawData<Response>(_ request: APIRequest<Response>, timeout: TimeInterval = 15) async throws -> (Response, Data) {
        var body: Data?
        var contentType: String?
        if let requestBody = request.body {
            do { (body, contentType) = try requestBody.encode() }
            catch { throw APIError.encoding(String(describing: error)) }
        }
        let data = try await self.request(
            request.method, request.pathAndQuery, body: body, contentType: contentType, headers: request.headers, timeout: timeout
        )
        return (try request.decoding.decode(data), data)
    }

    /// Sends a generated request and decodes its answer.
    public func send<Response>(_ request: APIRequest<Response>, timeout: TimeInterval = 15) async throws -> Response {
        try await sendWithRawData(request, timeout: timeout).0
    }

    // MARK: Rust ApiHttpTransport Bridge (Wave 4b)

    /// Session config matching this `APIClient` for Rust `vesper-client-api` domain services.
    public var rustSessionConfig: ApiSessionConfig {
        let rustAuth: ApiAuthMethod = switch auth {
        case .cookie(let token): .cookie(cookieName: StackSession.cookieName, token: token)
        case .bearer(let token): .bearer(token: token)
        }
        return ApiSessionConfig(baseUrl: baseURL.absoluteString, auth: rustAuth)
    }

    /// Wraps this `APIClient`'s byte transport (`URLSession`, `CompanionTLSPinning`, or test stub)
    /// as a foreign Rust `ApiHttpTransport`.
    public func asRustTransport() -> ApiHttpTransport {
        APIClientRustTransport(client: self)
    }
}

private final class APIClientRustTransport: ApiHttpTransport, @unchecked Sendable {
    private let client: APIClient

    init(client: APIClient) {
        self.client = client
    }

    func execute(request: ApiHttpRequest) async throws -> ApiHttpResponse {
        guard let url = URL(string: request.url) else {
            throw ApiTransportError.InvalidPath(path: request.url)
        }
        var req = URLRequest(url: url, timeoutInterval: request.timeoutSecs)
        req.httpMethod = request.method
        for h in request.headers {
            req.setValue(h.value, forHTTPHeaderField: h.name)
        }
        req.httpBody = request.body
        do {
            let (data, response) = try await client.rawRequest(req)
            let code = UInt16(clamping: max(0, response.statusCode))
            return ApiHttpResponse(statusCode: code, body: data)
        } catch let error as URLError where error.code == .timedOut {
            throw ApiTransportError.Timeout
        } catch {
            throw ApiTransportError.Unreachable(message: error.localizedDescription)
        }
    }
}
