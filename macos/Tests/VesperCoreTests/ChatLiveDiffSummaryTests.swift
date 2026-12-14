import XCTest
@testable import VesperCore

final class ChatLiveDiffSummaryTests: XCTestCase {
    private func call(_ seq: Int, tool: String, path: String, old: String? = nil, new: String? = nil, content: String? = nil) -> ChatRunEvent {
        var input: [String: JSONValue] = ["file_path": .string(path)]
        if let old { input["old_string"] = .string(old) }
        if let new { input["new_string"] = .string(new) }
        if let content { input["content"] = .string(content) }
        return ChatRunEvent(
            seq: seq, type: "tool_call", at: "2026-12-13T00:00:0\(seq)Z",
            payload: ["id": .string("c\(seq)"), "tool": .string(tool), "input": .object(input)]
        )
    }

    func testFoldCountsOnlyWrittenFilesAndTotals() {
        let summary = ChatLiveDiffSummary.fold(events: [
            call(1, tool: "Read", path: "/w/a.swift"),
            call(2, tool: "Edit", path: "/w/a.swift", old: "one\ntwo", new: "one\ntwo\nthree\nfour"),
            call(3, tool: "Write", path: "/w/b.rs", content: "x\ny\nz"),
            call(4, tool: "Read", path: "/w/readonly.md"),
        ])
        XCTAssertEqual(summary.files.map(\.fileName), ["a.swift", "b.rs"])
        XCTAssertEqual(summary.files.map(\.additions).reduce(0, +), summary.additions)
        XCTAssertGreaterThan(summary.additions, 0)
        XCTAssertFalse(summary.files.contains { $0.fileName == "readonly.md" })
    }

    func testFoldCarriesHunksWithLineNumbersFromEditResults() {
        let result = ChatRunEvent(
            seq: 3, type: "tool_result", at: "2026-12-13T00:00:03Z",
            payload: [
                "id": .string("c2"), "tool": .string("Edit"),
                "output": .string("Updated:\n    10\tone\n    11\tTWO\n    12\tthree"),
            ]
        )
        let summary = ChatLiveDiffSummary.fold(events: [
            call(1, tool: "Write", path: "/w/new.md", content: "hello\n"),
            call(2, tool: "Edit", path: "/w/a.swift", old: "one\ntwo\nthree", new: "one\nTWO\nthree"),
            result,
        ])
        let newFile = summary.files.first { $0.fileName == "new.md" }
        XCTAssertEqual(newFile?.isNewFile, true)
        XCTAssertEqual(newFile?.hunks.first?.lines.first?.lineNumber, 1)

        let edit = summary.files.first { $0.fileName == "a.swift" }
        XCTAssertEqual(edit?.isNewFile, false)
        let lines = edit?.hunks.first?.lines ?? []
        XCTAssertEqual(lines.map(\.kind), [.context, .removed, .added, .context])
        XCTAssertEqual(lines.map(\.lineNumber), [10, 11, 11, 12])
        XCTAssertEqual(lines[2].segments.map(\.text).joined(), "TWO")
    }

    func testFoldWithoutHunksKeepsCountsAndSkipsHunks() {
        let events = [
            call(1, tool: "Write", path: "/w/new.md", content: "hello\nworld\n"),
            call(2, tool: "Edit", path: "/w/a.swift", old: "one\ntwo\nthree", new: "one\nTWO\nthree"),
            ChatRunEvent(
                seq: 3, type: "tool_result", at: "2026-12-13T00:00:03Z",
                payload: [
                    "id": .string("c2"), "tool": .string("Edit"),
                    "output": .string("Updated:\n    10\tone\n    11\tTWO\n    12\tthree"),
                ]
            ),
        ]
        let countsOnly = ChatLiveDiffSummary.fold(events: events, includeHunks: false)
        let withHunks = ChatLiveDiffSummary.fold(events: events, includeHunks: true)
        XCTAssertEqual(countsOnly.additions, withHunks.additions)
        XCTAssertEqual(countsOnly.deletions, withHunks.deletions)
        XCTAssertEqual(countsOnly.files.map(\.fileName), withHunks.files.map(\.fileName))
        XCTAssertEqual(countsOnly.files.map(\.isNewFile), withHunks.files.map(\.isNewFile))
        XCTAssertTrue(countsOnly.files.allSatisfy { $0.hunks.isEmpty })
        XCTAssertFalse(withHunks.files.allSatisfy { $0.hunks.isEmpty })
    }

    func testFoldIsEmptyWithoutWrites() {
        XCTAssertTrue(ChatLiveDiffSummary.fold(events: []).isEmpty)
        XCTAssertTrue(ChatLiveDiffSummary.fold(events: [call(1, tool: "Read", path: "/w/a.swift")]).isEmpty)
    }

    func testAddedFractionHandlesZeroAndMix() {
        XCTAssertEqual(ChatLiveDiffSummary().addedFraction, 0)
        let s = ChatLiveDiffSummary(files: [.init(path: "a", writes: 1, reads: 0, additions: 3, deletions: 1, language: nil, snippets: [])])
        XCTAssertEqual(s.addedFraction, 0.75, accuracy: 0.0001)
    }
}
