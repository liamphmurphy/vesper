import Foundation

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
        var out: [String] = []
        var seen: Set<String> = []
        for piece in raw.components(separatedBy: CharacterSet(charactersIn: ",\n")) {
            let trimmed = piece.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty, seen.insert(trimmed.lowercased()).inserted { out.append(trimmed) }
        }
        return out.isEmpty ? defaultRequiredSections : out
    }

    public static func formatRequiredSections(_ sections: [String]?) -> String {
        ((sections?.isEmpty == false) ? sections! : defaultRequiredSections).joined(separator: ", ")
    }

    public static func detectedPreset(for g: API.PersonaPRGates) -> API.PRGatePreset {
        let on = (
            pr: g.prContract == true, cw: g.cleanWorktree == true, db: g.diffBudget == true,
            tp: g.testPaired == true, sec: g.noSecretsAndPatterns == true,
            b: g.build == true, l: g.lint == true, t: g.tests == true,
            cg: g.codegenSync == true, ue: g.noUnwiredExports == true
        )
        if !(on.pr || on.cw || on.db || on.tp || on.sec || on.b || on.l || on.t || on.cg || on.ue) { return .off }
        let secs = (g.requiredSections?.isEmpty == false) ? g.requiredSections! : defaultRequiredSections
        let defaultSecs = secs.count == defaultRequiredSections.count
            && zip(secs, defaultRequiredSections).allSatisfy { $0.caseInsensitiveCompare($1) == .orderedSame }
        if !(g.blockAutoPush ?? true) || !(g.requireOverride ?? true) { return .custom }
        let autoRem = g.autoRemediate ?? true
        if !autoRem || (g.maxRemediationAttempts ?? defaultMaxRemediationAttempts) != defaultMaxRemediationAttempts {
            return .custom
        }
        if on.pr && ((g.maxTitleLength ?? 72) != 72 || !defaultSecs) { return .custom }
        if (on.pr || on.db || on.t) && !(g.draftExempt ?? true) { return .custom }
        if on.pr && on.cw && on.sec && !on.db && !on.tp && !on.b && !on.l && !on.t && !on.cg && !on.ue { return .fast }
        let lines = g.maxChangedLines ?? 600, files = g.maxChangedFiles ?? 15
        if on.pr && on.cw && on.db && lines == 600 && files == 15 && on.tp && on.sec && on.b && on.l && on.t && !on.cg && !on.ue {
            return .standard
        }
        if on.pr && on.cw && on.db && lines == 400 && files == 12 && on.tp && on.sec && on.b && on.l && on.t && on.cg && on.ue {
            return .strict
        }
        return .custom
    }

    public static func canRemediateGates(_ report: API.PRGateReport?) -> Bool {
        guard let report else { return false }
        return report.status == .failed && report.failedCount > 0
    }

    /// The note a push card shows when the person asked to skip the gates:
    /// only the secrets scan ran, and the push waits for their approval.
    public static func skippedGatesNote(for report: API.PRGateReport) -> String? {
        guard report.gatesSkipped == true else { return nil }
        let base = "Gates skipped at your request. Only the secrets scan ran, so this push waits for you."
        guard let reason = report.skipReason?.trimmingCharacters(in: .whitespacesAndNewlines), !reason.isEmpty else {
            return base
        }
        return "\(base) You said: “\(reason)”"
    }

    public static func remediationStatusLabel(for report: API.PRGateReport) -> String? {
        guard let attempt = report.remediationAttempt, attempt > 0 else { return nil }
        if let maxAttempts = report.maxRemediationAttempts, maxAttempts > 0 {
            if report.status == .failed && attempt >= maxAttempts {
                return "Auto-fix exhausted (\(attempt)/\(maxAttempts))"
            }
            if report.status == .passed {
                return "Auto-fixed (attempt \(attempt)/\(maxAttempts))"
            }
            return "Auto-fix attempt \(attempt)/\(maxAttempts)"
        }
        return report.status == .passed ? "Auto-fixed (attempt \(attempt))" : "Auto-fix attempt \(attempt)"
    }
}
