import Foundation
import VesperClient

/// Whether a pull request can be merged from the PR Workbench, and how its CI reads.
/// GitHub stays the authority: this only explains its `mergeable_state` and keeps the
/// Merge button off when GitHub would certainly refuse.
public enum PRMergeLogic {
    public typealias Readiness = EnPrMergeReadiness

    public static func readiness(_ pr: PRDetail) -> Readiness {
        enPrMergeReadiness(pr: EnPrMergeInput(
            merged: pr.merged,
            state: pr.state,
            draft: pr.draft,
            viewerCanMerge: pr.viewerCanMerge,
            repository: pr.repository,
            headRef: pr.headRef,
            baseRef: pr.baseRef,
            mergeableState: pr.mergeableState,
            mergeMethods: pr.mergeMethods,
            ci: EnPrCiSummary(state: pr.ci.state, failing: Int64(pr.ci.failing), pending: Int64(pr.ci.pending))
        ))
    }

    /// The merge methods to offer: the repository's when GitHub said, else all three.
    public static func methods(_ pr: PRDetail) -> [String] {
        enPrMergeMethods(mergeMethods: pr.mergeMethods)
    }

    /// The method to preselect: the last one used if it's still allowed, else the repository's first.
    public static func defaultMethod(_ pr: PRDetail, lastUsed: String) -> String {
        enPrMergeDefaultMethod(mergeMethods: pr.mergeMethods, lastUsed: lastUsed)
    }

    /// The method the panel shows: the one picked if the repo still allows it, else the default.
    public static func chosenMethod(_ pr: PRDetail, picked: String?, lastUsed: String) -> String {
        enPrMergeChosenMethod(mergeMethods: pr.mergeMethods, picked: picked, lastUsed: lastUsed)
    }

    /// Check runs ordered failing, then running, then the rest, so what blocks a merge is on top.
    public static func blockingFirst(_ runs: [PRCheckRun]) -> [PRCheckRun] {
        let indices = enPrMergeBlockingFirst(
            runs: runs.map { EnPrCheckRun(status: $0.status, conclusion: $0.conclusion) }
        )
        return indices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < runs.count ? runs[i] : nil
        }
    }

    public static func methodLabel(_ method: String) -> String {
        enPrMergeMethodLabel(method: method)
    }

    /// The header's CI button: a short label, an SF Symbol and a pill tone.
    public static func ciHeadline(_ ci: PRCISummary) -> (label: String, symbol: String, tone: String) {
        let out = enPrMergeCiHeadline(ci: EnPrCiSummary(
            state: ci.state,
            failing: Int64(ci.failing),
            pending: Int64(ci.pending)
        ))
        return (out.label, out.symbol, out.tone)
    }

    /// Whether the detail is still changing on GitHub's side (CI running, mergeability
    /// unknown) and so worth refetching while the person has it open.
    public static func shouldPoll(_ pr: PRDetail) -> Bool {
        enPrMergeShouldPoll(state: pr.state, ciState: pr.ci.state, mergeableState: pr.mergeableState)
    }

    /// How long to wait between refetches while `shouldPoll`.
    public static let pollInterval: Duration = .seconds(20)
}

extension EnPrMergeReadiness {
    public init(canMerge: Bool, headline: String, tone: String) {
        self.init(canMerge: canMerge, headline: headline, detail: "", tone: tone)
    }
}
