import Foundation
import XCTest
@testable import VesperCore

@MainActor
final class EventStreamTests: XCTestCase {
    func testEventStreamFiresDisconnectAndReconnectAfterTransientDrop() async throws {
        final class AttemptBox: @unchecked Sendable {
            private let lock = NSLock()
            private var attempts = 0
            private var continuations: [AsyncThrowingStream<String, Error>.Continuation] = []

            func nextAttempt() -> Int {
                lock.withLock {
                    attempts += 1
                    return attempts
                }
            }

            func hold(_ c: AsyncThrowingStream<String, Error>.Continuation) {
                lock.withLock { continuations.append(c) }
            }

            func finishAll() {
                let all = lock.withLock {
                    let copy = continuations
                    continuations.removeAll()
                    return copy
                }
                for c in all { c.finish() }
            }
        }

        let box = AttemptBox()
        let stream = EventStream(reconnectDelay: .milliseconds(20)) { _ in
            let attempt = box.nextAttempt()
            return AsyncThrowingStream { continuation in
                if attempt == 1 {
                    continuation.yield(#"data: {"type":"chat.updated","ids":["c1"]}"#)
                    continuation.finish(throwing: URLError(.networkConnectionLost))
                } else {
                    continuation.yield(#"data: {"type":"run.updated","ids":["r1"]}"#)
                    box.hold(continuation)
                }
            }
        }

        var receivedTypes: [String] = []
        var disconnectErrors: [Error?] = []
        var reconnectCount = 0

        stream.onEvent = { type in
            receivedTypes.append(type)
        }
        stream.onDisconnect = { error in
            disconnectErrors.append(error)
        }
        stream.onReconnect = {
            reconnectCount += 1
        }

        let client = APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "tok")
        stream.start(client: client)

        for _ in 0..<50 {
            if reconnectCount >= 1 && receivedTypes.count >= 2 { break }
            try await Task.sleep(for: .milliseconds(10))
        }

        XCTAssertEqual(receivedTypes, ["chat.updated", "run.updated"])
        XCTAssertEqual(disconnectErrors.count, 1)
        XCTAssertNotNil(disconnectErrors.first ?? nil)
        XCTAssertEqual(reconnectCount, 1)

        // Stopping explicitly cancels the stream and must not fire an extra disconnect.
        stream.stop()
        box.finishAll()
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(disconnectErrors.count, 1)
    }

    func testEventStreamDefaultConnectorOwnsAndInvalidatesSingleSession() {
        let stream = EventStream(reconnectDelay: .seconds(60))
        XCTAssertNil(stream.activeOwnedSession)

        let client = APIClient(baseURL: URL(string: "http://127.0.0.1:1")!, sessionToken: "tok")
        stream.start(client: client)
        let session = stream.activeOwnedSession
        XCTAssertNotNil(session)

        stream.stop()
        XCTAssertNil(stream.activeOwnedSession)

        XCTAssertTrue(SSE.sharedDefaultSession === SSE.sharedDefaultSession)
    }
}
