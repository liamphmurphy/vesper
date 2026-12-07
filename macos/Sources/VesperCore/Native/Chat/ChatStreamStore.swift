import Foundation
import Observation
import VesperClient

/// Visual archetype used by streaming rich-block placeholders to draw a kind-appropriate
/// blueprint skeleton before the finished visual mounts.
public enum StreamingRichBlockVisualCategory: String, Sendable, Equatable {
    case chart
    case diagram
    case table
    case stats
    case timeline
    case map
    case media
    case code
    case generic
}

/// One live-detected structural milestone chip shown on a streaming rich-block placeholder
/// (for example `type: bar ✓`, `title ✓`, `nodes (4) ✓`).
public struct StreamingRichBlockChip: Sendable, Equatable, Identifiable {
    public var id: String
    public var label: String
    public var isParsed: Bool

    public init(id: String, label: String, isParsed: Bool) {
        self.id = id
        self.label = label
        self.isParsed = isParsed
    }
}

/// Live metadata peeked from an in-progress (unclosed) rich visualization fence while tokens
/// stream, allowing the UI to render a stable blueprint skeleton, extracted title, parsed chips,
/// and an optional raw-source peek without flashing raw JSON into the transcript.
public struct StreamingPendingRichBlock: Sendable, Equatable {
    public var kind: String
    public var title: String?
    public var subtype: String?
    public var byteCount: Int
    public var lineCount: Int
    public var chips: [StreamingRichBlockChip]
    public var rawBody: String

    public init(
        kind: String,
        title: String? = nil,
        subtype: String? = nil,
        byteCount: Int = 0,
        lineCount: Int = 0,
        chips: [StreamingRichBlockChip] = [],
        rawBody: String = ""
    ) {
        self.kind = kind
        self.title = title
        self.subtype = subtype
        self.byteCount = byteCount
        self.lineCount = lineCount
        self.chips = chips
        self.rawBody = rawBody
    }
}

/// Display-safe view of a live streaming markdown reply.
public struct StreamingMarkdownDisplay: Sendable, Equatable {
    /// Complete prose + closed blocks safe to render live.
    public var markdown: String
    /// When the tail currently holds an unclosed rich visualization fence (e.g. `chart`, `diff`,
    /// `mermaid`), its live-inspected metadata is surfaced here so the UI can show a stable
    /// blueprint placeholder with parsed chips and optional raw peek instead of flashing raw JSON.
    public var pendingRichBlock: StreamingPendingRichBlock?

    /// Convenience accessor for the pending rich fence tag (e.g. `"chart"`, `"mermaid"`).
    public var pendingRichBlockKind: String? {
        get { pendingRichBlock?.kind }
        set {
            if let kind = newValue {
                if var existing = pendingRichBlock {
                    existing.kind = kind
                    pendingRichBlock = existing
                } else {
                    pendingRichBlock = StreamingPendingRichBlock(kind: kind)
                }
            } else {
                pendingRichBlock = nil
            }
        }
    }

    public init(markdown: String = "", pendingRichBlockKind: String? = nil) {
        self.markdown = markdown
        self.pendingRichBlock = pendingRichBlockKind.map { StreamingPendingRichBlock(kind: $0) }
    }

    public init(markdown: String = "", pendingRichBlock: StreamingPendingRichBlock?) {
        self.markdown = markdown
        self.pendingRichBlock = pendingRichBlock
    }

    public var isEmpty: Bool {
        markdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && pendingRichBlock == nil
    }

    /// Pending rich-block placeholder to render in the transcript, omitting ` ```map ` blocks when
    /// the host screen (such as Map & Places) draws them directly on its main map canvas.
    public func visiblePendingRichBlock(suppressInlineMaps: Bool) -> StreamingPendingRichBlock? {
        guard let pending = pendingRichBlock else { return nil }
        if suppressInlineMaps && ChatMapSpec.isMapFence(pending.kind) {
            return nil
        }
        return pending
    }
}

/// Stabilizes in-progress streaming markdown so code fences highlight live and incomplete rich
/// visualization fences (`chart`, `diff`, `mermaid`, `app`, etc.) render as a stable placeholder
/// until their closing delimiter arrives.
public enum ChatStreamingMarkdownLogic {
    public static let richFenceLanguages: Set<String> = Set(rbStreamingRichFenceLanguages())

    /// Trailing metadata fences stripped server-side before saving. Held back silently while
    /// streaming (no placeholder card, no raw fence flash) and stripped once closed.
    public static let silentFenceLanguages: Set<String> = ["followups"]

    public static func prepareForDisplay(_ raw: String) -> StreamingMarkdownDisplay {
        mapDisplay(rbStreamingPrepareForDisplay(raw: raw))
    }

    public static func canonicalKind(for kind: String) -> String {
        rbStreamingCanonicalKind(kind: kind)
    }

    public static func visualCategory(for kind: String) -> StreamingRichBlockVisualCategory {
        mapVisualCategory(rbStreamingVisualCategory(kind: kind))
    }

    /// Stable target height in points for the streaming placeholder card so the transcript
    /// avoids jarring scroll jumps when the finished visual mounts.
    public static func preferredPlaceholderHeight(for kind: String) -> Double {
        rbStreamingPreferredPlaceholderHeight(kind: kind)
    }

    public static func badgeLabel(for kind: String) -> String {
        rbStreamingBadgeLabel(kind: kind)
    }

    public static func placeholderLabel(for kind: String) -> String {
        rbStreamingPlaceholderLabel(kind: kind)
    }

    /// Incrementally peeks structural metadata (title, subtype, byte/line counts, and progressive
    /// field chips) from an unclosed rich block body. Linear-time and safe on arbitrary partial input.
    public static func inspectPendingRichBlock(
        kind: String,
        bodyLines: ArraySlice<String>
    ) -> StreamingPendingRichBlock {
        mapPending(rbStreamingInspectPendingRichBlock(kind: kind, rawBody: bodyLines.joined(separator: "\n")))
    }

    private static func mapDisplay(_ raw: RbStreamingMarkdownDisplay) -> StreamingMarkdownDisplay {
        StreamingMarkdownDisplay(
            markdown: raw.markdown,
            pendingRichBlock: raw.pendingRichBlock.map(mapPending)
        )
    }

    private static func mapPending(_ raw: RbStreamingPendingRichBlock) -> StreamingPendingRichBlock {
        StreamingPendingRichBlock(
            kind: raw.kind,
            title: raw.title,
            subtype: raw.subtype,
            byteCount: Int(raw.byteCount),
            lineCount: Int(raw.lineCount),
            chips: raw.chips.map { StreamingRichBlockChip(id: $0.id, label: $0.label, isParsed: $0.isParsed) },
            rawBody: raw.rawBody
        )
    }

    private static func mapVisualCategory(_ raw: RbStreamingVisualCategory) -> StreamingRichBlockVisualCategory {
        switch raw {
        case .chart: return .chart
        case .diagram: return .diagram
        case .table: return .table
        case .stats: return .stats
        case .timeline: return .timeline
        case .map: return .map
        case .media: return .media
        case .code: return .code
        case .generic: return .generic
        }
    }
}

/// Live streaming state for one chat's currently writing turn.
/// Kept per-chat so token arrival in chat A only redraws chat A's live bubble.
@MainActor
@Observable
public final class ChatStreamingTurn {
    public let chatId: String
    public private(set) var runId: String
    public private(set) var turnId: String
    public private(set) var display = StreamingMarkdownDisplay()
    public private(set) var isDone = false
    public private(set) var updatedAt = Date()
    /// Timestamp when the current non-empty stream segment began (used by views to distinguish
    /// fresh streams from streams already in progress when switching chats).
    public private(set) var segmentStartedAt: Date?
    /// Incremented whenever a reset or turn switch begins a new stream segment.
    public private(set) var segmentGeneration: Int = 0
    /// Incremented on every delta applied to `rawText` so live pacing views observe arrivals immediately.
    public private(set) var rawTextRevision: UInt64 = 0
    /// This turn's text segments that a tool call has already closed, oldest first (trimmed).
    /// A reset clears `rawText`, but the live card keeps showing what was said
    /// (see `ChatLiveCaptionLogic.streamBlocks`), so a closed line never vanishes while its run
    /// event is still on the way.
    public private(set) var closedSegments: [String] = []
    /// Flips true once on the first non-empty token of a turn (and resets only on `turnChanged`),
    /// so layout views can tell whether any text is visible without subscribing to every token delta.
    public private(set) var hasAnyText: Bool = false
    /// True once the active segment crosses the substantive-drafting threshold (160+ chars or a
    /// paragraph break, matching server `writingReplyMinBytes`). Flips at most once per segment
    /// (never per token), so every harness — including local models that don't emit `writing_reply`
    /// lifecycle events — compacts the bottom diorama while drafting without bouncing on short
    /// pre-tool opening lines.
    public private(set) var isDraftingProse: Bool = false

    @ObservationIgnored public private(set) var rawText = ""
    @ObservationIgnored public private(set) var lastSeq = 0
    @ObservationIgnored private let throttleInterval: Duration
    @ObservationIgnored private var pendingFlush: Task<Void, Never>?

    init(chatId: String, runId: String, turnId: String, throttleInterval: Duration) {
        self.chatId = chatId
        self.runId = runId
        self.turnId = turnId
        self.throttleInterval = throttleInterval
    }

    func apply(_ delta: ChatDeltaPayload, now: Date) {
        let turnChanged = !delta.turnId.isEmpty && delta.turnId != turnId
        if !turnChanged && delta.seq > 0 && delta.seq <= lastSeq {
            return
        }
        if delta.reset || turnChanged {
            if turnChanged {
                closedSegments = []
                hasAnyText = false
            } else {
                let closing = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
                if !closing.isEmpty {
                    closedSegments.append(closing)
                }
            }
            rawText = ""
            isDraftingProse = false
            isDone = false
            runId = delta.runId
            turnId = delta.turnId
            segmentStartedAt = nil
            segmentGeneration &+= 1
            if turnChanged {
                lastSeq = 0
            }
        }
        if delta.seq > 0 {
            lastSeq = delta.seq
        }
        let wasEmpty = rawText.isEmpty
        if !delta.delta.isEmpty {
            if segmentStartedAt == nil {
                segmentStartedAt = now
            }
            rawText.append(delta.delta)
            if !hasAnyText && !delta.delta.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                hasAnyText = true
            }
            if !isDraftingProse && (rawText.count >= ChatLiveCaptionLogic.draftingRibbonThreshold || rawText.contains("\n\n")) {
                isDraftingProse = true
            }
        }
        if delta.done {
            isDone = true
        }
        rawTextRevision &+= 1
        updatedAt = now

        // Flush immediately on resets/clears, first chunk, completion, or when throttling is disabled (tests).
        if delta.reset || wasEmpty || delta.done || throttleInterval == .zero {
            flushNow()
        } else if pendingFlush == nil {
            let interval = throttleInterval
            pendingFlush = Task { [weak self] in
                try? await Task.sleep(for: interval)
                guard !Task.isCancelled else { return }
                self?.flushNow()
            }
        }
    }

    public func flushNow() {
        pendingFlush?.cancel()
        pendingFlush = nil
        let next = ChatStreamingMarkdownLogic.prepareForDisplay(rawText)
        if display != next {
            display = next
        }
    }

    func cancel() {
        pendingFlush?.cancel()
        pendingFlush = nil
    }
}

/// App-wide ephemeral store for live `chat.delta` token streams and pushed `run.event` frames.
@MainActor
@Observable
public final class ChatStreamStore {
    private struct StreamedReplyRecord {
        let runId: String
        let turnId: String
        let trimmedText: String
    }

    public private(set) var streams: [String: ChatStreamingTurn] = [:]
    public private(set) var ephemeralRunEvents: [String: [ChatRunEvent]] = [:]

    @ObservationIgnored private let throttleInterval: Duration
    @ObservationIgnored private let now: () -> Date
    @ObservationIgnored private var nextSyntheticSeq = 1_000_000
    @ObservationIgnored private var completedTurnIds: Set<String> = []
    @ObservationIgnored private var completedTurnOrder: [String] = []
    @ObservationIgnored private var lastStreamedReplies: [String: StreamedReplyRecord] = [:]
    @ObservationIgnored private var streamOrder: [String] = []
    @ObservationIgnored private var ephemeralRunOrder: [String] = []
    @ObservationIgnored private var lastStreamedReplyOrder: [String] = []
    private static let maxEphemeralEventsPerRun = 500
    private static let maxCompletedTurnIds = 128
    static let maxTrackedStreams = 64
    static let maxTrackedEphemeralRuns = 32
    static let maxTrackedStreamedReplies = 64

    var lastStreamedReplyCount: Int { lastStreamedReplies.count }

    public init(
        throttleInterval: Duration = .milliseconds(33),
        now: @escaping () -> Date = Date.init
    ) {
        self.throttleInterval = throttleInterval
        self.now = now
    }

    public func stream(for chatId: String) -> ChatStreamingTurn? {
        streams[chatId]
    }

    public func ephemeralEvents(for runId: String) -> [ChatRunEvent] {
        ephemeralRunEvents[runId] ?? []
    }

    /// Merges persisted HTTP `run_events` with any newer in-memory pushed `run.event` frames.
    /// Uses structural event-signature multiset deduplication plus parsed epoch timestamps so
    /// nanosecond/microsecond clock differences between in-memory pushes and Postgres batch
    /// inserts never duplicate opening lines or tool calls.
    public func mergedEvents(persisted: [ChatRunEvent], runId: String?) -> [ChatRunEvent] {
        guard let runId, let pushed = ephemeralRunEvents[runId], !pushed.isEmpty else {
            return persisted
        }
        if persisted.isEmpty {
            return pushed
        }
        var persistedCounts: [String: Int] = [:]
        persistedCounts.reserveCapacity(persisted.count)
        var lastPersistedEpoch: TimeInterval = 0
        var lastPersistedPRGateEpoch: TimeInterval = 0
        for ev in persisted {
            persistedCounts[Self.eventDedupKey(ev), default: 0] += 1
            let ep = APIDate.epoch(ev.at)
            if ep > lastPersistedEpoch {
                lastPersistedEpoch = ep
            }
            if Self.isPRGateLifecycle(ev), ep > lastPersistedPRGateEpoch {
                lastPersistedPRGateEpoch = ep
            }
        }
        var newer: [ChatRunEvent] = []
        for ev in pushed {
            let key = Self.eventDedupKey(ev)
            if let remaining = persistedCounts[key], remaining > 0 {
                persistedCounts[key] = remaining - 1
                continue
            }
            let ep = APIDate.epoch(ev.at)
            if Self.isEphemeralPRGateProgress(ev) {
                // Only apply an ephemeral progress frame if no persisted pr_gates
                // transition (check_done / finished) landed at or after it.
                if lastPersistedPRGateEpoch > 0 && ep > 0 && ep <= lastPersistedPRGateEpoch {
                    continue
                }
                newer.append(ev)
                continue
            }
            if lastPersistedEpoch > 0 && ep > 0 && ep < lastPersistedEpoch - 0.25 {
                continue
            }
            newer.append(ev)
        }
        if newer.isEmpty { return persisted }
        return persisted + newer
    }

    private static func isPRGateLifecycle(_ ev: ChatRunEvent) -> Bool {
        ev.type == "lifecycle" && ev.payload["state"]?.stringValue == "pr_gates"
    }

    private static func isEphemeralPRGateProgress(_ ev: ChatRunEvent) -> Bool {
        isPRGateLifecycle(ev) && ev.payload["phase"]?.stringValue == "progress"
    }

    private static func eventDedupKey(_ ev: ChatRunEvent) -> String {
        let p = ev.payload
        let subId = p["subagent_id"]?.stringValue ?? ""
        switch ev.type {
        case "tool_call", "tool_result":
            let id = p["id"]?.stringValue ?? ""
            let tool = p["tool"]?.stringValue ?? ""
            return "\(ev.type)|\(subId)|\(id)|\(tool)"
        case "message":
            let role = p["role"]?.stringValue ?? ""
            let kind = p["kind"]?.stringValue ?? ""
            let text = (p["text"]?.stringValue ?? "")
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .prefix(200)
            return "message|\(subId)|\(role)|\(kind)|\(text)"
        case "lifecycle":
            let state = p["state"]?.stringValue ?? ""
            let phase = p["phase"]?.stringValue ?? ""
            let status = p["status"]?.stringValue ?? ""
            let detail = (p["detail"]?.stringValue ?? "").prefix(120)
            return "lifecycle|\(subId)|\(state)|\(phase)|\(status)|\(detail)"
        default:
            return "\(ev.type)|\(subId)|\(canonicalPayloadKey(p))"
        }
    }

    private static func canonicalPayloadKey(_ payload: [String: JSONValue]) -> String {
        guard !payload.isEmpty else { return "" }
        var out = ""
        for k in payload.keys.sorted() {
            if !out.isEmpty { out.append(";") }
            out.append(k)
            out.append("=")
            if let v = payload[k] {
                out.append(canonicalJSONValue(v, depth: 0))
            }
            if out.count >= 256 {
                return String(out.prefix(256))
            }
        }
        return out
    }

    private static func canonicalJSONValue(_ value: JSONValue, depth: Int) -> String {
        switch value {
        case .null: return "null"
        case .bool(let b): return b ? "true" : "false"
        case .int(let n): return "\(n)"
        case .double(let d): return "\(d)"
        case .string(let s):
            return String(s.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        case .array(let arr):
            guard depth < 2 else { return "[\(arr.count)]" }
            let inner = arr.prefix(6).map { canonicalJSONValue($0, depth: depth + 1) }.joined(separator: ",")
            return "[\(arr.count):\(inner)]"
        case .object(let obj):
            guard depth < 2 else { return "{\(obj.count)}" }
            let inner = obj.keys.sorted().prefix(6).map { k in
                "\(k):\(obj[k].map { canonicalJSONValue($0, depth: depth + 1) } ?? "null")"
            }.joined(separator: ",")
            return "{\(inner)}"
        }
    }

    public func handle(_ event: ServerEvent) {
        if event.type == "reset" {
            clearAll()
            return
        }
        if let delta = event.chatDelta {
            if !delta.turnId.isEmpty && completedTurnIds.contains(delta.turnId) {
                return
            }
            let turn: ChatStreamingTurn
            if let existing = streams[delta.chatId] {
                turn = existing
            } else {
                turn = ChatStreamingTurn(
                    chatId: delta.chatId,
                    runId: delta.runId,
                    turnId: delta.turnId,
                    throttleInterval: throttleInterval
                )
                streams[delta.chatId] = turn
            }
            Self.touchLRU(delta.chatId, in: &streamOrder)
            while streamOrder.count > Self.maxTrackedStreams {
                let evictedChatId = streamOrder.removeFirst()
                if let evictedTurn = streams.removeValue(forKey: evictedChatId) {
                    evictedTurn.cancel()
                }
            }
            turn.apply(delta, now: now())
            let trimmed = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                lastStreamedReplies[delta.chatId] = StreamedReplyRecord(
                    runId: turn.runId,
                    turnId: turn.turnId,
                    trimmedText: trimmed
                )
                Self.touchLRU(delta.chatId, in: &lastStreamedReplyOrder)
                while lastStreamedReplyOrder.count > Self.maxTrackedStreamedReplies {
                    let evictedChatId = lastStreamedReplyOrder.removeFirst()
                    lastStreamedReplies.removeValue(forKey: evictedChatId)
                }
            } else if delta.reset && delta.delta.isEmpty {
                // Tool-start reset cleared an opening line before the final reply; drop any
                // saved fingerprint for this turn so an unstreamed final reply isn't misclassified.
                if let prev = lastStreamedReplies[delta.chatId],
                   prev.turnId == delta.turnId || delta.turnId.isEmpty {
                    lastStreamedReplies.removeValue(forKey: delta.chatId)
                    Self.removeLRU(delta.chatId, from: &lastStreamedReplyOrder)
                }
            }
            return
        }
        if let push = event.runEvent {
            if Self.isTerminalRunLifecycle(push),
               !streams.values.contains(where: { $0.runId == push.runId }) {
                ephemeralRunEvents.removeValue(forKey: push.runId)
                Self.removeLRU(push.runId, from: &ephemeralRunOrder)
                return
            }
            nextSyntheticSeq += 1
            let ev = ChatRunEvent(
                seq: nextSyntheticSeq,
                type: push.eventType,
                at: push.at,
                payload: push.payload
            )
            var list = ephemeralRunEvents[push.runId] ?? []
            if Self.isEphemeralPRGateProgress(ev) {
                // Coalesce consecutive ephemeral PR gate progress ticks so a long build
                // never blows through maxEphemeralEventsPerRun and evicts earlier events.
                list.removeAll(where: Self.isEphemeralPRGateProgress)
            }
            list.append(ev)
            if list.count > Self.maxEphemeralEventsPerRun {
                list.removeFirst(list.count - Self.maxEphemeralEventsPerRun)
            }
            ephemeralRunEvents[push.runId] = list
            Self.touchLRU(push.runId, in: &ephemeralRunOrder)
            while ephemeralRunOrder.count > Self.maxTrackedEphemeralRuns {
                let evictedRunId = ephemeralRunOrder.removeFirst()
                ephemeralRunEvents.removeValue(forKey: evictedRunId)
            }
        }
    }

    /// Clears any lingering previous-turn buffer and streamed-reply record when the person
    /// starts a fresh turn (send/edit/regenerate) on `chatId`.
    public func beginNewTurn(chatId: String) {
        clear(chatId: chatId, markCompleted: true)
        lastStreamedReplies.removeValue(forKey: chatId)
        Self.removeLRU(chatId, from: &lastStreamedReplyOrder)
    }

    /// True when `message` was already streamed live via `chat.delta` for `chatId`, so callers
    /// (such as `ChatCompanion`) don't replay the finished reply word-by-word a second time.
    public func wasStreamed(chatId: String, message: API.ChatMessage) -> Bool {
        guard message.role == .assistant else { return false }
        let persisted = message.bodyMd.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !persisted.isEmpty else { return false }
        if let active = streams[chatId] {
            let runMatches = active.runId.isEmpty || (message.runId ?? "").isEmpty || active.runId == message.runId
            if runMatches && Self.matchesStreamedText(active.rawText, persisted: persisted) {
                return true
            }
        }
        if let record = lastStreamedReplies[chatId] {
            let runMatches = record.runId.isEmpty || (message.runId ?? "").isEmpty || record.runId == message.runId
            if runMatches && Self.matchesStreamedText(record.trimmedText, persisted: persisted) {
                return true
            }
        }
        return false
    }

    /// True when the active stream for `chatId` is already represented in `messages` (or belongs
    /// to a different run), allowing the transcript to swap from live to persisted on the exact
    /// same frame with zero blank gap and zero duplicate rendering.
    public func isSuperseded(chatId: String, runId: String?, messages: [API.ChatMessage]) -> Bool {
        guard let turn = streams[chatId] else { return true }
        return isSupersededByMessages(turn: turn, runId: runId, messages: messages)
    }

    /// Whether the transcript should keep rendering the live turn row across an idle transition
    /// while waiting for `API.listChatMessages` to deliver the persisted reply row.
    ///
    /// Because `API.getChat` and `API.listChatMessages` refetch independently after `chat.updated`,
    /// `isRunning` can flip `false` while `messages` is still stale (`messagesAuthoritative == false`).
    /// Holding the live turn mounted until either the persisted reply matches (`streamSuperseded`)
    /// or `messagesAuthoritative` confirms no reply arrived prevents the vanish-and-reappear flash.
    public static func shouldKeepLiveTurnMounted(
        isRunning: Bool,
        wasShowingLiveTurn: Bool,
        hasActiveStream: Bool,
        streamSuperseded: Bool,
        messagesAuthoritative: Bool
    ) -> Bool {
        if isRunning { return true }
        if hasActiveStream {
            return !streamSuperseded && !messagesAuthoritative
        }
        return wasShowingLiveTurn && !messagesAuthoritative
    }

    /// Drops a chat's streaming buffer once the turn stops running and its persisted message list
    /// has caught up, its persisted reply arrives, or a newer run/user turn supersedes a completed
    /// buffer. When `isAuthoritative` is false (stale cached session while switching chats) or
    /// `messagesAuthoritative` is false (`getChat` flipped idle before `listChatMessages` finished),
    /// active streams are held until the persisted row lands so text never flashes blank.
    public func reconcile(
        chatId: String,
        runId: String?,
        isRunning: Bool,
        messages: [API.ChatMessage],
        isAuthoritative: Bool = true,
        messagesAuthoritative: Bool = true
    ) {
        if !isRunning {
            if let existing = streams[chatId] {
                if isSupersededByMessages(turn: existing, runId: runId, messages: messages) {
                    clear(chatId: chatId, markCompleted: true)
                } else if messagesAuthoritative && (isAuthoritative || existing.isDone) {
                    clear(chatId: chatId, markCompleted: true)
                }
            }
            if isAuthoritative && messagesAuthoritative, let runId {
                ephemeralRunEvents.removeValue(forKey: runId)
                Self.removeLRU(runId, from: &ephemeralRunOrder)
            }
            return
        }
        guard let turn = streams[chatId] else { return }
        if isSupersededByMessages(turn: turn, runId: runId, messages: messages) {
            clear(chatId: chatId, markCompleted: true)
        }
    }

    private func isSupersededByMessages(turn: ChatStreamingTurn, runId: String?, messages: [API.ChatMessage]) -> Bool {
        if let runId, !runId.isEmpty, !turn.runId.isEmpty, turn.runId != runId {
            return true
        }
        guard let last = messages.last else { return false }
        let trimmedStream = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        if last.role == .user {
            // Only treat a trailing user message as superseding a completed stream when that
            // stream's reply is already persisted before the newer user message (e.g. a new turn
            // started after a previous one finished in the background). Never wipe a turn that
            // just received `chat.delta(done: true)` while waiting for its own persisted reply
            // row to arrive after the triggering user message.
            guard turn.isDone else { return false }
            if let prevAssistant = messages.last(where: { $0.role == .assistant }) {
                let matchesRun = turn.runId.isEmpty || (prevAssistant.runId ?? "").isEmpty || prevAssistant.runId == turn.runId
                if matchesRun && Self.matchesStreamedText(turn.rawText, persisted: prevAssistant.bodyMd) {
                    return true
                }
            }
            return false
        }
        if last.role == .assistant {
            let matchesRun = turn.runId.isEmpty || (last.runId ?? "").isEmpty || last.runId == turn.runId
            if matchesRun {
                if turn.isDone && trimmedStream.isEmpty {
                    return true
                }
                if Self.matchesStreamedText(turn.rawText, persisted: last.bodyMd) {
                    return true
                }
            }
        }
        return false
    }

    private static func matchesStreamedText(_ rawText: String, persisted: String) -> Bool {
        let persistedTrimmed = persisted.trimmingCharacters(in: .whitespacesAndNewlines)
        let rawTrimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        if matchesPersistedReply(streamed: rawTrimmed, persisted: persistedTrimmed) {
            return true
        }
        // Server strips trailing silent fences (such as ```followups) before persisting. Compare
        // against the prepared display markdown so short replies with followups still match.
        let visible = ChatStreamingMarkdownLogic.prepareForDisplay(rawText)
            .markdown
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return visible != rawTrimmed && matchesPersistedReply(streamed: visible, persisted: persistedTrimmed)
    }

    private static func matchesPersistedReply(streamed: String, persisted: String) -> Bool {
        guard !streamed.isEmpty, !persisted.isEmpty else { return false }
        if streamed == persisted { return true }
        let minLen = min(streamed.count, persisted.count)
        if persisted.hasPrefix(streamed) && (streamed.count >= 32 || streamed.count * 2 >= persisted.count) {
            return true
        }
        if streamed.hasPrefix(persisted) && (persisted.count >= 32 || persisted.count * 2 >= streamed.count) {
            return true
        }
        if minLen >= 64 && streamed.prefix(64) == persisted.prefix(64) {
            return true
        }
        return false
    }

    private func markTurnCompleted(_ turnId: String) {
        guard !turnId.isEmpty, completedTurnIds.insert(turnId).inserted else { return }
        completedTurnOrder.append(turnId)
        if completedTurnOrder.count > Self.maxCompletedTurnIds {
            let evicted = completedTurnOrder.removeFirst()
            completedTurnIds.remove(evicted)
        }
    }

    public func clear(chatId: String) {
        clear(chatId: chatId, markCompleted: false)
    }

    private static func isTerminalRunLifecycle(_ push: RunEventPushPayload) -> Bool {
        guard push.eventType == "lifecycle" else { return false }
        if let subId = push.payload["subagent_id"]?.stringValue, !subId.isEmpty {
            return false
        }
        guard let state = push.payload["state"]?.stringValue else { return false }
        return state == "completed" || state == "failed" || state == "cancelled"
    }

    private static func touchLRU(_ key: String, in order: inout [String]) {
        if let idx = order.firstIndex(of: key) {
            if idx == order.count - 1 { return }
            order.remove(at: idx)
        }
        order.append(key)
    }

    private static func removeLRU(_ key: String, from order: inout [String]) {
        if let idx = order.firstIndex(of: key) {
            order.remove(at: idx)
        }
    }

    private func clear(chatId: String, markCompleted: Bool) {
        Self.removeLRU(chatId, from: &streamOrder)
        if let existing = streams.removeValue(forKey: chatId) {
            existing.cancel()
            if markCompleted {
                markTurnCompleted(existing.turnId)
            }
        }
    }

    public func clearAll() {
        for turn in streams.values { turn.cancel() }
        streams.removeAll()
        ephemeralRunEvents.removeAll()
        completedTurnIds.removeAll()
        completedTurnOrder.removeAll()
        lastStreamedReplies.removeAll()
        streamOrder.removeAll()
        ephemeralRunOrder.removeAll()
        lastStreamedReplyOrder.removeAll()
    }
}
