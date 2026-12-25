import Foundation
import VesperAPIRuntime

struct Wisp: Decodable, Identifiable, Sendable {
    let id: UUID
    let chatID: UUID
    let title: String
    let status: String
    let lifetime: String
    let lastSummary: String?
    let lastVerdict: String?
    let nextWakeAt: String?

    enum CodingKeys: String, CodingKey {
        case id, title, status, lifetime
        case chatID = "chat_id"
        case lastSummary = "last_summary"
        case lastVerdict = "last_verdict"
        case nextWakeAt = "next_wake_at"
    }

    var lifetimeLabel: String {
        switch lifetime {
        case "bounded": "One-shot"
        case "standing": "Standing"
        default: "Wisp"
        }
    }

    var statusLabel: String {
        switch status {
        case "waiting_wake": "Watching"
        case "running_worker": "Checking"
        case "verifying": "Verifying"
        case "countdown_next": "Preparing next check"
        case "paused_needs_you": "Needs You"
        case "paused_user": "Asleep"
        case "done": "Done"
        case "stopped": "Stopped"
        case "draft": "Draft"
        default: "Status unavailable"
        }
    }

    var isChecking: Bool { ["running_worker", "verifying", "countdown_next"].contains(status) }
    var isFinished: Bool { status == "done" || status == "stopped" }
}

struct WispDraftInput: Codable, Equatable, Sendable {
    let oneShot: Bool
    let requestKey: UUID
    let prompt: String
    let timezone: String
    let personaID: UUID?

    enum CodingKeys: String, CodingKey {
        case oneShot = "one_shot"
        case requestKey = "request_key"
        case prompt, timezone
        case personaID = "persona_id"
    }

    static func make(prompt: String, personaID: UUID?, timezone: String, retry: Self?, oneShot: Bool = false) throws -> Self {
        let prompt = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (1...4000).contains(prompt.unicodeScalars.count) else { throw WispError.invalidPrompt }
        if let retry, retry.oneShot == oneShot, retry.prompt == prompt, retry.personaID == personaID { return retry }
        return Self(oneShot: oneShot, requestKey: UUID(), prompt: prompt, timezone: timezone, personaID: personaID)
    }
}

struct WispDraft: Codable, Sendable {
    let id: UUID
    let chatID: UUID
    let status: String
    let proposalID: UUID?

    enum CodingKeys: String, CodingKey {
        case id, status
        case chatID = "chat_id"
        case proposalID = "proposal_id"
    }
}

struct WispProposal: Decodable, Equatable, Sendable {
    let id: UUID
    let chatID: UUID
    let status: String
    let contract: [String: JSONValue]

    enum CodingKeys: String, CodingKey {
        case id, status
        case chatID = "chat_id"
        case contract = "draft_contract"
    }

    var title: String { text("title") }
    var isOneShot: Bool { text("lifetime") == "bounded" }
    var policy: String { contract["notify_policy"]?.stringValue ?? contract["notify_policy"]?["text"]?.stringValue ?? "" }

    func text(_ field: String) -> String { contract[field]?.stringValue ?? "" }

    func values(_ field: String) -> [JSONValue] {
        guard case .array(let values) = contract[field] else { return [] }
        return values
    }

    func releaseBody() throws -> [String: JSONValue] {
        let standing = text("lifetime") == "standing"
        guard status == "pending", !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              contract["updates_goal_id"] == nil,
              standing || (isOneShot && text("surface") == "wisp" && values("wake_sources").isEmpty && text("budget_period") == "total"),
              !policy.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              (contract["max_spend_usd"]?.doubleValue ?? 0) > 0
        else { throw WispError.invalidProposal }

        var body = contract
        for field in ["verifier", "needs_setup", "ambiguities"] {
            body.removeValue(forKey: field)
        }
        body["proposal_id"] = .string(id.uuidString)
        body["original_prompt"] = .string(text("original_prompt").isEmpty ? title : text("original_prompt"))
        for key in ["persona_id", "harness", "model", "effort"] {
            body["verifier_\(key)"] = contract["verifier"]?[key]
        }
        return body
    }
}

enum WispError: LocalizedError {
    case invalidPrompt, invalidProposal, draftFailed, draftPending, disconnected, decisionChanged
    case watchMessage

    var errorDescription: String? {
        switch self {
        case .invalidPrompt: "Enter an errand of 1 to 4,000 characters."
        case .invalidProposal: "This contract changed or is incomplete. Review the latest version in Vesper on desktop."
        case .draftFailed: "The server couldn’t finish this draft. Check the persona’s model or edit the errand and retry."
        case .draftPending: "The draft is still pending. Retry to check its status."
        case .disconnected: "Connect to your Vesper server to update Wisps."
        case .decisionChanged: "This decision changed or was resolved. Refresh and review the latest request."
        case .watchMessage: "This request couldn’t be read. Open Vesper on your iPhone and try again."
        }
    }
}

enum WispAPI {
    struct Feed: Decodable, Sendable {
        let wisps: [Wisp]
    }

    struct Settings: Decodable, Sendable {
        let enabled: Bool
    }

    struct ChatGoal: Decodable, Sendable {
        let goal: Wisp?
        let proposals: [WispProposal]
        var iterations: [Iteration]?
        var wakeSources: [WakeSource]?

        enum CodingKeys: String, CodingKey {
            case goal, proposals, iterations
            case wakeSources = "wake_sources"
        }

        struct Iteration: Decodable, Sendable {
            let completedAt: String?
            let rewoundAt: String?
            let wakeVerdict: String?
            let verdict: Verdict?

            enum CodingKeys: String, CodingKey {
                case completedAt = "completed_at"
                case rewoundAt = "rewound_at"
                case wakeVerdict = "wake_verdict"
                case verdict
            }

            struct Verdict: Decodable, Sendable {
                let summary: String?
            }
        }

        struct WakeSource: Decodable, Sendable {
            let enabled: Bool
            let nextWakeAt: String?

            enum CodingKeys: String, CodingKey {
                case enabled
                case nextWakeAt = "next_wake_at"
            }
        }

        var latestCheck: Iteration? {
            iterations?.last { $0.completedAt != nil && $0.rewoundAt == nil }
        }

        func hasAccepted(_ proposal: WispProposal) -> Bool {
            guard goal?.chatID == proposal.chatID else { return false }
            return proposals.contains {
                $0.id == proposal.id && $0.chatID == proposal.chatID && $0.status == "accepted"
            }
        }
    }

    static let list: APIRequest<Feed> = .get("/wisps", query: [.init(name: "include_finished", value: "true")], decode: .json)
    static let settings: APIRequest<Settings> = .get("/wisps/settings", decode: .json)

    static func draft(_ input: WispDraftInput) -> APIRequest<WispDraft> {
        .post("/wisps/draft", body: .json(input), decode: .json)
    }

    static func draftStatus(_ id: UUID) -> APIRequest<WispDraft> {
        .get("/wisps/drafts/\(id.uuidString)", template: "/wisps/drafts/{id}", decode: .json)
    }

    static func chatGoal(_ chatID: UUID) -> APIRequest<ChatGoal> {
        .get("/chats/\(chatID.uuidString)/goal", template: "/chats/{id}/goal", decode: .json)
    }

    static func release(_ proposal: WispProposal) throws -> APIRequest<ChatGoal> {
        .post("/chats/\(proposal.chatID.uuidString)/goals", template: "/chats/{id}/goals",
              body: .json(try proposal.releaseBody()), decode: .json)
    }
}
