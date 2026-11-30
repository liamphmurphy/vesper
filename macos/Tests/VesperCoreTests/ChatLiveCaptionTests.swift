import XCTest
@testable import VesperCore

@MainActor
final class ChatLiveCaptionTests: XCTestCase {
    private func delta(_ seq: Int, _ text: String, reset: Bool = false, done: Bool = false, turn: String = "t1") -> ServerEvent {
        ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: turn, seq: seq, delta: text, reset: reset, done: done)
        )
    }

    private func voice(_ store: ChatStreamStore, confirmedOpening: String? = nil) -> ChatLiveVoice {
        let turn = store.stream(for: "c1")!
        return ChatLiveCaptionLogic.voice(
            closedSegments: turn.closedSegments,
            liveText: turn.rawText,
            confirmedOpening: confirmedOpening
        )
    }

    // The bug: a tool call's reset cleared the only copy of a mid-turn line, so it vanished
    // until its run event arrived. Each closed line now stays placed through the reset.
    func testToolResetsKeepEveryLinePlacedWithoutAGap() {
        let store = ChatStreamStore(throttleInterval: .zero)

        store.handle(delta(1, "Let me find ", reset: true))
        store.handle(delta(2, "the working card."))
        XCTAssertEqual(voice(store).live, .opening, "A turn's first line streams above the card")

        // Tool call starts: clear frame. Its tool_call run event hasn't landed yet.
        store.handle(delta(3, "", reset: true))
        let afterFirstReset = voice(store)
        XCTAssertEqual(afterFirstReset.settledOpening, "Let me find the working card.")
        XCTAssertNil(afterFirstReset.live)

        // Events catch up; the opening line they report is the same line, so it stays put.
        XCTAssertEqual(voice(store, confirmedOpening: "Let me find the working card.").settledOpening, "Let me find the working card.")

        store.handle(delta(4, "Surprise: the runner resets", reset: true))
        let streamingCaption = voice(store, confirmedOpening: "Let me find the working card.")
        XCTAssertEqual(streamingCaption.live, .caption)
        XCTAssertEqual(streamingCaption.settledOpening, "Let me find the working card.")

        store.handle(delta(5, "", reset: true))
        let settledCaption = voice(store, confirmedOpening: "Let me find the working card.")
        XCTAssertNil(settledCaption.live)
        XCTAssertEqual(settledCaption.settledCaption, "Surprise: the runner resets", "The caption settles in place instead of unmounting")
        XCTAssertTrue(settledCaption.settledReplies.isEmpty)
    }

    func testResetCarryingNewTextAlsoClosesThePreviousLine() {
        let store = ChatStreamStore(throttleInterval: .zero)
        store.handle(delta(1, "Checking...", reset: true))
        store.handle(delta(2, "Answer: ", reset: true))
        store.handle(delta(3, "42", done: true))

        let turn = store.stream(for: "c1")!
        XCTAssertEqual(turn.closedSegments, ["Checking..."])
        XCTAssertEqual(turn.rawText, "Answer: 42")
    }

    func testNewTurnForgetsThePreviousTurnsLines() {
        let store = ChatStreamStore(throttleInterval: .zero)
        store.handle(delta(1, "Opening.", reset: true))
        store.handle(delta(2, "", reset: true))
        XCTAssertEqual(store.stream(for: "c1")?.closedSegments, ["Opening."])

        store.handle(delta(1, "Next turn.", reset: true, turn: "t2"))
        XCTAssertEqual(store.stream(for: "c1")?.closedSegments, [])
        XCTAssertEqual(voice(store).live, .opening)
    }

    func testEmptyClearFramesDoNotRecordLines() {
        let store = ChatStreamStore(throttleInterval: .zero)
        store.handle(delta(1, "  \n", reset: true))
        store.handle(delta(2, "", reset: true))
        store.handle(delta(3, "", reset: true))
        XCTAssertEqual(store.stream(for: "c1")?.closedSegments, [])
    }

    func testLineThatOutgrowsTheCaptionGraduatesAndStaysUnderTheCard() {
        let long = "Found it. " + String(repeating: "Every sentence streams into a bubble that unmounts. ", count: 4)
        XCTAssertGreaterThan(long.count, ChatLiveCaptionLogic.maxCaptionCharacters)

        let streaming = ChatLiveCaptionLogic.voice(closedSegments: ["Opening."], liveText: long, confirmedOpening: "Opening.")
        XCTAssertEqual(streaming.live, .reply)

        let settled = ChatLiveCaptionLogic.voice(
            closedSegments: ["Opening.", "Short note.", long],
            liveText: "",
            confirmedOpening: "Opening."
        )
        XCTAssertEqual(settled.settledReplies, [long])
        XCTAssertEqual(settled.settledCaption, "Short note.", "A graduated line doesn't replace the last caption")
    }

    func testFirstLineStaysAboveTheCardHoweverLongItGets() {
        let reply = "Here's the plan.\n\n- One\n- Two"
        let voice = ChatLiveCaptionLogic.voice(closedSegments: [], liveText: reply, confirmedOpening: nil)
        XCTAssertEqual(voice.live, .opening, "A tool-less reply streams where it will be stored")
    }

    // After an SSE reconnect mid-turn, the stream starts partway through; the run events still
    // know the opening line, so the stream's lines aren't mistaken for it.
    func testStreamJoinedAfterTheOpeningLineDoesNotReplaceIt() {
        let joined = ChatLiveCaptionLogic.voice(closedSegments: [], liveText: "Now running tests", confirmedOpening: "Let me look.")
        XCTAssertEqual(joined.live, .caption)
        XCTAssertNil(joined.settledOpening)

        let closed = ChatLiveCaptionLogic.voice(closedSegments: ["Now running tests"], liveText: "", confirmedOpening: "Let me look.")
        XCTAssertNil(closed.settledOpening)
        XCTAssertEqual(closed.settledCaption, "Now running tests")
    }

    func testStreamedOpeningMatchesTheEventsCappedCopy() {
        let long = String(repeating: "word ", count: 80).trimmingCharacters(in: .whitespaces)
        let capped = String(long.prefix(280))
        let voice = ChatLiveCaptionLogic.voice(closedSegments: [long], liveText: "", confirmedOpening: capped)
        XCTAssertEqual(voice.settledOpening, long)
        XCTAssertNil(voice.settledCaption)
    }

    func testOutgrowsCaptionRules() {
        let atLimit = String(repeating: "a", count: ChatLiveCaptionLogic.maxCaptionCharacters)
        XCTAssertFalse(ChatLiveCaptionLogic.outgrowsCaption(atLimit))
        XCTAssertTrue(ChatLiveCaptionLogic.outgrowsCaption(atLimit + "a"))
        XCTAssertFalse(ChatLiveCaptionLogic.outgrowsCaption("  " + atLimit + "\n\n"), "Trailing whitespace doesn't count")

        XCTAssertTrue(ChatLiveCaptionLogic.outgrowsCaption("First.\n\nSecond."))
        XCTAssertTrue(ChatLiveCaptionLogic.outgrowsCaption("Here:\n```swift\nlet x = 1"))
        XCTAssertTrue(ChatLiveCaptionLogic.outgrowsCaption("Steps:\n- read\n- fix"))
        XCTAssertTrue(ChatLiveCaptionLogic.outgrowsCaption("1. Read the card"))
        XCTAssertTrue(ChatLiveCaptionLogic.outgrowsCaption("## Plan"))
        XCTAssertTrue(ChatLiveCaptionLogic.outgrowsCaption("| a | b |"))

        XCTAssertFalse(ChatLiveCaptionLogic.outgrowsCaption("Surprise: the runner resets on every tool call."))
        XCTAssertFalse(ChatLiveCaptionLogic.outgrowsCaption("#123 is the culprit."))
        XCTAssertFalse(ChatLiveCaptionLogic.outgrowsCaption("-1 means no limit."))
        XCTAssertFalse(ChatLiveCaptionLogic.outgrowsCaption("2026 was a big year."))
    }

    func testCaptionRendersLikeTheNarrationItSettlesInto() {
        let line = "Surprise: the runner sends `reset` first."
        let caption = ChatLiveCaptionLogic.captionNarration(line)
        let filed = ChatTurnActivity.parseNarration(line)
        XCTAssertEqual(caption?.tag, .surprise)
        XCTAssertEqual(caption?.tag, filed?.tag)
        XCTAssertEqual(caption?.text, filed?.text)

        XCTAssertEqual(ChatLiveCaptionLogic.captionNarration("Let me check\nthe card.")?.text, "Let me check the card.")

        // Mid-stream, a bare tag shows as plain text until its body arrives.
        let partial = ChatLiveCaptionLogic.captionNarration("Surprise:")
        XCTAssertNil(partial?.tag)
        XCTAssertEqual(partial?.text, "Surprise:")
        XCTAssertNil(ChatLiveCaptionLogic.captionNarration(" \n "))
    }

    // The server (runner/opening.go) stores a turn's first text as its opening message even
    // when a tool call came first; the live card has to put it in the same place.
    func testOpeningLineIsTheFirstTextEvenAfterAnEarlierToolCall() {
        let events = [
            ChatRunEvent(seq: 1, type: "tool_call", at: "2026-11-30T01:00:01Z", payload: [
                "id": .string("t1"), "tool": .string("mcp__lazyagents__set_chat_title"),
            ]),
            ChatRunEvent(seq: 2, type: "tool_result", at: "2026-11-30T01:00:01.5Z", payload: ["id": .string("t1")]),
            ChatRunEvent(seq: 3, type: "message", at: "2026-11-30T01:00:02Z", payload: [
                "role": .string("assistant"), "text": .string("Let me find the working card."),
            ]),
            ChatRunEvent(seq: 4, type: "tool_call", at: "2026-11-30T01:00:03Z", payload: [
                "id": .string("c1"), "tool": .string("Grep"), "input": .object(["pattern": .string("WorkingCard")]),
            ]),
        ]
        let activity = ChatTurnActivity.fold(events: events, since: "2026-11-30T01:00:00Z", now: APIDate.parse("2026-11-30T01:00:04Z")!)
        XCTAssertEqual(activity.openingLine, "Let me find the working card.")
        XCTAssertNil(activity.latestNarration, "The opening line isn't also a narration")
        XCTAssertTrue(activity.steps.allSatisfy { $0.intent == nil })
    }
}
