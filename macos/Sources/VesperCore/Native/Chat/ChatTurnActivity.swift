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
public struct ChatSubagentLane: Sendable, Equatable, Identifiable {
    public var id: String
    public var agentType: String
    public var role: String?
    public var tier: String?
    public var model: String?
    public var state: ChatSubagentState
    public var currentStatus: ChatStatusInfo?
    public var currentTarget: String?
    public var toolCallCount: Int
    public var startedAt: TimeInterval?
    public var endedAt: TimeInterval?
    public var durationMs: Int?
    public var error: String?
    public var isolated: Bool
    public var mergeStatus: String?
    public var filesChanged: Int
    public var linesAdded: Int
    public var linesRemoved: Int
    public var conflictFiles: [String]

    public init(
        id: String,
        agentType: String = "subagent",
        role: String? = nil,
        tier: String? = nil,
        model: String? = nil,
        state: ChatSubagentState = .queued,
        currentStatus: ChatStatusInfo? = nil,
        currentTarget: String? = nil,
        toolCallCount: Int = 0,
        startedAt: TimeInterval? = nil,
        endedAt: TimeInterval? = nil,
        durationMs: Int? = nil,
        error: String? = nil,
        isolated: Bool = false,
        mergeStatus: String? = nil,
        filesChanged: Int = 0,
        linesAdded: Int = 0,
        linesRemoved: Int = 0,
        conflictFiles: [String] = []
    ) {
        self.id = id
        self.agentType = agentType
        self.role = role
        self.tier = tier
        self.model = model
        self.state = state
        self.currentStatus = currentStatus
        self.currentTarget = currentTarget
        self.toolCallCount = toolCallCount
        self.startedAt = startedAt
        self.endedAt = endedAt
        self.durationMs = durationMs
        self.error = error
        self.isolated = isolated
        self.mergeStatus = mergeStatus
        self.filesChanged = filesChanged
        self.linesAdded = linesAdded
        self.linesRemoved = linesRemoved
        self.conflictFiles = conflictFiles
    }

    public var hasDiffStats: Bool {
        filesChanged > 0 || linesAdded > 0 || linesRemoved > 0
    }

    public var hasMergeConflict: Bool {
        mergeStatus == "conflict" || !conflictFiles.isEmpty
    }

    public var displayName: String {
        if let role, !role.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return role.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        let cleaned = agentType.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return "Worker" }
        return cleaned.prefix(1).uppercased() + cleaned.dropFirst()
    }
}

/// Mid-turn decision narration emitted by a persona before switching approaches or noting a surprise.
public typealias ChatDecisionNarration = TaDecisionNarration

extension TaDecisionNarration {
    public init(text: String, tag: ChatIntentTag? = nil) {
        self.init(text: text, tag: tag, at: 0)
    }
}

public struct ChatStatusInfo: Sendable, Equatable, Hashable {
    public var kind: ActivitySceneKind
    public var phrase: String

    public init(kind: ActivitySceneKind, phrase: String) {
        self.kind = kind; self.phrase = phrase
    }

    init(_ status: TaStatusInfo) {
        self.kind = ActivitySceneKind(rawValue: status.kind) ?? .thinking
        self.phrase = status.phrase
    }
}

public struct ChatTurnStep: Sendable, Equatable {
    public var key: String
    public var title: String
    public var state: ChatStepState
    public var kind: ActivitySceneKind?
    public var added: Bool
    public var detail: String?
    public var intent: String?
    public var tag: ChatIntentTag?
    public var reasoning: Bool
    public var startedAt: TimeInterval?
    public var endedAt: TimeInterval?
    /// The `ChatScriptRun` a `run_script` step ran.
    public var scriptId: String?

    public init(
        key: String, title: String, state: ChatStepState, kind: ActivitySceneKind? = nil,
        added: Bool = false, detail: String? = nil, intent: String? = nil, tag: ChatIntentTag? = nil,
        reasoning: Bool = false, startedAt: TimeInterval? = nil, endedAt: TimeInterval? = nil,
        scriptId: String? = nil
    ) {
        self.key = key; self.title = title; self.state = state; self.kind = kind
        self.added = added; self.detail = detail; self.intent = intent; self.tag = tag
        self.reasoning = reasoning; self.startedAt = startedAt; self.endedAt = endedAt
        self.scriptId = scriptId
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
public struct ChatPlanProgress: Sendable, Equatable {
    public var steps: [ChatTurnStep]
    public var completed: Int
    public var failed: Int
    public var total: Int
    public var activeStep: ChatTurnStep?

    public init(steps: [ChatTurnStep], completed: Int, failed: Int, total: Int, activeStep: ChatTurnStep?) {
        self.steps = steps
        self.completed = completed
        self.failed = failed
        self.total = total
        self.activeStep = activeStep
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

public struct ChatPRGateSubcommand: Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var command: String?
    public var status: ChatPRGateCheckStatus
    public var durationMs: Int?
    public var progressLabel: String?
    public var progressDone: Int?
    public var progressTotal: Int?
    public var activeDetail: String?
    public var outcome: String?
    public var causeCode: String?
    public var retried: Bool

    public var isEnvironmentError: Bool {
        outcome?.caseInsensitiveCompare("error") == .orderedSame
    }

    public var isDeferredToCI: Bool {
        outcome?.caseInsensitiveCompare("deferred") == .orderedSame
    }

    public init(
        id: String? = nil,
        name: String,
        command: String? = nil,
        status: ChatPRGateCheckStatus = .pending,
        durationMs: Int? = nil,
        progressLabel: String? = nil,
        progressDone: Int? = nil,
        progressTotal: Int? = nil,
        activeDetail: String? = nil,
        outcome: String? = nil,
        causeCode: String? = nil,
        retried: Bool = false
    ) {
        self.id = id ?? name
        self.name = name
        self.command = command
        self.status = status
        self.durationMs = durationMs
        self.progressLabel = progressLabel
        self.progressDone = progressDone
        self.progressTotal = progressTotal
        self.activeDetail = activeDetail
        self.outcome = outcome
        self.causeCode = causeCode
        self.retried = retried
    }

    public init(from api: API.PRGateSubcommand, index: Int) {
        self.id = "\(index):\(api.name)"
        self.name = api.name
        self.command = api.command
        self.status = ChatPRGateCheckStatus(rawValue: api.status.rawValue) ?? .pending
        self.durationMs = api.durationMs
        self.progressLabel = api.progressLabel
        self.progressDone = api.progressDone
        self.progressTotal = api.progressTotal
        self.activeDetail = api.activeDetail
        self.outcome = api.outcome
        self.causeCode = api.causeCode
        self.retried = api.retried ?? false
    }
}

public struct ChatPRGateCheck: Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var tier: Int
    public var category: String
    public var status: ChatPRGateCheckStatus
    public var summary: String?
    public var detail: String?
    public var command: String?
    public var source: String?
    public var durationMs: Int?
    public var blocking: Bool
    public var startedAt: TimeInterval?
    public var lastOutputAt: TimeInterval?
    public var progressLabel: String?
    public var progressDone: Int?
    public var progressTotal: Int?
    public var activeDetail: String?
    public var tailLines: [String]
    public var tailTotalLines: Int
    public var reused: Bool
    public var subcommands: [ChatPRGateSubcommand]
    public var outcome: String?
    public var causeCode: String?
    public var retried: Bool

    public var isEnvironmentError: Bool {
        outcome?.caseInsensitiveCompare("error") == .orderedSame
    }

    public var isDeferredToCI: Bool {
        outcome?.caseInsensitiveCompare("deferred") == .orderedSame
    }

    /// Structural fingerprint excluding streamed `tailLines`, `lastOutputAt`, and
    /// ticking `durationMs` so SwiftUI `.animation(..., value:)` transitions only
    /// fire when rows actually start, finish, retry, or change outcome.
    public var structuralAnimationToken: String {
        let subSig = subcommands.map { "\($0.id):\($0.status.rawValue):\($0.outcome ?? "")" }.joined(separator: ",")
        return "\(id):\(status.rawValue):\(outcome ?? ""):\(reused):\(retried):[\(subSig)]"
    }

    public init(
        id: String,
        name: String,
        tier: Int = 1,
        category: String = "verification",
        status: ChatPRGateCheckStatus = .pending,
        summary: String? = nil,
        detail: String? = nil,
        command: String? = nil,
        source: String? = nil,
        durationMs: Int? = nil,
        blocking: Bool = true,
        startedAt: TimeInterval? = nil,
        lastOutputAt: TimeInterval? = nil,
        progressLabel: String? = nil,
        progressDone: Int? = nil,
        progressTotal: Int? = nil,
        activeDetail: String? = nil,
        tailLines: [String] = [],
        tailTotalLines: Int = 0,
        reused: Bool = false,
        subcommands: [ChatPRGateSubcommand] = [],
        outcome: String? = nil,
        causeCode: String? = nil,
        retried: Bool = false
    ) {
        self.id = id
        self.name = name
        self.tier = tier
        self.category = category
        self.status = status
        self.summary = summary
        self.detail = detail
        self.command = command
        self.source = source
        self.durationMs = durationMs
        self.blocking = blocking
        self.startedAt = startedAt
        self.lastOutputAt = lastOutputAt
        self.progressLabel = progressLabel
        self.progressDone = progressDone
        self.progressTotal = progressTotal
        self.activeDetail = activeDetail
        self.tailLines = tailLines
        self.tailTotalLines = tailTotalLines
        self.reused = reused
        self.subcommands = subcommands
        self.outcome = outcome
        self.causeCode = causeCode
        self.retried = retried
    }

    public init(from api: API.PRGateCheckResult) {
        let parsedSubs = (api.subcommands ?? []).enumerated().map { idx, sub in
            ChatPRGateSubcommand(from: sub, index: idx)
        }
        let startedEpoch = api.startedAt.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
        let lastOutputEpoch = api.lastOutputAt.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
        self.init(
            id: api.id,
            name: api.name,
            tier: api.tier,
            category: api.category,
            status: ChatPRGateCheckStatus(rawValue: api.status.rawValue) ?? .pending,
            summary: api.summary,
            detail: api.detail,
            command: api.command,
            source: api.source,
            durationMs: api.durationMs,
            blocking: api.blocking,
            startedAt: startedEpoch,
            lastOutputAt: lastOutputEpoch,
            progressLabel: api.progressLabel,
            progressDone: api.progressDone,
            progressTotal: api.progressTotal,
            activeDetail: api.activeDetail,
            tailLines: api.tailLines ?? [],
            tailTotalLines: api.tailTotalLines ?? (api.tailLines?.count ?? 0),
            reused: api.reused ?? (api.summary?.contains("(reused") == true),
            subcommands: parsedSubs,
            outcome: api.outcome,
            causeCode: api.causeCode,
            retried: api.retried ?? false
        )
    }

    public func liveness(now: Date) -> ChatGateLiveness? {
        guard status == .running else { return nil }
        return ChatGateLiveness.evaluate(lastActivityEpoch: lastOutputAt ?? startedAt, now: now)
    }

    public func liveDurationMs(now: Date) -> Int? {
        if status == .running, let startedAt, startedAt > 0 {
            let elapsed = max(0, Int(((now.timeIntervalSince1970 - startedAt) * 1000).rounded()))
            return max(durationMs ?? 0, elapsed)
        }
        return durationMs
    }

    /// Compact inline sub-command timing breakdown (e.g. `Rust server build 8s · macOS Swift build 48s`).
    public var compactSubcommandBreakdown: String? {
        taCompactSubcommandBreakdown(subcommands: subcommands.map(\.ta))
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

public struct ChatPRGateLiveState: Sendable, Equatable {
    public var phase: String
    public var status: String
    public var preset: String?
    public var personaName: String?
    public var repository: String?
    public var branch: String?
    public var configSource: String?
    public var configModified: Bool
    public var draftPRURL: String?
    public var draftPRNumber: Int?
    public var remediationAttempt: Int?
    public var maxRemediationAttempts: Int?
    public var durationMs: Int?
    public var passedCount: Int
    public var failedCount: Int
    public var skippedCount: Int
    public var runningCount: Int
    public var totalCount: Int
    public var checks: [ChatPRGateCheck]
    public var updatedAt: TimeInterval
    /// `self_check` (run_pr_gates) or `staging`; nil from older runners.
    public var stage: String?
    /// The commit these gates verified.
    public var headSHA: String?
    /// Additive v2 overall verdict (`running`, `passed`, `failed`, `inconclusive`, `skipped`).
    public var verdict: String?
    /// Number of checks ending with `outcome == "error"`.
    public var errorCount: Int
    /// Number of checks deferred to CI (`outcome == "deferred"`).
    public var deferredCount: Int

    /// Staging progress belongs to the push card, not the run card.
    public var isStaging: Bool { stage == "staging" }

    public var isRunning: Bool {
        status == "running" || runningCount > 0 || (phase != "finished" && checks.contains { $0.status == .pending || $0.status == .running })
    }

    public var completedCount: Int {
        passedCount + failedCount + errorCount + skippedCount
    }

    public var structuralAnimationToken: String {
        "\(phase):\(status):\(verdict ?? ""):\(checks.map(\.structuralAnimationToken).joined(separator: "|"))"
    }

    public var runningChecks: [ChatPRGateCheck] {
        checks.filter { $0.status == .running }
    }

    public var activeCheck: ChatPRGateCheck? {
        runningChecks.first
    }

    /// Evaluates liveness across all concurrently running checks, picking the
    /// freshest active check so a quiet parallel lane does not falsely flag the
    /// overall gate run as quiet or stuck while another lane is streaming.
    public func activeLiveness(now: Date) -> ChatGateLiveness? {
        let live = runningChecks.compactMap { $0.liveness(now: now) }
        if let freshest = live.min(by: { $0.secondsAgo < $1.secondsAgo }) {
            return freshest
        }
        return ChatGateLiveness.evaluate(lastActivityEpoch: updatedAt, now: now)
    }

    public var reusedCount: Int {
        checks.filter(\.reused).count
    }

    public var allTier2Reused: Bool {
        let tier2Passed = checks.filter { $0.tier == 2 && $0.status == .passed }
        return !tier2Passed.isEmpty && tier2Passed.allSatisfy(\.reused)
    }

    public init(
        phase: String = "running",
        status: String = "running",
        preset: String? = nil,
        personaName: String? = nil,
        repository: String? = nil,
        branch: String? = nil,
        configSource: String? = nil,
        configModified: Bool = false,
        draftPRURL: String? = nil,
        draftPRNumber: Int? = nil,
        remediationAttempt: Int? = nil,
        maxRemediationAttempts: Int? = nil,
        durationMs: Int? = nil,
        passedCount: Int = 0,
        failedCount: Int = 0,
        skippedCount: Int = 0,
        runningCount: Int = 0,
        totalCount: Int = 0,
        checks: [ChatPRGateCheck] = [],
        updatedAt: TimeInterval = 0,
        stage: String? = nil,
        headSHA: String? = nil,
        verdict: String? = nil,
        errorCount: Int = 0,
        deferredCount: Int = 0
    ) {
        self.phase = phase
        self.status = status
        self.preset = preset
        self.personaName = personaName
        self.repository = repository
        self.branch = branch
        self.configSource = configSource
        self.configModified = configModified
        self.draftPRURL = draftPRURL
        self.draftPRNumber = draftPRNumber
        self.remediationAttempt = remediationAttempt
        self.maxRemediationAttempts = maxRemediationAttempts
        self.durationMs = durationMs
        self.passedCount = passedCount
        self.failedCount = failedCount
        self.skippedCount = skippedCount
        self.runningCount = runningCount
        self.totalCount = totalCount
        self.checks = checks
        self.updatedAt = updatedAt
        self.stage = stage
        self.headSHA = headSHA
        self.verdict = verdict
        self.errorCount = errorCount
        self.deferredCount = deferredCount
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
        ChatStatusInfo(taStatusOfTool(rawTool: rawTool, inputJson: encodeJSON(input)))
    }

    /// Extracts a concise, human-scannable concrete target (filename, search pattern, command, URL,
    /// page path, or subagent batch summary) from a tool call's input payload.
    public static func targetOf(tool rawTool: String, input: JSONValue) -> String? {
        taTargetOfTool(rawTool: rawTool, inputJson: encodeJSON(input))
    }

    /// Parses a mid-turn assistant narration line, extracting `"New approach:"` / `"Surprise:"` tags
    /// promised in `AssistantInstructions` (`rust/crates/vesper-runner/src/agents/assistant.rs`).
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
        taPlanProgress(steps: steps.map(\.ta), planned: planned).map(ChatPlanProgress.init)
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

    /// Mirrors Go `harness.thinkingHeading` and `web/lib/chat-ui.ts` for reasoning block headings.
    public static func thinkingHeading(_ text: String) -> String? {
        taThinkingHeading(text: text)
    }

    public static func foldSteps(_ steps: [ChatTurnStep]) -> (earlier: Int, shown: [ChatTurnStep], later: Int) {
        let folded = taFoldSteps(steps: steps.map(\.ta))
        return (Int(folded.earlier), folded.shown.map(ChatTurnStep.init), Int(folded.later))
    }

    /// A failed turn opens on where it failed: steps before the first failure fold into a count.
    public static func foldStepsFromFailure(_ steps: [ChatTurnStep]) -> (earlier: Int, shown: [ChatTurnStep]) {
        let folded = taFoldStepsFromFailure(steps: steps.map(\.ta))
        return (Int(folded.earlier), folded.shown.map(ChatTurnStep.init))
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

private extension ChatTurnStep {
    init(_ s: TaTurnStep) {
        self.init(
            key: s.key,
            title: s.title,
            state: s.state,
            kind: s.kind.flatMap(ActivitySceneKind.init(rawValue:)),
            added: s.added,
            detail: s.detail,
            intent: s.intent,
            tag: s.tag,
            reasoning: s.reasoning,
            startedAt: s.startedAt,
            endedAt: s.endedAt,
            scriptId: s.scriptId
        )
    }

    var ta: TaTurnStep {
        TaTurnStep(
            key: key,
            title: title,
            state: state,
            kind: kind?.rawValue,
            added: added,
            detail: detail,
            intent: intent,
            tag: tag,
            reasoning: reasoning,
            startedAt: startedAt,
            endedAt: endedAt,
            scriptId: scriptId
        )
    }
}

private extension ChatSubagentLane {
    init(_ l: TaSubagentLane) {
        self.init(
            id: l.id,
            agentType: l.agentType,
            role: l.role,
            tier: l.tier,
            model: l.model,
            state: l.state,
            currentStatus: l.currentStatus.map(ChatStatusInfo.init),
            currentTarget: l.currentTarget,
            toolCallCount: Int(l.toolCallCount),
            startedAt: l.startedAt,
            endedAt: l.endedAt,
            durationMs: l.durationMs.map(Int.init),
            error: l.error,
            isolated: l.isolated,
            mergeStatus: l.mergeStatus,
            filesChanged: Int(l.filesChanged),
            linesAdded: Int(l.linesAdded),
            linesRemoved: Int(l.linesRemoved),
            conflictFiles: l.conflictFiles
        )
    }
}

private extension ChatPlanProgress {
    init(_ p: TaPlanProgress) {
        self.init(
            steps: p.steps.map(ChatTurnStep.init),
            completed: Int(p.completed),
            failed: Int(p.failed),
            total: Int(p.total),
            activeStep: p.activeStep.map(ChatTurnStep.init)
        )
    }
}

private extension ChatPRGateSubcommand {
    init(_ s: TaPrGateSubcommand) {
        self.init(
            id: s.id,
            name: s.name,
            command: s.command,
            status: s.status,
            durationMs: s.durationMs.map(Int.init),
            progressLabel: s.progressLabel,
            progressDone: s.progressDone.map(Int.init),
            progressTotal: s.progressTotal.map(Int.init),
            activeDetail: s.activeDetail,
            outcome: s.outcome,
            causeCode: s.causeCode,
            retried: s.retried
        )
    }

    var ta: TaPrGateSubcommand {
        TaPrGateSubcommand(
            id: id,
            name: name,
            command: command,
            status: status,
            durationMs: durationMs.map(Int64.init),
            progressLabel: progressLabel,
            progressDone: progressDone.map(Int64.init),
            progressTotal: progressTotal.map(Int64.init),
            activeDetail: activeDetail,
            outcome: outcome,
            causeCode: causeCode,
            retried: retried
        )
    }
}

private extension ChatPRGateCheck {
    init(_ c: TaPrGateCheck) {
        self.init(
            id: c.id,
            name: c.name,
            tier: Int(c.tier),
            category: c.category,
            status: c.status,
            summary: c.summary,
            detail: c.detail,
            command: c.command,
            source: c.source,
            durationMs: c.durationMs.map(Int.init),
            blocking: c.blocking,
            startedAt: c.startedAt,
            lastOutputAt: c.lastOutputAt,
            progressLabel: c.progressLabel,
            progressDone: c.progressDone.map(Int.init),
            progressTotal: c.progressTotal.map(Int.init),
            activeDetail: c.activeDetail,
            tailLines: c.tailLines,
            tailTotalLines: Int(c.tailTotalLines),
            reused: c.reused,
            subcommands: c.subcommands.map(ChatPRGateSubcommand.init),
            outcome: c.outcome,
            causeCode: c.causeCode,
            retried: c.retried
        )
    }
}

private extension ChatPRGateLiveState {
    init(_ s: TaPrGateLiveState) {
        self.init(
            phase: s.phase,
            status: s.status,
            preset: s.preset,
            personaName: s.personaName,
            repository: s.repository,
            branch: s.branch,
            configSource: s.configSource,
            configModified: s.configModified,
            draftPRURL: s.draftPrUrl,
            draftPRNumber: s.draftPrNumber.map(Int.init),
            remediationAttempt: s.remediationAttempt.map(Int.init),
            maxRemediationAttempts: s.maxRemediationAttempts.map(Int.init),
            durationMs: s.durationMs.map(Int.init),
            passedCount: Int(s.passedCount),
            failedCount: Int(s.failedCount),
            skippedCount: Int(s.skippedCount),
            runningCount: Int(s.runningCount),
            totalCount: Int(s.totalCount),
            checks: s.checks.map(ChatPRGateCheck.init),
            updatedAt: s.updatedAt,
            stage: s.stage,
            headSHA: s.headSha,
            verdict: s.verdict,
            errorCount: Int(s.errorCount),
            deferredCount: Int(s.deferredCount)
        )
    }
}

private extension ChatTurnActivity {
    init(_ a: TaTurnActivity) {
        self.init(
            status: ChatStatusInfo(a.status),
            activeTarget: a.activeTarget,
            openingLine: a.openingLine,
            latestNarration: a.latestNarration,
            steps: a.steps.map(ChatTurnStep.init),
            subagents: a.subagents.map(ChatSubagentLane.init),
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
            prGateLive: a.prGateLive.map(ChatPRGateLiveState.init),
            prGateStaging: a.prGateStaging.map(ChatPRGateLiveState.init),
            runnerNotices: a.runnerNotices,
            liveness: a.liveness,
            scripts: a.scripts.map(ChatScriptRun.init)
        )
    }
}

private extension ChatFinishedTurn {
    init(_ f: TaFinishedTurn) {
        self.init(
            steps: f.steps.map(ChatTurnStep.init),
            durationMs: f.durationMs.map(Int.init),
            thinkingDurationMs: f.thinkingDurationMs.map(Int.init),
            thinkingBlocks: f.thinkingBlocks,
            memoryDiffs: f.memoryDiffs,
            recalledContext: f.recalledContext,
            subagents: f.subagents.map(ChatSubagentLane.init),
            toolCallCount: Int(f.toolCallCount),
            scripts: f.scripts.map(ChatScriptRun.init)
        )
    }
}
