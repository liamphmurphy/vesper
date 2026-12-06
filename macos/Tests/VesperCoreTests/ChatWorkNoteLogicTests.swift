import XCTest
@testable import VesperCore

final class ChatWorkNoteLogicTests: XCTestCase {
    private func message(
        _ id: String,
        _ role: API.ChatMessage.Role,
        runId: String? = "r1",
        turnSeq: Int? = nil,
        seq: Int
    ) -> API.ChatMessage {
        API.ChatMessage(bodyMd: id, createdAt: "2026-12-06T10:00:0\(seq)Z", id: id, role: role, runId: runId, seq: seq, turnSeq: turnSeq)
    }

    // MARK: - Live segment

    func testShortLiveLineReadsAsNoteWhileThinking() {
        XCTAssertFalse(ChatWorkNoteLogic.liveSegmentReadsAsReply(
            "On it, let me reproduce the flake first.",
            isSettling: false,
            timingPhase: .thinking
        ))
    }

    func testLiveLineReadsAsReplyOnceTheTurnWritesItsReplyOrSettles() {
        let short = "Fixed."
        XCTAssertTrue(ChatWorkNoteLogic.liveSegmentReadsAsReply(short, isSettling: false, timingPhase: .writingReply))
        XCTAssertTrue(ChatWorkNoteLogic.liveSegmentReadsAsReply(short, isSettling: true, timingPhase: .thinking))
    }

    func testLiveLineThatOutgrowsARemarkReadsAsReply() {
        XCTAssertTrue(ChatWorkNoteLogic.liveSegmentReadsAsReply(
            "The flake is a shared temp dir.\n\nFix is `t.TempDir()` per test.",
            isSettling: false,
            timingPhase: .thinking
        ))
        XCTAssertTrue(ChatWorkNoteLogic.liveSegmentReadsAsReply(
            String(repeating: "word ", count: 40),
            isSettling: false,
            timingPhase: .thinking
        ))
    }

    // MARK: - Tags

    func testTaggedStripsTheDecisionPrefixAndKeepsMarkdown() {
        let surprise = ChatWorkNoteLogic.tagged("Surprise: it fails on `main` too, so it's the test.")
        XCTAssertEqual(surprise.tag, .surprise)
        XCTAssertEqual(surprise.body, "it fails on `main` too, so it's the test.")

        let approach = ChatWorkNoteLogic.tagged("  new approach: read the **runner** logs instead")
        XCTAssertEqual(approach.tag, .approach)
        XCTAssertEqual(approach.body, "read the **runner** logs instead")
    }

    func testUntaggedOrBareTagNoteComesBackUnchanged() {
        let plain = "Let me check the temp dir."
        XCTAssertNil(ChatWorkNoteLogic.tagged(plain).tag)
        XCTAssertEqual(ChatWorkNoteLogic.tagged(plain).body, plain)

        // Still streaming its first word: no pill yet, so the prefix doesn't vanish into nothing.
        XCTAssertNil(ChatWorkNoteLogic.tagged("Surprise: ").tag)
        XCTAssertEqual(ChatWorkNoteLogic.tagged("Surprise: ").body, "Surprise: ")
    }

    // MARK: - Stored notes

    func testOpeningLineStoredAheadOfItsReplyIsThatReplysNote() {
        let messages = [
            message("u1", .user, runId: nil, seq: 1),
            message("open1", .assistant, turnSeq: 1, seq: 2),
            message("reply1", .assistant, turnSeq: 1, seq: 3),
        ]
        let notes = ChatWorkNoteLogic.notesByReply(in: messages)
        XCTAssertEqual(notes.keys.sorted(), ["reply1"])
        XCTAssertEqual(notes["reply1"]?.map(\.id), ["open1"])
    }

    func testFollowupTurnReplyIsNotTheEarlierReplysNote() {
        // A turn the assistant takes on its own (e.g. reacting to generated images) follows the
        // previous reply directly, but in a different run turn: both stay replies.
        let messages = [
            message("u1", .user, runId: nil, seq: 1),
            message("reply1", .assistant, turnSeq: 1, seq: 2),
            message("open2", .assistant, turnSeq: 2, seq: 3),
            message("reply2", .assistant, turnSeq: 2, seq: 4),
        ]
        let notes = ChatWorkNoteLogic.notesByReply(in: messages)
        XCTAssertEqual(notes.keys.sorted(), ["reply2"])
        XCTAssertEqual(notes["reply2"]?.map(\.id), ["open2"])
    }

    func testMessagesWithoutARunTurnAreNeverNotes() {
        let messages = [
            message("u1", .user, runId: nil, seq: 1),
            message("a1", .assistant, runId: nil, seq: 2),
            message("a2", .assistant, runId: nil, seq: 3),
            message("a3", .assistant, turnSeq: nil, seq: 4),
            message("a4", .assistant, turnSeq: nil, seq: 5),
        ]
        XCTAssertTrue(ChatWorkNoteLogic.notesByReply(in: messages).isEmpty)
    }

    func testSameTurnInDifferentRunsIsNotOneTurn() {
        let messages = [
            message("a1", .assistant, runId: "r1", turnSeq: 1, seq: 1),
            message("a2", .assistant, runId: "r2", turnSeq: 1, seq: 2),
        ]
        XCTAssertTrue(ChatWorkNoteLogic.notesByReply(in: messages).isEmpty)
    }

    func testFailedTurnLeavesItsMessagesAsTheyAre() {
        // A failed turn ends in a system message and stores no opening line.
        let messages = [
            message("u1", .user, runId: nil, seq: 1),
            message("failed", .system, turnSeq: 1, seq: 2),
        ]
        XCTAssertTrue(ChatWorkNoteLogic.notesByReply(in: messages).isEmpty)
    }
}
