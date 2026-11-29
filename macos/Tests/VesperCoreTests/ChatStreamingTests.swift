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

    func testReconcileClearsCompletedTurnWhenNewUserTurnStartsAndBlocksLateDeltas() {
        let store = ChatStreamStore(throttleInterval: .zero)
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Old completed answer.", reset: true, done: true)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.isDone, true)

        let u1 = API.ChatMessage(bodyMd: "First", createdAt: "2026-11-29T01:00:00Z", id: "u1", role: .user, runId: "r1", seq: 1)
        let a1 = API.ChatMessage(bodyMd: "Old completed answer.", createdAt: "2026-11-29T01:00:05Z", id: "a1", role: .assistant, runId: "r1", seq: 2)
        let u2 = API.ChatMessage(bodyMd: "Second", createdAt: "2026-11-29T01:01:00Z", id: "u2", role: .user, runId: "r1", seq: 3)

        // Turn 1 finished in the background, and now Turn 2 is running after u2: stale Turn 1 buffer must clear.
        store.reconcile(chatId: "c1", runId: "r1", isRunning: true, messages: [u1, a1, u2])
        XCTAssertNil(store.stream(for: "c1"), "Completed Turn 1 stream must clear when a newer user turn is running")

        // A late/out-of-order delta from Turn 1 must never resurrect the cleared buffer.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: "Late tail.", reset: false, done: true)
        ))
        XCTAssertNil(store.stream(for: "c1"), "Late delta for already-completed turnId must be ignored")

        // Turn 2's own deltas still stream normally.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t2", seq: 1, delta: "Fresh Turn 2", reset: true)
        ))
        XCTAssertEqual(store.stream(for: "c1")?.display.markdown, "Fresh Turn 2")
    }

    func testReconcileClearsRunMismatchAndMatchedAssistantReplyWithoutDoneFrame() {
        let store = ChatStreamStore(throttleInterval: .zero)
        // Missing terminal done frame (e.g. dropped under backpressure) before persisted reply lands.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Persisted reply text.", reset: true, done: false)
        ))
        let u1 = API.ChatMessage(bodyMd: "Question", createdAt: "2026-11-29T01:00:00Z", id: "u1", role: .user, runId: "r1", seq: 1)
        let a1 = API.ChatMessage(bodyMd: "Persisted reply text.", createdAt: "2026-11-29T01:00:05Z", id: "a1", role: .assistant, runId: "r1", seq: 2)

        store.reconcile(chatId: "c1", runId: "r1", isRunning: true, messages: [u1, a1])
        XCTAssertNil(store.stream(for: "c1"), "Stream whose text already landed in messages.last must clear even if done frame was dropped")

        // Stream belonging to an older runId clears immediately once a new run is active on the chat.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t2", seq: 1, delta: "Old run", reset: true)
        ))
        store.reconcile(chatId: "c1", runId: "r2", isRunning: true, messages: [u1])
        XCTAssertNil(store.stream(for: "c1"), "Stream from a previous runId must clear when a different run is active")
    }

    func testNonAuthoritativeIdleReconcilePreservesLiveStreamUntilLiveStateLands() {
        let store = ChatStreamStore(throttleInterval: .zero)
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t2", seq: 1, delta: "Live in flight", reset: true, done: false)
        ))

        let u1 = API.ChatMessage(bodyMd: "Hi", createdAt: "2026-11-29T01:00:00Z", id: "u1", role: .user, runId: "r1", seq: 1)
        // Stale cached idle session on chat switch must not wipe an active unfinished stream.
        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [u1], isAuthoritative: false)
        XCTAssertEqual(store.stream(for: "c1")?.display.markdown, "Live in flight")

        // Once authoritative idle state arrives, the stream clears and blocks late frames for t2.
        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [u1], isAuthoritative: true)
        XCTAssertNil(store.stream(for: "c1"))
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t2", seq: 2, delta: " late", reset: false, done: true)
        ))
        XCTAssertNil(store.stream(for: "c1"))
    }

    func testWasStreamedSurvivesReconcileClearsOnToolResetAndNewTurn() {
        let store = ChatStreamStore(throttleInterval: .zero)
        // Opening line followed by tool reset must not mark an unstreamed final reply as streamed.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Let me check.", reset: true)
        ))
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: "", reset: true)
        ))
        let openingMsg = API.ChatMessage(bodyMd: "Let me check.", createdAt: "2026-11-29T01:00:01Z", id: "m1", role: .assistant, runId: "r1", seq: 2)
        XCTAssertFalse(store.wasStreamed(chatId: "c1", message: openingMsg))

        // Final reply streams, then turn ends and reconciles.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 3, delta: "Here is the complete final reply.", reset: true, done: true)
        ))
        let finalMsg = API.ChatMessage(bodyMd: "Here is the complete final reply.", createdAt: "2026-11-29T01:00:05Z", id: "m2", role: .assistant, runId: "r1", seq: 3)
        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [openingMsg, finalMsg], isAuthoritative: true)
        XCTAssertNil(store.stream(for: "c1"))
        XCTAssertTrue(store.wasStreamed(chatId: "c1", message: finalMsg), "wasStreamed must remain true after reconcile clears the active buffer")

        let unrelatedMsg = API.ChatMessage(bodyMd: "A completely different reply.", createdAt: "2026-11-29T01:02:00Z", id: "m3", role: .assistant, runId: "r1", seq: 4)
        XCTAssertFalse(store.wasStreamed(chatId: "c1", message: unrelatedMsg))

        // Starting a fresh turn clears the previous streamed fingerprint.
        store.beginNewTurn(chatId: "c1")
        XCTAssertFalse(store.wasStreamed(chatId: "c1", message: finalMsg))
    }
}
