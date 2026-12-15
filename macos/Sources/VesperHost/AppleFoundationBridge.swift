import Foundation
import Network
import Observation
import VesperCore
#if canImport(FoundationModels)
import FoundationModels
#endif

/// Loopback-only (`127.0.0.1`) OpenAI-compatible HTTP bridge backed by macOS 26
/// on-device Apple `FoundationModels` (`SystemLanguageModel.default` / `LanguageModelSession`).
///
/// Exposes:
/// - `GET /v1/models`
/// - `POST /v1/chat/completions` (both JSON and `stream: true` SSE responses)
/// - `GET /health`
@MainActor
@Observable
final class AppleFoundationBridge {
    static let shared = AppleFoundationBridge()
    nonisolated static let defaultPort: UInt16 = 11439
    nonisolated static let defaultModelID = "apple-foundation-default"

    let port: UInt16
    /// Per-launch cryptographically random bearer secret required on every HTTP request to the bridge.
    /// Passed to the supervised `vesper app` process via `VESPER_APPLE_FOUNDATION_TOKEN`. Never log it.
    let authToken: String
    private(set) var isRunning = false
    private(set) var isAvailableOnDevice = false
    private(set) var availabilityReason: String?
    private(set) var lastError: String?

    var baseURL: String {
        "http://127.0.0.1:\(port)/v1"
    }

    @ObservationIgnored private var server: LoopbackHTTPServer?
    @ObservationIgnored private var serverToken = UUID()

    init(
        port: UInt16 = AppleFoundationBridge.defaultPort,
        authToken: String = AppleFoundationBridgeSecurity.generateAuthToken()
    ) {
        self.port = port
        self.authToken = authToken
        refreshAvailability()
    }

    func refreshAvailability() {
        let status = Self.checkOnDeviceAvailability()
        isAvailableOnDevice = status.available
        availabilityReason = status.reason
    }

    func startIfAvailable() {
        refreshAvailability()
        guard isAvailableOnDevice else { return }
        start()
    }

    @discardableResult
    func startAndWait(timeout: Duration = .seconds(2)) async -> Bool {
        refreshAvailability()
        guard isAvailableOnDevice else { return false }
        if isRunning { return true }
        start()
        let deadline = ContinuousClock.now + timeout
        while !isRunning && lastError == nil && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(25))
        }
        return isRunning
    }

    func start() {
        refreshAvailability()
        guard !isRunning, server == nil else { return }
        lastError = nil

        let token = UUID()
        serverToken = token
        let httpServer = LoopbackHTTPServer(
            port: port,
            authToken: authToken,
            onStateChange: { [weak self] running, errorMessage in
                Task { @MainActor [weak self] in
                    guard let self, self.serverToken == token else { return }
                    self.isRunning = running
                    if !running {
                        self.server = nil
                    }
                    if let errorMessage {
                        self.lastError = errorMessage
                    }
                }
            }
        )
        server = httpServer
        httpServer.start()
    }

    func stop() {
        serverToken = UUID()
        server?.stop()
        server = nil
        isRunning = false
    }

    // MARK: - FoundationModels Availability & Inference

    struct AvailabilityStatus: Sendable {
        let available: Bool
        let reason: String?
    }

    nonisolated static func checkOnDeviceAvailability() -> AvailabilityStatus {
        #if canImport(FoundationModels)
        if #available(macOS 26.0, *) {
            switch SystemLanguageModel.default.availability {
            case .available:
                return AvailabilityStatus(available: true, reason: nil)
            case .unavailable(let reason):
                switch reason {
                case .deviceNotEligible:
                    return AvailabilityStatus(
                        available: false,
                        reason: "This Mac is not eligible for Apple Intelligence."
                    )
                case .appleIntelligenceNotEnabled:
                    return AvailabilityStatus(
                        available: false,
                        reason: "Apple Intelligence is turned off in System Settings."
                    )
                case .modelNotReady:
                    return AvailabilityStatus(
                        available: false,
                        reason: "On-device Apple Intelligence model is still downloading or preparing."
                    )
                @unknown default:
                    return AvailabilityStatus(
                        available: false,
                        reason: "Apple Foundation Models are currently unavailable on this Mac."
                    )
                }
            @unknown default:
                return AvailabilityStatus(
                    available: false,
                    reason: "Apple Foundation Models availability could not be determined."
                )
            }
        } else {
            return AvailabilityStatus(
                available: false,
                reason: "Apple Foundation Models require macOS 26 or later."
            )
        }
        #else
        return AvailabilityStatus(
            available: false,
            reason: "FoundationModels framework is not available in this build."
        )
        #endif
    }

    nonisolated static func generateCompletion(
        instructions: String,
        prompt: String
    ) async throws -> String {
        let availability = checkOnDeviceAvailability()
        guard availability.available else {
            throw BridgeError.unavailable(
                availability.reason ?? "Apple Foundation Models are unavailable on this Mac."
            )
        }

        #if canImport(FoundationModels)
        if #available(macOS 26.0, *) {
            let trimmedInstructions = instructions.trimmingCharacters(in: .whitespacesAndNewlines)
            let session: LanguageModelSession
            if trimmedInstructions.isEmpty {
                session = LanguageModelSession()
            } else {
                session = LanguageModelSession(instructions: trimmedInstructions)
            }
            let response = try await session.respond(to: prompt)
            return response.content
        }
        #endif

        throw BridgeError.unavailable("Apple Foundation Models require macOS 26 or later.")
    }
}

// MARK: - Bridge Errors

private enum BridgeError: Error, Sendable {
    case unavailable(String)
    case badRequest(String)

    var message: String {
        switch self {
        case .unavailable(let msg), .badRequest(let msg):
            return msg
        }
    }
}

// MARK: - Loopback HTTP Server (NWListener)

private final class LoopbackHTTPServer: @unchecked Sendable {
    private let port: UInt16
    private let authToken: String
    private let queue: DispatchQueue
    private let onStateChange: @Sendable (Bool, String?) -> Void
    private var listener: NWListener?

    private static let maxRequestBytes = 2 * 1024 * 1024

    init(
        port: UInt16,
        authToken: String,
        onStateChange: @escaping @Sendable (Bool, String?) -> Void
    ) {
        self.port = port
        self.authToken = authToken
        self.queue = DispatchQueue(label: "com.vesper.apple-foundation-bridge.\(port)", qos: .userInitiated)
        self.onStateChange = onStateChange
    }

    func start() {
        queue.async { [weak self] in
            guard let self else { return }
            guard let nwPort = NWEndpoint.Port(rawValue: self.port) else {
                self.onStateChange(false, "Invalid bridge port \(self.port).")
                return
            }

            let params = NWParameters.tcp
            params.allowLocalEndpointReuse = false
            params.requiredLocalEndpoint = NWEndpoint.hostPort(
                host: .ipv4(.loopback),
                port: nwPort
            )

            do {
                let newListener = try NWListener(using: params)
                newListener.stateUpdateHandler = { [weak self] state in
                    guard let self else { return }
                    switch state {
                    case .ready:
                        self.onStateChange(true, nil)
                    case .failed(let err):
                        self.onStateChange(false, "Bridge listener failed: \(err.localizedDescription)")
                    case .cancelled:
                        self.onStateChange(false, nil)
                    default:
                        break
                    }
                }
                newListener.newConnectionHandler = { [weak self] connection in
                    self?.handleConnection(connection)
                }
                self.listener = newListener
                newListener.start(queue: self.queue)
            } catch {
                self.onStateChange(false, "Could not start loopback bridge on 127.0.0.1:\(self.port): \(error.localizedDescription)")
            }
        }
    }

    func stop() {
        queue.async { [weak self] in
            guard let self else { return }
            self.listener?.cancel()
            self.listener = nil
            self.onStateChange(false, nil)
        }
    }

    private func handleConnection(_ connection: NWConnection) {
        connection.start(queue: queue)
        receiveHTTPRequest(on: connection, buffer: Data())
    }

    private func receiveHTTPRequest(on connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { [weak self] data, _, isComplete, error in
            guard let self else {
                connection.cancel()
                return
            }
            if error != nil {
                connection.cancel()
                return
            }

            var accumulated = buffer
            if let data, !data.isEmpty {
                accumulated.append(data)
            }

            if accumulated.count > Self.maxRequestBytes {
                Self.sendResponse(
                    on: connection,
                    status: 413,
                    reason: "Payload Too Large",
                    contentType: "application/json",
                    body: Self.errorJSON("Request body exceeds 2 MiB limit.", type: "invalid_request_error")
                )
                return
            }

            switch Self.parseHTTPRequest(from: accumulated) {
            case .complete(let request):
                switch AppleFoundationBridgeSecurity.validateRequest(
                    headers: request.headers,
                    port: self.port,
                    expectedToken: self.authToken
                ) {
                case .allowed:
                    Task {
                        let response = await Self.route(request)
                        Self.sendResponse(
                            on: connection,
                            status: response.status,
                            reason: response.reason,
                            contentType: response.contentType,
                            body: response.body
                        )
                    }
                case .forbidden(let msg):
                    Self.sendResponse(
                        on: connection,
                        status: 403,
                        reason: "Forbidden",
                        contentType: "application/json",
                        body: Self.errorJSON(msg, type: "forbidden_error")
                    )
                case .unauthorized(let msg):
                    Self.sendResponse(
                        on: connection,
                        status: 401,
                        reason: "Unauthorized",
                        contentType: "application/json",
                        body: Self.errorJSON(msg, type: "authentication_error"),
                        extraHeaders: [("WWW-Authenticate", "Bearer")]
                    )
                }
            case .incomplete:
                if isComplete {
                    connection.cancel()
                } else {
                    self.receiveHTTPRequest(on: connection, buffer: accumulated)
                }
            case .invalid(let msg):
                Self.sendResponse(
                    on: connection,
                    status: 400,
                    reason: "Bad Request",
                    contentType: "application/json",
                    body: Self.errorJSON(msg, type: "invalid_request_error")
                )
            }
        }
    }

    private static func sendResponse(
        on connection: NWConnection,
        status: Int,
        reason: String,
        contentType: String,
        body: Data,
        extraHeaders: [(String, String)] = []
    ) {
        var header = "HTTP/1.1 \(status) \(reason)\r\n"
        header += "Content-Type: \(contentType)\r\n"
        header += "Content-Length: \(body.count)\r\n"
        header += "Cache-Control: no-store\r\n"
        for (name, value) in extraHeaders {
            header += "\(name): \(value)\r\n"
        }
        header += "Connection: close\r\n"
        header += "\r\n"

        var payload = Data(header.utf8)
        payload.append(body)

        connection.send(content: payload, completion: .contentProcessed { _ in
            connection.cancel()
        })
    }

    // MARK: - HTTP Parsing

    private struct HTTPRequest: Sendable {
        let method: String
        let path: String
        let headers: [(name: String, value: String)]
        let body: Data
    }

    private struct HTTPResponse: Sendable {
        let status: Int
        let reason: String
        let contentType: String
        let body: Data
    }

    private enum ParseResult {
        case incomplete
        case complete(HTTPRequest)
        case invalid(String)
    }

    private static let headerDelimiter = Data([0x0D, 0x0A, 0x0D, 0x0A]) // \r\n\r\n

    private static func parseHTTPRequest(from data: Data) -> ParseResult {
        guard let range = data.range(of: headerDelimiter) else {
            return .incomplete
        }
        let headerData = data[..<range.lowerBound]
        guard let headerText = String(data: headerData, encoding: .utf8) else {
            return .invalid("Malformed HTTP headers.")
        }

        let lines = headerText.components(separatedBy: "\r\n")
        guard let requestLine = lines.first else {
            return .invalid("Missing HTTP request line.")
        }
        let parts = requestLine.split(separator: " ", omittingEmptySubsequences: true)
        guard parts.count >= 2 else {
            return .invalid("Invalid HTTP request line.")
        }
        let method = String(parts[0]).uppercased()
        let rawTarget = String(parts[1])
        let path = rawTarget.split(separator: "?", maxSplits: 1).first.map(String.init) ?? rawTarget

        var contentLength = 0
        var headers: [(name: String, value: String)] = []
        for line in lines.dropFirst() {
            if let colon = line.firstIndex(of: ":") {
                let name = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
                let rawValue = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
                headers.append((name: name, value: rawValue))
                if name == "content-length" {
                    contentLength = max(0, Int(rawValue) ?? 0)
                }
            }
        }

        let bodyStart = range.upperBound
        let availableBodyBytes = data.count - bodyStart
        if availableBodyBytes < contentLength {
            return .incomplete
        }

        let bodySlice = data[bodyStart ..< (bodyStart + contentLength)]
        return .complete(HTTPRequest(method: method, path: path, headers: headers, body: Data(bodySlice)))
    }

    // MARK: - Routing

    private static func route(_ request: HTTPRequest) async -> HTTPResponse {
        switch (request.method, request.path) {
        case ("GET", "/health"):
            return HTTPResponse(
                status: 200,
                reason: "OK",
                contentType: "application/json",
                body: Data("{\"status\":\"ok\"}".utf8)
            )

        case ("OPTIONS", _):
            return HTTPResponse(
                status: 204,
                reason: "No Content",
                contentType: "text/plain",
                body: Data()
            )

        case ("GET", "/v1/models"), ("GET", "/models"):
            return handleListModels()

        case ("POST", "/v1/chat/completions"), ("POST", "/chat/completions"):
            return await handleChatCompletions(body: request.body)

        default:
            return HTTPResponse(
                status: 404,
                reason: "Not Found",
                contentType: "application/json",
                body: errorJSON("Route \(request.method) \(request.path) not found.", type: "not_found_error")
            )
        }
    }

    private static func handleListModels() -> HTTPResponse {
        let availability = AppleFoundationBridge.checkOnDeviceAvailability()
        guard availability.available else {
            return HTTPResponse(
                status: 503,
                reason: "Service Unavailable",
                contentType: "application/json",
                body: errorJSON(
                    availability.reason ?? "Apple Foundation Models are unavailable on this Mac.",
                    type: "unavailable_error"
                )
            )
        }

        let payload = OpenAIModelListResponse(
            object: "list",
            data: [
                OpenAIModelDescriptor(
                    id: AppleFoundationBridge.defaultModelID,
                    object: "model",
                    ownedBy: "apple",
                    contextWindow: 4096
                )
            ]
        )
        let encoded = (try? JSONEncoder().encode(payload)) ?? Data("{\"object\":\"list\",\"data\":[]}".utf8)
        return HTTPResponse(
            status: 200,
            reason: "OK",
            contentType: "application/json",
            body: encoded
        )
    }

    private static func handleChatCompletions(body: Data) async -> HTTPResponse {
        let req: OpenAIChatCompletionRequest
        do {
            req = try JSONDecoder().decode(OpenAIChatCompletionRequest.self, from: body)
        } catch {
            return HTTPResponse(
                status: 400,
                reason: "Bad Request",
                contentType: "application/json",
                body: errorJSON("Invalid JSON chat completion request: \(error.localizedDescription)", type: "invalid_request_error")
            )
        }

        let (instructions, prompt) = buildPrompt(from: req.messages)
        guard !prompt.isEmpty else {
            return HTTPResponse(
                status: 400,
                reason: "Bad Request",
                contentType: "application/json",
                body: errorJSON("At least one non-empty message is required.", type: "invalid_request_error")
            )
        }

        let modelID = (req.model?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 }
            ?? AppleFoundationBridge.defaultModelID

        do {
            let reply = try await AppleFoundationBridge.generateCompletion(
                instructions: instructions,
                prompt: prompt
            )
            let completionID = "chatcmpl-\(UUID().uuidString.lowercased())"
            let created = Int(Date().timeIntervalSince1970)

            if req.stream == true {
                let sse = buildSSEResponse(
                    id: completionID,
                    created: created,
                    model: modelID,
                    content: reply
                )
                return HTTPResponse(
                    status: 200,
                    reason: "OK",
                    contentType: "text/event-stream; charset=utf-8",
                    body: Data(sse.utf8)
                )
            } else {
                let json = OpenAIChatCompletionResponse(
                    id: completionID,
                    object: "chat.completion",
                    created: created,
                    model: modelID,
                    choices: [
                        OpenAIChatChoice(
                            index: 0,
                            message: OpenAIChatMessagePayload(role: "assistant", content: reply),
                            finishReason: "stop"
                        )
                    ]
                )
                let encoded = (try? JSONEncoder().encode(json)) ?? Data()
                return HTTPResponse(
                    status: 200,
                    reason: "OK",
                    contentType: "application/json",
                    body: encoded
                )
            }
        } catch let err as BridgeError {
            return HTTPResponse(
                status: 503,
                reason: "Service Unavailable",
                contentType: "application/json",
                body: errorJSON(err.message, type: "unavailable_error")
            )
        } catch {
            return HTTPResponse(
                status: 500,
                reason: "Internal Server Error",
                contentType: "application/json",
                body: errorJSON("Apple Foundation Models error: \(error.localizedDescription)", type: "server_error")
            )
        }
    }

    private static func buildPrompt(from messages: [OpenAIIncomingMessage]) -> (instructions: String, prompt: String) {
        var systemParts: [String] = []
        var conversationParts: [String] = []

        for msg in messages {
            let text = msg.textContent.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !text.isEmpty else { continue }
            switch msg.role.lowercased() {
            case "system", "developer":
                systemParts.append(text)
            case "assistant":
                conversationParts.append("Assistant: \(text)")
            case "tool":
                conversationParts.append("Tool output: \(text)")
            default:
                conversationParts.append("User: \(text)")
            }
        }

        // If there is only a single user message, pass it directly without a prefix.
        let prompt: String
        if conversationParts.count == 1, conversationParts[0].hasPrefix("User: ") {
            prompt = String(conversationParts[0].dropFirst("User: ".count))
        } else {
            prompt = conversationParts.joined(separator: "\n\n")
        }
        return (systemParts.joined(separator: "\n\n"), prompt)
    }

    private static func buildSSEResponse(id: String, created: Int, model: String, content: String) -> String {
        let encoder = JSONEncoder()
        let firstChunk = OpenAIChatChunk(
            id: id,
            object: "chat.completion.chunk",
            created: created,
            model: model,
            choices: [
                OpenAIChatChunkChoice(
                    index: 0,
                    delta: OpenAIChatDelta(role: "assistant", content: content),
                    finishReason: nil
                )
            ]
        )
        let stopChunk = OpenAIChatChunk(
            id: id,
            object: "chat.completion.chunk",
            created: created,
            model: model,
            choices: [
                OpenAIChatChunkChoice(
                    index: 0,
                    delta: OpenAIChatDelta(role: nil, content: nil),
                    finishReason: "stop"
                )
            ]
        )

        var out = ""
        if let d1 = try? encoder.encode(firstChunk), let s1 = String(data: d1, encoding: .utf8) {
            out += "data: \(s1)\n\n"
        }
        if let d2 = try? encoder.encode(stopChunk), let s2 = String(data: d2, encoding: .utf8) {
            out += "data: \(s2)\n\n"
        }
        out += "data: [DONE]\n\n"
        return out
    }

    private static func errorJSON(_ message: String, type: String) -> Data {
        let payload = OpenAIErrorEnvelope(error: OpenAIErrorBody(message: message, type: type))
        return (try? JSONEncoder().encode(payload)) ?? Data("{\"error\":{\"message\":\"Bridge error\"}}".utf8)
    }
}

// MARK: - OpenAI Wire Types

private struct OpenAIModelListResponse: Encodable, Sendable {
    let object: String
    let data: [OpenAIModelDescriptor]
}

private struct OpenAIModelDescriptor: Encodable, Sendable {
    let id: String
    let object: String
    let ownedBy: String
    let contextWindow: Int

    enum CodingKeys: String, CodingKey {
        case id, object
        case ownedBy = "owned_by"
        case contextWindow = "context_window"
    }
}

private struct OpenAIChatCompletionRequest: Decodable, Sendable {
    let model: String?
    let messages: [OpenAIIncomingMessage]
    let stream: Bool?
}

private struct OpenAIIncomingMessage: Decodable, Sendable {
    let role: String
    let textContent: String

    enum CodingKeys: String, CodingKey {
        case role, content
    }

    private struct ContentPart: Decodable {
        let text: String?
    }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        role = try c.decodeIfPresent(String.self, forKey: .role) ?? "user"
        if let str = try? c.decode(String.self, forKey: .content) {
            textContent = str
        } else if let parts = try? c.decode([ContentPart].self, forKey: .content) {
            textContent = parts.compactMap(\.text).joined(separator: "\n")
        } else {
            textContent = ""
        }
    }
}

private struct OpenAIChatCompletionResponse: Encodable, Sendable {
    let id: String
    let object: String
    let created: Int
    let model: String
    let choices: [OpenAIChatChoice]
}

private struct OpenAIChatChoice: Encodable, Sendable {
    let index: Int
    let message: OpenAIChatMessagePayload
    let finishReason: String

    enum CodingKeys: String, CodingKey {
        case index, message
        case finishReason = "finish_reason"
    }
}

private struct OpenAIChatMessagePayload: Encodable, Sendable {
    let role: String
    let content: String
}

private struct OpenAIChatChunk: Encodable, Sendable {
    let id: String
    let object: String
    let created: Int
    let model: String
    let choices: [OpenAIChatChunkChoice]
}

private struct OpenAIChatChunkChoice: Encodable, Sendable {
    let index: Int
    let delta: OpenAIChatDelta
    let finishReason: String?

    enum CodingKeys: String, CodingKey {
        case index, delta
        case finishReason = "finish_reason"
    }
}

private struct OpenAIChatDelta: Encodable, Sendable {
    let role: String?
    let content: String?
}

private struct OpenAIErrorEnvelope: Encodable, Sendable {
    let error: OpenAIErrorBody
}

private struct OpenAIErrorBody: Encodable, Sendable {
    let message: String
    let type: String
}
