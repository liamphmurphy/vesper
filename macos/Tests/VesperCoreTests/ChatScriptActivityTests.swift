import Foundation
import Testing
@testable import VesperCore

/// Folding Code Mode's `script` run events (`server/internal/agentapi/codemode.go`) into the turn.
@Suite struct ChatScriptActivityTests {
    private static let since = "2026-12-04T10:00:00Z"

    private func at(_ s: Int) -> String { String(format: "2026-12-04T10:00:%02dZ", s) }

    private func toolCall(_ seq: Int, _ s: Int, id: String, tool: String = "mcp__lazyagents__run_script") -> ChatRunEvent {
        ChatRunEvent(seq: seq, type: "tool_call", at: at(s), payload: [
            "id": .string(id), "tool": .string(tool), "input": .object(["code": .string("return 1")]),
        ])
    }

    private func toolResult(_ seq: Int, _ s: Int, id: String) -> ChatRunEvent {
        ChatRunEvent(seq: seq, type: "tool_result", at: at(s), payload: ["id": .string(id), "output": .string("{}")])
    }

    private func script(_ seq: Int, _ s: Int, _ id: String, _ phase: String, _ extra: [String: JSONValue] = [:]) -> ChatRunEvent {
        var payload: [String: JSONValue] = ["script_id": .string(id), "phase": .string(phase)]
        payload.merge(extra) { _, new in new }
        return ChatRunEvent(seq: seq, type: "script", at: at(s), payload: payload)
    }

    private func call(_ seq: Int, _ s: Int, _ script: String, id: Int, tool: String, done: Bool, extra: [String: JSONValue] = [:]) -> ChatRunEvent {
        var payload: [String: JSONValue] = [
            "call_id": .int(id), "tool": .string(tool), "done": .bool(done), "started_ms": .int(id * 10),
        ]
        payload.merge(extra) { _, new in new }
        return self.script(seq, s, script, "call", payload)
    }

    @Test func liveScriptShowsEachCallAndItsBudget() throws {
        let events = [
            toolCall(1, 1, id: "t1"),
            script(2, 1, "s1", "started", [
                "code": .string("const [a, b] = await Promise.all([...]);"),
                "timeout_ms": .int(15000), "max_tool_calls": .int(25), "max_parallel": .int(8),
            ]),
            call(3, 1, "s1", id: 0, tool: "get_pr_diff", done: false, extra: ["args": .string("{\"pr\":806}")]),
            call(4, 1, "s1", id: 1, tool: "list_pr_checks", done: false),
            call(5, 2, "s1", id: 0, tool: "get_pr_diff", done: true, extra: ["ok": .bool(true), "duration_ms": .int(140)]),
        ]
        let activity = ChatTurnActivity.fold(events: events, since: Self.since)

        #expect(activity.status.kind == .script)
        let live = try #require(activity.activeScript)
        #expect(live.id == "s1")
        #expect(live.timeoutMs == 15000 && live.maxToolCalls == 25 && live.maxParallel == 8)
        #expect(live.calls.map(\.tool) == ["get_pr_diff", "list_pr_checks"])
        #expect(live.calls[0].done && live.calls[0].ok && live.calls[0].durationMs == 140)
        #expect(live.calls[0].args == "{\"pr\":806}")
        #expect(!live.calls[1].done)
        #expect(live.summary == "1 running · 1 done")
        #expect(activity.steps.last?.scriptId == "s1")
    }

    @Test func finishedScriptsKeepTheirOwnStepsResultsAndFailures() throws {
        let events = [
            toolCall(1, 1, id: "t1"),
            script(2, 1, "s1", "started", ["code": .string("tools.get_pr_dif({})")]),
            script(3, 1, "s1", "finished", [
                "status": .string("runtime_error"), "duration_ms": .int(38),
                "error": .string("TypeError: tools.get_pr_dif is not a function (line 3)"),
            ]),
            toolResult(4, 1, id: "t1"),
            toolCall(5, 2, id: "t2"),
            script(6, 2, "s2", "started", ["code": .string("line 1\nline 2")]),
            call(7, 2, "s2", id: 0, tool: "get_pr_diff", done: false),
            call(8, 2, "s2", id: 0, tool: "get_pr_diff", done: true, extra: ["ok": .bool(true), "duration_ms": .int(140)]),
            script(9, 3, "s2", "finished", [
                "status": .string("ok"), "duration_ms": .int(412), "tainted": .bool(true),
                "taint_sources": .array([.string("get_pr_diff")]), "truncated": .bool(false),
                "logs": .array([.string("› 3 files")]), "result": .object(["files": .array([.string("a.go")])]),
                "result_bytes": .int(2150),
            ]),
            toolResult(10, 3, id: "t2"),
        ]
        let turn = ChatTurnActivity.finishedTurn(events: events, outcome: .done, since: Self.since)

        // Two consecutive scripts are two steps, not one coalesced "running a script".
        #expect(turn.steps.map(\.scriptId) == ["s1", "s2"])
        #expect(turn.steps[0].state == .failed)
        #expect(turn.steps[0].detail == "runtime_error · line 3")
        #expect(turn.steps[1].state == .done)
        #expect(turn.steps[1].detail == "1 call · 412 ms · 2.1 KB")

        let failed = try #require(turn.script(for: turn.steps[0]))
        #expect(failed.errorLine == 3)
        #expect(failed.errorMessage == "TypeError: tools.get_pr_dif is not a function")

        let ok = try #require(turn.script(for: turn.steps[1]))
        #expect(ok.codeLines == ["line 1", "line 2"])
        #expect(ok.logs == ["› 3 files"])
        #expect(ok.result == .object(["files": .array([.string("a.go")])]))
        #expect(ok.isUntrusted(ok.calls[0]))
        #expect(ok.tainted && !ok.truncated)
    }

    @Test func scriptEventsArrivingBeforeTheirToolCallStillPair() {
        let events = [
            script(1, 1, "s1", "started", ["code": .string("return 1")]),
            toolCall(2, 1, id: "t1"),
            script(3, 1, "s1", "finished", ["status": .string("ok"), "duration_ms": .int(5)]),
            toolResult(4, 1, id: "t1"),
        ]
        let turn = ChatTurnActivity.finishedTurn(events: events, outcome: .done, since: Self.since)
        #expect(turn.steps.map(\.scriptId) == ["s1"])
    }

    @Test func aStoppedScriptClosesItsOpenCalls() throws {
        let events = [
            toolCall(1, 1, id: "t1"),
            script(2, 1, "s1", "started", ["code": .string("return 1")]),
            call(3, 1, "s1", id: 0, tool: "fetch_url", done: false),
            script(4, 2, "s1", "finished", ["status": .string("cancelled"), "error": .string("context canceled")]),
        ]
        let turn = ChatTurnActivity.finishedTurn(events: events, outcome: .stopped, since: Self.since)
        let run = try #require(turn.scripts.first)
        #expect(run.status == .cancelled)
        #expect(run.calls.map(\.done) == [true])
        #expect(turn.steps.first?.state == .failed)
    }

    @Test func searchToolsIsBookkeepingLikeToolSearch() {
        let events = [toolCall(1, 1, id: "t1", tool: "mcp__lazyagents__search_tools"), toolResult(2, 1, id: "t1")]
        let turn = ChatTurnActivity.finishedTurn(events: events, outcome: .done, since: Self.since)
        #expect(turn.steps.isEmpty)
        #expect(turn.toolCallCount == 0)
    }

    @Test func bytesAndDurationsReadLikeTheMockup() {
        #expect(ChatScriptRun.formatBytes(512) == "512 B")
        #expect(ChatScriptRun.formatBytes(2150) == "2.1 KB")
        #expect(ChatScriptRun.formatBytes(16 * 1024) == "16 KB")
        #expect(ChatScriptRun.formatMs(412) == "412 ms")
        #expect(ChatScriptRun(id: "s", durationMs: 400, timeoutMs: 15000).clockLabel(now: Date()) == "0.4s / 15s")
    }
}
