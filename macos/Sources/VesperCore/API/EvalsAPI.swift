import Foundation
import VesperClient

public typealias EvalAssertion = ApiEvalAssertion
public typealias EvalAssertionResult = ApiEvalAssertionResult
public typealias EvalCase = ApiEvalCase
public typealias EvalSuite = ApiEvalSuite
public typealias EvalSuitesResponse = ApiEvalSuitesResponse
public typealias EvalCaptureChatResponse = ApiEvalCaptureChatResponse
public typealias EvalRunSummary = ApiEvalRunSummary
public typealias EvalRun = ApiEvalRun
public typealias EvalRunsResponse = ApiEvalRunsResponse
public typealias EvalCaseResult = ApiEvalCaseResult
public typealias EvalRunDetail = ApiEvalRunDetail
public typealias EvalCaseComparison = ApiEvalCaseComparison
public typealias EvalRunComparison = ApiEvalRunComparison

extension ApiEvalSuite: Identifiable {}
extension ApiEvalCase: Identifiable {}
extension ApiEvalRun: Identifiable {}
extension ApiEvalCaseResult: Identifiable {}
extension ApiEvalCaseComparison: Identifiable {
    public var id: String { caseId }
}

// MARK: - API Operations (Rust `vesper-client-api`)

public enum EvalsAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["evals"]])

    public static func listSuites(using client: APIClient) async throws -> EvalSuitesResponse {
        try await apiEvalsListSuites(config: client.rustSessionConfig, transport: client.asRustTransport())
    }

    public static func createSuite(
        name: String, description: String = "", cases: [EvalCase] = [], using client: APIClient
    ) async throws -> EvalSuite {
        try await apiEvalsCreateSuite(
            config: client.rustSessionConfig, transport: client.asRustTransport(),
            body: ApiCreateEvalSuiteBody(name: name, description: description, cases: cases))
    }

    public static func getSuite(id: String, using client: APIClient) async throws -> EvalSuite {
        try await apiEvalsGetSuite(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }

    public static func updateSuite(
        id: String, name: String? = nil, description: String? = nil, cases: [EvalCase]? = nil, using client: APIClient
    ) async throws -> EvalSuite {
        try await apiEvalsUpdateSuite(
            config: client.rustSessionConfig, transport: client.asRustTransport(), id: id,
            body: ApiUpdateEvalSuiteBody(name: name, description: description, cases: cases))
    }

    public static func deleteSuite(id: String, using client: APIClient) async throws {
        try await apiEvalsDeleteSuite(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }

    public static func captureFromChat(
        suiteId: String, chatId: String, messageSeq: Int = 0, name: String = "",
        assertions: [EvalAssertion] = [], using client: APIClient
    ) async throws -> EvalCaptureChatResponse {
        try await apiEvalsCaptureFromChat(
            config: client.rustSessionConfig, transport: client.asRustTransport(), suiteId: suiteId,
            body: ApiCaptureEvalChatBody(chatId: chatId, messageSeq: Int64(messageSeq), name: name, assertions: assertions))
    }

    public static func listRuns(suiteId: String, using client: APIClient) async throws -> EvalRunsResponse {
        try await apiEvalsListRuns(config: client.rustSessionConfig, transport: client.asRustTransport(), suiteId: suiteId)
    }

    public static func executeRun(
        suiteId: String, label: String = "", harness: String = "dry-run", model: String = "", effort: String = "",
        personaId: String? = nil, codeMode: Bool? = nil, timeout: TimeInterval = 15, using client: APIClient
    ) async throws -> EvalRunDetail {
        try await apiEvalsExecuteRun(
            config: client.rustSessionConfig, transport: client.asRustTransport(), suiteId: suiteId,
            body: ApiExecuteEvalRunBody(
                label: label, harness: harness, model: model, effort: effort, personaId: personaId, codeMode: codeMode),
            timeoutSecs: timeout)
    }

    public static func getRun(runId: String, using client: APIClient) async throws -> EvalRunDetail {
        try await apiEvalsGetRun(config: client.rustSessionConfig, transport: client.asRustTransport(), runId: runId)
    }

    public static func deleteRun(runId: String, using client: APIClient) async throws {
        try await apiEvalsDeleteRun(config: client.rustSessionConfig, transport: client.asRustTransport(), runId: runId)
    }

    public static func compareRuns(baselineId: String, candidateId: String, using client: APIClient) async throws -> EvalRunComparison {
        try await apiEvalsCompareRuns(
            config: client.rustSessionConfig, transport: client.asRustTransport(),
            baselineId: baselineId, candidateId: candidateId)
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
