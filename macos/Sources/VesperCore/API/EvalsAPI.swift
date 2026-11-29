import Foundation

// MARK: - Models

public struct EvalAssertion: Codable, Sendable, Equatable, Hashable {
    public var kind: String
    public var value: String
    public var min: Double
    public var max: Double
    public var path: String
    public var weight: Double

    enum CodingKeys: String, CodingKey {
        case kind, value, min, max, path, weight
    }

    public init(
        kind: String,
        value: String = "",
        min: Double = 0,
        max: Double = 0,
        path: String = "",
        weight: Double = 0
    ) {
        self.kind = kind
        self.value = value
        self.min = min
        self.max = max
        self.path = path
        self.weight = weight
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        value = try c.decodeIfPresent(String.self, forKey: .value) ?? ""
        min = try c.decodeIfPresent(Double.self, forKey: .min) ?? 0
        max = try c.decodeIfPresent(Double.self, forKey: .max) ?? 0
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        weight = try c.decodeIfPresent(Double.self, forKey: .weight) ?? 0
    }
}

public struct EvalAssertionResult: Codable, Sendable, Equatable, Hashable {
    public var kind: String
    public var passed: Bool
    public var score: Double
    public var detail: String
    public var weight: Double
    public var skipped: Bool

    enum CodingKeys: String, CodingKey {
        case kind, passed, score, detail, weight, skipped
    }

    public init(
        kind: String = "",
        passed: Bool = false,
        score: Double = 0,
        detail: String = "",
        weight: Double = 1.0,
        skipped: Bool = false
    ) {
        self.kind = kind
        self.passed = passed
        self.score = score
        self.detail = detail
        self.weight = weight
        self.skipped = skipped
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        passed = try c.decodeIfPresent(Bool.self, forKey: .passed) ?? false
        score = try c.decodeIfPresent(Double.self, forKey: .score) ?? 0
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
        weight = try c.decodeIfPresent(Double.self, forKey: .weight) ?? 1.0
        skipped = try c.decodeIfPresent(Bool.self, forKey: .skipped) ?? false
    }
}

public struct EvalCase: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var prompt: String
    public var systemPrompt: String
    public var sourceChatId: String?
    public var sourceMessageSeq: Int
    public var expectedOutput: String
    public var assertions: [EvalAssertion]

    enum CodingKeys: String, CodingKey {
        case id, name, prompt, assertions
        case systemPrompt = "system_prompt"
        case sourceChatId = "source_chat_id"
        case sourceMessageSeq = "source_message_seq"
        case expectedOutput = "expected_output"
    }

    public init(
        id: String = "",
        name: String = "",
        prompt: String = "",
        systemPrompt: String = "",
        sourceChatId: String? = nil,
        sourceMessageSeq: Int = 0,
        expectedOutput: String = "",
        assertions: [EvalAssertion] = []
    ) {
        self.id = id
        self.name = name
        self.prompt = prompt
        self.systemPrompt = systemPrompt
        self.sourceChatId = sourceChatId
        self.sourceMessageSeq = sourceMessageSeq
        self.expectedOutput = expectedOutput
        self.assertions = assertions
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        prompt = try c.decodeIfPresent(String.self, forKey: .prompt) ?? ""
        systemPrompt = try c.decodeIfPresent(String.self, forKey: .systemPrompt) ?? ""
        sourceChatId = try c.decodeIfPresent(String.self, forKey: .sourceChatId)
        sourceMessageSeq = try c.decodeIfPresent(Int.self, forKey: .sourceMessageSeq) ?? 0
        expectedOutput = try c.decodeIfPresent(String.self, forKey: .expectedOutput) ?? ""
        assertions = try c.decodeIfPresent([EvalAssertion].self, forKey: .assertions) ?? []
    }
}

public struct EvalSuite: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var name: String
    public var description: String
    public var cases: [EvalCase]
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, name, description, cases
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        name: String = "",
        description: String = "",
        cases: [EvalCase] = [],
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.name = name
        self.description = description
        self.cases = cases
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        cases = try c.decodeIfPresent([EvalCase].self, forKey: .cases) ?? []
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct EvalSuitesResponse: Codable, Sendable, Equatable, Hashable {
    public var suites: [EvalSuite]

    enum CodingKeys: String, CodingKey {
        case suites
    }

    public init(suites: [EvalSuite] = []) {
        self.suites = suites
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        suites = try c.decodeIfPresent([EvalSuite].self, forKey: .suites) ?? []
    }
}

public struct EvalRunSummary: Codable, Sendable, Equatable, Hashable {
    public var totalCases: Int
    public var passedCases: Int
    public var failedCases: Int
    public var passRate: Double
    public var avgScore: Double
    public var avgLatencyMs: Double
    public var totalLatencyMs: Int64
    public var totalInputTokens: Int64
    public var totalOutputTokens: Int64
    public var totalCacheReadTokens: Int64
    public var totalTokens: Int64
    public var cacheHitRate: Double
    public var totalEstCostUsd: Double

    enum CodingKeys: String, CodingKey {
        case totalCases = "total_cases"
        case passedCases = "passed_cases"
        case failedCases = "failed_cases"
        case passRate = "pass_rate"
        case avgScore = "avg_score"
        case avgLatencyMs = "avg_latency_ms"
        case totalLatencyMs = "total_latency_ms"
        case totalInputTokens = "total_input_tokens"
        case totalOutputTokens = "total_output_tokens"
        case totalCacheReadTokens = "total_cache_read_tokens"
        case totalTokens = "total_tokens"
        case cacheHitRate = "cache_hit_rate"
        case totalEstCostUsd = "total_est_cost_usd"
    }

    public init(
        totalCases: Int = 0,
        passedCases: Int = 0,
        failedCases: Int = 0,
        passRate: Double = 0,
        avgScore: Double = 0,
        avgLatencyMs: Double = 0,
        totalLatencyMs: Int64 = 0,
        totalInputTokens: Int64 = 0,
        totalOutputTokens: Int64 = 0,
        totalCacheReadTokens: Int64 = 0,
        totalTokens: Int64 = 0,
        cacheHitRate: Double = 0,
        totalEstCostUsd: Double = 0
    ) {
        self.totalCases = totalCases
        self.passedCases = passedCases
        self.failedCases = failedCases
        self.passRate = passRate
        self.avgScore = avgScore
        self.avgLatencyMs = avgLatencyMs
        self.totalLatencyMs = totalLatencyMs
        self.totalInputTokens = totalInputTokens
        self.totalOutputTokens = totalOutputTokens
        self.totalCacheReadTokens = totalCacheReadTokens
        self.totalTokens = totalTokens
        self.cacheHitRate = cacheHitRate
        self.totalEstCostUsd = totalEstCostUsd
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        totalCases = try c.decodeIfPresent(Int.self, forKey: .totalCases) ?? 0
        passedCases = try c.decodeIfPresent(Int.self, forKey: .passedCases) ?? 0
        failedCases = try c.decodeIfPresent(Int.self, forKey: .failedCases) ?? 0
        passRate = try c.decodeIfPresent(Double.self, forKey: .passRate) ?? 0
        avgScore = try c.decodeIfPresent(Double.self, forKey: .avgScore) ?? 0
        avgLatencyMs = try c.decodeIfPresent(Double.self, forKey: .avgLatencyMs) ?? 0
        totalLatencyMs = try c.decodeIfPresent(Int64.self, forKey: .totalLatencyMs) ?? 0
        totalInputTokens = try c.decodeIfPresent(Int64.self, forKey: .totalInputTokens) ?? 0
        totalOutputTokens = try c.decodeIfPresent(Int64.self, forKey: .totalOutputTokens) ?? 0
        totalCacheReadTokens = try c.decodeIfPresent(Int64.self, forKey: .totalCacheReadTokens) ?? 0
        totalTokens = try c.decodeIfPresent(Int64.self, forKey: .totalTokens) ?? 0
        cacheHitRate = try c.decodeIfPresent(Double.self, forKey: .cacheHitRate) ?? 0
        totalEstCostUsd = try c.decodeIfPresent(Double.self, forKey: .totalEstCostUsd) ?? 0
    }
}

public struct EvalRun: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var suiteId: String
    public var label: String
    public var harness: String
    public var model: String
    public var effort: String
    public var personaId: String?
    public var status: String
    public var summary: EvalRunSummary
    public var errorText: String
    public var startedAt: String?
    public var completedAt: String?
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id, label, harness, model, effort, status, summary
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case suiteId = "suite_id"
        case personaId = "persona_id"
        case errorText = "error_text"
        case startedAt = "started_at"
        case completedAt = "completed_at"
        case createdAt = "created_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        suiteId: String = "",
        label: String = "",
        harness: String = "dry-run",
        model: String = "",
        effort: String = "",
        personaId: String? = nil,
        status: String = "completed",
        summary: EvalRunSummary = EvalRunSummary(),
        errorText: String = "",
        startedAt: String? = nil,
        completedAt: String? = nil,
        createdAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.suiteId = suiteId
        self.label = label
        self.harness = harness
        self.model = model
        self.effort = effort
        self.personaId = personaId
        self.status = status
        self.summary = summary
        self.errorText = errorText
        self.startedAt = startedAt
        self.completedAt = completedAt
        self.createdAt = createdAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        suiteId = try c.decodeIfPresent(String.self, forKey: .suiteId) ?? ""
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        harness = try c.decodeIfPresent(String.self, forKey: .harness) ?? ""
        model = try c.decodeIfPresent(String.self, forKey: .model) ?? ""
        effort = try c.decodeIfPresent(String.self, forKey: .effort) ?? ""
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
        summary = try c.decodeIfPresent(EvalRunSummary.self, forKey: .summary) ?? EvalRunSummary()
        errorText = try c.decodeIfPresent(String.self, forKey: .errorText) ?? ""
        startedAt = try c.decodeIfPresent(String.self, forKey: .startedAt)
        completedAt = try c.decodeIfPresent(String.self, forKey: .completedAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    }
}

public struct EvalRunsResponse: Codable, Sendable, Equatable, Hashable {
    public var runs: [EvalRun]

    enum CodingKeys: String, CodingKey {
        case runs
    }

    public init(runs: [EvalRun] = []) {
        self.runs = runs
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        runs = try c.decodeIfPresent([EvalRun].self, forKey: .runs) ?? []
    }
}

public struct EvalCaseResult: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var runId: String
    public var caseId: String
    public var caseName: String
    public var outputText: String
    public var passed: Bool
    public var score: Double
    public var assertionResults: [EvalAssertionResult]
    public var latencyMs: Int64
    public var inputTokens: Int64
    public var outputTokens: Int64
    public var cacheReadTokens: Int64
    public var estCostUsd: Double
    public var errorText: String
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id, passed, score
        case runId = "run_id"
        case caseId = "case_id"
        case caseName = "case_name"
        case outputText = "output_text"
        case assertionResults = "assertion_results"
        case latencyMs = "latency_ms"
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cacheReadTokens = "cache_read_tokens"
        case estCostUsd = "est_cost_usd"
        case errorText = "error_text"
        case createdAt = "created_at"
    }

    public init(
        id: String,
        runId: String = "",
        caseId: String = "",
        caseName: String = "",
        outputText: String = "",
        passed: Bool = false,
        score: Double = 0,
        assertionResults: [EvalAssertionResult] = [],
        latencyMs: Int64 = 0,
        inputTokens: Int64 = 0,
        outputTokens: Int64 = 0,
        cacheReadTokens: Int64 = 0,
        estCostUsd: Double = 0,
        errorText: String = "",
        createdAt: String = ""
    ) {
        self.id = id
        self.runId = runId
        self.caseId = caseId
        self.caseName = caseName
        self.outputText = outputText
        self.passed = passed
        self.score = score
        self.assertionResults = assertionResults
        self.latencyMs = latencyMs
        self.inputTokens = inputTokens
        self.outputTokens = outputTokens
        self.cacheReadTokens = cacheReadTokens
        self.estCostUsd = estCostUsd
        self.errorText = errorText
        self.createdAt = createdAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        runId = try c.decodeIfPresent(String.self, forKey: .runId) ?? ""
        caseId = try c.decodeIfPresent(String.self, forKey: .caseId) ?? ""
        caseName = try c.decodeIfPresent(String.self, forKey: .caseName) ?? ""
        outputText = try c.decodeIfPresent(String.self, forKey: .outputText) ?? ""
        passed = try c.decodeIfPresent(Bool.self, forKey: .passed) ?? false
        score = try c.decodeIfPresent(Double.self, forKey: .score) ?? 0
        assertionResults = try c.decodeIfPresent([EvalAssertionResult].self, forKey: .assertionResults) ?? []
        latencyMs = try c.decodeIfPresent(Int64.self, forKey: .latencyMs) ?? 0
        inputTokens = try c.decodeIfPresent(Int64.self, forKey: .inputTokens) ?? 0
        outputTokens = try c.decodeIfPresent(Int64.self, forKey: .outputTokens) ?? 0
        cacheReadTokens = try c.decodeIfPresent(Int64.self, forKey: .cacheReadTokens) ?? 0
        estCostUsd = try c.decodeIfPresent(Double.self, forKey: .estCostUsd) ?? 0
        errorText = try c.decodeIfPresent(String.self, forKey: .errorText) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    }
}

public struct EvalRunDetail: Codable, Sendable, Equatable, Hashable {
    public var run: EvalRun
    public var caseResults: [EvalCaseResult]

    enum CodingKeys: String, CodingKey {
        case run
        case caseResults = "case_results"
    }

    public init(run: EvalRun, caseResults: [EvalCaseResult] = []) {
        self.run = run
        self.caseResults = caseResults
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        run = try c.decode(EvalRun.self, forKey: .run)
        caseResults = try c.decodeIfPresent([EvalCaseResult].self, forKey: .caseResults) ?? []
    }
}

public struct EvalCaseComparison: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { caseId }
    public var caseId: String
    public var caseName: String
    public var status: String
    public var baselinePassed: Bool?
    public var candidatePassed: Bool?
    public var baselineScore: Double
    public var candidateScore: Double
    public var scoreDelta: Double
    public var latencyDeltaMs: Int64
    public var tokensDelta: Int64
    public var estCostDeltaUsd: Double

    enum CodingKeys: String, CodingKey {
        case status
        case caseId = "case_id"
        case caseName = "case_name"
        case baselinePassed = "baseline_passed"
        case candidatePassed = "candidate_passed"
        case baselineScore = "baseline_score"
        case candidateScore = "candidate_score"
        case scoreDelta = "score_delta"
        case latencyDeltaMs = "latency_delta_ms"
        case tokensDelta = "tokens_delta"
        case estCostDeltaUsd = "est_cost_delta_usd"
    }

    public init(
        caseId: String,
        caseName: String = "",
        status: String = "unchanged",
        baselinePassed: Bool? = nil,
        candidatePassed: Bool? = nil,
        baselineScore: Double = 0,
        candidateScore: Double = 0,
        scoreDelta: Double = 0,
        latencyDeltaMs: Int64 = 0,
        tokensDelta: Int64 = 0,
        estCostDeltaUsd: Double = 0
    ) {
        self.caseId = caseId
        self.caseName = caseName
        self.status = status
        self.baselinePassed = baselinePassed
        self.candidatePassed = candidatePassed
        self.baselineScore = baselineScore
        self.candidateScore = candidateScore
        self.scoreDelta = scoreDelta
        self.latencyDeltaMs = latencyDeltaMs
        self.tokensDelta = tokensDelta
        self.estCostDeltaUsd = estCostDeltaUsd
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        caseId = try c.decodeIfPresent(String.self, forKey: .caseId) ?? ""
        caseName = try c.decodeIfPresent(String.self, forKey: .caseName) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "unchanged"
        baselinePassed = try c.decodeIfPresent(Bool.self, forKey: .baselinePassed)
        candidatePassed = try c.decodeIfPresent(Bool.self, forKey: .candidatePassed)
        baselineScore = try c.decodeIfPresent(Double.self, forKey: .baselineScore) ?? 0
        candidateScore = try c.decodeIfPresent(Double.self, forKey: .candidateScore) ?? 0
        scoreDelta = try c.decodeIfPresent(Double.self, forKey: .scoreDelta) ?? 0
        latencyDeltaMs = try c.decodeIfPresent(Int64.self, forKey: .latencyDeltaMs) ?? 0
        tokensDelta = try c.decodeIfPresent(Int64.self, forKey: .tokensDelta) ?? 0
        estCostDeltaUsd = try c.decodeIfPresent(Double.self, forKey: .estCostDeltaUsd) ?? 0
    }
}

public struct EvalRunComparison: Codable, Sendable, Equatable, Hashable {
    public var baselineRun: EvalRun
    public var candidateRun: EvalRun
    public var baselineSummary: EvalRunSummary
    public var candidateSummary: EvalRunSummary
    public var passRateDelta: Double
    public var avgScoreDelta: Double
    public var avgLatencyMsDelta: Double
    public var totalTokensDelta: Int64
    public var cacheHitRateDelta: Double
    public var estCostUsdDelta: Double
    public var regressedCount: Int
    public var improvedCount: Int
    public var unchangedCount: Int
    public var newCaseCount: Int
    public var removedCaseCount: Int
    public var cases: [EvalCaseComparison]

    enum CodingKeys: String, CodingKey {
        case cases
        case baselineRun = "baseline_run"
        case candidateRun = "candidate_run"
        case baselineSummary = "baseline_summary"
        case candidateSummary = "candidate_summary"
        case passRateDelta = "pass_rate_delta"
        case avgScoreDelta = "avg_score_delta"
        case avgLatencyMsDelta = "avg_latency_ms_delta"
        case totalTokensDelta = "total_tokens_delta"
        case cacheHitRateDelta = "cache_hit_rate_delta"
        case estCostUsdDelta = "est_cost_usd_delta"
        case regressedCount = "regressed_count"
        case improvedCount = "improved_count"
        case unchangedCount = "unchanged_count"
        case newCaseCount = "new_case_count"
        case removedCaseCount = "removed_case_count"
    }

    public init(
        baselineRun: EvalRun,
        candidateRun: EvalRun,
        baselineSummary: EvalRunSummary = EvalRunSummary(),
        candidateSummary: EvalRunSummary = EvalRunSummary(),
        passRateDelta: Double = 0,
        avgScoreDelta: Double = 0,
        avgLatencyMsDelta: Double = 0,
        totalTokensDelta: Int64 = 0,
        cacheHitRateDelta: Double = 0,
        estCostUsdDelta: Double = 0,
        regressedCount: Int = 0,
        improvedCount: Int = 0,
        unchangedCount: Int = 0,
        newCaseCount: Int = 0,
        removedCaseCount: Int = 0,
        cases: [EvalCaseComparison] = []
    ) {
        self.baselineRun = baselineRun
        self.candidateRun = candidateRun
        self.baselineSummary = baselineSummary
        self.candidateSummary = candidateSummary
        self.passRateDelta = passRateDelta
        self.avgScoreDelta = avgScoreDelta
        self.avgLatencyMsDelta = avgLatencyMsDelta
        self.totalTokensDelta = totalTokensDelta
        self.cacheHitRateDelta = cacheHitRateDelta
        self.estCostUsdDelta = estCostUsdDelta
        self.regressedCount = regressedCount
        self.improvedCount = improvedCount
        self.unchangedCount = unchangedCount
        self.newCaseCount = newCaseCount
        self.removedCaseCount = removedCaseCount
        self.cases = cases
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        baselineRun = try c.decode(EvalRun.self, forKey: .baselineRun)
        candidateRun = try c.decode(EvalRun.self, forKey: .candidateRun)
        baselineSummary = try c.decodeIfPresent(EvalRunSummary.self, forKey: .baselineSummary) ?? EvalRunSummary()
        candidateSummary = try c.decodeIfPresent(EvalRunSummary.self, forKey: .candidateSummary) ?? EvalRunSummary()
        passRateDelta = try c.decodeIfPresent(Double.self, forKey: .passRateDelta) ?? 0
        avgScoreDelta = try c.decodeIfPresent(Double.self, forKey: .avgScoreDelta) ?? 0
        avgLatencyMsDelta = try c.decodeIfPresent(Double.self, forKey: .avgLatencyMsDelta) ?? 0
        totalTokensDelta = try c.decodeIfPresent(Int64.self, forKey: .totalTokensDelta) ?? 0
        cacheHitRateDelta = try c.decodeIfPresent(Double.self, forKey: .cacheHitRateDelta) ?? 0
        estCostUsdDelta = try c.decodeIfPresent(Double.self, forKey: .estCostUsdDelta) ?? 0
        regressedCount = try c.decodeIfPresent(Int.self, forKey: .regressedCount) ?? 0
        improvedCount = try c.decodeIfPresent(Int.self, forKey: .improvedCount) ?? 0
        unchangedCount = try c.decodeIfPresent(Int.self, forKey: .unchangedCount) ?? 0
        newCaseCount = try c.decodeIfPresent(Int.self, forKey: .newCaseCount) ?? 0
        removedCaseCount = try c.decodeIfPresent(Int.self, forKey: .removedCaseCount) ?? 0
        cases = try c.decodeIfPresent([EvalCaseComparison].self, forKey: .cases) ?? []
    }
}

public struct EvalCaptureChatResponse: Codable, Sendable, Equatable, Hashable {
    public var suite: EvalSuite
    public var evalCase: EvalCase

    enum CodingKeys: String, CodingKey {
        case suite
        case evalCase = "case"
    }

    public init(suite: EvalSuite, evalCase: EvalCase) {
        self.suite = suite
        self.evalCase = evalCase
    }
}

// MARK: - Request Bodies

public struct CreateEvalSuiteBody: Codable, Sendable, Equatable {
    public var name: String
    public var description: String
    public var cases: [EvalCase]

    public init(name: String, description: String = "", cases: [EvalCase] = []) {
        self.name = name
        self.description = description
        self.cases = cases
    }
}

public struct UpdateEvalSuiteBody: Codable, Sendable, Equatable {
    public var name: String?
    public var description: String?
    public var cases: [EvalCase]?

    public init(name: String? = nil, description: String? = nil, cases: [EvalCase]? = nil) {
        self.name = name
        self.description = description
        self.cases = cases
    }
}

public struct CaptureEvalChatBody: Codable, Sendable, Equatable {
    public var chatId: String
    public var messageSeq: Int
    public var name: String
    public var assertions: [EvalAssertion]

    enum CodingKeys: String, CodingKey {
        case name, assertions
        case chatId = "chat_id"
        case messageSeq = "message_seq"
    }

    public init(chatId: String, messageSeq: Int = 0, name: String = "", assertions: [EvalAssertion] = []) {
        self.chatId = chatId
        self.messageSeq = messageSeq
        self.name = name
        self.assertions = assertions
    }
}

public struct ExecuteEvalRunBody: Codable, Sendable, Equatable {
    public var label: String
    public var harness: String
    public var model: String
    public var effort: String
    public var personaId: String?

    enum CodingKeys: String, CodingKey {
        case label, harness, model, effort
        case personaId = "persona_id"
    }

    public init(
        label: String = "",
        harness: String = "dry-run",
        model: String = "",
        effort: String = "",
        personaId: String? = nil
    ) {
        self.label = label
        self.harness = harness
        self.model = model
        self.effort = effort
        self.personaId = personaId
    }
}

// MARK: - API Request Builders

public enum EvalsAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["evals"]])

    // --- Suites ---

    /// GET /api/v1/evals/suites
    public static func listSuites() -> APIRequest<EvalSuitesResponse> {
        APIRequest(
            method: "GET",
            template: "/evals/suites",
            path: "/api/v1/evals/suites",
            decode: .json
        )
    }

    /// POST /api/v1/evals/suites
    public static func createSuite(
        name: String,
        description: String = "",
        cases: [EvalCase] = []
    ) -> APIRequest<EvalSuite> {
        APIRequest(
            method: "POST",
            template: "/evals/suites",
            path: "/api/v1/evals/suites",
            body: .json(CreateEvalSuiteBody(name: name, description: description, cases: cases)),
            decode: .json
        )
    }

    /// GET /api/v1/evals/suites/{id}
    public static func getSuite(id: String) -> APIRequest<EvalSuite> {
        APIRequest(
            method: "GET",
            template: "/evals/suites/{id}",
            path: "/api/v1/evals/suites/\(APIPath.escape(id))",
            decode: .json
        )
    }

    /// PATCH /api/v1/evals/suites/{id}
    public static func updateSuite(
        id: String,
        name: String? = nil,
        description: String? = nil,
        cases: [EvalCase]? = nil
    ) -> APIRequest<EvalSuite> {
        APIRequest(
            method: "PATCH",
            template: "/evals/suites/{id}",
            path: "/api/v1/evals/suites/\(APIPath.escape(id))",
            body: .json(UpdateEvalSuiteBody(name: name, description: description, cases: cases)),
            decode: .json
        )
    }

    /// DELETE /api/v1/evals/suites/{id} (204 No Content)
    public static func deleteSuite(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/evals/suites/{id}",
            path: "/api/v1/evals/suites/\(APIPath.escape(id))",
            decode: .empty
        )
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
        APIRequest(
            method: "POST",
            template: "/evals/suites/{id}/capture-chat",
            path: "/api/v1/evals/suites/\(APIPath.escape(suiteId))/capture-chat",
            body: .json(CaptureEvalChatBody(chatId: chatId, messageSeq: messageSeq, name: name, assertions: assertions)),
            decode: .json
        )
    }

    // --- Runs ---

    /// GET /api/v1/evals/suites/{id}/runs
    public static func listRuns(suiteId: String) -> APIRequest<EvalRunsResponse> {
        APIRequest(
            method: "GET",
            template: "/evals/suites/{id}/runs",
            path: "/api/v1/evals/suites/\(APIPath.escape(suiteId))/runs",
            decode: .json
        )
    }

    /// POST /api/v1/evals/suites/{id}/runs
    public static func executeRun(
        suiteId: String,
        label: String = "",
        harness: String = "dry-run",
        model: String = "",
        effort: String = "",
        personaId: String? = nil
    ) -> APIRequest<EvalRunDetail> {
        APIRequest(
            method: "POST",
            template: "/evals/suites/{id}/runs",
            path: "/api/v1/evals/suites/\(APIPath.escape(suiteId))/runs",
            body: .json(ExecuteEvalRunBody(label: label, harness: harness, model: model, effort: effort, personaId: personaId)),
            decode: .json
        )
    }

    /// GET /api/v1/evals/runs/{runId}
    public static func getRun(runId: String) -> APIRequest<EvalRunDetail> {
        APIRequest(
            method: "GET",
            template: "/evals/runs/{runId}",
            path: "/api/v1/evals/runs/\(APIPath.escape(runId))",
            decode: .json
        )
    }

    /// DELETE /api/v1/evals/runs/{runId} (204 No Content)
    public static func deleteRun(runId: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/evals/runs/{runId}",
            path: "/api/v1/evals/runs/\(APIPath.escape(runId))",
            decode: .empty
        )
    }

    // --- Comparison ---

    /// GET /api/v1/evals/compare?baseline=...&candidate=...
    public static func compareRuns(baselineId: String, candidateId: String) -> APIRequest<EvalRunComparison> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "baseline", baselineId)
        APIQuery.append(&params, "candidate", candidateId)
        return APIRequest(
            method: "GET",
            template: "/evals/compare",
            path: "/api/v1/evals/compare",
            query: params,
            decode: .json
        )
    }
}

// MARK: - Pure Logic Helpers

public enum EvalsLogic: Sendable {
    public static let availableHarnesses: [String] = [
        "claude-code",
        "codex",
        "antigravity",
        "local",
        "dry-run",
    ]

    public static let availableEfforts: [String] = [
        "",
        "low",
        "medium",
        "high",
    ]

    public static let assertionKinds: [String] = [
        "contains",
        "not_contains",
        "regex",
        "exact",
        "json_valid",
        "json_path_equals",
        "max_latency_ms",
        "max_tokens",
        "min_length",
        "max_length",
        "word_count_range",
        "rubric",
    ]

    /// Formats a 0...1 ratio as a percentage with one decimal place (e.g., `0.875 -> "87.5%"`).
    public static func formatPercent(_ ratio: Double) -> String {
        guard ratio.isFinite else { return "0.0%" }
        let clamped = max(0, min(1, ratio))
        return String(format: "%.1f%%", clamped * 100.0)
    }

    /// Formats a signed ratio delta as a percentage with sign (e.g., `+12.5%`, `-5.0%`, `0.0%`).
    public static func formatDeltaPercent(_ delta: Double) -> String {
        guard delta.isFinite else { return "0.0%" }
        let pct = delta * 100.0
        if abs(pct) < 0.05 {
            return "0.0%"
        }
        if pct > 0 {
            return String(format: "+%.1f%%", pct)
        }
        return String(format: "%.1f%%", pct)
    }

    /// Formats a duration in milliseconds (`420ms` below 1s, `1.42s` at or above 1s).
    public static func formatLatency(ms: Int64) -> String {
        let absMs = ms == Int64.min ? Int64.max : abs(ms)
        let sign = ms < 0 ? "-" : ""
        if absMs < 1000 {
            return "\(sign)\(absMs)ms"
        }
        return String(format: "%@%.2fs", sign, Double(absMs) / 1000.0)
    }

    /// Formats a signed latency delta in ms/s (e.g. `+120ms`, `-0.45s`, `0ms`).
    public static func formatDeltaLatency(ms: Int64) -> String {
        if ms == 0 { return "0ms" }
        let prefix = ms > 0 ? "+" : ""
        return prefix + formatLatency(ms: ms)
    }

    /// Formats a USD cost with four decimal places (`$0.0000` / `$0.0142`).
    public static func formatCostUSD(_ cost: Double) -> String {
        guard cost.isFinite else { return "$0.0000" }
        if cost < 0 {
            return String(format: "-$%.4f", abs(cost))
        }
        return String(format: "$%.4f", cost)
    }

    /// Formats a signed USD cost delta (`+$0.0042`, `-$0.0010`, `$0.0000`).
    public static func formatDeltaCostUSD(_ delta: Double) -> String {
        guard delta.isFinite else { return "$0.0000" }
        if abs(delta) < 0.00005 {
            return "$0.0000"
        }
        if delta > 0 {
            return String(format: "+$%.4f", delta)
        }
        return String(format: "-$%.4f", abs(delta))
    }

    /// Maps a case comparison status to a semantic UI tone name.
    public static func comparisonTone(for status: String) -> String {
        switch status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "improved": return "done"
        case "regressed": return "blocked"
        case "new_case": return "accent"
        default: return "muted"
        }
    }

    /// Returns a human-readable label for an assertion kind.
    public static func assertionKindLabel(_ kind: String) -> String {
        switch kind.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "contains": return "Contains"
        case "not_contains": return "Not Contains"
        case "regex": return "Regex"
        case "exact": return "Exact Match"
        case "json_valid": return "Valid JSON"
        case "json_path_equals": return "JSON Path"
        case "max_latency_ms": return "Max Latency"
        case "max_tokens": return "Max Tokens"
        case "min_length": return "Min Length"
        case "max_length": return "Max Length"
        case "word_count_range": return "Word Count"
        case "rubric": return "LLM Rubric"
        default:
            let cleaned = kind.replacingOccurrences(of: "_", with: " ").trimmingCharacters(in: .whitespacesAndNewlines)
            return cleaned.isEmpty ? "Assertion" : cleaned.capitalized
        }
    }
}
