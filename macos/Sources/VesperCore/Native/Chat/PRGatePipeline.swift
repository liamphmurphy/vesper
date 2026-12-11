import Foundation
import VesperClient

/// Unified view model for the step-by-step PR quality gates pipeline across all
/// phases: live mid-turn `run_pr_gates` self-check, post-turn push staging
/// confirmation/re-run, and the final push receipt.
public struct PRGatePipeline: Sendable, Equatable {
    public typealias Tone = CcChatPrGateTone
    public typealias Stage = CcChatPrGateStage

    public struct Cell: Sendable, Equatable {
        public let status: ChatPRGateCheckStatus
        public let tone: Tone
        public let label: String
        public let reused: Bool
        public let isError: Bool
        public let isDeferred: Bool

        fileprivate init(_ rust: CcChatPrGateCell) {
            self.status = PRGatePipeline.mapCheckStatus(rust.status)
            self.tone = rust.tone
            self.label = rust.label
            self.reused = rust.reused
            self.isError = rust.isError
            self.isDeferred = rust.isDeferred
        }
    }

    public struct Row: Sendable, Equatable, Identifiable {
        public let id: String
        public let name: String
        public let tier: Int
        public let poolBadge: String?
        public let isError: Bool
        public let isDeferred: Bool
        /// Nil when no self-check evaluated this gate.
        public let selfCheck: Cell?
        /// Nil while only Stage 1 (`run_pr_gates`) is active and staging hasn't started yet.
        public let staging: Cell?

        fileprivate init(_ rust: CcChatPrGateRow) {
            self.id = rust.id
            self.name = rust.name
            self.tier = Int(rust.tier)
            self.poolBadge = rust.poolBadge
            self.isError = rust.isError
            self.isDeferred = rust.isDeferred
            self.selfCheck = rust.selfCheck.map(Cell.init)
            self.staging = rust.staging.map(Cell.init)
        }
    }

    public let stages: [Stage]
    public let rows: [Row]
    /// True whenever the pipeline includes Stage 1 (`run_pr_gates` self-check) and the SELF-CHECK grid column.
    public let hasSelfCheck: Bool
    /// Why staging re-ran slow gates the self-check had passed, if it did.
    public let missReason: String?
    /// True when no code checks failed (`codeFailedCount == 0`) and at least one capability/infra error occurred.
    public let isInconclusive: Bool
    public let codeFailedCount: Int
    public let errorCount: Int
    public let cachedCount: Int
    public let deferredCount: Int
    public let deferredNames: [String]
    public let fastPassedCount: Int
    public let fastPassedDurationMs: Int?
    public let fastPassedLabels: [String]
    public let activePoolCount: Int
    public let settledSummary: String

    private init(rust: CcChatPrGatePipeline) {
        self.stages = rust.stages
        self.rows = rust.rows.map(Row.init)
        self.hasSelfCheck = rust.hasSelfCheck
        self.missReason = rust.missReason
        self.isInconclusive = rust.isInconclusive
        self.codeFailedCount = Int(rust.codeFailedCount)
        self.errorCount = Int(rust.errorCount)
        self.cachedCount = Int(rust.cachedCount)
        self.deferredCount = Int(rust.deferredCount)
        self.deferredNames = rust.deferredNames
        self.fastPassedCount = Int(rust.fastPassedCount)
        self.fastPassedDurationMs = rust.fastPassedDurationMs.map(Int.init)
        self.fastPassedLabels = rust.fastPassedLabels
        self.activePoolCount = Int(rust.activePoolCount)
        self.settledSummary = rust.settledSummary
    }

    /// Builds the 3-stage pipeline while `run_pr_gates` is executing (or just
    /// finished) mid-turn, before `request_push` creates a push request.
    public init(liveState: ChatPRGateLiveState) {
        let rust = ccChatPrGatePipelineFromLive(live: Self.rustLiveState(liveState))
        self.init(rust: rust)
    }

    /// Builds the unified pipeline for a push request's gate report.
    public init(
        report: API.PRGateReport,
        pushState: API.PushRequest.State?,
        liveSelfCheck: ChatPRGateLiveState? = nil
    ) {
        let checks = report.checks.map(ChatPRGateCheck.init(from:))
        let rustReport = CcChatPrGateReportInput(
            status: Self.rustStatus(raw: report.status.rawValue),
            durationMs: report.durationMs.map(Int64.init),
            passedCount: Int64(report.passedCount),
            failedCount: Int64(report.failedCount),
            skippedCount: Int64(report.skippedCount),
            runningCount: Int64(report.runningCount),
            totalCount: Int64(report.totalCount),
            gatesSkipped: report.gatesSkipped == true,
            reuseMissReason: report.reuseMissReason,
            verdict: report.verdict,
            errorCount: Int64(report.errorCount ?? 0),
            deferredCount: Int64(report.deferredCount ?? 0),
            checks: checks.map(Self.rustCheck),
            selfCheck: report.selfCheck.map { sc in
                CcChatPrGateSelfCheckInput(
                    status: Self.rustStatus(raw: sc.status.rawValue),
                    passedCount: Int64(sc.passedCount),
                    totalCount: Int64(sc.totalCount),
                    durationMs: sc.durationMs.map(Int64.init),
                    checks: sc.checks.map { g in
                        CcChatPrGateSelfCheckGateInput(
                            id: g.id,
                            status: Self.rustStatus(raw: g.status.rawValue),
                            durationMs: g.durationMs.map(Int64.init)
                        )
                    }
                )
            }
        )
        let rust = ccChatPrGatePipelineFromReport(
            report: rustReport,
            pushStateRaw: pushState?.rawValue,
            liveSelfCheck: liveSelfCheck.map(Self.rustLiveState)
        )
        self.init(rust: rust)
    }

    public func poolBadge(for checkId: String) -> String? {
        rows.first(where: { $0.id == checkId })?.poolBadge
    }

    public static func duration(_ ms: Int) -> String {
        ccChatPrGateDuration(ms: Int64(ms))
    }

    /// Short form of a commit SHA for display.
    public static func shortSHA(_ sha: String?) -> String? {
        ccChatPrGateShortSha(sha: sha)
    }

    private static func rustLiveState(_ s: ChatPRGateLiveState) -> CcChatPrGateLiveStateInput {
        CcChatPrGateLiveStateInput(
            isRunning: s.isRunning,
            durationMs: s.durationMs.map(Int64.init),
            passedCount: Int64(s.passedCount),
            failedCount: Int64(s.failedCount),
            completedCount: Int64(s.completedCount),
            totalCount: Int64(s.totalCount),
            verdict: s.verdict,
            errorCount: Int64(s.errorCount),
            deferredCount: Int64(s.deferredCount),
            checks: s.checks.map(Self.rustCheck)
        )
    }

    private static func rustCheck(_ c: ChatPRGateCheck) -> CcChatPrGateCheckInput {
        let nonDeferredNames = c.subcommands
            .filter { !$0.isDeferredToCI }
            .map(\.name)
        let deferredSubs = c.subcommands
            .filter(\.isDeferredToCI)
            .map(\.name)
        return CcChatPrGateCheckInput(
            id: c.id,
            name: c.name,
            tier: Int64(c.tier),
            status: rustStatus(c.status),
            durationMs: c.durationMs.map(Int64.init),
            reused: c.reused,
            progressLabel: c.progressLabel,
            command: c.command,
            outcome: c.outcome,
            causeCode: c.causeCode,
            retried: c.retried,
            subcommandNames: nonDeferredNames,
            deferredSubcommands: deferredSubs
        )
    }

    private static func rustStatus(_ status: ChatPRGateCheckStatus) -> CcChatPrGateCheckStatus {
        switch status {
        case .pending: .pending
        case .running: .running
        case .passed: .passed
        case .failed: .failed
        case .skipped: .skipped
        }
    }

    private static func rustStatus(raw: String) -> CcChatPrGateCheckStatus {
        switch raw {
        case "running": .running
        case "passed": .passed
        case "failed": .failed
        case "skipped": .skipped
        default: .pending
        }
    }

    private static func mapCheckStatus(_ rust: CcChatPrGateCheckStatus) -> ChatPRGateCheckStatus {
        switch rust {
        case .pending: .pending
        case .running: .running
        case .passed: .passed
        case .failed: .failed
        case .skipped: .skipped
        }
    }
}

extension CcChatPrGateStage: Identifiable {}
