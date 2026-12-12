import Foundation
import Observation
import VesperClient

/// Visual archetype used by streaming rich-block placeholders to draw a kind-appropriate
/// blueprint skeleton before the finished visual mounts.
public typealias StreamingRichBlockVisualCategory = RbStreamingVisualCategory

/// One live-detected structural milestone chip shown on a streaming rich-block placeholder
/// (for example `type: bar ✓`, `title ✓`, `nodes (4) ✓`).
public typealias StreamingRichBlockChip = RbStreamingRichBlockChip

extension RbStreamingRichBlockChip: Identifiable {}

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
        rbStreamingVisualCategory(kind: kind)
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

    public static func mapDisplay(_ raw: RbStreamingMarkdownDisplay) -> StreamingMarkdownDisplay {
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
            chips: raw.chips,
            rawBody: raw.rawBody
        )
    }
}

/// Live streaming state for one chat's currently writing turn.
/// Kept per-chat so token arrival in chat A only redraws chat A's live bubble.
/// State transitions live in the Rust core (`store/chat_stream/stream_store.rs`).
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
    @ObservationIgnored private weak var storeCore: CsStreamStore?
    @ObservationIgnored private var pendingFlush: Task<Void, Never>?

    init(
        chatId: String,
        runId: String,
        turnId: String,
        throttleInterval: Duration,
        storeCore: CsStreamStore? = nil
    ) {
        self.chatId = chatId
        self.runId = runId
        self.turnId = turnId
        self.throttleInterval = throttleInterval
        self.storeCore = storeCore
    }

    func apply(meta: CsTurnDeltaMeta, appendedDelta: String, shouldFlushNow: Bool) {
        if runId != meta.runId { runId = meta.runId }
        if turnId != meta.turnId { turnId = meta.turnId }
        if isDone != meta.isDone { isDone = meta.isDone }
        updatedAt = Date(timeIntervalSince1970: meta.updatedAtEpoch)
        let nextStarted = meta.segmentStartedAtEpoch.map { Date(timeIntervalSince1970: $0) }
        if segmentStartedAt != nextStarted { segmentStartedAt = nextStarted }
        let nextGen = Int(meta.segmentGeneration)
        if segmentGeneration != nextGen { segmentGeneration = nextGen }
        rawTextRevision = meta.rawTextRevision
        if let closedOverride = meta.closedSegmentsOverride, closedSegments != closedOverride {
            closedSegments = closedOverride
        }
        if hasAnyText != meta.hasAnyText { hasAnyText = meta.hasAnyText }
        if isDraftingProse != meta.isDraftingProse { isDraftingProse = meta.isDraftingProse }
        if let rawOverride = meta.rawTextOverride {
            rawText = rawOverride
        } else if !appendedDelta.isEmpty {
            rawText.append(appendedDelta)
        }
        lastSeq = Int(meta.lastSeq)

        if shouldFlushNow {
            pendingFlush?.cancel()
            pendingFlush = nil
            if let prepared = meta.display {
                let next = ChatStreamingMarkdownLogic.mapDisplay(prepared)
                if display != next {
                    display = next
                }
            } else {
                flushNow()
            }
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
        let next: StreamingMarkdownDisplay
        if let prepared = storeCore?.flushTurn(chatId: chatId) {
            next = ChatStreamingMarkdownLogic.mapDisplay(prepared)
        } else {
            next = ChatStreamingMarkdownLogic.prepareForDisplay(rawText)
        }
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
/// Thin `@MainActor @Observable` shell backed by `CsStreamStore` (`store/chat_stream/stream_store.rs`).
@MainActor
@Observable
public final class ChatStreamStore {
    public private(set) var streams: [String: ChatStreamingTurn] = [:]
    public private(set) var ephemeralRunEvents: [String: [ChatRunEvent]] = [:]

    @ObservationIgnored private let core: CsStreamStore
    @ObservationIgnored private let throttleInterval: Duration
    @ObservationIgnored private let now: () -> Date
    static let maxTrackedStreams = 64
    static let maxTrackedEphemeralRuns = 32
    static let maxTrackedStreamedReplies = 64

    var lastStreamedReplyCount: Int { Int(core.lastStreamedReplyCount()) }

    public convenience init(
        throttleInterval: Duration = .milliseconds(33),
        now: @escaping () -> Date = Date.init
    ) {
        self.init(core: CsStreamStore(), throttleInterval: throttleInterval, now: now)
    }

    init(
        core: CsStreamStore,
        throttleInterval: Duration = .milliseconds(33),
        now: @escaping () -> Date = Date.init
    ) {
        self.core = core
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
        let persistedInputs = persisted.map { ev in
            CsRunEventInput(
                seq: Int64(ev.seq),
                eventType: ev.type,
                at: ev.at,
                payloadJson: Self.encodePayload(ev.payload)
            )
        }
        let indices = core.mergedEventIndices(persisted: persistedInputs, runId: runId)
        if indices.isEmpty { return persisted }
        var merged = persisted
        merged.reserveCapacity(persisted.count + indices.count)
        for idx in indices {
            let i = Int(idx)
            if i < pushed.count {
                merged.append(pushed[i])
            }
        }
        return merged
    }

    public func handle(_ event: ServerEvent) {
        if event.type == "reset" {
            clearAll()
            return
        }
        if let delta = event.chatDelta {
            let result = core.applyDeltaIncremental(
                delta: CsDeltaInput(
                    chatId: delta.chatId,
                    runId: delta.runId,
                    turnId: delta.turnId,
                    seq: Int64(delta.seq),
                    delta: delta.delta,
                    reset: delta.reset,
                    done: delta.done
                ),
                nowEpoch: now().timeIntervalSince1970,
                forceFlush: throttleInterval == .zero
            )
            applyDeltaResult(result, delta: delta)
            return
        }
        if let push = event.runEvent {
            let result = core.applyRunEvent(
                push: CsRunEventPushInput(
                    runId: push.runId,
                    chatId: push.chatId,
                    eventType: push.eventType,
                    at: push.at,
                    payloadJson: Self.encodePayload(push.payload)
                )
            )
            applyRunEventResult(result, push: push)
        }
    }

    /// Reconciles Swift `@Observable` stream state from a `CrClientRuntime.applyServerEvent` outcome
    /// without re-applying the event to the shared Rust `CsStreamStore`.
    func applyRuntimeOutcome(_ outcome: CrSseLineOutcome, event: ServerEvent) {
        if outcome.isReset {
            for turn in streams.values { turn.cancel() }
            streams.removeAll()
            ephemeralRunEvents.removeAll()
            return
        }
        if let delta = event.chatDelta, let result = outcome.chatDeltaResult {
            applyDeltaResult(result, delta: delta)
        }
        if let push = event.runEvent, let result = outcome.runEventResult {
            applyRunEventResult(result, push: push)
        }
    }

    private func applyDeltaResult(_ result: CsIncrementalDeltaResult, delta: ChatDeltaPayload) {
        for evictedChatId in result.evictedChatIds {
            if let evictedTurn = streams.removeValue(forKey: evictedChatId) {
                evictedTurn.cancel()
            }
        }
        guard result.applied, let meta = result.turn else { return }
        let turn: ChatStreamingTurn
        if let existing = streams[delta.chatId] {
            turn = existing
        } else {
            turn = ChatStreamingTurn(
                chatId: delta.chatId,
                runId: meta.runId,
                turnId: meta.turnId,
                throttleInterval: throttleInterval,
                storeCore: core
            )
            streams[delta.chatId] = turn
        }
        turn.apply(meta: meta, appendedDelta: delta.delta, shouldFlushNow: result.shouldFlushNow)
    }

    private func applyRunEventResult(_ result: CsApplyRunEventResult, push: RunEventPushPayload) {
        switch result.action {
        case .pruned:
            ephemeralRunEvents.removeValue(forKey: push.runId)
        case .appended(let syntheticSeq, let coalescedPrGateProgress, let trimmedPrefixCount):
            var list = ephemeralRunEvents[push.runId] ?? []
            if coalescedPrGateProgress {
                list.removeAll { ev in
                    ev.type == "lifecycle"
                        && ev.payload["state"]?.stringValue == "pr_gates"
                        && ev.payload["phase"]?.stringValue == "progress"
                }
            }
            list.append(ChatRunEvent(
                seq: Int(syntheticSeq),
                type: push.eventType,
                at: push.at,
                payload: push.payload
            ))
            if trimmedPrefixCount > 0 {
                list.removeFirst(min(Int(trimmedPrefixCount), list.count))
            }
            ephemeralRunEvents[push.runId] = list
        }
        for evictedRunId in result.evictedRunIds {
            ephemeralRunEvents.removeValue(forKey: evictedRunId)
        }
    }

    /// Clears any lingering previous-turn buffer and streamed-reply record when the person
    /// starts a fresh turn (send/edit/regenerate) on `chatId`.
    public func beginNewTurn(chatId: String) {
        _ = core.beginNewTurn(chatId: chatId)
        if let existing = streams.removeValue(forKey: chatId) {
            existing.cancel()
        }
    }

    /// True when `message` was already streamed live via `chat.delta` for `chatId`, so callers
    /// (such as `ChatCompanion`) don't replay the finished reply word-by-word a second time.
    public func wasStreamed(chatId: String, message: API.ChatMessage) -> Bool {
        core.wasStreamed(
            chatId: chatId,
            role: message.role.rawValue,
            runId: message.runId,
            bodyMd: message.bodyMd
        )
    }

    /// True when the active stream for `chatId` is already represented in `messages` (or belongs
    /// to a different run), allowing the transcript to swap from live to persisted on the exact
    /// same frame with zero blank gap and zero duplicate rendering.
    public func isSuperseded(chatId: String, runId: String?, messages: [API.ChatMessage]) -> Bool {
        core.isSuperseded(
            chatId: chatId,
            runId: runId,
            messages: Self.mapMessages(messages)
        )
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
        csShouldKeepLiveTurnMounted(
            isRunning: isRunning,
            wasShowingLiveTurn: wasShowingLiveTurn,
            hasActiveStream: hasActiveStream,
            streamSuperseded: streamSuperseded,
            messagesAuthoritative: messagesAuthoritative
        )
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
        let result = core.reconcile(
            chatId: chatId,
            runId: runId,
            isRunning: isRunning,
            messages: Self.mapMessages(messages),
            isAuthoritative: isAuthoritative,
            messagesAuthoritative: messagesAuthoritative
        )
        if result.clearedStream, let existing = streams.removeValue(forKey: chatId) {
            existing.cancel()
        }
        if let clearedRunId = result.clearedEphemeralRunId {
            ephemeralRunEvents.removeValue(forKey: clearedRunId)
        }
    }

    public func clear(chatId: String) {
        _ = core.clear(chatId: chatId)
        if let existing = streams.removeValue(forKey: chatId) {
            existing.cancel()
        }
    }

    public func clearAll() {
        core.clearAll()
        for turn in streams.values { turn.cancel() }
        streams.removeAll()
        ephemeralRunEvents.removeAll()
    }

    private static func mapMessages(_ messages: [API.ChatMessage]) -> [CsMessageRef] {
        messages.map {
            CsMessageRef(role: $0.role.rawValue, runId: $0.runId, bodyMd: $0.bodyMd)
        }
    }

    private static func encodePayload(_ payload: [String: JSONValue]) -> String {
        guard !payload.isEmpty else { return "{}" }
        guard let data = try? JSONEncoder().encode(payload),
              let str = String(data: data, encoding: .utf8) else {
            return "{}"
        }
        return str
    }
}
