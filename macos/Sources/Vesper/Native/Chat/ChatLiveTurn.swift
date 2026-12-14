import SwiftUI
import VesperCore

/// Reads of the running turn's live events. The runner flushes events every 50 ms and each flush
/// refetches the live-events query, so only leaf views may call these from a body: a read in a
/// screen body re-evaluates the whole transcript and composer on every flush.
@MainActor
enum ChatLiveTurn {
    /// The running turn's folded activity, or nil when no turn is running or no events have landed.
    static func activity(store: QueryStore, session: API.ChatSession?, messages: [API.ChatMessage]) -> ChatTurnActivity? {
        guard session?.state == .running, let runId = session?.currentRunId, !runId.isEmpty else { return nil }
        if messages.isEmpty && (session?.messageCount ?? 0) > 0 { return nil }
        let since = ChatTurnActivity.runningSince(for: messages)
        return activity(store: store, runId: runId, since: since)
    }

    static func activity(store: QueryStore, runId: String, since: String?) -> ChatTurnActivity? {
        let events = store.entry(ChatTurnActivity.liveEventsRequest(runId: runId, since: since)).data?.events ?? []
        guard !events.isEmpty else { return nil }
        return ChatTurnActivity.fold(events: events.map(ChatRunEvent.init), since: since)
    }

    static func diffSummary(store: QueryStore, runId: String, since: String?) -> ChatLiveDiffSummary? {
        let events = store.entry(ChatTurnActivity.liveEventsRequest(runId: runId, since: since)).data?.events ?? []
        guard !events.isEmpty else { return nil }
        return diffSummary(apiEvents: events, includeHunks: false)
    }

    /// Cached live diff fold over `ChatRunEvent`s: skips re-encoding and Rust LCS work on
    /// 1s clock ticks and non-edit event flushes, and shares hits with the composer dock.
    static func diffSummary(
        events: [ChatRunEvent],
        workspacePath: String? = nil,
        includeHunks: Bool
    ) -> ChatLiveDiffSummary {
        var stamps: [DiffEventStamp] = []
        var hasWrite = false
        for event in events {
            if let (stamp, isWrite) = diffEventStamp(
                seq: event.seq, type: event.type, at: event.at, payload: event.payload, includeHunks: includeHunks
            ) {
                stamps.append(stamp)
                if isWrite { hasWrite = true }
            }
        }
        guard hasWrite else { return ChatLiveDiffSummary() }
        let key = DiffCacheKey(stamps: stamps, workspacePath: workspacePath, includeHunks: includeHunks)
        if let cached = diffCache[key] { return cached }
        let folded = ChatLiveDiffSummary.fold(events: events, workspacePath: workspacePath, includeHunks: includeHunks)
        storeDiffCache(key, summary: folded)
        return folded
    }

    /// Cached live diff fold directly over `API.RunEvent`s (used by the composer dock, which never
    /// renders hunks). Produces the same cache key as `diffSummary(events:includeHunks:false)`.
    static func diffSummary(
        apiEvents: [API.RunEvent],
        workspacePath: String? = nil,
        includeHunks: Bool = false
    ) -> ChatLiveDiffSummary {
        var stamps: [DiffEventStamp] = []
        var hasWrite = false
        for event in apiEvents {
            if let (stamp, isWrite) = diffEventStamp(
                seq: event.seq, type: event.type.rawValue, at: event.at, payload: event.payload, includeHunks: includeHunks
            ) {
                stamps.append(stamp)
                if isWrite { hasWrite = true }
            }
        }
        guard hasWrite else { return ChatLiveDiffSummary() }
        let key = DiffCacheKey(stamps: stamps, workspacePath: workspacePath, includeHunks: includeHunks)
        if let cached = diffCache[key] { return cached }
        let folded = ChatLiveDiffSummary.fold(
            events: apiEvents.map(ChatRunEvent.init),
            workspacePath: workspacePath,
            includeHunks: includeHunks
        )
        storeDiffCache(key, summary: folded)
        return folded
    }

    static func clearDiffCache() {
        diffCache.removeAll()
        diffFoldCount = 0
    }

    private struct DiffEventStamp: Hashable {
        let seq: Int
        let type: String
        let at: String
        let id: String?
        let tool: String
        let path: String?
        let sizeHint: Int
    }

    private struct DiffCacheKey: Hashable {
        let stamps: [DiffEventStamp]
        let workspacePath: String?
        let includeHunks: Bool
    }

    private static let writeSuffixes = ["Edit", "edit", "Write", "write"]
    private static let readSuffixes = ["Read", "read", "read_file"]
    private static var diffCache: [DiffCacheKey: ChatLiveDiffSummary] = [:]
    /// Exposed to tests to verify cache hits skip redundant folds.
    static var diffFoldCount = 0

    private static func storeDiffCache(_ key: DiffCacheKey, summary: ChatLiveDiffSummary) {
        if diffCache.count >= 32 {
            diffCache.removeAll(keepingCapacity: true)
        }
        diffCache[key] = summary
        diffFoldCount += 1
    }

    private static func diffEventStamp(
        seq: Int,
        type: String,
        at: String,
        payload: [String: JSONValue],
        includeHunks: Bool
    ) -> (DiffEventStamp, Bool)? {
        guard case .string(let tool)? = payload["tool"] else { return nil }
        let isWrite = writeSuffixes.contains { tool.hasSuffix($0) }
        if type == "tool_call" {
            guard isWrite || readSuffixes.contains(where: { tool.hasSuffix($0) }) else { return nil }
            let id: String? = if case .string(let s)? = payload["id"] { s } else { nil }
            var path: String?
            var sizeHint = 0
            if case .object(let input)? = payload["input"] {
                if case .string(let p)? = input["file_path"] ?? input["path"] ?? input["notebook_path"] {
                    path = p
                }
                if case .string(let s)? = input["old_string"] { sizeHint &+= s.utf8.count &* 31 }
                if case .string(let s)? = input["new_string"] { sizeHint &+= s.utf8.count &* 17 }
                if case .string(let s)? = input["content"] { sizeHint &+= s.utf8.count }
                if case .array(let edits)? = input["edits"] {
                    sizeHint &+= edits.count &* 131
                    for edit in edits {
                        if case .object(let obj) = edit {
                            if case .string(let s)? = obj["old_string"] { sizeHint &+= s.utf8.count &* 31 }
                            if case .string(let s)? = obj["new_string"] { sizeHint &+= s.utf8.count &* 17 }
                        }
                    }
                }
            }
            return (DiffEventStamp(seq: seq, type: type, at: at, id: id, tool: tool, path: path, sizeHint: sizeHint), isWrite)
        }
        if includeHunks && type == "tool_result" && isWrite {
            let id: String? = if case .string(let s)? = payload["id"] { s } else { nil }
            var sizeHint = 0
            if case .string(let output)? = payload["output"] { sizeHint = output.utf8.count &* 2 }
            if case .bool(true)? = payload["is_error"] { sizeHint |= 1 }
            return (DiffEventStamp(seq: seq, type: type, at: at, id: id, tool: tool, path: nil, sizeHint: sizeHint), false)
        }
        return nil
    }

    static func planProgress(store: QueryStore, runId: String, since: String?) -> ChatPlanProgress? {
        activity(store: store, runId: runId, since: since)
            .flatMap { ChatTurnActivity.planProgress(steps: $0.steps, planned: $0.planned) }
    }
}

/// Which running turn the composer's pinned plan bar follows. Plain values, so passing it down
/// doesn't make the composer depend on live events.
struct ChatLivePlanSource: Equatable {
    let runId: String
    let since: String?
    let turnKey: String

    /// Nil unless `session` has a running turn.
    init?(session: API.ChatSession?, chatId: String?, liveSince: String?) {
        guard session?.state == .running, let runId = session?.currentRunId, !runId.isEmpty else { return nil }
        self.runId = runId
        self.since = liveSince
        self.turnKey = "\(chatId ?? "")|\(liveSince ?? "")"
    }
}

/// The composer's pinned plan checklist, reading live events itself so that each event flush
/// re-evaluates only this bar.
struct ChatLivePlanBar: View {
    @Environment(NativeScreenContext.self) private var context

    let source: ChatLivePlanSource

    var body: some View {
        if let progress = ChatLiveTurn.planProgress(store: context.store, runId: source.runId, since: source.since) {
            ChatPinnedPlanChecklistBar(progress: progress, turnKey: source.turnKey)
        }
    }
}
