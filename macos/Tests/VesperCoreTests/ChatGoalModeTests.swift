import XCTest
import VesperClient
@testable import VesperCore

final class ChatGoalModeTests: XCTestCase {

    func testInboxLogicRecognizesGoalPausedAndParsesGoalId() {
        let meta = InboxLogic.kind("goal_paused")
        XCTAssertEqual(meta.label, "Goal paused")
        XCTAssertEqual(meta.tone, .human)
        XCTAssertEqual(shWsInboxGoalPausedId(itemId: "goal_paused:abc-123"), "abc-123")
        XCTAssertNil(shWsInboxGoalPausedId(itemId: "budget_paused:abc-123"))
    }

    func testChatNavMarksActiveGoalChats() {
        var input = ChatNav.Input()
        input.chats = [
            ChatNav.ChatRow(
                id: "c1",
                title: "Sync port",
                state: "idle",
                unread: 0,
                pinned: false,
                temporary: false,
                archived: false,
                lastMessageAt: "2026-12-14T12:00:00Z",
                createdAt: "2026-12-14T12:00:00Z"
            ),
        ]
        input.activeGoalChatIds = ["c1"]
        let nav = ChatNav.model(input)
        let row = nav.sections.flatMap(\.items).first(where: { $0.id == "c1" })
        XCTAssertEqual(row?.icon, "target")
        XCTAssertEqual(row?.badge?.text, "Goal")
        XCTAssertEqual(row?.badge?.tone, .human)
    }

    func testGoalAPIRequestBuildersMatchOpenAPIRoutes() {
        XCTAssertEqual(API.getChatGoalState(id: "c1").path, "/api/v1/chats/c1/goal")
        XCTAssertEqual(API.listActiveGoalChats().path, "/api/v1/goals/active-chats")
        XCTAssertEqual(API.pauseGoal(goalId: "g1").path, "/api/v1/goals/g1/pause")
        XCTAssertEqual(API.acceptGoalDone(goalId: "g1").path, "/api/v1/goals/g1/accept-done")
        XCTAssertEqual(API.stopGoal(goalId: "g1").path, "/api/v1/goals/g1/stop")
    }
}
