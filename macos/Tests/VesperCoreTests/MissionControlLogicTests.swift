import XCTest
@testable import VesperCore

final class MissionControlLogicTests: XCTestCase {
    private func sampleAgent(_ name: String = "Judy") -> API.AgentRef {
        API.AgentRef(colorIndex: 1, handle: name.lowercased(), id: "agent-\(name)", name: name)
    }

    private func sampleChat(
        id: String,
        title: String,
        state: API.ChatState = .running,
        archived: Bool = false,
        spaceName: String? = nil,
        updatedAt: String = "2026-11-29T01:00:00Z",
        tokens: Int? = 42_000
    ) -> API.ChatSession {
        API.ChatSession(
            agent: sampleAgent(),
            archived: archived,
            contextTokens: tokens,
            createdAt: updatedAt,
            harness: API.Harness(rawValue: "claude"),
            id: id,
            lastMessageAt: updatedAt,
            messageCount: 4,
            model: "claude-sonnet",
            repoUrl: "https://github.com/liamphmurphy/vesper.git",
            revision: 1,
            space: spaceName.map { API.ChatSpaceRef(color: API.ChatSpaceColor(rawValue: "blue"), hasInstructions: false, id: "sp-1", name: $0, sourceCount: 0, spaceMemory: false) },
            state: state,
            title: title,
            unread: 0,
            updatedAt: updatedAt
        )
    }

    private func sampleWorkflowRun(
        id: String,
        name: String,
        state: API.WorkflowRun.State,
        createdAt: String = "2026-11-29T01:05:00Z"
    ) -> API.WorkflowRun {
        API.WorkflowRun(
            chatId: "chat-wf",
            checkAttempts: [],
            createdAt: createdAt,
            error: "",
            graph: API.WorkflowGraph(edges: [], nodes: []),
            id: id,
            input: "generate",
            name: name,
            state: state,
            steps: [],
            version: 1
        )
    }

    private func sampleMailEntry(
        id: String,
        fromEmail: String = "alerts@github.com",
        fromName: String = "GitHub",
        subject: String = "PR merged",
        action: API.MailTriageLogEntry.Action = .move,
        targetFolder: String = "Notifications",
        dryRun: Bool = false,
        undoneAt: String? = nil,
        createdAt: String = "2026-11-29T02:00:00Z"
    ) -> API.MailTriageLogEntry {
        API.MailTriageLogEntry(
            action: action,
            createdAt: createdAt,
            dryRun: dryRun,
            fromEmail: fromEmail,
            fromName: fromName,
            id: id,
            imapUid: 101,
            messageId: "<msg-\(id)>",
            reason: "Automated notification",
            sourceFolder: "INBOX",
            subject: subject,
            targetFolder: targetFolder,
            tier: .llm,
            undoneAt: undoneAt.map { .value($0) }
        )
    }

    func testBuildFleetPrioritizesWaitingWorkflowsAndSkipsIdleOrArchivedChats() {
        let fleet = MissionControlLogic.buildFleet(
            chats: [
                sampleChat(id: "c1", title: "Running feature", state: .running, spaceName: "Vesper", updatedAt: "2026-11-29T02:00:00Z"),
                sampleChat(id: "c2", title: "Idle chat", state: .idle),
                sampleChat(id: "c3", title: "Archived running", state: .running, archived: true),
            ],
            workflowRuns: [
                sampleWorkflowRun(id: "w1", name: "Battlemap Gate", state: .waiting, createdAt: "2026-11-29T01:00:00Z"),
                sampleWorkflowRun(id: "w2", name: "Finished flow", state: .done),
            ]
        )

        XCTAssertEqual(fleet.map(\.id), ["workflow:w1", "chat:c1"])
        XCTAssertTrue(fleet[0].needsAttention)
        XCTAssertEqual(fleet[1].spaceName, "Vesper")
        XCTAssertEqual(MissionControlLogic.formatContextTokens(fleet[1].contextTokens), "42k tok")
    }

    func testBuildQueueUnifiesAllStreamsAndRespectsFilters() {
        let inboxOpen = API.InboxItem(
            createdAt: "2026-11-29T01:00:00Z",
            href: "/chat/c1",
            id: "approval:a1",
            kind: .approval,
            needsYou: true,
            project: "Vesper",
            read: false,
            resolved: false,
            summary: "Run migration",
            ticketKey: "",
            title: "Approve migration"
        )
        let push = MissionPushRequest(
            id: "pr-1",
            chatId: "c1",
            chatTitle: "Streaming upgrade",
            repository: "https://github.com/liamphmurphy/vesper.git",
            branch: "feat/streaming",
            title: "Live token streaming",
            state: .pending,
            createdAt: "2026-11-29T01:30:00Z"
        )
        let knowledge = PendingKnowledgeReview(
            id: "ver-1",
            pageId: "page-1",
            pageTitle: "Architecture ADR",
            pagePath: "Decisions/ADR",
            changes: [KnowledgePageChange(raw: ["index": .int(0), "state": .string("pending")])],
            note: "Document SSE streaming",
            createdAt: "2026-11-29T01:20:00Z"
        )
        let mailMoved = sampleMailEntry(id: "m1", action: .move, targetFolder: "Notifications")
        let mailKept = sampleMailEntry(id: "m2", fromEmail: "mom@example.com", action: .keep, targetFolder: "INBOX")

        let all = MissionControlLogic.buildQueue(
            inboxItems: [inboxOpen],
            pushRequests: [push],
            knowledgeReviews: [knowledge],
            mailEntries: [mailMoved, mailKept],
            filter: .all
        )
        // All includes inbox, push, knowledge, and non-undone mail moves (excludes kept noise).
        XCTAssertEqual(all.counts.inbox, 1)
        XCTAssertEqual(all.counts.pushes, 1)
        XCTAssertEqual(all.counts.knowledge, 1)
        XCTAssertEqual(all.counts.mail, 2)
        XCTAssertEqual(all.items.map(\.id), ["push:pr-1", "inbox:approval:a1", "knowledge:ver-1", "mail:m1"])
        XCTAssertTrue(all.items[0].canApprove)
        XCTAssertTrue(all.items[2].canApprove)
        XCTAssertTrue(all.items[3].canUndo)

        let mailOnly = MissionControlLogic.buildQueue(
            inboxItems: [inboxOpen],
            pushRequests: [push],
            knowledgeReviews: [knowledge],
            mailEntries: [mailMoved, mailKept],
            filter: .mail,
            mailSubfilter: .kept
        )
        XCTAssertEqual(mailOnly.items.map(\.id), ["mail:m2"])
        XCTAssertFalse(mailOnly.items[0].canUndo)
    }

    func testMailRuleDerivationAndSubfilters() {
        let moved = sampleMailEntry(id: "m1", fromEmail: "News@Sub.Example.COM", fromName: "Weekly Digest", action: .move, targetFolder: "Newsletters")
        let dry = sampleMailEntry(id: "m2", dryRun: true)
        let undone = sampleMailEntry(id: "m3", undoneAt: "2026-11-29T02:10:00Z")

        XCTAssertEqual(MissionControlLogic.senderDomain(from: moved.fromEmail), "sub.example.com")

        let keepRule = MissionControlLogic.keepSenderRule(for: moved)
        XCTAssertEqual(keepRule?.action, .keep)
        XCTAssertEqual(keepRule?.matchField, .fromEmail)
        XCTAssertEqual(keepRule?.matchValue, "news@sub.example.com")

        let moveRule = MissionControlLogic.moveDomainRule(for: moved, targetFolder: "Newsletters")
        XCTAssertEqual(moveRule?.action, .move)
        XCTAssertEqual(moveRule?.matchField, .fromDomain)
        XCTAssertEqual(moveRule?.matchValue, "sub.example.com")
        XCTAssertEqual(moveRule?.targetFolder, "Newsletters")

        XCTAssertEqual(MissionControlLogic.filterMailEntries([moved, dry, undone], subfilter: .dryRun).map(\.id), ["m2"])
        XCTAssertEqual(MissionControlLogic.filterMailEntries([moved, dry, undone], subfilter: .undone).map(\.id), ["m3"])
        XCTAssertEqual(MissionControlLogic.filterMailEntries([moved, dry, undone], subfilter: .moved).map(\.id), ["m1", "m2"])
    }

    func testMissionRouteAndDeepLink() {
        let reg = NativeRouteRegistry.standard(debug: false)
        XCTAssertEqual(reg.resolve("/mission")?.screen, .mission)
        XCTAssertEqual(DeepLinks.parse("vesper://mission"), .ok(.navigate(path: "/mission")))
        XCTAssertEqual(DeepLinks.hrefToVesperLink("/mission"), "vesper://mission")
    }

    func testClearPlanSkipsInFlightPushesAndFormatsConfirmation() {
        let inboxOpen = API.InboxItem(
            createdAt: "2026-11-29T01:00:00Z",
            href: "/chat/c1",
            id: "approval:a1",
            kind: .approval,
            needsYou: true,
            project: "Vesper",
            read: false,
            resolved: false,
            summary: "Run migration",
            ticketKey: "",
            title: "Approve migration"
        )
        let pendingPush = MissionPushRequest(
            id: "pr-pending",
            chatId: "c1",
            repository: "https://github.com/liamphmurphy/vesper.git",
            branch: "feat/a",
            title: "Pending PR",
            state: .pending,
            createdAt: "2026-11-29T01:30:00Z"
        )
        let stagingPush = MissionPushRequest(
            id: "pr-staging",
            chatId: "c2",
            repository: "https://github.com/liamphmurphy/vesper.git",
            branch: "feat/b",
            title: "Staging PR",
            state: .staging,
            createdAt: "2026-11-29T01:35:00Z"
        )
        let knowledge = PendingKnowledgeReview(
            id: "ver-1",
            pageId: "page-1",
            pageTitle: "ADR",
            pagePath: "Decisions/ADR",
            changes: [KnowledgePageChange(raw: ["index": .int(0), "state": .string("pending")])],
            createdAt: "2026-11-29T01:20:00Z"
        )
        let mailMoved = sampleMailEntry(id: "m1", action: .move, targetFolder: "Notifications")

        let allQueue = MissionControlLogic.buildQueue(
            inboxItems: [inboxOpen],
            pushRequests: [pendingPush, stagingPush],
            knowledgeReviews: [knowledge],
            mailEntries: [mailMoved],
            filter: .all
        )
        let plan = MissionControlLogic.clearPlan(for: allQueue.items, filter: .all)
        XCTAssertEqual(plan.inboxIds, ["approval:a1"])
        XCTAssertEqual(plan.pushRequestIds, ["pr-pending"]) // staging skipped
        XCTAssertEqual(plan.knowledgeReviewIds, ["ver-1"])
        XCTAssertEqual(plan.mailTriageIds, ["m1"])
        XCTAssertEqual(plan.totalCount, 4)
        XCTAssertTrue(plan.requiresConfirmation)
        XCTAssertEqual(plan.confirmationTitle, "Clear 4 Mission Control items?")
        XCTAssertTrue(plan.confirmationMessage.contains("decline 1 pending PR push"))
        XCTAssertTrue(plan.confirmationMessage.contains("dismiss 1 Knowledge review (pages stay as-is)"))
        XCTAssertEqual(plan.clearRequest.pushRequestIds, ["pr-pending"])

        let inboxOnly = MissionControlLogic.buildQueue(
            inboxItems: [inboxOpen],
            pushRequests: [pendingPush],
            knowledgeReviews: [knowledge],
            mailEntries: [mailMoved],
            filter: .inbox
        )
        let inboxPlan = MissionControlLogic.clearPlan(for: inboxOnly.items, filter: .inbox)
        XCTAssertEqual(inboxPlan.totalCount, 1)
        XCTAssertFalse(inboxPlan.requiresConfirmation)
        XCTAssertEqual(inboxPlan.clearRequest.pushRequestIds, [])
        XCTAssertEqual(inboxPlan.clearRequest.knowledgeReviewIds, [])
        XCTAssertEqual(inboxPlan.clearRequest.mailTriageIds, [])
    }
}
