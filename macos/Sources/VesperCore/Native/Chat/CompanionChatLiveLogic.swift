import Foundation
import VesperClient

/// Feeds the companion's live `/events` frames (`chat.delta` tokens and pushed `run.event`s) into
/// one app-wide `ChatStreamStore`, the way the desktop's `SystemServices` feeds `chatStreams`.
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
    /// every appearance.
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

    /// Whether a running turn needs a polled refresh.
    public static func needsFallbackRefresh(
        isRunning: Bool,
        streamAttached: Bool,
        lastEventAt: Date?,
        now: Date,
        quietAfter: TimeInterval = quietInterval
    ) -> Bool {
        ccChatCompanionNeedsFallbackRefresh(
            isRunning: isRunning,
            streamAttached: streamAttached,
            lastEventAtSecs: lastEventAt?.timeIntervalSince1970,
            nowSecs: now.timeIntervalSince1970,
            quietAfterSecs: quietAfter
        )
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
        let rust = ccChatCompanionLiveVoice(
            hasStream: stream != nil,
            streamRunId: stream?.runId ?? "",
            closedSegments: stream?.closedSegments ?? [],
            liveText: stream?.rawText ?? "",
            runId: runId,
            confirmedOpening: confirmedOpening
        )
        let placement: ChatLiveTextPlacement? = rust.live.map {
            switch $0 {
            case .opening: .opening
            case .caption: .caption
            case .reply: .reply
            }
        }
        return ChatLiveVoice(
            settledOpening: rust.settledOpening,
            settledCaption: rust.settledCaption,
            settledReplies: rust.settledReplies,
            live: placement
        )
    }

    /// Unified text-first blocks for a running turn (or empty when the stream belongs to another run).
    @MainActor
    public static func streamBlocks(stream: ChatStreamingTurn?, runId: String?, confirmedOpening: String?) -> ChatLiveStreamBlocks {
        let rust = ccChatCompanionLiveStreamBlocks(
            hasStream: stream != nil,
            streamRunId: stream?.runId ?? "",
            closedSegments: stream?.closedSegments ?? [],
            liveText: stream?.rawText ?? "",
            runId: runId,
            confirmedOpening: confirmedOpening
        )
        return ChatLiveStreamBlocks(settled: rust.settled, hasLive: rust.hasLive)
    }
}
