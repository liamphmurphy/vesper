import XCTest
@testable import VesperCore

final class CompanionNeedsYouLogicTests: XCTestCase {
    private let now = APIDate.parse("2026-12-01T12:00:00Z")!

    private func inbox(_ id: String, kind: String, needsYou: Bool = true, resolved: Bool = false, createdAt: String = "2026-12-01T10:00:00Z") -> InboxItem {
        InboxItem(id: id, kind: kind, title: id, createdAt: createdAt, resolved: resolved, needsYou: needsYou)
    }

    func testActionableKeepsOnlyWaitingItemsPerSource() {
        let snapshot = CompanionNeedsYouLogic.Snapshot(
            inbox: [
                inbox("approval:1", kind: "approval"),
                inbox("merged:2", kind: "merged", needsYou: false),
                inbox("question:3", kind: "question", resolved: true),
            ],
            pushRequests: [
                MissionPushRequest(id: "p1", chatId: "c", repository: "r", branch: "b", title: "t", state: .pending),
                MissionPushRequest(id: "p2", chatId: "c", repository: "r", branch: "b", title: "t", state: .staging),
            ],
            prReviews: [PRReviewRecord(id: "r1", status: "pending_approval"), PRReviewRecord(id: "r2", status: "draft")],
            mailDrafts: [MailDraft(id: "m1"), MailDraft(id: "m2", status: "sent")],
            calendarProposals: [CalendarProposal(id: "c1"), CalendarProposal(id: "c2", status: "approved")],
            knowledgeReviews: [
                PendingKnowledgeReview(id: "k1", pageId: "p", pageTitle: "Page", state: "suggested"),
                PendingKnowledgeReview(
                    id: "k2", pageId: "p", pageTitle: "Page", state: "published",
                    changes: [KnowledgePageChange(raw: ["index": .int(0), "state": .string("accepted")])]
                ),
            ],
            decisions: [
                WarRoomDecisionEntry(id: "d1", title: "Due", reviewDueAt: "2026-11-30T00:00:00Z"),
                WarRoomDecisionEntry(id: "d2", title: "Later", reviewDueAt: "2027-02-01T00:00:00Z"),
                WarRoomDecisionEntry(id: "d3", title: "Done", reviewDueAt: "2026-11-01T00:00:00Z", status: "reviewed"),
            ]
        )

        let actionable = CompanionNeedsYouLogic.actionable(snapshot, now: now)

        XCTAssertEqual(actionable.inbox.map(\.id), ["approval:1"])
        XCTAssertEqual(actionable.pushRequests.map(\.id), ["p1"])
        XCTAssertEqual(actionable.prReviews.map(\.id), ["r1"])
        XCTAssertEqual(actionable.mailDrafts.map(\.id), ["m1"])
        XCTAssertEqual(actionable.calendarProposals.map(\.id), ["c1"])
        XCTAssertEqual(actionable.knowledgeReviews.map(\.id), ["k1"])
        XCTAssertEqual(actionable.decisions.map(\.id), ["d1"])
        XCTAssertEqual(CompanionNeedsYouLogic.total(actionable), 7)
        XCTAssertEqual(CompanionNeedsYouLogic.sections(actionable).map(\.kind), CompanionNeedsYouLogic.Kind.allCases)
    }

    func testWikiSuggestionIsListedOnceUnderKnowledge() {
        let snapshot = CompanionNeedsYouLogic.Snapshot(
            inbox: [inbox("suggestion:v1", kind: "suggestion"), inbox("suggestion:v9", kind: "suggestion")],
            knowledgeReviews: [PendingKnowledgeReview(id: "v1", pageId: "p", pageTitle: "Page", state: "suggested")]
        )

        let actionable = CompanionNeedsYouLogic.actionable(snapshot, now: now)

        XCTAssertEqual(actionable.inbox.map(\.id), ["suggestion:v9"])
        XCTAssertEqual(actionable.knowledgeReviews.map(\.id), ["v1"])
        XCTAssertEqual(CompanionNeedsYouLogic.total(actionable), 2)
    }

    func testSectionsDropEmptyGroupsAndOrderOldestFirst() {
        let snapshot = CompanionNeedsYouLogic.Snapshot(
            mailDrafts: [
                MailDraft(id: "new", createdAt: "2026-12-01T11:00:00Z"),
                MailDraft(id: "old", createdAt: "2026-12-01T09:00:00Z"),
            ]
        )

        let actionable = CompanionNeedsYouLogic.actionable(snapshot, now: now)

        XCTAssertEqual(actionable.mailDrafts.map(\.id), ["old", "new"])
        let sections = CompanionNeedsYouLogic.sections(actionable)
        XCTAssertEqual(sections.map(\.kind), [.mailDrafts])
        XCTAssertEqual(sections.first?.count, 2)
    }

    func testPhoneDecidesOnlyRunApprovals() {
        let uuid = "6f1c1a52-6d1e-4c1f-9d55-0b9a2b3c4d5e"
        XCTAssertTrue(CompanionNeedsYouLogic.canDecide(inbox("approval:\(uuid)", kind: "approval")))
        // Companion tokens are refused on connector and API secret approval routes.
        XCTAssertFalse(CompanionNeedsYouLogic.canDecide(inbox("connector_approval:\(uuid)", kind: "connector_approval")))
        XCTAssertFalse(CompanionNeedsYouLogic.canDecide(inbox("secret_approval:\(uuid)", kind: "secret_approval")))
        XCTAssertFalse(CompanionNeedsYouLogic.canDecide(inbox("approval:not-a-uuid", kind: "approval")))
    }

    func testReplyNeedsTicketAgentAndRun() {
        var item = InboxItem(
            id: "question:r1", kind: "question", title: "Q", ticketKey: "VES-12", needsYou: true,
            agent: AgentRef(name: "Quill", handle: "quill"), runId: "r1"
        )
        XCTAssertTrue(CompanionNeedsYouLogic.canReply(item))
        item.runId = nil
        XCTAssertFalse(CompanionNeedsYouLogic.canReply(item))
    }

    func testDestinationForHref() {
        XCTAssertEqual(CompanionNeedsYouLogic.destination(forHref: "/chat/abc?m=1"), .chat(id: "abc"))
        XCTAssertEqual(CompanionNeedsYouLogic.destination(forHref: "/runs/r-1"), .run(id: "r-1"))
        XCTAssertEqual(
            CompanionNeedsYouLogic.destination(forHref: "https://github.com/o/r/pull/1"),
            .external(URL(string: "https://github.com/o/r/pull/1")!)
        )
        XCTAssertNil(CompanionNeedsYouLogic.destination(forHref: "/tickets/VES-1"))
    }

    func testKnowledgeResolutionDecidesPendingChangesOrTheSuggestion() {
        let withChanges = PendingKnowledgeReview(
            id: "v", pageId: "p", pageTitle: "P", state: "published",
            changes: [
                KnowledgePageChange(raw: ["index": .int(0), "state": .string("pending")]),
                KnowledgePageChange(raw: ["index": .int(1), "state": .string("accepted")]),
                KnowledgePageChange(raw: ["index": .int(2)]),
            ]
        )
        XCTAssertEqual(
            CompanionNeedsYouLogic.knowledgeResolution(withChanges, accept: false),
            .changes([KnowledgeReviewDecision(index: 0, accept: false), KnowledgeReviewDecision(index: 2, accept: false)])
        )
        let suggestion = PendingKnowledgeReview(id: "v", pageId: "p", pageTitle: "P", state: "suggested")
        XCTAssertEqual(CompanionNeedsYouLogic.knowledgeResolution(suggestion, accept: true), .suggestion(accept: true))
    }

    func testStagedCommentsAreTheOnesSubmissionPosts() {
        let comments = [
            PRReviewCommentRecord(id: "1", reviewId: "r", status: "draft"),
            PRReviewCommentRecord(id: "2", reviewId: "r", status: "promoted"),
            PRReviewCommentRecord(id: "3", reviewId: "r", status: "dismissed"),
            PRReviewCommentRecord(id: "4", reviewId: "other", status: "draft"),
        ]
        XCTAssertEqual(CompanionNeedsYouLogic.stagedComments(comments, reviewId: "r").map(\.id), ["1", "2"])
    }

    func testClearSummaryCountsClearableBucketsAndSkipsDecisions() {
        let snapshot = CompanionNeedsYouLogic.Snapshot(
            inbox: [inbox("approval:1", kind: "approval"), inbox("question:2", kind: "question")],
            pushRequests: [
                MissionPushRequest(id: "p1", chatId: "c1", repository: "o/r", branch: "b1", title: "T1", state: .pending),
                MissionPushRequest(id: "p2", chatId: "c2", repository: "o/r", branch: "b2", title: "T2", state: .staging),
            ],
            prReviews: [PRReviewRecord(id: "rev1", status: "pending_approval")],
            mailDrafts: [MailDraft(id: "d1", status: "pending_approval")],
            calendarProposals: [CalendarProposal(id: "cal1", status: "pending")],
            knowledgeReviews: [PendingKnowledgeReview(id: "k1", pageId: "pg1", pageTitle: "P", state: "suggested")],
            decisions: [WarRoomDecisionEntry(id: "dec1", title: "D1", reviewDueAt: "2026-01-01T00:00:00Z")]
        )
        let summary = CompanionNeedsYouLogic.clearSummary(snapshot)
        XCTAssertEqual(summary.inboxIds, ["approval:1", "question:2"])
        XCTAssertEqual(summary.pushRequestIds, ["p1"])
        XCTAssertEqual(summary.prReviewIds, ["rev1"])
        XCTAssertEqual(summary.mailDraftIds, ["d1"])
        XCTAssertEqual(summary.calendarProposalIds, ["cal1"])
        XCTAssertEqual(summary.knowledgeReviewIds, ["k1"])
        XCTAssertEqual(summary.skippedDecisionsCount, 1)
        XCTAssertEqual(summary.inboxCount, 2)
        XCTAssertEqual(summary.nonInboxClearableCount, 5)
        XCTAssertEqual(summary.totalClearableCount, 7)
    }
}
