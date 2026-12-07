import XCTest
@testable import VesperCore

final class PRMergeLogicTests: XCTestCase {
    private func pr(
        state: String = "open",
        mergeableState: String = "clean",
        ci: PRCISummary = PRCISummary(state: "passing", total: 1, passing: 1),
        methods: [String] = [],
        canMerge: Bool? = true
    ) -> PRDetail {
        PRDetail(
            repository: "acme/vesper", state: state, draft: state == "draft", merged: state == "merged",
            mergeableState: mergeableState, headRef: "feat/x", baseRef: "main",
            ci: ci, mergeMethods: methods, viewerCanMerge: canMerge
        )
    }

    func testGreenAndCleanIsReady() {
        let r = PRMergeLogic.readiness(pr())
        XCTAssertTrue(r.canMerge)
        XCTAssertEqual(r.headline, "Ready to merge")
        XCTAssertEqual(r.tone, "done")
    }

    func testGitHubRefusalsTurnTheButtonOff() {
        for (state, mergeable, headline) in [
            ("merged", "", "Merged"),
            ("closed", "", "Closed"),
            ("draft", "draft", "Draft"),
            ("open", "dirty", "Conflicts"),
            ("open", "behind", "Behind main"),
            ("open", "blocked", "Blocked"),
        ] {
            let r = PRMergeLogic.readiness(pr(state: state, mergeableState: mergeable))
            XCTAssertFalse(r.canMerge, "\(state)/\(mergeable) should not be mergeable")
            XCTAssertEqual(r.headline, headline)
        }
        XCTAssertFalse(PRMergeLogic.readiness(pr(canMerge: false)).canMerge, "no write access")
    }

    func testBlockedExplainsWhichChecksHoldItUp() {
        let failing = PRMergeLogic.readiness(pr(mergeableState: "blocked", ci: PRCISummary(state: "failing", total: 2, passing: 1, failing: 1)))
        XCTAssertEqual(failing.detail, "Required checks are failing.")
        XCTAssertEqual(failing.tone, "blocked")
        let running = PRMergeLogic.readiness(pr(mergeableState: "blocked", ci: PRCISummary(state: "pending", total: 1, pending: 1)))
        XCTAssertEqual(running.detail, "Required checks are still running.")
        XCTAssertEqual(running.tone, "human")
    }

    func testNonRequiredFailuresStillMergeWithAWarning() {
        let r = PRMergeLogic.readiness(pr(mergeableState: "unstable", ci: PRCISummary(state: "failing", total: 2, passing: 1, failing: 1)))
        XCTAssertTrue(r.canMerge)
        XCTAssertEqual(r.tone, "human")
        XCTAssertEqual(r.detail, "1 check is failing, but none are required.")
    }

    func testUnknownMergeabilityLeavesTheDecisionToGitHub() {
        let r = PRMergeLogic.readiness(pr(mergeableState: ""))
        XCTAssertTrue(r.canMerge)
        XCTAssertEqual(r.headline, "Checking mergeability")
    }

    func testMethodsFollowTheRepositoryAndRememberTheLastOne() {
        XCTAssertEqual(PRMergeLogic.methods(pr()), ["squash", "merge", "rebase"], "unknown settings offer all three")
        let rebaseOnly = pr(methods: ["rebase"])
        XCTAssertEqual(PRMergeLogic.defaultMethod(rebaseOnly, lastUsed: "squash"), "rebase", "a method the repo forbids isn't preselected")
        XCTAssertEqual(PRMergeLogic.defaultMethod(pr(methods: ["squash", "merge"]), lastUsed: "merge"), "merge")
    }

    func testAPickedMethodTheRepoNoLongerAllowsFallsBack() {
        XCTAssertEqual(PRMergeLogic.chosenMethod(pr(methods: ["squash", "merge"]), picked: "merge", lastUsed: "squash"), "merge")
        XCTAssertEqual(PRMergeLogic.chosenMethod(pr(methods: ["squash"]), picked: "rebase", lastUsed: "merge"), "squash")
    }

    func testBlockingChecksSortToTheTopInTheirOriginalOrder() {
        let runs = [
            PRCheckRun(id: 1, name: "lint", status: "completed", conclusion: "success"),
            PRCheckRun(id: 2, name: "e2e", status: "in_progress"),
            PRCheckRun(id: 3, name: "go test", status: "completed", conclusion: "failure"),
            PRCheckRun(id: 4, name: "deploy", status: "completed", conclusion: "cancelled"),
            PRCheckRun(id: 5, name: "docs", status: "completed", conclusion: "skipped"),
        ]
        XCTAssertEqual(PRMergeLogic.blockingFirst(runs).map(\.name), ["go test", "deploy", "e2e", "lint", "docs"])
    }

    func testPollsOnlyWhileGitHubIsStillChanging() {
        XCTAssertTrue(PRMergeLogic.shouldPoll(pr(ci: PRCISummary(state: "pending", total: 1, pending: 1))))
        XCTAssertTrue(PRMergeLogic.shouldPoll(pr(mergeableState: "unknown")))
        XCTAssertFalse(PRMergeLogic.shouldPoll(pr()), "settled: green and clean")
        XCTAssertFalse(PRMergeLogic.shouldPoll(pr(state: "merged", ci: PRCISummary(state: "pending", total: 1, pending: 1))))
    }

    func testCIHeadline() {
        XCTAssertEqual(PRMergeLogic.ciHeadline(PRCISummary(state: "failing", total: 3, failing: 2)).label, "2 failing")
        XCTAssertEqual(PRMergeLogic.ciHeadline(PRCISummary(state: "pending", total: 3, pending: 1)).label, "1 running")
        XCTAssertEqual(PRMergeLogic.ciHeadline(PRCISummary()).label, "Checks")
    }

    func testDecodesTheServerCIFields() throws {
        let json = #"""
        {"number":7,"state":"open","mergeable_state":"clean","merge_methods":["squash"],"viewer_can_merge":true,
         "ci":{"state":"pending","total":2,"passing":1,"pending":1},
         "statuses":[{"context":"vercel","state":"pending","target_url":"https://vercel.example/x"}]}
        """#
        let detail = try JSONDecoder().decode(PRDetail.self, from: Data(json.utf8))
        XCTAssertEqual(detail.ci, PRCISummary(state: "pending", total: 2, passing: 1, pending: 1))
        XCTAssertEqual(detail.statuses.first?.context, "vercel")
        XCTAssertEqual(detail.statuses.first?.targetUrl, "https://vercel.example/x")
        XCTAssertEqual(detail.mergeMethods, ["squash"])
        XCTAssertEqual(detail.viewerCanMerge, true)
    }
}
