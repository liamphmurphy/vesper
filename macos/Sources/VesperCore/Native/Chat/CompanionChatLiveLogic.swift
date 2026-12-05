import Foundation

/// Feeds the companion's live `/events` frames (`chat.delta` tokens and pushed `run.event`s) into
/// one app-wide `ChatStreamStore`, the way the desktop's `SystemServices` feeds `chatStreams`.
///
/// It chains onto the connection's `EventStream.onServerEvent` rather than watching
/// `CompanionConnectionManager.lastEvent`: SwiftUI coalesces `onChange` between frames, and a
/// dropped `chat.delta` is a hole in the streamed text. The connection's own handler (QueryStore
/// invalidation, `eventVersion`) still runs first for every frame.
@MainActor
public final class CompanionChatStreamTap {
    public static let shared = CompanionChatStreamTap()

    public let store: ChatStreamStore
    /// When the last frame of any kind arrived, so a screen can tell a quiet stream from a dead one.
    public private(set) var lastEventAt: Date?

    private weak var attached: EventStream?
    private let now: () -> Date

    public init(store: ChatStreamStore = ChatStreamStore(), now: @escaping () -> Date = Date.init) {
        self.store = store
        self.now = now
    }

    /// True while a live event stream is chained.
    public var isAttached: Bool { attached != nil }

    /// Chains onto `stream`. Attaching the same stream again is a no-op, so views can call this on
    /// every appearance. A new stream (a reconnect) drops buffered text: frames sent while the
    /// old one was down are gone, and the refetched messages carry what was said.
    public func attach(to stream: EventStream?) {
        guard let stream else {
            attached = nil
            return
        }
        guard attached !== stream else { return }
        if attached != nil {
            store.clearAll()
        }
        attached = stream
        let previous = stream.onServerEvent
        stream.onServerEvent = { [weak self] event in
            previous?(event)
            self?.receive(event)
        }
    }

    /// Applies one frame (exposed for tests and for callers that already hold an event).
    public func receive(_ event: ServerEvent) {
        lastEventAt = now()
        store.handle(event)
    }
}

/// Live-turn decisions for the companion's chat screen.
public enum CompanionChatLiveLogic {
    /// How long a running turn may go without any frame before the screen polls for it.
    public static let quietInterval: TimeInterval = 15

    /// Whether a running turn needs a polled refresh: only when no event stream is attached, or
    /// nothing at all has arrived over it for `quietAfter` (a dropped cellular stream that the
    /// connection hasn't noticed yet). A connected stream refreshes the screen by itself.
    public static func needsFallbackRefresh(
        isRunning: Bool,
        streamAttached: Bool,
        lastEventAt: Date?,
        now: Date,
        quietAfter: TimeInterval = quietInterval
    ) -> Bool {
        guard isRunning else { return false }
        guard streamAttached else { return true }
        guard let lastEventAt else { return true }
        return now.timeIntervalSince(lastEventAt) >= quietAfter
    }

    /// The running turn's events for the working card: the fetched ones plus newer frames pushed
    /// over the stream, deduplicated by `ChatStreamStore.mergedEvents`.
    @MainActor
    public static func liveEvents(persisted: [API.RunEvent], runId: String?, streams: ChatStreamStore) -> [API.RunEvent] {
        let merged = streams.mergedEvents(persisted: persisted.map(ChatRunEvent.init), runId: runId)
        if merged.count == persisted.count { return persisted }
        return merged.map(apiEvent)
    }

    public static func apiEvent(_ event: ChatRunEvent) -> API.RunEvent {
        API.RunEvent(
            at: event.at,
            payload: event.payload,
            seq: event.seq,
            type: API.RunEvent.TypeValue(rawValue: event.type)
        )
    }

    /// Where the running turn's streamed text goes (`ChatLiveCaptionLogic.voice`), or an empty
    /// voice when the stream belongs to another run.
    @MainActor
    public static func voice(stream: ChatStreamingTurn?, runId: String?, confirmedOpening: String?) -> ChatLiveVoice {
        guard let stream else { return ChatLiveVoice() }
        if let runId, !runId.isEmpty, !stream.runId.isEmpty, stream.runId != runId {
            return ChatLiveVoice()
        }
        return ChatLiveCaptionLogic.voice(
            closedSegments: stream.closedSegments,
            liveText: stream.rawText,
            confirmedOpening: confirmedOpening
        )
    }

    /// Unified text-first blocks for a running turn (or empty when the stream belongs to another run).
    @MainActor
    public static func streamBlocks(stream: ChatStreamingTurn?, runId: String?, confirmedOpening: String?) -> ChatLiveStreamBlocks {
        if let stream, let runId, !runId.isEmpty, !stream.runId.isEmpty, stream.runId != runId {
            return ChatLiveCaptionLogic.streamBlocks(closedSegments: [], liveText: "", confirmedOpening: confirmedOpening)
        }
        return ChatLiveCaptionLogic.streamBlocks(
            closedSegments: stream?.closedSegments ?? [],
            liveText: stream?.rawText ?? "",
            confirmedOpening: confirmedOpening
        )
    }
}
