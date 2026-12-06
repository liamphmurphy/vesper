import Foundation

/// Unified view model for the step-by-step PR quality gates pipeline across all
/// phases: live mid-turn `run_pr_gates` self-check, post-turn push staging
/// confirmation/re-run, and the final push receipt.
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
        /// Nil when no self-check evaluated this gate.
        public let selfCheck: Cell?
        /// Nil while only Stage 1 (`run_pr_gates`) is active and staging hasn't started yet.
        public let staging: Cell?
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
        hasSelfCheck = true
        missReason = nil
        stages = [
            Self.liveSelfCheckStage(liveState),
            Stage(
                id: "staging",
                title: "2 · Staging confirm",
                detail: liveState.failedCount > 0 ? "fix failed gates first" : "after self-check",
                tone: .pending
            ),
            Stage(id: "push", title: "3 · Push", detail: "after staging", tone: .pending),
        ]
        rows = liveState.checks.map { check in
            Row(
                id: check.id,
                name: check.name,
                selfCheck: Self.liveSelfCheckCell(check),
                staging: nil
            )
        }
    }

    /// Builds the unified pipeline for a push request's gate report.
    ///
    /// Uses `report.selfCheck` when present; during the brief window after
    /// `request_push` creates a staging push request (before staging persists
    /// `self_check`), `liveSelfCheck` bridges Stage 1 so the card transitions
    /// seamlessly without falling back or duplicating. When no self-check ran,
    /// builds a 2-stage (`1 · Staging gates` → `2 · Push`) pipeline.
    public init(
        report: API.PRGateReport,
        pushState: API.PushRequest.State?,
        liveSelfCheck: ChatPRGateLiveState? = nil
    ) {
        let miss = report.reuseMissReason.flatMap { $0.isEmpty ? nil : $0 }
        let checks = report.checks.map(ChatPRGateCheck.init(from:))
        let stagingRunning = report.status == .running || report.runningCount > 0
            || checks.contains { $0.status == .running || $0.status == .pending }

        if let selfCheck = report.selfCheck {
            hasSelfCheck = true
            missReason = miss
            stages = [
                Self.selfCheckStage(selfCheck),
                Self.stagingStage(number: 2, report: report, checks: checks, running: stagingRunning, miss: miss, hasSelfCheck: true),
                Self.pushStage(number: 3, pushState: pushState, gatesFailed: report.failedCount > 0),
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
        } else if let liveSelfCheck {
            hasSelfCheck = true
            missReason = miss
            stages = [
                Self.liveSelfCheckStage(liveSelfCheck),
                Self.stagingStage(number: 2, report: report, checks: checks, running: stagingRunning, miss: miss, hasSelfCheck: true),
                Self.pushStage(number: 3, pushState: pushState, gatesFailed: report.failedCount > 0),
            ]
            rows = checks.map { check in
                let liveGate = liveSelfCheck.checks.first { $0.id == check.id }
                return Row(
                    id: check.id,
                    name: check.name,
                    selfCheck: liveGate.map(Self.liveSelfCheckCell),
                    staging: Self.stagingCell(check, selfCheckPassed: liveGate?.status == .passed)
                )
            }
        } else {
            hasSelfCheck = false
            missReason = nil
            stages = [
                Self.stagingStage(number: 1, report: report, checks: checks, running: stagingRunning, miss: nil, hasSelfCheck: false),
                Self.pushStage(number: 2, pushState: pushState, gatesFailed: report.failedCount > 0),
            ]
            rows = checks.map { check in
                Row(
                    id: check.id,
                    name: check.name,
                    selfCheck: nil,
                    staging: Self.stagingCell(check, selfCheckPassed: false)
                )
            }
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

    static func liveSelfCheckStage(_ s: ChatPRGateLiveState) -> Stage {
        let total = max(s.totalCount, s.checks.count)
        let done = s.completedCount
        if s.isRunning {
            let active = s.runningChecks
            let detail: String
            if active.count > 1 {
                detail = "run_pr_gates · \(done)/\(total) · \(active.count) running"
            } else if let first = active.first {
                if let prog = first.progressLabel, !prog.isEmpty {
                    detail = "\(first.name) · \(prog)"
                } else {
                    detail = "run_pr_gates · \(done)/\(total) · \(first.name)"
                }
            } else {
                detail = "run_pr_gates · \(done)/\(total)"
            }
            return Stage(id: "self_check", title: "1 · Self-check", detail: detail, tone: .running)
        }
        if s.failedCount > 0 {
            var parts = ["run_pr_gates", "\(s.failedCount) of \(total) failed"]
            if let ms = s.durationMs, ms > 0 { parts.append(duration(ms)) }
            return Stage(id: "self_check", title: "1 · Self-check", detail: parts.joined(separator: " · "), tone: .failed)
        }
        var parts = ["run_pr_gates", "\(s.passedCount)/\(total)"]
        if let ms = s.durationMs, ms > 0 { parts.append(duration(ms)) }
        return Stage(id: "self_check", title: "1 · Self-check", detail: parts.joined(separator: " · "), tone: .passed)
    }

    static func stagingStage(
        number: Int,
        report: API.PRGateReport,
        checks: [ChatPRGateCheck],
        running: Bool,
        miss: String?,
        hasSelfCheck: Bool
    ) -> Stage {
        let total = max(report.totalCount, checks.count)
        let done = report.passedCount + report.failedCount + report.skippedCount
        let baseTitle = hasSelfCheck ? "\(number) · Staging confirm" : "\(number) · Staging gates"
        if report.gatesSkipped == true {
            return Stage(id: "staging", title: baseTitle, detail: "gates skipped at your request", tone: .warning)
        }
        if let miss {
            let tone: Tone = report.failedCount > 0 ? .failed : .warning
            let detail = running ? "\(done)/\(total) · \(miss)" : miss
            return Stage(id: "staging", title: "\(number) · Staging re-run", detail: detail, tone: tone)
        }
        if running {
            let reused = checks.filter(\.reused).count
            let active = checks.filter { $0.status == .running }
            let detail: String
            if reused > 0 {
                detail = "same commit · \(reused) reused so far"
            } else if active.count > 1 {
                detail = "running \(active.count) gates · \(done)/\(total)"
            } else if let first = active.first, let prog = first.progressLabel, !prog.isEmpty {
                detail = "\(first.name) · \(prog)"
            } else if hasSelfCheck {
                detail = "confirming the self-check · \(done)/\(total)"
            } else if let first = active.first {
                detail = "\(first.name) · \(done)/\(total)"
            } else {
                detail = "verifying · \(done)/\(total)"
            }
            return Stage(id: "staging", title: baseTitle, detail: detail, tone: .running)
        }
        if report.failedCount > 0 {
            return Stage(id: "staging", title: baseTitle, detail: "\(report.failedCount) of \(total) failed", tone: .failed)
        }
        var parts: [String] = []
        let reused = checks.filter(\.reused).count
        if reused > 0 {
            parts = ["same commit", "\(reused) reused"]
        } else {
            parts = ["\(report.passedCount)/\(total) passed"]
        }
        if let ms = report.durationMs, ms > 0 { parts.append(duration(ms)) }
        return Stage(id: "staging", title: baseTitle, detail: parts.joined(separator: " · "), tone: .passed)
    }

    static func pushStage(number: Int, pushState: API.PushRequest.State?, gatesFailed: Bool) -> Stage {
        func stage(_ detail: String, _ tone: Tone) -> Stage {
            Stage(id: "push", title: "\(number) · Push", detail: detail, tone: tone)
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

    static func liveSelfCheckCell(_ check: ChatPRGateCheck) -> Cell {
        switch check.status {
        case .running:
            let label = check.progressLabel.flatMap { $0.isEmpty ? nil : $0 } ?? "running…"
            return Cell(status: .running, label: label, reused: false)
        case .pending:
            return Cell(status: .pending, label: "queued", reused: false)
        case .skipped:
            return Cell(status: .skipped, label: "skipped", reused: false)
        case .failed:
            return Cell(status: .failed, label: check.durationMs.map(duration) ?? "failed", reused: false)
        case .passed:
            return Cell(status: .passed, label: check.durationMs.map(duration) ?? "passed", reused: false)
        }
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
