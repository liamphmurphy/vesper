import Foundation
import VesperClient

/// Unified view model for the step-by-step PR quality gates pipeline across all
/// phases: live mid-turn `run_pr_gates` self-check, post-turn push staging
/// confirmation/re-run, and the final push receipt.
public typealias PRGatePipeline = CcChatPrGatePipeline

extension CcChatPrGatePipeline {
    public typealias Tone = CcChatPrGateTone
    public typealias Stage = CcChatPrGateStage
    /// One gate's outcome in one stage's column.
    public typealias Cell = CcChatPrGateCell
    /// One gate across the stages; `selfCheck` is nil when no self-check evaluated it, `staging`
    /// while only Stage 1 (`run_pr_gates`) is active and staging hasn't started yet.
    public typealias Row = CcChatPrGateRow

    /// Builds the 3-stage pipeline while `run_pr_gates` is executing (or just
    /// finished) mid-turn, before `request_push` creates a push request.
    public init(liveState: ChatPRGateLiveState) {
        self = ccChatPrGatePipelineFromLive(live: liveState)
    }

    /// Builds the unified pipeline for a push request's gate report.
    public init(
        report: API.PRGateReport,
        pushState: API.PushRequest.State?,
        liveSelfCheck: ChatPRGateLiveState? = nil
    ) {
        let rustReport = CcChatPrGateReportInput(
            status: taPrGateCheckStatusFromRaw(raw: report.status.rawValue),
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
            checks: report.checks.map(ChatPRGateCheck.init(from:)),
            selfCheck: report.selfCheck.map { sc in
                CcChatPrGateSelfCheckInput(
                    status: taPrGateCheckStatusFromRaw(raw: sc.status.rawValue),
                    passedCount: Int64(sc.passedCount),
                    totalCount: Int64(sc.totalCount),
                    durationMs: sc.durationMs.map(Int64.init),
                    checks: sc.checks.map { g in
                        CcChatPrGateSelfCheckGateInput(
                            id: g.id,
                            status: taPrGateCheckStatusFromRaw(raw: g.status.rawValue),
                            durationMs: g.durationMs.map(Int64.init)
                        )
                    }
                )
            }
        )
        self = ccChatPrGatePipelineFromReport(
            report: rustReport,
            pushStateRaw: pushState?.rawValue,
            liveSelfCheck: liveSelfCheck
        )
    }

    public func poolBadge(for checkId: String) -> String? {
        rows.first(where: { $0.id == checkId })?.poolBadge
    }
}

extension CcChatPrGateRow: Identifiable {}

extension CcChatPrGateStage: Identifiable {}
