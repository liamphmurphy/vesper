import Foundation
import VesperClient

// MARK: - Models

extension WarRoomEphemeralPersonaInput {
    public init(from profile: WarRoomPersonaProfile) {
        self.init(
            id: profile.id.isEmpty ? UUID().uuidString.lowercased() : profile.id,
            name: profile.name,
            role: profile.role,
            instructions: profile.instructions,
            color: profile.color,
            model: profile.model
        )
    }
}

extension WarRoomSessionDetail: Identifiable {
    public var id: String { session.id }
}

extension WarRoomCalibrationBucket: Identifiable {
    public var id: String { "\(minPct)-\(maxPct)-\(label)" }
}

extension WarRoomPersonaPrescienceStat: Identifiable {
    public var id: String { personaId }
}

// MARK: - API Operations (Rust `vesper-client-api` + QueryStore shims)

/// Endpoints for Blind War Room & Calibrated Decision Ledger (`rust/crates/client/vesper-client-api/src/services/workbenches_small.rs`).
public enum WarRoomAPI {
    public static let sessionsInvalidation = QueryInvalidation(prefixes: [["war-room", "sessions"]])
    public static let decisionsInvalidation = QueryInvalidation(prefixes: [
        ["war-room", "decisions"],
        ["war-room", "calibration"],
    ])
    public static let allInvalidation = QueryInvalidation(prefixes: [["war-room"]])

    // QueryStore shims (kept only where `QueryStore` requires `APIRequest`).

    /// `POST /api/v1/war-room/decisions` (for `QueryStore.mutate`)
    public static func createStandaloneDecision(_ body: CommitWarRoomDecisionRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest.post(peWrApiRoutePath(route: "decisions", id: nil) ?? "/war-room/decisions", body: .json(body))
    }

    /// `GET /api/v1/war-room/decisions/due` (for `QueryStore`)
    public static func listDueDecisions() -> APIRequest<WarRoomDecisionListResponse> {
        APIRequest.get(peWrApiRoutePath(route: "due_decisions", id: nil) ?? "/war-room/decisions/due")
    }

    // Rust `ApiHttpTransport` operations.

    public static func listSessions(using client: APIClient) async throws -> WarRoomSessionListResponse {
        let res = try await apiWarRoomListSessions(config: client.rustSessionConfig, transport: client.asRustTransport())
        return WarRoomSessionListResponse(sessions: res.sessions.map(mapSession))
    }

    public static func createSession(_ body: CreateWarRoomSessionRequest, using client: APIClient) async throws -> WarRoomSessionDetail {
        let req = ApiCreateWarRoomSessionRequest(
            spaceId: body.spaceId,
            title: body.title,
            prompt: body.prompt,
            contextSummary: body.contextSummary,
            linkedPaths: body.linkedPaths,
            repoUrl: body.repoUrl,
            defaultModel: body.defaultModel,
            personaModels: body.personaModels,
            personaIds: body.personaIds,
            ephemeralPersonas: body.ephemeralPersonas?.map {
                ApiWarRoomEphemeralPersonaInput(
                    id: $0.id,
                    name: $0.name,
                    role: $0.role,
                    instructions: $0.instructions,
                    color: $0.color,
                    model: $0.model
                )
            },
            autoRun: body.autoRun
        )
        let res = try await apiWarRoomCreateSession(config: client.rustSessionConfig, transport: client.asRustTransport(), body: req)
        return mapSessionDetail(res)
    }

    public static func getSession(id: String, using client: APIClient) async throws -> WarRoomSessionDetail {
        let res = try await apiWarRoomGetSession(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
        return mapSessionDetail(res)
    }

    public static func deleteSession(id: String, using client: APIClient) async throws {
        try await apiWarRoomDeleteSession(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }

    public static func runSession(id: String, phase: String? = "all", using client: APIClient) async throws -> WarRoomSessionDetail {
        let res = try await apiWarRoomRunSession(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id, phase: phase)
        return mapSessionDetail(res)
    }

    public static func commitDecision(sessionId: String, body: CommitWarRoomDecisionRequest, using client: APIClient) async throws -> WarRoomDecisionEntry {
        let res = try await apiWarRoomCommitDecision(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            sessionId: sessionId,
            body: mapCommitRequest(body)
        )
        return mapDecision(res)
    }

    public static func listDecisions(status: String? = nil, using client: APIClient) async throws -> WarRoomDecisionListResponse {
        let res = try await apiWarRoomListDecisions(config: client.rustSessionConfig, transport: client.asRustTransport(), status: status)
        return WarRoomDecisionListResponse(decisions: res.decisions.map(mapDecision))
    }

    public static func createStandaloneDecision(_ body: CommitWarRoomDecisionRequest, using client: APIClient) async throws -> WarRoomDecisionEntry {
        let res = try await apiWarRoomCreateStandaloneDecision(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            body: mapCommitRequest(body)
        )
        return mapDecision(res)
    }

    public static func recordOutcome(decisionId: String, body: RecordWarRoomOutcomeRequest, using client: APIClient) async throws -> WarRoomDecisionEntry {
        let req = ApiRecordWarRoomOutcomeRequest(
            outcome: body.outcome,
            outcomeNotes: body.outcomeNotes,
            prescientPersonaIds: body.prescientPersonaIds
        )
        let res = try await apiWarRoomRecordOutcome(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            decisionId: decisionId,
            body: req
        )
        return mapDecision(res)
    }

    public static func getCalibration(using client: APIClient) async throws -> WarRoomCalibrationStats {
        let res = try await apiWarRoomGetCalibration(config: client.rustSessionConfig, transport: client.asRustTransport())
        return WarRoomCalibrationStats(
            totalDecisions: Int(res.totalDecisions),
            reviewedCount: Int(res.reviewedCount),
            dueCount: Int(res.dueCount),
            openCount: Int(res.openCount),
            avgConfidencePct: res.avgConfidencePct,
            avgOutcomeRate: res.avgOutcomeRate,
            brierScore: res.brierScore,
            calibrationGrade: res.calibrationGrade,
            buckets: res.buckets.map {
                WarRoomCalibrationBucket(
                    label: $0.label,
                    minPct: Int($0.minPct),
                    maxPct: Int($0.maxPct),
                    count: Int($0.count),
                    avgConfidencePct: $0.avgConfidencePct,
                    actualSuccessPct: $0.actualSuccessPct
                )
            },
            personaPrescience: res.personaPrescience.map {
                WarRoomPersonaPrescienceStat(
                    personaId: $0.personaId,
                    personaName: $0.personaName,
                    personaColor: $0.personaColor,
                    prescientCount: Int($0.prescientCount),
                    participatedCount: Int($0.participatedCount),
                    prescienceRate: $0.prescienceRate
                )
            }
        )
    }

    public static func suggestPanel(_ body: SuggestWarRoomPanelRequest, using client: APIClient) async throws -> SuggestWarRoomPanelResponse {
        let req = ApiSuggestWarRoomPanelRequest(
            title: body.title,
            prompt: body.prompt,
            contextSummary: body.contextSummary,
            count: body.count.map(Int64.init),
            preset: body.preset,
            model: body.model
        )
        let res = try await apiWarRoomSuggestPanel(config: client.rustSessionConfig, transport: client.asRustTransport(), body: req)
        return SuggestWarRoomPanelResponse(personas: res.personas.map(mapPersona), source: res.source)
    }

    // MARK: - Mapping Helpers

    private static func mapCommitRequest(_ body: CommitWarRoomDecisionRequest) -> ApiCommitWarRoomDecisionRequest {
        ApiCommitWarRoomDecisionRequest(
            spaceId: body.spaceId,
            warRoomSessionId: body.warRoomSessionId,
            title: body.title,
            decisionSummary: body.decisionSummary,
            chosenOption: body.chosenOption,
            alternatives: body.alternatives?.map { ApiWarRoomDecisionAlternative(option: $0.option, reason: $0.reason) },
            confidencePct: Int64(body.confidencePct),
            killCriteria: body.killCriteria,
            dissentSummary: body.dissentSummary,
            reviewIntervalDays: body.reviewIntervalDays.map(Int64.init)
        )
    }

    private static func mapPersona(_ p: ApiWarRoomPersonaProfile) -> WarRoomPersonaProfile {
        WarRoomPersonaProfile(
            id: p.id,
            name: p.name,
            color: p.color,
            role: p.role,
            instructions: p.instructions,
            model: p.model,
            ephemeral: p.ephemeral
        )
    }

    private static func mapSynthesis(_ s: ApiWarRoomSynthesis) -> WarRoomSynthesis {
        WarRoomSynthesis(
            recommendedBet: s.recommendedBet,
            recommendedConfidencePct: Int(s.recommendedConfidencePct),
            consensusPoints: s.consensusPoints,
            tradeoffMatrix: s.tradeoffMatrix.map {
                WarRoomTradeoffRow(option: $0.option, upside: $0.upside, downside: $0.downside, reversible: $0.reversible, timeToSignal: $0.timeToSignal)
            },
            dissentRegister: s.dissentRegister.map {
                WarRoomDissentItem(
                    personaId: $0.personaId,
                    personaName: $0.personaName,
                    personaColor: $0.personaColor,
                    stance: $0.stance,
                    confidencePct: Int($0.confidencePct),
                    objection: $0.objection,
                    keyRisk: $0.keyRisk
                )
            },
            suggestedKillCriteria: s.suggestedKillCriteria,
            summaryMarkdown: s.summaryMarkdown
        )
    }

    private static func mapSession(_ s: ApiWarRoomSession) -> WarRoomSession {
        WarRoomSession(
            id: s.id,
            workspaceId: s.workspaceId,
            userId: s.userId,
            spaceId: s.spaceId,
            title: s.title,
            prompt: s.prompt,
            contextSummary: s.contextSummary,
            linkedPaths: s.linkedPaths,
            repoUrl: s.repoUrl,
            status: s.status,
            defaultModel: s.defaultModel,
            personaModels: s.personaModels,
            personaIds: s.personaIds,
            personas: s.personas.map(mapPersona),
            synthesis: s.synthesis.map(mapSynthesis),
            errorMessage: s.errorMessage,
            createdAt: s.createdAt,
            updatedAt: s.updatedAt
        )
    }

    private static func mapEntry(_ e: ApiWarRoomEntry) -> WarRoomEntry {
        WarRoomEntry(
            id: e.id,
            sessionId: e.sessionId,
            workspaceId: e.workspaceId,
            personaId: e.personaId,
            personaName: e.personaName,
            personaColor: e.personaColor,
            personaRole: e.personaRole,
            phase: e.phase,
            targetEntryId: e.targetEntryId,
            targetPersona: e.targetPersona,
            stance: e.stance,
            confidencePct: Int(e.confidencePct),
            summary: e.summary,
            bodyMarkdown: e.bodyMarkdown,
            assumptions: e.assumptions,
            risks: e.risks,
            modelUsed: e.modelUsed,
            latencyMs: Int(e.latencyMs),
            createdAt: e.createdAt
        )
    }

    private static func mapDecision(_ d: ApiWarRoomDecisionEntry) -> WarRoomDecisionEntry {
        WarRoomDecisionEntry(
            id: d.id,
            workspaceId: d.workspaceId,
            userId: d.userId,
            warRoomSessionId: d.warRoomSessionId,
            spaceId: d.spaceId,
            title: d.title,
            decisionSummary: d.decisionSummary,
            chosenOption: d.chosenOption,
            alternatives: d.alternatives.map { WarRoomDecisionAlternative(option: $0.option, reason: $0.reason) },
            confidencePct: Int(d.confidencePct),
            killCriteria: d.killCriteria,
            dissentSummary: d.dissentSummary,
            knowledgeArtifactId: d.knowledgeArtifactId,
            knowledgePath: d.knowledgePath,
            reminderId: d.reminderId,
            reviewIntervalDays: Int(d.reviewIntervalDays),
            reviewDueAt: d.reviewDueAt,
            status: d.status,
            outcome: d.outcome,
            outcomeScore: d.outcomeScore,
            outcomeNotes: d.outcomeNotes,
            prescientPersonaIds: d.prescientPersonaIds,
            reviewedAt: d.reviewedAt,
            createdAt: d.createdAt,
            updatedAt: d.updatedAt
        )
    }

    private static func mapSessionDetail(_ d: ApiWarRoomSessionDetail) -> WarRoomSessionDetail {
        WarRoomSessionDetail(
            session: mapSession(d.session),
            personas: d.personas.map(mapPersona),
            blindEntries: d.blindEntries.map(mapEntry),
            redTeamEntries: d.redTeamEntries.map(mapEntry),
            linkedDecisions: d.linkedDecisions.map(mapDecision)
        )
    }
}
