import XCTest
import VesperClient
@testable import VesperCore

final class ChatGoalModeTests: XCTestCase {
    func testGoalModeUniFFIHelpersRoundTripFromSwift() {
        XCTAssertEqual(glFormatTokens(tokens: 4_000_000), "4M")
        XCTAssertEqual(glFormatSpend(usd: 25.0), "$25")
        XCTAssertEqual(glFormatDuration(secs: 754), "12m 34s")
        XCTAssertEqual(glCountdownLabel(remainingSecs: 22), "Continuing in 22s")

        let pill = glComposerPillState(input: GlComposerPillInput(
            hasActiveGoal: true,
            goalStatus: "running_worker",
            criteriaMet: 3,
            criteriaTotal: 5,
            hasPendingProposal: false
        ))
        XCTAssertEqual(pill.label, "Goal · 3/5")
        XCTAssertTrue(pill.active)
        XCTAssertEqual(pill.tone, "accent")

        let pausedBadge = glInspectorBadge(status: "paused_needs_you", criteriaMet: 2, criteriaTotal: 5)
        XCTAssertEqual(pausedBadge.text, "!")
        XCTAssertEqual(pausedBadge.tone, "warning")
        XCTAssertFalse(pausedBadge.busy)
    }

    func testInspectorIncludesGoalTabWhenGoalPresent() {
        let goal = API.GoalRun(
            approvedProtectedExceptions: [],
            autoContinueSec: 30,
            budgetPeriod: .total,
            chatId: "chat-1",
            completedAt: nil,
            consecutiveNoProgress: 0,
            countdownUntil: nil,
            createdAt: "2026-12-14T12:00:00Z",
            criteria: [
                API.GoalCriterion(evidence: "ok", id: "c1", source: "your message", status: "met", text: "Port core"),
                API.GoalCriterion(evidence: "", id: "c2", source: "Space PR gates", status: "pending", text: "Gates green"),
            ],
            currentIteration: 2,
            elapsedWallSec: 120,
            id: "goal-1",
            lifetime: .bounded,
            maxIterations: 8,
            maxSpendUsd: 25.0,
            maxTokens: 4_000_000,
            maxWallClockSec: 21_600,
            notifyPolicy: [:],
            originalPrompt: "Port core",
            pauseOptions: [],
            pauseReason: "",
            pauseSummary: "",
            pendingSteerNote: "",
            periodSpendUsd: 1.2,
            periodStartedAt: "2026-12-14T12:00:00Z",
            protectedPaths: ["tests/**"],
            quietWakes: 0,
            source: "chat",
            spendUsdVerifier: 0.2,
            spendUsdWorker: 1.0,
            stallThreshold: 2,
            startCommitSha: "abc1234",
            startedAt: nil,
            status: "running_worker",
            surface: .chat,
            title: "Port core",
            tokensUsedVerifier: 10_000,
            tokensUsedWorker: 50_000,
            updatedAt: "2026-12-14T12:02:00Z",
            verifierEffort: "high",
            verifierHarness: "codex",
            verifierModel: "",
            verifierPersonaId: nil,
            workerHarness: "claude-code",
            workerModel: "",
            workerPersonaId: nil,
            workerSpeed: .standard
        )
        let bundle = API.GoalStateBundle(
            defaultVerifier: API.GoalVerifierChoice(
                crossHarness: true,
                effort: "high",
                harness: "codex",
                model: "",
                personaId: nil,
                personaName: "Verifier"
            ),
            goal: goal,
            iterations: [],
            proposals: [],
            suppressGoalSuggestions: false
        )

        let model = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(
            chatId: "chat-1",
            goalState: bundle
        ))
        let goalTab = model.tabs.first(where: { $0.id == ChatInspectorLogic.goalTabId })
        XCTAssertNotNil(goalTab)
        XCTAssertEqual(goalTab?.label, "Goal")
        XCTAssertEqual(goalTab?.icon, "target")
        XCTAssertEqual(goalTab?.busy, true)
        XCTAssertEqual(goalTab?.badge?.text, "1/2")
    }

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
