import Foundation
import VesperClient

// The iPhone companion's Background Tasks, on the generated API records. How a task reads
// (status, lifetime, verdict) and the prompt rule come from the Rust client core (`chat::wisps`),
// the same rules the Mac's Background Tasks screen, Settings pane and menu bar use.

/// A Persona background task in the feed: the goal record `GET /persona-tasks` returns.
public typealias PersonaTask = API.GoalRun
/// Legacy alias for `PersonaTask`.
public typealias Wisp = API.GoalRun

extension API.GoalRun: Identifiable {}

public extension API.GoalRun {
    /// The worker chat the task runs in, or `nil` when the server sent something that isn't a chat id.
    var chatID: UUID? { UUID(uuidString: chatId) }
    /// The owning Persona Stream chat when linked, falling back to the worker chat.
    var streamOrChatID: UUID? { (parentStreamChatId?.value).flatMap(UUID.init) ?? chatID }
    var statusLabel: String { wpStatusLabel(status: status, lastVerdict: lastVerdict?.value) }
    var lifetimeLabel: String { wpLifetimeLabel(lifetime: lifetime.rawValue) }
    var isChecking: Bool { wpIsChecking(status: status) }
    var isFinished: Bool { wpIsFinished(status: status) }
}

public enum WispVerdict {
    /// A check's verdict as people read it; one this client doesn't know is shown as written.
    public static func label(_ verdict: String) -> String {
        wpVerdictLabel(verdict: verdict) ?? verdict.replacingOccurrences(of: "_", with: " ").capitalized
    }
}

public extension API.DraftPersonaTaskBody {
    /// The task to send. A retry of the same task keeps `retry`'s request key, so the server
    /// returns the draft it already started instead of drafting another.
    static func make(prompt: String, personaID: UUID?, timezone: String, retry: Self?, oneShot: Bool = false) throws -> Self {
        guard let prompt = wpNormalizedPrompt(prompt: prompt) else { throw WispError.invalidPrompt }
        let persona = personaID?.uuidString
        if let retry, retry.oneShot == oneShot, retry.prompt == prompt, retry.personaId?.value == persona {
            return retry
        }
        return Self(oneShot: oneShot, personaId: persona.map { .value($0) }, prompt: prompt,
                    requestKey: UUID().uuidString, timezone: timezone)
    }
}

public extension API.GoalProposal {
    var title: String { text("title") }
    var isOneShot: Bool { text("lifetime") == "bounded" }
    var policy: String {
        draftContract["notify_policy"]?.stringValue ?? draftContract["notify_policy"]?["text"]?.stringValue ?? ""
    }

    func text(_ field: String) -> String { draftContract[field]?.stringValue ?? "" }

    func values(_ field: String) -> [JSONValue] {
        guard case .array(let values) = draftContract[field] else { return [] }
        return values
    }

    /// What releasing sends: the contract as the server drafted it, minus the review-only
    /// fields, with the verifier flattened. Throws when the phone may not release it.
    func releaseBody() throws -> [String: JSONValue] {
        let standing = text("lifetime") == "standing"
        guard status == "pending", !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              draftContract["updates_goal_id"] == nil,
              standing || (isOneShot && (text("surface") == "persona_task" || text("surface") == "wisp") && values("wake_sources").isEmpty && text("budget_period") == "total"),
              !policy.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              (draftContract["max_spend_usd"]?.doubleValue ?? 0) > 0
        else { throw WispError.invalidProposal }

        var body = draftContract
        for field in ["verifier", "needs_setup", "ambiguities"] {
            body.removeValue(forKey: field)
        }
        body["proposal_id"] = .string(id)
        body["original_prompt"] = .string(text("original_prompt").isEmpty ? title : text("original_prompt"))
        for key in ["persona_id", "harness", "model", "effort"] {
            body["verifier_\(key)"] = draftContract["verifier"]?[key]
        }
        return body
    }
}

public extension API.GoalStateBundle {
    /// The newest check that finished and wasn't rewound.
    var latestCheck: API.GoalIteration? {
        iterations.last { $0.completedAt?.value != nil && $0.rewoundAt?.value == nil }
    }

    /// Whether this chat's goal already came from `proposal`, so releasing again would repeat it.
    func hasAccepted(_ proposal: API.GoalProposal) -> Bool {
        guard goal?.chatId == proposal.chatId else { return false }
        return proposals.contains {
            $0.id == proposal.id && $0.chatId == proposal.chatId && $0.status == "accepted"
        }
    }
}

public enum WispError: LocalizedError {
    case invalidPrompt, invalidProposal, draftFailed, draftPending, disconnected, decisionChanged
    case watchMessage

    public var errorDescription: String? {
        switch self {
        case .invalidPrompt: "Enter a task of 1 to 4,000 characters."
        case .invalidProposal: "This contract changed or is incomplete. Review the latest version in Vesper on desktop."
        case .draftFailed: "The server couldn’t finish this draft. Check the persona’s model or edit the task and retry."
        case .draftPending: "The draft is still pending. Retry to check its status."
        case .disconnected: "Connect to your Vesper server to update Background Tasks."
        case .decisionChanged: "This decision changed or was resolved. Refresh and review the latest request."
        case .watchMessage: "This request couldn’t be read. Open Vesper on your iPhone and try again."
        }
    }
}

public enum WispAPI {
    /// Every background task, finished ones included, so the phone can list them under Finished.
    public static let list = API.listPersonaTasks(includeFinished: true)
    public static let settings = API.getPersonaTaskSettings()

    public static func draft(_ input: API.DraftPersonaTaskBody) -> APIRequest<API.PersonaTaskDraft> {
        API.draftPersonaTask(body: input)
    }

    public static func draftStatus(_ id: String) -> APIRequest<API.PersonaTaskDraft> {
        API.getPersonaTaskDraft(id: id)
    }

    public static func chatGoal(_ chatID: String) -> APIRequest<API.GoalStateBundle> {
        API.getChatGoalState(id: chatID)
    }

    /// Releases `proposal` as drafted. The body stays the drafted contract rather than the typed
    /// `GoalRunCreateRequest`, so a contract field this client doesn't know still reaches the server.
    public static func release(_ proposal: API.GoalProposal) throws -> APIRequest<API.GoalStateBundle> {
        .post("/chats/\(APIPath.escape(proposal.chatId))/goals", template: "/chats/{id}/goals",
              body: .json(try proposal.releaseBody()), decode: .json)
    }
}
