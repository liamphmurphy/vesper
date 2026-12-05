import Foundation

public struct SkillProposal: Codable, Sendable, Equatable, Identifiable {
    public let id: String
    public let workspaceId: String
    public let chatId: String?
    public let kind: String
    public let scope: String
    public let targetId: String
    public let projectKey: String?
    public let name: String
    public let description: String
    public let body: String
    public let rationale: String
    public let replacesSkill: String?
    public let guardStatus: String
    public let guardFindings: [String]
    public let resolvedSkillCount: Int
    public let maxSkills: Int
    public let status: String
    public let createdAt: String
    public let resolvedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, kind, scope, name, description, body, rationale, status
        case workspaceId = "workspace_id"
        case chatId = "chat_id"
        case targetId = "target_id"
        case projectKey = "project_key"
        case replacesSkill = "replaces_skill"
        case guardStatus = "guard_status"
        case guardFindings = "guard_findings"
        case resolvedSkillCount = "resolved_skill_count"
        case maxSkills = "max_skills"
        case createdAt = "created_at"
        case resolvedAt = "resolved_at"
    }

    public var isFlagged: Bool { guardStatus == "flagged" }
    public var isCuratorCleanup: Bool { kind == "curator_cleanup" }
    public var hitsCapacity: Bool { resolvedSkillCount >= maxSkills && (replacesSkill ?? "").isEmpty }
}

public struct SkillProposalListResponse: Codable, Sendable, Equatable {
    public let proposals: [SkillProposal]
}

public struct SkillProposalResolveResponse: Codable, Sendable, Equatable {
    public let proposal: SkillProposal
}

public struct SkillCuratorSkillInput: Codable, Sendable, Equatable {
    public let name: String
    public let description: String
    public let body: String

    public init(name: String, description: String, body: String) {
        self.name = name
        self.description = description
        self.body = body
    }
}

public enum SkillProposalsAPI {
    public static func list(status: String = "pending") -> APIRequest<SkillProposalListResponse> {
        .get("/skill-proposals", query: APIQuery.items(("status", status)))
    }

    public static func approve(id: String) -> APIRequest<SkillProposalResolveResponse> {
        .post("/skill-proposals/\(APIPath.escape(id))/approve", template: "/skill-proposals/{id}/approve")
    }

    public static func reject(id: String) -> APIRequest<SkillProposalResolveResponse> {
        .post("/skill-proposals/\(APIPath.escape(id))/reject", template: "/skill-proposals/{id}/reject")
    }

    public static func runCuratorPass(scope: String, targetId: String, skills: [SkillCuratorSkillInput]) -> APIRequest<SkillProposalListResponse> {
        struct Body: Encodable, Sendable {
            let scope: String
            let target_id: String
            let skills: [SkillCuratorSkillInput]
        }
        return .post(
            "/skill-proposals/curator-pass",
            body: .json(Body(scope: scope, target_id: targetId, skills: skills))
        )
    }
}

extension APIClient {
    public func listSkillProposals(status: String = "pending") async throws -> [SkillProposal] {
        try await send(SkillProposalsAPI.list(status: status)).proposals
    }

    public func approveSkillProposal(id: String) async throws -> SkillProposal {
        try await send(SkillProposalsAPI.approve(id: id)).proposal
    }

    public func rejectSkillProposal(id: String) async throws -> SkillProposal {
        try await send(SkillProposalsAPI.reject(id: id)).proposal
    }

    public func runSkillCuratorPass(scope: String, targetId: String, skills: [SkillCuratorSkillInput]) async throws -> [SkillProposal] {
        try await send(SkillProposalsAPI.runCuratorPass(scope: scope, targetId: targetId, skills: skills)).proposals
    }
}
