import Foundation

/// One pending PR push request surfaced across all chats in Mission Control.
public struct MissionPushRequest: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var chatId: String
    public var chatTitle: String
    public var spaceId: String?
    public var repository: String
    public var branch: String
    public var baseBranch: String?
    public var baseSha: String?
    public var headSha: String?
    public var title: String
    public var body: String
    public var draft: Bool
    public var state: API.PushRequest.State
    public var auto: Bool
    public var error: String?
    public var createdAt: String
    public var commits: [API.CodeCommit]
    public var files: [API.ChatCodeChange]
    public var persona: API.PersonaSummary?
    public var gateReport: API.PRGateReport?

    enum CodingKeys: String, CodingKey {
        case id
        case chatId = "chat_id"
        case chatTitle = "chat_title"
        case spaceId = "space_id"
        case repository, branch
        case baseBranch = "base_branch"
        case baseSha = "base_sha"
        case headSha = "head_sha"
        case title, body, draft, state, auto, error
        case createdAt = "created_at"
        case commits, files, persona
        case gateReport = "gate_report"
    }

    public init(
        id: String,
        chatId: String,
        chatTitle: String = "",
        spaceId: String? = nil,
        repository: String,
        branch: String,
        baseBranch: String? = nil,
        baseSha: String? = nil,
        headSha: String? = nil,
        title: String,
        body: String = "",
        draft: Bool = false,
        state: API.PushRequest.State = .pending,
        auto: Bool = false,
        error: String? = nil,
        createdAt: String = "",
        commits: [API.CodeCommit] = [],
        files: [API.ChatCodeChange] = [],
        persona: API.PersonaSummary? = nil,
        gateReport: API.PRGateReport? = nil
    ) {
        self.id = id
        self.chatId = chatId
        self.chatTitle = chatTitle
        self.spaceId = spaceId
        self.repository = repository
        self.branch = branch
        self.baseBranch = baseBranch
        self.baseSha = baseSha
        self.headSha = headSha
        self.title = title
        self.body = body
        self.draft = draft
        self.state = state
        self.auto = auto
        self.error = error
        self.createdAt = createdAt
        self.commits = commits
        self.files = files
        self.persona = persona
        self.gateReport = gateReport
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        chatId = try c.decode(String.self, forKey: .chatId)
        chatTitle = try c.decodeIfPresent(String.self, forKey: .chatTitle) ?? ""
        spaceId = try c.decodeIfPresent(String.self, forKey: .spaceId)
        repository = try c.decodeIfPresent(String.self, forKey: .repository) ?? ""
        branch = try c.decodeIfPresent(String.self, forKey: .branch) ?? ""
        baseBranch = try c.decodeIfPresent(String.self, forKey: .baseBranch)
        baseSha = try c.decodeIfPresent(String.self, forKey: .baseSha)
        headSha = try c.decodeIfPresent(String.self, forKey: .headSha)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        draft = try c.decodeIfPresent(Bool.self, forKey: .draft) ?? false
        state = try c.decodeIfPresent(API.PushRequest.State.self, forKey: .state) ?? .pending
        auto = try c.decodeIfPresent(Bool.self, forKey: .auto) ?? false
        error = try c.decodeIfPresent(String.self, forKey: .error)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        commits = try c.decodeIfPresent([API.CodeCommit].self, forKey: .commits) ?? []
        files = try c.decodeIfPresent([API.ChatCodeChange].self, forKey: .files) ?? []
        persona = try c.decodeIfPresent(API.PersonaSummary.self, forKey: .persona)
        gateReport = try c.decodeIfPresent(API.PRGateReport.self, forKey: .gateReport)
    }
}

public struct MissionPushRequestsResponse: Codable, Sendable, Equatable {
    public var requests: [MissionPushRequest]

    public init(requests: [MissionPushRequest] = []) {
        self.requests = requests
    }

    enum CodingKeys: String, CodingKey {
        case requests
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        requests = try c.decodeIfPresent([MissionPushRequest].self, forKey: .requests) ?? []
    }
}

public enum MissionAPI {
    public static func listPendingPushRequests() -> APIRequest<MissionPushRequestsResponse> {
        APIRequest(
            method: "GET",
            template: "/mission/push-requests",
            path: "/api/v1/mission/push-requests",
            decode: .json
        )
    }
}
