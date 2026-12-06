import XCTest
@testable import VesperCore

final class SpaceBoardLogicTests: XCTestCase {
    private let now = APIDate.parse("2026-12-06T12:00:00Z")!

    private func chat(
        _ id: String,
        state: API.ChatState = .idle,
        unread: Int = 0,
        at: String = "2026-12-06T10:00:00Z",
        preview: String? = nil,
        persona: String? = "Judy",
        error: String? = nil,
        workBranches: [String]? = nil
    ) -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(colorIndex: 1, handle: "judy", id: "agent-judy", name: "Judy"),
            archived: false,
            createdAt: at,
            error: error,
            harness: API.Harness(rawValue: "claude"),
            id: id,
            lastMessageAt: at,
            messageCount: 2,
            model: "claude-sonnet",
            persona: persona.map { API.PersonaSummary(color: "#64748b", id: "p-\($0.lowercased())", name: $0) },
            preview: preview,
            revision: 1,
            state: state,
            title: "Chat \(id)",
            unread: unread,
            updatedAt: at,
            workBranches: workBranches
        )
    }

    private func thread(
        _ id: String,
        state: API.SpaceCoordinatorState,
        chatState: API.ChatState = .idle,
        pendingApprovals: Int = 0,
        prNumber: Int? = nil,
        prState: String? = nil,
        branches: [String]? = nil,
        tokensUsed: Int = 1_000,
        cap: Int? = nil,
        at: String = "2026-12-06T09:00:00Z"
    ) -> API.SpaceCoordinatorThread {
        API.SpaceCoordinatorThread(
            branches: branches,
            chatId: id,
            chatState: chatState,
            coordinatorState: state,
            createdAt: "2026-12-01T00:00:00Z",
            harness: "claude",
            model: "sonnet",
            pendingApprovals: pendingApprovals,
            personaId: "p-ada",
            personaName: "Ada",
            prNumber: prNumber,
            prState: prState,
            tainted: false,
            tier: .standard,
            title: "Thread \(id)",
            tokenBudgetCap: cap,
            tokensUsed: tokensUsed,
            updatedAt: at
        )
    }

    private func branch(
        _ chatId: String,
        _ name: String,
        active: Bool = true,
        prNumber: Int? = nil,
        prState: API.PullRequestState? = nil,
        pushState: String? = nil,
        at: String = "2026-12-06T08:00:00Z"
    ) -> API.ChatSpaceBranch {
        API.ChatSpaceBranch(
            active: active, branch: name, chatId: chatId, chatTitle: "Chat \(chatId)",
            dirty: false, live: false, prNumber: prNumber, prState: prState,
            pushState: pushState, repoUrl: "https://github.com/a/b.git", updatedAt: at
        )
    }

    private func inbox(
        _ id: String,
        kind: API.InboxItem.Kind,
        chatId: String?,
        summary: String = "",
        title: String = "Item",
        at: String = "2026-12-06T11:00:00Z",
        needsYou: Bool = true,
        read: Bool = false,
        resolved: Bool = false
    ) -> API.InboxItem {
        API.InboxItem(
            chatId: chatId, createdAt: at, href: chatId.map { "/chat/\($0)" } ?? "/inbox", id: id,
            kind: kind, needsYou: needsYou, project: "", read: read, resolved: resolved,
            spaceId: "sp-1", summary: summary, ticketKey: "", title: title
        )
    }

    private func task(
        _ id: String,
        done: Bool = false,
        position: Int = 0,
        chatId: String? = nil,
        at: String = "2026-12-05T00:00:00Z"
    ) -> API.ChatSpaceTask {
        API.ChatSpaceTask(
            chatId: chatId, createdAt: "2026-12-01T00:00:00Z", done: done, id: id, notes: "",
            position: position, spaceId: "sp-1", title: "Task \(id)", updatedAt: at
        )
    }

    private func build(
        chats: [API.ChatSession] = [],
        threads: [API.SpaceCoordinatorThread] = [],
        branches: [API.ChatSpaceBranch] = [],
        inbox: [API.InboxItem] = [],
        tasks: [API.ChatSpaceTask] = [],
        coordinatorChatId: String? = nil
    ) -> SpaceBoardLogic.Board {
        SpaceBoardLogic.build(
            chats: chats, threads: threads, branches: branches, inbox: inbox, tasks: tasks,
            coordinatorChatId: coordinatorChatId, now: now
        )
    }

    // MARK: - Bucketing

    func testCoordinatorThreadsBucketByStateAndDedupAgainstChats() {
        let board = build(
            chats: [chat("t-wait"), chat("t-work", state: .running), chat("t-ready"), chat("t-done"), chat("plain")],
            threads: [
                thread("t-wait", state: .waitingOnYou),
                thread("t-work", state: .working, chatState: .running),
                thread("t-ready", state: .readyForReview, prNumber: 868, prState: "open"),
                thread("t-done", state: .resolved, prNumber: 860, prState: "merged"),
            ]
        )

        XCTAssertEqual(board.waitingOnYou.map(\.chatId), ["t-wait"])
        XCTAssertEqual(board.working.map(\.chatId), ["t-work"])
        XCTAssertEqual(board.readyForReview.map(\.chatId), ["t-ready"])
        XCTAssertEqual(board.doneThisWeek.map(\.chatId), ["t-done"])
        XCTAssertEqual(board.conversations.map(\.id), ["plain"])

        XCTAssertEqual(board.readyForReview.first?.status, SpaceBoardLogic.Status("PR open", .review))
        XCTAssertEqual(board.doneThisWeek.first?.status, SpaceBoardLogic.Status("Merged", .done))
        XCTAssertTrue(board.working.first?.running ?? false)
        XCTAssertEqual(board.working.first?.personaName, "Ada")
        XCTAssertEqual(board.working.first?.action, .steer)
        XCTAssertEqual(board.waitingOnYou.first?.action, .answer)
        XCTAssertEqual(board.readyForReview.first?.action, .review)
    }

    func testPlainChatsBucketFromStateBranchesAndUnread() {
        let board = build(
            chats: [
                chat("running", state: .running),
                chat("failed", state: .failed, error: "Harness crashed\nstack…"),
                chat("push", workBranches: ["feat/push"]),
                chat("pr"),
                chat("unread", unread: 2),
                chat("merged"),
                chat("idle"),
            ],
            branches: [
                branch("push", "feat/push", pushState: "pending"),
                branch("pr", "feat/pr", prNumber: 42, prState: .open, pushState: "pushed"),
                branch("merged", "feat/merged", active: false, prNumber: 41, prState: .merged, at: "2026-12-04T00:00:00Z"),
            ]
        )

        XCTAssertEqual(board.working.map(\.chatId), ["running"])
        XCTAssertEqual(Set(board.waitingOnYou.map(\.chatId)), ["failed", "push", "unread"])
        XCTAssertEqual(board.readyForReview.map(\.chatId), ["pr"])
        XCTAssertEqual(board.doneThisWeek.map(\.chatId), ["merged"])
        XCTAssertEqual(board.conversations.map(\.id), ["idle"])

        let push = board.waitingOnYou.first { $0.chatId == "push" }
        XCTAssertEqual(push?.status, SpaceBoardLogic.Status("Approve push", .waiting))
        XCTAssertEqual(push?.meta, "Asks to push \u{00B7} feat/push")
        XCTAssertEqual(board.waitingOnYou.first { $0.chatId == "failed" }?.meta, "Harness crashed")
        XCTAssertEqual(board.waitingOnYou.first { $0.chatId == "unread" }?.meta, "2 new replies")
        XCTAssertEqual(board.readyForReview.first?.meta, "PR #42")
    }

    func testInboxAttentionWinsAndUnlinkedItemsStaySeparate() {
        let board = build(
            chats: [chat("asking", state: .running), chat("t-work")],
            threads: [thread("t-work", state: .working, chatState: .running)],
            inbox: [
                inbox("q1", kind: .question, chatId: "asking", summary: "Which base branch?\nMore detail"),
                inbox("a1", kind: .connectorApproval, chatId: nil, title: "Allow Linear"),
                inbox("done", kind: .question, chatId: "t-work", read: true),
                inbox("news", kind: .merged, chatId: "t-work", needsYou: false),
                inbox("mem", kind: .spaceMemoryProposal, chatId: nil),
            ]
        )

        XCTAssertEqual(board.waitingOnYou.map(\.chatId), ["asking"])
        XCTAssertEqual(board.waitingOnYou.first?.status, SpaceBoardLogic.Status("Question", .waiting))
        XCTAssertEqual(board.waitingOnYou.first?.meta, "Which base branch?")
        XCTAssertEqual(board.waitingOnYou.first?.timestamp, "2026-12-06T11:00:00Z")
        XCTAssertEqual(board.working.map(\.chatId), ["t-work"])
        XCTAssertEqual(board.unlinkedAttention.map(\.id), ["a1"])
        XCTAssertEqual(board.waitingCount, 2)
    }

    func testIdleCoordinatorChatIsNotTrackedWorkAndLeadsConversations() {
        let board = build(
            chats: [
                chat("newer", at: "2026-12-06T11:00:00Z"),
                chat("coord", state: .running, at: "2026-12-05T11:00:00Z"),
            ],
            coordinatorChatId: "coord"
        )

        XCTAssertTrue(board.working.isEmpty)
        XCTAssertTrue(board.waitingOnYou.isEmpty)
        XCTAssertEqual(board.conversations.map(\.id), ["coord", "newer"])
    }

    func testCoordinatorQuestionWaitsOnYou() {
        let board = build(
            chats: [
                chat("newer", at: "2026-12-06T11:00:00Z"),
                chat("coord", state: .running, at: "2026-12-05T11:00:00Z"),
            ],
            inbox: [inbox("q", kind: .question, chatId: "coord")],
            coordinatorChatId: "coord"
        )

        XCTAssertEqual(board.waitingOnYou.map(\.chatId), ["coord"])
        XCTAssertEqual(board.waitingCount, 1)
        XCTAssertTrue(board.unlinkedAttention.isEmpty)
        XCTAssertEqual(board.conversations.map(\.id), ["newer"])
    }

    func testCoordinatorQuestionSurfacesEvenWhenItsChatIsNotListed() {
        let board = build(
            chats: [chat("newer", at: "2026-12-06T11:00:00Z")],
            inbox: [inbox("q", kind: .question, chatId: "coord")],
            coordinatorChatId: "coord"
        )

        XCTAssertEqual(board.unlinkedAttention.map(\.id), ["q"])
        XCTAssertEqual(board.waitingCount, 1)
    }

    func testTaskMutationsRefreshTheTaskList() {
        XCTAssertTrue(SpaceBoardLogic.taskInvalidation.matches(API.listChatSpaceTasks(spaceId: "sp-1").key))
        // The old invalidation, kept as a guard against regressing to it.
        XCTAssertFalse(QueryInvalidation(resources: ["spaces"]).matches(API.listChatSpaceTasks(spaceId: "sp-1").key))
    }

    // MARK: - Ordering

    func testWaitingOrdersByPriorityThenNewest() {
        let board = build(
            chats: [
                chat("unread", unread: 1, at: "2026-12-06T11:59:00Z"),
                chat("failed", state: .failed, at: "2026-12-06T11:00:00Z"),
                chat("question-old"),
                chat("question-new"),
            ],
            threads: [
                thread("paused", state: .pausedBudget, tokensUsed: 50_000, cap: 50_000, at: "2026-12-06T01:00:00Z"),
                thread("approve", state: .waitingOnYou, pendingApprovals: 2, at: "2026-12-06T02:00:00Z"),
            ],
            inbox: [
                inbox("q-old", kind: .question, chatId: "question-old", at: "2026-12-06T03:00:00Z"),
                inbox("q-new", kind: .question, chatId: "question-new", at: "2026-12-06T04:00:00Z"),
            ]
        )

        XCTAssertEqual(
            board.waitingOnYou.map(\.chatId),
            ["paused", "approve", "question-new", "question-old", "failed", "unread"]
        )
        let paused = board.waitingOnYou[0]
        XCTAssertTrue(paused.budgetPaused)
        XCTAssertEqual(paused.meta, "Paused at 50k / 50k")
        XCTAssertEqual(board.waitingOnYou[1].meta, "2 approvals pending")
    }

    func testWorkingReviewAndDoneSortNewestFirst() {
        let board = build(
            chats: [
                chat("w-old", state: .running, at: "2026-12-06T01:00:00Z"),
                chat("w-new", state: .running, at: "2026-12-06T05:00:00Z"),
            ],
            threads: [
                thread("r-old", state: .readyForReview, at: "2026-12-05T00:00:00Z"),
                thread("r-new", state: .readyForReview, at: "2026-12-06T00:00:00Z"),
                thread("d-old", state: .resolved, at: "2026-12-02T00:00:00Z"),
                thread("d-new", state: .resolved, at: "2026-12-04T00:00:00Z"),
            ]
        )

        XCTAssertEqual(board.working.map(\.chatId), ["w-new", "w-old"])
        XCTAssertEqual(board.readyForReview.map(\.chatId), ["r-new", "r-old"])
        XCTAssertEqual(board.doneThisWeek.map(\.chatId), ["d-new", "d-old"])
    }

    // MARK: - Backlog, Done and counts

    func testBacklogKeepsOpenTasksInOrderAndDoneKeepsThisWeek() {
        let board = build(
            threads: [
                thread("resolved-recent", state: .resolved, at: "2026-12-03T00:00:00Z"),
                thread("resolved-stale", state: .resolved, at: "2026-11-20T00:00:00Z"),
            ],
            tasks: [
                task("b", position: 2),
                task("a", position: 1),
                task("started", position: 3, chatId: "c-1"),
                task("done-recent", done: true, at: "2026-12-05T00:00:00Z"),
                task("done-older", done: true, at: "2026-12-04T00:00:00Z"),
                task("done-stale", done: true, at: "2026-11-01T00:00:00Z"),
            ]
        )

        XCTAssertEqual(board.backlog.map(\.id), ["a", "b", "started"])
        XCTAssertEqual(board.doneTasks.map(\.id), ["done-recent", "done-older"])
        XCTAssertEqual(board.doneThisWeek.map(\.chatId), ["resolved-recent"])
        XCTAssertEqual(board.doneCount, 3)
    }

    func testStaleResolvedChatFallsBackToConversations() {
        let board = build(
            chats: [chat("old-thread", at: "2026-11-20T00:00:00Z")],
            threads: [thread("old-thread", state: .resolved, at: "2026-11-20T00:00:00Z")]
        )
        XCTAssertTrue(board.doneThisWeek.isEmpty)
        XCTAssertEqual(board.conversations.map(\.id), ["old-thread"])
    }

    func testConversationsExcludeEveryBucketedChat() {
        let chats = [
            chat("a", state: .running),
            chat("b", unread: 1),
            chat("c", at: "2026-12-06T09:00:00Z"),
            chat("d", at: "2026-12-06T11:00:00Z"),
        ]
        let board = build(chats: chats, threads: [thread("e", state: .working)])

        XCTAssertEqual(board.conversations.map(\.id), ["d", "c"])
        XCTAssertTrue(board.bucketedChatIds.isDisjoint(with: Set(board.conversations.map(\.id))))
        XCTAssertEqual(board.bucketedChatIds, ["a", "b", "e"])
        XCTAssertEqual(board.working.count, 2)
        XCTAssertEqual(board.waitingCount, 1)
    }

    // MARK: - Formatting

    func testMetaLineFormatting() {
        XCTAssertEqual(
            SpaceBoardLogic.metaLine(lead: "Asks to push", branch: "feat/x", prNumber: nil, pendingApprovals: 0, filesChanged: 5, fallback: "ignored"),
            "Asks to push \u{00B7} feat/x \u{00B7} 5 files changed"
        )
        XCTAssertEqual(
            SpaceBoardLogic.metaLine(lead: nil, branch: "feat/x", prNumber: 868, pendingApprovals: 1, filesChanged: 1, fallback: nil),
            "PR #868 \u{00B7} 1 approval pending \u{00B7} 1 file changed"
        )
        XCTAssertEqual(
            SpaceBoardLogic.metaLine(lead: "  ", branch: nil, prNumber: nil, pendingApprovals: 0, filesChanged: 0, fallback: "\nFirst line\nSecond"),
            "First line"
        )
        XCTAssertEqual(
            SpaceBoardLogic.metaLine(lead: nil, branch: nil, prNumber: nil, pendingApprovals: 0, filesChanged: 0, fallback: nil),
            ""
        )
    }

    func testConversationMetaAndHeaderSubtitle() {
        XCTAssertEqual(
            SpaceBoardLogic.conversationMeta(chat("x", preview: "Sure, here\u{2019}s the plan\nStep 1"), isCoordinator: false),
            "Judy \u{00B7} Sure, here\u{2019}s the plan"
        )
        XCTAssertEqual(
            SpaceBoardLogic.conversationMeta(chat("x", persona: nil), isCoordinator: true),
            "Coordinator \u{00B7} No replies yet"
        )
        XCTAssertEqual(
            SpaceBoardLogic.headerSubtitle(
                description: "Payments backend",
                repoUrls: ["https://github.com/acme/pay.git"],
                personaName: "Judy"
            ),
            "Payments backend \u{00B7} acme/pay \u{00B7} Judy"
        )
        XCTAssertEqual(
            SpaceBoardLogic.headerSubtitle(description: "", repoUrls: [], personaName: nil),
            "Default persona"
        )
    }

    func testAttentionStatusLabels() {
        XCTAssertEqual(SpaceBoardLogic.attentionStatus(.approval).status, SpaceBoardLogic.Status("Approval", .waiting))
        XCTAssertEqual(SpaceBoardLogic.attentionStatus(.question).status, SpaceBoardLogic.Status("Question", .waiting))
        XCTAssertEqual(SpaceBoardLogic.attentionStatus(.prCiFailed).status, SpaceBoardLogic.Status("CI failed", .failed))
        XCTAssertEqual(SpaceBoardLogic.attentionStatus(.workflowGate).status, SpaceBoardLogic.Status("Workflow gate", .waiting))
        XCTAssertLessThan(
            SpaceBoardLogic.attentionStatus(.vmDepApproval).priority,
            SpaceBoardLogic.attentionStatus(.question).priority
        )
    }

    func testBudgetSummaryAndOpenPRCount() {
        let threads = [
            thread("a", state: .working, tokensUsed: 10_000, cap: 50_000),
            thread("b", state: .waitingOnYou, tokensUsed: 15_000, cap: 50_000),
            thread("c", state: .resolved, tokensUsed: 99_000, cap: nil),
        ]
        let summary = SpaceBoardLogic.budgetSummary(threads)
        XCTAssertEqual(summary?.used, 25_000)
        XCTAssertEqual(summary?.cap, 100_000)
        XCTAssertEqual(summary?.fraction, 0.25)

        let uncapped = SpaceBoardLogic.budgetSummary([thread("a", state: .working, tokensUsed: 400, cap: nil)])
        XCTAssertNil(uncapped?.cap)
        XCTAssertEqual(uncapped?.label, "400 tok")
        XCTAssertNil(SpaceBoardLogic.budgetSummary([thread("c", state: .resolved)]))

        XCTAssertEqual(SpaceBoardLogic.openPRCount([
            branch("1", "a", prNumber: 1, prState: .open),
            branch("2", "b", prNumber: 2, prState: .draft),
            branch("3", "c", active: false, prNumber: 3, prState: .merged),
            branch("4", "d", pushState: "pending"),
        ]), 2)
    }

    func testFindEntriesFollowOnScreenOrder() {
        let board = build(
            chats: [chat("work", state: .running), chat("talk")],
            threads: [thread("done", state: .resolved)],
            inbox: [inbox("loose", kind: .approval, chatId: nil)],
            tasks: [task("t1")]
        )
        let targets = SpaceBoardLogic.findEntries(board).map { $0.target }
        XCTAssertEqual(targets, [
            .attention("loose"),
            .row(.working, chatId: "work"),
            .task("t1"),
            .conversation(index: 0, chatId: "talk"),
            .row(.done, chatId: "done"),
        ])
    }
}
