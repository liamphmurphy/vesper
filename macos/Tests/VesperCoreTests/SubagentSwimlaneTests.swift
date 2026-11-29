import XCTest
@testable import VesperCore

final class SubagentSwimlaneTests: XCTestCase {
    func testFoldPopulatesWorktreeIsolationAndDiffStats() throws {
        let events = [
            ChatRunEvent(
                seq: 1,
                type: "lifecycle",
                at: "2026-11-29T06:00:00Z",
                payload: [
                    "subagent": .bool(true),
                    "subagent_id": .string("sub-1"),
                    "subagent_type": .string("helper"),
                    "subagent_role": .string("Backend Builder"),
                    "subagent_tier": .string("standard"),
                    "state": .string("subagent_started"),
                    "isolated": .bool(true),
                ]
            ),
            ChatRunEvent(
                seq: 2,
                type: "lifecycle",
                at: "2026-11-29T06:00:12Z",
                payload: [
                    "subagent": .bool(true),
                    "subagent_id": .string("sub-1"),
                    "state": .string("subagent_finished"),
                    "status": .string("done"),
                    "isolated": .bool(true),
                    "merge_status": .string("applied"),
                    "files_changed": .int(3),
                    "lines_added": .int(42),
                    "lines_removed": .int(7),
                    "tool_calls": .int(5),
                    "duration_ms": .int(12_000),
                ]
            ),
        ]

        let activity = ChatTurnActivity.fold(events: events, since: "2026-11-29T05:59:59Z")
        XCTAssertEqual(activity.subagents.count, 1)

        let lane = try XCTUnwrap(activity.subagents.first)
        XCTAssertEqual(lane.id, "sub-1")
        XCTAssertEqual(lane.state, .done)
        XCTAssertTrue(lane.isolated)
        XCTAssertEqual(lane.mergeStatus, "applied")
        XCTAssertEqual(lane.filesChanged, 3)
        XCTAssertEqual(lane.linesAdded, 42)
        XCTAssertEqual(lane.linesRemoved, 7)
        XCTAssertTrue(lane.conflictFiles.isEmpty)
        XCTAssertTrue(lane.hasDiffStats)
        XCTAssertFalse(lane.hasMergeConflict)
    }

    func testFoldPopulatesMergeConflictAndRetainsDiffCounts() throws {
        let events = [
            ChatRunEvent(
                seq: 1,
                type: "lifecycle",
                at: "2026-11-29T06:01:00Z",
                payload: [
                    "subagent": .bool(true),
                    "subagent_id": .string("sub-conflict"),
                    "subagent_type": .string("helper"),
                    "state": .string("subagent_queued"),
                    "isolated": .bool(true),
                ]
            ),
            ChatRunEvent(
                seq: 2,
                type: "lifecycle",
                at: "2026-11-29T06:01:01Z",
                payload: [
                    "subagent": .bool(true),
                    "subagent_id": .string("sub-conflict"),
                    "state": .string("subagent_started"),
                ]
            ),
            ChatRunEvent(
                seq: 3,
                type: "lifecycle",
                at: "2026-11-29T06:01:15Z",
                payload: [
                    "subagent": .bool(true),
                    "subagent_id": .string("sub-conflict"),
                    "state": .string("subagent_finished"),
                    "status": .string("done"),
                    "merge_status": .string("conflict"),
                    "files_changed": .int(2),
                    "lines_added": .int(18),
                    "lines_removed": .int(4),
                    "conflict_files": .array([.string("server/foo.go")]),
                ]
            ),
        ]

        let activity = ChatTurnActivity.fold(events: events, since: "2026-11-29T06:00:59Z")
        let lane = try XCTUnwrap(activity.subagents.first)

        XCTAssertEqual(lane.state, .done)
        XCTAssertTrue(lane.isolated, "Isolated flag from earlier lifecycle event should be preserved")
        XCTAssertEqual(lane.mergeStatus, "conflict")
        XCTAssertEqual(lane.conflictFiles, ["server/foo.go"])
        XCTAssertTrue(lane.hasMergeConflict)
        XCTAssertTrue(lane.hasDiffStats)
        XCTAssertEqual(lane.filesChanged, 2)
        XCTAssertEqual(lane.linesAdded, 18)
        XCTAssertEqual(lane.linesRemoved, 4)
    }

    func testFoldLegacySubagentEventsWithoutWorktreeFields() throws {
        let events = [
            ChatRunEvent(
                seq: 1,
                type: "lifecycle",
                at: "2026-11-29T06:02:00Z",
                payload: [
                    "subagent": .bool(true),
                    "subagent_id": .string("sub-legacy"),
                    "subagent_type": .string("explorer"),
                    "state": .string("subagent_started"),
                ]
            ),
            ChatRunEvent(
                seq: 2,
                type: "lifecycle",
                at: "2026-11-29T06:02:05Z",
                payload: [
                    "subagent": .bool(true),
                    "subagent_id": .string("sub-legacy"),
                    "state": .string("subagent_finished"),
                    "status": .string("done"),
                    "tool_calls": .int(2),
                ]
            ),
        ]

        let activity = ChatTurnActivity.fold(events: events, since: "2026-11-29T06:01:59Z")
        let lane = try XCTUnwrap(activity.subagents.first)

        XCTAssertEqual(lane.state, .done)
        XCTAssertFalse(lane.isolated)
        XCTAssertNil(lane.mergeStatus)
        XCTAssertEqual(lane.filesChanged, 0)
        XCTAssertEqual(lane.linesAdded, 0)
        XCTAssertEqual(lane.linesRemoved, 0)
        XCTAssertTrue(lane.conflictFiles.isEmpty)
        XCTAssertFalse(lane.hasDiffStats)
        XCTAssertFalse(lane.hasMergeConflict)
    }
}
