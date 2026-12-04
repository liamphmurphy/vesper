import Foundation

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
        if let focusId, scripts.contains(where: { $0.id == focusId }) { return focusId }
        return scripts.last?.id
    }

    // MARK: Labels

    /// "4 tool calls · 450 ms" for the section header.
    public static func headerSummary(_ scripts: [ChatScriptRun], now: Date = Date()) -> String {
        let calls = scripts.reduce(0) { $0 + $1.calls.count }
        let ms = scripts.reduce(0) { $0 + ($1.elapsedMs(now: now) ?? 0) }
        return "\(calls) tool \(calls == 1 ? "call" : "calls") · \(ChatScriptRun.formatMs(ms))"
    }

    /// "412 ms · 4 calls" on a card's header.
    public static func cardMeta(_ script: ChatScriptRun, now: Date = Date()) -> String {
        let calls = "\(script.calls.count) \(script.calls.count == 1 ? "call" : "calls")"
        guard let ms = script.elapsedMs(now: now) else { return calls }
        return "\(ChatScriptRun.formatMs(ms)) · \(calls)"
    }

    /// "4 in parallel · cap 8" above the timing chart.
    public static func parallelismLabel(_ script: ChatScriptRun, chart: TimingChart) -> String {
        var parts = [chart.peakParallel > 1 ? "\(chart.peakParallel) in parallel" : "one at a time"]
        if let cap = script.maxParallel { parts.append("cap \(cap)") }
        return parts.joined(separator: " · ")
    }

    /// "2.1 KB · not truncated" above the result.
    public static func resultLabel(_ script: ChatScriptRun) -> String {
        var parts: [String] = []
        if let bytes = script.resultBytes { parts.append(ChatScriptRun.formatBytes(bytes)) }
        parts.append(script.truncated ? "truncated" : "not truncated")
        return parts.joined(separator: " · ")
    }

    public static func logsLabel(_ logs: [String]) -> String {
        "\(logs.count) \(logs.count == 1 ? "line" : "lines")"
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

    /// One bar per call on a shared axis from the script's start to its end (or now, or the
    /// last call's end if that is later, since call and script timings come from separate clocks).
    public static func timingChart(for script: ChatScriptRun, now: Date = Date()) -> TimingChart {
        let latestEnd = script.calls.map { $0.startedMs + ($0.durationMs ?? 0) }.max() ?? 0
        let totalMs = max(1, script.elapsedMs(now: now) ?? 0, latestEnd)
        let span = Double(totalMs)
        var intervals: [(start: Int, end: Int)] = []
        let rows = script.calls.map { call -> TimingRow in
            let start = min(max(0, call.startedMs), totalMs)
            let end = call.durationMs.map { min(totalMs, start + max(0, $0)) } ?? totalMs
            intervals.append((start, end))
            return TimingRow(
                id: call.id,
                tool: ChatTurnActivity.bareTool(call.tool),
                start: Double(start) / span,
                width: Double(end - start) / span,
                durationMs: call.durationMs,
                untrusted: script.isUntrusted(call),
                failed: call.done && !call.ok
            )
        }
        return TimingChart(
            rows: rows,
            totalMs: totalMs,
            midTickMs: niceTick(near: totalMs / 2),
            peakParallel: peakOverlap(intervals)
        )
    }

    /// Rounds down to one significant digit (206 → 200, 47 → 40), so the axis reads cleanly.
    static func niceTick(near value: Int) -> Int? {
        guard value >= 1 else { return nil }
        var step = 1
        while step * 10 <= value { step *= 10 }
        return value / step * step
    }

    private static func peakOverlap(_ intervals: [(start: Int, end: Int)]) -> Int {
        // An instant call (start == end) still ran, so it counts as open at its start.
        var edges: [(at: Int, delta: Int)] = []
        for interval in intervals {
            edges.append((interval.start, 1))
            edges.append((max(interval.end, interval.start + 1), -1))
        }
        // Ends sort before starts at the same instant: back-to-back calls didn't overlap.
        edges.sort { $0.at != $1.at ? $0.at < $1.at : $0.delta < $1.delta }
        var open = 0
        var peak = 0
        for edge in edges {
            open += edge.delta
            peak = max(peak, open)
        }
        return peak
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

    /// The visible rows of `value`, with the containers in `expanded` (by row id) opened. The root
    /// container itself has no row: its members are the top level, as in the mockup.
    public static func jsonTreeRows(_ value: JSONValue, expanded: Set<String>) -> [JSONTreeRow] {
        var rows: [JSONTreeRow] = []
        if let members = children(of: value), !members.isEmpty {
            appendChildren(members, parentId: "$", depth: 0, expanded: expanded, into: &rows)
        } else {
            rows.append(row(id: "$", depth: 0, key: nil, value: value, expanded: expanded))
        }
        return rows
    }

    /// "[3 items]" or "{2 keys}"; nil for scalars.
    public static func containerSummary(_ value: JSONValue) -> String? {
        switch value {
        case .array(let items): return items.count == 1 ? "[1 item]" : "[\(items.count) items]"
        case .object(let fields): return fields.count == 1 ? "{1 key}" : "{\(fields.count) keys}"
        default: return nil
        }
    }

    private static func children(of value: JSONValue) -> [(key: String, value: JSONValue)]? {
        switch value {
        case .array(let items): return items.enumerated().map { (key: "[\($0.offset)]", value: $0.element) }
        // JSON objects arrive as dictionaries, so key order is lost; sorting keeps it stable.
        case .object(let fields): return fields.sorted { $0.key < $1.key }.map { (key: $0.key, value: $0.value) }
        default: return nil
        }
    }

    private static func appendChildren(
        _ members: [(key: String, value: JSONValue)], parentId: String, depth: Int,
        expanded: Set<String>, into rows: inout [JSONTreeRow]
    ) {
        for child in members {
            // The unit separator can't appear in a key's display, so paths never collide.
            let id = parentId + "\u{1F}" + child.key
            let r = row(id: id, depth: depth, key: child.key, value: child.value, expanded: expanded)
            rows.append(r)
            if case .container(_, true) = r.content, let grandchildren = children(of: child.value) {
                appendChildren(grandchildren, parentId: id, depth: depth + 1, expanded: expanded, into: &rows)
            }
        }
    }

    private static func row(id: String, depth: Int, key: String?, value: JSONValue, expanded: Set<String>) -> JSONTreeRow {
        let content: JSONTreeRow.Content
        switch value {
        case .array(let items) where items.isEmpty:
            content = .scalar("[]", .null)
        case .object(let fields) where fields.isEmpty:
            content = .scalar("{}", .null)
        case .array, .object:
            content = .container(summary: containerSummary(value) ?? "", expanded: expanded.contains(id))
        case .string(let s):
            content = .scalar(quoted(s), .string)
        case .int(let n):
            content = .scalar(String(n), .number)
        case .double(let d):
            content = .scalar(String(d), .number)
        case .bool(let b):
            content = .scalar(b ? "true" : "false", .bool)
        case .null:
            content = .scalar("null", .null)
        }
        return JSONTreeRow(id: id, depth: depth, key: key, content: content)
    }

    private static func quoted(_ s: String) -> String {
        let escaped = s
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
            .replacingOccurrences(of: "\n", with: "\\n")
        return "\"\(escaped)\""
    }
}
