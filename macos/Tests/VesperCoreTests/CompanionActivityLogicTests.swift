import XCTest
@testable import VesperCore

final class CompanionActivityLogicTests: XCTestCase {
    private func run(
        _ id: String,
        state: String,
        purpose: String = "ticket",
        waitReason: String? = nil,
        parent: String? = nil,
        startedAt: String = "2026-12-01T10:00:00Z"
    ) throws -> API.Run {
        var json: [String: Any] = [
            "id": id, "state": state, "purpose": purpose, "started_at": startedAt,
            "agent": ["color_index": 0, "handle": "quill", "id": "a1", "name": "Quill"],
            "cost_usd": 0, "harness": "claude-code", "input_tokens": 0, "output_tokens": 0,
            "mode": "managed", "model": "opus", "ticket_key": "VES-1", "tool_calls": 0,
        ]
        if let waitReason { json["wait_reason"] = waitReason }
        if let parent { json["parent_run_id"] = parent }
        return try JSONDecoder().decode(API.Run.self, from: JSONSerialization.data(withJSONObject: json))
    }

    private func toolCall(_ seq: Int, tool: String, input: [String: Any]) throws -> API.RunEvent {
        let json: [String: Any] = [
            "seq": seq, "type": "tool_call", "at": "2026-12-01T10:00:0\(seq)Z",
            "payload": ["id": "call-\(seq)", "tool": tool, "input": input],
        ]
        return try JSONDecoder().decode(API.RunEvent.self, from: JSONSerialization.data(withJSONObject: json))
    }

    func testLiveRunsSkipChatTurnsAndPutHeldRunsFirst() throws {
        let runs = [
            try run("old", state: "running", startedAt: "2026-12-01T09:00:00Z"),
            try run("new", state: "running", startedAt: "2026-12-01T11:00:00Z"),
            try run("held", state: "waiting", waitReason: "approval", startedAt: "2026-12-01T08:00:00Z"),
            try run("delegating", state: "waiting", waitReason: "delegation", startedAt: "2026-12-01T12:00:00Z"),
            try run("chat", state: "running", purpose: "chat"),
            try run("done", state: "completed"),
        ]

        XCTAssertEqual(CompanionActivityLogic.liveRuns(runs).map(\.id), ["held", "delegating", "new", "old"])
    }

    func testControlsFollowTheServerRules() throws {
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "running")), [.pause, .cancel])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "paused")), [.resume, .cancel])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "waiting_for_quota")), [.resume, .cancel])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "waiting", waitReason: "checks")), [.cancel])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "queued")), [.cancel])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "running", purpose: "chat")), [.cancel])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "failed")), [.retry])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "failed", parent: "p")), [])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "failed", purpose: "research")), [])
        XCTAssertEqual(CompanionActivityLogic.controls(for: try run("r", state: "completed")), [])
    }

    func testStateLabelNamesTheWait() throws {
        XCTAssertEqual(CompanionActivityLogic.stateLabel(try run("r", state: "waiting", waitReason: "human_reply")), "Waiting for your reply")
        XCTAssertEqual(CompanionActivityLogic.stateLabel(try run("r", state: "waiting_for_quota")), "Waiting for quota")
        XCTAssertEqual(CompanionActivityLogic.stateLabel(try run("r", state: "running")), "Running")
    }

    func testFilesFoldEditsWritesAndReadsRelativeToWorkspace() throws {
        let events = [
            try toolCall(1, tool: "Read", input: ["file_path": "/work/repo/README.md"]),
            try toolCall(2, tool: "Edit", input: [
                "file_path": "/work/repo/src/app.swift", "old_string": "a\nb\nc", "new_string": "a\nB\nc\nd",
            ]),
            try toolCall(3, tool: "Write", input: ["file_path": "/work/repo/new.txt", "content": "one\ntwo\n"]),
            try toolCall(4, tool: "mcp__lazyagents__Edit", input: [
                "file_path": "/work/repo/src/app.swift", "old_string": "x", "new_string": "y",
            ]),
            try toolCall(5, tool: "Bash", input: ["command": "ls"]),
        ]

        let files = CompanionActivityLogic.files(events: events, workspacePath: "/work/repo")

        XCTAssertEqual(files.map(\.path), ["src/app.swift", "new.txt", "README.md"])
        let app = try XCTUnwrap(files.first)
        XCTAssertEqual(app.writes, 2)
        XCTAssertEqual(app.additions, 4)
        XCTAssertEqual(app.deletions, 3)
        XCTAssertEqual(app.fileName, "app.swift")
        XCTAssertEqual(files[1].additions, 2)
        XCTAssertFalse(files[2].isChanged)
        XCTAssertEqual(files[2].reads, 1)
    }

    func testUpcomingScheduledSkipsDisabledAndPast() throws {
        func task(_ id: String, enabled: Bool, next: String?) throws -> API.ScheduledTask {
            var json: [String: Any] = [
                "id": id, "name": id, "enabled": enabled, "at_time": "09:00", "connector_ids": [], "cron": "",
                "frequency": "daily", "instructions": "", "kind": "prompt", "month_day": 1, "revision": 1,
                "runs": [], "timezone": "UTC", "upcoming": [], "weekdays": [],
            ]
            if let next { json["next_run_at"] = next }
            return try JSONDecoder().decode(API.ScheduledTask.self, from: JSONSerialization.data(withJSONObject: json))
        }
        let now = APIDate.parse("2026-12-01T12:00:00Z")!
        let tasks = [
            try task("later", enabled: true, next: "2026-12-02T09:00:00Z"),
            try task("soon", enabled: true, next: "2026-12-01T13:00:00Z"),
            try task("off", enabled: false, next: "2026-12-01T12:30:00Z"),
            try task("past", enabled: true, next: "2026-12-01T11:00:00Z"),
            try task("none", enabled: true, next: nil),
        ]

        XCTAssertEqual(CompanionActivityLogic.upcomingScheduled(tasks, now: now).map(\.id), ["soon", "later"])
    }
}
