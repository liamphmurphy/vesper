import XCTest
@testable import VesperCore

final class ChatWorkLogLogicTests: XCTestCase {
    private func step(_ key: String, at: TimeInterval?, state: ChatStepState = .done, intent: String? = nil) -> ChatTurnStep {
        ChatTurnStep(key: key, title: key, state: state, intent: intent, startedAt: at, endedAt: at.map { $0 + 0.5 })
    }

    private func thought(_ seq: Int64, at: TimeInterval) -> ChatThinkingBlock {
        ChatThinkingBlock(seq: seq, text: "thought \(seq)", heading: nil, at: at)
    }

    private func ids(_ entries: [ChatWorkLogEntry]) -> [String] { entries.map(\.id) }

    func testInterleavesThoughtsNotesAndStepsByTime() {
        let entries = ChatWorkLogLogic.entries(
            thoughts: [thought(1, at: 100), thought(2, at: 112)],
            notes: [
                ChatWorkLogNote(id: "n1", text: "Looking at the views", tag: nil, at: 105),
                ChatWorkLogNote(id: "n2", text: "Reasoning differs", tag: .surprise, at: 115),
            ],
            steps: [step("a", at: 105), step("b", at: 115)]
        )
        // A note closes as the next tool call starts, so it leads the step with the same time.
        XCTAssertEqual(ids(entries), ["thought-1", "note-n1", "step-a", "thought-2", "note-n2", "step-b"])
    }

    func testPlannedStepsSortAfterEverythingAndKeepOrder() {
        let entries = ChatWorkLogLogic.entries(
            thoughts: [thought(1, at: 50)],
            notes: [],
            steps: [step("done", at: 40), step("p1", at: nil, state: .planned), step("p2", at: nil, state: .planned)]
        )
        XCTAssertEqual(ids(entries), ["step-done", "thought-1", "step-p1", "step-p2"])
    }

    func testNoteWithoutATimeGoesAfterStartedWork() {
        let entries = ChatWorkLogLogic.entries(
            thoughts: [],
            notes: [ChatWorkLogNote(id: "n", text: "hi", tag: nil, at: nil)],
            steps: [step("a", at: 10)]
        )
        XCTAssertEqual(ids(entries), ["step-a", "note-n"])
    }

    func testStepIntentThatRepeatsANoteIsHidden() {
        let entries = ChatWorkLogLogic.entries(
            thoughts: [],
            notes: [ChatWorkLogNote(id: "n", text: "Trying the other route", tag: .approach, at: 9)],
            steps: [
                step("a", at: 10, intent: "  trying the other route "),
                step("b", at: 11, intent: "Something else"),
                step("c", at: 12),
            ]
        )
        let shows: [String: Bool] = Dictionary(uniqueKeysWithValues: entries.compactMap { entry in
            if case .step(let s, let shows) = entry { return (s.key, shows) }
            return nil
        })
        XCTAssertEqual(shows, ["a": false, "b": true, "c": false])
    }

    func testSummaryCountsAndPluralises() {
        let entries = ChatWorkLogLogic.entries(
            thoughts: [thought(1, at: 1)],
            notes: [ChatWorkLogNote(id: "n1", text: "a", tag: nil, at: 2), ChatWorkLogNote(id: "n2", text: "b", tag: nil, at: 3)],
            steps: [step("a", at: 4)]
        )
        let counts = ChatWorkLogLogic.counts(entries)
        XCTAssertEqual(counts, ChatWorkLogCounts(thoughts: 1, notes: 2, steps: 1))
        XCTAssertEqual(ChatWorkLogLogic.summary(counts), "1 thought · 2 notes · 1 step")
        XCTAssertEqual(ChatWorkLogLogic.summary(ChatWorkLogCounts(thoughts: 0, notes: 0, steps: 3)), "3 steps")
        XCTAssertEqual(ChatWorkLogLogic.summary(ChatWorkLogCounts(thoughts: 0, notes: 0, steps: 0)), "")
        XCTAssertTrue(ChatWorkLogCounts(thoughts: 0, notes: 0, steps: 0).isEmpty)
    }

    func testLiveNotesStripTagsAndSkipBlankSegments() {
        let notes = ChatWorkLogLogic.liveNotes(
            settled: ["On it.", "   ", "Surprise: it fails on main too"],
            seenAt: [0: 10, 2: 30]
        )
        XCTAssertEqual(notes.map(\.id), ["live-0", "live-2"])
        XCTAssertEqual(notes[0].text, "On it.")
        XCTAssertEqual(notes[0].at, 10)
        XCTAssertEqual(notes[1].tag, .surprise)
        XCTAssertEqual(notes[1].text, "it fails on main too")
        XCTAssertEqual(notes[1].at, 30)
    }

    func testChaptersGroupStepsUnderTheirNote() {
        let entries = ChatWorkLogLogic.entries(
            thoughts: [],
            notes: [
                ChatWorkLogNote(id: "n1", text: "Checking the branch", tag: nil, at: 10),
                ChatWorkLogNote(id: "n2", text: "Now the tests", tag: nil, at: 20),
            ],
            steps: [step("a", at: 5), step("b", at: 10), step("c", at: 12), step("d", at: 20, state: .active)]
        )
        let grouped = ChatWorkLogLogic.chapters(entries)
        XCTAssertEqual(grouped.chapters.map(\.id), ["chapter-start", "chapter-n1", "chapter-n2"])
        XCTAssertNil(grouped.chapters[0].note)
        XCTAssertEqual(grouped.chapters.map { ids($0.entries) }, [["step-a"], ["step-b", "step-c"], ["step-d"]])
        XCTAssertEqual(grouped.chapters[1].stepCount, 2)
        XCTAssertEqual(grouped.chapters[1].durationMs, 2_500)
        XCTAssertEqual(grouped.chapters[2].state, .active)
        XCTAssertNil(grouped.chapters[2].durationMs)

        let flat = ChatWorkLogLogic.chapters(ChatWorkLogLogic.entries(thoughts: [], notes: [], steps: [step("a", at: 1)]))
        XCTAssertTrue(flat.chapters.isEmpty)
    }

    func testStoredNoteCarriesItsCreatedTime() {
        let note = ChatWorkLogLogic.storedNote(id: "m1", bodyMd: "New approach: read the logs", createdAt: "2026-11-29T01:00:00Z")
        XCTAssertEqual(note.tag, .approach)
        XCTAssertEqual(note.text, "read the logs")
        XCTAssertEqual(note.at, 1_795_914_000)
    }
}
