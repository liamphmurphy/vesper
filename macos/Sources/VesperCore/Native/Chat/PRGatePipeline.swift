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
        public let label: String
        public let reused: Bool

        fileprivate init(_ rust: CcChatPrGateCell) {
            self.status = PRGatePipeline.mapCheckStatus(rust.status)
            self.label = rust.label
            self.reused = rust.reused
        }
    }

    public struct Row: Sendable, Equatable, Identifiable {
        public let id: String
        public let name: String
        /// Nil when no self-check evaluated this gate.
        public let selfCheck: Cell?
        /// Nil while only Stage 1 (`run_pr_gates`) is active and staging hasn't started yet.
        public let staging: Cell?

        fileprivate init(_ rust: CcChatPrGateRow) {
            self.id = rust.id
            self.name = rust.name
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

    /// Builds the 3-stage pipeline while `run_pr_gates` is executing (or just
    /// finished) mid-turn, before `request_push` creates a push request.
    public init(liveState: ChatPRGateLiveState) {
        let rust = ccChatPrGatePipelineFromLive(live: Self.rustLiveState(liveState))
        self.stages = rust.stages
        self.rows = rust.rows.map(Row.init)
        self.hasSelfCheck = rust.hasSelfCheck
        self.missReason = rust.missReason
    }

    /// Builds the unified pipeline for a push request's gate report.
    public init(
        report: API.PRGateReport,
        pushState: API.PushRequest.State?,
        liveSelfCheck: ChatPRGateLiveState? = nil
    ) {
        let checks = report.checks.map(ChatPRGateCheck.init(from:))
        let blockingFailed = max(
            report.failedCount + (report.errorCount ?? 0),
            checks.filter { $0.status == .failed }.count
        )
        let rustReport = CcChatPrGateReportInput(
            status: Self.rustStatus(raw: report.status.rawValue),
            durationMs: report.durationMs.map(Int64.init),
            passedCount: Int64(report.passedCount),
            failedCount: Int64(blockingFailed),
            skippedCount: Int64(report.skippedCount),
            runningCount: Int64(report.runningCount),
            totalCount: Int64(report.totalCount),
            gatesSkipped: report.gatesSkipped == true,
            reuseMissReason: report.reuseMissReason,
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
        self.stages = rust.stages
        self.rows = rust.rows.map(Row.init)
        self.hasSelfCheck = rust.hasSelfCheck
        self.missReason = rust.missReason
    }

    public static func duration(_ ms: Int) -> String {
        ccChatPrGateDuration(ms: Int64(ms))
    }

    /// Short form of a commit SHA for display.
    public static func shortSHA(_ sha: String?) -> String? {
        ccChatPrGateShortSha(sha: sha)
    }

    private static func rustLiveState(_ s: ChatPRGateLiveState) -> CcChatPrGateLiveStateInput {
        let blockingFailed = max(s.failedCount, s.checks.filter { $0.status == .failed }.count)
        let completed = max(s.completedCount, s.passedCount + blockingFailed + s.skippedCount)
        return CcChatPrGateLiveStateInput(
            isRunning: s.isRunning,
            durationMs: s.durationMs.map(Int64.init),
            passedCount: Int64(s.passedCount),
            failedCount: Int64(blockingFailed),
            completedCount: Int64(completed),
            totalCount: Int64(s.totalCount),
            checks: s.checks.map(Self.rustCheck)
        )
    }

    private static func rustCheck(_ c: ChatPRGateCheck) -> CcChatPrGateCheckInput {
        CcChatPrGateCheckInput(
            id: c.id,
            name: c.name,
            tier: Int64(c.tier),
            status: rustStatus(c.status),
            durationMs: c.durationMs.map(Int64.init),
            reused: c.reused,
            progressLabel: c.progressLabel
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
