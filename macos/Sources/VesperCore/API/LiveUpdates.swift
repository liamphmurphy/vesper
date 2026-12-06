import Foundation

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

/// Which cached queries a server change hint makes stale: the Swift port of web/lib/live-updates.ts,
/// so native screens refresh on the same hints the web ones do. Keep the two tables in step.
public enum LiveUpdates {
    /// The web's query key roots per hint entity ("ticket" of "ticket.updated").
    static let prefixes: [String: [String]] = [
        "planning": ["planning", "inbox", "bootstrap"],
        "metrics": ["dashboard", "agent-overviews"],
        "ticket": ["planning", "tickets", "boards", "inbox", "bootstrap", "knowledge", "search"],
        "epic": ["projects", "planning", "bootstrap", "tickets", "boards", "epics", "inbox", "search"],
        "activity": ["tickets", "inbox", "bootstrap"],
        "approval": ["tickets", "runs", "chats", "inbox", "bootstrap", "vm-deps", "home"],
        "run": ["planning", "runs", "boards", "tickets", "agents", "inbox", "bootstrap", "runner", "search", "dock", "courses", "home"],
        "course": ["courses", "learn"],
        "learning": ["courses", "learn"],
        "agent": ["agents", "bootstrap", "search"],
        "artifact": ["artifacts", "wiki", "knowledge", "inbox", "bootstrap", "search", "home"],
        "knowledge": ["knowledge", "wiki", "home"],
        "project": ["projects", "planning", "bootstrap", "tickets", "boards", "inbox", "search"],
        "inbox": ["inbox", "bootstrap", "home"],
        "home": ["home"],
        "chat": ["chats", "canvases", "videos", "audio", "push-requests", "pr-gate-proposals", "calendar", "mission", "dock", "inbox", "home"],
        "calendar": ["calendar", "home"],
        "design": ["canvases"],
        "video": ["videos"],
        "audio": ["audio"],
        "playground": ["playgrounds"],
        "code_review": ["code-review", "spaces"],
        "push_request": ["push-requests", "mission", "spaces", "home"],
        "pr_feedback": ["tickets", "push-requests", "mission", "inbox", "bootstrap", "spaces", "home"],
        "persona": ["personas", "chats", "dock"],
        "browser_share": ["browser-shares"],
        "custom_app": ["custom-apps", "home"],
        "profile": ["me", "bootstrap"],
        "memory": ["memories"],
        "secret": ["secrets", "chat-models", "image-engine"],
        "api_secret": ["api-secrets"],
        "connector": ["connectors"],
        "repository": ["repositories", "repository-push-policies"],
        "runner": ["runner", "vm-deps"],
        "dev_workspace": ["dev-workspace"],
        "space": ["spaces", "chat-spaces"],
        "image_engine": ["image-engine"],
        "http": ["http"],
        "mail": ["mail", "home"],
        "workflow_run": ["workflow-runs", "workflows"],
        "scheduled": ["scheduled-tasks", "chats", "inbox", "bootstrap", "home"],
        "skill_proposal": ["skill-proposals", "active-skills", "inbox", "bootstrap"],
        "skill_mining": ["skill-mining-jobs", "skill-proposals"],
    ]

    /// Hints that change one narrow thing, so they don't also refresh the dashboards.
    static let quiet: Set<String> = [
        "video.updated", "audio.updated", "code_review.updated", "push_request.updated", "pr_feedback.updated",
        "custom_app.updated", "browser_share.updated", "http.updated", "skill_mining.updated",
    ]

    /// Web key roots that aren't a literal segment of the API paths they cache, mapped to the
    /// segments that are. A root not listed here is its own segment (`tickets`, `runs`, `inbox`…).
    static let resourceAliases: [String: [String]] = [
        "boards": ["board"],
        "dock": ["persona-dock"],
        "planning": ["planning-sessions"],
        "search": ["search", "chat-search"],
        "chats": ["chats", "chat-search", "highlights", "chat-spaces"],
        "playgrounds": ["playground", "playgrounds"],
        "spaces": ["chat-spaces", "spaces"],
    ]

    /// The web query key roots a hint invalidates (web `invalidatedBy`).
    public static func invalidatedRoots(_ type: String) -> [String] {
        if type == "chat.delta" || type == "run.event" { return [] }
        if type == "run.events" { return ["runs"] }
        let entity = String(type.split(separator: ".", maxSplits: 1).first ?? "")
        let keys = prefixes[entity] ?? []
        return quiet.contains(type) ? keys : keys + ["dashboard", "epics", "agent-overviews"]
    }

    /// What a hint makes stale in `QueryStore`: path resources, exact path prefixes for
    /// `run.events` with run ids, and ID-scoped entity invalidation for `chat.*` / `run.*`
    /// so an update to chat A never refetches unrelated chat B's 200-message transcript.
    public static func invalidation(for event: ServerEvent) -> QueryInvalidation {
        if event.type == "chat.delta" || event.type == "run.event" {
            return QueryInvalidation()
        }
        let ids = event.ids.filter { !$0.isEmpty }
        if event.type == "run.events" {
            if !ids.isEmpty { return QueryInvalidation(prefixes: ids.map { ["runs", $0] }) }
        }
        var resources = Set<String>()
        for root in invalidatedRoots(event.type) {
            resources.formUnion(resourceAliases[root] ?? [root])
        }
        var scopedEntities: [String: Set<String>] = [:]
        if !ids.isEmpty {
            let entity = String(event.type.split(separator: ".", maxSplits: 1).first ?? "")
            if entity == "chat" {
                scopedEntities["chats"] = Set(ids)
            } else if entity == "run" {
                scopedEntities["runs"] = Set(ids)
            }
        }
        return QueryInvalidation(resources: resources, scopedEntities: scopedEntities)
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
        if key.segments.count >= 2, let allowed = scopedEntities[key.segments[0]] {
            let targetID = key.segments[1].removingPercentEncoding ?? key.segments[1]
            return allowed.contains(targetID)
        }
        return !key.resources.isDisjoint(with: resources) || prefixes.contains { key.hasPrefix($0) }
    }

    public var isEmpty: Bool { resources.isEmpty && prefixes.isEmpty && scopedEntities.isEmpty }
}
