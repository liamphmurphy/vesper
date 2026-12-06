import Foundation

// MARK: - Live Turn Activity Folding (`web/lib/chat-ui.ts`)

public struct ChatRunEvent: Sendable, Equatable {
    public var seq: Int
    public var type: String
    public var at: String
    public var payload: [String: JSONValue]

    public init(seq: Int, type: String, at: String, payload: [String: JSONValue] = [:]) {
        self.seq = seq; self.type = type; self.at = at; self.payload = payload
    }

    public init(_ event: API.RunEvent) {
        self.seq = event.seq; self.type = event.type.rawValue; self.at = event.at; self.payload = event.payload
    }
}

public struct ChatToolCall: Sendable, Equatable {
    public var key: Int
    public var tool: String
    public var input: JSONValue
    public var done: Bool
    public var output: String?
    public var failed: Bool

    public init(key: Int, tool: String, input: JSONValue = .object([:]), done: Bool = false, output: String? = nil, failed: Bool = false) {
        self.key = key; self.tool = tool; self.input = input; self.done = done; self.output = output; self.failed = failed
    }
}

public enum ChatStepState: String, Sendable, Equatable, Hashable {
    case planned, active, done, failed
}

public enum ChatIntentTag: String, Sendable, Equatable, Hashable {
    case approach, surprise
}

public enum ChatSubagentState: String, Sendable, Equatable, Hashable {
    case queued, running, done, failed
}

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
public struct ChatDecisionNarration: Sendable, Equatable {
    public var text: String
    public var tag: ChatIntentTag?
    public var at: TimeInterval

    public init(text: String, tag: ChatIntentTag? = nil, at: TimeInterval = 0) {
        self.text = text
        self.tag = tag
        self.at = at
    }
}

public struct ChatStatusInfo: Sendable, Equatable, Hashable {
    public var kind: ActivitySceneKind
    public var phrase: String

    public init(kind: ActivitySceneKind, phrase: String) {
        self.kind = kind; self.phrase = phrase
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
public struct ChatTurnWindow: Sendable, Equatable {
    public var since: String?
    public var until: String?
    public var followup: Bool

    public init(since: String? = nil, until: String? = nil, followup: Bool = false) {
        self.since = since
        self.until = until
        self.followup = followup
    }
}

/// How a finished turn ended: with a reply, an error, or the person stopping/interrupting it.
public enum ChatTurnOutcome: String, Sendable, Equatable, Hashable {
    case done, failed, stopped
}

/// Coarse timing phase of a turn, used to reset the live timer across transitions and
/// accumulate pure thinking time separately from tool execution and reply streaming.
public enum ChatTurnTimingPhase: String, Sendable, Equatable, Hashable {
    case thinking
    case tool
    case writingReply = "writing_reply"
}

/// One completed reasoning (`kind == "thinking"`) block emitted during a turn.
public struct ChatThinkingBlock: Sendable, Equatable, Identifiable {
    public var id: Int { seq }
    public var seq: Int
    public var text: String
    public var heading: String?
    public var at: TimeInterval

    public init(seq: Int, text: String, heading: String? = nil, at: TimeInterval = 0) {
        self.seq = seq
        self.text = text
        self.heading = heading
        self.at = at
    }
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
public struct ChatMemoryDiff: Sendable, Equatable, Identifiable {
    public enum Action: String, Sendable, Equatable {
        case created
        case updated
        case forgotten
    }

    public let id: String
    public let action: Action
    public let memoryId: String?
    public let about: String
    public let title: String
    public let summary: String
    public let previousTitle: String?
    public let previousSummary: String?
    public let type: String?

    public init(
        id: String,
        action: Action,
        memoryId: String? = nil,
        about: String = "person",
        title: String,
        summary: String = "",
        previousTitle: String? = nil,
        previousSummary: String? = nil,
        type: String? = nil
    ) {
        self.id = id
        self.action = action
        self.memoryId = memoryId
        self.about = about
        self.title = title
        self.summary = summary
        self.previousTitle = previousTitle
        self.previousSummary = previousSummary
        self.type = type
    }
}

/// One locally recalled context source injected into a turn by the Auto-RAG pre-pass.
public struct ChatRecalledContextItem: Sendable, Equatable, Identifiable {
    public var id: String
    public var kind: String // "page", "memory", "chat", "library"
    public var title: String
    public var subtitle: String?
    public var snippet: String
    public var href: String
    public var score: Double
    public var pinned: Bool
    public var pinScope: String? // "chat" or "global" when pinned
    public var reason: String?

    public init(
        id: String,
        kind: String,
        title: String,
        subtitle: String? = nil,
        snippet: String = "",
        href: String = "",
        score: Double = 0,
        pinned: Bool = false,
        pinScope: String? = nil,
        reason: String? = nil
    ) {
        self.id = id
        self.kind = kind
        self.title = title
        self.subtitle = subtitle
        self.snippet = snippet
        self.href = href
        self.score = score
        self.pinned = pinned
        self.pinScope = pinScope
        self.reason = reason
    }
}

/// Summary of the local Auto-RAG recall pass for one turn.
public struct ChatRecalledContext: Sendable, Equatable {
    public var items: [ChatRecalledContextItem]
    public var elapsedMs: Int?
    public var model: String?

    public init(items: [ChatRecalledContextItem], elapsedMs: Int? = nil, model: String? = nil) {
        self.items = items
        self.elapsedMs = elapsedMs
        self.model = model
    }
}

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
public struct ChatEndedTurn: Sendable, Equatable {
    public var outcome: ChatTurnOutcome
    public var since: String
    public var until: String?
    public var end: TimeInterval?

    public init(outcome: ChatTurnOutcome, since: String, until: String? = nil, end: TimeInterval? = nil) {
        self.outcome = outcome
        self.since = since
        self.until = until
        self.end = end
    }
}

/// Two-tier heartbeat liveness state derived from real command output timestamps.
public enum ChatGateLiveness: Sendable, Equatable {
    case active(secondsAgo: Int)
    case quietAmber(secondsAgo: Int)
    case stuckRed(secondsAgo: Int)

    public static let defaultAmberSeconds = 90
    public static let defaultRedSeconds = 300

    public static func evaluate(
        lastActivityEpoch: TimeInterval?,
        now: Date,
        amberSeconds: Int = defaultAmberSeconds,
        redSeconds: Int = defaultRedSeconds
    ) -> ChatGateLiveness? {
        guard let lastActivityEpoch, lastActivityEpoch > 0 else { return nil }
        let ago = max(0, Int((now.timeIntervalSince1970 - lastActivityEpoch).rounded(.down)))
        if ago >= redSeconds {
            return .stuckRed(secondsAgo: ago)
        }
        if ago >= amberSeconds {
            return .quietAmber(secondsAgo: ago)
        }
        return .active(secondsAgo: ago)
    }

    public var secondsAgo: Int {
        switch self {
        case .active(let s), .quietAmber(let s), .stuckRed(let s): s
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
        let span = ChatTurnActivity.formatSpan(ms: secondsAgo * 1000)
        switch self {
        case .active:
            return secondsAgo <= 2 ? "Active · live" : "Active · output \(span) ago"
        case .quietAmber:
            return "Quiet \(span) · still running"
        case .stuckRed:
            return "Quiet \(span) · may be stuck"
        }
    }
}

/// Inline runner environment chip or warning banner folded from lifecycle events
/// (`services_ready`, `services_recovered`, `services_failed`, `services_skipped`, `docker_unavailable`).
public struct ChatRunnerNotice: Sendable, Equatable, Identifiable {
    public enum Kind: String, Sendable, Equatable {
        case serviceReady = "services_ready"
        case serviceRecovered = "services_recovered"
        case serviceFailed = "services_failed"
        case serviceSkipped = "services_skipped"
        case dockerUnavailable = "docker_unavailable"
    }

    public enum Tone: String, Sendable, Equatable {
        case positive
        case info
        case warning
        case danger
    }

    public var id: String
    public var kind: Kind
    public var title: String
    public var detail: String?
    public var services: [String]
    public var tone: Tone
    public var at: TimeInterval

    public init(
        id: String,
        kind: Kind,
        title: String,
        detail: String? = nil,
        services: [String] = [],
        tone: Tone,
        at: TimeInterval = 0
    ) {
        self.id = id
        self.kind = kind
        self.title = title
        self.detail = detail
        self.services = services
        self.tone = tone
        self.at = at
    }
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

    public init(
        id: String? = nil,
        name: String,
        command: String? = nil,
        status: ChatPRGateCheckStatus = .pending,
        durationMs: Int? = nil,
        progressLabel: String? = nil,
        progressDone: Int? = nil,
        progressTotal: Int? = nil,
        activeDetail: String? = nil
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
        subcommands: [ChatPRGateSubcommand] = []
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
            subcommands: parsedSubs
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

    /// Compact inline sub-command timing breakdown (e.g. `Go server build 8s · macOS Swift build 48s`).
    public var compactSubcommandBreakdown: String? {
        guard subcommands.count > 1 else { return nil }
        let parts: [String] = subcommands.compactMap { sub in
            guard sub.status == .passed || sub.status == .failed else { return nil }
            let short = Self.compactSubcommandName(sub.name)
            if let ms = sub.durationMs, ms >= 1000 {
                return "\(short) \(ChatTurnActivity.formatSpan(ms: ms))"
            }
            if let ms = sub.durationMs, ms > 0 {
                return "\(short) <1s"
            }
            return short
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    public static func compactSubcommandName(_ raw: String) -> String {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        for suffix in [" build", " tests", " lint", " typecheck"] {
            if s.lowercased().hasSuffix(suffix) && s.count > suffix.count + 2 {
                s = String(s.dropLast(suffix.count))
                break
            }
        }
        return s
    }
}

public enum ChatPRGateCheckStatus: String, Sendable, Equatable, Codable {
    case pending
    case running
    case passed
    case failed
    case skipped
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

    /// Staging progress belongs to the push card, not the run card.
    public var isStaging: Bool { stage == "staging" }

    public var isRunning: Bool {
        status == "running" || runningCount > 0 || (phase != "finished" && checks.contains { $0.status == .pending || $0.status == .running })
    }

    public var completedCount: Int {
        passedCount + failedCount + skippedCount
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
        headSHA: String? = nil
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
    }
}

public struct ChatTurnActivity: Sendable, Equatable {
    public enum Phase: Sendable, Equatable {
        case thinking(detail: String?)
        case writingReply
    }

    public static let nextStepAfterMs = 8_000
    public static let quietAfterMs = 120_000
    public static let quietRunningMs = 300_000
    public static let longTurnUsageRefreshIntervalMs = 60_000
    public static let replyBlockTool = "reply_block"
    public static let nextStepKey = "next-step"

    private static let bookkeeping: Set<String> = [
        "TodoWrite", "todowrite", "TaskCreate", "TaskUpdate", "TaskList", "TaskGet", "set_plan",
        "ToolSearch", "search_tools", "Skill", "set_chat_title", "whoami",
    ]
    private static let failableKinds: Set<ActivitySceneKind> = [
        .tests, .build, .install, .commit, .push, .pullRequest, .github, .terminal, .connector, .secret, .image,
    ]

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
        if tool.hasPrefix("mcp__") {
            let afterPrefix = tool.index(tool.startIndex, offsetBy: 5)
            if let sep = tool.range(of: "__", range: afterPrefix..<tool.endIndex) {
                let server = String(tool[afterPrefix..<sep.lowerBound])
                let name = String(tool[sep.upperBound...])
                return (server == "vesper" || server == "lazyagents") ? name : "\(server).\(name)"
            }
        }
        for prefix in ["mcp_vesper_", "mcp_lazyagents_", "vesper.", "vesper_", "lazyagents.", "lazyagents_"] {
            if tool.hasPrefix(prefix) {
                return String(tool.dropFirst(prefix.count))
            }
        }
        return tool
    }

    public static func statusOf(tool rawTool: String, input: JSONValue) -> ChatStatusInfo {
        let tool = bareTool(rawTool)
        switch tool {
        // Knowledge
        case "read_page", "read_artifact", "get_backlinks", "search_knowledge", "find_pattern", "list_pages", "page_outline", "list_page_versions", "list_page_reviews", "knowledge_graph", "list_imports":
            return ChatStatusInfo(kind: .wiki, phrase: "looking through the wiki")
        case "write_note", "create_page", "patch_page", "capture_note", "daily_note", "set_properties", "suggest_links", "librarian_pass":
            return ChatStatusInfo(kind: .wiki, phrase: "writing a wiki note")
        case "move_page", "move_folder":
            return ChatStatusInfo(kind: .wiki, phrase: "moving pages")
        case "delete_page", "delete_folder":
            return ChatStatusInfo(kind: .wiki, phrase: "deleting pages")
        case "file_capture":
            return ChatStatusInfo(kind: .wiki, phrase: "filing a note")
        case "restore_page_version":
            return ChatStatusInfo(kind: .wiki, phrase: "restoring an earlier version")
        case "attach_file":
            return ChatStatusInfo(kind: .wiki, phrase: "attaching a file")
        case "withdraw_suggestion":
            return ChatStatusInfo(kind: .wiki, phrase: "withdrawing a suggestion")
        case "set_page_controls":
            return ChatStatusInfo(kind: .wiki, phrase: "changing a page's settings")
        case "attach_chat_to_page", "promote_canvas":
            return ChatStatusInfo(kind: .wiki, phrase: "saving to Knowledge")
        case "import_vault", "confirm_import", "cancel_import", "undo_import":
            return ChatStatusInfo(kind: .wiki, phrase: "working on a vault import")
        case "list_bases", "query_base":
            return ChatStatusInfo(kind: .wiki, phrase: "querying a Knowledge base")
        case "create_base":
            return ChatStatusInfo(kind: .wiki, phrase: "setting up a Knowledge base")
        case "update_base_properties":
            return ChatStatusInfo(kind: .wiki, phrase: "updating page properties")
        case "list_folder_syncs":
            return ChatStatusInfo(kind: .wiki, phrase: "checking your folder syncs")
        case "sync_folder_now":
            return ChatStatusInfo(kind: .wiki, phrase: "syncing a folder into Knowledge")
        // Tickets and runs
        case "get_ticket", "list_epics", "list_tickets", "get_epic", "claim_ticket", "next_ticket":
            return ChatStatusInfo(kind: .ticketLookup, phrase: "checking tickets")
        case "create_ticket", "create_epic", "update_ticket", "comment_ticket", "update_ticket_blockers", "update_epic":
            return ChatStatusInfo(kind: .tickets, phrase: "updating a ticket")
        case "list_runs", "get_run", "reply_to_run":
            return ChatStatusInfo(kind: .runs, phrase: "checking on runs")
        case "set_plan", "TodoWrite", "todowrite", "TaskCreate", "TaskUpdate":
            return ChatStatusInfo(kind: .nextStep, phrase: "planning its next steps")
        // Memory and past chats
        case "search_memory", "read_memory":
            return ChatStatusInfo(kind: .memory, phrase: "recalling what it knows about you")
        case "forget_memory":
            return ChatStatusInfo(kind: .memory, phrase: "forgetting that")
        case "save_memory", "update_memory":
            return ChatStatusInfo(kind: .memorySave, phrase: "making a note")
        case "search_chats":
            return ChatStatusInfo(kind: .chatHistory, phrase: "looking back through your past chats")
        case "read_chat":
            return ChatStatusInfo(kind: .chatHistory, phrase: "rereading an earlier chat")
        case "search_workspace", "recall_context":
            return ChatStatusInfo(kind: .memory, phrase: "pulling context from across your apps")
        // Web and browser
        case "WebSearch", "web_search", "websearch":
            return ChatStatusInfo(kind: .web, phrase: "searching the web")
        case "WebFetch", "webfetch", "fetch_url":
            return ChatStatusInfo(kind: .webPage, phrase: "reading a page")
        case "browser_snapshot":
            return ChatStatusInfo(kind: .webPage, phrase: "reading the browser tab you shared")
        case "browser_observe":
            return ChatStatusInfo(kind: .webPage, phrase: "looking over the browser tab")
        case "browser_act":
            return ChatStatusInfo(kind: .webPage, phrase: "driving the browser")
        case "get_video_transcript":
            return ChatStatusInfo(kind: .video, phrase: "watching a video")
        // Saved links, Library and Home
        case "list_saved_links":
            return ChatStatusInfo(kind: .savedLinks, phrase: "checking your saved links")
        case "save_link":
            return ChatStatusInfo(kind: .savedLinks, phrase: "saving a link")
        case "search_library":
            return ChatStatusInfo(kind: .library, phrase: "looking through your Library")
        case "read_library_item":
            return ChatStatusInfo(kind: .library, phrase: "opening something from your Library")
        case "save_file":
            return ChatStatusInfo(kind: .library, phrase: "saving a file to your Library")
        case "list_inbox", "list_home_feed":
            return ChatStatusInfo(kind: .inbox, phrase: "checking what needs you")
        case "clear_inbox":
            return ChatStatusInfo(kind: .inbox, phrase: "clearing your inbox")
        case "post_home_card":
            return ChatStatusInfo(kind: .inbox, phrase: "posting to your Home feed")
        case "dismiss_home_card":
            return ChatStatusInfo(kind: .inbox, phrase: "dismissing a Home card")
        // Mail
        case "mail_list_messages", "mail_search", "mail_list_mailboxes", "mail_triage_log":
            return ChatStatusInfo(kind: .inbox, phrase: "checking your mail")
        case "mail_read_thread":
            return ChatStatusInfo(kind: .inbox, phrase: "reading an email thread")
        case "mail_propose_draft":
            return ChatStatusInfo(kind: .inbox, phrase: "drafting an email")
        case "mail_extract_attachment":
            return ChatStatusInfo(kind: .inbox, phrase: "saving an email attachment")
        case "mail_snooze_thread", "mail_track_followup":
            return ChatStatusInfo(kind: .inbox, phrase: "setting a mail reminder")
        case "mail_propose_unsubscribe":
            return ChatStatusInfo(kind: .inbox, phrase: "lining up an unsubscribe")
        case "mail_move_messages", "mail_undo_move", "mail_create_mailbox", "mail_rename_mailbox":
            return ChatStatusInfo(kind: .inbox, phrase: "sorting your mail")
        case "mail_list_rules", "mail_create_rule", "mail_delete_rule", "mail_clear_triage_log":
            return ChatStatusInfo(kind: .inbox, phrase: "tidying your mail rules")
        // Sheets
        case "sheet_list", "sheet_read":
            return ChatStatusInfo(kind: .chart, phrase: "looking through your sheets")
        case "sheet_evaluate_formula", "sheet_query_pivot":
            return ChatStatusInfo(kind: .chart, phrase: "crunching numbers in a sheet")
        case "sheet_create":
            return ChatStatusInfo(kind: .chart, phrase: "starting a sheet")
        case "sheet_propose_edits":
            return ChatStatusInfo(kind: .chart, phrase: "suggesting sheet edits")
        case "sheet_bind_base":
            return ChatStatusInfo(kind: .chart, phrase: "linking a sheet to Knowledge")
        case "sheet_add_chart":
            return ChatStatusInfo(kind: .chart, phrase: "charting a sheet")
        case "sheet_import_file":
            return ChatStatusInfo(kind: .financeSort, phrase: "importing a statement")
        // Calendar, reminders and places
        case "list_calendar_events", "find_free_slots":
            return ChatStatusInfo(kind: .schedule, phrase: "checking your calendar")
        case "propose_calendar_event":
            return ChatStatusInfo(kind: .schedule, phrase: "proposing a calendar event")
        case "list_reminders":
            return ChatStatusInfo(kind: .schedule, phrase: "checking your reminders")
        case "create_reminder":
            return ChatStatusInfo(kind: .schedule, phrase: "setting a reminder")
        case "complete_reminder":
            return ChatStatusInfo(kind: .schedule, phrase: "checking off a reminder")
        case "list_saved_places", "save_place":
            return ChatStatusInfo(kind: .schedule, phrase: "checking your places")
        // Meetings and recordings
        case "list_recordings", "read_recording", "search_transcripts":
            return ChatStatusInfo(kind: .audioRender, phrase: "going through your recordings")
        case "get_live_meeting_context":
            return ChatStatusInfo(kind: .audioRender, phrase: "following the meeting")
        case "append_meeting_note":
            return ChatStatusInfo(kind: .audioRender, phrase: "taking meeting notes")
        case "match_meeting_speakers":
            return ChatStatusInfo(kind: .audioRender, phrase: "matching meeting speakers")
        case "extract_meeting_commitments":
            return ChatStatusInfo(kind: .audioRender, phrase: "pulling out action items")
        case "update_recording_notes":
            return ChatStatusInfo(kind: .audioRender, phrase: "writing up the meeting")
        // Deep Reader and retention
        case "list_reader_annotations":
            return ChatStatusInfo(kind: .webPage, phrase: "checking your highlights")
        case "create_reader_annotation":
            return ChatStatusInfo(kind: .webPage, phrase: "highlighting a passage")
        case "list_retention_cards":
            return ChatStatusInfo(kind: .learning, phrase: "checking your flashcards")
        case "create_retention_cards":
            return ChatStatusInfo(kind: .learning, phrase: "making flashcards")
        case "record_retention_review":
            return ChatStatusInfo(kind: .learning, phrase: "logging a flashcard review")
        // Spaces, personas, schedules, learning and research
        case "list_spaces":
            return ChatStatusInfo(kind: .space, phrase: "looking over your spaces")
        case "create_space":
            return ChatStatusInfo(kind: .space, phrase: "setting up a space")
        case "list_space_threads", "read_thread_digest":
            return ChatStatusInfo(kind: .space, phrase: "checking on the space's threads")
        case "spawn_space_thread":
            return ChatStatusInfo(kind: .space, phrase: "starting a thread in the space")
        case "steer_space_thread", "update_space_thread_state":
            return ChatStatusInfo(kind: .space, phrase: "steering a thread")
        case "propose_space_memory":
            return ChatStatusInfo(kind: .memorySave, phrase: "suggesting a space memory")
        case "propose_persona":
            return ChatStatusInfo(kind: .persona, phrase: "sketching a new persona")
        case "propose_persona_character":
            return ChatStatusInfo(kind: .persona, phrase: "designing an animated character")
        case "create_scheduled_task":
            return ChatStatusInfo(kind: .schedule, phrase: "scheduling a task")
        case "list_scheduled_tasks":
            return ChatStatusInfo(kind: .schedule, phrase: "checking your scheduled tasks")
        case "update_scheduled_task":
            return ChatStatusInfo(kind: .schedule, phrase: "changing a scheduled task")
        case "delete_scheduled_task":
            return ChatStatusInfo(kind: .schedule, phrase: "removing a scheduled task")
        case "create_learning_module":
            return ChatStatusInfo(kind: .learning, phrase: "starting a learning module")
        case "list_learning_modules":
            return ChatStatusInfo(kind: .learning, phrase: "looking over your learning modules")
        case "get_learning_progress":
            return ChatStatusInfo(kind: .learning, phrase: "checking your progress")
        case "submit_research_report":
            return ChatStatusInfo(kind: .research, phrase: "writing up its research")
        // Skills
        case "list_skill_proposals", "list_skill_mining_jobs":
            return ChatStatusInfo(kind: .learning, phrase: "checking its skills")
        case "propose_skill":
            return ChatStatusInfo(kind: .learning, phrase: "writing up a skill")
        case "trigger_skill_mining":
            return ChatStatusInfo(kind: .learning, phrase: "learning from this chat")
        // War room and decisions
        case "start_war_room":
            return ChatStatusInfo(kind: .subagent, phrase: "convening a war room")
        case "get_war_room_synthesis":
            return ChatStatusInfo(kind: .subagent, phrase: "reading the war room's verdict")
        case "list_due_decision_reviews":
            return ChatStatusInfo(kind: .subagent, phrase: "checking decisions due for review")
        case "record_decision_outcome":
            return ChatStatusInfo(kind: .subagent, phrase: "scoring a past decision")
        // Eval lab
        case "list_eval_suites", "create_eval_suite":
            return ChatStatusInfo(kind: .tests, phrase: "setting up an eval")
        case "run_eval":
            return ChatStatusInfo(kind: .tests, phrase: "running an eval")
        case "compare_eval_runs":
            return ChatStatusInfo(kind: .tests, phrase: "comparing eval runs")
        // Canvases, designs and playgrounds
        case "canvas_list", "canvas_read":
            return ChatStatusInfo(kind: .canvas, phrase: "looking at a canvas")
        case "canvas_create":
            return ChatStatusInfo(kind: .canvas, phrase: "drafting a canvas")
        case "canvas_patch":
            return ChatStatusInfo(kind: .canvas, phrase: "revising a canvas")
        case "canvas_comment", "canvas_reply":
            return ChatStatusInfo(kind: .canvasComment, phrase: "commenting on a canvas")
        case "design_create":
            return ChatStatusInfo(kind: .design, phrase: "starting a design")
        case "create_mockup":
            return ChatStatusInfo(kind: .design, phrase: "creating a mockup")
        case "design_patch":
            return ChatStatusInfo(kind: .design, phrase: "suggesting design changes")
        case "design_import":
            return ChatStatusInfo(kind: .design, phrase: "importing a diagram into a design")
        case "design_comment", "design_reply":
            return ChatStatusInfo(kind: .design, phrase: "commenting on a design")
        case "design_list":
            return ChatStatusInfo(kind: .designView, phrase: "looking through your designs")
        case "design_read", "design_outline", "design_components", "design_tokens", "design_inspect":
            return ChatStatusInfo(kind: .designView, phrase: "looking at a design")
        case "design_flows":
            return ChatStatusInfo(kind: .designView, phrase: "tracing a design's flow")
        case "design_render":
            return ChatStatusInfo(kind: .designView, phrase: "rendering a design")
        case "design_comments":
            return ChatStatusInfo(kind: .designView, phrase: "reading comments on a design")
        case "start_playground", "playground_status", "stop_playground", "set_playground_openapi":
            return ChatStatusInfo(kind: .playground, phrase: "working on the playground")
        // Workflows and automations
        case "list_workflows", "read_workflow":
            return ChatStatusInfo(kind: .workflow, phrase: "looking over a workflow")
        case "propose_workflow_edit":
            return ChatStatusInfo(kind: .workflow, phrase: "sketching a workflow")
        case "list_triggers":
            return ChatStatusInfo(kind: .workflow, phrase: "checking your automations")
        case "propose_trigger":
            return ChatStatusInfo(kind: .workflow, phrase: "sketching an automation")
        case "test_trigger":
            return ChatStatusInfo(kind: .workflow, phrase: "dry-running an automation")
        // Media
        case "generate_image", "image_generation", "image_gen":
            return ChatStatusInfo(kind: .image, phrase: "creating an image")
        case "start_video", "update_video", "finish_video", "fail_video":
            return ChatStatusInfo(kind: .videoRender, phrase: "rendering a video")
        case "start_audio", "update_audio", "finish_audio", "fail_audio", "generate_music":
            return ChatStatusInfo(kind: .audioRender, phrase: "rendering audio")
        case "render_pdf":
            return ChatStatusInfo(kind: .pdf, phrase: "creating a PDF")
        // Connectors, secrets, apps and data
        case "list_connectors":
            return ChatStatusInfo(kind: .connector, phrase: "checking your connectors")
        case "propose_connector":
            return ChatStatusInfo(kind: .connector, phrase: "suggesting a connector")
        case "list_messaging_bridges":
            return ChatStatusInfo(kind: .inbox, phrase: "checking your messaging bridges")
        case "send_channel_notification":
            return ChatStatusInfo(kind: .inbox, phrase: "sending you a notification")
        case "list_local_models":
            return ChatStatusInfo(kind: .install, phrase: "checking your local models")
        case "list_secret_names":
            return ChatStatusInfo(kind: .secret, phrase: "checking which secrets you have")
        case "propose_secret":
            return ChatStatusInfo(kind: .secret, phrase: "asking for a secret")
        case "list_custom_apps", "get_custom_app":
            return ChatStatusInfo(kind: .customApp, phrase: "inspecting a custom app")
        case "create_custom_app":
            return ChatStatusInfo(kind: .customApp, phrase: "creating a custom app")
        case "update_custom_app", "sync_custom_app_nix_profile":
            return ChatStatusInfo(kind: .customApp, phrase: "updating a custom app")
        case "delete_custom_app":
            return ChatStatusInfo(kind: .customApp, phrase: "deleting a custom app")
        case "custom_app_sql":
            return ChatStatusInfo(kind: .database, phrase: "querying app data")
        case "db_inspect_schema":
            return ChatStatusInfo(kind: .database, phrase: "inspecting a database schema")
        case "db_run_readonly_query":
            return ChatStatusInfo(kind: .database, phrase: "running a read-only query")
        case "http_list_workspaces", "http_get_workspace":
            return ChatStatusInfo(kind: .http, phrase: "checking HTTP collections")
        case "http_save_request":
            return ChatStatusInfo(kind: .http, phrase: "saving an HTTP request")
        case "http_run_request":
            return ChatStatusInfo(kind: .http, phrase: "sending an HTTP request")
        // Delegation and Code Mode
        case "Agent", "Task", "delegate", "run_subagent", "run_subagents":
            return ChatStatusInfo(kind: .subagent, phrase: "delegating to a helper")
        case "run_script":
            return ChatStatusInfo(kind: .script, phrase: "running a script")
        case "search_tools":
            return ChatStatusInfo(kind: .script, phrase: "looking up tools for a script")
        // Repositories, code and pull requests
        case "search_repositories":
            return ChatStatusInfo(kind: .repoSearch, phrase: "looking for a repository")
        case "use_repository":
            return ChatStatusInfo(kind: .repoAttach, phrase: "checking out a repository")
        case "code_symbols", "code_definition", "code_callers":
            return ChatStatusInfo(kind: .searchingCode, phrase: "tracing symbols in the code")
        case "code_grep", "code_search":
            return ChatStatusInfo(kind: .searchingCode, phrase: "searching the code")
        case "codegraph_blast_radius":
            return ChatStatusInfo(kind: .searchingCode, phrase: "tracing what a change touches")
        case "codegraph_package_deps":
            return ChatStatusInfo(kind: .searchingCode, phrase: "mapping package dependencies")
        case "sync_workspace_edits", "list_turn_checkpoints":
            return ChatStatusInfo(kind: .repoHistory, phrase: "looking over the workspace's changes")
        case "request_packages":
            return ChatStatusInfo(kind: .install, phrase: "asking to install packages")
        case "list_installed_packages":
            return ChatStatusInfo(kind: .install, phrase: "checking installed packages")
        case "get_pr_diff", "get_pr_review_guide":
            return ChatStatusInfo(kind: .pullRequest, phrase: "reviewing a pull request")
        case "list_pr_checks":
            return ChatStatusInfo(kind: .tests, phrase: "checking a pull request's checks")
        case "propose_pr_review", "draft_pr_thread_reply":
            return ChatStatusInfo(kind: .pullRequest, phrase: "drafting a pull request review")
        case "request_push":
            return ChatStatusInfo(kind: .push, phrase: "asking to push a branch")
        case "get_pr_gate_config":
            return ChatStatusInfo(kind: .tests, phrase: "checking PR quality gate settings")
        case "infer_repo_gates":
            return ChatStatusInfo(kind: .searchingCode, phrase: "analyzing repository for gates.yaml")
        case "validate_gates_yaml":
            return ChatStatusInfo(kind: .tests, phrase: "validating gates.yaml rules")
        case "run_pr_gates":
            return ChatStatusInfo(kind: .tests, phrase: "running PR quality gates")
        case "propose_pr_gate_settings":
            return ChatStatusInfo(kind: .persona, phrase: "proposing PR quality gate settings")
        // Bookkeeping that isn't work worth picturing
        case "whoami":
            return ChatStatusInfo(kind: .thinking, phrase: "getting its bearings")
        case "set_chat_title":
            return ChatStatusInfo(kind: .thinking, phrase: "naming the conversation")
        case "Read", "read", "read_file", "LS", "list", "list_dir":
            if let fp = input["file_path"]?.stringValue,
               fp.contains(".vesper-run/attachments/generated/") || fp.contains(".lazyagents/attachments/generated/") {
                return ChatStatusInfo(kind: .imageView, phrase: "looking at the image")
            }
            return ChatStatusInfo(kind: .readingCode, phrase: "reading the code")
        case "Glob", "glob", "Grep", "grep":
            return ChatStatusInfo(kind: .searchingCode, phrase: "searching the code")
        case "Edit", "edit", "MultiEdit", "Write", "write", "NotebookEdit", "apply_patch", "patch":
            return ChatStatusInfo(kind: .writingCode, phrase: "writing code")
        case "shell", "Bash", "bash", "exec_command", "shell_command", "run_command":
            let cmd = input["command"]?.stringValue ?? input["cmd"]?.stringValue ?? input["CommandLine"]?.stringValue ?? ""
            return shellStatus(cmd)
        case replyBlockTool:
            return replyBlockStatus(input["kind"]?.stringValue ?? "")
        default:
            if tool.hasPrefix("vesper_secrets.") { return ChatStatusInfo(kind: .secret, phrase: "checking its secrets") }
            if let github = githubConnectorStatus(tool) { return github }
            if tool.contains(".") { return ChatStatusInfo(kind: .connector, phrase: "using a connector") }
            return ChatStatusInfo(kind: .thinking, phrase: "working on it")
        }
    }

    /// A GitHub connector's tools (`github.create_pull_request` once `bareTool` strips the MCP prefix)
    /// get the GitHub scenes rather than the generic connector plug.
    private static func githubConnectorStatus(_ tool: String) -> ChatStatusInfo? {
        guard tool.contains(/(^|[._-])github[._-]/.ignoresCase()) else { return nil }
        return tool.contains(/(create|update|merge)\w*pull_?request/.ignoresCase())
            ? ChatStatusInfo(kind: .pullRequest, phrase: "preparing a pull request")
            : ChatStatusInfo(kind: .github, phrase: "working on GitHub")
    }

    /// Extracts a concise, human-scannable concrete target (filename, search pattern, command, URL,
    /// page path, or subagent batch summary) from a tool call's input payload.
    public static func targetOf(tool rawTool: String, input: JSONValue) -> String? {
        let tool = bareTool(rawTool)
        switch tool {
        case "Read", "read", "read_file", "Edit", "edit", "MultiEdit", "Write", "write", "NotebookEdit":
            let raw = input["file_path"]?.stringValue
                ?? input["Path"]?.stringValue
                ?? input["path"]?.stringValue
            return raw.flatMap(shortPath)
        case "LS", "list", "list_dir":
            let raw = input["path"]?.stringValue ?? input["directory"]?.stringValue
            return raw.flatMap(shortPath)
        case "Grep", "grep":
            let pattern = input["pattern"]?.stringValue ?? input["query"]?.stringValue
            return pattern.flatMap { trimmedSingleLine($0, maxLength: 44) }
        case "Glob", "glob":
            return input["pattern"]?.stringValue.flatMap { trimmedSingleLine($0, maxLength: 44) }
        case "apply_patch", "patch":
            if case .array(let files) = input["files"], let first = files.first?.stringValue {
                let stripped = first
                    .replacingOccurrences(of: #"^(update|add|delete)\s+"#, with: "", options: [.regularExpression, .caseInsensitive])
                return shortPath(stripped)
            }
            let raw = input["file_path"]?.stringValue ?? input["path"]?.stringValue
            return raw.flatMap(shortPath)
        case "shell", "Bash", "bash", "exec_command", "shell_command", "run_command":
            if let summary = input["toolSummary"]?.stringValue,
               let clean = trimmedSingleLine(summary, maxLength: 52) {
                return clean
            }
            let cmd = input["command"]?.stringValue ?? input["cmd"]?.stringValue ?? input["CommandLine"]?.stringValue ?? ""
            return trimmedSingleLine(cmd, maxLength: 52)
        case "WebSearch", "web_search", "websearch":
            let q = input["query"]?.stringValue ?? input["q"]?.stringValue
            return q.flatMap { trimmedSingleLine($0, maxLength: 48) }
        case "WebFetch", "webfetch", "browser_snapshot", "fetch_url":
            guard let raw = input["url"]?.stringValue,
                  let trimmed = trimmedSingleLine(raw, maxLength: 120) else { return nil }
            if let url = URL(string: trimmed), let host = url.host, !host.isEmpty {
                let path = url.path
                let combined = (path.isEmpty || path == "/") ? host : "\(host)\(path)"
                return trimmedSingleLine(combined, maxLength: 48)
            }
            return trimmedSingleLine(trimmed, maxLength: 48)
        case "read_page", "patch_page", "create_page", "move_page", "delete_page", "page_outline", "set_properties", "write_note":
            let p = input["path"]?.stringValue ?? input["title"]?.stringValue
            return p.flatMap { trimmedSingleLine($0, maxLength: 48) }
        case "search_knowledge", "search_memory", "search_chats", "search_library", "search_repositories":
            let q = input["query"]?.stringValue ?? input["q"]?.stringValue
            return q.flatMap { trimmedSingleLine($0, maxLength: 48) }
        case "run_subagent":
            let label = input["role"]?.stringValue ?? input["type"]?.stringValue
            return label.flatMap { trimmedSingleLine($0, maxLength: 44) }
        case "run_subagents":
            if case .array(let tasks) = input["tasks"], !tasks.isEmpty {
                return "\(tasks.count) parallel \(tasks.count == 1 ? "worker" : "workers")"
            }
            return nil
        case "get_ticket", "update_ticket", "comment_ticket", "claim_ticket":
            let key = input["key"]?.stringValue ?? input["id"]?.stringValue ?? input["title"]?.stringValue
            return key.flatMap { trimmedSingleLine($0, maxLength: 44) }
        case "generate_image", "image_generation", "image_gen", "generate_music":
            return input["prompt"]?.stringValue.flatMap { trimmedSingleLine($0, maxLength: 48) }
        case "http_run_request", "http_request":
            let method = input["method"]?.stringValue?.uppercased() ?? ""
            let url = input["url"]?.stringValue ?? ""
            let combined = [method, url].filter { !$0.isEmpty }.joined(separator: " ")
            return trimmedSingleLine(combined, maxLength: 52)
        case "get_pr_gate_config", "infer_repo_gates", "run_pr_gates":
            let target = input["repository"]?.stringValue ?? input["branch"]?.stringValue ?? input["preset"]?.stringValue
            return target.flatMap { trimmedSingleLine($0, maxLength: 48) }
        case "propose_pr_gate_settings":
            let target = input["persona"]?.stringValue ?? input["repository"]?.stringValue
            return target.flatMap { trimmedSingleLine($0, maxLength: 48) }
        case "validate_gates_yaml":
            return ".vesper/gates.yaml"
        default:
            return nil
        }
    }

    /// Parses a mid-turn assistant narration line, extracting `"New approach:"` / `"Surprise:"` tags
    /// promised in `AssistantInstructions` (`server/internal/agents/assistant.go`).
    public static func parseNarration(_ rawText: String) -> (tag: ChatIntentTag?, text: String)? {
        let trimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !trimmed.contains("```") else { return nil }
        let firstLine = trimmed
            .split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: true)
            .first
            .map { String($0).trimmingCharacters(in: .whitespacesAndNewlines) } ?? trimmed
        let lower = firstLine.lowercased()
        if lower.hasPrefix("new approach:") {
            let body = String(firstLine.dropFirst("new approach:".count)).trimmingCharacters(in: .whitespacesAndNewlines)
            guard !body.isEmpty else { return nil }
            return (.approach, body.count > 220 ? String(body.prefix(219)) + "…" : body)
        }
        if lower.hasPrefix("surprise:") {
            let body = String(firstLine.dropFirst("surprise:".count)).trimmingCharacters(in: .whitespacesAndNewlines)
            guard !body.isEmpty else { return nil }
            return (.surprise, body.count > 220 ? String(body.prefix(219)) + "…" : body)
        }
        guard trimmed.count <= 220 else { return nil }
        let collapsed = trimmed.split(whereSeparator: { $0.isNewline || $0.isWhitespace }).joined(separator: " ")
        guard !collapsed.isEmpty else { return nil }
        return (nil, collapsed)
    }

    private static func jsonInt(_ value: JSONValue?) -> Int? {
        switch value {
        case .int(let n): n
        case .double(let d) where d.isFinite: Int(d.rounded())
        default: nil
        }
    }

    private static func shortPath(_ raw: String) -> String? {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !s.isEmpty else { return nil }
        if s.hasPrefix("/workspace/") {
            s = String(s.dropFirst("/workspace/".count))
        }
        let parts = s.split(separator: "/", omittingEmptySubsequences: true)
        guard let last = parts.last else { return trimmedSingleLine(s, maxLength: 48) }
        if parts.count >= 2 {
            let two = "\(parts[parts.count - 2])/\(last)"
            if two.count <= 46 { return two }
        }
        return trimmedSingleLine(String(last), maxLength: 48)
    }

    private static func trimmedSingleLine(_ raw: String, maxLength: Int) -> String? {
        let firstLine = raw
            .split(whereSeparator: { $0.isNewline })
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first(where: { !$0.isEmpty }) ?? ""
        let collapsed = firstLine.split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
        guard !collapsed.isEmpty else { return nil }
        if collapsed.count <= maxLength { return collapsed }
        return String(collapsed.prefix(max(1, maxLength - 1))) + "…"
    }

    // MARK: Turn Windows & History (`web/lib/chat-ui.ts`)

    /// Each turn's last assistant reply gets the window of events between the turn's start
    /// and the next one's. A turn starts at a user message, or right after an earlier turn's
    /// reply when the assistant replies again on its own (a different run turn, e.g. reacting
    /// to generated images). Mid-turn steer messages keep the active turn's window open.
    public static func turnWindows(for messages: [API.ChatMessage]) -> [String: ChatTurnWindow] {
        var out: [String: ChatTurnWindow] = [:]
        var since: String?
        var reply: API.ChatMessage?
        var followup = false

        func close(until: String?) {
            if let r = reply {
                out[r.id] = ChatTurnWindow(since: since, until: until, followup: followup)
            }
        }
        func turnKey(_ m: API.ChatMessage) -> String? {
            guard let seq = m.turnSeq else { return nil }
            return "\(m.runId ?? ""):\(seq)"
        }

        for m in messages {
            if m.role == .user {
                if reply == nil && since != nil && m.runId == nil && m.turnSeq == nil { continue }
                close(until: m.createdAt)
                since = m.createdAt
                reply = nil
                followup = false
            } else if m.role == .assistant {
                if let prev = reply, let currKey = turnKey(m), let prevKey = turnKey(prev), currKey != prevKey {
                    close(until: prev.createdAt)
                    since = prev.createdAt
                    followup = true
                }
                reply = m
            }
        }
        close(until: nil)
        return out
    }

    /// Where the running turn's events start: the newest message. That is the person's message
    /// for a turn they started (walking back over mid-turn steers), or the previous reply/note
    /// for a turn the assistant takes on its own, so earlier turns' opening line and steps
    /// aren't shown again.
    public static func runningSince(for messages: [API.ChatMessage]) -> String? {
        guard !messages.isEmpty else { return nil }
        var i = messages.count - 1
        if messages[i].role == .user {
            while i > 0 && messages[i - 1].role == .user && messages[i].runId == nil && messages[i].turnSeq == nil {
                i -= 1
            }
        }
        return messages[i].createdAt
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
        var out: [String: ChatEndedTurn] = [:]
        var open: API.ChatMessage?

        for m in messages {
            if m.role == .assistant {
                open = nil
            } else if m.role == .system && m.turnSeq != nil, let started = open {
                out[m.id] = ChatEndedTurn(
                    outcome: .failed,
                    since: started.createdAt,
                    until: m.createdAt,
                    end: APIDate.epoch(m.createdAt)
                )
                open = nil
            } else if m.role == .user {
                // Mid-turn steer messages carry no run/turn; keep the active turn open.
                if let started = open, started.runId != nil, m.runId == nil && m.turnSeq == nil {
                    continue
                }
                if let started = open {
                    out[started.id] = ChatEndedTurn(outcome: .stopped, since: started.createdAt, until: m.createdAt)
                }
                open = m
            }
        }
        if let started = open, !running {
            out[started.id] = ChatEndedTurn(outcome: .stopped, since: started.createdAt)
        }
        return out
    }

    /// Deduplicated, order-preserving run IDs referenced by finished or ended turns in `messages`.
    public static func historicalRunIds(
        for messages: [API.ChatMessage],
        turnWindows: [String: ChatTurnWindow],
        endedTurns: [String: ChatEndedTurn]
    ) -> [String] {
        var seen: Set<String> = []
        var ids: [String] = []
        for m in messages {
            guard turnWindows[m.id] != nil || endedTurns[m.id] != nil,
                  let runId = m.runId, !runId.isEmpty,
                  seen.insert(runId).inserted else { continue }
            ids.append(runId)
        }
        return ids
    }

    public static func fold(events: [ChatRunEvent], since: String? = nil, until: String? = nil, now: Date = Date()) -> ChatTurnActivity {
        let minEpoch = since.map(APIDate.epoch) ?? 0
        let parsed = parseEventWindow(events: events, since: since, until: until)

        let started = since != nil ? minEpoch : parsed.firstAt
        let nowEpoch = now.timeIntervalSince1970
        let elapsedMs = started.map { max(0, Int(((nowEpoch - $0) * 1000).rounded())) }
        let phaseElapsedMs = parsed.phaseStart.map { max(0, Int(((nowEpoch - $0) * 1000).rounded())) }
        let timingPhase = parsed.timingPhase ?? .thinking
        let thinkingDurationMs = parsed.closedThinkingMs + (parsed.timingPhase == .thinking ? (phaseElapsedMs ?? 0) : 0)
        let lastEvent = parsed.lastAt ?? started
        let idleMs = lastEvent.map { max(0, Int(((nowEpoch - $0) * 1000).rounded())) }
        let newest = parsed.calls.last
        let doneAt: TimeInterval? = {
            guard let newest, newest.done, newest.tool != replyBlockTool else { return nil }
            return parsed.callTimes[newest.key]?.doneAt
        }()
        let between = doneAt.map { Int(((nowEpoch - $0) * 1000).rounded()) >= nextStepAfterMs } ?? false
        let quietThreshold = (newest != nil && newest?.done == false) ? quietRunningMs : quietAfterMs
        let quiet = idleMs.map { $0 >= quietThreshold } ?? false

        var status = computeStatus(calls: parsed.calls, between: between, phase: parsed.activePhase)
        var activeTarget = computeActiveTarget(calls: parsed.calls, between: between, phase: parsed.activePhase)
        var liveness: ChatGateLiveness? = nil
        if let gateLive = [parsed.prGateStaging, parsed.prGateLive].compactMap({ $0 }).first(where: \.isRunning) {
            status = ChatStatusInfo(kind: .tests, phrase: "verifying PR quality gates")
            let runningList = gateLive.runningChecks
            if runningList.count > 1 {
                let names = runningList.map(\.name).joined(separator: ", ")
                activeTarget = trimmedSingleLine("\(runningList.count) gates in parallel · \(names)", maxLength: 52)
                liveness = gateLive.activeLiveness(now: now)
            } else if let running = runningList.first {
                if let prog = running.progressLabel, !prog.isEmpty {
                    activeTarget = trimmedSingleLine("\(running.name) · \(prog)", maxLength: 52)
                } else if let cmd = running.command, !cmd.isEmpty {
                    activeTarget = trimmedSingleLine("\(running.name) · \(cmd)", maxLength: 52)
                } else {
                    activeTarget = trimmedSingleLine(running.name, maxLength: 52)
                }
                liveness = running.liveness(now: now)
                    ?? ChatGateLiveness.evaluate(lastActivityEpoch: gateLive.updatedAt, now: now)
            } else if let branch = gateLive.branch, !branch.isEmpty {
                activeTarget = trimmedSingleLine(branch, maxLength: 52)
                liveness = ChatGateLiveness.evaluate(lastActivityEpoch: gateLive.updatedAt, now: now)
            }
        } else if newest != nil && newest?.done == false {
            liveness = ChatGateLiveness.evaluate(lastActivityEpoch: lastEvent, now: now)
        }
        let (steps, planned) = buildSteps(
            calls: parsed.calls,
            callTimes: parsed.callTimes,
            callNarrations: parsed.callNarrations,
            between: between,
            phase: parsed.activePhase,
            plans: parsed.plans,
            scripts: parsed.scripts
        )
        let toolCallCount = parsed.calls.filter { $0.tool != replyBlockTool && !bookkeeping.contains(bareTool($0.tool)) }.count

        return ChatTurnActivity(
            status: status,
            activeTarget: activeTarget,
            openingLine: parsed.openingLine,
            latestNarration: parsed.latestNarration,
            steps: steps,
            subagents: parsed.subagents,
            toolCallCount: toolCallCount,
            planned: planned,
            elapsedMs: elapsedMs,
            phaseElapsedMs: phaseElapsedMs,
            timingPhase: timingPhase,
            thinkingDurationMs: thinkingDurationMs,
            thinkingBlocks: parsed.thinkingBlocks,
            recalledContext: parsed.recalledContext,
            idleMs: idleMs,
            between: between,
            quiet: quiet,
            activePhase: parsed.activePhase,
            prGateLive: parsed.prGateLive,
            prGateStaging: parsed.prGateStaging,
            runnerNotices: parsed.runnerNotices,
            liveness: liveness,
            scripts: parsed.scripts.scripts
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
        let minEpoch = since.map(APIDate.epoch) ?? 0
        let parsed = parseEventWindow(events: events, since: since, until: until)
        let started = since != nil ? minEpoch : parsed.firstAt
        let last = end ?? parsed.lastAt
        let durationMs = (started != nil && last != nil) ? max(0, Int(((last! - started!) * 1000).rounded())) : nil
        let thinkingDurationMs: Int? = {
            guard parsed.firstAt != nil, started != nil, let last else { return nil }
            let trailing: Int
            if parsed.timingPhase == .thinking, let phaseStart = parsed.phaseStart {
                trailing = max(0, Int(((last - phaseStart) * 1000).rounded()))
            } else {
                trailing = 0
            }
            return parsed.closedThinkingMs + trailing
        }()
        let memoryDiffs = extractMemoryDiffs(from: parsed.calls)
        let toolCallCount = parsed.calls.filter { $0.tool != replyBlockTool && !bookkeeping.contains(bareTool($0.tool)) }.count
        guard toolCallCount > 0 else {
            return ChatFinishedTurn(
                steps: [],
                durationMs: durationMs,
                thinkingDurationMs: thinkingDurationMs,
                thinkingBlocks: parsed.thinkingBlocks,
                memoryDiffs: memoryDiffs,
                recalledContext: parsed.recalledContext,
                subagents: parsed.subagents,
                toolCallCount: 0,
                scripts: parsed.scripts.scripts
            )
        }
        var (steps, _) = buildSteps(
            calls: parsed.calls,
            callTimes: parsed.callTimes,
            callNarrations: parsed.callNarrations,
            between: false,
            phase: nil,
            plans: parsed.plans,
            scripts: parsed.scripts
        )
        for idx in steps.indices where steps[idx].state == .active {
            let scriptFailed = steps[idx].scriptId.flatMap { parsed.scripts.byId[$0] }?.status.failed == true
            steps[idx].state = outcome == .failed || scriptFailed ? .failed : .done
        }
        return ChatFinishedTurn(
            steps: steps,
            durationMs: durationMs,
            thinkingDurationMs: thinkingDurationMs,
            thinkingBlocks: parsed.thinkingBlocks,
            memoryDiffs: memoryDiffs,
            recalledContext: parsed.recalledContext,
            subagents: parsed.subagents,
            toolCallCount: toolCallCount,
            scripts: parsed.scripts.scripts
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
        var diffs: [ChatMemoryDiff] = []
        for call in calls where call.done && !call.failed {
            let name = bareTool(call.tool)
            guard name == "save_memory" || name == "update_memory" || name == "forget_memory" else { continue }
            let inputObj: [String: JSONValue] = {
                if case .object(let o) = call.input { return o }
                return [:]
            }()
            let outputObj: [String: JSONValue] = {
                guard let raw = call.output?.data(using: .utf8),
                      let decoded = try? JSONDecoder().decode(JSONValue.self, from: raw),
                      case .object(let o) = decoded else { return [:] }
                return o
            }()

            switch name {
            case "save_memory":
                let memId = outputObj["id"]?.stringValue
                let actionRaw = outputObj["action"]?.stringValue ?? "created"
                let action: ChatMemoryDiff.Action = actionRaw == "updated" ? .updated : .created
                let title = outputObj["title"]?.stringValue ?? inputObj["title"]?.stringValue ?? "Memory"
                let summary = inputObj["summary"]?.stringValue ?? ""
                let about = outputObj["about"]?.stringValue ?? inputObj["about"]?.stringValue ?? "person"
                let prevObj: [String: JSONValue] = {
                    if case .object(let p) = outputObj["previous"] { return p }
                    return [:]
                }()
                diffs.append(ChatMemoryDiff(
                    id: "mem:\(call.key):\(memId ?? title)",
                    action: action,
                    memoryId: memId,
                    about: about,
                    title: title,
                    summary: summary,
                    previousTitle: prevObj["title"]?.stringValue,
                    previousSummary: prevObj["summary"]?.stringValue,
                    type: inputObj["type"]?.stringValue ?? prevObj["type"]?.stringValue
                ))

            case "update_memory":
                let memObj: [String: JSONValue] = {
                    if case .object(let m) = outputObj["memory"] { return m }
                    return outputObj
                }()
                let memId = memObj["id"]?.stringValue ?? inputObj["id"]?.stringValue
                let title = memObj["title"]?.stringValue ?? inputObj["title"]?.stringValue ?? "Memory"
                let summary = memObj["summary"]?.stringValue ?? inputObj["summary"]?.stringValue ?? ""
                let about = memObj["about"]?.stringValue ?? "person"
                diffs.append(ChatMemoryDiff(
                    id: "mem:\(call.key):\(memId ?? title)",
                    action: .updated,
                    memoryId: memId,
                    about: about,
                    title: title,
                    summary: summary,
                    type: memObj["type"]?.stringValue ?? inputObj["type"]?.stringValue
                ))

            case "forget_memory":
                let memId = outputObj["forgotten"]?.stringValue ?? inputObj["id"]?.stringValue
                let title = outputObj["title"]?.stringValue ?? "Memory"
                diffs.append(ChatMemoryDiff(
                    id: "mem:\(call.key):\(memId ?? title)",
                    action: .forgotten,
                    memoryId: memId,
                    about: "person",
                    title: title,
                    summary: ""
                ))

            default:
                break
            }
        }
        return diffs
    }

    /// Extracts plan progress from a `planned` turn for the pinned checklist bar above the composer.
    public static func planProgress(steps: [ChatTurnStep], planned: Bool) -> ChatPlanProgress? {
        guard planned else { return nil }
        let planOnly = steps.filter { $0.key.contains("#") }
        guard !planOnly.isEmpty else { return nil }
        let completed = planOnly.filter { $0.state == .done }.count
        let failed = planOnly.filter { $0.state == .failed }.count
        let active = planOnly.first { $0.state == .active }
        return ChatPlanProgress(
            steps: planOnly,
            completed: completed,
            failed: failed,
            total: planOnly.count,
            activeStep: active
        )
    }

    /// Delay (ms) before the first mid-turn usage/quota refresh should fire for a running turn.
    /// Waits until the turn has been running for `intervalMs` (60s), or returns `0` if already past.
    public static func longTurnUsageRefreshDelayMs(
        sinceEpochMs: Int?,
        nowEpochMs: Int,
        intervalMs: Int = longTurnUsageRefreshIntervalMs
    ) -> Int {
        guard intervalMs > 0 else { return 0 }
        guard let sinceEpochMs else { return intervalMs }
        let elapsed = max(0, nowEpochMs - sinceEpochMs)
        return elapsed < intervalMs ? intervalMs - elapsed : 0
    }

    /// Mirrors Go `harness.thinkingHeading` and `web/lib/chat-ui.ts` for reasoning block headings.
    public static func thinkingHeading(_ text: String) -> String? {
        var latest: String?
        for raw in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if s.isEmpty { continue }
            var candidate = ""
            if s.hasPrefix("**"), s.hasSuffix("**"), s.count > 4 {
                let inner = String(s.dropFirst(2).dropLast(2))
                if inner.contains("**") { continue }
                candidate = inner
            } else {
                var hashes = 0
                var idx = s.startIndex
                while idx < s.endIndex && s[idx] == "#" && hashes < 4 {
                    hashes += 1
                    idx = s.index(after: idx)
                }
                guard (1...3).contains(hashes), idx < s.endIndex, s[idx] == " " || s[idx] == "\t" else { continue }
                candidate = String(s[idx...]).trimmingCharacters(in: .whitespaces)
            }
            let cleaned = candidate
                .replacingOccurrences(of: "`", with: "")
                .split(whereSeparator: { $0.isWhitespace })
                .joined(separator: " ")
                .trimmingCharacters(in: CharacterSet(charactersIn: ":."))
                .trimmingCharacters(in: .whitespaces)
            guard cleaned.count >= 3 && cleaned.count <= 90 else { continue }
            if cleaned.contains("://") || cleaned.contains("=")
                || cleaned.contains("/Users/") || cleaned.contains("/home/")
                || cleaned.contains("/etc/") || cleaned.contains("/var/")
                || cleaned.contains("/tmp/") {
                continue
            }
            latest = cleaned.count > 64 ? String(cleaned.prefix(63)) + "…" : cleaned
        }
        return latest
    }

    public static func foldSteps(_ steps: [ChatTurnStep]) -> (earlier: Int, shown: [ChatTurnStep], later: Int) {
        let doneKeys = steps.filter { $0.state == .done }.map(\.key)
        let hiddenDone = Set(doneKeys.count > 3 ? Array(doneKeys.dropLast(2)) : [])
        let plannedKeys = steps.filter { $0.state == .planned }.map(\.key)
        let hiddenPlanned = Set(plannedKeys.count > 4 ? Array(plannedKeys.dropFirst(4)) : [])
        let hidden = hiddenDone.union(hiddenPlanned)
        return (
            earlier: doneKeys.count > 3 ? doneKeys.count - 2 : 0,
            shown: steps.filter { !hidden.contains($0.key) },
            later: max(0, plannedKeys.count - 4)
        )
    }

    /// A failed turn opens on where it failed: steps before the first failure fold into a count.
    public static func foldStepsFromFailure(_ steps: [ChatTurnStep]) -> (earlier: Int, shown: [ChatTurnStep]) {
        let at = steps.firstIndex(where: { $0.state == .failed }) ?? 0
        return (earlier: at, shown: Array(steps.dropFirst(at)))
    }

    /// Summary line for a finished working card ("Worked for 2m 14s · Thought for 32s · 7 steps").
    public static func finishedSummary(
        outcome: ChatTurnOutcome,
        stepCount: Int,
        durationMs: Int?,
        thinkingDurationMs: Int? = nil
    ) -> String {
        let verb: String
        switch outcome {
        case .done: verb = "Worked for"
        case .failed: verb = "Failed after"
        case .stopped: verb = "Stopped after"
        }
        let lead: String
        if let durationMs, durationMs >= 1000 {
            lead = "\(verb) \(formatSpan(ms: durationMs))"
        } else {
            lead = String(verb.split(separator: " ").first ?? Substring(verb))
        }
        var parts = [lead]
        if let thinkingDurationMs, thinkingDurationMs >= 1000 {
            parts.append("Thought for \(formatSpan(ms: thinkingDurationMs))")
        }
        let noun = stepCount == 1 ? "step" : "steps"
        parts.append("\(stepCount) \(noun)")
        return parts.joined(separator: " · ")
    }

    public static func formatSpan(ms: Int) -> String {
        let s = max(0, ms) / 1000
        if s < 60 { return "\(s)s" }
        let m = s / 60
        if m < 60 { return "\(m)m \(String(format: "%02d", s % 60))s" }
        return "\(m / 60)h \(String(format: "%02d", m % 60))m"
    }

    public static func replyCost(_ cost: Double?) -> String? {
        guard let cost, cost.isFinite, cost > 0 else { return nil }
        if cost < 0.001 { return "< $0.001" }
        return cost < 1 ? String(format: "$%.3f", cost) : String(format: "$%.2f", cost)
    }

    // MARK: Private Activity Helpers

    private struct ParsedEventWindow {
        var calls: [ChatToolCall]
        var callTimes: [Int: (at: TimeInterval, doneAt: TimeInterval?)]
        var callNarrations: [Int: ChatDecisionNarration]
        var firstAt: TimeInterval?
        var lastAt: TimeInterval?
        var openingLine: String?
        var latestNarration: ChatDecisionNarration?
        var activePhase: Phase?
        var timingPhase: ChatTurnTimingPhase?
        var phaseStart: TimeInterval?
        var closedThinkingMs: Int
        var thinkingBlocks: [ChatThinkingBlock]
        /// The server's plan events, oldest first (see `planSnapshot`).
        var plans: [PlanSnapshot]
        /// Subagent worker lanes spawned during this turn, in spawn order.
        var subagents: [ChatSubagentLane]
        /// Auto-RAG context items recalled before this turn.
        var recalledContext: ChatRecalledContext?
        /// Latest run_pr_gates progress snapshot emitted during this turn.
        var prGateLive: ChatPRGateLiveState?
        /// Latest push staging gate snapshot emitted during this turn.
        var prGateStaging: ChatPRGateLiveState?
        /// Inline runner environment chips and warning/recovery notices.
        var runnerNotices: [ChatRunnerNotice]
        /// The turn's `run_script` calls and which tool call ran each.
        var scripts: ChatScriptFold
    }

    private static func parseEventWindow(events: [ChatRunEvent], since: String?, until: String?) -> ParsedEventWindow {
        let minEpoch = since.map(APIDate.epoch) ?? 0
        let maxEpoch = until.map(APIDate.epoch) ?? Double.infinity

        var calls: [ChatToolCall] = []
        var openCalls: [String: Int] = [:]
        var openToolIds: Set<String> = []
        var callTimes: [Int: (at: TimeInterval, doneAt: TimeInterval?)] = [:]
        var callNarrations: [Int: ChatDecisionNarration] = [:]
        var firstAt: TimeInterval?
        var lastAt: TimeInterval?
        var firstAssistantText: String?
        var openingLine: String?
        var pendingNarration: ChatDecisionNarration?
        var latestNarration: ChatDecisionNarration?
        var activePhase: Phase?
        var timingPhase: ChatTurnTimingPhase? = since != nil ? .thinking : nil
        var phaseStart: TimeInterval? = since != nil ? minEpoch : nil
        var closedThinkingMs = 0
        var thinkingBlocks: [ChatThinkingBlock] = []
        var plans: [PlanSnapshot] = []
        var subagentOrder: [String] = []
        var subagentById: [String: ChatSubagentLane] = [:]
        var recalledContext: ChatRecalledContext?
        var prGateLive: ChatPRGateLiveState?
        var prGateStaging: ChatPRGateLiveState?
        var runnerNotices: [ChatRunnerNotice] = []
        var scripts = ChatScriptFold()

        func transition(to next: ChatTurnTimingPhase, at: TimeInterval, resetIfSame: Bool = false) {
            guard let current = timingPhase else {
                timingPhase = next
                phaseStart = at
                return
            }
            if current == next {
                if resetIfSame { phaseStart = at }
                return
            }
            if current == .thinking, let start = phaseStart {
                closedThinkingMs += max(0, Int(((at - start) * 1000).rounded()))
            }
            timingPhase = next
            phaseStart = at
        }

        func ingestSubagentEvent(_ e: ChatRunEvent, at: TimeInterval) {
            guard let subId = e.payload["subagent_id"]?.stringValue, !subId.isEmpty else { return }
            var lane = subagentById[subId] ?? {
                subagentOrder.append(subId)
                return ChatSubagentLane(
                    id: subId,
                    agentType: e.payload["subagent_type"]?.stringValue ?? "subagent"
                )
            }()
            if let agentType = e.payload["subagent_type"]?.stringValue, !agentType.isEmpty {
                lane.agentType = agentType
            }
            if let role = e.payload["subagent_role"]?.stringValue, !role.isEmpty {
                lane.role = role
            }
            if let tier = e.payload["subagent_tier"]?.stringValue, !tier.isEmpty {
                lane.tier = tier
            }
            if let model = e.payload["subagent_model"]?.stringValue, !model.isEmpty {
                lane.model = model
            }

            switch e.type {
            case "lifecycle":
                let state = e.payload["state"]?.stringValue ?? ""
                switch state {
                case "subagent_queued":
                    if case .bool(let isolated) = e.payload["isolated"] {
                        lane.isolated = isolated
                    }
                    if lane.state != .running && lane.state != .done && lane.state != .failed {
                        lane.state = .queued
                    }
                case "subagent_started":
                    if case .bool(let isolated) = e.payload["isolated"] {
                        lane.isolated = isolated
                    }
                    lane.state = .running
                    if lane.startedAt == nil { lane.startedAt = at }
                case "subagent_finished":
                    if case .bool(let isolated) = e.payload["isolated"] {
                        lane.isolated = isolated
                    }
                    let status = e.payload["status"]?.stringValue ?? ""
                    lane.state = status == "failed" ? .failed : .done
                    lane.endedAt = at
                    if let err = e.payload["error"]?.stringValue, !err.isEmpty {
                        lane.error = err
                    }
                    if let mergeStatus = e.payload["merge_status"]?.stringValue, !mergeStatus.isEmpty {
                        lane.mergeStatus = mergeStatus
                    }
                    if let files = jsonInt(e.payload["files_changed"]) {
                        lane.filesChanged = max(0, files)
                    }
                    if let added = jsonInt(e.payload["lines_added"]) {
                        lane.linesAdded = max(0, added)
                    }
                    if let removed = jsonInt(e.payload["lines_removed"]) {
                        lane.linesRemoved = max(0, removed)
                    }
                    if case .array(let rawConflicts) = e.payload["conflict_files"] {
                        lane.conflictFiles = rawConflicts.compactMap { $0.stringValue }.filter { !$0.isEmpty }
                    }
                    if let count = jsonInt(e.payload["tool_calls"]) {
                        lane.toolCallCount = max(lane.toolCallCount, count)
                    }
                    if let dur = jsonInt(e.payload["duration_ms"]) {
                        lane.durationMs = dur
                    } else if let start = lane.startedAt {
                        lane.durationMs = max(0, Int(((at - start) * 1000).rounded()))
                    }
                    lane.currentStatus = nil
                    lane.currentTarget = nil
                default:
                    break
                }

            case "tool_call":
                if lane.state == .queued {
                    lane.state = .running
                    if lane.startedAt == nil { lane.startedAt = at }
                }
                let tool = e.payload["tool"]?.stringValue ?? ""
                let input = e.payload["input"] ?? .object([:])
                if !bookkeeping.contains(bareTool(tool)) {
                    lane.toolCallCount += 1
                    lane.currentStatus = statusOf(tool: tool, input: input)
                    lane.currentTarget = targetOf(tool: tool, input: input)
                }

            default:
                break
            }
            subagentById[subId] = lane
        }

        for e in events {
            let at = APIDate.epoch(e.at)
            if at < minEpoch || at > maxEpoch { continue }
            if firstAt == nil {
                firstAt = at
                if timingPhase == nil {
                    timingPhase = .thinking
                    phaseStart = at
                }
            }
            lastAt = max(lastAt ?? at, at)
            if case .bool(true) = e.payload["subagent"] {
                ingestSubagentEvent(e, at: at)
                continue
            }

            switch e.type {
            case "tool_call":
                activePhase = nil
                if let text = firstAssistantText, openingLine == nil {
                    openingLine = String(text.prefix(280))
                }
                let id = e.payload["id"]?.stringValue ?? ""
                let tool = e.payload["tool"]?.stringValue ?? ""
                let input = e.payload["input"] ?? .object([:])
                if !id.isEmpty { openCalls[id] = calls.count }
                openToolIds.insert(id.isEmpty ? "#\(e.seq)" : id)
                transition(to: .tool, at: at)
                calls.append(ChatToolCall(key: e.seq, tool: tool, input: input, done: false))
                callTimes[e.seq] = (at, nil)
                scripts.noteToolCall(key: e.seq, tool: tool)
                if let pending = pendingNarration, !bookkeeping.contains(bareTool(tool)) {
                    callNarrations[e.seq] = pending
                    latestNarration = pending
                    pendingNarration = nil
                }

            case "tool_result":
                activePhase = nil
                if let id = e.payload["id"]?.stringValue, let idx = openCalls[id] {
                    calls[idx].done = true
                    calls[idx].output = e.payload["output"]?.stringValue
                    if case .bool(true) = e.payload["is_error"] { calls[idx].failed = true }
                    if var times = callTimes[calls[idx].key] {
                        times.doneAt = at
                        callTimes[calls[idx].key] = times
                    }
                    if openToolIds.remove(id) != nil, openToolIds.isEmpty {
                        transition(to: .thinking, at: at)
                    }
                }

            case "lifecycle":
                let state = e.payload["state"]?.stringValue ?? ""
                if state == replyBlockTool {
                    activePhase = nil
                    transition(to: .writingReply, at: at, resetIfSame: true)
                    let kind = e.payload["kind"]?.stringValue ?? ""
                    calls.append(ChatToolCall(key: e.seq, tool: replyBlockTool, input: .object(["kind": .string(kind)]), done: true))
                    callTimes[e.seq] = (at, at)
                } else if state == planLifecycleState {
                    plans.append(planSnapshot(seq: e.seq, steps: e.payload["steps"]))
                } else if state == "context_recalled" {
                    if let parsedRecall = parseRecalledContext(e.payload) {
                        recalledContext = parsedRecall
                    }
                } else if state == "pr_gates" {
                    if let parsedGates = parsePRGateLive(e.payload, at: at) {
                        if parsedGates.isStaging {
                            prGateStaging = parsedGates
                        } else {
                            prGateLive = parsedGates
                        }
                    }
                } else if let notice = parseRunnerNotice(state: state, payload: e.payload, at: at) {
                    runnerNotices.removeAll { $0.id == notice.id }
                    runnerNotices.append(notice)
                } else if state == "activity" {
                    let phase = e.payload["phase"]?.stringValue ?? ""
                    if phase == "thinking" {
                        let detail = e.payload["detail"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
                        let prevDetail: String? = {
                            if case .thinking(let d) = activePhase { return d }
                            return nil
                        }()
                        let resolved = (detail?.isEmpty == false) ? detail : prevDetail
                        activePhase = .thinking(detail: resolved)
                        if openToolIds.isEmpty {
                            transition(to: .thinking, at: at)
                        }
                    } else if phase == "writing_reply" {
                        activePhase = .writingReply
                        if openToolIds.isEmpty {
                            transition(to: .writingReply, at: at)
                        }
                    }
                }

            case "message":
                let kind = e.payload["kind"]?.stringValue ?? ""
                let role = e.payload["role"]?.stringValue ?? ""
                let text = e.payload["text"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                if kind == "thinking" {
                    let heading = thinkingHeading(text)
                    activePhase = .thinking(detail: heading)
                    if !text.isEmpty {
                        thinkingBlocks.append(ChatThinkingBlock(seq: e.seq, text: text, heading: heading, at: at))
                    }
                    if openToolIds.isEmpty {
                        transition(to: .thinking, at: at)
                    }
                } else if role == "assistant" && kind.isEmpty {
                    activePhase = nil
                    if !text.isEmpty {
                        // Like the server's `openingLine` (runner/opening.go), the turn's first text
                        // is its opening line even after earlier tool calls (e.g. set_chat_title),
                        // so the live card shows it where the finished turn stores it.
                        if firstAssistantText == nil {
                            firstAssistantText = text
                        } else if let parsed = parseNarration(text) {
                            let openingNorm = (openingLine ?? firstAssistantText)?
                                .split(whereSeparator: { $0.isNewline || $0.isWhitespace })
                                .joined(separator: " ")
                            let isOpeningEcho = parsed.tag == nil && openingNorm != nil && parsed.text == openingNorm
                            if !isOpeningEcho {
                                let narration = ChatDecisionNarration(text: parsed.text, tag: parsed.tag, at: at)
                                pendingNarration = narration
                                // Explicit "New approach:" / "Surprise:" narrations surface immediately;
                                // untagged lines wait for a subsequent tool_call so final replies never leak.
                                if parsed.tag != nil {
                                    latestNarration = narration
                                }
                            }
                        }
                    }
                    if openToolIds.isEmpty {
                        transition(to: .writingReply, at: at)
                    }
                }

            case "script":
                // The server's record of a run_script call, written while the call is open.
                scripts.ingest(e.payload, at: at)

            default:
                break
            }
        }

        let subagents = subagentOrder.compactMap { subagentById[$0] }

        return ParsedEventWindow(
            calls: calls,
            callTimes: callTimes,
            callNarrations: callNarrations,
            firstAt: firstAt,
            lastAt: lastAt,
            openingLine: openingLine,
            latestNarration: latestNarration,
            activePhase: activePhase,
            timingPhase: timingPhase,
            phaseStart: phaseStart,
            closedThinkingMs: closedThinkingMs,
            thinkingBlocks: thinkingBlocks,
            plans: plans,
            subagents: subagents,
            recalledContext: recalledContext,
            prGateLive: prGateLive,
            prGateStaging: prGateStaging,
            runnerNotices: runnerNotices,
            scripts: scripts
        )
    }

    private static func parseRunnerNotice(state: String, payload: [String: JSONValue], at: TimeInterval) -> ChatRunnerNotice? {
        let services: [String] = {
            if case .array(let arr) = payload["services"] {
                return arr.compactMap(\.stringValue).filter { !$0.isEmpty }
            }
            if let svc = payload["service"]?.stringValue, !svc.isEmpty {
                return [svc]
            }
            return []
        }()
        let reason = payload["reason"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
        let serviceLabel: String = {
            if services.isEmpty { return "Test services" }
            return services.map { s in
                s.lowercased() == "postgres" ? "Postgres" : (s.prefix(1).uppercased() + s.dropFirst())
            }.joined(separator: ", ")
        }()
        switch state {
        case "services_ready":
            let ms = jsonInt(payload["ms"])
            let detail = ms.flatMap { $0 >= 1000 ? "Ready in \(formatSpan(ms: $0))" : nil }
            return ChatRunnerNotice(
                id: "services_ready:\(services.joined(separator: ","))",
                kind: .serviceReady,
                title: "\(serviceLabel) ready",
                detail: detail,
                services: services,
                tone: .positive,
                at: at
            )
        case "services_recovered":
            return ChatRunnerNotice(
                id: "services_recovered:\(services.joined(separator: ","))",
                kind: .serviceRecovered,
                title: "\(serviceLabel) test service conflict recovered",
                detail: reason?.isEmpty == false ? reason : "Removed stale container from an interrupted turn retry.",
                services: services,
                tone: .warning,
                at: at
            )
        case "services_failed":
            return ChatRunnerNotice(
                id: "services_failed",
                kind: .serviceFailed,
                title: "Test services failed to start",
                detail: reason?.isEmpty == false ? reason : "Database tests will fail closed until services recover.",
                services: services,
                tone: .danger,
                at: at
            )
        case "services_skipped":
            return ChatRunnerNotice(
                id: "services_skipped:\(services.joined(separator: ","))",
                kind: .serviceSkipped,
                title: "\(serviceLabel) skipped",
                detail: reason?.isEmpty == false ? reason : nil,
                services: services,
                tone: .info,
                at: at
            )
        case "docker_unavailable":
            return ChatRunnerNotice(
                id: "docker_unavailable",
                kind: .dockerUnavailable,
                title: "Docker sandbox unavailable",
                detail: reason?.isEmpty == false ? reason : nil,
                services: services,
                tone: .warning,
                at: at
            )
        default:
            return nil
        }
    }

    private static func parsePRGateLive(_ payload: [String: JSONValue], at: TimeInterval) -> ChatPRGateLiveState? {
        guard case .array(let rawChecks) = payload["checks"] else { return nil }
        var checks: [ChatPRGateCheck] = []
        checks.reserveCapacity(rawChecks.count)
        for raw in rawChecks {
            guard case .object(let obj) = raw,
                  let id = obj["id"]?.stringValue, !id.isEmpty else { continue }
            let name = obj["name"]?.stringValue ?? id
            let tier = jsonInt(obj["tier"]) ?? 1
            let category = obj["category"]?.stringValue ?? "verification"
            let statusRaw = obj["status"]?.stringValue ?? "pending"
            let status = ChatPRGateCheckStatus(rawValue: statusRaw) ?? .pending
            let blocking: Bool = {
                if case .bool(let b) = obj["blocking"] { return b }
                return true
            }()
            let reused: Bool = {
                if case .bool(let b) = obj["reused"] { return b }
                return obj["summary"]?.stringValue?.contains("(reused") == true
            }()
            let startedAt = obj["started_at"]?.stringValue.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
            let lastOutputAt = obj["last_output_at"]?.stringValue.map(APIDate.epoch).flatMap { $0 > 0 ? $0 : nil }
            let tailLines: [String] = {
                guard case .array(let arr) = obj["tail_lines"] else { return [] }
                return arr.compactMap(\.stringValue)
            }()
            let subcommands: [ChatPRGateSubcommand] = {
                guard case .array(let arr) = obj["subcommands"] else { return [] }
                return arr.enumerated().compactMap { idx, item in
                    guard case .object(let s) = item,
                          let sname = s["name"]?.stringValue, !sname.isEmpty else { return nil }
                    let sstatus = ChatPRGateCheckStatus(rawValue: s["status"]?.stringValue ?? "pending") ?? .pending
                    return ChatPRGateSubcommand(
                        id: "\(idx):\(sname)",
                        name: sname,
                        command: s["command"]?.stringValue,
                        status: sstatus,
                        durationMs: jsonInt(s["duration_ms"]),
                        progressLabel: s["progress_label"]?.stringValue,
                        progressDone: jsonInt(s["progress_done"]),
                        progressTotal: jsonInt(s["progress_total"]),
                        activeDetail: s["active_detail"]?.stringValue
                    )
                }
            }()
            checks.append(ChatPRGateCheck(
                id: id,
                name: name,
                tier: tier,
                category: category,
                status: status,
                summary: obj["summary"]?.stringValue,
                detail: obj["detail"]?.stringValue,
                command: obj["command"]?.stringValue,
                source: obj["source"]?.stringValue,
                durationMs: jsonInt(obj["duration_ms"]),
                blocking: blocking,
                startedAt: startedAt,
                lastOutputAt: lastOutputAt,
                progressLabel: obj["progress_label"]?.stringValue,
                progressDone: jsonInt(obj["progress_done"]),
                progressTotal: jsonInt(obj["progress_total"]),
                activeDetail: obj["active_detail"]?.stringValue,
                tailLines: tailLines,
                tailTotalLines: jsonInt(obj["tail_total_lines"]) ?? tailLines.count,
                reused: reused,
                subcommands: subcommands
            ))
        }
        guard !checks.isEmpty else { return nil }
        let configModified: Bool = {
            if case .bool(let b) = payload["config_modified"] { return b }
            return false
        }()
        return ChatPRGateLiveState(
            phase: payload["phase"]?.stringValue ?? "running",
            status: payload["status"]?.stringValue ?? "running",
            preset: payload["preset"]?.stringValue,
            personaName: payload["persona_name"]?.stringValue,
            repository: payload["repository"]?.stringValue,
            branch: payload["branch"]?.stringValue,
            configSource: payload["config_source"]?.stringValue,
            configModified: configModified,
            draftPRURL: payload["draft_pr_url"]?.stringValue,
            draftPRNumber: jsonInt(payload["draft_pr_number"]),
            remediationAttempt: jsonInt(payload["remediation_attempt"]),
            maxRemediationAttempts: jsonInt(payload["max_remediation_attempts"]),
            durationMs: jsonInt(payload["duration_ms"]),
            passedCount: jsonInt(payload["passed_count"]) ?? checks.filter { $0.status == .passed }.count,
            failedCount: jsonInt(payload["failed_count"]) ?? checks.filter { $0.status == .failed }.count,
            skippedCount: jsonInt(payload["skipped_count"]) ?? checks.filter { $0.status == .skipped }.count,
            runningCount: jsonInt(payload["running_count"]) ?? checks.filter { $0.status == .running }.count,
            totalCount: jsonInt(payload["total_count"]) ?? checks.count,
            checks: checks,
            updatedAt: at,
            stage: payload["stage"]?.stringValue,
            headSHA: payload["head_sha"]?.stringValue
        )
    }

    private static func parseRecalledContext(_ payload: [String: JSONValue]) -> ChatRecalledContext? {
        guard case .array(let rawItems) = payload["items"] else { return nil }
        var items: [ChatRecalledContextItem] = []
        items.reserveCapacity(rawItems.count)
        for raw in rawItems {
            guard case .object(let obj) = raw else { continue }
            guard let id = obj["id"]?.stringValue, !id.isEmpty,
                  let kind = obj["kind"]?.stringValue, !kind.isEmpty else { continue }
            let title = obj["title"]?.stringValue ?? ""
            let subtitle = obj["subtitle"]?.stringValue
            let snippet = obj["snippet"]?.stringValue ?? ""
            let href = obj["href"]?.stringValue ?? ""
            let score: Double = {
                switch obj["score"] {
                case .double(let d): d
                case .int(let n): Double(n)
                default: 0
                }
            }()
            let pinned: Bool = {
                if case .bool(let b) = obj["pinned"] { return b }
                return false
            }()
            let pinScope = obj["pin_scope"]?.stringValue
            let reason = obj["reason"]?.stringValue
            items.append(ChatRecalledContextItem(
                id: id,
                kind: kind,
                title: title.isEmpty ? id : title,
                subtitle: subtitle,
                snippet: snippet,
                href: href,
                score: score,
                pinned: pinned,
                pinScope: pinScope,
                reason: reason
            ))
        }
        guard !items.isEmpty else { return nil }
        return ChatRecalledContext(
            items: items,
            elapsedMs: jsonInt(payload["elapsed_ms"]),
            model: payload["model"]?.stringValue
        )
    }

    private static func computeActiveTarget(calls: [ChatToolCall], between: Bool, phase: Phase?) -> String? {
        if let newest = calls.last, !newest.done, newest.tool != replyBlockTool, !bookkeeping.contains(bareTool(newest.tool)) {
            return targetOf(tool: newest.tool, input: newest.input)
        }
        if case .writingReply = phase { return nil }
        if case .thinking(let detail) = phase, let detail, !detail.isEmpty {
            return detail
        }
        guard !between, let newest = calls.last, newest.tool != replyBlockTool, !bookkeeping.contains(bareTool(newest.tool)) else {
            return nil
        }
        return targetOf(tool: newest.tool, input: newest.input)
    }

    private static func computeStatus(calls: [ChatToolCall], between: Bool, phase: Phase?) -> ChatStatusInfo {
        if let newest = calls.last {
            if newest.tool == replyBlockTool || !newest.done {
                return statusOf(tool: newest.tool, input: newest.input)
            }
        }
        if case .writingReply = phase { return ChatStatusInfo(kind: .writingReply, phrase: "drafting a reply") }
        guard let newest = calls.last else { return ChatStatusInfo(kind: .thinking, phrase: "thinking") }
        let hasThinkingHeading: Bool = {
            if case .thinking(let d) = phase, let d, !d.isEmpty { return true }
            return false
        }()
        if between || hasThinkingHeading {
            return ChatStatusInfo(kind: .nextStep, phrase: "planning the next step")
        }
        return statusOf(tool: newest.tool, input: newest.input)
    }

    private struct PlanItem {
        var id: String
        var title: String
        var state: ChatStepState
        var detail: String? = nil
    }

    private struct PlanVersion {
        var items: [PlanItem]
        var callIndex: Int
    }

    /// The turn's checklist as the server last sent it: every step, whichever harness wrote it. `seq` places it among the calls.
    private struct PlanSnapshot {
        var seq: Int
        var items: [PlanItem]
    }

    private static let planLifecycleState = "plan"

    /// A `lifecycle` event with `state: "plan"`, which the runner emits for Claude Code's TodoWrite and tasks,
    /// Codex's own plan, and Vesper's `set_plan` alike (mirrors `planSnapshots` in web/lib/chat-ui.ts).
    private static func planSnapshot(seq: Int, steps: JSONValue?) -> PlanSnapshot {
        guard case .array(let rows) = steps else { return PlanSnapshot(seq: seq, items: []) }
        var items: [PlanItem] = []
        for (i, row) in rows.enumerated() {
            let title = row["title"]?.stringValue ?? ""
            guard !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { continue }
            let id = row["id"]?.stringValue ?? ""
            let rawDetail = row["detail"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
            let detail = (rawDetail?.isEmpty == false) ? rawDetail : nil
            items.append(PlanItem(
                id: id.isEmpty ? String(i + 1) : id,
                title: title,
                state: planState(for: row["status"]?.stringValue ?? ""),
                detail: detail
            ))
        }
        return PlanSnapshot(seq: seq, items: items)
    }

    private static func planState(for raw: String) -> ChatStepState {
        switch raw {
        case "completed": .done
        case "failed": .failed
        case "in_progress": .active
        default: .planned
        }
    }

    /// Every version of the plan, oldest first, and from which call on each one holds (`callIndex`).
    /// The server's plan snapshots are the source when the turn has any; each holds from the first call after it.
    /// Older turns have none: their plan is read from Claude Code's calls, each version holding from the call that wrote it.
    private static func planVersions(from calls: [ChatToolCall], plans: [PlanSnapshot]) -> [PlanVersion] {
        if !plans.isEmpty {
            return plans.map { plan in
                PlanVersion(items: plan.items, callIndex: calls.firstIndex(where: { $0.key > plan.seq }) ?? calls.count)
            }
        }
        var versions: [PlanVersion] = []
        var tasks: [PlanItem] = []

        for (idx, call) in calls.enumerated() {
            let tool = bareTool(call.tool)
            switch tool {
            case "TodoWrite", "todowrite":
                guard case .array(let items) = call.input["todos"] else { continue }
                var parsed: [PlanItem] = []
                for (i, item) in items.enumerated() {
                    let title = item["content"]?.stringValue ?? ""
                    let rawState = item["status"]?.stringValue ?? ""
                    guard !title.isEmpty, rawState != "cancelled" else { continue }
                    parsed.append(PlanItem(id: String(i), title: title, state: planState(for: rawState)))
                }
                versions.append(PlanVersion(items: parsed, callIndex: idx))

            case "TaskCreate":
                let subject = call.input["subject"]?.stringValue ?? ""
                let id: String = {
                    if let out = call.output,
                       let range = out.range(of: #"#(\d+)"#, options: .regularExpression) {
                        return String(out[range].dropFirst())
                    }
                    return String(tasks.count + 1)
                }()
                tasks.append(PlanItem(id: id, title: subject, state: .planned))
                versions.append(PlanVersion(items: tasks, callIndex: idx))

            case "TaskUpdate":
                let id = call.input["taskId"]?.stringValue ?? ""
                guard tasks.contains(where: { $0.id == id }) else { continue }
                let status = call.input["status"]?.stringValue ?? ""
                if status == "deleted" {
                    tasks.removeAll { $0.id == id }
                } else {
                    let nextSubject = call.input["subject"]?.stringValue
                    tasks = tasks.map { item in
                        guard item.id == id else { return item }
                        var copy = item
                        if let nextSubject, !nextSubject.isEmpty { copy.title = nextSubject }
                        if !status.isEmpty { copy.state = planState(for: status) }
                        return copy
                    }
                }
                versions.append(PlanVersion(items: tasks, callIndex: idx))

            default:
                break
            }
        }
        return versions
    }

    private struct PlanStepWork {
        var kind: ActivitySceneKind
        var failed: Bool
        var detail: String?
        var narration: ChatDecisionNarration?
    }

    private static func planWork(
        calls: [ChatToolCall],
        callNarrations: [Int: ChatDecisionNarration],
        versions: [PlanVersion]
    ) -> [String: PlanStepWork] {
        var work: [String: PlanStepWork] = [:]
        var v = -1
        for (i, call) in calls.enumerated() {
            while v + 1 < versions.count && versions[v + 1].callIndex <= i { v += 1 }
            if v < 0 || bookkeeping.contains(bareTool(call.tool)) || call.tool == replyBlockTool { continue }
            guard let active = versions[v].items.first(where: { $0.state == .active }) else { continue }
            let info = statusOf(tool: call.tool, input: call.input)
            let failed = call.failed && failableKinds.contains(info.kind)
            let existing = work[active.title]
            let target = targetOf(tool: call.tool, input: call.input) ?? existing?.detail
            let narration = callNarrations[call.key] ?? existing?.narration
            work[active.title] = PlanStepWork(kind: info.kind, failed: failed, detail: target, narration: narration)
        }
        return work
    }

    private static func buildSteps(
        calls: [ChatToolCall],
        callTimes: [Int: (at: TimeInterval, doneAt: TimeInterval?)],
        callNarrations: [Int: ChatDecisionNarration],
        between: Bool,
        phase: Phase?,
        plans: [PlanSnapshot],
        scripts: ChatScriptFold = ChatScriptFold()
    ) -> ([ChatTurnStep], Bool) {
        // A plan first (matching web/lib/chat-ui.ts).
        let versions = planVersions(from: calls, plans: plans)
        if let latest = versions.last?.items, !latest.isEmpty {
            let baseline = versions.first(where: { $0.items.contains { $0.state != .planned } })?.items
            let original = Set((baseline ?? latest).map(\.title))
            let work = planWork(calls: calls, callNarrations: callNarrations, versions: versions)
            var seen: [String: Int] = [:]
            var steps: [ChatTurnStep] = latest.map { item in
                let n = seen[item.title, default: 0]
                seen[item.title] = n + 1
                let w = item.state == .planned ? nil : work[item.title]
                let state: ChatStepState = (item.state == .done && w?.failed == true) ? .failed : item.state
                return ChatTurnStep(
                    key: "\(item.title)#\(n)",
                    title: item.title,
                    state: state,
                    kind: w?.kind,
                    added: !original.contains(item.title),
                    detail: item.detail ?? w?.detail,
                    intent: w?.narration?.text,
                    tag: w?.narration?.tag
                )
            }
            let newest = calls.last
            if let phase, (newest == nil || (newest!.done && newest!.tool != replyBlockTool)),
               let activeIdx = steps.firstIndex(where: { $0.state == .active }),
               latest[activeIdx].detail == nil {
                switch phase {
                case .writingReply:
                    steps[activeIdx].detail = "Drafting a reply"
                case .thinking(let detail):
                    if let detail, !detail.isEmpty {
                        steps[activeIdx].detail = detail
                    }
                }
            }
            return (steps, true)
        }

        // Planless: coalesce consecutive calls with the same phrase, keeping latest concrete target & narration.
        var steps: [ChatTurnStep] = []
        var lastPhrase: String?
        for call in calls {
            if bookkeeping.contains(bareTool(call.tool)) { continue }
            let info = statusOf(tool: call.tool, input: call.input)
            // A script that fails still returns normally to the harness; its own status says so.
            let scriptId = scripts.scriptForCall[call.key]
            let script = scriptId.flatMap { scripts.byId[$0] }
            let isFailed = (call.failed && failableKinds.contains(info.kind)) || script?.status.failed == true
            let t = callTimes[call.key]
            let target = script?.summary ?? targetOf(tool: call.tool, input: call.input)
            let narration = callNarrations[call.key]
            // Each script keeps its own step: its code, calls and result are shown per script.
            if info.phrase == lastPhrase, info.kind != .script, !steps.isEmpty {
                steps[steps.count - 1].state = isFailed ? .failed : .done
                if let done = t?.doneAt ?? t?.at { steps[steps.count - 1].endedAt = done }
                if let target { steps[steps.count - 1].detail = target }
                if let narration {
                    steps[steps.count - 1].intent = narration.text
                    steps[steps.count - 1].tag = narration.tag
                }
                continue
            }
            lastPhrase = info.phrase
            let title = info.phrase.prefix(1).uppercased() + info.phrase.dropFirst()
            steps.append(ChatTurnStep(
                key: String(call.key),
                title: title,
                state: isFailed ? .failed : .done,
                kind: info.kind,
                detail: target,
                intent: narration?.text,
                tag: narration?.tag,
                startedAt: t?.at,
                endedAt: t?.doneAt ?? t?.at,
                scriptId: scriptId
            ))
        }
        guard !steps.isEmpty else {
            if case .writingReply = phase {
                return ([ChatTurnStep(key: nextStepKey, title: "Drafting a reply", state: .active, kind: .writingReply)], false)
            }
            if case .thinking(let detail) = phase, let detail, !detail.isEmpty {
                return ([ChatTurnStep(key: nextStepKey, title: "Thinking", state: .active, kind: .thinking, detail: detail)], false)
            }
            return ([], false)
        }
        let newestFinished = steps[steps.count - 1].state
        steps[steps.count - 1].state = .active
        let lastCallRunning = calls.last.map { !$0.done } ?? false
        if !lastCallRunning && (between || phase != nil) {
            steps[steps.count - 1].state = newestFinished
            if case .writingReply = phase {
                steps.append(ChatTurnStep(key: nextStepKey, title: "Drafting a reply", state: .active, kind: .writingReply))
            } else {
                var detail: String?
                if case .thinking(let d) = phase { detail = d }
                steps.append(ChatTurnStep(key: nextStepKey, title: "Planning the next step", state: .active, kind: .nextStep, detail: detail))
            }
        }
        return (steps, false)
    }

    private static func shellStatus(_ command: String) -> ChatStatusInfo {
        let c = command.lowercased()
        if c.contains(".vesper-run/outbox") || c.contains(".lazyagents/outbox") { return ChatStatusInfo(kind: .image, phrase: "saving the image") }
        if c.contains("git ") && c.contains(" push") { return ChatStatusInfo(kind: .push, phrase: "pushing its branch") }
        if c.contains("git ") && c.contains(" commit") { return ChatStatusInfo(kind: .commit, phrase: "committing changes") }
        if c.contains("gh pr") { return ChatStatusInfo(kind: .pullRequest, phrase: "preparing a pull request") }
        if c.contains("go test") || c.contains("npm test") || c.contains("npm run test") || c.contains("pytest") || c.contains("cargo test") || c.contains("swift test") {
            return ChatStatusInfo(kind: .tests, phrase: "running tests")
        }
        if c.contains("npm ci") || c.contains("npm install") || c.contains("pip install") {
            return ChatStatusInfo(kind: .install, phrase: "installing dependencies")
        }
        if c.contains("go build") || c.contains("go vet") || c.contains("npm run build") || c.contains("cargo build") || c.contains("swift build") {
            return ChatStatusInfo(kind: .build, phrase: "checking the build")
        }
        if c.contains("git ") { return ChatStatusInfo(kind: .repoHistory, phrase: "looking over the repository") }
        if c.hasPrefix("rg ") || c.hasPrefix("grep ") || c.hasPrefix("find ") {
            return ChatStatusInfo(kind: .searchingCode, phrase: "searching the code")
        }
        return ChatStatusInfo(kind: .terminal, phrase: "working in the terminal")
    }

    private static func replyBlockStatus(_ kind: String) -> ChatStatusInfo {
        switch kind {
        case "app": return ChatStatusInfo(kind: .app, phrase: "building an interactive app")
        case "svg-image": return ChatStatusInfo(kind: .image, phrase: "drawing an image")
        case "svg-steps": return ChatStatusInfo(kind: .image, phrase: "drawing a step-through")
        case "chart": return ChatStatusInfo(kind: .chart, phrase: "drawing a chart")
        case "stats": return ChatStatusInfo(kind: .chart, phrase: "putting together metrics")
        case "mermaid": return ChatStatusInfo(kind: .diagram, phrase: "drawing a diagram")
        case "choices": return ChatStatusInfo(kind: .choices, phrase: "laying out your options")
        case "workflow-run": return ChatStatusInfo(kind: .workflow, phrase: "lining up a workflow")
        case "recommend": return ChatStatusInfo(kind: .web, phrase: "picking something for you to look at")
        case "pdf": return ChatStatusInfo(kind: .pdf, phrase: "attaching a PDF")
        case "diff": return ChatStatusInfo(kind: .writingCode, phrase: "preparing a diff")
        case "compare": return ChatStatusInfo(kind: .choices, phrase: "building a comparison matrix")
        case "timeline": return ChatStatusInfo(kind: .chart, phrase: "laying out a timeline")
        case "tree": return ChatStatusInfo(kind: .diagram, phrase: "outlining a hierarchy")
        case "compare-images": return ChatStatusInfo(kind: .image, phrase: "comparing images")
        case "graph": return ChatStatusInfo(kind: .diagram, phrase: "mapping a relationship graph")
        case "plot": return ChatStatusInfo(kind: .chart, phrase: "plotting a function")
        case "datatable": return ChatStatusInfo(kind: .chart, phrase: "building a data table")
        case "code-group": return ChatStatusInfo(kind: .writingCode, phrase: "putting together code tabs")
        case "kv": return ChatStatusInfo(kind: .wiki, phrase: "summarizing specs")
        case "json-tree": return ChatStatusInfo(kind: .readingCode, phrase: "formatting JSON")
        case "http": return ChatStatusInfo(kind: .http, phrase: "formatting an HTTP exchange")
        case "tabs": return ChatStatusInfo(kind: .wiki, phrase: "organizing tabbed sections")
        case "details": return ChatStatusInfo(kind: .wiki, phrase: "formatting collapsible details")
        default:
            if let rich = ChatRichBlockKind(rawValue: kind) { return rich.status }
            return ChatStatusInfo(kind: .thinking, phrase: "working on it")
        }
    }
}
