import Foundation
import VesperClient

// MARK: - Models

extension EvalCaseComparison: Identifiable {
    public var id: String { caseId }
}

// MARK: - API Operations (Rust `vesper-client-api`)

public enum EvalsAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["evals"]])

    public static func listSuites(using client: APIClient) async throws -> EvalSuitesResponse {
        let res = try await apiEvalsListSuites(config: client.rustSessionConfig, transport: client.asRustTransport())
        return EvalSuitesResponse(suites: res.suites.map(mapSuite))
    }

    public static func createSuite(
        name: String,
        description: String = "",
        cases: [EvalCase] = [],
        using client: APIClient
    ) async throws -> EvalSuite {
        let body = ApiCreateEvalSuiteBody(name: name, description: description, cases: cases.map(mapCaseToApi))
        let res = try await apiEvalsCreateSuite(config: client.rustSessionConfig, transport: client.asRustTransport(), body: body)
        return mapSuite(res)
    }

    public static func getSuite(id: String, using client: APIClient) async throws -> EvalSuite {
        let res = try await apiEvalsGetSuite(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
        return mapSuite(res)
    }

    public static func updateSuite(
        id: String,
        name: String? = nil,
        description: String? = nil,
        cases: [EvalCase]? = nil,
        using client: APIClient
    ) async throws -> EvalSuite {
        let body = ApiUpdateEvalSuiteBody(name: name, description: description, cases: cases?.map(mapCaseToApi))
        let res = try await apiEvalsUpdateSuite(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id, body: body)
        return mapSuite(res)
    }

    public static func deleteSuite(id: String, using client: APIClient) async throws {
        try await apiEvalsDeleteSuite(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }

    public static func captureFromChat(
        suiteId: String,
        chatId: String,
        messageSeq: Int = 0,
        name: String = "",
        assertions: [EvalAssertion] = [],
        using client: APIClient
    ) async throws -> EvalCaptureChatResponse {
        let body = ApiCaptureEvalChatBody(
            chatId: chatId,
            messageSeq: Int64(messageSeq),
            name: name,
            assertions: assertions.map(mapAssertionToApi)
        )
        let res = try await apiEvalsCaptureFromChat(config: client.rustSessionConfig, transport: client.asRustTransport(), suiteId: suiteId, body: body)
        return EvalCaptureChatResponse(suite: mapSuite(res.suite), evalCase: mapCase(res.evalCase))
    }

    public static func listRuns(suiteId: String, using client: APIClient) async throws -> EvalRunsResponse {
        let res = try await apiEvalsListRuns(config: client.rustSessionConfig, transport: client.asRustTransport(), suiteId: suiteId)
        return EvalRunsResponse(runs: res.runs.map(mapRun))
    }

    public static func executeRun(
        suiteId: String,
        label: String = "",
        harness: String = "dry-run",
        model: String = "",
        effort: String = "",
        personaId: String? = nil,
        codeMode: Bool? = nil,
        timeout: TimeInterval = 15,
        using client: APIClient
    ) async throws -> EvalRunDetail {
        let body = ApiExecuteEvalRunBody(
            label: label,
            harness: harness,
            model: model,
            effort: effort,
            personaId: personaId,
            codeMode: codeMode
        )
        let res = try await apiEvalsExecuteRun(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            suiteId: suiteId,
            body: body,
            timeoutSecs: timeout
        )
        return mapRunDetail(res)
    }

    public static func getRun(runId: String, using client: APIClient) async throws -> EvalRunDetail {
        let res = try await apiEvalsGetRun(config: client.rustSessionConfig, transport: client.asRustTransport(), runId: runId)
        return mapRunDetail(res)
    }

    public static func deleteRun(runId: String, using client: APIClient) async throws {
        try await apiEvalsDeleteRun(config: client.rustSessionConfig, transport: client.asRustTransport(), runId: runId)
    }

    public static func compareRuns(baselineId: String, candidateId: String, using client: APIClient) async throws -> EvalRunComparison {
        let res = try await apiEvalsCompareRuns(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            baselineId: baselineId,
            candidateId: candidateId
        )
        return EvalRunComparison(
            baselineRun: mapRun(res.baselineRun),
            candidateRun: mapRun(res.candidateRun),
            baselineSummary: mapSummary(res.baselineSummary),
            candidateSummary: mapSummary(res.candidateSummary),
            passRateDelta: res.passRateDelta,
            avgScoreDelta: res.avgScoreDelta,
            avgLatencyMsDelta: res.avgLatencyMsDelta,
            totalTokensDelta: res.totalTokensDelta,
            cacheHitRateDelta: res.cacheHitRateDelta,
            estCostUsdDelta: res.estCostUsdDelta,
            regressedCount: Int(res.regressedCount),
            improvedCount: Int(res.improvedCount),
            unchangedCount: Int(res.unchangedCount),
            newCaseCount: Int(res.newCaseCount),
            removedCaseCount: Int(res.removedCaseCount),
            cases: res.cases.map {
                EvalCaseComparison(
                    caseId: $0.caseId,
                    caseName: $0.caseName,
                    status: $0.status,
                    baselinePassed: $0.baselinePassed,
                    candidatePassed: $0.candidatePassed,
                    baselineScore: $0.baselineScore,
                    candidateScore: $0.candidateScore,
                    scoreDelta: $0.scoreDelta,
                    latencyDeltaMs: $0.latencyDeltaMs,
                    tokensDelta: $0.tokensDelta,
                    estCostDeltaUsd: $0.estCostDeltaUsd
                )
            }
        )
    }

    // MARK: - Mapping Helpers

    private static func mapAssertionToApi(_ a: EvalAssertion) -> ApiEvalAssertion {
        ApiEvalAssertion(kind: a.kind, value: a.value, min: a.min, max: a.max, path: a.path, weight: a.weight)
    }

    private static func mapAssertion(_ a: ApiEvalAssertion) -> EvalAssertion {
        EvalAssertion(kind: a.kind, value: a.value, min: a.min, max: a.max, path: a.path, weight: a.weight)
    }

    private static func mapCaseToApi(_ c: EvalCase) -> ApiEvalCase {
        ApiEvalCase(
            id: c.id,
            name: c.name,
            prompt: c.prompt,
            systemPrompt: c.systemPrompt,
            sourceChatId: c.sourceChatId,
            sourceMessageSeq: Int64(c.sourceMessageSeq),
            expectedOutput: c.expectedOutput,
            assertions: c.assertions.map(mapAssertionToApi)
        )
    }

    private static func mapCase(_ c: ApiEvalCase) -> EvalCase {
        EvalCase(
            id: c.id,
            name: c.name,
            prompt: c.prompt,
            systemPrompt: c.systemPrompt,
            sourceChatId: c.sourceChatId,
            sourceMessageSeq: Int(c.sourceMessageSeq),
            expectedOutput: c.expectedOutput,
            assertions: c.assertions.map(mapAssertion)
        )
    }

    private static func mapSuite(_ s: ApiEvalSuite) -> EvalSuite {
        EvalSuite(
            id: s.id,
            workspaceId: s.workspaceId,
            userId: s.userId,
            name: s.name,
            description: s.description,
            cases: s.cases.map(mapCase),
            createdAt: s.createdAt,
            updatedAt: s.updatedAt
        )
    }

    private static func mapSummary(_ s: ApiEvalRunSummary) -> EvalRunSummary {
        EvalRunSummary(
            totalCases: Int(s.totalCases),
            passedCases: Int(s.passedCases),
            failedCases: Int(s.failedCases),
            passRate: s.passRate,
            avgScore: s.avgScore,
            avgLatencyMs: s.avgLatencyMs,
            totalLatencyMs: s.totalLatencyMs,
            totalInputTokens: s.totalInputTokens,
            totalOutputTokens: s.totalOutputTokens,
            totalCacheReadTokens: s.totalCacheReadTokens,
            totalTokens: s.totalTokens,
            cacheHitRate: s.cacheHitRate,
            totalEstCostUsd: s.totalEstCostUsd
        )
    }

    private static func mapRun(_ r: ApiEvalRun) -> EvalRun {
        EvalRun(
            id: r.id,
            workspaceId: r.workspaceId,
            userId: r.userId,
            suiteId: r.suiteId,
            label: r.label,
            harness: r.harness,
            model: r.model,
            effort: r.effort,
            personaId: r.personaId,
            codeMode: r.codeMode,
            status: r.status,
            summary: mapSummary(r.summary),
            errorText: r.errorText,
            startedAt: r.startedAt,
            completedAt: r.completedAt,
            createdAt: r.createdAt
        )
    }

    private static func mapRunDetail(_ d: ApiEvalRunDetail) -> EvalRunDetail {
        EvalRunDetail(
            run: mapRun(d.run),
            caseResults: d.caseResults.map {
                EvalCaseResult(
                    id: $0.id,
                    runId: $0.runId,
                    caseId: $0.caseId,
                    caseName: $0.caseName,
                    outputText: $0.outputText,
                    passed: $0.passed,
                    score: $0.score,
                    assertionResults: $0.assertionResults.map { ar in
                        EvalAssertionResult(
                            kind: ar.kind,
                            passed: ar.passed,
                            score: ar.score,
                            detail: ar.detail,
                            weight: ar.weight,
                            skipped: ar.skipped
                        )
                    },
                    latencyMs: $0.latencyMs,
                    inputTokens: $0.inputTokens,
                    outputTokens: $0.outputTokens,
                    cacheReadTokens: $0.cacheReadTokens,
                    estCostUsd: $0.estCostUsd,
                    errorText: $0.errorText,
                    createdAt: $0.createdAt
                )
            }
        )
    }
}

// MARK: - Pure Logic Helpers

public enum EvalsLogic: Sendable {
    private static let catalog: PeEvalCatalog = peEvalCatalog()

    public static var availableHarnesses: [String] { catalog.availableHarnesses }
    public static var availableEfforts: [String] { catalog.availableEfforts }
    public static var assertionKinds: [String] { catalog.assertionKinds }

    public static func formatPercent(_ ratio: Double) -> String {
        peEvalFormatPercent(ratio: ratio)
    }

    public static func formatDeltaPercent(_ delta: Double) -> String {
        peEvalFormatDeltaPercent(delta: delta)
    }

    public static func formatLatency(ms: Int64) -> String {
        peEvalFormatLatency(ms: ms)
    }

    public static func formatDeltaLatency(ms: Int64) -> String {
        peEvalFormatDeltaLatency(ms: ms)
    }

    public static func formatCostUSD(_ cost: Double) -> String {
        peEvalFormatCostUsd(cost: cost)
    }

    public static func formatDeltaCostUSD(_ delta: Double) -> String {
        peEvalFormatDeltaCostUsd(delta: delta)
    }

    public static func comparisonTone(for status: String) -> String {
        peEvalComparisonTone(status: status)
    }

    public static func assertionKindLabel(_ kind: String) -> String {
        peEvalAssertionKindLabel(kind: kind)
    }
}
