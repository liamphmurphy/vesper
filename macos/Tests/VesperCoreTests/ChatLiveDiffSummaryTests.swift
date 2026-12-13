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

    func testFoldIsEmptyWithoutWrites() {
        XCTAssertTrue(ChatLiveDiffSummary.fold(events: []).isEmpty)
        XCTAssertTrue(ChatLiveDiffSummary.fold(events: [call(1, tool: "Read", path: "/w/a.swift")]).isEmpty)
    }

    func testAddedFractionHandlesZeroAndMix() {
        XCTAssertEqual(ChatLiveDiffSummary().addedFraction, 0)
        let s = ChatLiveDiffSummary(files: [.init(path: "a", fileName: "a", directory: "", additions: 3, deletions: 1)])
        XCTAssertEqual(s.addedFraction, 0.75, accuracy: 0.0001)
    }
}
