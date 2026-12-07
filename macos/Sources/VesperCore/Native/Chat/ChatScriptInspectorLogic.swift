import Foundation
import VesperClient

/// Pure pieces of the Turn Inspector's "Scripts" section: which turn to read, the tool-call
/// timing chart, the result's JSON tree and the section's labels.
public enum ChatScriptInspectorLogic {

    // MARK: Which turn

    /// Where the inspector reads the latest turn's run events from.
    public struct TurnSource: Sendable, Equatable {
        public var runId: String
        public var outcome: ChatTurnOutcome
        public var since: String?
        public var until: String?
        public var end: TimeInterval?
        /// The turn is still running, so its events come from the live-events query the screen polls.
        public var live: Bool

        public init(
            runId: String, outcome: ChatTurnOutcome = .done, since: String? = nil, until: String? = nil,
            end: TimeInterval? = nil, live: Bool = false
        ) {
            self.runId = runId; self.outcome = outcome; self.since = since; self.until = until
            self.end = end; self.live = live
        }
    }

    /// The running turn, else the newest finished or ended turn, with the same window the
    /// transcript folds it with (so `ChatTurnActivity.finishedTurn(runId:…)` hits its memo).
    public static func latestTurnSource(
        messages: [API.ChatMessage], running: Bool, currentRunId: String?
    ) -> TurnSource? {
        if running, let runId = currentRunId, !runId.isEmpty {
            return TurnSource(runId: runId, since: ChatTurnActivity.runningSince(for: messages), live: true)
        }
        let windows = ChatTurnActivity.turnWindows(for: messages)
        let ended = ChatTurnActivity.endedTurns(for: messages, running: false)
        for message in messages.reversed() {
            guard let runId = message.runId, !runId.isEmpty else { continue }
            if let window = windows[message.id] {
                return TurnSource(
                    runId: runId, since: window.since, until: message.createdAt,
                    end: APIDate.epoch(message.createdAt)
                )
            }
            if let turn = ended[message.id] {
                return TurnSource(runId: runId, outcome: turn.outcome, since: turn.since, until: turn.until, end: turn.end)
            }
        }
        return nil
    }

    /// The card that starts expanded: the one the person asked to inspect, else the newest.
    public static func defaultExpandedId(scripts: [ChatScriptRun], focusId: String?) -> String? {
        ccChatScriptDefaultExpandedId(scriptIds: scripts.map(\.id), focusId: focusId)
    }

    // MARK: Labels

    /// "4 tool calls · 450 ms" for the section header.
    public static func headerSummary(_ scripts: [ChatScriptRun], now: Date = Date()) -> String {
        let calls = scripts.reduce(0) { $0 + $1.calls.count }
        let ms = scripts.reduce(0) { $0 + ($1.elapsedMs(now: now) ?? 0) }
        return ccChatScriptHeaderSummary(totalCalls: Int64(calls), totalMs: Int64(ms))
    }

    /// "412 ms · 4 calls" on a card's header.
    public static func cardMeta(_ script: ChatScriptRun, now: Date = Date()) -> String {
        ccChatScriptCardMeta(
            callCount: Int64(script.calls.count),
            elapsedMs: script.elapsedMs(now: now).map(Int64.init)
        )
    }

    /// "4 in parallel · cap 8" above the timing chart.
    public static func parallelismLabel(_ script: ChatScriptRun, chart: TimingChart) -> String {
        ccChatScriptParallelismLabel(
            peakParallel: Int64(chart.peakParallel),
            maxParallel: script.maxParallel.map(Int64.init)
        )
    }

    /// "2.1 KB · not truncated" above the result.
    public static func resultLabel(_ script: ChatScriptRun) -> String {
        ccChatScriptResultLabel(
            resultBytes: script.resultBytes.map(Int64.init),
            truncated: script.truncated
        )
    }

    public static func logsLabel(_ logs: [String]) -> String {
        ccChatScriptLogsLabel(count: Int64(logs.count))
    }

    // MARK: Timing chart

    public struct TimingRow: Sendable, Equatable, Identifiable {
        public var id: Int
        public var tool: String
        /// Where the bar starts and how wide it is, as fractions of the chart's span.
        public var start: Double
        public var width: Double
        /// Nil while the call is still running.
        public var durationMs: Int?
        public var untrusted: Bool
        public var failed: Bool
    }

    public struct TimingChart: Sendable, Equatable {
        public var rows: [TimingRow]
        public var totalMs: Int
        /// A round tick near the middle of the axis, or nil when the span is too short for one.
        public var midTickMs: Int?
        /// The most calls that overlapped at any moment.
        public var peakParallel: Int
    }

    public static func timingChart(for script: ChatScriptRun, now: Date = Date()) -> TimingChart {
        let rust = ccChatScriptTimingChart(
            calls: script.calls.map { call in
                CcChatScriptCallInput(
                    id: Int64(call.id),
                    tool: call.tool,
                    startedMs: Int64(call.startedMs),
                    durationMs: call.durationMs.map(Int64.init),
                    done: call.done,
                    ok: call.ok,
                    untrusted: script.isUntrusted(call)
                )
            },
            elapsedMs: script.elapsedMs(now: now).map(Int64.init)
        )
        return TimingChart(
            rows: rust.rows.map {
                TimingRow(
                    id: Int($0.id),
                    tool: $0.tool,
                    start: $0.start,
                    width: $0.width,
                    durationMs: $0.durationMs.map(Int.init),
                    untrusted: $0.untrusted,
                    failed: $0.failed
                )
            },
            totalMs: Int(rust.totalMs),
            midTickMs: rust.midTickMs.map(Int.init),
            peakParallel: Int(rust.peakParallel)
        )
    }

    /// Rounds down to one significant digit (206 → 200, 47 → 40), so the axis reads cleanly.
    static func niceTick(near value: Int) -> Int? {
        ccChatScriptNiceTick(near: Int64(value)).map(Int.init)
    }

    // MARK: Result tree

    public struct JSONTreeRow: Sendable, Equatable, Identifiable {
        public enum ScalarKind: Sendable, Equatable { case string, number, bool, null }
        public enum Content: Sendable, Equatable {
            case container(summary: String, expanded: Bool)
            case scalar(String, ScalarKind)
        }

        /// The value's path from the root; stable across expansions.
        public var id: String
        public var depth: Int
        /// The object key or "[i]" array index; nil for a scalar root.
        public var key: String?
        public var content: Content
    }

    /// The visible rows of `value`, with the containers in `expanded` (by row id) opened.
    public static func jsonTreeRows(_ value: JSONValue, expanded: Set<String>) -> [JSONTreeRow] {
        guard let data = try? JSONEncoder().encode(value),
              let jsonText = String(data: data, encoding: .utf8) else {
            return []
        }
        return ccChatScriptJsonTreeRows(jsonText: jsonText, expandedIds: Array(expanded)).map { row in
            let content: JSONTreeRow.Content = switch row.content {
            case .container(let summary, let isExpanded):
                .container(summary: summary, expanded: isExpanded)
            case .scalar(let text, let kind):
                .scalar(text, mapScalarKind(kind))
            }
            return JSONTreeRow(id: row.id, depth: Int(row.depth), key: row.key, content: content)
        }
    }

    /// "[3 items]" or "{2 keys}"; nil for scalars.
    public static func containerSummary(_ value: JSONValue) -> String? {
        guard let data = try? JSONEncoder().encode(value),
              let jsonText = String(data: data, encoding: .utf8) else {
            return nil
        }
        return ccChatScriptContainerSummary(jsonText: jsonText)
    }

    private static func mapScalarKind(_ kind: CcChatJsonScalarKind) -> JSONTreeRow.ScalarKind {
        switch kind {
        case .string: .string
        case .number: .number
        case .bool: .bool
        case .null: .null
        }
    }
}
