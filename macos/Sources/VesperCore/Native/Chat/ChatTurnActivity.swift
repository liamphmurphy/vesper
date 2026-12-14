import Foundation
import VesperClient

// MARK: - Live Turn Activity Folding (`rust/vesper-client`, `store::turn_activity`)

extension ChatRunEvent {
    public init(_ event: API.RunEvent) {
        self.init(seq: event.seq, type: event.type.rawValue, at: event.at, payload: event.payload)
    }
}

public typealias ChatStepState = TaStepState
public typealias ChatIntentTag = TaIntentTag
public typealias ChatSubagentState = TaSubagentState

/// Live or finished inline worker lane folded from `subagent: true` run events.
public typealias ChatSubagentLane = TaSubagentLane

extension TaSubagentLane: Identifiable {}

/// Mid-turn decision narration emitted by a persona before switching approaches or noting a surprise.
public typealias ChatDecisionNarration = TaDecisionNarration

/// Activity scene kind raw value and human-readable status phrase.
public typealias ChatStatusInfo = TaStatusInfo

extension TaStatusInfo {
    /// The scene to draw; an unknown kind draws the thinking scene.
    public var sceneKind: ActivitySceneKind {
        ActivitySceneKind(rawValue: kind) ?? .thinking
    }
}

public typealias ChatTurnStep = TaTurnStep

extension TaTurnStep {
    public var sceneKind: ActivitySceneKind? {
        kind.flatMap(ActivitySceneKind.init(rawValue:))
    }
}

/// One answered turn's event window; `followup` marks a turn no person's message started (e.g. image reaction).
public typealias ChatTurnWindow = TaTurnWindow

/// How a finished turn ended: with a reply, an error, or the person stopping/interrupting it.
public typealias ChatTurnOutcome = TaTurnOutcome

/// Coarse timing phase of a turn, used to reset the live timer across transitions and
/// accumulate pure thinking time separately from tool execution and reply streaming.
public typealias ChatTurnTimingPhase = TaTurnTimingPhase

/// One completed reasoning (`kind == "thinking"`) block emitted during a turn.
public typealias ChatThinkingBlock = TaThinkingBlock

extension TaThinkingBlock: Identifiable {
    public var id: Int64 { seq }
}

/// Summary of a turn's plan checklist (any harness's, see `planSnapshot`) for the pinned composer bar.
public typealias ChatPlanProgress = TaPlanProgress

/// A memory entry created, updated, or forgotten during a finished turn (`save_memory`,
/// `update_memory`, `forget_memory`), surfaced inline under the reply with Edit/Undo actions.
public typealias ChatMemoryDiff = TaMemoryDiff

extension TaMemoryDiff: Identifiable {
    public typealias Action = TaMemoryDiffAction

    public var type: String? { memoryType }
}

/// One locally recalled context source injected into a turn by the Auto-RAG pre-pass.
public typealias ChatRecalledContextItem = TaRecalledContextItem

extension TaRecalledContextItem: Identifiable {}

/// Summary of the local Auto-RAG recall pass for one turn.
public typealias ChatRecalledContext = TaRecalledContext

/// A finished turn's folded steps, duration, pure thinking time, thinking blocks, memory changes, recalled context, and subagents.
public typealias ChatFinishedTurn = TaFinishedTurn

extension TaFinishedTurn {
    public func script(for step: ChatTurnStep) -> ChatScriptRun? {
        guard let id = step.scriptId else { return nil }
        return scripts.first { $0.id == id }
    }
}

/// Remembered `ChatTurnActivity.finishedTurn(runId:…)` results. Bounded: cleared whole when full,
/// since a chat shows at most a few hundred turns and a refold after clearing is cheap.
@MainActor
public final class ChatFinishedTurnMemo {
    public static let shared = ChatFinishedTurnMemo()

    /// The events inside a turn's window. Run events are append-only and keyed by `seq`, so the
    /// count, the seq range and the seq sum change whenever the window's events do.
    struct Window: Hashable {
        var count = 0
        var firstSeq = Int.max
        var lastSeq = Int.min
        var seqSum = 0

        mutating func add(seq: Int) {
            count += 1
            firstSeq = min(firstSeq, seq)
            lastSeq = max(lastSeq, seq)
            seqSum &+= seq
        }
    }

    struct Key: Hashable {
        var runId: String
        var outcome: ChatTurnOutcome
        var since: String?
        var until: String?
        var end: TimeInterval?
        var window: Window
    }

    private let capacity: Int
    private(set) var results: [Key: ChatFinishedTurn] = [:]
    /// Folds computed (cache misses); tests read it to prove a hit.
    public private(set) var foldCount = 0

    public init(capacity: Int = 512) {
        self.capacity = capacity
    }

    func store(_ turn: ChatFinishedTurn, for key: Key) {
        foldCount += 1
        if results.count >= capacity { results.removeAll(keepingCapacity: true) }
        results[key] = turn
    }
}

/// A turn that ended without a reply (failed system notice or stopped/interrupted user message).
public typealias ChatEndedTurn = TaEndedTurn

/// Two-tier heartbeat liveness state derived from real command output timestamps.
public typealias ChatGateLiveness = TaGateLiveness

/// Inline runner environment chip or warning banner folded from lifecycle events
/// (`services_ready`, `services_recovered`, `services_failed`, `services_skipped`, `docker_unavailable`).
public typealias ChatRunnerNotice = TaRunnerNotice

extension TaRunnerNotice: Identifiable {
    public typealias Kind = TaRunnerNoticeKind
    public typealias Tone = TaRunnerNoticeTone
}

public typealias ChatPRGateSubcommand = TaPrGateSubcommand

extension TaPrGateSubcommand: Identifiable {
    public init(from api: API.PRGateSubcommand, index: Int) {
        self.init(
            id: "\(index):\(api.name)",
            name: api.name,
            command: api.command,
            status: taPrGateCheckStatusFromRaw(raw: api.status.rawValue),
            durationMs: api.durationMs.map(Int64.init),
            progressLabel: api.progressLabel,
            progressDone: api.progressDone.map(Int64.init),
            progressTotal: api.progressTotal.map(Int64.init),
            activeDetail: api.activeDetail,
            outcome: api.outcome,
            causeCode: api.causeCode,
            retried: api.retried ?? false
        )
    }
}

public typealias ChatPRGateCheck = TaPrGateCheck

extension TaPrGateCheck: Identifiable {
    public init(from api: API.PRGateCheckResult) {
        let parsedSubs = (api.subcommands ?? []).enumerated().map { idx, sub in
            ChatPRGateSubcommand(from: sub, index: idx)
        }
        let startedEpoch = api.startedAt.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
        let lastOutputEpoch = api.lastOutputAt.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
        self.init(
            id: api.id,
            name: api.name,
            tier: Int64(api.tier),
            category: api.category,
            status: taPrGateCheckStatusFromRaw(raw: api.status.rawValue),
            summary: api.summary,
            detail: api.detail,
            command: api.command,
            source: api.source,
            durationMs: api.durationMs.map(Int64.init),
            blocking: api.blocking,
            startedAt: startedEpoch,
            lastOutputAt: lastOutputEpoch,
            progressLabel: api.progressLabel,
            progressDone: api.progressDone.map(Int64.init),
            progressTotal: api.progressTotal.map(Int64.init),
            activeDetail: api.activeDetail,
            tailLines: api.tailLines ?? [],
            tailTotalLines: Int64(api.tailTotalLines ?? (api.tailLines?.count ?? 0)),
            reused: api.reused ?? (api.summary?.contains("(reused") == true),
            subcommands: parsedSubs,
            outcome: api.outcome,
            causeCode: api.causeCode,
            retried: api.retried ?? false
        )
    }
}

public typealias ChatPRGateCheckStatus = TaPrGateCheckStatus

public typealias ChatPRGateLiveState = TaPrGateLiveState

public typealias ChatTurnActivity = TaTurnActivity

extension TaTurnActivity {
    public typealias Phase = TaActivePhase

    public static let nextStepAfterMs = 8_000
    public static let quietAfterMs = 120_000
    public static let quietRunningMs = 300_000
    public static let longTurnUsageRefreshIntervalMs = 60_000
    public static let replyBlockTool = "reply_block"
    public static let nextStepKey = "next-step"

    /// The script still running, which the working card shows call by call.
    public var activeScript: ChatScriptRun? { scripts.last { $0.isRunning() } }

    public static func statusOf(tool rawTool: String, input: JSONValue) -> ChatStatusInfo {
        taStatusOfTool(rawTool: rawTool, inputJson: encodeJSON(input))
    }

    /// Extracts a concise, human-scannable concrete target (filename, search pattern, command, URL,
    /// page path, or subagent batch summary) from a tool call's input payload.
    public static func targetOf(tool rawTool: String, input: JSONValue) -> String? {
        taTargetOfTool(rawTool: rawTool, inputJson: encodeJSON(input))
    }

    // MARK: Turn Windows & History

    /// Each turn's last assistant reply gets the window of events between the turn's start
    /// and the next one's. A turn starts at a user message, or right after an earlier turn's
    /// reply when the assistant replies again on its own (a different run turn, e.g. reacting
    /// to generated images). Mid-turn steer messages keep the active turn's window open.
    public static func turnWindows(for messages: [API.ChatMessage]) -> [String: ChatTurnWindow] {
        let entries = taTurnWindows(messages: messages.map(\.taInput))
        return Dictionary(uniqueKeysWithValues: entries.map { ($0.messageId, $0.window) })
    }

    /// Where the running turn's events start: the newest message. That is the person's message
    /// for a turn they started (walking back over mid-turn steers), or the previous reply/note
    /// for a turn the assistant takes on its own, so earlier turns' opening line and steps
    /// aren't shown again.
    public static func runningSince(for messages: [API.ChatMessage]) -> String? {
        taRunningSince(messages: messages.map(\.taInput))
    }

    /// Request for the currently running turn's events. Scoping by `since` keeps 1.5s live polling
    /// small and prevents long multi-turn chat runs (>1000 events) from pushing the active turn out
    /// of the response window.
    public static func liveEventsRequest(runId: String, since: String?) -> APIRequest<API.RunEventList> {
        let trimmed = since?.trimmingCharacters(in: .whitespacesAndNewlines)
        return API.listRunEvents(id: runId, since: trimmed?.isEmpty == false ? trimmed : nil)
    }

    /// Turns that ended without a reply, keyed by the message the strip attaches to. A failed
    /// turn leaves a system message with `turnSeq` (keyed by that message); a stopped or
    /// interrupted turn attaches to the unanswered user message until the next one. While
    /// `running` is true, the newest unanswered message is the live turn.
    public static func endedTurns(for messages: [API.ChatMessage], running: Bool) -> [String: ChatEndedTurn] {
        let entries = taEndedTurns(messages: messages.map(\.taInput), running: running)
        return Dictionary(uniqueKeysWithValues: entries.map { ($0.messageId, $0.ended) })
    }

    /// Deduplicated, order-preserving run IDs referenced by finished or ended turns in `messages`.
    public static func historicalRunIds(
        for messages: [API.ChatMessage],
        turnWindows: [String: ChatTurnWindow],
        endedTurns: [String: ChatEndedTurn]
    ) -> [String] {
        taHistoricalRunIds(
            messages: messages.map(\.taInput),
            windowMessageIds: Array(turnWindows.keys),
            endedMessageIds: Array(endedTurns.keys)
        )
    }

    public static func fold(events: [ChatRunEvent], since: String? = nil, until: String? = nil, now: Date = Date()) -> ChatTurnActivity {
        taFoldTurnActivity(
            events: events.map(\.ta),
            since: since,
            until: until,
            nowEpoch: now.timeIntervalSince1970
        )
    }

    /// A finished turn's steps, duration, pure thinking time, thinking blocks, and subagents.
    /// Plain replies with only bookkeeping/reply blocks return empty steps (so no working strip
    /// renders) while still preserving `thinkingDurationMs` and `thinkingBlocks` when events exist.
    public static func finishedTurn(
        events: [ChatRunEvent],
        outcome: ChatTurnOutcome,
        since: String? = nil,
        until: String? = nil,
        end: TimeInterval? = nil
    ) -> ChatFinishedTurn {
        taFoldFinishedTurn(
            events: events.map(\.ta),
            outcome: outcome,
            since: since,
            until: until,
            end: end
        )
    }

    /// `finishedTurn` over raw API events, remembered per turn window. History cards call this
    /// from their view bodies, which re-run on every store update; a chat run is shared by all
    /// its turns, so each live-events refetch would otherwise re-fold every finished reply.
    /// Only events inside `since…until` can change the result, so the key fingerprints just those:
    /// new events after a finished turn keep its cached fold.
    @MainActor
    public static func finishedTurn(
        runId: String,
        events: [API.RunEvent],
        outcome: ChatTurnOutcome,
        since: String? = nil,
        until: String? = nil,
        end: TimeInterval? = nil,
        memo: ChatFinishedTurnMemo = .shared
    ) -> ChatFinishedTurn {
        let minEpoch = since.map(APIDate.epoch) ?? 0
        let maxEpoch = until.map(APIDate.epoch) ?? Double.infinity
        var window = ChatFinishedTurnMemo.Window()
        for e in events {
            let at = APIDate.epoch(e.at)
            if at < minEpoch || at > maxEpoch { continue }
            window.add(seq: e.seq)
        }
        let key = ChatFinishedTurnMemo.Key(runId: runId, outcome: outcome, since: since, until: until, end: end, window: window)
        if let hit = memo.results[key] { return hit }
        let turn = finishedTurn(events: events.map(ChatRunEvent.init), outcome: outcome, since: since, until: until, end: end)
        memo.store(turn, for: key)
        return turn
    }

    /// Parses successful `save_memory`, `update_memory`, and `forget_memory` calls into inline diff pills.
    public static func extractMemoryDiffs(from calls: [ChatToolCall]) -> [ChatMemoryDiff] {
        taExtractMemoryDiffs(calls: calls.map(\.ta))
    }

    /// Delay (ms) before the first mid-turn usage/quota refresh should fire for a running turn.
    /// Waits until the turn has been running for `intervalMs` (60s), or returns `0` if already past.
    public static func longTurnUsageRefreshDelayMs(
        sinceEpochMs: Int?,
        nowEpochMs: Int,
        intervalMs: Int = longTurnUsageRefreshIntervalMs
    ) -> Int {
        Int(taLongTurnUsageRefreshDelayMs(
            sinceEpochMs: sinceEpochMs.map(Int64.init),
            nowEpochMs: Int64(nowEpochMs),
            intervalMs: Int64(intervalMs)
        ))
    }

    public static func formatSpan<Ms: BinaryInteger>(ms: Ms) -> String {
        taFormatSpan(ms: Int64(ms))
    }

    // MARK: JSON Encoding Helper

    fileprivate static func encodeJSON<T: Encodable>(_ value: T) -> String {
        guard let data = try? JSONEncoder().encode(value),
              let str = String(data: data, encoding: .utf8) else { return "{}" }
        return str
    }
}

// MARK: - Rust FFI Conversions

private extension ChatRunEvent {
    var ta: TaRunEvent {
        TaRunEvent(
            seq: Int64(seq),
            eventType: type,
            at: at,
            payloadJson: ChatTurnActivity.encodeJSON(payload)
        )
    }
}

private extension ChatToolCall {
    var ta: TaToolCall {
        TaToolCall(
            key: Int64(key),
            tool: tool,
            inputJson: ChatTurnActivity.encodeJSON(input),
            done: done,
            output: output,
            failed: failed
        )
    }
}

private extension API.ChatMessage {
    var taInput: TaChatMessageInput {
        TaChatMessageInput(
            id: id,
            role: role.rawValue,
            createdAt: createdAt,
            runId: runId,
            turnSeq: turnSeq.map(Int64.init)
        )
    }
}
