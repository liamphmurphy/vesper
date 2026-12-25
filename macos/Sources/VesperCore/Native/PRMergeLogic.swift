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

    /// How long to wait between refetches while `shouldPoll`.
    public static let pollInterval: Duration = .seconds(20)
}

extension EnPrMergeReadiness {
    public init(canMerge: Bool, headline: String, tone: String) {
        self.init(canMerge: canMerge, headline: headline, detail: "", tone: tone)
    }
}
