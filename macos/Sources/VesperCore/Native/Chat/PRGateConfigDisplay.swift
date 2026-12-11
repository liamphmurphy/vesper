import Foundation
import VesperClient

/// Pure helpers for persona PR quality gate presets and repository rule inspection.
public enum PRGateConfigDisplay {
    public static let defaultRequiredSections = ["Problem", "Change", "Verification", "Risk"]
    public static let defaultMaxRemediationAttempts = 2

    public struct CommandRow: Equatable, Identifiable, Sendable {
        public let id, category, name, run: String
        public let dir: String?
        public let whenChanged: [String]
    }

    public struct PatternRow: Equatable, Identifiable, Sendable {
        public let id, name, pattern: String
        public let paths, excludePaths: [String]
        public let message: String?
    }

    public static func commandRows(for cfg: API.RepositoryGateConfig) -> [CommandRow] {
        guard let cmds = cfg.commands else { return [] }
        let groups: [(String, [API.PRGateCommandSpec]?)] = [
            ("Build", cmds.build), ("Lint", cmds.lint), ("Tests", cmds.tests), ("Codegen", cmds.codegen),
        ]
        return groups.flatMap { cat, list in
            (list ?? []).enumerated().map { idx, cmd in
                CommandRow(
                    id: "\(cat)-\(idx)-\(cmd.name)", category: cat, name: cmd.name, run: cmd.run,
                    dir: cmd.dir?.isEmpty == false ? cmd.dir : nil, whenChanged: cmd.whenChanged ?? []
                )
            }
        }
    }

    public static func patternRows(for cfg: API.RepositoryGateConfig) -> [PatternRow] {
        (cfg.forbiddenPatterns ?? []).enumerated().map { idx, r in
            PatternRow(
                id: r.id ?? "pattern-\(idx)-\(r.name)", name: r.name, pattern: r.pattern,
                paths: r.paths ?? [], excludePaths: r.excludePaths ?? [],
                message: r.message?.isEmpty == false ? r.message : nil
            )
        }
    }

    public static func hasInspectableRules(_ cfg: API.RepositoryGateConfig) -> Bool {
        !commandRows(for: cfg).isEmpty || !patternRows(for: cfg).isEmpty
            || !(cfg.testGlobs ?? []).isEmpty || !(cfg.ignoreGlobs ?? []).isEmpty
    }

    public static func parseRequiredSections(_ raw: String) -> [String] {
        ccChatPrGateParseRequiredSections(raw: raw)
    }

    public static func formatRequiredSections(_ sections: [String]?) -> String {
        ccChatPrGateFormatRequiredSections(sections: sections)
    }

    public static func detectedPreset(for g: API.PersonaPRGates) -> API.PRGatePreset {
        let rust = ccChatPrGateDetectPreset(g: CcChatPersonaPrGatesInput(
            prContract: g.prContract,
            cleanWorktree: g.cleanWorktree,
            diffBudget: g.diffBudget,
            testPaired: g.testPaired,
            noSecretsAndPatterns: g.noSecretsAndPatterns,
            build: g.build,
            lint: g.lint,
            tests: g.tests,
            codegenSync: g.codegenSync,
            noUnwiredExports: g.noUnwiredExports,
            requiredSections: g.requiredSections,
            blockAutoPush: g.blockAutoPush,
            requireOverride: g.requireOverride,
            autoRemediate: g.autoRemediate,
            maxRemediationAttempts: g.maxRemediationAttempts.map(Int64.init),
            maxTitleLength: g.maxTitleLength.map(Int64.init),
            draftExempt: g.draftExempt,
            maxChangedLines: g.maxChangedLines.map(Int64.init),
            maxChangedFiles: g.maxChangedFiles.map(Int64.init)
        ))
        switch rust {
        case .off: return .off
        case .fast: return .fast
        case .standard: return .standard
        case .strict: return .strict
        case .custom: return .custom
        }
    }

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

    /// The note a push card shows when the person asked to skip the gates:
    /// only the secrets scan ran, and the push waits for their approval.
    public static func skippedGatesNote(for report: API.PRGateReport) -> String? {
        ccChatPrGateSkippedNote(
            gatesSkipped: report.gatesSkipped == true,
            skipReason: report.skipReason
        )
    }

    public static func remediationStatusLabel(for report: API.PRGateReport) -> String? {
        ccChatPrGateRemediationStatusLabel(
            statusRaw: report.status.rawValue,
            remediationAttempt: report.remediationAttempt.map(Int64.init),
            maxRemediationAttempts: report.maxRemediationAttempts.map(Int64.init)
        )
    }

    public static func enabledGateLabels(_ g: API.PersonaPRGates) -> [String] {
        var out: [String] = []
        if g.prContract == true { out.append("PR contract") }
        if g.cleanWorktree == true { out.append("Clean worktree") }
        if g.diffBudget == true { out.append("Diff budget") }
        if g.testPaired == true { out.append("Test-paired") }
        if g.noSecretsAndPatterns == true { out.append("Secrets & patterns") }
        if g.build == true { out.append("Build") }
        if g.lint == true { out.append("Lint") }
        if g.tests == true { out.append("Tests") }
        if g.codegenSync == true { out.append("Codegen sync") }
        if g.noUnwiredExports == true { out.append("No unwired exports") }
        return out
    }

    public static func presetPolicy(_ preset: API.PRGatePreset) -> API.PersonaPRGates {
        switch preset {
        case .fast:
            return API.PersonaPRGates(
                autoRemediate: true,
                blockAutoPush: true,
                build: false,
                cleanWorktree: true,
                codegenSync: false,
                diffBudget: false,
                draftExempt: true,
                lint: false,
                maxChangedFiles: 15,
                maxChangedLines: 600,
                maxRemediationAttempts: defaultMaxRemediationAttempts,
                maxTitleLength: 72,
                noSecretsAndPatterns: true,
                noUnwiredExports: false,
                prContract: true,
                preset: .fast,
                requireOverride: true,
                requiredSections: defaultRequiredSections,
                runMode: .always,
                testPaired: false,
                tests: false
            )
        case .standard:
            return API.PersonaPRGates(
                autoRemediate: true,
                blockAutoPush: true,
                build: true,
                cleanWorktree: true,
                codegenSync: false,
                diffBudget: true,
                draftExempt: true,
                lint: true,
                maxChangedFiles: 15,
                maxChangedLines: 600,
                maxRemediationAttempts: defaultMaxRemediationAttempts,
                maxTitleLength: 72,
                noSecretsAndPatterns: true,
                noUnwiredExports: false,
                prContract: true,
                preset: .standard,
                requireOverride: true,
                requiredSections: defaultRequiredSections,
                runMode: .always,
                testPaired: true,
                tests: true
            )
        case .strict:
            return API.PersonaPRGates(
                autoRemediate: true,
                blockAutoPush: true,
                build: true,
                cleanWorktree: true,
                codegenSync: true,
                diffBudget: true,
                draftExempt: true,
                lint: true,
                maxChangedFiles: 12,
                maxChangedLines: 400,
                maxRemediationAttempts: defaultMaxRemediationAttempts,
                maxTitleLength: 72,
                noSecretsAndPatterns: true,
                noUnwiredExports: true,
                prContract: true,
                preset: .strict,
                requireOverride: true,
                requiredSections: defaultRequiredSections,
                runMode: .always,
                testPaired: true,
                tests: true
            )
        default:
            return API.PersonaPRGates(
                autoRemediate: true,
                blockAutoPush: true,
                build: false,
                cleanWorktree: false,
                codegenSync: false,
                diffBudget: false,
                draftExempt: true,
                lint: false,
                maxChangedFiles: 15,
                maxChangedLines: 600,
                maxRemediationAttempts: defaultMaxRemediationAttempts,
                maxTitleLength: 72,
                noSecretsAndPatterns: false,
                noUnwiredExports: false,
                prContract: false,
                preset: .off,
                requireOverride: true,
                requiredSections: defaultRequiredSections,
                runMode: .always,
                testPaired: false,
                tests: false
            )
        }
    }

    /// Prompt sent to a Space persona when the person clicks "Set up with persona"
    /// in Space PR Quality Gates so the persona audits the Space's repos/CI and
    /// proposes Space-level floor gates via `propose_pr_gate_settings`.
    public static func spaceSetupPrompt(
        spaceName: String,
        repoUrls: [String],
        currentPolicy: API.PersonaPRGates?
    ) -> String {
        var lines: [String] = []
        if repoUrls.isEmpty {
            lines.append("Help me set up Space-level PR quality gates for \"\(spaceName)\" so every persona working in this Space enforces the same minimum verification floor.")
            lines.append("Inspect the Space's instructions, linked Knowledge, and `get_pr_gate_config`, then call `propose_pr_gate_settings` with `space_pr_gates` (and explain which preset/toggles fit best, or ask me first if our workflow preferences aren't clear).")
        } else {
            let repoList = repoUrls.joined(separator: ", ")
            lines.append("Help me configure Space-level PR quality gates for \"\(spaceName)\" across its repositories (\(repoList)) so every persona working in this Space matches CI before pushing.")
            lines.append("Call `get_pr_gate_config` and `infer_repo_gates`, and inspect CI workflows (e.g. `.github/workflows/*.yml`) and `.vesper/gates.yaml` so we catch build, lint, test, and pattern issues locally before GitHub CI runs.")
            lines.append("Then call `propose_pr_gate_settings` with `space_pr_gates` (and repository gate settings if anything is missing or out of sync with CI) and a concise summary so I can review and approve on the card.")
        }
        if let currentPolicy {
            let enabled = enabledGateLabels(currentPolicy)
            let preset = detectedPreset(for: currentPolicy).rawValue
            if !enabled.isEmpty {
                lines.append("Current Space PR gates: \(preset) (\(enabled.count)/10 active: \(enabled.joined(separator: ", "))). Keep what makes sense and recommend tightening or adding any gaps.")
            }
        }
        return lines.joined(separator: "\n\n")
    }
}
