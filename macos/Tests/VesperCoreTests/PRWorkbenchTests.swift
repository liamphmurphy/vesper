import XCTest
@testable import VesperCore

final class PRWorkbenchTests: XCTestCase {
    // MARK: - API JSON Decoding & Round-Trips

    func testWorkbenchPRFeedDecoding() throws {
        let json = """
        {
          "configured": true,
          "viewer_login": "octocat",
          "scope": "all",
          "synced_at": "2026-11-30T06:00:00Z",
          "items": [
            {
              "id": "acme/vesper#42",
              "owner": "acme",
              "repo": "vesper",
              "repository": "acme/vesper",
              "number": 42,
              "title": "Add PR Workbench",
              "url": "https://github.com/acme/vesper/pull/42",
              "state": "open",
              "draft": false,
              "author_login": "alice",
              "head_ref": "feat/pr-workbench",
              "base_ref": "main",
              "head_sha": "abc1234",
              "additions": 320,
              "deletions": 45,
              "changed_files": 6,
              "comment_count": 2,
              "review_thread_count": 3,
              "unresolved_thread_count": 1,
              "review_decision": "REVIEW_REQUIRED",
              "ci_state": "failing",
              "authored": false,
              "review_requested": true,
              "direct": true,
              "teams": ["@core"],
              "created_at": "2026-11-29T10:00:00Z",
              "updated_at": "2026-11-30T05:30:00Z",
              "local_review_status": "pending_approval"
            }
          ],
          "pending_reviews": [
            {
              "id": "11111111-1111-1111-1111-111111111111",
              "workspace_id": "22222222-2222-2222-2222-222222222222",
              "user_id": "33333333-3333-3333-3333-333333333333",
              "repo_owner": "acme",
              "repo_name": "vesper",
              "pr_number": 42,
              "pr_url": "https://github.com/acme/vesper/pull/42",
              "title": "Add PR Workbench",
              "head_sha": "abc1234",
              "base_sha": "def5678",
              "draft_event": "REQUEST_CHANGES",
              "draft_body": "Two blockers found.",
              "status": "pending_approval",
              "created_at": "2026-11-30T05:00:00Z",
              "updated_at": "2026-11-30T05:05:00Z"
            }
          ]
        }
        """.data(using: .utf8)!

        let feed = try JSONDecoder().decode(WorkbenchPRFeed.self, from: json)
        XCTAssertTrue(feed.configured)
        XCTAssertEqual(feed.viewerLogin, "octocat")
        XCTAssertEqual(feed.items.count, 1)
        XCTAssertEqual(feed.items[0].id, "acme/vesper#42")
        XCTAssertEqual(feed.items[0].ciState, "failing")
        XCTAssertEqual(feed.items[0].unresolvedThreadCount, 1)
        XCTAssertEqual(feed.items[0].localReviewStatus, "pending_approval")
        XCTAssertEqual(feed.pendingReviews.count, 1)
        XCTAssertEqual(feed.pendingReviews[0].draftEvent, "REQUEST_CHANGES")

        let encoded = try JSONEncoder().encode(feed)
        let roundTripped = try JSONDecoder().decode(WorkbenchPRFeed.self, from: encoded)
        XCTAssertEqual(roundTripped, feed)
    }

    func testPRDetailEnvelopeDecoding() throws {
        let json = """
        {
          "pr": {
            "owner": "acme",
            "repo": "vesper",
            "repository": "acme/vesper",
            "number": 42,
            "title": "Add PR Workbench",
            "body": "Implements pillar 3.",
            "url": "https://github.com/acme/vesper/pull/42",
            "state": "open",
            "draft": false,
            "merged": false,
            "mergeable": true,
            "mergeable_state": "clean",
            "author_login": "alice",
            "head_ref": "feat/pr-workbench",
            "head_sha": "abc1234",
            "base_ref": "main",
            "base_sha": "def5678",
            "additions": 10,
            "deletions": 2,
            "changed_files": 1,
            "created_at": "2026-11-29T10:00:00Z",
            "updated_at": "2026-11-30T05:30:00Z",
            "commits": [
              { "sha": "abc1234", "message": "Initial commit", "author": "alice", "date": "2026-11-29T10:00:00Z" }
            ],
            "files": [
              {
                "filename": "server/main.go",
                "status": "modified",
                "additions": 10,
                "deletions": 2,
                "changes": 12,
                "patch": "@@ -1,2 +1,3 @@\\n package main\\n+var x = 1"
              }
            ],
            "check_runs": [
              { "id": 9001, "name": "go test", "status": "completed", "conclusion": "failure" }
            ],
            "reviews": [],
            "comments": [],
            "threads": [
              {
                "thread_node_id": "PRRT_1",
                "root_id": 501,
                "path": "server/main.go",
                "line": 2,
                "side": "RIGHT",
                "resolved": false,
                "outdated": false,
                "comments": [
                  {
                    "id": 501,
                    "path": "server/main.go",
                    "line": 2,
                    "side": "RIGHT",
                    "author_login": "bob",
                    "body": "Please rename x",
                    "created_at": "2026-11-30T04:00:00Z",
                    "updated_at": "2026-11-30T04:00:00Z"
                  }
                ]
              }
            ]
          },
          "active_review": {
            "draft": {
              "id": "rev-1",
              "repo_owner": "acme",
              "repo_name": "vesper",
              "pr_number": 42,
              "draft_event": "COMMENT",
              "draft_body": "Looking good overall",
              "status": "draft"
            },
            "pending_reviews": [],
            "comments": [
              {
                "id": "cmt-1",
                "review_id": "rev-1",
                "path": "server/main.go",
                "line": 2,
                "side": "RIGHT",
                "body": "Potential SQL injection",
                "source": "ai_prereview",
                "angle": "security",
                "severity": "blocker",
                "status": "suggested"
              }
            ],
            "latest_prereview": {
              "id": "run-1",
              "repo_owner": "acme",
              "repo_name": "vesper",
              "pr_number": 42,
              "status": "completed",
              "angles": ["correctness", "security", "migrations_perf", "tests"],
              "summary_md": "### Summary",
              "findings_count": 1
            }
          },
          "linked_push_request": {
            "id": "push-1",
            "chat_id": "chat-99",
            "branch": "feat/pr-workbench",
            "repo_url": "https://github.com/acme/vesper.git",
            "state": "pushed",
            "pr_url": "https://github.com/acme/vesper/pull/42"
          }
        }
        """.data(using: .utf8)!

        let env = try JSONDecoder().decode(PRDetailEnvelope.self, from: json)
        XCTAssertEqual(env.pr.repository, "acme/vesper")
        XCTAssertEqual(env.pr.files.count, 1)
        XCTAssertEqual(env.pr.checkRuns.first?.id, 9001)
        XCTAssertEqual(env.pr.threads.first?.threadNodeId, "PRRT_1")
        XCTAssertEqual(env.activeReview.draft?.id, "rev-1")
        XCTAssertEqual(env.activeReview.comments.count, 1)
        XCTAssertEqual(env.activeReview.latestPrereview?.findingsCount, 1)
        XCTAssertEqual(env.linkedPushRequest?.chatId, "chat-99")
    }

    func testPreReviewAndFixLoopResponsesDecoding() throws {
        let preJSON = """
        {
          "run": {
            "id": "run-2",
            "status": "completed",
            "angles": ["correctness", "security"],
            "summary_md": "Done",
            "findings_count": 1
          },
          "review": {
            "id": "rev-2",
            "draft_event": "COMMENT",
            "status": "draft"
          },
          "findings": [
            {
              "path": "a.go",
              "line": 12,
              "side": "RIGHT",
              "angle": "security",
              "severity": "blocker",
              "title": "Hardcoded secret",
              "body": "Move to secrets store."
            }
          ],
          "comments": [
            {
              "id": "c-2",
              "review_id": "rev-2",
              "path": "a.go",
              "line": 12,
              "side": "RIGHT",
              "body": "**[security · blocker] Hardcoded secret**",
              "source": "ai_prereview",
              "angle": "security",
              "severity": "blocker",
              "status": "suggested"
            }
          ]
        }
        """.data(using: .utf8)!

        let pre = try JSONDecoder().decode(PRPreReviewResponse.self, from: preJSON)
        XCTAssertEqual(pre.run.id, "run-2")
        XCTAssertEqual(pre.findings.count, 1)
        XCTAssertEqual(pre.comments.count, 1)

        let fixJSON = """
        {
          "chat_id": "chat-123",
          "message_id": "msg-456",
          "linked_push_request_id": "push-789",
          "repository": "acme/vesper",
          "pr_number": 42,
          "branch": "feat/pr-workbench",
          "failing_checks": 2,
          "unresolved_threads": 3
        }
        """.data(using: .utf8)!

        let fix = try JSONDecoder().decode(PRFixLoopResponse.self, from: fixJSON)
        XCTAssertEqual(fix.chatId, "chat-123")
        XCTAssertEqual(fix.messageId, "msg-456")
        XCTAssertEqual(fix.failingChecks, 2)
        XCTAssertEqual(fix.unresolvedThreads, 3)
    }

    func testAPIRequestPathsAndMethods() {
        let listReq = PRWorkbenchAPI.listPRs(scope: "review_requested", refresh: true)
        XCTAssertEqual(listReq.method, "GET")
        XCTAssertEqual(listReq.path, "/api/v1/github/prs")
        XCTAssertTrue(listReq.pathAndQuery.contains("scope=review_requested"))
        XCTAssertTrue(listReq.pathAndQuery.contains("refresh=1"))

        let detailReq = PRWorkbenchAPI.getPRDetail(owner: "acme", repo: "vesper", number: 42)
        XCTAssertEqual(detailReq.path, "/api/v1/github/prs/acme/vesper/42")

        let logReq = PRWorkbenchAPI.getCheckLog(owner: "acme", repo: "vesper", number: 42, checkId: 9001)
        XCTAssertEqual(logReq.path, "/api/v1/github/prs/acme/vesper/42/checks/9001/log")

        let preReq = PRWorkbenchAPI.runPreReview(owner: "acme", repo: "vesper", number: 42, angles: ["security"])
        XCTAssertEqual(preReq.method, "POST")
        XCTAssertEqual(preReq.path, "/api/v1/github/prs/acme/vesper/42/prereview")

        let submitReq = PRWorkbenchAPI.submitReview(reviewId: "rev-1", event: "APPROVE", body: "LGTM")
        XCTAssertEqual(submitReq.method, "POST")
        XCTAssertEqual(submitReq.path, "/api/v1/github/prs/reviews/rev-1/submit")

        let fixReq = PRWorkbenchAPI.launchFixLoop(owner: "acme", repo: "vesper", number: 42, mode: "ci")
        XCTAssertEqual(fixReq.method, "POST")
        XCTAssertEqual(fixReq.path, "/api/v1/github/prs/acme/vesper/42/fix-loop")
    }

    // MARK: - PRWorkbenchLogic

    func testParseRepoOwnerAndNameAndRoutePath() {
        let p1 = PRWorkbenchLogic.parseRepoOwnerAndName("acme/vesper")
        XCTAssertEqual(p1?.owner, "acme")
        XCTAssertEqual(p1?.repo, "vesper")

        let p2 = PRWorkbenchLogic.parseRepoOwnerAndName("https://github.com/acme/vesper.git")
        XCTAssertEqual(p2?.owner, "acme")
        XCTAssertEqual(p2?.repo, "vesper")

        let p3 = PRWorkbenchLogic.parseRepoOwnerAndName("git@github.com:acme/vesper.git")
        XCTAssertEqual(p3?.owner, "acme")
        XCTAssertEqual(p3?.repo, "vesper")

        XCTAssertNil(PRWorkbenchLogic.parseRepoOwnerAndName("not-a-repo"))
        XCTAssertNil(PRWorkbenchLogic.parseRepoOwnerAndName("   "))

        XCTAssertEqual(PRWorkbenchLogic.prRoutePath(owner: "acme", repo: "vesper", number: 42), "/prs/acme/vesper/42")
    }

    func testFilterAndSortScopes() {
        let items: [WorkbenchPRItem] = [
            WorkbenchPRItem(
                id: "acme/vesper#1", owner: "acme", repo: "vesper", repository: "acme/vesper",
                number: 1, title: "Authored passing", authorLogin: "me", ciState: "passing",
                authored: true, reviewRequested: false, updatedAt: "2026-11-30T05:00:00Z"
            ),
            WorkbenchPRItem(
                id: "acme/vesper#2", owner: "acme", repo: "vesper", repository: "acme/vesper",
                number: 2, title: "Review failing CI", authorLogin: "alice", ciState: "failing",
                authored: false, reviewRequested: true, updatedAt: "2026-11-30T04:00:00Z",
                localReviewStatus: "pending_approval"
            ),
            WorkbenchPRItem(
                id: "acme/vesper#3", owner: "acme", repo: "vesper", repository: "acme/vesper",
                number: 3, title: "Review passing", authorLogin: "bob", ciState: "passing",
                authored: false, reviewRequested: true, updatedAt: "2026-11-30T06:00:00Z"
            ),
        ]

        // Pending approval sorts first even if older updated_at
        let all = PRWorkbenchLogic.filterAndSort(items, scope: .all)
        XCTAssertEqual(all.map(\.number), [2, 3, 1])

        let reviewReq = PRWorkbenchLogic.filterAndSort(items, scope: .reviewRequested)
        XCTAssertEqual(reviewReq.map(\.number), [2, 3])

        let authored = PRWorkbenchLogic.filterAndSort(items, scope: .authored)
        XCTAssertEqual(authored.map(\.number), [1])

        let failing = PRWorkbenchLogic.filterAndSort(items, scope: .failingCI)
        XCTAssertEqual(failing.map(\.number), [2])

        let searched = PRWorkbenchLogic.filterAndSort(items, scope: .all, search: "bob")
        XCTAssertEqual(searched.map(\.number), [3])
    }

    func testInlineAnnotationsBucketingAndMetadata() throws {
        let comments: [PRReviewCommentRecord] = [
            PRReviewCommentRecord(id: "s-nit", path: "server/main.go", line: 10, side: "RIGHT", body: "nit", source: "ai_prereview", angle: "correctness", severity: "nit", status: "suggested"),
            PRReviewCommentRecord(id: "s-blocker", path: "./server/main.go", line: 10, side: "RIGHT", body: "sql", source: "ai_prereview", angle: "security", severity: "blocker", status: "suggested"),
            PRReviewCommentRecord(id: "s-dismissed", path: "server/main.go", line: 10, side: "RIGHT", body: "ignore", source: "ai_prereview", angle: "tests", severity: "warning", status: "dismissed"),
            PRReviewCommentRecord(id: "d-1", path: "server/main.go", line: 10, side: "RIGHT", body: "my draft", source: "user", status: "draft"),
            PRReviewCommentRecord(id: "d-left", path: "server/main.go", line: 10, side: "LEFT", body: "old line", source: "user", status: "promoted"),
            PRReviewCommentRecord(id: "other-file", path: "other.go", line: 10, side: "RIGHT", body: "other", source: "user", status: "draft"),
        ]
        let threads: [PRReviewThreadItem] = [
            PRReviewThreadItem(threadNodeId: "T1", rootId: 100, path: "server/main.go", line: 10, side: "RIGHT", resolved: false, outdated: false, comments: []),
        ]

        let buckets = PRWorkbenchLogic.inlineAnnotations(for: "server/main.go", draftComments: comments, ghThreads: threads)
        let bucket = try XCTUnwrap(buckets[10])
        // Blocker sorted ahead of nit; dismissed excluded
        XCTAssertEqual(bucket.suggestions.map(\.id), ["s-blocker", "s-nit"])
        XCTAssertEqual(bucket.draftComments.map(\.id), ["d-1", "d-left"])
        XCTAssertEqual(bucket.threads.count, 1)

        let rightOnly = bucket.matching(side: "RIGHT")
        XCTAssertEqual(rightOnly.draftComments.map(\.id), ["d-1"])
        let leftOnly = bucket.matching(side: "LEFT")
        XCTAssertEqual(leftOnly.draftComments.map(\.id), ["d-left"])

        XCTAssertEqual(PRWorkbenchLogic.angleMeta("migrations_perf").label, "Migrations & Perf")
        XCTAssertEqual(PRWorkbenchLogic.angleMeta("security").tone, "blocked")
        XCTAssertEqual(PRWorkbenchLogic.severityMeta("blocker").tone, "blocked")
        XCTAssertEqual(PRWorkbenchLogic.severityMeta("warning").tone, "human")
        XCTAssertEqual(PRWorkbenchLogic.severityMeta("suggestion").tone, "review")
        XCTAssertEqual(PRWorkbenchLogic.severityMeta("nit").tone, "neutral")
    }

    // MARK: - PRWorkbenchNav

    func testNavModelQueueAndDetailModes() {
        let prItem = WorkbenchPRItem(
            id: "acme/vesper#42", owner: "acme", repo: "vesper", repository: "acme/vesper",
            number: 42, title: "Add PR Workbench", authorLogin: "alice",
            additions: 100, deletions: 20, ciState: "passing",
            reviewRequested: true, localReviewStatus: "pending_approval"
        )

        let queueNav = PRWorkbenchNav.navModel(items: [prItem], scope: .all, search: "")
        XCTAssertEqual(queueNav.id, PRWorkbenchNav.navId)
        XCTAssertEqual(queueNav.picker?.id, PRWorkbenchNav.scopePickerId)
        XCTAssertEqual(queueNav.sections.first?.items.count, 1)
        XCTAssertEqual(queueNav.sections.first?.items.first?.badge?.text, "Review")

        let prDetail = PRDetail(
            owner: "acme", repo: "vesper", repository: "acme/vesper", number: 42,
            title: "Add PR Workbench",
            files: [PRFile(filename: "server/main.go", status: "modified", additions: 10, deletions: 2)]
        )
        let activeComments = [
            PRReviewCommentRecord(id: "c1", path: "server/main.go", line: 5, status: "suggested"),
        ]
        let detailNav = PRWorkbenchNav.navModel(
            items: [prItem],
            scope: .all,
            selectedPR: prDetail,
            activeComments: activeComments,
            selectedFilePath: "server/main.go"
        )
        XCTAssertEqual(detailNav.title, "PR #42")
        XCTAssertEqual(detailNav.sections.count, 2)
        XCTAssertEqual(detailNav.sections[1].items.first?.badge?.text, "1")
        XCTAssertEqual(detailNav.selectedId, PRWorkbenchNav.fileNavId("server/main.go"))

        // Nav command translation
        XCTAssertEqual(
            PRWorkbenchNav.navAction(for: .navPicker(navigatorId: PRWorkbenchNav.navId, pickerId: PRWorkbenchNav.scopePickerId, value: "failing_ci")),
            .selectScope(.failingCI)
        )
        XCTAssertEqual(
            PRWorkbenchNav.navAction(for: .navActivate(navigatorId: PRWorkbenchNav.navId, itemId: PRWorkbenchNav.prNavId(owner: "acme", repo: "vesper", number: 42), newTab: true)),
            .openPR(owner: "acme", repo: "vesper", number: 42, newTab: true)
        )
        XCTAssertEqual(
            PRWorkbenchNav.navAction(for: .navActivate(navigatorId: PRWorkbenchNav.navId, itemId: PRWorkbenchNav.fileNavId("server/main.go"), newTab: false)),
            .selectFile("server/main.go")
        )
    }

    func testResolveExternalURLRoutesGitHubPRsWhenEnabledAndRespectsOptOutAndOptionClick() {
        let prURL = URL(string: "https://github.com/acme/vesper/pull/42/files?w=1#diff-123")!
        let wwwPRURL = URL(string: "https://www.github.com/acme/vesper/pull/42")!
        let issueURL = URL(string: "https://github.com/acme/vesper/issues/42")!
        let blobURL = URL(string: "https://github.com/acme/vesper/blob/main/README.md")!
        let otherURL = URL(string: "https://example.com/pull/42")!

        // Enabled: GitHub PR URLs route to PR Workbench regardless of in-app browser preference.
        XCTAssertEqual(
            PRWorkbenchLogic.resolveExternalURL(prURL, openPRsInWorkbench: true, openLinksInBrowser: true),
            .prWorkbench(path: "/prs/acme/vesper/42")
        )
        XCTAssertEqual(
            PRWorkbenchLogic.resolveExternalURL(wwwPRURL, openPRsInWorkbench: true, openLinksInBrowser: false),
            .prWorkbench(path: "/prs/acme/vesper/42")
        )

        // Opted out: falls back to Vesper Browser or system browser.
        XCTAssertEqual(
            PRWorkbenchLogic.resolveExternalURL(prURL, openPRsInWorkbench: false, openLinksInBrowser: true),
            .vesperBrowser(prURL)
        )
        XCTAssertEqual(
            PRWorkbenchLogic.resolveExternalURL(prURL, openPRsInWorkbench: false, openLinksInBrowser: false),
            .systemBrowser(prURL)
        )

        // Holding Option always opens in the system browser.
        XCTAssertEqual(
            PRWorkbenchLogic.resolveExternalURL(prURL, openPRsInWorkbench: true, openLinksInBrowser: true, optionHeld: true),
            .systemBrowser(prURL)
        )

        // Non-PR URLs never route to PR Workbench.
        for nonPR in [issueURL, blobURL, otherURL] {
            XCTAssertEqual(
                PRWorkbenchLogic.resolveExternalURL(nonPR, openPRsInWorkbench: true, openLinksInBrowser: true),
                .vesperBrowser(nonPR)
            )
            XCTAssertEqual(
                PRWorkbenchLogic.resolveExternalURL(nonPR, openPRsInWorkbench: true, openLinksInBrowser: false),
                .systemBrowser(nonPR)
            )
        }
    }
}
