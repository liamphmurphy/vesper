import Foundation
import VesperClient

/// Unified view model for the step-by-step PR quality gates pipeline across all
/// phases: live mid-turn `run_pr_gates` self-check, post-turn push staging
/// confirmation/re-run, and the final push receipt (`chat::pr_gate_pipeline`).
public typealias PRGatePipeline = CcChatPrGatePipeline

extension CcChatPrGatePipeline {
    public typealias Tone = CcChatPrGateTone
    public typealias Stage = CcChatPrGateStage
    public typealias Cell = CcChatPrGateCell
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
        func status(_ raw: String) -> ChatPRGateCheckStatus { ChatPRGateCheckStatus(rawValue: raw) ?? .pending }
        let rustReport = CcChatPrGateReportInput(
            status: status(report.status.rawValue),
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
                    status: status(sc.status.rawValue),
                    passedCount: Int64(sc.passedCount),
                    totalCount: Int64(sc.totalCount),
                    durationMs: sc.durationMs.map(Int64.init),
                    checks: sc.checks.map { g in
                        CcChatPrGateSelfCheckGateInput(
                            id: g.id,
                            status: status(g.status.rawValue),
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

    public static func duration(_ ms: Int) -> String {
        ccChatPrGateDuration(ms: Int64(ms))
    }

    /// Short form of a commit SHA for display.
    public static func shortSHA(_ sha: String?) -> String? {
        ccChatPrGateShortSha(sha: sha)
    }
}

extension CcChatPrGateStage: Identifiable {}
extension CcChatPrGateRow: Identifiable {}
