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
        return ChatLiveDiffSummary.fold(events: events.map(ChatRunEvent.init))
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
