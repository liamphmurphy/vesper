import Foundation
import VesperClient

// MARK: - Models


extension EvalCaseComparison: Identifiable {
    public var id: String { caseId }
}


// MARK: - Request Bodies


// MARK: - API Request Builders

public enum EvalsAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["evals"]])

    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peEvalRoutePath(route: route, id: id) ?? fallback
    }

    // --- Suites ---

    /// GET /api/v1/evals/suites
    public static func listSuites() -> APIRequest<EvalSuitesResponse> {
        .get(routePath("suites", fallback: "/evals/suites"))
    }

    /// POST /api/v1/evals/suites
    public static func createSuite(
        name: String,
        description: String = "",
        cases: [EvalCase] = []
    ) -> APIRequest<EvalSuite> {
        .post(routePath("suites", fallback: "/evals/suites"), body: .json(CreateEvalSuiteBody(name: name, description: description, cases: cases)))
    }

    /// GET /api/v1/evals/suites/{id}
    public static func getSuite(id: String) -> APIRequest<EvalSuite> {
        .get(routePath("suite", id: id, fallback: "/evals/suites/\(APIPath.escape(id))"), template: "/evals/suites/{id}")
    }

    /// PATCH /api/v1/evals/suites/{id}
    public static func updateSuite(
        id: String,
        name: String? = nil,
        description: String? = nil,
        cases: [EvalCase]? = nil
    ) -> APIRequest<EvalSuite> {
        .patch(
            routePath("suite", id: id, fallback: "/evals/suites/\(APIPath.escape(id))"),
            template: "/evals/suites/{id}",
            body: .json(UpdateEvalSuiteBody(name: name, description: description, cases: cases))
        )
    }

    /// DELETE /api/v1/evals/suites/{id} (204 No Content)
    public static func deleteSuite(id: String) -> APIRequest<APIEmpty> {
        .delete(routePath("suite", id: id, fallback: "/evals/suites/\(APIPath.escape(id))"), template: "/evals/suites/{id}", decode: .empty)
    }

    // --- Chat Capture ---

    /// POST /api/v1/evals/suites/{id}/capture-chat
    public static func captureFromChat(
        suiteId: String,
        chatId: String,
        messageSeq: Int = 0,
        name: String = "",
        assertions: [EvalAssertion] = []
    ) -> APIRequest<EvalCaptureChatResponse> {
        .post(
            routePath("capture_chat", id: suiteId, fallback: "/evals/suites/\(APIPath.escape(suiteId))/capture-chat"),
            template: "/evals/suites/{id}/capture-chat",
            body: .json(CaptureEvalChatBody(chatId: chatId, messageSeq: messageSeq, name: name, assertions: assertions))
        )
    }

    // --- Runs ---

    /// GET /api/v1/evals/suites/{id}/runs
    public static func listRuns(suiteId: String) -> APIRequest<EvalRunsResponse> {
        .get(routePath("suite_runs", id: suiteId, fallback: "/evals/suites/\(APIPath.escape(suiteId))/runs"), template: "/evals/suites/{id}/runs")
    }

    /// POST /api/v1/evals/suites/{id}/runs
    public static func executeRun(
        suiteId: String,
        label: String = "",
        harness: String = "dry-run",
        model: String = "",
        effort: String = "",
        personaId: String? = nil,
        codeMode: Bool? = nil
    ) -> APIRequest<EvalRunDetail> {
        .post(
            routePath("suite_runs", id: suiteId, fallback: "/evals/suites/\(APIPath.escape(suiteId))/runs"),
            template: "/evals/suites/{id}/runs",
            body: .json(ExecuteEvalRunBody(label: label, harness: harness, model: model, effort: effort, personaId: personaId, codeMode: codeMode))
        )
    }

    /// GET /api/v1/evals/runs/{runId}
    public static func getRun(runId: String) -> APIRequest<EvalRunDetail> {
        .get(routePath("run", id: runId, fallback: "/evals/runs/\(APIPath.escape(runId))"), template: "/evals/runs/{runId}")
    }

    /// DELETE /api/v1/evals/runs/{runId} (204 No Content)
    public static func deleteRun(runId: String) -> APIRequest<APIEmpty> {
        .delete(routePath("run", id: runId, fallback: "/evals/runs/\(APIPath.escape(runId))"), template: "/evals/runs/{runId}", decode: .empty)
    }

    // --- Comparison ---

    /// GET /api/v1/evals/compare?baseline=...&candidate=...
    public static func compareRuns(baselineId: String, candidateId: String) -> APIRequest<EvalRunComparison> {
        .get(routePath("compare", fallback: "/evals/compare"), query: APIQuery.items(("baseline", baselineId), ("candidate", candidateId)))
    }
}

// MARK: - Pure Logic Helpers

public enum EvalsLogic: Sendable {
    private static let catalog: PeEvalCatalog = peEvalCatalog()

    public static var availableHarnesses: [String] { catalog.availableHarnesses }
    public static var availableEfforts: [String] { catalog.availableEfforts }
    public static var assertionKinds: [String] { catalog.assertionKinds }

    /// Formats a 0...1 ratio as a percentage with one decimal place (e.g., `0.875 -> "87.5%"`).
    public static func formatPercent(_ ratio: Double) -> String {
        peEvalFormatPercent(ratio: ratio)
    }

    /// Formats a signed ratio delta as a percentage with sign (e.g., `+12.5%`, `-5.0%`, `0.0%`).
    public static func formatDeltaPercent(_ delta: Double) -> String {
        peEvalFormatDeltaPercent(delta: delta)
    }

    /// Formats a duration in milliseconds (`420ms` below 1s, `1.42s` at or above 1s).
    public static func formatLatency(ms: Int64) -> String {
        peEvalFormatLatency(ms: ms)
    }

    /// Formats a signed latency delta in ms/s (e.g. `+120ms`, `-0.45s`, `0ms`).
    public static func formatDeltaLatency(ms: Int64) -> String {
        peEvalFormatDeltaLatency(ms: ms)
    }

    /// Formats a USD cost with four decimal places (`$0.0000` / `$0.0142`).
    public static func formatCostUSD(_ cost: Double) -> String {
        peEvalFormatCostUsd(cost: cost)
    }

    /// Formats a signed USD cost delta (`+$0.0042`, `-$0.0010`, `$0.0000`).
    public static func formatDeltaCostUSD(_ delta: Double) -> String {
        peEvalFormatDeltaCostUsd(delta: delta)
    }

    /// Maps a case comparison status to a semantic UI tone name.
    public static func comparisonTone(for status: String) -> String {
        peEvalComparisonTone(status: status)
    }

    /// Returns a human-readable label for an assertion kind.
    public static func assertionKindLabel(_ kind: String) -> String {
        peEvalAssertionKindLabel(kind: kind)
    }
}
