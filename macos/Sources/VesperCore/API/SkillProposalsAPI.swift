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

    public var isFlagged: Bool { guardStatus == "flagged" }
    public var isCuratorCleanup: Bool { kind == "curator_cleanup" }
    public var isAutoMined: Bool { kind == "auto_mined" }
    public var hitsCapacity: Bool { resolvedSkillCount >= maxSkills && (replacesSkill ?? "").isEmpty }

    public var sourceBadgeLabel: String? {
        switch sourceKind {
        case "pr_gate_remediation": return "From PR gate fix"
        case "turn_rollback": return "From rollback"
        case "course_correction": return "From correction"
        case "ci_failure_resolved": return "From CI fix"
        case "manual": return "Mined from chat"
        case "curator": return "Curator"
        default:
            return isAutoMined ? "Auto-learned" : nil
        }
    }

    public var scopeDisplayLabel: String {
        switch scope {
        case "project":
            if let key = projectKey, !key.isEmpty {
                return "project · \(targetId) (\(key))"
            }
            return "project · \(targetId)"
        case "space":
            return "space"
        case "persona", "global":
            return "persona"
        case "workspace":
            return "workspace"
        default:
            return targetId.isEmpty ? scope : "\(scope) · \(targetId)"
        }
    }
}

public struct ActiveSkill: Codable, Sendable, Equatable, Identifiable {
    public let id: String
    public let workspaceId: String
    public let scope: String
    public let targetId: String
    public let name: String
    public let description: String
    public let body: String
    public let enabled: Bool
    public let sourceProposalId: String?
    public let createdAt: String
    public let updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, scope, name, description, body, enabled
        case workspaceId = "workspace_id"
        case targetId = "target_id"
        case sourceProposalId = "source_proposal_id"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }
}

public struct SkillMiningPayload: Codable, Sendable, Equatable {
    public let triggerSummary: String?
    public let failureContext: String?
    public let userCorrection: String?
    public let resolutionSummary: String?
    public let changedFiles: [String]?
    public let chatTitle: String?
    public let spaceName: String?
    public let personaName: String?

    enum CodingKeys: String, CodingKey {
        case triggerSummary = "trigger_summary"
        case failureContext = "failure_context"
        case userCorrection = "user_correction"
        case resolutionSummary = "resolution_summary"
        case changedFiles = "changed_files"
        case chatTitle = "chat_title"
        case spaceName = "space_name"
        case personaName = "persona_name"
    }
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

    public var isRunning: Bool { status == "running" }
    public var isQueued: Bool { status == "queued" }
    public var isActive: Bool { isRunning || isQueued }

    public var sourceLabel: String {
        switch sourceKind {
        case "pr_gate_remediation": return "PR gate fix"
        case "turn_rollback": return "turn rollback"
        case "course_correction": return "course correction"
        case "ci_failure_resolved": return "CI fix"
        case "manual": return "this chat"
        default: return sourceKind
        }
    }

    public var activityHeadline: String {
        if isRunning {
            return "Learning from \(sourceLabel)…"
        }
        if isQueued {
            if sourceKind == "turn_rollback" {
                return "Waiting for fix after rollback to learn…"
            }
            return "Queued to learn from \(sourceLabel)…"
        }
        if status == "proposed" {
            return "Learned skill from \(sourceLabel)"
        }
        if status == "skipped" {
            return "Reviewed \(sourceLabel) — no new skill needed"
        }
        return "Skill learning failed (\(sourceLabel))"
    }
}

public struct SkillProposalListResponse: Codable, Sendable, Equatable {
    public let proposals: [SkillProposal]
}

public struct SkillProposalResolveResponse: Codable, Sendable, Equatable {
    public let proposal: SkillProposal
}

public struct ActiveSkillListResponse: Codable, Sendable, Equatable {
    public let skills: [ActiveSkill]
}

public struct ActiveSkillDisableResponse: Codable, Sendable, Equatable {
    public let disabled: Bool
    public let id: String
}

public struct SkillMiningJobListResponse: Codable, Sendable, Equatable {
    public let jobs: [SkillMiningJob]
}

public struct SkillMiningTriggerResponse: Codable, Sendable, Equatable {
    public let job: SkillMiningJob
    public let created: Bool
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

/// Pure UI state derivation for the live skill-learning indicator in chat headers and banners.
public enum SkillLearningDisplay {
    public enum Phase: String, Sendable, Equatable {
        case learning
        case queued
        case learned
    }

    public struct HeaderPillSummary: Sendable, Equatable {
        public let phase: Phase
        public let label: String
        public let detail: String
        public let activeCount: Int
        public let pendingProposalCount: Int

        public init(phase: Phase, label: String, detail: String, activeCount: Int, pendingProposalCount: Int) {
            self.phase = phase
            self.label = label
            self.detail = detail
            self.activeCount = activeCount
            self.pendingProposalCount = pendingProposalCount
        }
    }

    /// Returns a compact header pill summary when this chat is actively learning
    /// (running or queued) or has pending skill proposals ready for approval; returns
    /// nil when idle so the header stays uncluttered.
    public static func headerPillSummary(
        jobs: [SkillMiningJob],
        pendingProposals: [SkillProposal]
    ) -> HeaderPillSummary? {
        let running = jobs.filter(\.isRunning)
        let queued = jobs.filter(\.isQueued)
        let activeCount = running.count + queued.count

        if let first = running.first {
            return HeaderPillSummary(
                phase: .learning,
                label: "Learning…",
                detail: first.activityHeadline,
                activeCount: activeCount,
                pendingProposalCount: pendingProposals.count
            )
        }
        if let first = queued.first {
            return HeaderPillSummary(
                phase: .queued,
                label: "Learning soon…",
                detail: first.activityHeadline,
                activeCount: activeCount,
                pendingProposalCount: pendingProposals.count
            )
        }
        if !pendingProposals.isEmpty {
            let n = pendingProposals.count
            let learnedAny = pendingProposals.contains(where: \.isAutoMined)
            let label = learnedAny
                ? (n == 1 ? "Learned 1 skill" : "Learned \(n) skills")
                : (n == 1 ? "1 skill proposal" : "\(n) skill proposals")
            return HeaderPillSummary(
                phase: .learned,
                label: label,
                detail: "Review and approve staged skills below",
                activeCount: 0,
                pendingProposalCount: n
            )
        }
        return nil
    }
}

public enum SkillProposalsAPI {
    public static func list(status: String = "pending") -> APIRequest<SkillProposalListResponse> {
        .get("/skill-proposals", query: APIQuery.items(("status", status)))
    }

    public static func approve(id: String) -> APIRequest<SkillProposalResolveResponse> {
        .post("/skill-proposals/\(APIPath.escape(id))/approve", template: "/skill-proposals/{id}/approve")
    }

    public static func reject(id: String, reason: String? = nil) -> APIRequest<SkillProposalResolveResponse> {
        struct Body: Encodable, Sendable {
            let reason: String
        }
        let path = "/skill-proposals/\(APIPath.escape(id))/reject"
        if let reason, !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return .post(path, template: "/skill-proposals/{id}/reject", body: .json(Body(reason: reason)))
        }
        return .post(path, template: "/skill-proposals/{id}/reject")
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

    public static func listActiveSkills(scope: String? = nil, targetId: String? = nil) -> APIRequest<ActiveSkillListResponse> {
        .get("/active-skills", query: APIQuery.items(("scope", scope), ("target_id", targetId)))
    }

    public static func deleteActiveSkill(id: String) -> APIRequest<ActiveSkillDisableResponse> {
        .delete("/active-skills/\(APIPath.escape(id))", template: "/active-skills/{id}")
    }

    public static func listMiningJobs(chatId: String? = nil, limit: Int = 10) -> APIRequest<SkillMiningJobListResponse> {
        .get("/skill-mining-jobs", query: APIQuery.items(("chat_id", chatId), ("limit", String(limit))))
    }

    public static func triggerMining(chatId: String, note: String = "") -> APIRequest<SkillMiningTriggerResponse> {
        struct Body: Encodable, Sendable {
            let chat_id: String
            let note: String
        }
        return .post("/skill-mining-jobs/trigger", body: .json(Body(chat_id: chatId, note: note)))
    }
}

extension APIClient {
    public func listSkillProposals(status: String = "pending") async throws -> [SkillProposal] {
        try await send(SkillProposalsAPI.list(status: status)).proposals
    }

    public func approveSkillProposal(id: String) async throws -> SkillProposal {
        try await send(SkillProposalsAPI.approve(id: id)).proposal
    }

    public func rejectSkillProposal(id: String, reason: String? = nil) async throws -> SkillProposal {
        try await send(SkillProposalsAPI.reject(id: id, reason: reason)).proposal
    }

    public func runSkillCuratorPass(scope: String, targetId: String, skills: [SkillCuratorSkillInput]) async throws -> [SkillProposal] {
        try await send(SkillProposalsAPI.runCuratorPass(scope: scope, targetId: targetId, skills: skills)).proposals
    }

    public func listActiveSkills(scope: String? = nil, targetId: String? = nil) async throws -> [ActiveSkill] {
        try await send(SkillProposalsAPI.listActiveSkills(scope: scope, targetId: targetId)).skills
    }

    public func deleteActiveSkill(id: String) async throws -> ActiveSkillDisableResponse {
        try await send(SkillProposalsAPI.deleteActiveSkill(id: id))
    }

    public func listSkillMiningJobs(chatId: String? = nil, limit: Int = 10) async throws -> [SkillMiningJob] {
        try await send(SkillProposalsAPI.listMiningJobs(chatId: chatId, limit: limit)).jobs
    }

    public func triggerSkillMining(chatId: String, note: String = "") async throws -> SkillMiningTriggerResponse {
        try await send(SkillProposalsAPI.triggerMining(chatId: chatId, note: note))
    }
}
