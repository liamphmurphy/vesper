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

extension TaSubagentLane: Identifiable {
    public var hasDiffStats: Bool { filesChanged > 0 || linesAdded > 0 || linesRemoved > 0 }
    public var hasMergeConflict: Bool { mergeStatus == "conflict" || !conflictFiles.isEmpty }
    public var displayName: String { ccChatSubagentDisplayName(lane: self) }
}

/// Mid-turn decision narration emitted by a persona before switching approaches or noting a surprise.
public typealias ChatDecisionNarration = TaDecisionNarration

extension TaDecisionNarration {
    public init(text: String, tag: ChatIntentTag? = nil) {
        self.init(text: text, tag: tag, at: 0)
    }
}

public typealias ChatStatusInfo = TaStatusInfo

extension TaStatusInfo {
    public init(kind: ActivitySceneKind, phrase: String) {
        self.init(kind: kind.rawValue, phrase: phrase)
    }

    /// The scene the status draws; an unknown raw kind draws as thinking.
    public var sceneKind: ActivitySceneKind { ActivitySceneKind(rawValue: kind) ?? .thinking }
}

public typealias ChatTurnStep = TaTurnStep

extension TaTurnStep {
    public var sceneKind: ActivitySceneKind? {
        kind.flatMap(ActivitySceneKind.init(rawValue:))
    }

    public init(
        key: String, title: String, state: ChatStepState, kind: ActivitySceneKind? = nil,
        added: Bool = false, detail: String? = nil, intent: String? = nil, tag: ChatIntentTag? = nil,
        reasoning: Bool = false, startedAt: TimeInterval? = nil, endedAt: TimeInterval? = nil,
        scriptId: String? = nil
    ) {
        self.init(
            key: key, title: title, state: state, kind: kind?.rawValue,
            added: added, detail: detail, intent: intent, tag: tag,
            reasoning: reasoning, startedAt: startedAt, endedAt: endedAt,
            scriptId: scriptId
        )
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

extension TaPlanProgress {
    public init(steps: [ChatTurnStep], completed: Int, failed: Int, total: Int, activeStep: ChatTurnStep?) {
        self.init(
            steps: steps,
            completed: Int64(completed),
            failed: Int64(failed),
            total: Int64(total),
            activeStep: activeStep
        )
    }

    public var progressLabel: String {
        let base = "\(completed)/\(total) \(total == 1 ? "step" : "steps")"
        return failed > 0 ? "\(base) · \(failed) failed" : base
    }
}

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
public struct ChatFinishedTurn: Sendable, Equatable {
    public var steps: [ChatTurnStep]
    public var durationMs: Int?
    public var thinkingDurationMs: Int?
    public var thinkingBlocks: [ChatThinkingBlock]
    public var memoryDiffs: [ChatMemoryDiff]
    public var recalledContext: ChatRecalledContext?
    public var subagents: [ChatSubagentLane]
    public var toolCallCount: Int
    /// The turn's `run_script` calls, in the order they started.
    public var scripts: [ChatScriptRun]

    public init(
        steps: [ChatTurnStep] = [],
        durationMs: Int? = nil,
        thinkingDurationMs: Int? = nil,
        thinkingBlocks: [ChatThinkingBlock] = [],
        memoryDiffs: [ChatMemoryDiff] = [],
        recalledContext: ChatRecalledContext? = nil,
        subagents: [ChatSubagentLane] = [],
        toolCallCount: Int = 0,
        scripts: [ChatScriptRun] = []
    ) {
        self.steps = steps
        self.durationMs = durationMs
        self.thinkingDurationMs = thinkingDurationMs
        self.thinkingBlocks = thinkingBlocks
        self.memoryDiffs = memoryDiffs
        self.recalledContext = recalledContext
        self.subagents = subagents
        self.toolCallCount = toolCallCount
        self.scripts = scripts
    }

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

extension TaGateLiveness {
    public static let defaultAmberSeconds = 90
    public static let defaultRedSeconds = 300

    public static func evaluate(
        lastActivityEpoch: TimeInterval?,
        now: Date,
        amberSeconds: Int = defaultAmberSeconds,
        redSeconds: Int = defaultRedSeconds
    ) -> ChatGateLiveness? {
        taEvaluateGateLiveness(
            lastActivityEpoch: lastActivityEpoch,
            nowEpoch: now.timeIntervalSince1970,
            amberSeconds: Int64(amberSeconds),
            redSeconds: Int64(redSeconds)
        )
    }

    public var secondsAgo: Int {
        switch self {
        case .active(let s), .quietAmber(let s), .stuckRed(let s): Int(s)
        }
    }

    public var isQuiet: Bool {
        switch self {
        case .active: false
        case .quietAmber, .stuckRed: true
        }
    }

    public var isStuck: Bool {
        if case .stuckRed = self { return true }
        return false
    }

    public var badgeLabel: String {
        taGateLivenessBadgeLabel(liveness: self)
    }
}

/// Inline runner environment chip or warning banner folded from lifecycle events
/// (`services_ready`, `services_recovered`, `services_failed`, `services_skipped`, `docker_unavailable`).
public typealias ChatRunnerNotice = TaRunnerNotice

extension TaRunnerNotice: Identifiable {
    public typealias Kind = TaRunnerNoticeKind
    public typealias Tone = TaRunnerNoticeTone
}

public typealias ChatPRGateSubcommand = TaPrGateSubcommand

extension TaPrGateSubcommand: Identifiable {
    public var isEnvironmentError: Bool { ccChatPrGateOutcomeIsError(outcome: outcome) }
    public var isDeferredToCI: Bool { ccChatPrGateOutcomeIsDeferred(outcome: outcome) }

    public init(from api: API.PRGateSubcommand, index: Int) {
        self.init(
            id: "\(index):\(api.name)",
            name: api.name,
            command: api.command,
            status: ChatPRGateCheckStatus(rawValue: api.status.rawValue) ?? .pending,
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
    public var isEnvironmentError: Bool { ccChatPrGateOutcomeIsError(outcome: outcome) }
    public var isDeferredToCI: Bool { ccChatPrGateOutcomeIsDeferred(outcome: outcome) }

    /// Structural fingerprint excluding streamed `tailLines`, `lastOutputAt`, and
    /// ticking `durationMs` so SwiftUI `.animation(..., value:)` transitions only
    /// fire when rows actually start, finish, retry, or change outcome.
    public var structuralAnimationToken: String { ccChatPrGateCheckStructuralToken(check: self) }

    public init(from api: API.PRGateCheckResult) {
        let startedEpoch = api.startedAt.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
        let lastOutputEpoch = api.lastOutputAt.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
        self.init(
            id: api.id,
            name: api.name,
            tier: Int64(api.tier),
            category: api.category,
            status: ChatPRGateCheckStatus(rawValue: api.status.rawValue) ?? .pending,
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
            subcommands: (api.subcommands ?? []).enumerated().map { ChatPRGateSubcommand(from: $1, index: $0) },
            outcome: api.outcome,
            causeCode: api.causeCode,
            retried: api.retried ?? false
        )
    }

    public func liveness(now: Date) -> ChatGateLiveness? {
        ccChatPrGateCheckLive(check: self, nowEpoch: now.timeIntervalSince1970).liveness
    }

    public func liveDurationMs(now: Date) -> Int? {
        ccChatPrGateCheckLive(check: self, nowEpoch: now.timeIntervalSince1970).durationMs.map(Int.init)
    }

    /// Compact inline sub-command timing breakdown (e.g. `Rust server build 8s · macOS Swift build 48s`).
    public var compactSubcommandBreakdown: String? {
        taCompactSubcommandBreakdown(subcommands: subcommands)
    }

    public static func compactSubcommandName(_ raw: String) -> String {
        taCompactSubcommandName(raw: raw)
    }
}

public typealias ChatPRGateCheckStatus = TaPrGateCheckStatus

extension TaPrGateCheckStatus {
    public init?(rawValue: String) {
        switch rawValue {
        case "pending": self = .pending
        case "running": self = .running
        case "passed": self = .passed
        case "failed": self = .failed
        case "skipped": self = .skipped
        default: return nil
        }
    }

    public var rawValue: String {
        switch self {
        case .pending: "pending"
        case .running: "running"
        case .passed: "passed"
        case .failed: "failed"
        case .skipped: "skipped"
        }
    }
}

public typealias ChatPRGateLiveState = TaPrGateLiveState

extension TaPrGateLiveState {
    /// Counts, flags and the animation fingerprint the gate cards derive (`cc_chat_pr_gate_live_summary`).
    public var summary: CcChatPrGateLiveSummary { ccChatPrGateLiveSummary(state: self) }
    /// Staging progress belongs to the push card, not the run card.
    public var isStaging: Bool { stage == "staging" }
    public var isRunning: Bool { summary.isRunning }
    public var completedCount: Int { Int(summary.completedCount) }
    public var structuralAnimationToken: String { summary.structuralAnimationToken }
    public var runningChecks: [ChatPRGateCheck] { summary.runningIndexes.map { checks[Int($0)] } }
    public var activeCheck: ChatPRGateCheck? { runningChecks.first }
    public var reusedCount: Int { Int(summary.reusedCount) }
    public var allTier2Reused: Bool { summary.allTier2Reused }

    /// Liveness across all concurrently running checks, picking the freshest active check so a
    /// quiet parallel lane does not falsely flag the overall gate run as quiet or stuck.
    public func activeLiveness(now: Date) -> ChatGateLiveness? {
        ccChatPrGateActiveLiveness(state: self, nowEpoch: now.timeIntervalSince1970)
    }
}

public struct ChatTurnActivity: Sendable, Equatable {
    public typealias Phase = TaActivePhase

    public static let nextStepAfterMs = 8_000
    public static let quietAfterMs = 120_000
    public static let quietRunningMs = 300_000
    public static let longTurnUsageRefreshIntervalMs = 60_000
    public static let replyBlockTool = "reply_block"
    public static let nextStepKey = "next-step"

    public var status: ChatStatusInfo
    public var activeTarget: String?
    public var openingLine: String?
    public var latestNarration: ChatDecisionNarration?
    public var steps: [ChatTurnStep]
    public var subagents: [ChatSubagentLane]
    public var toolCallCount: Int
    public var planned: Bool
    public var elapsedMs: Int?
    public var phaseElapsedMs: Int?
    public var timingPhase: ChatTurnTimingPhase
    public var thinkingDurationMs: Int
    public var thinkingBlocks: [ChatThinkingBlock]
    public var recalledContext: ChatRecalledContext?
    public var idleMs: Int?
    public var between: Bool
    public var quiet: Bool
    public var activePhase: Phase?
    /// The turn's run_pr_gates self-check, which the run card shows.
    public var prGateLive: ChatPRGateLiveState?
    /// Push staging's gate run. The push card owns its detail; the run card
    /// only uses it to fold a finished self-check into one line.
    public var prGateStaging: ChatPRGateLiveState?
    /// Inline runner environment chips and recovery/failure notices folded from lifecycle events.
    public var runnerNotices: [ChatRunnerNotice]
    /// Two-tier live heartbeat status (active / amber quiet / red stuck) when a command or gate is running.
    public var liveness: ChatGateLiveness?
    /// The turn's `run_script` calls, in the order they started.
    public var scripts: [ChatScriptRun]

    /// The script still running, which the working card shows call by call.
    public var activeScript: ChatScriptRun? { scripts.last(where: \.isRunning) }

    public init(
        status: ChatStatusInfo,
        activeTarget: String? = nil,
        openingLine: String? = nil,
        latestNarration: ChatDecisionNarration? = nil,
        steps: [ChatTurnStep] = [],
        subagents: [ChatSubagentLane] = [],
        toolCallCount: Int = 0,
        planned: Bool = false,
        elapsedMs: Int? = nil,
        phaseElapsedMs: Int? = nil,
        timingPhase: ChatTurnTimingPhase = .thinking,
        thinkingDurationMs: Int = 0,
        thinkingBlocks: [ChatThinkingBlock] = [],
        recalledContext: ChatRecalledContext? = nil,
        idleMs: Int? = nil,
        between: Bool = false,
        quiet: Bool = false,
        activePhase: Phase? = nil,
        prGateLive: ChatPRGateLiveState? = nil,
        prGateStaging: ChatPRGateLiveState? = nil,
        runnerNotices: [ChatRunnerNotice] = [],
        liveness: ChatGateLiveness? = nil,
        scripts: [ChatScriptRun] = []
    ) {
        self.status = status
        self.activeTarget = activeTarget
        self.openingLine = openingLine
        self.latestNarration = latestNarration
        self.steps = steps
        self.subagents = subagents
        self.toolCallCount = toolCallCount
        self.planned = planned
        self.elapsedMs = elapsedMs
        self.phaseElapsedMs = phaseElapsedMs
        self.timingPhase = timingPhase
        self.thinkingDurationMs = thinkingDurationMs
        self.thinkingBlocks = thinkingBlocks
        self.recalledContext = recalledContext
        self.idleMs = idleMs
        self.between = between
        self.quiet = quiet
        self.activePhase = activePhase
        self.prGateLive = prGateLive
        self.prGateStaging = prGateStaging
        self.runnerNotices = runnerNotices
        self.liveness = liveness
        self.scripts = scripts
    }

    public static func bareTool(_ tool: String) -> String {
        taBareTool(tool: tool)
    }

    public static func statusOf(tool rawTool: String, input: JSONValue) -> ChatStatusInfo {
        taStatusOfTool(rawTool: rawTool, inputJson: encodeJSON(input))
    }

    /// Extracts a concise, human-scannable concrete target (filename, search pattern, command, URL,
    /// page path, or subagent batch summary) from a tool call's input payload.
    public static func targetOf(tool rawTool: String, input: JSONValue) -> String? {
        taTargetOfTool(rawTool: rawTool, inputJson: encodeJSON(input))
    }

    /// Parses a mid-turn assistant narration line, extracting `"New approach:"` / `"Surprise:"` tags
    /// promised in `AssistantInstructions` (`rust/crates/vesper-runner-base/src/agents/assistant.rs`).
    public static func parseNarration(_ rawText: String) -> (tag: ChatIntentTag?, text: String)? {
        guard let parsed = taParseNarration(rawText: rawText) else { return nil }
        return (parsed.tag, parsed.text)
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
        let raw = taFoldTurnActivity(
            events: events.map(\.ta),
            since: since,
            until: until,
            nowEpoch: now.timeIntervalSince1970
        )
        return ChatTurnActivity(raw)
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
        let raw = taFoldFinishedTurn(
            events: events.map(\.ta),
            outcome: outcome,
            since: since,
            until: until,
            end: end
        )
        return ChatFinishedTurn(raw)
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

    /// Extracts plan progress from a `planned` turn for the pinned checklist bar above the composer.
    public static func planProgress(steps: [ChatTurnStep], planned: Bool) -> ChatPlanProgress? {
        taPlanProgress(steps: steps, planned: planned)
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

    /// Derives reasoning block headings, as `thinking_heading` does in `rust/crates/client/vesper-client-store`.
    public static func thinkingHeading(_ text: String) -> String? {
        taThinkingHeading(text: text)
    }

    public static func foldSteps(_ steps: [ChatTurnStep]) -> (earlier: Int, shown: [ChatTurnStep], later: Int) {
        let folded = taFoldSteps(steps: steps)
        return (Int(folded.earlier), folded.shown, Int(folded.later))
    }

    /// A failed turn opens on where it failed: steps before the first failure fold into a count.
    public static func foldStepsFromFailure(_ steps: [ChatTurnStep]) -> (earlier: Int, shown: [ChatTurnStep]) {
        let folded = taFoldStepsFromFailure(steps: steps)
        return (Int(folded.earlier), folded.shown)
    }

    /// Summary line for a finished working card ("Worked for 2m 14s · Thought for 32s · 7 steps").
    public static func finishedSummary(
        outcome: ChatTurnOutcome,
        stepCount: Int,
        durationMs: Int?,
        thinkingDurationMs: Int? = nil
    ) -> String {
        taFinishedSummary(
            outcome: outcome,
            stepCount: Int64(stepCount),
            durationMs: durationMs.map(Int64.init),
            thinkingDurationMs: thinkingDurationMs.map(Int64.init)
        )
    }

    public static func formatSpan(ms: Int) -> String {
        taFormatSpan(ms: Int64(ms))
    }

    public static func replyCost(_ cost: Double?) -> String? {
        taReplyCost(cost: cost)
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

private extension ChatTurnActivity {
    init(_ a: TaTurnActivity) {
        self.init(
            status: a.status,
            activeTarget: a.activeTarget,
            openingLine: a.openingLine,
            latestNarration: a.latestNarration,
            steps: a.steps,
            subagents: a.subagents,
            toolCallCount: Int(a.toolCallCount),
            planned: a.planned,
            elapsedMs: a.elapsedMs.map(Int.init),
            phaseElapsedMs: a.phaseElapsedMs.map(Int.init),
            timingPhase: a.timingPhase,
            thinkingDurationMs: Int(a.thinkingDurationMs),
            thinkingBlocks: a.thinkingBlocks,
            recalledContext: a.recalledContext,
            idleMs: a.idleMs.map(Int.init),
            between: a.between,
            quiet: a.quiet,
            activePhase: a.activePhase,
            prGateLive: a.prGateLive,
            prGateStaging: a.prGateStaging,
            runnerNotices: a.runnerNotices,
            liveness: a.liveness,
            scripts: a.scripts.map(ChatScriptRun.init)
        )
    }
}

private extension ChatFinishedTurn {
    init(_ f: TaFinishedTurn) {
        self.init(
            steps: f.steps,
            durationMs: f.durationMs.map(Int.init),
            thinkingDurationMs: f.thinkingDurationMs.map(Int.init),
            thinkingBlocks: f.thinkingBlocks,
            memoryDiffs: f.memoryDiffs,
            recalledContext: f.recalledContext,
            subagents: f.subagents,
            toolCallCount: Int(f.toolCallCount),
            scripts: f.scripts.map(ChatScriptRun.init)
        )
    }
}
