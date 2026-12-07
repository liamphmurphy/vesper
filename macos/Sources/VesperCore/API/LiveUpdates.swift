import Foundation
import VesperClient

/// Ephemeral token chunk streamed in memory over GET /events while a chat turn writes.
public struct ChatDeltaPayload: Sendable, Equatable {
    public var chatId: String
    public var runId: String
    public var turnId: String
    public var seq: Int
    public var delta: String
    public var reset: Bool
    public var done: Bool

    public init(
        chatId: String,
        runId: String,
        turnId: String = "",
        seq: Int = 0,
        delta: String = "",
        reset: Bool = false,
        done: Bool = false
    ) {
        self.chatId = chatId
        self.runId = runId
        self.turnId = turnId
        self.seq = seq
        self.delta = delta
        self.reset = reset
        self.done = done
    }
}

/// Ephemeral incremental run event pushed in memory over GET /events for instant activity updates.
public struct RunEventPushPayload: Sendable, Equatable {
    public var runId: String
    public var chatId: String?
    public var eventType: String
    public var at: String
    public var payload: [String: JSONValue]

    public init(
        runId: String,
        chatId: String? = nil,
        eventType: String,
        at: String,
        payload: [String: JSONValue] = [:]
    ) {
        self.runId = runId
        self.chatId = chatId
        self.eventType = eventType
        self.at = at
        self.payload = payload
    }
}

/// One server change hint from GET /events: `{"type": "ticket.updated", "ids": [...]}`
/// or an ephemeral streaming frame (`chat.delta`, `run.event`).
public struct ServerEvent: Sendable, Equatable {
    public var type: String
    public var ids: [String]
    public var chatDelta: ChatDeltaPayload?
    public var runEvent: RunEventPushPayload?

    public init(
        type: String,
        ids: [String] = [],
        chatDelta: ChatDeltaPayload? = nil,
        runEvent: RunEventPushPayload? = nil
    ) {
        self.type = type
        self.ids = ids
        self.chatDelta = chatDelta
        self.runEvent = runEvent
    }
}

/// Which cached queries a server change hint makes stale: backed by the Rust `vesper-client`
/// `LiveUpdates` router so native shells refresh on the same hints the web does.
public enum LiveUpdates {
    /// The web query key roots a hint invalidates (web `invalidatedBy`).
    public static func invalidatedRoots(_ type: String) -> [String] {
        seLiveUpdateInvalidatedRoots(eventType: type)
    }

    /// What a hint makes stale in `QueryStore`: path resources, exact path prefixes for
    /// `run.events` with run ids, and ID-scoped entity invalidation for `chat.*` / `run.*`
    /// so an update to chat A never refetches unrelated chat B's 200-message transcript.
    public static func invalidation(for event: ServerEvent) -> QueryInvalidation {
        let raw = seLiveUpdateInvalidation(eventType: event.type, ids: event.ids)
        return QueryInvalidation(
            resources: Set(raw.resources),
            prefixes: raw.prefixes,
            scopedEntities: raw.scopedEntities.mapValues { Set($0) }
        )
    }
}

/// A set of cached queries to mark stale: any whose template names one of `resources`, or whose
/// path starts with one of `prefixes`. When `scopedEntities` constrains an entity segment (such as
/// `"chats"` or `"runs"`), per-ID detail paths like `/chats/{id}/messages` match only if `{id}` is
/// in the allowed set, while collection paths like `/chats` still invalidate normally.
public struct QueryInvalidation: Sendable, Equatable {
    public var resources: Set<String>
    public var prefixes: [[String]]
    public var scopedEntities: [String: Set<String>]

    public init(
        resources: Set<String> = [],
        prefixes: [[String]] = [],
        scopedEntities: [String: Set<String>] = [:]
    ) {
        self.resources = resources
        self.prefixes = prefixes
        self.scopedEntities = scopedEntities
    }

    public func matches(_ key: QueryKey) -> Bool {
        seQueryInvalidationMatches(
            invalidation: SeQueryInvalidation(
                resources: Array(resources),
                prefixes: prefixes,
                scopedEntities: scopedEntities.mapValues { Array($0) }
            ),
            keySegments: key.segments,
            keyResources: Array(key.resources)
        )
    }

    public var isEmpty: Bool { resources.isEmpty && prefixes.isEmpty && scopedEntities.isEmpty }
}
