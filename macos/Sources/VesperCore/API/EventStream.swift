import Foundation
import VesperClient

/// Yields the lines of an event-stream response. Tests inject a stub.
public typealias SSEConnector = @Sendable (URLRequest) async throws -> AsyncThrowingStream<String, Error>

public enum SSE {
    /// The event type of one stream line: Vesper sends `data: {"type":"run.updated",…}`. Nil for
    /// comments, other fields and malformed frames.
    public static func eventType(fromLine line: String) -> String? {
        seParseSseEventType(line: line)
    }

    /// The whole hint of one stream line: its type, ids, and optional ephemeral streaming payload.
    public static func event(fromLine line: String) -> ServerEvent? {
        seParseSseLine(line: line).map(serverEvent(from:))
    }

    static func serverEvent(from raw: SeServerEvent) -> ServerEvent {
        let chatDelta = raw.chatDelta.map { d in
            ChatDeltaPayload(
                chatId: d.chatId,
                runId: d.runId,
                turnId: d.turnId,
                seq: Int(d.seq),
                delta: d.delta,
                reset: d.reset,
                done: d.done
            )
        }
        let runEvent = raw.runEvent.map { r in
            let decodedPayload: [String: JSONValue]
            if r.payloadJson != "{}",
               let data = r.payloadJson.data(using: .utf8),
               let parsed = try? JSONDecoder().decode([String: JSONValue].self, from: data) {
                decodedPayload = parsed
            } else {
                decodedPayload = [:]
            }
            return RunEventPushPayload(
                runId: r.runId,
                chatId: r.chatId,
                eventType: r.eventType,
                at: r.at,
                payload: decodedPayload
            )
        }
        return ServerEvent(type: raw.eventType, ids: raw.ids, chatDelta: chatDelta, runEvent: runEvent)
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
        let baseDelayMs = Self.durationToMillis(reconnectDelay)
        let policy = SeReconnectPolicy(baseDelayMs: baseDelayMs, maxDelayMs: baseDelayMs, jitterPct: 0)
        task = Task { [weak self] in
            var reconnectState = seReconnectStateNew()
            var attemptSeed: UInt64 = 0
            while !Task.isCancelled {
                guard self != nil else { return }
                do {
                    guard let url = URL(string: "/events", relativeTo: client.baseURL)?.absoluteURL else { return }
                    var request = URLRequest(url: url, timeoutInterval: 3600)
                    request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                    if let lastId = reconnectState.lastEventId, !lastId.isEmpty {
                        request.setValue(lastId, forHTTPHeaderField: "Last-Event-ID")
                    }
                    client.authorize(&request)
                    let lines = try await activeConnector(request)
                    if Task.isCancelled { return }
                    let connectOutcome = seReconnectOnConnected(state: reconnectState)
                    reconnectState = connectOutcome.state
                    if connectOutcome.shouldFireReconnect {
                        self?.onReconnect?()
                    }
                    var parserState = seSseParserNew()
                    for try await line in lines {
                        if Task.isCancelled { return }
                        let step = seSseParserPushLine(state: parserState, line: line)
                        parserState = step.state
                        if let lastId = parserState.lastEventId {
                            reconnectState.lastEventId = lastId
                        }
                        if let retryMs = parserState.retryMs {
                            reconnectState.serverRetryMs = retryMs
                        }
                        if let rawEvent = step.event {
                            let event = SSE.serverEvent(from: rawEvent)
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
                attemptSeed &+= 1
                let disconnectOutcome = seReconnectOnDisconnected(
                    state: reconnectState,
                    policy: policy,
                    jitterSeed: attemptSeed
                )
                reconnectState = disconnectOutcome.state
                try? await Task.sleep(for: .milliseconds(Int64(disconnectOutcome.delayMs)))
            }
        }
    }

    public func stop() {
        task?.cancel()
        task = nil
        ownedSession?.invalidateAndCancel()
        ownedSession = nil
    }

    private static func durationToMillis(_ duration: Duration) -> UInt64 {
        let (seconds, attoseconds) = duration.components
        let total = seconds * 1_000 + attoseconds / 1_000_000_000_000_000
        return total > 0 ? UInt64(total) : 0
    }
}
