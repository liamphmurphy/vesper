import Foundation
import VesperClient

// MARK: - Code Mode scripts (`run_script`)

/// How a `run_script` call ended (`codemode.Status` in `server/internal/codemode`), or
/// `running` until its finished event arrives.
public enum ChatScriptStatus: String, Sendable, Equatable, Hashable {
    case running
    case ok
    case runtimeError = "runtime_error"
    case syntaxError = "syntax_error"
    case timeout
    case limitExceeded = "limit_exceeded"
    case cancelled

    public var failed: Bool { self != .running && self != .ok }

    init(_ status: TaScriptStatus) {
        switch status {
        case .running: self = .running
        case .ok: self = .ok
        case .runtimeError: self = .runtimeError
        case .syntaxError: self = .syntaxError
        case .timeout: self = .timeout
        case .limitExceeded: self = .limitExceeded
        case .cancelled: self = .cancelled
        }
    }

    var ta: TaScriptStatus {
        switch self {
        case .running: .running
        case .ok: .ok
        case .runtimeError: .runtimeError
        case .syntaxError: .syntaxError
        case .timeout: .timeout
        case .limitExceeded: .limitExceeded
        case .cancelled: .cancelled
        }
    }
}

/// One tool call a script made, from its `script` run events with `phase: "call"`.
public struct ChatScriptCall: Sendable, Equatable, Identifiable {
    public var id: Int
    public var tool: String
    /// The call's arguments as the server clipped them (at most 200 characters of JSON).
    public var args: String?
    /// When the call started, from the start of the script.
    public var startedMs: Int
    public var durationMs: Int?
    public var done: Bool
    public var ok: Bool
    public var error: String?

    public init(
        id: Int, tool: String, args: String? = nil, startedMs: Int = 0, durationMs: Int? = nil,
        done: Bool = false, ok: Bool = false, error: String? = nil
    ) {
        self.id = id; self.tool = tool; self.args = args; self.startedMs = startedMs
        self.durationMs = durationMs; self.done = done; self.ok = ok; self.error = error
    }

    init(_ c: TaScriptCall) {
        self.init(
            id: Int(c.id),
            tool: c.tool,
            args: c.args,
            startedMs: Int(c.startedMs),
            durationMs: c.durationMs.map(Int.init),
            done: c.done,
            ok: c.ok,
            error: c.error
        )
    }
}

/// A `run_script` call as the server reported it (`server/internal/agentapi/codemode.go`).
/// Harnesses never see the calls inside a script, so these events are the only record of
/// them on every harness.
public struct ChatScriptRun: Sendable, Equatable, Identifiable {
    public var id: String
    public var code: String
    public var status: ChatScriptStatus
    public var calls: [ChatScriptCall]
    public var startedAt: TimeInterval?
    public var durationMs: Int?
    public var timeoutMs: Int?
    public var maxToolCalls: Int?
    public var maxParallel: Int?
    public var error: String?
    /// The script read content from outside the workspace (web pages, mail, PR threads…).
    public var tainted: Bool
    /// The tools that made it `tainted`.
    public var taintSources: [String]
    /// The result was cut to the sandbox's 16 KB limit before the agent saw it.
    public var truncated: Bool
    public var logs: [String]
    /// The script's return value, when the server kept it (at most 8 KB).
    public var result: JSONValue?
    /// The start of a larger result, as text.
    public var resultPreview: String?
    public var resultBytes: Int?

    public init(
        id: String, code: String = "", status: ChatScriptStatus = .running, calls: [ChatScriptCall] = [],
        startedAt: TimeInterval? = nil, durationMs: Int? = nil, timeoutMs: Int? = nil,
        maxToolCalls: Int? = nil, maxParallel: Int? = nil, error: String? = nil, tainted: Bool = false,
        taintSources: [String] = [], truncated: Bool = false, logs: [String] = [], result: JSONValue? = nil,
        resultPreview: String? = nil, resultBytes: Int? = nil
    ) {
        self.id = id; self.code = code; self.status = status; self.calls = calls
        self.startedAt = startedAt; self.durationMs = durationMs; self.timeoutMs = timeoutMs
        self.maxToolCalls = maxToolCalls; self.maxParallel = maxParallel; self.error = error
        self.tainted = tainted; self.taintSources = taintSources; self.truncated = truncated
        self.logs = logs; self.result = result; self.resultPreview = resultPreview; self.resultBytes = resultBytes
    }

    init(_ r: TaScriptRun) {
        let decodedResult: JSONValue? = r.resultJson.flatMap { raw in
            guard let data = raw.data(using: .utf8) else { return nil }
            return try? JSONDecoder().decode(JSONValue.self, from: data)
        }
        self.init(
            id: r.id,
            code: r.code,
            status: ChatScriptStatus(r.status),
            calls: r.calls.map(ChatScriptCall.init),
            startedAt: r.startedAt,
            durationMs: r.durationMs.map(Int.init),
            timeoutMs: r.timeoutMs.map(Int.init),
            maxToolCalls: r.maxToolCalls.map(Int.init),
            maxParallel: r.maxParallel.map(Int.init),
            error: r.error,
            tainted: r.tainted,
            taintSources: r.taintSources,
            truncated: r.truncated,
            logs: r.logs,
            result: decodedResult,
            resultPreview: r.resultPreview,
            resultBytes: r.resultBytes.map(Int.init)
        )
    }

    public var isRunning: Bool { status == .running }
    public var runningCallCount: Int { calls.filter { !$0.done }.count }
    public var doneCallCount: Int { calls.filter(\.done).count }
    public var codeLines: [String] {
        code.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
    }

    /// The line the sandbox blamed, from the "(line N)" it appends to script errors.
    public var errorLine: Int? {
        error.flatMap { taScriptSplitErrorLine(error: $0).line.map(Int.init) }
    }

    /// The error without its "(line N)" suffix, which the UI shows separately.
    public var errorMessage: String? {
        guard let error, !error.isEmpty else { return nil }
        return taScriptSplitErrorLine(error: error).message
    }

    /// Whether `call` returned outside content, which the agent must treat as data.
    public func isUntrusted(_ call: ChatScriptCall) -> Bool {
        taintSources.contains(ChatTurnActivity.bareTool(call.tool))
    }

    /// Milliseconds the script has run: its reported duration once finished, else since it started.
    public func elapsedMs(now: Date) -> Int? {
        taScriptElapsedMs(
            durationMs: durationMs.map(Int64.init),
            startedAt: startedAt,
            nowEpoch: now.timeIntervalSince1970
        ).map(Int.init)
    }

    /// One line for a step row: "4 calls · 412 ms · 2.1 KB", or "runtime_error · line 3".
    public var summary: String {
        taScriptSummary(
            status: status.ta,
            totalCalls: Int64(calls.count),
            runningCalls: Int64(runningCallCount),
            doneCalls: Int64(doneCallCount),
            durationMs: durationMs.map(Int64.init),
            resultBytes: resultBytes.map(Int64.init),
            error: error
        )
    }

    public static func formatMs(_ ms: Int) -> String {
        taScriptFormatMs(ms: Int64(ms))
    }

    /// A running clock, "0.4s": tenths while short, since most scripts finish in a few seconds.
    public static func formatClock(_ ms: Int) -> String {
        taScriptFormatClock(ms: Int64(ms))
    }

    /// The working card's "0.4s / 15s": how long the script has run against its timeout.
    public func clockLabel(now: Date) -> String? {
        taScriptClockLabel(
            durationMs: durationMs.map(Int64.init),
            startedAt: startedAt,
            timeoutMs: timeoutMs.map(Int64.init),
            nowEpoch: now.timeIntervalSince1970
        )
    }

    public static func formatBytes(_ bytes: Int) -> String {
        taScriptFormatBytes(bytes: Int64(bytes))
    }
}

/// Folds a turn's `script` run events into `ChatScriptRun`s and pairs each with the harness's
/// `run_script` tool call, in order, backed by `rust/vesper-client` (`store::turn_activity::script`).
struct ChatScriptFold {
    private var events: [TaRunEvent] = []
    private(set) var order: [String] = []
    private(set) var byId: [String: ChatScriptRun] = [:]
    /// `run_script` tool-call keys (event seqs) → the script they ran.
    private(set) var scriptForCall: [Int: String] = [:]

    var scripts: [ChatScriptRun] { order.compactMap { byId[$0] } }

    mutating func noteToolCall(key: Int, tool: String) {
        let payload: [String: JSONValue] = ["tool": .string(tool)]
        events.append(TaRunEvent(
            seq: Int64(key),
            eventType: "tool_call",
            at: "",
            payloadJson: Self.encodeJSON(payload)
        ))
        refresh()
    }

    mutating func ingest(_ payload: [String: JSONValue], at: TimeInterval) {
        let iso = ISO8601DateFormatter().string(from: Date(timeIntervalSince1970: at))
        events.append(TaRunEvent(
            seq: Int64(events.count + 1),
            eventType: "script",
            at: iso,
            payloadJson: Self.encodeJSON(payload)
        ))
        refresh()
    }

    private mutating func refresh() {
        let folded = taFoldScriptRuns(events: events)
        let runs = folded.scripts.map(ChatScriptRun.init)
        order = runs.map(\.id)
        byId = Dictionary(uniqueKeysWithValues: runs.map { ($0.id, $0) })
        scriptForCall = Dictionary(uniqueKeysWithValues: folded.pairings.map { (Int($0.callKey), $0.scriptId) })
    }

    private static func encodeJSON(_ payload: [String: JSONValue]) -> String {
        guard let data = try? JSONEncoder().encode(payload),
              let str = String(data: data, encoding: .utf8) else { return "{}" }
        return str
    }
}
