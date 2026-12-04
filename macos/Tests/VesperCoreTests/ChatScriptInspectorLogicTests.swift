import Foundation
import Testing
@testable import VesperCore

/// The Turn Inspector's "Scripts" section: turn selection, timing chart, result tree and labels.
@Suite struct ChatScriptInspectorLogicTests {
    private func message(
        _ id: String, _ role: API.ChatMessage.Role, at second: Int, runId: String? = "r1", turnSeq: Int? = nil
    ) -> API.ChatMessage {
        API.ChatMessage(
            bodyMd: id,
            createdAt: String(format: "2026-12-04T10:00:%02dZ", second),
            id: id,
            role: role,
            runId: runId,
            seq: second,
            turnSeq: turnSeq
        )
    }

    private func call(_ id: Int, _ tool: String, start: Int, duration: Int?, ok: Bool = true) -> ChatScriptCall {
        ChatScriptCall(id: id, tool: tool, startedMs: start, durationMs: duration, done: duration != nil, ok: ok)
    }

    // MARK: Which turn

    @Test func runningTurnReadsLiveEventsFromTheNewestMessage() {
        let messages = [message("u1", .user, at: 1), message("a1", .assistant, at: 5), message("u2", .user, at: 9)]
        let source = ChatScriptInspectorLogic.latestTurnSource(messages: messages, running: true, currentRunId: "r1")
        #expect(source == .init(runId: "r1", since: "2026-12-04T10:00:09Z", live: true))
    }

    @Test func finishedTurnUsesTheTranscriptsWindow() {
        let messages = [
            message("u1", .user, at: 1), message("a1", .assistant, at: 5),
            message("u2", .user, at: 9), message("a2", .assistant, at: 20, runId: "r2"),
        ]
        let source = ChatScriptInspectorLogic.latestTurnSource(messages: messages, running: false, currentRunId: nil)
        #expect(source?.runId == "r2")
        #expect(source?.since == "2026-12-04T10:00:09Z")
        #expect(source?.until == "2026-12-04T10:00:20Z")
        #expect(source?.end == APIDate.epoch("2026-12-04T10:00:20Z"))
        #expect(source?.live == false)
    }

    @Test func stoppedTurnIsTheLatestWhenItCameLast() {
        let messages = [message("u1", .user, at: 1), message("a1", .assistant, at: 5), message("u2", .user, at: 9)]
        let source = ChatScriptInspectorLogic.latestTurnSource(messages: messages, running: false, currentRunId: nil)
        #expect(source?.outcome == .stopped)
        #expect(source?.since == "2026-12-04T10:00:09Z")
    }

    @Test func noRunMeansNoTurn() {
        let messages = [message("u1", .user, at: 1, runId: nil)]
        #expect(ChatScriptInspectorLogic.latestTurnSource(messages: messages, running: false, currentRunId: nil) == nil)
    }

    @Test func focusedScriptStartsExpandedElseTheNewest() {
        let scripts = [ChatScriptRun(id: "s1"), ChatScriptRun(id: "s2")]
        #expect(ChatScriptInspectorLogic.defaultExpandedId(scripts: scripts, focusId: "s1") == "s1")
        #expect(ChatScriptInspectorLogic.defaultExpandedId(scripts: scripts, focusId: nil) == "s2")
        #expect(ChatScriptInspectorLogic.defaultExpandedId(scripts: scripts, focusId: "gone") == "s2")
        #expect(ChatScriptInspectorLogic.defaultExpandedId(scripts: [], focusId: nil) == nil)
    }

    // MARK: Labels

    @Test func labelsMatchTheMockup() {
        let failed = ChatScriptRun(id: "s1", status: .runtimeError, durationMs: 38)
        let ok = ChatScriptRun(
            id: "s2", status: .ok,
            calls: (1...4).map { call($0, "search_knowledge", start: 0, duration: 10) },
            durationMs: 412, maxParallel: 8, resultBytes: 2150
        )
        #expect(ChatScriptInspectorLogic.headerSummary([failed, ok]) == "4 tool calls · 450 ms")
        #expect(ChatScriptInspectorLogic.cardMeta(failed) == "38 ms · 0 calls")
        #expect(ChatScriptInspectorLogic.cardMeta(ok) == "412 ms · 4 calls")
        #expect(ChatScriptInspectorLogic.resultLabel(ok) == "2.1 KB · not truncated")
        #expect(ChatScriptInspectorLogic.logsLabel(["> 3 files"]) == "1 line")
        let chart = ChatScriptInspectorLogic.timingChart(for: ok)
        #expect(ChatScriptInspectorLogic.parallelismLabel(ok, chart: chart) == "4 in parallel · cap 8")
    }

    // MARK: Timing chart

    @Test func barsSitAtTheirStartWithTheirDurationOnTheScriptsSpan() {
        let script = ChatScriptRun(
            id: "s", status: .ok,
            calls: [
                call(1, "mcp__lazyagents__get_pr_diff", start: 0, duration: 140),
                call(2, "list_pr_checks", start: 103, duration: 206, ok: false),
            ],
            durationMs: 412, taintSources: ["get_pr_diff"]
        )
        let chart = ChatScriptInspectorLogic.timingChart(for: script)
        #expect(chart.totalMs == 412)
        #expect(chart.midTickMs == 200)
        #expect(chart.rows.map(\.tool) == ["get_pr_diff", "list_pr_checks"])
        #expect(chart.rows[0].start == 0)
        #expect(chart.rows[0].width == 140.0 / 412)
        #expect(chart.rows[0].untrusted && !chart.rows[0].failed)
        #expect(chart.rows[1].start == 0.25)
        #expect(chart.rows[1].width == 0.5)
        #expect(!chart.rows[1].untrusted && chart.rows[1].failed)
        #expect(chart.peakParallel == 2)
    }

    @Test func spanStretchesToACallThatEndsAfterTheScript() {
        let script = ChatScriptRun(id: "s", status: .ok, calls: [call(1, "t", start: 50, duration: 100)], durationMs: 120)
        let chart = ChatScriptInspectorLogic.timingChart(for: script)
        #expect(chart.totalMs == 150)
        #expect(abs(chart.rows[0].start + chart.rows[0].width - 1) < 1e-9)
    }

    @Test func runningCallRunsToNow() {
        let now = Date(timeIntervalSince1970: 1000)
        let script = ChatScriptRun(id: "s", calls: [call(1, "t", start: 100, duration: nil)], startedAt: 999.6)
        let chart = ChatScriptInspectorLogic.timingChart(for: script, now: now)
        #expect(chart.totalMs == 400)
        #expect(chart.rows[0].width == 0.75)
        #expect(chart.rows[0].durationMs == nil)
    }

    @Test func backToBackCallsDoNotCountAsParallel() {
        let script = ChatScriptRun(
            id: "s", status: .ok,
            calls: [call(1, "a", start: 0, duration: 10), call(2, "b", start: 10, duration: 10), call(3, "c", start: 20, duration: 0)],
            durationMs: 30
        )
        let chart = ChatScriptInspectorLogic.timingChart(for: script)
        #expect(chart.peakParallel == 1)
        #expect(ChatScriptInspectorLogic.parallelismLabel(script, chart: chart) == "one at a time")
    }

    @Test func midTickRoundsToOneSignificantDigit() {
        #expect(ChatScriptInspectorLogic.niceTick(near: 206) == 200)
        #expect(ChatScriptInspectorLogic.niceTick(near: 47) == 40)
        #expect(ChatScriptInspectorLogic.niceTick(near: 7) == 7)
        #expect(ChatScriptInspectorLogic.niceTick(near: 0) == nil)
    }

    // MARK: Result tree

    @Test func collapsedObjectShowsItsMembersWithSummaries() {
        let result: JSONValue = .object([
            "files": .array([.string("a"), .string("b"), .string("c")]),
            "count": .int(3),
            "meta": .object(["ok": .bool(true)]),
            "empty": .array([]),
        ])
        let rows = ChatScriptInspectorLogic.jsonTreeRows(result, expanded: [])
        #expect(rows.map(\.key) == ["count", "empty", "files", "meta"])
        #expect(rows.allSatisfy { $0.depth == 0 })
        #expect(rows[0].content == .scalar("3", .number))
        #expect(rows[1].content == .scalar("[]", .null))
        #expect(rows[2].content == .container(summary: "[3 items]", expanded: false))
        #expect(rows[3].content == .container(summary: "{1 key}", expanded: false))
    }

    @Test func expandingAContainerInsertsItsChildrenBelowIt() {
        let result: JSONValue = .object([
            "failing": .array([.string("lint \"vendor\"")]),
            "z": .null,
        ])
        let collapsed = ChatScriptInspectorLogic.jsonTreeRows(result, expanded: [])
        let failingId = collapsed[0].id
        let rows = ChatScriptInspectorLogic.jsonTreeRows(result, expanded: [failingId])
        #expect(rows.map(\.key) == ["failing", "[0]", "z"])
        #expect(rows[0].content == .container(summary: "[1 item]", expanded: true))
        #expect(rows[1].depth == 1)
        #expect(rows[1].content == .scalar("\"lint \\\"vendor\\\"\"", .string))
        #expect(Set(rows.map(\.id)).count == rows.count)
    }

    @Test func scalarRootIsOneRowWithoutAKey() {
        let rows = ChatScriptInspectorLogic.jsonTreeRows(.string("done"), expanded: [])
        #expect(rows.count == 1)
        #expect(rows[0].key == nil)
        #expect(rows[0].content == .scalar("\"done\"", .string))
    }
}
