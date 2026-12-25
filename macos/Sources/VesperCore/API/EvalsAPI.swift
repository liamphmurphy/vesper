import Foundation
import VesperClient

// MARK: - Models

extension EvalCaseComparison: Identifiable {
    public var id: String { caseId }
}

// MARK: - API Operations (Rust `vesper-client-api`)

public enum EvalsAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["evals"]])

    public static func deleteSuite(id: String, using client: APIClient) async throws {
        try await apiEvalsDeleteSuite(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }

    public static func listRuns(suiteId: String, using client: APIClient) async throws -> EvalRunsResponse {
        try await apiEvalsListRuns(config: client.rustSessionConfig, transport: client.asRustTransport(), suiteId: suiteId)
    }

    public static func getRun(runId: String, using client: APIClient) async throws -> EvalRunDetail {
        try await apiEvalsGetRun(config: client.rustSessionConfig, transport: client.asRustTransport(), runId: runId)
    }
}

// MARK: - Pure Logic Helpers

