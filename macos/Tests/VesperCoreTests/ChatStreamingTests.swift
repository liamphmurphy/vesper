import XCTest
@testable import VesperCore

private struct StreamCounter: Codable, Sendable, Equatable { var n: Int }

private final class ScopedStubServer: @unchecked Sendable {
    private let lock = NSLock()
    private var answers: [String: (Int, Any)] = [:]
    private var hitCounts: [String: Int] = [:]

    func answer(_ path: String, _ body: Any) {
        lock.lock(); answers[path] = (200, body); lock.unlock()
    }

    func hits(_ path: String) -> Int {
        lock.lock(); defer { lock.unlock() }
        return hitCounts[path] ?? 0
    }

    var client: APIClient {
        APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "tok") { [self] request in
            let path = request.url!.path
            lock.withLock { hitCounts[path, default: 0] += 1 }
            let (status, body) = lock.withLock { answers[path] ?? (404, ["message": "no"]) }
            let data = try JSONSerialization.data(withJSONObject: body)
            return (data, HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!)
        }
    }
}

@MainActor
final class ChatStreamingTests: XCTestCase {
    func testSSEDecodesChatDeltaAndRunEvent() {
        let deltaLine = #"data: {"type":"chat.delta","ids":["c1"],"chat_id":"c1","run_id":"r1","turn_id":"t1","seq":2,"delta":"Hello ","reset":true,"done":false}"#
        let ev = SSE.event(fromLine: deltaLine)
        XCTAssertEqual(ev?.type, "chat.delta")
        XCTAssertEqual(ev?.ids, ["c1"])
        XCTAssertEqual(ev?.chatDelta, ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: "Hello ", reset: true, done: false))

        let runLine = #"data: {"type":"run.event","ids":["r1"],"run_id":"r1","chat_id":"c1","event_type":"tool_call","at":"2026-11-29T01:00:00Z","payload":{"tool":"Read","id":"call-1"}}"#
        let rev = SSE.event(fromLine: runLine)
        XCTAssertEqual(rev?.type, "run.event")
        XCTAssertEqual(rev?.runEvent?.runId, "r1")
        XCTAssertEqual(rev?.runEvent?.eventType, "tool_call")
        XCTAssertEqual(rev?.runEvent?.payload["tool"], .string("Read"))
    }

    func testLiveUpdatesScopesChatInvalidationsAndSkipsEphemeralFrames() {
        XCTAssertTrue(LiveUpdates.invalidation(for: ServerEvent(type: "chat.delta", ids: ["c1"])).isEmpty)
        XCTAssertTrue(LiveUpdates.invalidation(for: ServerEvent(type: "run.event", ids: ["r1"])).isEmpty)

        let inv = LiveUpdates.invalidation(for: ServerEvent(type: "chat.updated", ids: ["chat-a"]))
        let chatAMessages = QueryKey(path: "/api/v1/chats/chat-a/messages", template: "/chats/{id}/messages")
        let chatBMessages = QueryKey(path: "/api/v1/chats/chat-b/messages", template: "/chats/{id}/messages")
        let chatBDetail = QueryKey(path: "/api/v1/chats/chat-b", template: "/chats/{id}")
        let chatList = QueryKey(path: "/api/v1/chats", template: "/chats")
        let dock = QueryKey(path: "/api/v1/persona-dock", template: "/persona-dock")

        XCTAssertTrue(inv.matches(chatAMessages), "Target chat messages must invalidate")
        XCTAssertFalse(inv.matches(chatBMessages), "Unrelated chat messages must NOT invalidate")
        XCTAssertFalse(inv.matches(chatBDetail), "Unrelated chat session must NOT invalidate")
        XCTAssertTrue(inv.matches(chatList), "Chat collection list must still invalidate")
        XCTAssertTrue(inv.matches(dock), "Persona dock summary must still invalidate")
    }

    func testScopedQueryStorePausesHiddenTabAndRevalidatesOnceOnFocus() async {
        let server = ScopedStubServer()
        server.answer("/api/v1/chats/chat-a/messages", ["n": 1])
        server.answer("/api/v1/chats/chat-b/messages", ["n": 10])
        let root = QueryStore(client: server.client, staleAfter: 30)

        let reqA = APIRequest<StreamCounter>(method: "GET", template: "/chats/{id}/messages", path: "/api/v1/chats/chat-a/messages", decode: .json)
        let reqB = APIRequest<StreamCounter>(method: "GET", template: "/chats/{id}/messages", path: "/api/v1/chats/chat-b/messages", decode: .json)

        let tabA = root.scoped(initiallyActive: true)
        let tabB = root.scoped(initiallyActive: true)
        tabA.observe(reqA)
        tabB.observe(reqB)
        let entryA = tabA.load(reqA)
        let entryB = tabB.load(reqB)
        while let t = entryA.task { await t.value }
        while let t = entryB.task { await t.value }
        XCTAssertEqual(server.hits("/api/v1/chats/chat-a/messages"), 1)
        XCTAssertEqual(server.hits("/api/v1/chats/chat-b/messages"), 1)

        // Hide Tab B, then broadcast broad chat invalidation (empty ids).
        tabB.setActive(false)
        server.answer("/api/v1/chats/chat-a/messages", ["n": 2])
        server.answer("/api/v1/chats/chat-b/messages", ["n": 20])
        root.handle(ServerEvent(type: "chat.updated", ids: []))
        while let t = entryA.task { await t.value }

        XCTAssertEqual(server.hits("/api/v1/chats/chat-a/messages"), 2, "Visible Tab A refetched immediately")
        XCTAssertEqual(server.hits("/api/v1/chats/chat-b/messages"), 1, "Hidden Tab B skipped background refetch")

        // Focusing Tab B revalidates once and loads the new value.
        tabB.setActive(true)
        while let t = entryB.task { await t.value }
        XCTAssertEqual(server.hits("/api/v1/chats/chat-b/messages"), 2)
        XCTAssertEqual(entryB.data, StreamCounter(n: 20))

        tabA.releaseScope()
        tabB.releaseScope()
    }

    func testStreamingMarkdownStabilizesRichAndCodeFences() {
        let partialChart = "Here is revenue:\n\n```chart\n{\"type\":\"bar\",\"title\":\"Q4"
        let chartDisplay = ChatStreamingMarkdownLogic.prepareForDisplay(partialChart)
        XCTAssertEqual(chartDisplay.markdown, "Here is revenue:")
        XCTAssertEqual(chartDisplay.pendingRichBlockKind, "chart")

        let closedChart = partialChart + "\"}\n```\nDone."
        let closedDisplay = ChatStreamingMarkdownLogic.prepareForDisplay(closedChart)
        XCTAssertEqual(closedDisplay.markdown, closedChart)
        XCTAssertNil(closedDisplay.pendingRichBlockKind)

        let partialCode = "Example:\n```swift\nlet x = 1"
        let codeDisplay = ChatStreamingMarkdownLogic.prepareForDisplay(partialCode)
        XCTAssertEqual(codeDisplay.markdown, "Example:\n```swift\nlet x = 1\n```")
        XCTAssertNil(codeDisplay.pendingRichBlockKind)
    }

    func testChatStreamStoreAccumulatesResetsAndMergesRunEvents() {
        let store = ChatStreamStore(throttleInterval: .zero)
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Checking...", reset: true)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.display.markdown, "Checking...")

        // Tool boundary reset replaces preview cleanly.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: "Answer: ", reset: true)
        ))
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 3, delta: "42", reset: false, done: true)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.display.markdown, "Answer: 42")
        XCTAssertEqual(store.stream(for: "c1")?.isDone, true)

        // Ephemeral run events merge only entries newer than persisted events.
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(runId: "r1", chatId: "c1", eventType: "tool_call", at: "2026-11-29T01:00:01Z")
        ))
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(runId: "r1", chatId: "c1", eventType: "tool_result", at: "2026-11-29T01:00:03Z")
        ))
        let persisted = [ChatRunEvent(seq: 1, type: "tool_call", at: "2026-11-29T01:00:02Z")]
        let merged = store.mergedEvents(persisted: persisted, runId: "r1")
        XCTAssertEqual(merged.count, 2)
        XCTAssertEqual(merged.last?.type, "tool_result")

        // Turn end clears both stream and ephemeral run events.
        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [])
        XCTAssertNil(store.stream(for: "c1"))
        XCTAssertTrue(store.ephemeralEvents(for: "r1").isEmpty)
    }

    func testResetClearFrameHidesStreamingBubbleImmediatelyOnToolStart() {
        // Use a non-zero throttle to ensure empty reset flushes synchronously rather than lingering.
        let store = ChatStreamStore(throttleInterval: .seconds(5))
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Let me check the logs.", reset: true)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.display.markdown, "Let me check the logs.")

        // Server emits empty reset when tool_call begins.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: "", reset: true)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.display.isEmpty, true)

        // Late out-of-order pre-reset delta must not resurrect cleared opening text.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Stale", reset: false)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.display.isEmpty, true)

        // Post-tool final reply streams cleanly.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 3, delta: "Found it.", reset: true)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.display.markdown, "Found it.")
    }

    func testMergedEventsDedupesNanosecondPushesAndNeverEchoesOpeningLineIntoNarration() {
        let store = ChatStreamStore(throttleInterval: .zero)
        let opening = "Let me scan the codebase for bottlenecks."
        // Pushed ephemeral events carry nanosecond precision slightly after Postgres microsecond timestamps.
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(
                runId: "r1",
                chatId: "c1",
                eventType: "message",
                at: "2026-11-29T03:56:55.100500999Z",
                payload: ["role": .string("assistant"), "text": .string(opening)]
            )
        ))
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(
                runId: "r1",
                chatId: "c1",
                eventType: "tool_call",
                at: "2026-11-29T03:56:55.101500999Z",
                payload: ["id": .string("call-1"), "tool": .string("run_subagents")]
            )
        ))
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(
                runId: "r1",
                chatId: "c1",
                eventType: "tool_call",
                at: "2026-11-29T03:56:56.000000Z",
                payload: ["id": .string("call-2"), "tool": .string("Read")]
            )
        ))

        let persisted = [
            ChatRunEvent(seq: 1, type: "message", at: "2026-11-29T03:56:55.100000Z", payload: ["role": .string("assistant"), "text": .string(opening)]),
            ChatRunEvent(seq: 2, type: "tool_call", at: "2026-11-29T03:56:55.101000Z", payload: ["id": .string("call-1"), "tool": .string("run_subagents")]),
        ]

        let merged = store.mergedEvents(persisted: persisted, runId: "r1")
        XCTAssertEqual(merged.count, 3, "Persisted message + call-1 must not duplicate; only unpersisted call-2 appends")

        let activity = ChatTurnActivity.fold(events: merged, since: "2026-11-29T03:56:55.000000Z")
        XCTAssertEqual(activity.openingLine, opening)
        XCTAssertNil(activity.latestNarration, "Opening line must never duplicate into latestNarration")
        XCTAssertEqual(activity.steps.count, 2)
        XCTAssertNil(activity.steps.first?.intent, "Opening line must never attach as step narration")

        // Even if an upstream harness emits the opening line twice, ChatTurnActivity still suppresses the echo.
        let echoed = persisted + [
            ChatRunEvent(seq: 3, type: "message", at: "2026-11-29T03:56:55.500000Z", payload: ["role": .string("assistant"), "text": .string(opening)]),
            ChatRunEvent(seq: 4, type: "tool_call", at: "2026-11-29T03:56:56.000000Z", payload: ["id": .string("call-2"), "tool": .string("Read")]),
        ]
        let echoedActivity = ChatTurnActivity.fold(events: echoed, since: "2026-11-29T03:56:55.000000Z")
        XCTAssertEqual(echoedActivity.openingLine, opening)
        XCTAssertNil(echoedActivity.latestNarration)
        XCTAssertTrue(echoedActivity.steps.allSatisfy { $0.intent == nil })
    }

    func testMergedEventsDefaultEventTypeDoesNotCollideOnMatchingPayloadKeyCount() {
        let store = ChatStreamStore(throttleInterval: .zero)
        // Pushed copy of persisted usage event (same content, nanosecond timestamp) + a second distinct
        // usage event with the exact same payload key count (2 keys).
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(
                runId: "r1",
                chatId: "c1",
                eventType: "usage",
                at: "2026-11-29T05:00:01.100500Z",
                payload: ["input_tokens": .int(100), "output_tokens": .int(20)]
            )
        ))
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(
                runId: "r1",
                chatId: "c1",
                eventType: "usage",
                at: "2026-11-29T05:00:02.000000Z",
                payload: ["input_tokens": .int(420), "output_tokens": .int(95)]
            )
        ))

        let persisted = [
            ChatRunEvent(
                seq: 1,
                type: "usage",
                at: "2026-11-29T05:00:01.100000Z",
                payload: ["output_tokens": .int(20), "input_tokens": .int(100)]
            ),
        ]

        let merged = store.mergedEvents(persisted: persisted, runId: "r1")
        XCTAssertEqual(merged.count, 2, "Identical pushed usage event should dedupe while distinct same-arity usage event must survive")
        XCTAssertEqual(merged.last?.payload["input_tokens"], .int(420))
    }
}
