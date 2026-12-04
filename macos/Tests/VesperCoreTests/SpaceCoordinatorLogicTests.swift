import XCTest
@testable import VesperCore

final class SpaceCoordinatorLogicTests: XCTestCase {
    private func thread(
        id: String,
        state: API.SpaceCoordinatorState,
        pendingApprovals: Int = 0,
        tokensUsed: Int = 1_200,
        cap: Int? = 50_000,
        updatedAt: String = "2026-12-04T05:00:00Z"
    ) -> API.SpaceCoordinatorThread {
        API.SpaceCoordinatorThread(
            chatId: id,
            chatState: state == .working ? .running : .idle,
            coordinatorState: state,
            createdAt: "2026-12-04T04:00:00Z",
            harness: "claude",
            model: "sonnet",
            pendingApprovals: pendingApprovals,
            tainted: false,
            tier: .standard,
            title: "Thread \(id)",
            tokenBudgetCap: cap,
            tokensUsed: tokensUsed,
            updatedAt: updatedAt
        )
    }

    func testGroupThreadsSeparatesIntoFourBucketsAndPrioritizesPausedAndApprovals() {
        let threads = [
            thread(id: "t-resolved", state: .resolved, updatedAt: "2026-12-04T05:01:00Z"),
            thread(id: "t-working", state: .working, updatedAt: "2026-12-04T05:02:00Z"),
            thread(id: "t-ready", state: .readyForReview, updatedAt: "2026-12-04T05:03:00Z"),
            thread(id: "t-wait-1", state: .waitingOnYou, pendingApprovals: 1, updatedAt: "2026-12-04T05:05:00Z"),
            thread(id: "t-wait-2", state: .waitingOnYou, pendingApprovals: 3, updatedAt: "2026-12-04T05:04:00Z"),
            thread(id: "t-paused", state: .pausedBudget, pendingApprovals: 0, updatedAt: "2026-12-04T05:00:00Z"),
        ]

        let grouped = SpaceCoordinatorLogic.groupThreads(threads)
        XCTAssertEqual(grouped.waitingOnYou.map(\.chatId), ["t-paused", "t-wait-2", "t-wait-1"])
        XCTAssertEqual(grouped.working.map(\.chatId), ["t-working"])
        XCTAssertEqual(grouped.readyForReview.map(\.chatId), ["t-ready"])
        XCTAssertEqual(grouped.resolved.map(\.chatId), ["t-resolved"])
        XCTAssertEqual(grouped.totalCount, 6)
        XCTAssertEqual(grouped.activeCount, 5)
    }

    func testBudgetFormattingAndFraction() {
        XCTAssertEqual(SpaceCoordinatorLogic.budgetLabel(used: 12_500, cap: 50_000), "12.5k / 50k")
        XCTAssertEqual(SpaceCoordinatorLogic.budgetLabel(used: 400, cap: nil), "400 tok")
        XCTAssertEqual(SpaceCoordinatorLogic.budgetFraction(used: 25_000, cap: 50_000), 0.5)
        XCTAssertEqual(SpaceCoordinatorLogic.budgetFraction(used: 80_000, cap: 50_000), 1.0)
        XCTAssertNil(SpaceCoordinatorLogic.budgetFraction(used: 1_000, cap: nil))
    }

    func testInboxItemIdParsingForCoordinatorKinds() {
        let uuid = "01a23f77-4d27-7f3f-8fb7-edead305c7b3"
        XCTAssertEqual(SpaceCoordinatorLogic.budgetPausedChatId(fromInboxItemId: "budget_paused:\(uuid)"), uuid)
        XCTAssertNil(SpaceCoordinatorLogic.budgetPausedChatId(fromInboxItemId: "budget_paused:not-a-uuid"))
        XCTAssertNil(SpaceCoordinatorLogic.budgetPausedChatId(fromInboxItemId: "approval:\(uuid)"))

        XCTAssertEqual(SpaceCoordinatorLogic.memoryProposalId(fromInboxItemId: "space_memory_proposal:\(uuid)"), uuid)
        XCTAssertNil(SpaceCoordinatorLogic.memoryProposalId(fromInboxItemId: "space_memory_proposal:bad"))
    }

    func testInboxTrayAndNotificationPolicyHandleCoordinatorKindsAndEvents() {
        XCTAssertEqual(InboxTray.action(kind: "budget_paused"), .open(label: "Review budget"))
        XCTAssertEqual(InboxTray.action(kind: "space_memory_proposal"), .open(label: "Review memory"))
        XCTAssertTrue(InboxTray.kindRank("budget_paused") < InboxTray.kindRank("suggestion"))
        XCTAssertTrue(InboxTray.kindRank("space_memory_proposal") < InboxTray.kindRank("suggestion"))

        XCTAssertTrue(NotificationLogic.shouldRefreshInbox(forEvent: "chat.updated"))
        XCTAssertFalse(NotificationLogic.shouldRefreshInbox(forEvent: "chat.delta"))
        XCTAssertFalse(NotificationLogic.shouldRefreshInbox(forEvent: "run.event"))
    }

    func testInboxItemDecodesSpaceId() throws {
        let json = """
        {
          "id": "budget_paused:01a23f77-4d27-7f3f-8fb7-edead305c7b3",
          "kind": "budget_paused",
          "title": "Refactor worker",
          "summary": "Paused after reaching its token budget cap",
          "href": "/chat/01a23f77-4d27-7f3f-8fb7-edead305c7b3",
          "created_at": "2026-12-04T05:00:00Z",
          "resolved": false,
          "read": false,
          "needs_you": true,
          "space_id": "01a23f77-4d27-7f3f-8fb7-edead305c7b4"
        }
        """.data(using: .utf8)!
        let decoded = try JSONDecoder().decode(InboxItem.self, from: json)
        XCTAssertEqual(decoded.spaceId, "01a23f77-4d27-7f3f-8fb7-edead305c7b4")
    }

    func testChatInspectorAddsCoordinatorThreadsTabFirstWithWaitingBadge() {
        let session = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "assistant", id: "a1", name: "Assistant"),
            archived: false,
            createdAt: "2026-12-04T05:00:00Z",
            effort: .medium,
            harness: API.Harness(rawValue: "claude-code"),
            id: "chat-coord-1",
            isCoordinator: true,
            messageCount: 1,
            model: "sonnet",
            revision: 1,
            state: .idle,
            title: "Space Coordinator",
            unread: 0,
            updatedAt: "2026-12-04T05:00:00Z"
        )

        let model = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(
            chatId: session.id,
            session: session,
            open: true,
            coordinatorThreadCount: 3,
            coordinatorWaitingCount: 2
        ))
        XCTAssertEqual(model.tabs.first?.id, ChatInspectorLogic.coordinatorTabId)
        XCTAssertEqual(model.tabs.first?.label, "Threads")
        XCTAssertEqual(model.tabs.first?.badge?.text, "2")
        XCTAssertEqual(model.tabs.first?.badge?.tone, .warning)
    }
}
