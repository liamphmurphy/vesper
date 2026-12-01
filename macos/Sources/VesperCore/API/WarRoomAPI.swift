import Foundation

// MARK: - Models

/// Snapshot of a persona participating in a War Room deliberation (`server/internal/warroom/types.go`).
public struct WarRoomPersonaProfile: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var color: String
    public var role: String
    public var instructions: String
    public var model: String
    public var ephemeral: Bool

    enum CodingKeys: String, CodingKey {
        case id, name, color, role, instructions, model, ephemeral
    }

    public init(
        id: String,
        name: String,
        color: String = "",
        role: String = "",
        instructions: String = "",
        model: String = "",
        ephemeral: Bool = false
    ) {
        self.id = id
        self.name = name
        self.color = color
        self.role = role
        self.instructions = instructions
        self.model = model
        self.ephemeral = ephemeral
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        color = try c.decodeIfPresent(String.self, forKey: .color) ?? ""
        role = try c.decodeIfPresent(String.self, forKey: .role) ?? ""
        instructions = try c.decodeIfPresent(String.self, forKey: .instructions) ?? ""
        model = try c.decodeIfPresent(String.self, forKey: .model) ?? ""
        ephemeral = try c.decodeIfPresent(Bool.self, forKey: .ephemeral) ?? false
    }
}

/// Input payload for a session-scoped temporary persona created just for one War Room.
public struct WarRoomEphemeralPersonaInput: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var role: String
    public var instructions: String
    public var color: String
    public var model: String

    enum CodingKeys: String, CodingKey {
        case id, name, role, instructions, color, model
    }

    public init(
        id: String = UUID().uuidString.lowercased(),
        name: String,
        role: String = "",
        instructions: String = "",
        color: String = "",
        model: String = ""
    ) {
        self.id = id
        self.name = name
        self.role = role
        self.instructions = instructions
        self.color = color
        self.model = model
    }

    public init(from profile: WarRoomPersonaProfile) {
        self.id = profile.id.isEmpty ? UUID().uuidString.lowercased() : profile.id
        self.name = profile.name
        self.role = profile.role
        self.instructions = profile.instructions
        self.color = profile.color
        self.model = profile.model
    }
}

public struct SuggestWarRoomPanelRequest: Codable, Sendable, Equatable {
    public var title: String
    public var prompt: String
    public var contextSummary: String?
    public var count: Int?
    public var preset: String?
    public var model: String?

    enum CodingKeys: String, CodingKey {
        case title, prompt
        case contextSummary = "context_summary"
        case count, preset, model
    }

    public init(
        title: String,
        prompt: String,
        contextSummary: String? = nil,
        count: Int? = 4,
        preset: String? = nil,
        model: String? = nil
    ) {
        self.title = title
        self.prompt = prompt
        self.contextSummary = contextSummary
        self.count = count
        self.preset = preset
        self.model = model
    }
}

public struct SuggestWarRoomPanelResponse: Codable, Sendable, Equatable {
    public var personas: [WarRoomPersonaProfile]
    public var source: String

    enum CodingKeys: String, CodingKey { case personas, source }

    public init(personas: [WarRoomPersonaProfile] = [], source: String = "heuristic") {
        self.personas = personas
        self.source = source
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        personas = try c.decodeIfPresent([WarRoomPersonaProfile].self, forKey: .personas) ?? []
        source = try c.decodeIfPresent(String.self, forKey: .source) ?? "heuristic"
    }
}

/// One candidate option compared in the Phase 3 synthesis trade-off matrix.
public struct WarRoomTradeoffRow: Codable, Sendable, Equatable, Hashable {
    public var option: String
    public var upside: String
    public var downside: String
    public var reversible: Bool
    public var timeToSignal: String

    enum CodingKeys: String, CodingKey {
        case option, upside, downside, reversible
        case timeToSignal = "time_to_signal"
    }

    public init(
        option: String,
        upside: String = "",
        downside: String = "",
        reversible: Bool = false,
        timeToSignal: String = ""
    ) {
        self.option = option
        self.upside = upside
        self.downside = downside
        self.reversible = reversible
        self.timeToSignal = timeToSignal
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        option = try c.decodeIfPresent(String.self, forKey: .option) ?? ""
        upside = try c.decodeIfPresent(String.self, forKey: .upside) ?? ""
        downside = try c.decodeIfPresent(String.self, forKey: .downside) ?? ""
        reversible = try c.decodeIfPresent(Bool.self, forKey: .reversible) ?? false
        timeToSignal = try c.decodeIfPresent(String.self, forKey: .timeToSignal) ?? ""
    }
}

/// Minority or critical objection recorded in the Phase 3 Dissent Register.
public struct WarRoomDissentItem: Codable, Sendable, Equatable, Hashable {
    public var personaId: String?
    public var personaName: String
    public var personaColor: String
    public var stance: String
    public var confidencePct: Int
    public var objection: String
    public var keyRisk: String

    enum CodingKeys: String, CodingKey {
        case personaId = "persona_id"
        case personaName = "persona_name"
        case personaColor = "persona_color"
        case stance
        case confidencePct = "confidence_pct"
        case objection
        case keyRisk = "key_risk"
    }

    public init(
        personaId: String? = nil,
        personaName: String,
        personaColor: String = "",
        stance: String = "",
        confidencePct: Int = 50,
        objection: String = "",
        keyRisk: String = ""
    ) {
        self.personaId = personaId
        self.personaName = personaName
        self.personaColor = personaColor
        self.stance = stance
        self.confidencePct = confidencePct
        self.objection = objection
        self.keyRisk = keyRisk
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        personaName = try c.decodeIfPresent(String.self, forKey: .personaName) ?? ""
        personaColor = try c.decodeIfPresent(String.self, forKey: .personaColor) ?? ""
        stance = try c.decodeIfPresent(String.self, forKey: .stance) ?? ""
        confidencePct = try c.decodeIfPresent(Int.self, forKey: .confidencePct) ?? 0
        objection = try c.decodeIfPresent(String.self, forKey: .objection) ?? ""
        keyRisk = try c.decodeIfPresent(String.self, forKey: .keyRisk) ?? ""
    }
}

/// Structured Phase 3 synthesis stored on a War Room session.
public struct WarRoomSynthesis: Codable, Sendable, Equatable, Hashable {
    public var recommendedBet: String
    public var recommendedConfidencePct: Int
    public var consensusPoints: [String]
    public var tradeoffMatrix: [WarRoomTradeoffRow]
    public var dissentRegister: [WarRoomDissentItem]
    public var suggestedKillCriteria: [String]
    public var summaryMarkdown: String

    enum CodingKeys: String, CodingKey {
        case recommendedBet = "recommended_bet"
        case recommendedConfidencePct = "recommended_confidence_pct"
        case consensusPoints = "consensus_points"
        case tradeoffMatrix = "tradeoff_matrix"
        case dissentRegister = "dissent_register"
        case suggestedKillCriteria = "suggested_kill_criteria"
        case summaryMarkdown = "summary_markdown"
    }

    public init(
        recommendedBet: String = "",
        recommendedConfidencePct: Int = 70,
        consensusPoints: [String] = [],
        tradeoffMatrix: [WarRoomTradeoffRow] = [],
        dissentRegister: [WarRoomDissentItem] = [],
        suggestedKillCriteria: [String] = [],
        summaryMarkdown: String = ""
    ) {
        self.recommendedBet = recommendedBet
        self.recommendedConfidencePct = recommendedConfidencePct
        self.consensusPoints = consensusPoints
        self.tradeoffMatrix = tradeoffMatrix
        self.dissentRegister = dissentRegister
        self.suggestedKillCriteria = suggestedKillCriteria
        self.summaryMarkdown = summaryMarkdown
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recommendedBet = try c.decodeIfPresent(String.self, forKey: .recommendedBet) ?? ""
        recommendedConfidencePct = try c.decodeIfPresent(Int.self, forKey: .recommendedConfidencePct) ?? 0
        consensusPoints = try c.decodeIfPresent([String].self, forKey: .consensusPoints) ?? []
        tradeoffMatrix = try c.decodeIfPresent([WarRoomTradeoffRow].self, forKey: .tradeoffMatrix) ?? []
        dissentRegister = try c.decodeIfPresent([WarRoomDissentItem].self, forKey: .dissentRegister) ?? []
        suggestedKillCriteria = try c.decodeIfPresent([String].self, forKey: .suggestedKillCriteria) ?? []
        summaryMarkdown = try c.decodeIfPresent(String.self, forKey: .summaryMarkdown) ?? ""
    }
}

/// One War Room deliberation session.
public struct WarRoomSession: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var spaceId: String?
    public var title: String
    public var prompt: String
    public var contextSummary: String
    public var linkedPaths: [String]
    public var repoUrl: String
    public var status: String
    public var defaultModel: String
    public var personaModels: [String: String]
    public var personaIds: [String]
    public var personas: [WarRoomPersonaProfile]
    public var synthesis: WarRoomSynthesis?
    public var errorMessage: String
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case spaceId = "space_id"
        case title, prompt
        case contextSummary = "context_summary"
        case linkedPaths = "linked_paths"
        case repoUrl = "repo_url"
        case status
        case defaultModel = "default_model"
        case personaModels = "persona_models"
        case personaIds = "persona_ids"
        case personas, synthesis
        case errorMessage = "error_message"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        spaceId: String? = nil,
        title: String,
        prompt: String = "",
        contextSummary: String = "",
        linkedPaths: [String] = [],
        repoUrl: String = "",
        status: String = "draft",
        defaultModel: String = "",
        personaModels: [String: String] = [:],
        personaIds: [String] = [],
        personas: [WarRoomPersonaProfile] = [],
        synthesis: WarRoomSynthesis? = nil,
        errorMessage: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.spaceId = spaceId
        self.title = title
        self.prompt = prompt
        self.contextSummary = contextSummary
        self.linkedPaths = linkedPaths
        self.repoUrl = repoUrl
        self.status = status
        self.defaultModel = defaultModel
        self.personaModels = personaModels
        self.personaIds = personaIds
        self.personas = personas
        self.synthesis = synthesis
        self.errorMessage = errorMessage
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        spaceId = try c.decodeIfPresent(String.self, forKey: .spaceId)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        prompt = try c.decodeIfPresent(String.self, forKey: .prompt) ?? ""
        contextSummary = try c.decodeIfPresent(String.self, forKey: .contextSummary) ?? ""
        linkedPaths = try c.decodeIfPresent([String].self, forKey: .linkedPaths) ?? []
        repoUrl = try c.decodeIfPresent(String.self, forKey: .repoUrl) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "draft"
        defaultModel = try c.decodeIfPresent(String.self, forKey: .defaultModel) ?? ""
        personaModels = try c.decodeIfPresent([String: String].self, forKey: .personaModels) ?? [:]
        personaIds = try c.decodeIfPresent([String].self, forKey: .personaIds) ?? []
        personas = try c.decodeIfPresent([WarRoomPersonaProfile].self, forKey: .personas) ?? []
        synthesis = try c.decodeIfPresent(WarRoomSynthesis.self, forKey: .synthesis)
        errorMessage = try c.decodeIfPresent(String.self, forKey: .errorMessage) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// One blind position paper (`phase == "blind"`) or red-team critique (`phase == "red_team"`).
public struct WarRoomEntry: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var sessionId: String
    public var workspaceId: String
    public var personaId: String?
    public var personaName: String
    public var personaColor: String
    public var personaRole: String
    public var phase: String
    public var targetEntryId: String?
    public var targetPersona: String
    public var stance: String
    public var confidencePct: Int
    public var summary: String
    public var bodyMarkdown: String
    public var assumptions: [String]
    public var risks: [String]
    public var modelUsed: String
    public var latencyMs: Int
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id
        case sessionId = "session_id"
        case workspaceId = "workspace_id"
        case personaId = "persona_id"
        case personaName = "persona_name"
        case personaColor = "persona_color"
        case personaRole = "persona_role"
        case phase
        case targetEntryId = "target_entry_id"
        case targetPersona = "target_persona"
        case stance
        case confidencePct = "confidence_pct"
        case summary
        case bodyMarkdown = "body_markdown"
        case assumptions, risks
        case modelUsed = "model_used"
        case latencyMs = "latency_ms"
        case createdAt = "created_at"
    }

    public init(
        id: String,
        sessionId: String = "",
        workspaceId: String = "",
        personaId: String? = nil,
        personaName: String,
        personaColor: String = "",
        personaRole: String = "",
        phase: String = "blind",
        targetEntryId: String? = nil,
        targetPersona: String = "",
        stance: String = "",
        confidencePct: Int = 50,
        summary: String = "",
        bodyMarkdown: String = "",
        assumptions: [String] = [],
        risks: [String] = [],
        modelUsed: String = "",
        latencyMs: Int = 0,
        createdAt: String = ""
    ) {
        self.id = id
        self.sessionId = sessionId
        self.workspaceId = workspaceId
        self.personaId = personaId
        self.personaName = personaName
        self.personaColor = personaColor
        self.personaRole = personaRole
        self.phase = phase
        self.targetEntryId = targetEntryId
        self.targetPersona = targetPersona
        self.stance = stance
        self.confidencePct = confidencePct
        self.summary = summary
        self.bodyMarkdown = bodyMarkdown
        self.assumptions = assumptions
        self.risks = risks
        self.modelUsed = modelUsed
        self.latencyMs = latencyMs
        self.createdAt = createdAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        sessionId = try c.decodeIfPresent(String.self, forKey: .sessionId) ?? ""
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        personaName = try c.decodeIfPresent(String.self, forKey: .personaName) ?? ""
        personaColor = try c.decodeIfPresent(String.self, forKey: .personaColor) ?? ""
        personaRole = try c.decodeIfPresent(String.self, forKey: .personaRole) ?? ""
        phase = try c.decodeIfPresent(String.self, forKey: .phase) ?? "blind"
        targetEntryId = try c.decodeIfPresent(String.self, forKey: .targetEntryId)
        targetPersona = try c.decodeIfPresent(String.self, forKey: .targetPersona) ?? ""
        stance = try c.decodeIfPresent(String.self, forKey: .stance) ?? ""
        confidencePct = try c.decodeIfPresent(Int.self, forKey: .confidencePct) ?? 0
        summary = try c.decodeIfPresent(String.self, forKey: .summary) ?? ""
        bodyMarkdown = try c.decodeIfPresent(String.self, forKey: .bodyMarkdown) ?? ""
        assumptions = try c.decodeIfPresent([String].self, forKey: .assumptions) ?? []
        risks = try c.decodeIfPresent([String].self, forKey: .risks) ?? []
        modelUsed = try c.decodeIfPresent(String.self, forKey: .modelUsed) ?? ""
        latencyMs = try c.decodeIfPresent(Int.self, forKey: .latencyMs) ?? 0
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    }
}

/// An alternative option considered and not chosen when committing a decision.
public struct WarRoomDecisionAlternative: Codable, Sendable, Equatable, Hashable {
    public var option: String
    public var reason: String

    enum CodingKeys: String, CodingKey {
        case option, reason
    }

    public init(option: String, reason: String = "") {
        self.option = option
        self.reason = reason
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        option = try c.decodeIfPresent(String.self, forKey: .option) ?? ""
        reason = try c.decodeIfPresent(String.self, forKey: .reason) ?? ""
    }
}

/// One calibrated decision in the Calibrated Decision Ledger.
public struct WarRoomDecisionEntry: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var warRoomSessionId: String?
    public var spaceId: String?
    public var title: String
    public var decisionSummary: String
    public var chosenOption: String
    public var alternatives: [WarRoomDecisionAlternative]
    public var confidencePct: Int
    public var killCriteria: String
    public var dissentSummary: String
    public var knowledgeArtifactId: String?
    public var knowledgePath: String
    public var reminderId: String?
    public var reviewIntervalDays: Int
    public var reviewDueAt: String
    public var status: String
    public var outcome: String
    public var outcomeScore: Double?
    public var outcomeNotes: String
    public var prescientPersonaIds: [String]
    public var reviewedAt: String?
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case warRoomSessionId = "war_room_session_id"
        case spaceId = "space_id"
        case title
        case decisionSummary = "decision_summary"
        case chosenOption = "chosen_option"
        case alternatives
        case confidencePct = "confidence_pct"
        case killCriteria = "kill_criteria"
        case dissentSummary = "dissent_summary"
        case knowledgeArtifactId = "knowledge_artifact_id"
        case knowledgePath = "knowledge_path"
        case reminderId = "reminder_id"
        case reviewIntervalDays = "review_interval_days"
        case reviewDueAt = "review_due_at"
        case status, outcome
        case outcomeScore = "outcome_score"
        case outcomeNotes = "outcome_notes"
        case prescientPersonaIds = "prescient_persona_ids"
        case reviewedAt = "reviewed_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        warRoomSessionId: String? = nil,
        spaceId: String? = nil,
        title: String,
        decisionSummary: String = "",
        chosenOption: String = "",
        alternatives: [WarRoomDecisionAlternative] = [],
        confidencePct: Int = 75,
        killCriteria: String = "",
        dissentSummary: String = "",
        knowledgeArtifactId: String? = nil,
        knowledgePath: String = "",
        reminderId: String? = nil,
        reviewIntervalDays: Int = 90,
        reviewDueAt: String = "",
        status: String = "open",
        outcome: String = "",
        outcomeScore: Double? = nil,
        outcomeNotes: String = "",
        prescientPersonaIds: [String] = [],
        reviewedAt: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.warRoomSessionId = warRoomSessionId
        self.spaceId = spaceId
        self.title = title
        self.decisionSummary = decisionSummary
        self.chosenOption = chosenOption
        self.alternatives = alternatives
        self.confidencePct = confidencePct
        self.killCriteria = killCriteria
        self.dissentSummary = dissentSummary
        self.knowledgeArtifactId = knowledgeArtifactId
        self.knowledgePath = knowledgePath
        self.reminderId = reminderId
        self.reviewIntervalDays = reviewIntervalDays
        self.reviewDueAt = reviewDueAt
        self.status = status
        self.outcome = outcome
        self.outcomeScore = outcomeScore
        self.outcomeNotes = outcomeNotes
        self.prescientPersonaIds = prescientPersonaIds
        self.reviewedAt = reviewedAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        warRoomSessionId = try c.decodeIfPresent(String.self, forKey: .warRoomSessionId)
        spaceId = try c.decodeIfPresent(String.self, forKey: .spaceId)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        decisionSummary = try c.decodeIfPresent(String.self, forKey: .decisionSummary) ?? ""
        chosenOption = try c.decodeIfPresent(String.self, forKey: .chosenOption) ?? ""
        alternatives = try c.decodeIfPresent([WarRoomDecisionAlternative].self, forKey: .alternatives) ?? []
        confidencePct = try c.decodeIfPresent(Int.self, forKey: .confidencePct) ?? 0
        killCriteria = try c.decodeIfPresent(String.self, forKey: .killCriteria) ?? ""
        dissentSummary = try c.decodeIfPresent(String.self, forKey: .dissentSummary) ?? ""
        knowledgeArtifactId = try c.decodeIfPresent(String.self, forKey: .knowledgeArtifactId)
        knowledgePath = try c.decodeIfPresent(String.self, forKey: .knowledgePath) ?? ""
        reminderId = try c.decodeIfPresent(String.self, forKey: .reminderId)
        reviewIntervalDays = try c.decodeIfPresent(Int.self, forKey: .reviewIntervalDays) ?? 90
        reviewDueAt = try c.decodeIfPresent(String.self, forKey: .reviewDueAt) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "open"
        outcome = try c.decodeIfPresent(String.self, forKey: .outcome) ?? ""
        outcomeScore = try c.decodeIfPresent(Double.self, forKey: .outcomeScore)
        outcomeNotes = try c.decodeIfPresent(String.self, forKey: .outcomeNotes) ?? ""
        prescientPersonaIds = try c.decodeIfPresent([String].self, forKey: .prescientPersonaIds) ?? []
        reviewedAt = try c.decodeIfPresent(String.self, forKey: .reviewedAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// Full War Room session bundle with personas, blind papers, red-team critiques, and linked decisions.
public struct WarRoomSessionDetail: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { session.id }
    public var session: WarRoomSession
    public var personas: [WarRoomPersonaProfile]
    public var blindEntries: [WarRoomEntry]
    public var redTeamEntries: [WarRoomEntry]
    public var linkedDecisions: [WarRoomDecisionEntry]

    enum CodingKeys: String, CodingKey {
        case session, personas
        case blindEntries = "blind_entries"
        case redTeamEntries = "red_team_entries"
        case linkedDecisions = "linked_decisions"
    }

    public init(
        session: WarRoomSession,
        personas: [WarRoomPersonaProfile] = [],
        blindEntries: [WarRoomEntry] = [],
        redTeamEntries: [WarRoomEntry] = [],
        linkedDecisions: [WarRoomDecisionEntry] = []
    ) {
        self.session = session
        self.personas = personas
        self.blindEntries = blindEntries
        self.redTeamEntries = redTeamEntries
        self.linkedDecisions = linkedDecisions
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        session = try c.decode(WarRoomSession.self, forKey: .session)
        personas = try c.decodeIfPresent([WarRoomPersonaProfile].self, forKey: .personas) ?? []
        blindEntries = try c.decodeIfPresent([WarRoomEntry].self, forKey: .blindEntries) ?? []
        redTeamEntries = try c.decodeIfPresent([WarRoomEntry].self, forKey: .redTeamEntries) ?? []
        linkedDecisions = try c.decodeIfPresent([WarRoomDecisionEntry].self, forKey: .linkedDecisions) ?? []
    }
}

/// Reviewed decision aggregation for one stated confidence band (e.g. `50–59%` .. `90–99%`).
public struct WarRoomCalibrationBucket: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(minPct)-\(maxPct)-\(label)" }
    public var label: String
    public var minPct: Int
    public var maxPct: Int
    public var count: Int
    public var avgConfidencePct: Double
    public var actualSuccessPct: Double

    enum CodingKeys: String, CodingKey {
        case label
        case minPct = "min_pct"
        case maxPct = "max_pct"
        case count
        case avgConfidencePct = "avg_confidence_pct"
        case actualSuccessPct = "actual_success_pct"
    }

    public init(
        label: String,
        minPct: Int,
        maxPct: Int,
        count: Int = 0,
        avgConfidencePct: Double = 0,
        actualSuccessPct: Double = 0
    ) {
        self.label = label
        self.minPct = minPct
        self.maxPct = maxPct
        self.count = count
        self.avgConfidencePct = avgConfidencePct
        self.actualSuccessPct = actualSuccessPct
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        minPct = try c.decodeIfPresent(Int.self, forKey: .minPct) ?? 0
        maxPct = try c.decodeIfPresent(Int.self, forKey: .maxPct) ?? 0
        count = try c.decodeIfPresent(Int.self, forKey: .count) ?? 0
        avgConfidencePct = try c.decodeIfPresent(Double.self, forKey: .avgConfidencePct) ?? 0
        actualSuccessPct = try c.decodeIfPresent(Double.self, forKey: .actualSuccessPct) ?? 0
    }
}

/// Tracks how often a persona was credited as prescient across reviewed decisions.
public struct WarRoomPersonaPrescienceStat: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { personaId }
    public var personaId: String
    public var personaName: String
    public var personaColor: String
    public var prescientCount: Int
    public var participatedCount: Int
    public var prescienceRate: Double

    enum CodingKeys: String, CodingKey {
        case personaId = "persona_id"
        case personaName = "persona_name"
        case personaColor = "persona_color"
        case prescientCount = "prescient_count"
        case participatedCount = "participated_count"
        case prescienceRate = "prescience_rate"
    }

    public init(
        personaId: String,
        personaName: String,
        personaColor: String = "",
        prescientCount: Int = 0,
        participatedCount: Int = 0,
        prescienceRate: Double = 0
    ) {
        self.personaId = personaId
        self.personaName = personaName
        self.personaColor = personaColor
        self.prescientCount = prescientCount
        self.participatedCount = participatedCount
        self.prescienceRate = prescienceRate
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId) ?? ""
        personaName = try c.decodeIfPresent(String.self, forKey: .personaName) ?? ""
        personaColor = try c.decodeIfPresent(String.self, forKey: .personaColor) ?? ""
        prescientCount = try c.decodeIfPresent(Int.self, forKey: .prescientCount) ?? 0
        participatedCount = try c.decodeIfPresent(Int.self, forKey: .participatedCount) ?? 0
        prescienceRate = try c.decodeIfPresent(Double.self, forKey: .prescienceRate) ?? 0
    }
}

/// Aggregate Brier calibration score, confidence buckets, and persona prescience leaderboard.
public struct WarRoomCalibrationStats: Codable, Sendable, Equatable, Hashable {
    public var totalDecisions: Int
    public var reviewedCount: Int
    public var dueCount: Int
    public var openCount: Int
    public var avgConfidencePct: Double
    public var avgOutcomeRate: Double
    public var brierScore: Double?
    public var calibrationGrade: String
    public var buckets: [WarRoomCalibrationBucket]
    public var personaPrescience: [WarRoomPersonaPrescienceStat]

    enum CodingKeys: String, CodingKey {
        case totalDecisions = "total_decisions"
        case reviewedCount = "reviewed_count"
        case dueCount = "due_count"
        case openCount = "open_count"
        case avgConfidencePct = "avg_confidence_pct"
        case avgOutcomeRate = "avg_outcome_rate"
        case brierScore = "brier_score"
        case calibrationGrade = "calibration_grade"
        case buckets
        case personaPrescience = "persona_prescience"
    }

    public init(
        totalDecisions: Int = 0,
        reviewedCount: Int = 0,
        dueCount: Int = 0,
        openCount: Int = 0,
        avgConfidencePct: Double = 0,
        avgOutcomeRate: Double = 0,
        brierScore: Double? = nil,
        calibrationGrade: String = "",
        buckets: [WarRoomCalibrationBucket] = [],
        personaPrescience: [WarRoomPersonaPrescienceStat] = []
    ) {
        self.totalDecisions = totalDecisions
        self.reviewedCount = reviewedCount
        self.dueCount = dueCount
        self.openCount = openCount
        self.avgConfidencePct = avgConfidencePct
        self.avgOutcomeRate = avgOutcomeRate
        self.brierScore = brierScore
        self.calibrationGrade = calibrationGrade
        self.buckets = buckets
        self.personaPrescience = personaPrescience
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        totalDecisions = try c.decodeIfPresent(Int.self, forKey: .totalDecisions) ?? 0
        reviewedCount = try c.decodeIfPresent(Int.self, forKey: .reviewedCount) ?? 0
        dueCount = try c.decodeIfPresent(Int.self, forKey: .dueCount) ?? 0
        openCount = try c.decodeIfPresent(Int.self, forKey: .openCount) ?? 0
        avgConfidencePct = try c.decodeIfPresent(Double.self, forKey: .avgConfidencePct) ?? 0
        avgOutcomeRate = try c.decodeIfPresent(Double.self, forKey: .avgOutcomeRate) ?? 0
        brierScore = try c.decodeIfPresent(Double.self, forKey: .brierScore)
        calibrationGrade = try c.decodeIfPresent(String.self, forKey: .calibrationGrade) ?? ""
        buckets = try c.decodeIfPresent([WarRoomCalibrationBucket].self, forKey: .buckets) ?? []
        personaPrescience = try c.decodeIfPresent([WarRoomPersonaPrescienceStat].self, forKey: .personaPrescience) ?? []
    }
}

// MARK: - Envelope & Request Bodies

public struct WarRoomSessionListResponse: Codable, Sendable, Equatable {
    public var sessions: [WarRoomSession]

    enum CodingKeys: String, CodingKey { case sessions }

    public init(sessions: [WarRoomSession] = []) {
        self.sessions = sessions
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sessions = try c.decodeIfPresent([WarRoomSession].self, forKey: .sessions) ?? []
    }
}

public struct WarRoomDecisionListResponse: Codable, Sendable, Equatable {
    public var decisions: [WarRoomDecisionEntry]

    enum CodingKeys: String, CodingKey { case decisions }

    public init(decisions: [WarRoomDecisionEntry] = []) {
        self.decisions = decisions
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        decisions = try c.decodeIfPresent([WarRoomDecisionEntry].self, forKey: .decisions) ?? []
    }
}

public struct CreateWarRoomSessionRequest: Codable, Sendable, Equatable {
    public var spaceId: String?
    public var title: String
    public var prompt: String
    public var contextSummary: String?
    public var linkedPaths: [String]?
    public var repoUrl: String?
    public var defaultModel: String?
    public var personaModels: [String: String]?
    public var personaIds: [String]
    public var ephemeralPersonas: [WarRoomEphemeralPersonaInput]?
    public var autoRun: Bool?

    enum CodingKeys: String, CodingKey {
        case spaceId = "space_id"
        case title, prompt
        case contextSummary = "context_summary"
        case linkedPaths = "linked_paths"
        case repoUrl = "repo_url"
        case defaultModel = "default_model"
        case personaModels = "persona_models"
        case personaIds = "persona_ids"
        case ephemeralPersonas = "ephemeral_personas"
        case autoRun = "auto_run"
    }

    public init(
        spaceId: String? = nil,
        title: String,
        prompt: String,
        contextSummary: String? = nil,
        linkedPaths: [String]? = nil,
        repoUrl: String? = nil,
        defaultModel: String? = nil,
        personaModels: [String: String]? = nil,
        personaIds: [String] = [],
        ephemeralPersonas: [WarRoomEphemeralPersonaInput]? = nil,
        autoRun: Bool? = true
    ) {
        self.spaceId = spaceId
        self.title = title
        self.prompt = prompt
        self.contextSummary = contextSummary
        self.linkedPaths = linkedPaths
        self.repoUrl = repoUrl
        self.defaultModel = defaultModel
        self.personaModels = personaModels
        self.personaIds = personaIds
        self.ephemeralPersonas = ephemeralPersonas
        self.autoRun = autoRun
    }
}

public struct RunWarRoomDeliberationRequest: Codable, Sendable, Equatable {
    public var phase: String?

    enum CodingKeys: String, CodingKey { case phase }

    public init(phase: String? = nil) {
        self.phase = phase
    }
}

public struct CommitWarRoomDecisionRequest: Codable, Sendable, Equatable {
    public var spaceId: String?
    public var warRoomSessionId: String?
    public var title: String
    public var decisionSummary: String
    public var chosenOption: String?
    public var alternatives: [WarRoomDecisionAlternative]?
    public var confidencePct: Int
    public var killCriteria: String?
    public var dissentSummary: String?
    public var reviewIntervalDays: Int?

    enum CodingKeys: String, CodingKey {
        case spaceId = "space_id"
        case warRoomSessionId = "war_room_session_id"
        case title
        case decisionSummary = "decision_summary"
        case chosenOption = "chosen_option"
        case alternatives
        case confidencePct = "confidence_pct"
        case killCriteria = "kill_criteria"
        case dissentSummary = "dissent_summary"
        case reviewIntervalDays = "review_interval_days"
    }

    public init(
        spaceId: String? = nil,
        warRoomSessionId: String? = nil,
        title: String,
        decisionSummary: String,
        chosenOption: String? = nil,
        alternatives: [WarRoomDecisionAlternative]? = nil,
        confidencePct: Int,
        killCriteria: String? = nil,
        dissentSummary: String? = nil,
        reviewIntervalDays: Int? = 90
    ) {
        self.spaceId = spaceId
        self.warRoomSessionId = warRoomSessionId
        self.title = title
        self.decisionSummary = decisionSummary
        self.chosenOption = chosenOption
        self.alternatives = alternatives
        self.confidencePct = confidencePct
        self.killCriteria = killCriteria
        self.dissentSummary = dissentSummary
        self.reviewIntervalDays = reviewIntervalDays
    }
}

public struct RecordWarRoomOutcomeRequest: Codable, Sendable, Equatable {
    public var outcome: String
    public var outcomeNotes: String?
    public var prescientPersonaIds: [String]?

    enum CodingKeys: String, CodingKey {
        case outcome
        case outcomeNotes = "outcome_notes"
        case prescientPersonaIds = "prescient_persona_ids"
    }

    public init(
        outcome: String,
        outcomeNotes: String? = nil,
        prescientPersonaIds: [String]? = nil
    ) {
        self.outcome = outcome
        self.outcomeNotes = outcomeNotes
        self.prescientPersonaIds = prescientPersonaIds
    }
}

// MARK: - API Operations

/// Endpoints for Blind War Room & Calibrated Decision Ledger (`server/internal/httpapi/war_room.go`).
public enum WarRoomAPI {
    public static let sessionsInvalidation = QueryInvalidation(prefixes: [["war-room", "sessions"]])
    public static let decisionsInvalidation = QueryInvalidation(prefixes: [
        ["war-room", "decisions"],
        ["war-room", "calibration"],
    ])
    public static let allInvalidation = QueryInvalidation(prefixes: [["war-room"]])

    /// 1. `GET /api/v1/war-room/sessions`
    public static func listSessions() -> APIRequest<WarRoomSessionListResponse> {
        APIRequest(
            method: "GET",
            template: "/war-room/sessions",
            path: "/api/v1/war-room/sessions",
            decode: .json
        )
    }

    /// 2. `POST /api/v1/war-room/sessions`
    public static func createSession(_ body: CreateWarRoomSessionRequest) -> APIRequest<WarRoomSessionDetail> {
        APIRequest(
            method: "POST",
            template: "/war-room/sessions",
            path: "/api/v1/war-room/sessions",
            body: .json(body),
            decode: .json
        )
    }

    /// 3. `GET /api/v1/war-room/sessions/{id}`
    public static func getSession(id: String) -> APIRequest<WarRoomSessionDetail> {
        APIRequest(
            method: "GET",
            template: "/war-room/sessions/{id}",
            path: "/api/v1/war-room/sessions/\(APIPath.escape(id))",
            decode: .json
        )
    }

    /// 4. `DELETE /api/v1/war-room/sessions/{id}`
    public static func deleteSession(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/war-room/sessions/{id}",
            path: "/api/v1/war-room/sessions/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    /// 5. `POST /api/v1/war-room/sessions/{id}/run`
    public static func runSession(id: String, phase: String? = "all") -> APIRequest<WarRoomSessionDetail> {
        APIRequest(
            method: "POST",
            template: "/war-room/sessions/{id}/run",
            path: "/api/v1/war-room/sessions/\(APIPath.escape(id))/run",
            body: .json(RunWarRoomDeliberationRequest(phase: phase)),
            decode: .json
        )
    }

    /// 6. `POST /api/v1/war-room/sessions/{id}/commit`
    public static func commitDecision(sessionId: String, body: CommitWarRoomDecisionRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest(
            method: "POST",
            template: "/war-room/sessions/{id}/commit",
            path: "/api/v1/war-room/sessions/\(APIPath.escape(sessionId))/commit",
            body: .json(body),
            decode: .json
        )
    }

    /// 7. `GET /api/v1/war-room/decisions`
    public static func listDecisions(status: String? = nil) -> APIRequest<WarRoomDecisionListResponse> {
        var params: [URLQueryItem] = []
        if let status, !status.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            APIQuery.append(&params, "status", status)
        }
        return APIRequest(
            method: "GET",
            template: "/war-room/decisions",
            path: "/api/v1/war-room/decisions",
            query: params,
            decode: .json
        )
    }

    /// 8. `POST /api/v1/war-room/decisions`
    public static func createStandaloneDecision(_ body: CommitWarRoomDecisionRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest(
            method: "POST",
            template: "/war-room/decisions",
            path: "/api/v1/war-room/decisions",
            body: .json(body),
            decode: .json
        )
    }

    /// 9. `GET /api/v1/war-room/decisions/due`
    public static func listDueDecisions() -> APIRequest<WarRoomDecisionListResponse> {
        APIRequest(
            method: "GET",
            template: "/war-room/decisions/due",
            path: "/api/v1/war-room/decisions/due",
            decode: .json
        )
    }

    /// 10. `POST /api/v1/war-room/decisions/{id}/outcome`
    public static func recordOutcome(decisionId: String, body: RecordWarRoomOutcomeRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest(
            method: "POST",
            template: "/war-room/decisions/{id}/outcome",
            path: "/api/v1/war-room/decisions/\(APIPath.escape(decisionId))/outcome",
            body: .json(body),
            decode: .json
        )
    }

    /// 11. `GET /api/v1/war-room/calibration`
    public static func getCalibration() -> APIRequest<WarRoomCalibrationStats> {
        APIRequest(
            method: "GET",
            template: "/war-room/calibration",
            path: "/api/v1/war-room/calibration",
            decode: .json
        )
    }

    /// 12. `POST /api/v1/war-room/suggest-panel`
    public static func suggestPanel(_ body: SuggestWarRoomPanelRequest) -> APIRequest<SuggestWarRoomPanelResponse> {
        APIRequest(
            method: "POST",
            template: "/war-room/suggest-panel",
            path: "/api/v1/war-room/suggest-panel",
            body: .json(body),
            decode: .json
        )
    }
}
