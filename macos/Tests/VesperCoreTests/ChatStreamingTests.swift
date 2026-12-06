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

    func testStreamingMarkdownHoldsPartialRichFenceOpenersWithoutFlashingCodeBlocks() {
        for partialOpener in [
            "Here is the chart:\n\n`",
            "Here is the chart:\n\n``",
            "Here is the chart:\n\n```",
            "Here is the chart:\n\n```c",
            "Here is the chart:\n\n```ch",
            "Here is the chart:\n\n```mer",
            "Here is the chart:\n\n```data-",
        ] {
            let display = ChatStreamingMarkdownLogic.prepareForDisplay(partialOpener)
            XCTAssertEqual(
                display.markdown,
                "Here is the chart:",
                "Partial fence opener '\(partialOpener)' must not flash backticks or an empty code card"
            )
            XCTAssertNil(display.pendingRichBlockKind)
        }

        // Complete rich tag even before trailing newline should enter pending state immediately.
        let completeTagNoNewline = ChatStreamingMarkdownLogic.prepareForDisplay("Here is the chart:\n\n```chart")
        XCTAssertEqual(completeTagNoNewline.markdown, "Here is the chart:")
        XCTAssertEqual(completeTagNoNewline.pendingRichBlockKind, "chart")

        // Inline backtick mid-sentence must NOT be stripped.
        let inlineCode = ChatStreamingMarkdownLogic.prepareForDisplay("Check `ChatStreamStore")
        XCTAssertEqual(inlineCode.markdown, "Check `ChatStreamStore")
        XCTAssertNil(inlineCode.pendingRichBlockKind)
    }

    func testStreamingMarkdownExtractsPendingMetadataAndChipsIncrementally() {
        let partialChart = """
        Breakdown:

        ```chart
        {
          "type": "bar",
          "title": "Q4 \\"Net\\" Revenue",
          "categories": ["Oct", "Nov"],
          "series": [{"name": "ARR", "values": [12, 15
        """
        let chartDisplay = ChatStreamingMarkdownLogic.prepareForDisplay(partialChart)
        XCTAssertEqual(chartDisplay.markdown, "Breakdown:")
        guard let pendingChart = chartDisplay.pendingRichBlock else {
            return XCTFail("Expected pendingRichBlock for streaming chart")
        }
        XCTAssertEqual(pendingChart.kind, "chart")
        XCTAssertEqual(pendingChart.title, "Q4 \"Net\" Revenue")
        XCTAssertEqual(pendingChart.subtype, "bar")
        XCTAssertGreaterThan(pendingChart.byteCount, 50)
        XCTAssertEqual(pendingChart.lineCount, 5)
        XCTAssertTrue(pendingChart.rawBody.contains("\"type\": \"bar\""))
        XCTAssertTrue(pendingChart.chips.contains { $0.id == "type" && $0.label == "type: bar" && $0.isParsed })
        XCTAssertTrue(pendingChart.chips.contains { $0.id == "title" && $0.isParsed })
        XCTAssertTrue(pendingChart.chips.contains { $0.id == "data" && $0.isParsed })
        XCTAssertTrue(pendingChart.chips.contains { $0.id == "series" && $0.isParsed })

        // Unclosed JSON title string must wait for its closing quote rather than showing gibberish.
        let partialTitle = "Intro:\n```chart\n{\"title\":\"Halfway"
        let partialTitleDisplay = ChatStreamingMarkdownLogic.prepareForDisplay(partialTitle)
        XCTAssertNil(partialTitleDisplay.pendingRichBlock?.title)

        // Graph live node & edge counters.
        let partialGraph = """
        Pipeline:
        ```graph
        {"title":"Sync Flow","nodes":[{"id":"a"},{"id":"b"},{"id":"c"}],"edges":[{"from":"a","to":"b"
        """
        let graphDisplay = ChatStreamingMarkdownLogic.prepareForDisplay(partialGraph)
        XCTAssertEqual(graphDisplay.pendingRichBlock?.title, "Sync Flow")
        XCTAssertTrue(graphDisplay.pendingRichBlock?.chips.contains { $0.id == "nodes" && $0.label == "nodes (3)" && $0.isParsed } == true)
        XCTAssertTrue(graphDisplay.pendingRichBlock?.chips.contains { $0.id == "edges" && $0.label == "edges (1)" && $0.isParsed } == true)

        // Mermaid diagram header + %% title comment.
        let partialMermaid = """
        Diagram:
        ```mermaid
        flowchart LR
          %% title: Token Pipeline
          A[SSE] --> B[Pacer]
        """
        let mermaidDisplay = ChatStreamingMarkdownLogic.prepareForDisplay(partialMermaid)
        XCTAssertEqual(mermaidDisplay.pendingRichBlock?.title, "Token Pipeline")
        XCTAssertEqual(mermaidDisplay.pendingRichBlock?.subtype, "flowchart")
        XCTAssertTrue(mermaidDisplay.pendingRichBlock?.chips.contains { $0.id == "edges" && $0.isParsed } == true)
    }

    func testStreamingMarkdownCoversAllRichFenceAliases() {
        let aliases = [
            "data-table", "waterfall", "html-app", "mockup", "math",
            "base", "sheet-range", "sheet-chart",
        ]
        for alias in aliases {
            let raw = "Summary:\n\n```\(alias)\n{\"title\":\"Test\""
            let display = ChatStreamingMarkdownLogic.prepareForDisplay(raw)
            XCTAssertEqual(display.markdown, "Summary:", "Alias '\(alias)' should suppress raw payload while streaming")
            XCTAssertEqual(display.pendingRichBlockKind, alias)
        }
    }

    func testStreamingCharacterByCharacterNeverFlashesRawRichBlockSyntax() {
        let full = "Look at this:\n\n```chart\n{\"type\":\"bar\",\"title\":\"Q4\",\"categories\":[\"A\"],\"series\":[{\"name\":\"S\",\"values\":[1]}]}\n```\nAll done."
        var prefix = ""
        var sawPending = false
        var sawRenderedChartMidStream = false
        for ch in full {
            prefix.append(ch)
            let isClosed = prefix.hasSuffix("\n```") || prefix.contains("\n```\n")
            let display = ChatStreamingMarkdownLogic.prepareForDisplay(prefix)
            if !isClosed {
                if display.pendingRichBlockKind == "chart" {
                    sawPending = true
                }
                XCTAssertFalse(
                    display.markdown.contains("```"),
                    "Must never flash raw backticks before rich block closes (at prefix: \(prefix))"
                )
                XCTAssertFalse(
                    display.markdown.contains("{\"type\""),
                    "Must never leak raw JSON before rich block closes (at prefix: \(prefix))"
                )
            } else {
                XCTAssertNil(display.pendingRichBlock)
                let segments = ChatTranscriptLogic.parseSegments(display.markdown)
                if segments.contains(where: { if case .chart = $0 { return true }; return false }) {
                    sawRenderedChartMidStream = true
                }
            }
        }
        XCTAssertTrue(sawPending, "Should enter pending rich block state while streaming chart payload")
        XCTAssertTrue(sawRenderedChartMidStream, "Closed chart block should parse into a native .chart segment immediately mid-stream")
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

    // Regression test for the turn-end vanish-and-reappear bugs:
    // 1) `chat.delta(done: true)` arrives before `finishChatTurn` commits the reply while
    //    `messages.last` is still the triggering user message -> stream must NOT clear early.
    // 2) `API.getChat` flips `isRunning = false` before `API.listChatMessages` finishes
    //    (`messagesAuthoritative == false`) -> stream & ephemeral events must stay held until
    //    the persisted reply lands, then clear immediately on the exact frame it arrives.
    func testTurnEndRaceHoldsLiveStreamUntilPersistedReplyLands() {
        let store = ChatStreamStore(throttleInterval: .zero)
        let u1 = API.ChatMessage(bodyMd: "Fix the streaming glitch", createdAt: "2026-12-05T17:00:00Z", id: "u1", role: .user, runId: "r1", seq: 1)

        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Done!", reset: true, done: false)
        ))
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: "\n```followups\n- Next | detail | send\n```", reset: false, done: true)
        ))
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(runId: "r1", chatId: "c1", eventType: "tool_call", at: "2026-12-05T17:00:01Z")
        ))
        XCTAssertEqual(store.stream(for: "c1")?.hasAnyText, true)
        XCTAssertEqual(store.stream(for: "c1")?.isDone, true)

        // 1. Runner closed streamer (done=true) while finishChatTurn is still running and messages.last is still u1.
        store.reconcile(chatId: "c1", runId: "r1", isRunning: true, messages: [u1], isAuthoritative: true, messagesAuthoritative: true)
        XCTAssertNotNil(store.stream(for: "c1"), "Done stream must NOT be wiped while still waiting for its reply after triggering user message")
        XCTAssertFalse(store.isSuperseded(chatId: "c1", runId: "r1", messages: [u1]))

        // 2. API.getChat returned state=idle before API.listChatMessages finished refetching.
        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [u1], isAuthoritative: true, messagesAuthoritative: false)
        XCTAssertNotNil(store.stream(for: "c1"), "Stream must stay mounted during getChat-before-listChatMessages handoff race")
        XCTAssertFalse(store.ephemeralEvents(for: "r1").isEmpty, "Ephemeral run events must stay available while settling")
        XCTAssertTrue(ChatStreamStore.shouldKeepLiveTurnMounted(
            isRunning: false,
            wasShowingLiveTurn: true,
            hasActiveStream: true,
            streamSuperseded: false,
            messagesAuthoritative: false
        ))

        // 3. API.listChatMessages delivers the persisted short reply (with server-stripped followups).
        let a1 = API.ChatMessage(bodyMd: "Done!", createdAt: "2026-12-05T17:00:05Z", id: "a1", role: .assistant, runId: "r1", seq: 2)
        XCTAssertTrue(store.isSuperseded(chatId: "c1", runId: "r1", messages: [u1, a1]), "Short reply with stripped followups must match synchronously")
        XCTAssertFalse(ChatStreamStore.shouldKeepLiveTurnMounted(
            isRunning: false,
            wasShowingLiveTurn: true,
            hasActiveStream: true,
            streamSuperseded: true,
            messagesAuthoritative: false
        ), "Must unmount live turn on the exact frame persisted reply lands (no duplicate frame)")

        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [u1, a1], isAuthoritative: true, messagesAuthoritative: true)
        XCTAssertNil(store.stream(for: "c1"))
        XCTAssertTrue(store.ephemeralEvents(for: "r1").isEmpty)
        XCTAssertTrue(store.wasStreamed(chatId: "c1", message: a1))
    }

    func testStoppedTurnClearsOnceMessagesBecomeAuthoritative() {
        let store = ChatStreamStore(throttleInterval: .zero)
        let u1 = API.ChatMessage(bodyMd: "Question", createdAt: "2026-12-05T17:00:00Z", id: "u1", role: .user, runId: "r1", seq: 1)
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Halfway", reset: true, done: false)
        ))

        // Held while messages refetching
        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [u1], isAuthoritative: true, messagesAuthoritative: false)
        XCTAssertNotNil(store.stream(for: "c1"))

        // Cleared once messages refetch confirms no reply landed (stopped/cancelled turn)
        store.reconcile(chatId: "c1", runId: "r1", isRunning: false, messages: [u1], isAuthoritative: true, messagesAuthoritative: true)
        XCTAssertNil(store.stream(for: "c1"))
        XCTAssertFalse(ChatStreamStore.shouldKeepLiveTurnMounted(
            isRunning: false,
            wasShowingLiveTurn: true,
            hasActiveStream: false,
            streamSuperseded: true,
            messagesAuthoritative: true
        ))
    }

    func testChatStreamingPacerSmoothsBurstsOnWordBoundariesAndSpeedsUpOnBacklog() {
        var pacer = ChatStreamingPacer()
        let burst = "Adaptive pacing turns jagged forty millisecond server chunks into a calm continuous flow without making fast models feel sluggish or delayed."

        let seeded = pacer.sync(target: burst, isDone: false, segmentGeneration: 1, snapImmediately: false)
        XCTAssertTrue(seeded)
        XCTAssertFalse(pacer.revealedText.isEmpty, "First chunk should seed immediately for instant TTFT")
        XCTAssertLessThan(pacer.revealedText.count, burst.count, "Large burst should pace over multiple frames instead of snapping all at once")
        XCTAssertTrue(pacer.revealedText.hasSuffix(" "), "Initial seed should snap to a word boundary")
        XCTAssertTrue(pacer.hasPendingText)

        var frames = 0
        var lastLen = pacer.revealedText.count
        while pacer.hasPendingText && frames < 30 {
            frames += 1
            if pacer.advance(dt: 0.025) {
                XCTAssertGreaterThan(pacer.revealedText.count, lastLen)
                if pacer.hasPendingText {
                    let lastChar = pacer.revealedText.last!
                    XCTAssertTrue(lastChar.isWhitespace || lastChar.isNewline, "Mid-stream reveal '\(pacer.revealedText)' should land on word boundary")
                }
                lastLen = pacer.revealedText.count
            }
        }
        XCTAssertFalse(pacer.hasPendingText, "Queue-adaptive catch-up should drain a 140-char burst well under 750ms")
        XCTAssertEqual(pacer.revealedText, burst)
        XCTAssertGreaterThan(frames, 2, "Burst should glide across multiple frames rather than popping in one step")

        // Reduce Motion / mid-stream join snaps immediately.
        var snapped = ChatStreamingPacer()
        snapped.sync(target: burst, isDone: false, segmentGeneration: 1, snapImmediately: true)
        XCTAssertEqual(snapped.revealedText, burst)
        XCTAssertFalse(snapped.hasPendingText)

        // Segment reset clears revealed text cleanly.
        let resetChanged = pacer.sync(target: "", isDone: false, segmentGeneration: 2, snapImmediately: false)
        XCTAssertTrue(resetChanged)
        XCTAssertEqual(pacer.revealedText, "")
        XCTAssertFalse(pacer.hasPendingText)
    }

    func testChatStreamingPacerSnapsMarkdownFenceLinesCleanly() {
        var pacer = ChatStreamingPacer()
        let markdown = """
        Revenue summary:

        ```chart
        {"type":"bar","title":"Q4 Revenue","categories":["Oct","Nov","Dec"],"series":[{"name":"ARR","values":[12,15,19]}]}
        ```
        All set.
        """
        pacer.sync(target: markdown, isDone: false, segmentGeneration: 1, snapImmediately: false)

        var sawPendingChart = false
        var steps = 0
        while pacer.hasPendingText && steps < 60 {
            let display = ChatStreamingMarkdownLogic.prepareForDisplay(pacer.revealedText)
            if display.pendingRichBlockKind == "chart" {
                sawPendingChart = true
            }
            let hasClosedFence = pacer.revealedText.contains("\n```\n")
            if !hasClosedFence {
                XCTAssertFalse(display.markdown.contains("```"), "Unclosed rich fence opener must never flash raw backticks in display markdown: \(display.markdown)")
            }
            _ = pacer.advance(dt: 0.025)
            steps += 1
        }
        XCTAssertTrue(sawPendingChart, "Rich fence should transition cleanly into pendingRichBlockKind while streaming")
        XCTAssertEqual(pacer.revealedText, markdown)
    }

    func testStreamingFadeTimelinePreservesInFlightPrefixAndHandlesRewrites() {
        var timeline = StreamingFadeTimeline(fadeDuration: 0.20)

        // Fresh initial render fades 0 -> 1.
        timeline.recordRenderedText("Hello ", at: 1.0, fadeIfInitial: true)
        var alphas = timeline.activeAlphas(at: 1.0)
        XCTAssertEqual(alphas.count, 1)
        XCTAssertEqual(alphas[0].run.nsRange, NSRange(location: 0, length: 6))
        XCTAssertEqual(alphas[0].alpha, 0.0, accuracy: 0.001)

        // Appending at t=1.10 preserves the prefix run's in-flight alpha and starts only the new range at 0.
        timeline.recordRenderedText("Hello world", at: 1.10, fadeIfInitial: true)
        alphas = timeline.activeAlphas(at: 1.10)
        XCTAssertEqual(alphas.count, 2)
        XCTAssertEqual(alphas[0].run.nsRange, NSRange(location: 0, length: 6))
        XCTAssertEqual(alphas[0].alpha, StreamingFadeTimeline.easeOutCubic(0.5), accuracy: 0.001)
        XCTAssertEqual(alphas[1].run.nsRange, NSRange(location: 6, length: 5))
        XCTAssertEqual(alphas[1].alpha, 0.0, accuracy: 0.001)

        // Markdown rewrite on the tail clips past the unchanged prefix without touching earlier text.
        timeline.recordRenderedText("Hello bold", at: 1.15, fadeIfInitial: true)
        alphas = timeline.activeAlphas(at: 1.15)
        XCTAssertEqual(alphas.count, 2)
        XCTAssertEqual(alphas[0].run.nsRange, NSRange(location: 0, length: 6))
        XCTAssertEqual(alphas[1].run.nsRange, NSRange(location: 6, length: 4))
        XCTAssertEqual(alphas[1].alpha, 0.0, accuracy: 0.001)

        // Once duration elapses, all runs prune cleanly.
        alphas = timeline.activeAlphas(at: 1.50)
        XCTAssertTrue(alphas.isEmpty)
        XCTAssertFalse(timeline.hasActiveRuns)

        // Mid-stream seed (`fadeIfInitial: false`) leaves existing text crisp and only fades later appends.
        var seeded = StreamingFadeTimeline(fadeDuration: 0.20)
        seeded.recordRenderedText("Already streamed", at: 5.0, fadeIfInitial: false)
        XCTAssertFalse(seeded.hasActiveRuns)
        seeded.recordRenderedText("Already streamed more", at: 5.1, fadeIfInitial: true)
        let seededAlphas = seeded.activeAlphas(at: 5.1)
        XCTAssertEqual(seededAlphas.count, 1)
        XCTAssertEqual(seededAlphas[0].run.nsRange, NSRange(location: 16, length: 5))
    }

    func testChatStreamingTurnTracksSegmentMetadataAcrossResets() {
        var clock = Date(timeIntervalSince1970: 1_000)
        let store = ChatStreamStore(throttleInterval: .zero, now: { clock })

        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Opening", reset: true)
        ))
        let turn = store.stream(for: "c1")
        XCTAssertEqual(turn?.segmentGeneration, 1)
        XCTAssertEqual(turn?.rawTextRevision, 1)
        XCTAssertEqual(turn?.segmentStartedAt, Date(timeIntervalSince1970: 1_000))

        clock = Date(timeIntervalSince1970: 1_002)
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: " line", reset: false)
        ))
        XCTAssertEqual(turn?.segmentGeneration, 1)
        XCTAssertEqual(turn?.rawTextRevision, 2)
        XCTAssertEqual(turn?.segmentStartedAt, Date(timeIntervalSince1970: 1_000), "Appending keeps original segment start time")

        // Tool-start empty reset clears segmentStartedAt and advances segmentGeneration.
        clock = Date(timeIntervalSince1970: 1_005)
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 3, delta: "", reset: true)
        ))
        XCTAssertEqual(turn?.segmentGeneration, 2)
        XCTAssertNil(turn?.segmentStartedAt)

        clock = Date(timeIntervalSince1970: 1_008)
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 4, delta: "Final reply", reset: false)
        ))
        XCTAssertEqual(turn?.segmentGeneration, 2)
        XCTAssertEqual(turn?.segmentStartedAt, Date(timeIntervalSince1970: 1_008))
    }

    func testChatStreamStoreCoalescesEphemeralPRGateProgressAndRespectsPersistedCompletion() {
        let store = ChatStreamStore(throttleInterval: .zero)

        // Initial tool call followed by 25 ephemeral PR gate progress ticks.
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(
                runId: "r1",
                chatId: "c1",
                eventType: "tool_call",
                at: "2026-12-05T03:00:00.000000Z",
                payload: ["id": .string("tc-1"), "tool": .string("run_pr_gates")]
            )
        ))
        for i in 1...25 {
            store.handle(ServerEvent(
                type: "run.event",
                ids: ["r1"],
                runEvent: RunEventPushPayload(
                    runId: "r1",
                    chatId: "c1",
                    eventType: "lifecycle",
                    at: String(format: "2026-12-05T03:00:%02d.000000Z", i),
                    payload: [
                        "state": .string("pr_gates"),
                        "phase": .string("progress"),
                        "status": .string("running"),
                        "checks": .array([
                            .object(["id": .string("tests"), "name": .string("Tests pass"), "status": .string("running"), "progress_label": .string("\(i) / 25 Go pkgs")]),
                        ]),
                    ]
                )
            ))
        }

        // Only the initial tool_call + latest coalesced progress frame are stored.
        XCTAssertEqual(store.ephemeralEvents(for: "r1").count, 2)

        // Merged against an older persisted "running" event, the newer progress frame wins.
        let persistedRunning = [
            ChatRunEvent(
                seq: 1,
                type: "lifecycle",
                at: "2026-12-05T03:00:01.000000Z",
                payload: [
                    "state": .string("pr_gates"),
                    "phase": .string("running"),
                    "status": .string("running"),
                    "checks": .array([.object(["id": .string("tests"), "name": .string("Tests pass"), "status": .string("running")])]),
                ]
            ),
        ]
        let mergedRunning = store.mergedEvents(persisted: persistedRunning, runId: "r1")
        let foldedLive = ChatTurnActivity.fold(events: mergedRunning, since: "2026-12-05T03:00:00Z")
        XCTAssertEqual(foldedLive.prGateLive?.activeCheck?.progressLabel, "25 / 25 Go pkgs")

        // Once a newer persisted "finished" event arrives, the older ephemeral progress frame is ignored.
        let persistedFinished = persistedRunning + [
            ChatRunEvent(
                seq: 2,
                type: "lifecycle",
                at: "2026-12-05T03:00:30.000000Z",
                payload: [
                    "state": .string("pr_gates"),
                    "phase": .string("finished"),
                    "status": .string("passed"),
                    "passed_count": .int(1),
                    "total_count": .int(1),
                    "checks": .array([.object(["id": .string("tests"), "name": .string("Tests pass"), "status": .string("passed")])]),
                ]
            ),
        ]
        let mergedDone = store.mergedEvents(persisted: persistedFinished, runId: "r1")
        let foldedDone = ChatTurnActivity.fold(events: mergedDone, since: "2026-12-05T03:00:00Z")
        XCTAssertEqual(foldedDone.prGateLive?.status, "passed")
        XCTAssertFalse(foldedDone.prGateLive?.isRunning ?? true)
    }

    func testChatStreamStoreEnforcesLRUBoundsAndPrunesTerminalBackgroundRuns() {
        let store = ChatStreamStore(throttleInterval: .zero)

        // Fill streams and lastStreamedReplies up to capacity.
        for i in 0..<ChatStreamStore.maxTrackedStreams {
            store.handle(ServerEvent(
                type: "chat.delta",
                ids: ["chat-\(i)"],
                chatDelta: ChatDeltaPayload(
                    chatId: "chat-\(i)",
                    runId: "run-s-\(i)",
                    turnId: "turn-\(i)",
                    seq: 1,
                    delta: "Reply \(i)",
                    reset: true
                )
            ))
        }
        XCTAssertEqual(store.streams.count, ChatStreamStore.maxTrackedStreams)
        XCTAssertEqual(store.lastStreamedReplyCount, ChatStreamStore.maxTrackedStreamedReplies)

        // Touch chat-0 so chat-1 becomes the least-recently-used entry, then insert one more chat.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["chat-0"],
            chatDelta: ChatDeltaPayload(
                chatId: "chat-0",
                runId: "run-s-0",
                turnId: "turn-0",
                seq: 2,
                delta: " updated",
                reset: false
            )
        ))
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["chat-overflow"],
            chatDelta: ChatDeltaPayload(
                chatId: "chat-overflow",
                runId: "run-s-overflow",
                turnId: "turn-overflow",
                seq: 1,
                delta: "Overflow reply",
                reset: true
            )
        ))

        XCTAssertEqual(store.streams.count, ChatStreamStore.maxTrackedStreams)
        XCTAssertEqual(store.lastStreamedReplyCount, ChatStreamStore.maxTrackedStreamedReplies)
        XCTAssertNotNil(store.stream(for: "chat-0"), "Recently touched chat must survive LRU eviction")
        XCTAssertNil(store.stream(for: "chat-1"), "Oldest untouched chat must be evicted")
        XCTAssertNotNil(store.stream(for: "chat-overflow"))

        // Bound ephemeralRunEvents to maxTrackedEphemeralRuns via LRU.
        for i in 0..<(ChatStreamStore.maxTrackedEphemeralRuns + 5) {
            store.handle(ServerEvent(
                type: "run.event",
                ids: ["bg-run-\(i)"],
                runEvent: RunEventPushPayload(
                    runId: "bg-run-\(i)",
                    eventType: "tool_call",
                    at: "2026-12-06T00:00:00Z",
                    payload: ["tool": .string("Read")]
                )
            ))
        }
        XCTAssertEqual(store.ephemeralRunEvents.count, ChatStreamStore.maxTrackedEphemeralRuns)
        XCTAssertTrue(store.ephemeralEvents(for: "bg-run-0").isEmpty, "Oldest background run must be evicted")
        XCTAssertFalse(store.ephemeralEvents(for: "bg-run-\(ChatStreamStore.maxTrackedEphemeralRuns + 4)").isEmpty)

        // Terminal lifecycle event immediately prunes a background run with no mounted stream.
        let latestBgRun = "bg-run-\(ChatStreamStore.maxTrackedEphemeralRuns + 4)"
        store.handle(ServerEvent(
            type: "run.event",
            ids: [latestBgRun],
            runEvent: RunEventPushPayload(
                runId: latestBgRun,
                eventType: "lifecycle",
                at: "2026-12-06T00:01:00Z",
                payload: ["state": .string("completed")]
            )
        ))
        XCTAssertTrue(store.ephemeralEvents(for: latestBgRun).isEmpty, "Terminal lifecycle event must prune finished background run")

        // Active streaming chat retains ephemeral events across terminal lifecycle until reconcile completes handoff.
        store.handle(ServerEvent(
            type: "chat.delta",
            ids: ["active-chat"],
            chatDelta: ChatDeltaPayload(chatId: "active-chat", runId: "active-run", turnId: "t-active", seq: 1, delta: "Done", reset: true, done: true)
        ))
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["active-run"],
            runEvent: RunEventPushPayload(runId: "active-run", chatId: "active-chat", eventType: "tool_call", at: "2026-12-06T00:02:00Z")
        ))
        store.handle(ServerEvent(
            type: "run.event",
            ids: ["active-run"],
            runEvent: RunEventPushPayload(runId: "active-run", chatId: "active-chat", eventType: "lifecycle", at: "2026-12-06T00:02:05Z", payload: ["state": .string("completed")])
        ))
        XCTAssertFalse(store.ephemeralEvents(for: "active-run").isEmpty, "Open streaming chat must keep ephemeral events until reconcile handoff")

        store.reconcile(chatId: "active-chat", runId: "active-run", isRunning: false, messages: [], isAuthoritative: true, messagesAuthoritative: true)
        XCTAssertNil(store.stream(for: "active-chat"))
        XCTAssertTrue(store.ephemeralEvents(for: "active-run").isEmpty)
    }
}
