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

    public static func canRemediateGates(_ report: API.PRGateReport?) -> Bool {
        guard let report else { return false }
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
}
