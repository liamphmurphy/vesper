import Foundation

/// Yields the lines of an event-stream response. Tests inject a stub.
public typealias SSEConnector = @Sendable (URLRequest) async throws -> AsyncThrowingStream<String, Error>

public enum SSE {
    /// The event type of one stream line: Vesper sends `data: {"type":"run.updated",…}`. Nil for
    /// comments, other fields and malformed frames.
    public static func eventType(fromLine line: String) -> String? {
        event(fromLine: line)?.type
    }

    /// The whole hint of one stream line: its type, ids, and optional ephemeral streaming payload.
    public static func event(fromLine line: String) -> ServerEvent? {
        guard line.hasPrefix("data:") else { return nil }
        let raw = line.dropFirst(5).trimmingCharacters(in: .whitespaces)
        guard !raw.isEmpty, let data = raw.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let type = object["type"] as? String
        else { return nil }
        let ids = (object["ids"] as? [Any])?.compactMap { $0 as? String } ?? []

        if type == "chat.delta", let chatId = object["chat_id"] as? String, !chatId.isEmpty {
            let payload = ChatDeltaPayload(
                chatId: chatId,
                runId: object["run_id"] as? String ?? "",
                turnId: object["turn_id"] as? String ?? "",
                seq: object["seq"] as? Int ?? 0,
                delta: object["delta"] as? String ?? "",
                reset: object["reset"] as? Bool ?? false,
                done: object["done"] as? Bool ?? false
            )
            return ServerEvent(type: type, ids: ids, chatDelta: payload)
        }

        if type == "run.event",
           let runId = object["run_id"] as? String, !runId.isEmpty,
           let eventType = object["event_type"] as? String, !eventType.isEmpty {
            let at = object["at"] as? String ?? ""
            let chatId = (object["chat_id"] as? String).flatMap { $0.isEmpty ? nil : $0 }
            var decodedPayload: [String: JSONValue] = [:]
            if let rawPayload = object["payload"],
               JSONSerialization.isValidJSONObject(rawPayload),
               let payloadData = try? JSONSerialization.data(withJSONObject: rawPayload),
               let parsed = try? JSONDecoder().decode([String: JSONValue].self, from: payloadData) {
                decodedPayload = parsed
            }
            let payload = RunEventPushPayload(
                runId: runId,
                chatId: chatId,
                eventType: eventType,
                at: at,
                payload: decodedPayload
            )
            return ServerEvent(type: type, ids: ids, runEvent: payload)
        }

        return ServerEvent(type: type, ids: ids)
    }

    /// Builds an `SSEConnector` backed by a custom `URLSession` (e.g. a TLS-pinned companion session).
    public static func urlSessionConnector(session: URLSession) -> SSEConnector {
        { request in
            let (bytes, response) = try await session.bytes(for: request)
            guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
                throw URLError(.badServerResponse)
            }
            return AsyncThrowingStream { continuation in
                let task = Task {
                    do {
                        for try await line in bytes.lines { continuation.yield(line) }
                        continuation.finish()
                    } catch {
                        continuation.finish(throwing: error)
                    }
                }
                continuation.onTermination = { _ in task.cancel() }
            }
        }
    }

    static func makeDefaultSession() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        config.timeoutIntervalForResource = 24 * 3600
        return URLSession(configuration: config)
    }

    static let sharedDefaultSession: URLSession = makeDefaultSession()

    static let urlSessionConnector: SSEConnector = urlSessionConnector(session: sharedDefaultSession)
}

/// Server-sent events from GET /events. One stream for the app: `onEvent` gets every event type
/// (feed it to the InboxMonitor and RunMonitor) and `onServerEvent` the whole hint, ids included
/// (feed it to the QueryStore). Reconnects 5 s after the stream ends or fails.
@MainActor
public final class EventStream {
    public var onEvent: ((String) -> Void)?
    public var onServerEvent: ((ServerEvent) -> Void)?
    public var onReconnect: (() -> Void)?
    public var onDisconnect: ((Error?) -> Void)?

    private let customConnector: SSEConnector?
    private let reconnectDelay: Duration
    nonisolated(unsafe) private var ownedSession: URLSession?
    nonisolated(unsafe) private var task: Task<Void, Never>?

    public init(reconnectDelay: Duration = .seconds(5), connector: SSEConnector? = nil) {
        self.customConnector = connector
        self.reconnectDelay = reconnectDelay
    }

    deinit {
        task?.cancel()
        ownedSession?.invalidateAndCancel()
    }

    public var isRunning: Bool { task != nil }
    var activeOwnedSession: URLSession? { ownedSession }

    public func start(client: APIClient) {
        stop()
        let activeConnector: SSEConnector
        if let customConnector {
            activeConnector = customConnector
        } else {
            let session = SSE.makeDefaultSession()
            ownedSession = session
            activeConnector = SSE.urlSessionConnector(session: session)
        }
        let delay = reconnectDelay
        task = Task { [weak self] in
            var hadConnected = false
            while !Task.isCancelled {
                guard self != nil else { return }
                do {
                    guard let url = URL(string: "/events", relativeTo: client.baseURL)?.absoluteURL else { return }
                    var request = URLRequest(url: url, timeoutInterval: 3600)
                    request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                    client.authorize(&request)
                    let lines = try await activeConnector(request)
                    if Task.isCancelled { return }
                    if hadConnected {
                        self?.onReconnect?()
                    }
                    hadConnected = true
                    for try await line in lines {
                        if Task.isCancelled { return }
                        if let event = SSE.event(fromLine: line) {
                            self?.onEvent?(event.type)
                            self?.onServerEvent?(event)
                        }
                    }
                    if Task.isCancelled { return }
                    self?.onDisconnect?(nil)
                } catch {
                    if Task.isCancelled { return }
                    self?.onDisconnect?(error)
                }
                if Task.isCancelled { return }
                try? await Task.sleep(for: delay)
            }
        }
    }

    public func stop() {
        task?.cancel()
        task = nil
        ownedSession?.invalidateAndCancel()
        ownedSession = nil
    }
}
