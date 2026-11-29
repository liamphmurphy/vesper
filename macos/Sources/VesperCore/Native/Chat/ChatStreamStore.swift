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
    public static let richFenceLanguages: Set<String> = [
        "chart", "stats", "diff", "compare", "timeline", "tree", "compare-images",
        "graph", "plot", "map", "datatable", "code-group", "kv", "json-tree",
        "http", "tabs", "details", "choices", "recommend", "gallery", "product",
        "workflow-run", "mermaid", "svg-image", "svg-steps", "app", "canvas",
        "pdf", "research-plan",
    ]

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
        default: return "Preparing \(kind)…"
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
        if delta.reset || (!delta.turnId.isEmpty && delta.turnId != turnId) {
            rawText = ""
            lastSeq = 0
            isDone = false
            runId = delta.runId
            turnId = delta.turnId
        }
        if delta.seq > 0 && delta.seq <= lastSeq {
            return
        }
        if delta.seq > 0 {
            lastSeq = delta.seq
        }
        let wasEmpty = rawText.isEmpty
        if !delta.delta.isEmpty {
            rawText.append(delta.delta)
        }
        if delta.done {
            isDone = true
        }
        updatedAt = now

        // Flush immediately on the first chunk, on completion, or when throttling is disabled (tests).
        if wasEmpty || delta.done || throttleInterval == .zero {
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
    public private(set) var streams: [String: ChatStreamingTurn] = [:]
    public private(set) var ephemeralRunEvents: [String: [ChatRunEvent]] = [:]

    @ObservationIgnored private let throttleInterval: Duration
    @ObservationIgnored private let now: () -> Date
    @ObservationIgnored private var nextSyntheticSeq = 1_000_000
    private static let maxEphemeralEventsPerRun = 500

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

    /// Merges persisted HTTP `run_events` with any newer in-memory pushed `run.event` frames
    /// (matched by `at` timestamp after the last persisted event so completed fetches dedupe cleanly).
    public func mergedEvents(persisted: [ChatRunEvent], runId: String?) -> [ChatRunEvent] {
        guard let runId, let pushed = ephemeralRunEvents[runId], !pushed.isEmpty else {
            return persisted
        }
        guard let lastPersistedAt = persisted.last?.at, !lastPersistedAt.isEmpty else {
            return pushed
        }
        let newer = pushed.filter { $0.at > lastPersistedAt }
        if newer.isEmpty { return persisted }
        return persisted + newer
    }

    public func handle(_ event: ServerEvent) {
        if event.type == "reset" {
            clearAll()
            return
        }
        if let delta = event.chatDelta {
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

    /// Drops a chat's streaming buffer once the turn stops running or its persisted message arrives.
    public func reconcile(chatId: String, runId: String?, isRunning: Bool, messages: [API.ChatMessage]) {
        if !isRunning {
            clear(chatId: chatId)
            if let runId { ephemeralRunEvents.removeValue(forKey: runId) }
            return
        }
        guard let turn = streams[chatId] else { return }
        if turn.isDone, let last = messages.last, last.role == .assistant {
            let matchesRun = turn.runId.isEmpty || last.runId == turn.runId
            let trimmedStream = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
            if matchesRun && (trimmedStream.isEmpty || last.bodyMd.trimmingCharacters(in: .whitespacesAndNewlines) == trimmedStream) {
                clear(chatId: chatId)
            }
        }
    }

    public func clear(chatId: String) {
        if let existing = streams.removeValue(forKey: chatId) {
            existing.cancel()
        }
    }

    public func clearAll() {
        for turn in streams.values { turn.cancel() }
        streams.removeAll()
        ephemeralRunEvents.removeAll()
    }
}
