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

    func testMailLaneListsWhatItCountsAndHistoryKeepsTheHeadline() {
        let moved = sampleMailEntry(id: "m1", action: .move, targetFolder: "Newsletters")
        let kept = sampleMailEntry(id: "m2", action: .keep, targetFolder: "INBOX")
        func mailLane(_ sub: MissionControlLogic.MailSubfilter) -> (items: [MissionControlLogic.QueueItem], counts: MissionControlLogic.QueueCounts) {
            MissionControlLogic.buildQueue(
                inboxItems: [], pushRequests: [], knowledgeReviews: [],
                mailEntries: [moved, kept], filter: .mail, lane: .mail, mailSubfilter: sub
            )
        }

        // The default view lists exactly the rows the lane badge counts: kept mail is history, not triage.
        let toCheck = mailLane(.all)
        XCTAssertEqual(toCheck.items.map(\.id), ["mail:m1"])
        XCTAssertEqual(toCheck.counts.lanes.mail, toCheck.items.count)

        // Browsing history doesn't move the lane's count or the "need you" headline.
        let keptOnly = mailLane(.kept)
        XCTAssertEqual(keptOnly.items.map(\.id), ["mail:m2"])
        XCTAssertEqual(keptOnly.counts.lanes.mail, 1)
        XCTAssertEqual(keptOnly.counts.lanes.needYou, 1)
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

    // MARK: - Lanes, follow-ups and Why It's Here

    private func sampleInbox(id: String, needsYou: Bool, kind: API.InboxItem.Kind = .approval, summary: String = "", createdAt: String = "2026-11-29T01:00:00Z") -> API.InboxItem {
        API.InboxItem(
            agent: sampleAgent("Judy"),
            createdAt: createdAt,
            href: "/chat/c1",
            id: id,
            kind: kind,
            needsYou: needsYou,
            project: "Vesper",
            read: false,
            resolved: false,
            summary: summary,
            ticketKey: "",
            title: "Inbox \(id)"
        )
    }

    private func samplePush(id: String, state: API.PushRequest.State, persona: String? = "Atlas", createdAt: String = "2026-11-29T01:30:00Z") -> MissionPushRequest {
        MissionPushRequest(
            id: id,
            chatId: "c-\(id)",
            repository: "https://github.com/liamphmurphy/vesper.git",
            branch: "feat/\(id)",
            title: "Push \(id)",
            state: state,
            createdAt: createdAt,
            persona: persona.map { API.PersonaSummary(color: "violet", id: "p-\($0)", name: $0) }
        )
    }

    private func sampleReview(id: String, pendingChanges: Int = 2, createdAt: String = "2026-11-29T01:20:00Z") -> PendingKnowledgeReview {
        PendingKnowledgeReview(
            id: id,
            pageId: "page-\(id)",
            pageTitle: "ADR",
            pagePath: "Decisions/ADR",
            changes: (0..<pendingChanges).map { KnowledgePageChange(raw: ["index": .int($0), "state": .string("pending")]) },
            createdAt: createdAt
        )
    }

    private func sampleFollowup(id: String, kind: String = "waiting_for", createdAt: String = "2026-11-26T02:00:00Z") -> MailFollowup {
        MailFollowup(
            id: id,
            kind: kind,
            subject: "Contract draft",
            counterpartyEmail: "sam@example.com",
            counterpartyName: "Sam",
            dueAt: "2026-11-29T00:00:00Z",
            status: "due",
            createdAt: createdAt
        )
    }

    private func queueItem(_ items: [MissionControlLogic.QueueItem], _ id: String) throws -> MissionControlLogic.QueueItem {
        try XCTUnwrap(items.first { $0.id == id })
    }

    func testLaneAssignmentSplitsPendingFromInFlightPushesAndNeedsYouInbox() throws {
        let queue = MissionControlLogic.buildQueue(
            inboxItems: [sampleInbox(id: "a1", needsYou: true), sampleInbox(id: "fyi", needsYou: false, kind: .mention)],
            pushRequests: [samplePush(id: "pending", state: .pending), samplePush(id: "staging", state: .staging), samplePush(id: "pushing", state: .pushing)],
            knowledgeReviews: [sampleReview(id: "ver-1")],
            mailEntries: [sampleMailEntry(id: "m1")],
            followups: [sampleFollowup(id: "f1")]
        )
        let lanes = try [
            "inbox:a1", "inbox:fyi", "push:pending", "push:staging", "push:pushing", "knowledge:ver-1", "mail:m1", "followup:f1",
        ].map { MissionControlLogic.lane(for: try queueItem(queue.items, $0)) }
        XCTAssertEqual(lanes, [.unblock, .later, .unblock, .review, .review, .review, .mail, .mail])
    }

    func testQueueGroupsByLaneInUrgencyOrderKeepingDateOrderWithin() {
        let queue = MissionControlLogic.buildQueue(
            inboxItems: [
                sampleInbox(id: "fyi", needsYou: false, kind: .mention, createdAt: "2026-11-29T03:00:00Z"),
                sampleInbox(id: "a1", needsYou: true, createdAt: "2026-11-29T01:00:00Z"),
            ],
            pushRequests: [
                samplePush(id: "staging", state: .staging, createdAt: "2026-11-29T02:30:00Z"),
                samplePush(id: "pending", state: .pending, createdAt: "2026-11-29T01:30:00Z"),
            ],
            knowledgeReviews: [sampleReview(id: "ver-1", createdAt: "2026-11-29T01:20:00Z")],
            mailEntries: [sampleMailEntry(id: "m1", createdAt: "2026-11-29T04:00:00Z")],
            followups: [sampleFollowup(id: "f1")]
        )
        XCTAssertEqual(queue.items.map(\.id), [
            "push:pending", "inbox:a1",
            "push:staging", "knowledge:ver-1",
            "mail:m1", "followup:f1",
            "inbox:fyi",
        ])
        let groups = MissionControlLogic.groupedByLane(queue.items)
        XCTAssertEqual(groups.map(\.lane), [.unblock, .review, .mail, .later])
        XCTAssertEqual(groups.map(\.items.count), [2, 2, 2, 1])

        let reviewsOnly = MissionControlLogic.buildQueue(
            inboxItems: [sampleInbox(id: "a1", needsYou: true)],
            pushRequests: [samplePush(id: "staging", state: .staging)],
            knowledgeReviews: [sampleReview(id: "ver-1")],
            mailEntries: [sampleMailEntry(id: "m1")],
            lane: .review
        )
        XCTAssertEqual(reviewsOnly.items.map(\.id), ["push:staging", "knowledge:ver-1"])
        XCTAssertEqual(MissionControlLogic.filter(for: .review), .all)
        XCTAssertEqual(MissionControlLogic.filter(for: .mail), .mail)
    }

    func testLaneCountsHeadlineAndNavigator() {
        let queue = MissionControlLogic.buildQueue(
            inboxItems: [sampleInbox(id: "a1", needsYou: true, createdAt: "2026-11-29T01:00:00Z"), sampleInbox(id: "fyi", needsYou: false, kind: .mention, createdAt: "2026-11-28T01:00:00Z")],
            pushRequests: [samplePush(id: "pending", state: .pending), samplePush(id: "pushing", state: .pushing)],
            knowledgeReviews: [],
            mailEntries: [sampleMailEntry(id: "m1"), sampleMailEntry(id: "kept", action: .keep)],
            followups: [sampleFollowup(id: "f1", createdAt: "2026-11-29T00:30:00Z")],
            search: "nothing matches this"
        )
        // Counts ignore search, and kept mail stays out of "All".
        let lanes = queue.counts.lanes
        XCTAssertEqual(lanes, MissionControlLogic.LaneCounts(unblock: 2, review: 1, mail: 2, later: 1, oldestNeedsYouAt: "2026-11-29T00:30:00Z"))
        XCTAssertEqual(lanes.total, 6)
        XCTAssertEqual(lanes.needYou, 5)
        XCTAssertEqual(lanes.count(for: nil), 6)
        XCTAssertEqual(lanes.count(for: .mail), 2)
        XCTAssertTrue(queue.items.isEmpty)

        let now = APIDate.parse("2026-11-29T02:30:00Z")!
        let headline = MissionControlLogic.headline(for: lanes, now: now)
        XCTAssertEqual(headline.title, "5 need you")
        XCTAssertEqual(headline.detail, "2 blocking agents · oldest 2h")
        XCTAssertEqual(MissionControlLogic.headline(for: .init(later: 1)).title, "All clear")
        XCTAssertEqual(MissionControlLogic.headline(for: .init(later: 1)).detail, "1 saved for later")

        let nav = MissionControlLogic.navModel(lane: .mail, counts: lanes, mailRulesCount: 4)
        XCTAssertEqual(nav.id, MissionControlLogic.navId)
        XCTAssertEqual(nav.sections.map(\.title), ["QUEUE", "ALSO"])
        XCTAssertEqual(nav.sections[0].items.map(\.title), ["All that needs you", "Unblock agents", "Reviews", "Mail triage", "Later"])
        XCTAssertEqual(nav.sections[0].items.map(\.trailing), ["6", "2", "1", "2", "1"])
        XCTAssertEqual(nav.sections[1].items.map(\.title), ["Mail rules (4)"])
        XCTAssertEqual(nav.selectedId, "lane:mail")

        XCTAssertEqual(MissionControlLogic.navCommand(for: .navActivate(navigatorId: "mission", itemId: "lane:review")), .selectLane(.review))
        XCTAssertEqual(MissionControlLogic.navCommand(for: .navActivate(navigatorId: "mission", itemId: "lane:all")), .selectLane(nil))
        XCTAssertEqual(MissionControlLogic.navCommand(for: .navActivate(navigatorId: "mission", itemId: "mission:mail-rules")), .openMailRules)
        XCTAssertNil(MissionControlLogic.navCommand(for: .navActivate(navigatorId: "home", itemId: "lane:review")))
    }

    func testWhyHereIsWordedPerPayload() throws {
        let now = APIDate.parse("2026-11-29T03:00:00Z")!
        let queue = MissionControlLogic.buildQueue(
            inboxItems: [sampleInbox(id: "a1", needsYou: true, summary: "Run the migration on prod"), sampleInbox(id: "bare", needsYou: true)],
            pushRequests: [samplePush(id: "pending", state: .pending), samplePush(id: "staging", state: .staging, persona: nil)],
            knowledgeReviews: [sampleReview(id: "ver-1", pendingChanges: 3)],
            mailEntries: [sampleMailEntry(id: "m1"), sampleMailEntry(id: "dry", dryRun: true)],
            followups: [sampleFollowup(id: "f1"), sampleFollowup(id: "snooze", kind: "snooze")],
            filter: .all
        )
        func why(_ id: String) throws -> String {
            MissionControlLogic.whyHere(try queueItem(queue.items, id), now: now)
        }
        XCTAssertEqual(try why("inbox:a1"), "Run the migration on prod")
        XCTAssertEqual(try why("inbox:bare"), "Judy is waiting on you to decide.")
        XCTAssertEqual(try why("push:pending"), "Atlas finished the work and is waiting on you to approve the push. The pull request opens right after.")
        XCTAssertEqual(try why("push:staging"), "The agent is staging this branch. It moves to Unblock agents once the turn finishes.")
        XCTAssertEqual(try why("knowledge:ver-1"), "An agent suggested 3 edits to this page.")
        XCTAssertEqual(try why("mail:m1"), "Mail Butler filed this to Notifications (Automated notification). Undo if it belongs in your Inbox.")
        XCTAssertEqual(try why("mail:dry"), "Mail Butler would file this to Notifications (Automated notification). Dry-run only: nothing moved.")
        XCTAssertEqual(try why("followup:f1"), "Waiting 3 days on their reply.")
        XCTAssertEqual(try why("followup:snooze"), "You snoozed this thread and it's due again.")

        let kept = MissionControlLogic.buildQueue(
            inboxItems: [], pushRequests: [], knowledgeReviews: [],
            mailEntries: [sampleMailEntry(id: "kept", action: .keep, targetFolder: "INBOX")],
            filter: .mail,
            mailSubfilter: .kept
        )
        XCTAssertEqual(MissionControlLogic.whyHere(try queueItem(kept.items, "mail:kept"), now: now), "Mail Butler kept this in INBOX (Automated notification).")
    }

    func testFollowupItemsAndDetailHelpers() throws {
        let followup = sampleFollowup(id: "f1")
        let mailLane = MissionControlLogic.buildQueue(
            inboxItems: [sampleInbox(id: "a1", needsYou: true)],
            pushRequests: [samplePush(id: "pending", state: .pending)],
            knowledgeReviews: [],
            mailEntries: [sampleMailEntry(id: "m1")],
            followups: [followup],
            filter: .mail,
            lane: .mail
        )
        XCTAssertEqual(mailLane.items.map(\.id), ["mail:m1", "followup:f1"])
        XCTAssertEqual(mailLane.counts.mail, 2)
        let item = try queueItem(mailLane.items, "followup:f1")
        XCTAssertEqual(item.title, "Contract draft")
        XCTAssertEqual(item.kindLabel, "Waiting For")
        XCTAssertEqual(item.subtitle, "Sam")
        XCTAssertEqual(item.payload, .followup(followup))
        XCTAssertEqual(MissionControlLogic.primaryKey(for: item), "E")
        XCTAssertNil(MissionControlLogic.blockingLabel(for: item))

        // Follow-ups aren't triage log entries, so a log subfilter hides them.
        let movedOnly = MissionControlLogic.buildQueue(
            inboxItems: [], pushRequests: [], knowledgeReviews: [],
            mailEntries: [sampleMailEntry(id: "m1")],
            followups: [followup],
            filter: .mail,
            mailSubfilter: .moved
        )
        XCTAssertEqual(movedOnly.items.map(\.id), ["mail:m1"])

        let all = MissionControlLogic.buildQueue(
            inboxItems: [sampleInbox(id: "a1", needsYou: true)],
            pushRequests: [samplePush(id: "pending", state: .pending), samplePush(id: "anon", state: .pending, persona: nil)],
            knowledgeReviews: [], mailEntries: []
        )
        XCTAssertEqual(MissionControlLogic.blockingLabel(for: try queueItem(all.items, "inbox:a1")), "Blocking Judy")
        XCTAssertEqual(MissionControlLogic.blockingLabel(for: try queueItem(all.items, "push:pending")), "Blocking Atlas")
        XCTAssertEqual(MissionControlLogic.blockingLabel(for: try queueItem(all.items, "push:anon")), "Blocking an agent")
        XCTAssertEqual(MissionControlLogic.primaryKey(for: try queueItem(all.items, "push:pending")), "A")
    }

    func testClearPlanIgnoresFollowups() {
        let queue = MissionControlLogic.buildQueue(
            inboxItems: [],
            pushRequests: [],
            knowledgeReviews: [],
            mailEntries: [sampleMailEntry(id: "m1")],
            followups: [sampleFollowup(id: "f1"), sampleFollowup(id: "f2")],
            filter: .mail,
            lane: .mail
        )
        XCTAssertEqual(queue.items.count, 3)
        let plan = MissionControlLogic.clearPlan(for: queue.items, filter: MissionControlLogic.filter(for: .mail))
        XCTAssertEqual(plan.mailTriageIds, ["m1"])
        XCTAssertEqual(plan.totalCount, 1)
        XCTAssertEqual(plan.clearRequest.scope, "mail")

        let onlyFollowups = MissionControlLogic.clearPlan(
            for: queue.items.filter { MissionControlLogic.lane(for: $0) == .mail && $0.id.hasPrefix("followup:") },
            filter: .mail
        )
        XCTAssertTrue(onlyFollowups.isEmpty)
    }
}
