import Foundation
import Observation

/// Display-safe view of a live streaming markdown reply.
public struct StreamingMarkdownDisplay: Sendable, Equatable {
    /// Complete prose + closed code blocks safe to feed directly into `MarkdownView`.
    public var markdown: String
    /// When the tail currently holds an unclosed rich visualization fence (e.g. `chart`, `diff`,
    /// `mermaid`), its fence language is surfaced here so the UI can show a stable fixed-height
    /// placeholder instead of flashing raw JSON or jumping height.
    public var pendingRichBlockKind: String?

    public init(markdown: String = "", pendingRichBlockKind: String? = nil) {
        self.markdown = markdown
        self.pendingRichBlockKind = pendingRichBlockKind
    }

    public var isEmpty: Bool {
        markdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && pendingRichBlockKind == nil
    }
}

/// Stabilizes in-progress streaming markdown so code fences highlight live and incomplete rich
/// visualization fences (`chart`, `diff`, `mermaid`, `app`, etc.) render as a stable placeholder
/// until their closing delimiter arrives.
public enum ChatStreamingMarkdownLogic {
    public static let richFenceLanguages: Set<String> = Set([
        "chart", "stats", "diff", "compare", "timeline", "tree", "compare-images",
        "graph", "plot", "map", "datatable", "code-group", "kv", "json-tree",
        "http", "tabs", "details", "choices", "recommend", "gallery", "product",
        "workflow-run", "mermaid", "svg-image", "svg-steps", "app", "canvas",
        "pdf", "research-plan",
    ] + ChatRichBlockKind.fenceTags)

    public static func prepareForDisplay(_ raw: String) -> StreamingMarkdownDisplay {
        guard !raw.isEmpty else { return StreamingMarkdownDisplay() }
        let lines = raw.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var openFenceChar: Character?
        var openFenceLen = 0
        var openFenceLineIndex = 0
        var openFenceLang = ""

        for (idx, line) in lines.enumerated() {
            let trimmed = line.drop(while: { $0 == " " || $0 == "\t" })
            guard let first = trimmed.first, first == "`" || first == "~" else { continue }
            let runLen = trimmed.prefix(while: { $0 == first }).count
            guard runLen >= 3 else { continue }
            let rest = trimmed.dropFirst(runLen).trimmingCharacters(in: .whitespaces)

            if let activeChar = openFenceChar {
                if first == activeChar && runLen >= openFenceLen && rest.isEmpty {
                    openFenceChar = nil
                    openFenceLen = 0
                    openFenceLang = ""
                }
            } else {
                // Backtick info strings cannot contain backticks (CommonMark §4.5).
                if first == "`" && rest.contains("`") { continue }
                openFenceChar = first
                openFenceLen = runLen
                openFenceLineIndex = idx
                openFenceLang = rest.split(whereSeparator: { $0.isWhitespace }).first.map { String($0).lowercased() } ?? ""
            }
        }

        guard let activeChar = openFenceChar else {
            return StreamingMarkdownDisplay(markdown: raw, pendingRichBlockKind: nil)
        }

        if richFenceLanguages.contains(openFenceLang) {
            let prefix = lines[..<openFenceLineIndex]
                .joined(separator: "\n")
                .replacingOccurrences(of: "\\s+$", with: "", options: .regularExpression)
            return StreamingMarkdownDisplay(markdown: prefix, pendingRichBlockKind: openFenceLang)
        }

        // Regular code block: auto-close so syntax highlighting streams cleanly line by line.
        let closing = String(repeating: activeChar, count: openFenceLen)
        let suffix = raw.hasSuffix("\n") ? closing : "\n" + closing
        return StreamingMarkdownDisplay(markdown: raw + suffix, pendingRichBlockKind: nil)
    }

    public static func placeholderLabel(for kind: String) -> String {
        switch kind.lowercased() {
        case "chart": return "Rendering chart…"
        case "stats": return "Building metrics…"
        case "diff": return "Preparing diff…"
        case "compare": return "Building comparison…"
        case "timeline": return "Building timeline…"
        case "tree": return "Building tree…"
        case "graph", "mermaid": return "Drawing diagram…"
        case "plot": return "Plotting function…"
        case "map": return "Preparing map…"
        case "datatable": return "Formatting table…"
        case "code-group": return "Preparing code tabs…"
        case "kv", "json-tree", "http": return "Formatting inspector block…"
        case "app": return "Building interactive app…"
        case "svg-image", "svg-steps": return "Drawing illustration…"
        case "choices": return "Preparing options…"
        case "gallery", "product": return "Preparing cards…"
        default:
            if let rich = ChatRichBlockKind(rawValue: kind.lowercased()) { return rich.placeholderLabel }
            return "Preparing \(kind)…"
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
    /// (see `ChatLiveCaptionLogic.voice`), so a closed line never vanishes while its run
    /// event is still on the way.
    public private(set) var closedSegments: [String] = []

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
            } else {
                let closing = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
                if !closing.isEmpty {
                    closedSegments.append(closing)
                }
            }
            rawText = ""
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
    private static let maxEphemeralEventsPerRun = 500
    private static let maxCompletedTurnIds = 128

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
        for ev in persisted {
            persistedCounts[Self.eventDedupKey(ev), default: 0] += 1
            let ep = APIDate.epoch(ev.at)
            if ep > lastPersistedEpoch {
                lastPersistedEpoch = ep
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
            if lastPersistedEpoch > 0 && ep > 0 && ep < lastPersistedEpoch - 0.25 {
                continue
            }
            newer.append(ev)
        }
        if newer.isEmpty { return persisted }
        return persisted + newer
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
            turn.apply(delta, now: now())
            let trimmed = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                lastStreamedReplies[delta.chatId] = StreamedReplyRecord(
                    runId: turn.runId,
                    turnId: turn.turnId,
                    trimmedText: trimmed
                )
            } else if delta.reset && delta.delta.isEmpty {
                // Tool-start reset cleared an opening line before the final reply; drop any
                // saved fingerprint for this turn so an unstreamed final reply isn't misclassified.
                if let prev = lastStreamedReplies[delta.chatId],
                   prev.turnId == delta.turnId || delta.turnId.isEmpty {
                    lastStreamedReplies.removeValue(forKey: delta.chatId)
                }
            }
            return
        }
        if let push = event.runEvent {
            nextSyntheticSeq += 1
            let ev = ChatRunEvent(
                seq: nextSyntheticSeq,
                type: push.eventType,
                at: push.at,
                payload: push.payload
            )
            var list = ephemeralRunEvents[push.runId] ?? []
            list.append(ev)
            if list.count > Self.maxEphemeralEventsPerRun {
                list.removeFirst(list.count - Self.maxEphemeralEventsPerRun)
            }
            ephemeralRunEvents[push.runId] = list
        }
    }

    /// Clears any lingering previous-turn buffer and streamed-reply record when the person
    /// starts a fresh turn (send/edit/regenerate) on `chatId`.
    public func beginNewTurn(chatId: String) {
        clear(chatId: chatId, markCompleted: true)
        lastStreamedReplies.removeValue(forKey: chatId)
    }

    /// True when `message` was already streamed live via `chat.delta` for `chatId`, so callers
    /// (such as `ChatCompanion`) don't replay the finished reply word-by-word a second time.
    public func wasStreamed(chatId: String, message: API.ChatMessage) -> Bool {
        guard message.role == .assistant else { return false }
        let persisted = message.bodyMd.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !persisted.isEmpty else { return false }
        if let active = streams[chatId] {
            let activeTrimmed = active.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
            let runMatches = active.runId.isEmpty || (message.runId ?? "").isEmpty || active.runId == message.runId
            if runMatches && Self.matchesPersistedReply(streamed: activeTrimmed, persisted: persisted) {
                return true
            }
        }
        if let record = lastStreamedReplies[chatId] {
            let runMatches = record.runId.isEmpty || (message.runId ?? "").isEmpty || record.runId == message.runId
            if runMatches && Self.matchesPersistedReply(streamed: record.trimmedText, persisted: persisted) {
                return true
            }
        }
        return false
    }

    /// Drops a chat's streaming buffer once the turn stops running, its persisted message arrives,
    /// or a newer run/user turn supersedes a completed buffer. When `isAuthoritative` is false
    /// (e.g. stale cached session while switching chats), active unfinished streams are preserved
    /// until live session state lands.
    public func reconcile(
        chatId: String,
        runId: String?,
        isRunning: Bool,
        messages: [API.ChatMessage],
        isAuthoritative: Bool = true
    ) {
        if !isRunning {
            if let existing = streams[chatId] {
                if isAuthoritative || existing.isDone || isSupersededByMessages(turn: existing, runId: runId, messages: messages) {
                    clear(chatId: chatId, markCompleted: true)
                }
            }
            if isAuthoritative, let runId {
                ephemeralRunEvents.removeValue(forKey: runId)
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
        if turn.isDone && last.role == .user {
            return true
        }
        if last.role == .assistant {
            let matchesRun = turn.runId.isEmpty || (last.runId ?? "").isEmpty || last.runId == turn.runId
            let trimmedStream = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
            if matchesRun {
                if turn.isDone && trimmedStream.isEmpty {
                    return true
                }
                if Self.matchesPersistedReply(
                    streamed: trimmedStream,
                    persisted: last.bodyMd.trimmingCharacters(in: .whitespacesAndNewlines)
                ) {
                    return true
                }
            }
        }
        return false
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

    private func clear(chatId: String, markCompleted: Bool) {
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
    }
}
