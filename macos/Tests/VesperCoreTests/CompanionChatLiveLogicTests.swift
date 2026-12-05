import XCTest
@testable import VesperCore

@MainActor
final class CompanionChatLiveLogicTests: XCTestCase {
    func testTapChainsOntoExistingHandlerAndFeedsStreams() {
        let stream = EventStream()
        var forwarded: [String] = []
        stream.onServerEvent = { forwarded.append($0.type) }

        let tap = CompanionChatStreamTap(store: ChatStreamStore(throttleInterval: .zero))
        tap.attach(to: stream)
        tap.attach(to: stream)

        stream.onServerEvent?(ServerEvent(
            type: "chat.delta",
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Hello")
        ))
        stream.onServerEvent?(ServerEvent(
            type: "chat.delta",
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 2, delta: " there")
        ))

        XCTAssertEqual(forwarded, ["chat.delta", "chat.delta"], "attaching twice must not double-chain")
        XCTAssertEqual(tap.store.stream(for: "c1")?.rawText, "Hello there")
        XCTAssertNotNil(tap.lastEventAt)
        XCTAssertTrue(tap.isAttached)
    }

    func testTapDropsBuffersWhenTheStreamIsReplaced() {
        let tap = CompanionChatStreamTap(store: ChatStreamStore(throttleInterval: .zero))
        let first = EventStream()
        tap.attach(to: first)
        first.onServerEvent?(ServerEvent(
            type: "chat.delta",
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: 1, delta: "Half a line")
        ))
        XCTAssertNotNil(tap.store.stream(for: "c1"))

        tap.attach(to: EventStream())
        XCTAssertNil(tap.store.stream(for: "c1"))
    }

    func testFallbackRefreshOnlyWhenRunningAndStreamQuietOrMissing() {
        let now = Date(timeIntervalSince1970: 1_000)
        XCTAssertFalse(CompanionChatLiveLogic.needsFallbackRefresh(
            isRunning: false, streamAttached: false, lastEventAt: nil, now: now
        ))
        XCTAssertTrue(CompanionChatLiveLogic.needsFallbackRefresh(
            isRunning: true, streamAttached: false, lastEventAt: now, now: now
        ))
        XCTAssertFalse(CompanionChatLiveLogic.needsFallbackRefresh(
            isRunning: true, streamAttached: true, lastEventAt: now.addingTimeInterval(-3), now: now
        ))
        XCTAssertTrue(CompanionChatLiveLogic.needsFallbackRefresh(
            isRunning: true, streamAttached: true, lastEventAt: now.addingTimeInterval(-20), now: now
        ))
    }

    func testLiveEventsAppendsPushedFramesNotYetPersisted() {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let persisted = [
            API.RunEvent(
                at: "2026-12-01T10:00:00Z",
                payload: ["id": .string("t1"), "tool": .string("Bash")],
                seq: 1,
                type: .toolCall
            ),
        ]
        XCTAssertEqual(CompanionChatLiveLogic.liveEvents(persisted: persisted, runId: "r1", streams: streams), persisted)

        streams.handle(ServerEvent(type: "run.event", runEvent: RunEventPushPayload(
            runId: "r1", chatId: "c1", eventType: "tool_call", at: "2026-12-01T10:00:00Z",
            payload: ["id": .string("t1"), "tool": .string("Bash")]
        )))
        streams.handle(ServerEvent(type: "run.event", runEvent: RunEventPushPayload(
            runId: "r1", chatId: "c1", eventType: "tool_result", at: "2026-12-01T10:00:02Z",
            payload: ["id": .string("t1"), "tool": .string("Bash")]
        )))

        let live = CompanionChatLiveLogic.liveEvents(persisted: persisted, runId: "r1", streams: streams)
        XCTAssertEqual(live.map(\.type), [.toolCall, .toolResult])
    }

    func testVoiceIgnoresStreamOfAnotherRun() {
        let streams = ChatStreamStore(throttleInterval: .zero)
        streams.handle(ServerEvent(
            type: "chat.delta",
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r-old", turnId: "t1", seq: 1, delta: "Old line")
        ))
        let stale = CompanionChatLiveLogic.voice(stream: streams.stream(for: "c1"), runId: "r-new", confirmedOpening: nil)
        XCTAssertNil(stale.live)

        let current = CompanionChatLiveLogic.voice(stream: streams.stream(for: "c1"), runId: "r-old", confirmedOpening: nil)
        XCTAssertEqual(current.live, .opening)
    }

    func testStreamBlocksIgnoresStreamOfAnotherRunAndPreservesConfirmedOpening() {
        let streams = ChatStreamStore(throttleInterval: .zero)
        streams.handle(ServerEvent(
            type: "chat.delta",
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r-old", turnId: "t1", seq: 1, delta: "Old line")
        ))
        let stale = CompanionChatLiveLogic.streamBlocks(
            stream: streams.stream(for: "c1"),
            runId: "r-new",
            confirmedOpening: "New opening"
        )
        XCTAssertEqual(stale, ChatLiveStreamBlocks(settled: ["New opening"], hasLive: false))

        let current = CompanionChatLiveLogic.streamBlocks(
            stream: streams.stream(for: "c1"),
            runId: "r-old",
            confirmedOpening: nil
        )
        XCTAssertEqual(current, ChatLiveStreamBlocks(settled: [], hasLive: true))
    }
}
