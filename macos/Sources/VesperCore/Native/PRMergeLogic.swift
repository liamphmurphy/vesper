import Foundation
import VesperClient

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

    private struct CISummaryWire: Encodable {
        let state: String
        let failing: Int
        let pending: Int
    }

    private struct MergePRReq: Encodable {
        let merged: Bool
        let state: String
        let draft: Bool
        let viewerCanMerge: Bool?
        let repository: String
        let headRef: String
        let baseRef: String
        let mergeableState: String
        let mergeMethods: [String]
        let ci: CISummaryWire
    }

    private struct ReadinessResp: Decodable {
        let canMerge: Bool
        let headline: String
        let detail: String
        let tone: String
    }

    private struct MethodsReq: Encodable {
        let mergeMethods: [String]
    }

    private struct MethodsResp: Decodable {
        let methods: [String]
    }

    private struct DefaultMethodReq: Encodable {
        let mergeMethods: [String]
        let lastUsed: String
    }

    private struct ChosenMethodReq: Encodable {
        let mergeMethods: [String]
        let picked: String?
        let lastUsed: String
    }

    private struct StringResp: Decodable {
        let value: String
    }

    private struct CheckRunWire: Encodable {
        let status: String
        let conclusion: String
    }

    private struct BlockingFirstReq: Encodable {
        let runs: [CheckRunWire]
    }

    private struct IndicesResp: Decodable {
        let indices: [Int]
    }

    private struct ValueReq: Encodable {
        let value: String
    }

    private struct CIHeadlineResp: Decodable {
        let label: String
        let symbol: String
        let tone: String
    }

    private struct ShouldPollReq: Encodable {
        let state: String
        let ciState: String
        let mergeableState: String
    }

    private struct BoolResp: Decodable {
        let value: Bool
    }

    public static func readiness(_ pr: PRDetail) -> Readiness {
        let req = MergePRReq(
            merged: pr.merged,
            state: pr.state,
            draft: pr.draft,
            viewerCanMerge: pr.viewerCanMerge,
            repository: pr.repository,
            headRef: pr.headRef,
            baseRef: pr.baseRef,
            mergeableState: pr.mergeableState,
            mergeMethods: pr.mergeMethods,
            ci: CISummaryWire(state: pr.ci.state, failing: pr.ci.failing, pending: pr.ci.pending)
        )
        let json = enPrCall(op: "merge.readiness", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(ReadinessResp.self, from: json) {
            return Readiness(canMerge: resp.canMerge, headline: resp.headline, detail: resp.detail, tone: resp.tone)
        }
        return Readiness(canMerge: true, headline: "Checking mergeability", detail: "", tone: "neutral")
    }

    /// The merge methods to offer: the repository's when GitHub said, else all three.
    public static func methods(_ pr: PRDetail) -> [String] {
        let json = enPrCall(op: "merge.methods", inputJson: RustBridge.encode(MethodsReq(mergeMethods: pr.mergeMethods)))
        return RustBridge.decode(MethodsResp.self, from: json)?.methods ?? ["squash", "merge", "rebase"]
    }

    /// The method to preselect: the last one used if it's still allowed, else the repository's first.
    public static func defaultMethod(_ pr: PRDetail, lastUsed: String) -> String {
        let req = DefaultMethodReq(mergeMethods: pr.mergeMethods, lastUsed: lastUsed)
        let json = enPrCall(op: "merge.default_method", inputJson: RustBridge.encode(req))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "squash"
    }

    /// The method the panel shows: the one picked if the repo still allows it, else the default.
    public static func chosenMethod(_ pr: PRDetail, picked: String?, lastUsed: String) -> String {
        let req = ChosenMethodReq(mergeMethods: pr.mergeMethods, picked: picked, lastUsed: lastUsed)
        let json = enPrCall(op: "merge.chosen_method", inputJson: RustBridge.encode(req))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "squash"
    }

    /// Check runs ordered failing, then running, then the rest, so what blocks a merge is on top.
    public static func blockingFirst(_ runs: [PRCheckRun]) -> [PRCheckRun] {
        let req = BlockingFirstReq(runs: runs.map { CheckRunWire(status: $0.status, conclusion: $0.conclusion) })
        let json = enPrCall(op: "merge.blocking_first", inputJson: RustBridge.encode(req))
        guard let indices = RustBridge.decode(IndicesResp.self, from: json)?.indices else {
            return runs
        }
        return indices.compactMap { $0 < runs.count ? runs[$0] : nil }
    }

    public static func methodLabel(_ method: String) -> String {
        let json = enPrCall(op: "merge.method_label", inputJson: RustBridge.encode(ValueReq(value: method)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "Create a merge commit"
    }

    /// The header's CI button: a short label, an SF Symbol and a pill tone.
    public static func ciHeadline(_ ci: PRCISummary) -> (label: String, symbol: String, tone: String) {
        let req = CISummaryWire(state: ci.state, failing: ci.failing, pending: ci.pending)
        let json = enPrCall(op: "merge.ci_headline", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(CIHeadlineResp.self, from: json) {
            return (resp.label, resp.symbol, resp.tone)
        }
        return ("Checks", "checklist", "neutral")
    }

    /// Whether the detail is still changing on GitHub's side (CI running, mergeability
    /// unknown) and so worth refetching while the person has it open.
    public static func shouldPoll(_ pr: PRDetail) -> Bool {
        let req = ShouldPollReq(state: pr.state, ciState: pr.ci.state, mergeableState: pr.mergeableState)
        let json = enPrCall(op: "merge.should_poll", inputJson: RustBridge.encode(req))
        return RustBridge.decode(BoolResp.self, from: json)?.value ?? false
    }

    /// How long to wait between refetches while `shouldPoll`.
    public static let pollInterval: Duration = .seconds(20)
}
