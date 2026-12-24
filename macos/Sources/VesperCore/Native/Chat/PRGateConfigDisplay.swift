import Foundation
import VesperClient

/// Pure helpers for persona PR quality gate presets and repository rule inspection.
public enum PRGateConfigDisplay {
    public static func isInconclusiveEnvironmentReport(_ report: API.PRGateReport?) -> Bool {
        guard let report else { return false }
        if report.verdict?.caseInsensitiveCompare("inconclusive") == .orderedSame {
            return true
        }
        let errCount = report.errorCount ?? report.checks.filter {
            $0.outcome?.caseInsensitiveCompare("error") == .orderedSame
        }.count
        let codeFailCount = report.checks.filter {
            $0.status == .failed && $0.outcome?.caseInsensitiveCompare("error") != .orderedSame
        }.count
        return errCount > 0 && (report.failedCount == 0 || codeFailCount == 0)
    }

    public static func canRemediateGates(_ report: API.PRGateReport?) -> Bool {
        guard let report else { return false }
        if isInconclusiveEnvironmentReport(report) || (report.errorCount ?? 0) > 0 {
            return false
        }
        return ccChatPrGateCanRemediate(
            statusIsFailed: report.status == .failed,
            failedCount: Int64(report.failedCount)
        )
    }

    public static func remediationStatusLabel(for report: API.PRGateReport) -> String? {
        ccChatPrGateRemediationStatusLabel(
            statusRaw: report.status.rawValue,
            remediationAttempt: report.remediationAttempt.map(Int64.init),
            maxRemediationAttempts: report.maxRemediationAttempts.map(Int64.init)
        )
    }
}
