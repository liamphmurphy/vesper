import Foundation

/// Whether a pull request can be merged from the PR Workbench, and how its CI reads.
/// GitHub stays the authority: this only explains its `mergeable_state` and keeps the
/// Merge button off when GitHub would certainly refuse.
public enum PRMergeLogic {
    public struct Readiness: Equatable, Sendable {
        public var canMerge: Bool
        public var headline: String
        public var detail: String
        /// A shell pill tone: `done`, `human`, `blocked` or `neutral`.
        public var tone: String

        public init(canMerge: Bool, headline: String, detail: String = "", tone: String) {
            self.canMerge = canMerge
            self.headline = headline
            self.detail = detail
            self.tone = tone
        }
    }

    public static func readiness(_ pr: PRDetail) -> Readiness {
        if pr.merged || pr.state == "merged" {
            return Readiness(canMerge: false, headline: "Merged", tone: "done")
        }
        if pr.state == "closed" {
            return Readiness(canMerge: false, headline: "Closed", detail: "Reopen it on GitHub to merge.", tone: "neutral")
        }
        if pr.draft || pr.state == "draft" {
            return Readiness(canMerge: false, headline: "Draft", detail: "Mark it ready for review on GitHub first.", tone: "neutral")
        }
        if pr.viewerCanMerge == false {
            return Readiness(canMerge: false, headline: "No write access", detail: "Your GitHub token can't merge into \(pr.repository).", tone: "neutral")
        }

        let ci = pr.ci
        switch pr.mergeableState.lowercased() {
        case "dirty":
            return Readiness(canMerge: false, headline: "Conflicts", detail: "\(pr.headRef) conflicts with \(pr.baseRef). Resolve them first.", tone: "blocked")
        case "behind":
            return Readiness(canMerge: false, headline: "Behind \(pr.baseRef)", detail: "Branch protection wants it up to date. Update the branch first.", tone: "blocked")
        case "blocked":
            let why = ci.state == "failing" ? "Required checks are failing." :
                ci.state == "pending" ? "Required checks are still running." :
                "Branch protection needs more (an approving review or required checks)."
            return Readiness(canMerge: false, headline: "Blocked", detail: why, tone: ci.state == "pending" ? "human" : "blocked")
        case "unstable":
            let detail = ci.failing > 0
                ? "\(ci.failing) \(ci.failing == 1 ? "check is" : "checks are") failing, but none are required."
                : "Some checks haven't passed, but none are required."
            return Readiness(canMerge: true, headline: "Mergeable, CI not green", detail: detail, tone: "human")
        case "clean", "has_hooks":
            if ci.state == "pending" {
                return Readiness(canMerge: true, headline: "Mergeable, CI running", detail: "\(ci.pending) still running.", tone: "human")
            }
            return Readiness(canMerge: true, headline: "Ready to merge", detail: ci.state == "passing" ? "All checks passed." : "", tone: "done")
        default:
            // GitHub works mergeability out lazily; until it has, let GitHub decide on merge.
            return Readiness(canMerge: true, headline: "Checking mergeability", detail: "GitHub is still working out whether this merges cleanly.", tone: "neutral")
        }
    }

    /// The merge methods to offer: the repository's when GitHub said, else all three.
    public static func methods(_ pr: PRDetail) -> [String] {
        pr.mergeMethods.isEmpty ? ["squash", "merge", "rebase"] : pr.mergeMethods
    }

    /// The method to preselect: the last one used if it's still allowed, else the repository's first.
    public static func defaultMethod(_ pr: PRDetail, lastUsed: String) -> String {
        let offered = methods(pr)
        return offered.contains(lastUsed) ? lastUsed : (offered.first ?? "squash")
    }

    /// The method the panel shows: the one picked if the repo still allows it, else the default.
    public static func chosenMethod(_ pr: PRDetail, picked: String?, lastUsed: String) -> String {
        if let picked, methods(pr).contains(picked) { return picked }
        return defaultMethod(pr, lastUsed: lastUsed)
    }

    /// Check runs ordered failing, then running, then the rest, so what blocks a merge is on top.
    public static func blockingFirst(_ runs: [PRCheckRun]) -> [PRCheckRun] {
        func rank(_ run: PRCheckRun) -> Int {
            if run.status.lowercased() != "completed" { return 1 }
            let conclusion = run.conclusion.lowercased()
            return PRWorkbenchLogic.isCheckFailure(conclusion) || conclusion == "cancelled" ? 0 : 2
        }
        return runs.enumerated()
            .sorted { (rank($0.element), $0.offset) < (rank($1.element), $1.offset) }
            .map(\.element)
    }

    public static func methodLabel(_ method: String) -> String {
        switch method {
        case "squash": "Squash and merge"
        case "rebase": "Rebase and merge"
        default: "Create a merge commit"
        }
    }

    /// The header's CI button: a short label, an SF Symbol and a pill tone.
    public static func ciHeadline(_ ci: PRCISummary) -> (label: String, symbol: String, tone: String) {
        switch ci.state {
        case "failing": ("\(ci.failing) failing", "xmark.octagon.fill", "blocked")
        case "pending": ("\(ci.pending) running", "clock", "review")
        case "passing": ("Checks pass", "checkmark.circle.fill", "done")
        default: ("Checks", "checklist", "neutral")
        }
    }

    /// Whether the detail is still changing on GitHub's side (CI running, mergeability
    /// unknown) and so worth refetching while the person has it open.
    public static func shouldPoll(_ pr: PRDetail) -> Bool {
        guard pr.state == "open" || pr.state == "draft" else { return false }
        if pr.ci.state == "pending" { return true }
        return pr.state == "open" && (pr.mergeableState.isEmpty || pr.mergeableState.lowercased() == "unknown")
    }

    /// How long to wait between refetches while `shouldPoll`.
    public static let pollInterval: Duration = .seconds(20)
}
