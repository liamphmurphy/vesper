import XCTest
@testable import VesperCore

final class PRGuideLogicTests: XCTestCase {
    private func file(_ name: String) -> PRFile {
        PRFile(filename: name, status: "modified", additions: 3, deletions: 1)
    }

    /// GitHub's order is alphabetical; the guide's is by risk.
    private var files: [PRFile] {
        ["README.md", "go.sum", "server/auth/login.go", "server/widgets/format.go"].map(file)
    }

    private var guide: PRReviewGuide {
        PRReviewGuide(
            headSha: "abc",
            stops: [
                PRGuideStop(id: "server/auth/login.go#0", path: "server/auth/login.go", line: 40, risk: 75, level: "high"),
                PRGuideStop(id: "server/widgets/format.go#0", path: "server/widgets/format.go", line: 10, risk: 25, level: "medium"),
                PRGuideStop(id: "server/auth/login.go#1", path: "server/auth/login.go", line: 90, risk: 20, level: "low"),
                PRGuideStop(id: "README.md#0", path: "README.md", line: 1, risk: 0, level: "low"),
            ],
            files: [
                PRGuideFile(path: "README.md", category: "docs", stops: 1, patchHash: "h1"),
                PRGuideFile(path: "go.sum", category: "mechanical", mechanicalReason: "Lockfile", patchHash: "h2"),
                PRGuideFile(path: "server/auth/login.go", category: "code", risk: 75, level: "high", stops: 2, patchHash: "h3"),
                PRGuideFile(path: "server/widgets/format.go", category: "code", risk: 25, level: "medium", stops: 1, patchHash: "h4"),
            ],
            summary: PRGuideSummary(files: 4, mechanical: 1, stops: 4, highRiskStops: 1)
        )
    }

    func testEnvelopeDecodesTheServersGuide() throws {
        let json = """
        {
          "pr": {"owner": "acme", "repo": "vesper", "number": 7, "title": "Refresh sessions"},
          "active_review": {},
          "guide": {
            "head_sha": "abc1234567890",
            "stops": [{
              "id": "server/internal/auth/login.go#0", "path": "server/internal/auth/login.go", "hunk": 0,
              "line": 11, "end_line": 12, "additions": 2, "deletions": 0, "risk": 75, "level": "high",
              "reasons": ["Touches auth, secrets or sandboxing", "No test changed alongside it", "Concurrency"],
              "evidence": [{"kind": "no_test", "label": "No test changed alongside it"}]
            }],
            "files": [
              {"path": "go.sum", "category": "mechanical", "mechanical_reason": "Lockfile", "risk": 0, "level": "low",
               "stops": 0, "patch_hash": "aa", "view": "unviewed"},
              {"path": "server/internal/auth/login.go", "category": "code", "risk": 75, "level": "high", "stops": 1,
               "patch_hash": "bb", "view": "changed", "viewed_at": "2026-12-05T09:00:00Z"}
            ],
            "summary": {"files": 2, "viewed": 0, "changed_since_viewed": 1, "mechanical": 1, "stops": 1,
                        "high_risk_stops": 1, "failing_checks": ["go test"], "passing_checks": 2, "pending_checks": 0}
          }
        }
        """
        let envelope = try JSONDecoder().decode(PRDetailEnvelope.self, from: Data(json.utf8))
        let decoded = try XCTUnwrap(envelope.guide)
        XCTAssertEqual(decoded.stops.first?.endLine, 12)
        XCTAssertEqual(decoded.stops.first?.evidence.first?.kind, "no_test")
        XCTAssertEqual(decoded.files[0].mechanicalReason, "Lockfile")
        XCTAssertEqual(decoded.files[1].view, PRGuideLogic.viewChanged)
        XCTAssertEqual(decoded.files[1].patchHash, "bb")
        XCTAssertEqual(decoded.summary.changedSinceViewed, 1)
        XCTAssertEqual(decoded.summary.failingChecks, ["go test"])

        // A server that predates guided review sends no guide.
        let old = try JSONDecoder().decode(PRDetailEnvelope.self, from: Data(#"{"pr": {}, "active_review": {}}"#.utf8))
        XCTAssertNil(old.guide)
    }

    func testViewedRequest() {
        let req = PRWorkbenchAPI.setFileViewed(owner: "acme", repo: "vesper", number: 7, path: "a.go", patchHash: "bb", viewed: true)
        XCTAssertEqual(req.method, "PUT")
        XCTAssertEqual(req.path, "/api/v1/github/prs/acme/vesper/7/viewed")
    }

    func testReadingOrderPutsRiskFirstAndMechanicalLast() {
        XCTAssertEqual(
            PRGuideLogic.readingOrder(files, guide: guide).map(\.filename),
            ["server/auth/login.go", "server/widgets/format.go", "README.md", "go.sum"]
        )
        XCTAssertEqual(PRGuideLogic.readingOrder(files, guide: nil).map(\.filename), files.map(\.filename), "no guide keeps GitHub's order")
    }

    func testOnlyViewedAndMechanicalFilesStartFolded() {
        var g = guide
        g.files[2].view = PRGuideLogic.viewViewed
        g.files[3].view = PRGuideLogic.viewChanged
        XCTAssertTrue(PRGuideLogic.startsFolded(PRGuideLogic.file("go.sum", in: g)), "a lockfile needs no reading")
        XCTAssertTrue(PRGuideLogic.startsFolded(PRGuideLogic.file("server/auth/login.go", in: g)), "already viewed")
        XCTAssertFalse(PRGuideLogic.startsFolded(PRGuideLogic.file("server/widgets/format.go", in: g)), "changed since viewed opens again")
        XCTAssertFalse(PRGuideLogic.startsFolded(PRGuideLogic.file("README.md", in: g)))
        XCTAssertFalse(PRGuideLogic.startsFolded(nil))
    }

    func testMarkingViewedUpdatesTheFileAndTheCounts() {
        var g = guide
        g.files[3].view = PRGuideLogic.viewChanged
        g.summary.changedSinceViewed = 1

        let marked = PRGuideLogic.settingViewed(true, path: "server/widgets/format.go", in: g, at: "2026-12-05T09:00:00Z")
        XCTAssertEqual(PRGuideLogic.file("server/widgets/format.go", in: marked)?.view, PRGuideLogic.viewViewed)
        XCTAssertEqual(marked.summary.viewed, 1)
        XCTAssertEqual(marked.summary.changedSinceViewed, 0, "viewing a changed file acknowledges the change")

        let cleared = PRGuideLogic.settingViewed(false, path: "server/widgets/format.go", in: marked)
        XCTAssertEqual(PRGuideLogic.file("server/widgets/format.go", in: cleared)?.view, PRGuideLogic.viewUnviewed)
        XCTAssertEqual(cleared.summary.viewed, 0)

        XCTAssertEqual(PRGuideLogic.settingViewed(true, path: "nope.go", in: g), g, "an unknown path changes nothing")
    }

    func testNextStopWalksInRiskOrderAndSkipsViewedFiles() {
        XCTAssertEqual(PRGuideLogic.stop(from: nil, step: 1, in: guide)?.id, "server/auth/login.go#0", "starts at the riskiest")
        XCTAssertEqual(PRGuideLogic.stop(from: "server/auth/login.go#0", step: 1, in: guide)?.id, "server/widgets/format.go#0")
        XCTAssertEqual(PRGuideLogic.stop(from: "server/auth/login.go#0", step: -1, in: guide)?.id, "README.md#0", "wraps backwards")
        XCTAssertEqual(PRGuideLogic.stop(from: "README.md#0", step: 1, in: guide)?.id, "server/auth/login.go#0", "wraps forwards")

        let viewedAuth = PRGuideLogic.settingViewed(true, path: "server/auth/login.go", in: guide)
        XCTAssertEqual(PRGuideLogic.stop(from: nil, step: 1, in: viewedAuth)?.id, "server/widgets/format.go#0")
        XCTAssertEqual(PRGuideLogic.stop(from: "server/widgets/format.go#0", step: 1, in: viewedAuth)?.id, "README.md#0")
        XCTAssertEqual(
            PRGuideLogic.stop(from: "server/widgets/format.go#0", step: 1, in: viewedAuth, skippingViewed: false)?.id,
            "server/auth/login.go#1"
        )

        var allViewed = guide
        for path in ["README.md", "server/auth/login.go", "server/widgets/format.go"] {
            allViewed = PRGuideLogic.settingViewed(true, path: path, in: allViewed)
        }
        XCTAssertEqual(PRGuideLogic.stop(from: nil, step: 1, in: allViewed)?.id, "server/auth/login.go#0", "with everything viewed the walk still works")
        XCTAssertNil(PRGuideLogic.stop(from: nil, step: 1, in: PRReviewGuide()))
        XCTAssertEqual(PRGuideLogic.position(of: "server/widgets/format.go#0", in: guide), 2)
    }

    func testProgressCountsOnlyFilesThatNeedReading() {
        var g = guide
        XCTAssertEqual(PRGuideLogic.progressFraction(g), 0)
        g = PRGuideLogic.settingViewed(true, path: "README.md", in: g)
        XCTAssertEqual(PRGuideLogic.progressFraction(g), 1.0 / 3.0, accuracy: 0.0001, "the lockfile isn't part of the total")
        XCTAssertEqual(PRGuideLogic.progressLine(g.summary), "1 of 4 files viewed · 1 needs no reading")
        g.summary.changedSinceViewed = 2
        XCTAssertEqual(PRGuideLogic.progressLine(g.summary), "1 of 4 files viewed · 2 changed since · 1 needs no reading")
        XCTAssertEqual(PRGuideLogic.progressFraction(PRReviewGuide()), 1)
    }

    func testSidebarFollowsTheGuide() {
        var g = guide
        g.files[0].view = PRGuideLogic.viewViewed
        g.files[2].view = PRGuideLogic.viewChanged
        let pr = PRDetail(owner: "acme", repo: "vesper", repository: "acme/vesper", number: 7, title: "Refresh sessions", files: files)
        let comments = [PRReviewCommentRecord(id: "c1", path: "server/auth/login.go", line: 40, status: "suggested")]

        let nav = PRWorkbenchNav.navModel(items: [], scope: .all, selectedPR: pr, activeComments: comments, guide: g)
        let rows = nav.sections[1].items
        XCTAssertEqual(rows.map(\.id), [
            "server/auth/login.go", "server/widgets/format.go", "README.md", "go.sum",
        ].map(PRWorkbenchNav.fileNavId))
        XCTAssertEqual(rows[0].badge?.text, "Changed", "a file that changed since it was viewed says so before its annotation count")
        XCTAssertNil(rows[1].badge)
        XCTAssertEqual(rows[2].trailing, "\u{2713} +3 -1", "a viewed file is ticked")
        XCTAssertEqual(rows[1].trailing, "+3 -1")
    }
}
