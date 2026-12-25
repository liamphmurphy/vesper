import Foundation
import VesperClient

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
    public let sourceKind: String?
    public let evidenceSummary: String?
    public let modelUsed: String?
    public let rejectReason: String?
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
        case sourceKind = "source_kind"
        case evidenceSummary = "evidence_summary"
        case modelUsed = "model_used"
        case rejectReason = "reject_reason"
        case createdAt = "created_at"
        case resolvedAt = "resolved_at"
    }

    private var displayInfo: PeSkillProposalDisplay {
        peSkillProposalDisplay(
            input: PeSkillProposalDisplayInput(
                kind: kind,
                scope: scope,
                targetId: targetId,
                projectKey: projectKey,
                replacesSkill: replacesSkill,
                guardStatus: guardStatus,
                resolvedSkillCount: Int64(resolvedSkillCount),
                maxSkills: Int64(maxSkills),
                sourceKind: sourceKind
            )
        )
    }

    public var isFlagged: Bool { displayInfo.isFlagged }
    public var isCuratorCleanup: Bool { displayInfo.isCuratorCleanup }
    public var isAutoMined: Bool { displayInfo.isAutoMined }
    public var hitsCapacity: Bool { displayInfo.hitsCapacity }
    public var sourceBadgeLabel: String? { displayInfo.sourceBadgeLabel }
    public var scopeDisplayLabel: String { displayInfo.scopeDisplayLabel }
}

public struct SkillMiningJob: Codable, Sendable, Equatable, Identifiable {
    public let id: String
    public let workspaceId: String
    public let chatId: String?
    public let runId: String?
    public let turnId: String?
    public let personaId: String?
    public let spaceId: String?
    public let harness: String?
    public let model: String?
    public let localOnly: Bool?
    public let sourceKind: String
    public let sourceEventId: String
    public let status: String
    public let skipReason: String?
    public let proposalId: String?
    public let payload: SkillMiningPayload?
    public let runAfter: String
    public let attempts: Int
    public let lastError: String?
    public let createdAt: String
    public let startedAt: String?
    public let finishedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, harness, model, status, payload, attempts
        case workspaceId = "workspace_id"
        case chatId = "chat_id"
        case runId = "run_id"
        case turnId = "turn_id"
        case personaId = "persona_id"
        case spaceId = "space_id"
        case localOnly = "local_only"
        case sourceKind = "source_kind"
        case sourceEventId = "source_event_id"
        case skipReason = "skip_reason"
        case proposalId = "proposal_id"
        case runAfter = "run_after"
        case lastError = "last_error"
        case createdAt = "created_at"
        case startedAt = "started_at"
        case finishedAt = "finished_at"
    }

    private var displayInfo: PeSkillMiningJobDisplay {
        peSkillMiningJobDisplay(
            input: PeSkillMiningJobDisplayInput(status: status, sourceKind: sourceKind)
        )
    }

    public var isRunning: Bool { displayInfo.isRunning }
    public var isQueued: Bool { displayInfo.isQueued }
    public var isActive: Bool { displayInfo.isActive }
    public var sourceLabel: String { displayInfo.sourceLabel }
    public var activityHeadline: String { displayInfo.activityHeadline }
}

public struct SkillProposalListResponse: Codable, Sendable, Equatable {
    public let proposals: [SkillProposal]
}

public enum SkillProposalsAPI {
    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peSkillRoutePath(route: route, id: id) ?? fallback
    }

    public static func list(status: String = "pending") -> APIRequest<SkillProposalListResponse> {
        .get(routePath("proposals", fallback: "/skill-proposals"), query: APIQuery.items(("status", status)))
    }
}
