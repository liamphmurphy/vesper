import Foundation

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

    public var isRunning: Bool { status == .running }
    public var runningCallCount: Int { calls.filter { !$0.done }.count }
    public var doneCallCount: Int { calls.filter(\.done).count }
    public var codeLines: [String] {
        code.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
    }

    /// The line the sandbox blamed, from the "(line N)" it appends to script errors.
    public var errorLine: Int? { error.flatMap { Self.splitLine($0).line } }

    /// The error without its "(line N)" suffix, which the UI shows separately.
    public var errorMessage: String? {
        guard let error, !error.isEmpty else { return nil }
        return Self.splitLine(error).message
    }

    /// Whether `call` returned outside content, which the agent must treat as data.
    public func isUntrusted(_ call: ChatScriptCall) -> Bool {
        taintSources.contains(ChatTurnActivity.bareTool(call.tool))
    }

    /// Milliseconds the script has run: its reported duration once finished, else since it started.
    public func elapsedMs(now: Date) -> Int? {
        if let durationMs { return durationMs }
        guard let startedAt else { return nil }
        return max(0, Int(((now.timeIntervalSince1970 - startedAt) * 1000).rounded()))
    }

    /// One line for a step row: "4 calls · 412 ms · 2.1 KB", or "runtime_error · line 3".
    public var summary: String {
        switch status {
        case .running:
            return calls.isEmpty ? "starting" : "\(runningCallCount) running · \(doneCallCount) done"
        case .ok:
            var parts = ["\(calls.count) \(calls.count == 1 ? "call" : "calls")"]
            if let durationMs { parts.append(Self.formatMs(durationMs)) }
            if let resultBytes { parts.append(Self.formatBytes(resultBytes)) }
            return parts.joined(separator: " · ")
        default:
            if let errorLine { return "\(status.rawValue) · line \(errorLine)" }
            return status.rawValue
        }
    }

    public static func formatMs(_ ms: Int) -> String {
        ms < 1000 ? "\(ms) ms" : ChatTurnActivity.formatSpan(ms: ms)
    }

    /// A running clock, "0.4s": tenths while short, since most scripts finish in a few seconds.
    public static func formatClock(_ ms: Int) -> String {
        ms < 10_000 ? String(format: "%.1fs", Double(ms) / 1000) : ChatTurnActivity.formatSpan(ms: ms)
    }

    /// The working card's "0.4s / 15s": how long the script has run against its timeout.
    public func clockLabel(now: Date) -> String? {
        guard let elapsed = elapsedMs(now: now) else { return nil }
        let shown = Self.formatClock(elapsed)
        guard let timeoutMs else { return shown }
        return "\(shown) / \(ChatTurnActivity.formatSpan(ms: timeoutMs))"
    }

    public static func formatBytes(_ bytes: Int) -> String {
        if bytes < 1024 { return "\(bytes) B" }
        let kb = Double(bytes) / 1024
        if kb < 1024 { return kb < 10 ? String(format: "%.1f KB", kb) : "\(Int(kb.rounded())) KB" }
        return String(format: "%.1f MB", kb / 1024)
    }

    private static func splitLine(_ error: String) -> (message: String, line: Int?) {
        let trimmed = error.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasSuffix(")"), let open = trimmed.range(of: " (line ", options: .backwards),
              let line = Int(trimmed[open.upperBound..<trimmed.index(before: trimmed.endIndex)])
        else { return (trimmed, nil) }
        return (String(trimmed[..<open.lowerBound]), line)
    }
}

/// Folds a turn's `script` run events into `ChatScriptRun`s and pairs each with the harness's
/// `run_script` tool call, in order: the server writes a script's events while the call runs,
/// and nothing else ties the two together.
struct ChatScriptFold {
    private(set) var order: [String] = []
    private(set) var byId: [String: ChatScriptRun] = [:]
    /// `run_script` tool-call keys (event seqs) → the script they ran.
    private(set) var scriptForCall: [Int: String] = [:]
    private var unpairedCalls: [Int] = []
    private var unpairedScripts: [String] = []

    var scripts: [ChatScriptRun] { order.compactMap { byId[$0] } }

    mutating func noteToolCall(key: Int, tool: String) {
        guard ChatTurnActivity.bareTool(tool) == "run_script" else { return }
        if unpairedScripts.isEmpty {
            unpairedCalls.append(key)
        } else {
            scriptForCall[key] = unpairedScripts.removeFirst()
        }
    }

    mutating func ingest(_ payload: [String: JSONValue], at: TimeInterval) {
        guard let id = payload["script_id"]?.stringValue, !id.isEmpty else { return }
        var run = byId[id] ?? {
            order.append(id)
            if unpairedCalls.isEmpty {
                unpairedScripts.append(id)
            } else {
                scriptForCall[unpairedCalls.removeFirst()] = id
            }
            return ChatScriptRun(id: id, startedAt: at)
        }()
        switch payload["phase"]?.stringValue {
        case "started":
            run.code = payload["code"]?.stringValue ?? run.code
            run.startedAt = at
            run.timeoutMs = Self.int(payload["timeout_ms"])
            run.maxToolCalls = Self.int(payload["max_tool_calls"])
            run.maxParallel = Self.int(payload["max_parallel"])
        case "call":
            guard let callId = Self.int(payload["call_id"]) else { break }
            var call = run.calls.first(where: { $0.id == callId })
                ?? ChatScriptCall(id: callId, tool: payload["tool"]?.stringValue ?? "")
            call.startedMs = Self.int(payload["started_ms"]) ?? call.startedMs
            if case .bool(true) = payload["done"] {
                call.done = true
                if case .bool(let ok) = payload["ok"] { call.ok = ok }
                call.durationMs = Self.int(payload["duration_ms"])
                call.error = payload["error"]?.stringValue.flatMap { $0.isEmpty ? nil : $0 }
            } else {
                call.args = payload["args"]?.stringValue
            }
            if let idx = run.calls.firstIndex(where: { $0.id == callId }) {
                run.calls[idx] = call
            } else {
                run.calls.append(call)
                run.calls.sort { $0.id < $1.id }
            }
        case "finished":
            run.status = ChatScriptStatus(rawValue: payload["status"]?.stringValue ?? "") ?? .runtimeError
            run.durationMs = Self.int(payload["duration_ms"])
            run.error = payload["error"]?.stringValue.flatMap { $0.isEmpty ? nil : $0 }
            if case .bool(let tainted) = payload["tainted"] { run.tainted = tainted }
            if case .array(let sources) = payload["taint_sources"] { run.taintSources = sources.compactMap(\.stringValue) }
            if case .bool(let truncated) = payload["truncated"] { run.truncated = truncated }
            if case .array(let logs) = payload["logs"] { run.logs = logs.compactMap(\.stringValue) }
            run.result = payload["result"]
            run.resultPreview = payload["result_preview"]?.stringValue
            run.resultBytes = Self.int(payload["result_bytes"])
            // A stopped turn leaves calls without a finished event; they won't finish now.
            for idx in run.calls.indices where !run.calls[idx].done {
                run.calls[idx].done = true
            }
        default:
            break
        }
        byId[id] = run
    }

    private static func int(_ value: JSONValue?) -> Int? {
        switch value {
        case .int(let n): n
        case .double(let d) where d.isFinite: Int(d.rounded())
        default: nil
        }
    }
}
