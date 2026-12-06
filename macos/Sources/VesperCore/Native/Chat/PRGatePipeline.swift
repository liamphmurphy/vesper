import Foundation

/// The push card's view of PR quality gates as one pipeline: the turn's own
/// run_pr_gates self-check, staging's confirmation of it, then the push.
///
/// Staging always re-runs the fast checks and reuses slow ones only on the
/// exact commit the self-check verified, so showing both stages side by side
/// (and why staging re-ran, when it did) keeps a reuse from looking like a
/// duplicate run.
public struct PRGatePipeline: Sendable, Equatable {
    public enum Tone: Sendable, Equatable {
        case pending, running, passed, failed, warning
    }

    public struct Stage: Sendable, Equatable, Identifiable {
        public let id: String
        public let title: String
        public let detail: String
        public let tone: Tone
    }

    public struct Cell: Sendable, Equatable {
        public let status: ChatPRGateCheckStatus
        public let label: String
        public let reused: Bool
    }

    public struct Row: Sendable, Equatable, Identifiable {
        public let id: String
        public let name: String
        /// Nil when the self-check didn't evaluate this gate.
        public let selfCheck: Cell?
        public let staging: Cell
    }

    public let stages: [Stage]
    public let rows: [Row]
    /// Why staging re-ran slow gates the self-check had passed, if it did.
    public let missReason: String?

    /// Builds the pipeline for a staging report that carries a self-check,
    /// or returns nil (older reports, or no run_pr_gates this turn) so the
    /// card falls back to the plain checklist.
    public init?(report: API.PRGateReport, pushState: API.PushRequest.State?) {
        guard let selfCheck = report.selfCheck else { return nil }
        let miss = report.reuseMissReason.flatMap { $0.isEmpty ? nil : $0 }
        let checks = report.checks.map(ChatPRGateCheck.init(from:))
        let stagingRunning = report.status == .running || report.runningCount > 0
            || checks.contains { $0.status == .running || $0.status == .pending }

        missReason = miss
        stages = [
            Self.selfCheckStage(selfCheck),
            Self.stagingStage(report: report, checks: checks, running: stagingRunning, miss: miss),
            Self.pushStage(pushState: pushState, gatesFailed: report.failedCount > 0),
        ]
        rows = checks.map { check in
            let gate = selfCheck.checks.first { $0.id == check.id }
            return Row(
                id: check.id,
                name: check.name,
                selfCheck: gate.map(Self.selfCheckCell),
                staging: Self.stagingCell(check, selfCheckPassed: gate?.status == .passed)
            )
        }
    }

    // MARK: Stages

    static func selfCheckStage(_ s: API.PRGateSelfCheck) -> Stage {
        var parts = ["run_pr_gates", "\(s.passedCount)/\(s.totalCount)"]
        if let ms = s.durationMs, ms > 0 { parts.append(duration(ms)) }
        let tone: Tone = s.status == .passed ? .passed
            : s.status == .failed ? .failed
            : s.status == .running ? .running
            : .pending
        return Stage(id: "self_check", title: "1 · Self-check", detail: parts.joined(separator: " · "), tone: tone)
    }

    static func stagingStage(report: API.PRGateReport, checks: [ChatPRGateCheck], running: Bool, miss: String?) -> Stage {
        let total = max(report.totalCount, checks.count)
        let done = report.passedCount + report.failedCount + report.skippedCount
        if report.gatesSkipped == true {
            return Stage(id: "staging", title: "2 · Staging confirm", detail: "gates skipped at your request", tone: .warning)
        }
        if let miss {
            let tone: Tone = report.failedCount > 0 ? .failed : .warning
            let detail = running ? "\(done)/\(total) · \(miss)" : miss
            return Stage(id: "staging", title: "2 · Staging re-run", detail: detail, tone: tone)
        }
        if running {
            let reused = checks.filter(\.reused).count
            let detail = reused > 0 ? "same commit · \(reused) reused so far" : "confirming the self-check · \(done)/\(total)"
            return Stage(id: "staging", title: "2 · Staging confirm", detail: detail, tone: .running)
        }
        if report.failedCount > 0 {
            return Stage(id: "staging", title: "2 · Staging confirm", detail: "\(report.failedCount) of \(total) failed", tone: .failed)
        }
        var parts: [String] = []
        let reused = checks.filter(\.reused).count
        if reused > 0 {
            parts = ["same commit", "\(reused) reused"]
        } else {
            parts = ["\(report.passedCount)/\(total) passed"]
        }
        if let ms = report.durationMs, ms > 0 { parts.append(duration(ms)) }
        return Stage(id: "staging", title: "2 · Staging confirm", detail: parts.joined(separator: " · "), tone: .passed)
    }

    static func pushStage(pushState: API.PushRequest.State?, gatesFailed: Bool) -> Stage {
        func stage(_ detail: String, _ tone: Tone) -> Stage {
            Stage(id: "push", title: "3 · Push", detail: detail, tone: tone)
        }
        guard let pushState else { return stage("after staging", .pending) }
        if pushState == .pending {
            return gatesFailed ? stage("blocked by failed gates", .failed) : stage("waiting for your approval", .pending)
        }
        if pushState == .pushing { return stage("pushing…", .running) }
        if pushState == .pushed { return stage("pushed", .passed) }
        if pushState == .declined { return stage("declined", .pending) }
        if pushState == .failed { return stage("push failed", .failed) }
        return stage("after staging", .pending)
    }

    // MARK: Cells

    static func selfCheckCell(_ g: API.PRGateSelfCheckGate) -> Cell {
        let status = ChatPRGateCheckStatus(rawValue: g.status.rawValue) ?? .pending
        let label: String
        switch status {
        case .passed, .failed:
            label = g.durationMs.map(duration) ?? status.rawValue
        default:
            label = status.rawValue
        }
        return Cell(status: status, label: label, reused: false)
    }

    static func stagingCell(_ check: ChatPRGateCheck, selfCheckPassed: Bool) -> Cell {
        switch check.status {
        case .running:
            let label = check.progressLabel.flatMap { $0.isEmpty ? nil : $0 } ?? "running…"
            return Cell(status: .running, label: label, reused: false)
        case .pending:
            return Cell(status: .pending, label: "queued", reused: false)
        case .skipped:
            return Cell(status: .skipped, label: "skipped", reused: false)
        case .failed:
            return Cell(status: .failed, label: "failed", reused: false)
        case .passed:
            if check.reused {
                return Cell(status: .passed, label: "reused", reused: true)
            }
            let ms = check.durationMs.map(duration)
            if check.tier == 1 && selfCheckPassed {
                return Cell(status: .passed, label: ms.map { "re-checked · \($0)" } ?? "re-checked", reused: false)
            }
            return Cell(status: .passed, label: ms ?? "passed", reused: false)
        }
    }

    public static func duration(_ ms: Int) -> String {
        if ms < 1000 { return "\(ms)ms" }
        let secs = Double(ms) / 1000.0
        if secs < 60 { return String(format: "%.1fs", secs) }
        return "\(Int(secs) / 60)m \(Int(secs) % 60)s"
    }

    /// Short form of a commit SHA for display.
    public static func shortSHA(_ sha: String?) -> String? {
        guard let sha, !sha.isEmpty else { return nil }
        return String(sha.prefix(7))
    }
}
