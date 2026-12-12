import Foundation
import VesperClient
import XCTest
@testable import VesperCore

final class VesperStoreTests: XCTestCase {
    @MainActor
    func testServerProfileCrudValidationAndFailoverOrdering() throws {
        let store = VesperStore(inMemoryNamespace: "profiles-test")

        let embedded = crProfileEmbeddedDefault(baseUrl: "http://127.0.0.1:8443")
        try store.upsertProfile(embedded, setActive: true)
        XCTAssertEqual(store.profiles.count, 1)
        XCTAssertEqual(store.activeProfile?.id, "embedded-local")

        let companion = crProfilePairedCompanion(
            deviceId: "dev-99",
            deviceName: "iPhone",
            hostName: "Studio-Mac",
            port: 8443,
            tlsPinSha256: String(repeating: "a", count: 64),
            lanHosts: ["192.168.1.42"],
            tailscaleHosts: ["studio.tailnet.ts.net", "100.64.0.10"],
            bonjourService: "_vesper._tcp"
        )
        try store.upsertProfile(companion, setActive: true)
        XCTAssertEqual(store.profiles.count, 2)
        XCTAssertEqual(store.activeProfile?.id, "companion-dev-99")

        // Bonjour LAN host takes top priority over saved LAN host, then Tailscale.
        store.setBonjourLANHosts(["192.168.1.77"])
        let candidates = store.candidateEndpoints()
        XCTAssertEqual(
            candidates.map(\.url),
            [
                "https://192.168.1.77:8443",
                "https://192.168.1.42:8443",
                "https://studio.tailnet.ts.net:8443",
                "https://100.64.0.10:8443",
            ]
        )
        XCTAssertEqual(candidates.map(\.transport), [.lan, .lan, .tailscale, .tailscale])

        // Non-loopback NoAuth profile must be rejected by Rust validation.
        let badRemote = crProfileRemote(
            id: "bad-remote",
            name: "Bad",
            url: "https://example.com",
            authMode: .noAuth,
            contributeLocalRunner: false,
            runnerAcOnly: true
        )
        XCTAssertThrowsError(try store.upsertProfile(badRemote, setActive: false))

        // Switch back to embedded profile and remove companion.
        let selected = try store.selectProfile(id: "embedded-local")
        XCTAssertEqual(selected.kind, .embeddedMac)
        XCTAssertTrue(try store.removeProfile(id: "companion-dev-99"))
        XCTAssertEqual(store.profiles.count, 1)
    }

    @MainActor
    func testHandleServerEventAppliesDeltaOnceAndInvalidatesSharedQueryStore() {
        let store = VesperStore(inMemoryNamespace: "sse-test")
        let initialTick = store.invalidationTick

        let deltaEvent = ServerEvent(
            type: "chat.delta",
            chatDelta: ChatDeltaPayload(
                chatId: "chat-1",
                runId: "run-1",
                turnId: "turn-1",
                seq: 1,
                delta: "Hello, Night City!",
                reset: false,
                done: false
            )
        )
        let outcome = store.handleServerEvent(deltaEvent)
        XCTAssertGreaterThan(outcome.invalidationTick, initialTick)
        XCTAssertEqual(store.invalidationTick, outcome.invalidationTick)

        // Ensure delta was applied exactly once (not duplicated by double-handling).
        let stream = store.chatStreamStore.stream(for: "chat-1")
        XCTAssertEqual(stream?.rawText, "Hello, Night City!")

        // Apply a second delta and verify exact concatenation.
        let deltaEvent2 = ServerEvent(
            type: "chat.delta",
            chatDelta: ChatDeltaPayload(
                chatId: "chat-1",
                runId: "run-1",
                turnId: "turn-1",
                seq: 2,
                delta: " Ready?",
                reset: false,
                done: true
            )
        )
        store.handleServerEvent(deltaEvent2)
        XCTAssertEqual(store.chatStreamStore.stream(for: "chat-1")?.rawText, "Hello, Night City! Ready?")
        XCTAssertEqual(store.chatStreamStore.stream(for: "chat-1")?.isDone, true)
    }

    @MainActor
    func testRustPlannedOfflineReplayRewritesLocalIdsAndHitsExpectedPaths() async throws {
        final class RecordedRequests: @unchecked Sendable {
            private let lock = NSLock()
            private var items: [(method: String, path: String, body: String?)] = []
            func append(method: String, path: String, body: String?) {
                lock.lock(); defer { lock.unlock() }
                items.append((method, path, body))
            }
            func snapshot() -> [(method: String, path: String, body: String?)] {
                lock.lock(); defer { lock.unlock() }
                return items
            }
        }

        let recorded = RecordedRequests()
        let client = APIClient(
            baseURL: URL(string: "http://127.0.0.1:8080")!,
            auth: .bearer("tok-test"),
            transport: { req in
                let method = req.httpMethod ?? "GET"
                let path = req.url?.path ?? ""
                let bodyStr = req.httpBody.flatMap { String(data: $0, encoding: .utf8) }
                recorded.append(method: method, path: path, body: bodyStr)

                let responseBody: Data
                if method == "POST" && path == "/api/v1/calendar/events" {
                    responseBody = Data(#"{"event":{"id":"srv-ev-42"}}"#.utf8)
                } else if method == "POST" && path == "/api/v1/calendar/places" {
                    responseBody = Data(#"{"place":{"id":"srv-place-7"}}"#.utf8)
                } else {
                    responseBody = Data("{}".utf8)
                }
                let http = HTTPURLResponse(
                    url: req.url!,
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: ["Content-Type": "application/json"]
                )!
                return (responseBody, http)
            }
        )

        let store = VesperStore(inMemoryNamespace: "offline-replay-test")
        store.offlineQueue.enqueueQuickCapture(text: "Quick title\nLine 2")
        store.offlineQueue.enqueueCreateCalendarEvent(
            CreateCalendarEventBody(
                title: "Standup",
                startAt: "2026-12-12T09:00:00Z",
                endAt: "2026-12-12T09:30:00Z"
            ),
            localId: "local-ev-1"
        )
        store.offlineQueue.enqueueUpsertSavedPlace(
            UpsertSavedPlaceBody(
                id: "local-place-1",
                label: "Lizzie's Bar",
                kind: "favorite",
                lat: 37.77,
                lng: -122.41
            ),
            localId: "local-place-1"
        )
        XCTAssertEqual(store.offlineQueue.pendingCount, 3)

        let flushed = await store.offlineQueue.flush(using: client)
        XCTAssertEqual(flushed, 3)
        XCTAssertEqual(store.offlineQueue.pendingCount, 0)

        let calls = recorded.snapshot()
        XCTAssertEqual(calls.map(\.method), ["POST", "POST", "POST"])
        XCTAssertEqual(
            calls.map(\.path),
            [
                "/api/v1/knowledge/capture",
                "/api/v1/calendar/events",
                "/api/v1/calendar/places",
            ]
        )
        // Verify QuickCapture used {title, body_md} and UpsertSavedPlace stripped local-* id.
        let captureBody = try XCTUnwrap(calls[0].body?.data(using: .utf8))
        let captureJSON = try XCTUnwrap(JSONSerialization.jsonObject(with: captureBody) as? [String: Any])
        XCTAssertEqual(captureJSON["title"] as? String, "Quick title")
        XCTAssertEqual(captureJSON["body_md"] as? String, "Line 2")

        let placeBody = try XCTUnwrap(calls[2].body?.data(using: .utf8))
        let placeJSON = try XCTUnwrap(JSONSerialization.jsonObject(with: placeBody) as? [String: Any])
        XCTAssertNil(placeJSON["id"])
        XCTAssertEqual(placeJSON["label"] as? String, "Lizzie's Bar")
    }
}
