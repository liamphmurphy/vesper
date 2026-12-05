import Foundation

/// What the iPhone companion's Needs You tab lists: every item waiting on the person that a paired
/// phone may act on, gathered from the desktop's separate queues (the Needs-you tray, Mission
/// Control's push and Knowledge queues, the PR Workbench approval strip, Calendar and Mail
/// proposals, and the War Room's due decision reviews).
public enum CompanionNeedsYouLogic {
    /// One group in the list, in the order the tab shows them (most urgent first).
    public enum Kind: String, CaseIterable, Sendable, Identifiable {
        case inbox, pushes, prReviews, mailDrafts, calendar, knowledge, decisions

        public var id: String { rawValue }

        public var label: String {
            switch self {
            case .inbox: "Inbox"
            case .pushes: "Pushes"
            case .prReviews: "PR Reviews"
            case .mailDrafts: "Mail Drafts"
            case .calendar: "Calendar"
            case .knowledge: "Knowledge"
            case .decisions: "Decision Reviews"
            }
        }

        public var systemImage: String {
            switch self {
            case .inbox: "tray"
            case .pushes: "arrow.up.circle"
            case .prReviews: "checklist"
            case .mailDrafts: "envelope"
            case .calendar: "calendar"
            case .knowledge: "books.vertical"
            case .decisions: "scalemass"
            }
        }
    }

    /// Everything loaded from the server, before narrowing to what still waits on the person.
    public struct Snapshot: Sendable, Equatable {
        public var inbox: [InboxItem]
        public var pushRequests: [MissionPushRequest]
        public var prReviews: [PRReviewRecord]
        public var mailDrafts: [MailDraft]
        public var calendarProposals: [CalendarProposal]
        public var knowledgeReviews: [PendingKnowledgeReview]
        public var decisions: [WarRoomDecisionEntry]

        public init(
            inbox: [InboxItem] = [],
            pushRequests: [MissionPushRequest] = [],
            prReviews: [PRReviewRecord] = [],
            mailDrafts: [MailDraft] = [],
            calendarProposals: [CalendarProposal] = [],
            knowledgeReviews: [PendingKnowledgeReview] = [],
            decisions: [WarRoomDecisionEntry] = []
        ) {
            self.inbox = inbox
            self.pushRequests = pushRequests
            self.prReviews = prReviews
            self.mailDrafts = mailDrafts
            self.calendarProposals = calendarProposals
            self.knowledgeReviews = knowledgeReviews
            self.decisions = decisions
        }
    }

    /// The snapshot narrowed to items that still wait on the person, each list in display order.
    /// A wiki suggestion shows up both as an inbox item and as a pending Knowledge review; it is
    /// kept only under Knowledge, which is where it can be accepted or rejected.
    public static func actionable(_ s: Snapshot, now: Date = Date()) -> Snapshot {
        let knowledge = s.knowledgeReviews.filter(isKnowledgeActionable)
        let knowledgeIds = Set(knowledge.map(\.id))
        let inbox = InboxTray.items(s.inbox).needs.filter { item in
            guard item.kind == "suggestion", let versionId = suffix(of: item.id, after: "suggestion:") else { return true }
            return !knowledgeIds.contains(versionId)
        }
        return Snapshot(
            inbox: inbox,
            pushRequests: s.pushRequests.filter { $0.state == .pending }.sorted(by: { olderFirst($0.createdAt, $0.id, $1.createdAt, $1.id) }),
            prReviews: s.prReviews.filter { $0.status == "pending_approval" }.sorted(by: { olderFirst($0.createdAt, $0.id, $1.createdAt, $1.id) }),
            mailDrafts: s.mailDrafts.filter { $0.draftStatus == .pendingApproval }.sorted(by: { olderFirst($0.createdAt, $0.id, $1.createdAt, $1.id) }),
            calendarProposals: s.calendarProposals.filter { $0.status == "pending" }.sorted(by: { olderFirst($0.createdAt, $0.id, $1.createdAt, $1.id) }),
            knowledgeReviews: knowledge.sorted(by: { olderFirst($0.createdAt, $0.id, $1.createdAt, $1.id) }),
            decisions: s.decisions.filter { WarRoomLogic.isDecisionDue($0, now: now) }
                .sorted(by: { olderFirst($0.reviewDueAt, $0.id, $1.reviewDueAt, $1.id) })
        )
    }

    public static func count(_ kind: Kind, in s: Snapshot) -> Int {
        switch kind {
        case .inbox: s.inbox.count
        case .pushes: s.pushRequests.count
        case .prReviews: s.prReviews.count
        case .mailDrafts: s.mailDrafts.count
        case .calendar: s.calendarProposals.count
        case .knowledge: s.knowledgeReviews.count
        case .decisions: s.decisions.count
        }
    }

    /// The tab badge: every actionable item across all groups. Pass an `actionable` snapshot.
    public static func total(_ s: Snapshot) -> Int {
        Kind.allCases.reduce(0) { $0 + count($1, in: s) }
    }

    /// Groups with at least one item, in display order. Pass an `actionable` snapshot.
    public static func sections(_ s: Snapshot) -> [(kind: Kind, count: Int)] {
        Kind.allCases.compactMap { kind in
            let n = count(kind, in: s)
            return n > 0 ? (kind, n) : nil
        }
    }

    /// Breakdown of what "Clear All" can act on in the iOS Companion Needs You tab.
    /// Due War Room decision reviews require recording an outcome and are excluded from bulk clear.
    public struct ClearSummary: Sendable, Equatable {
        public let inboxIds: [String]
        public let pushRequestIds: [String]
        public let prReviewIds: [String]
        public let mailDraftIds: [String]
        public let calendarProposalIds: [String]
        public let knowledgeReviewIds: [String]
        public let skippedDecisionsCount: Int

        public var inboxCount: Int { inboxIds.count }
        public var nonInboxClearableCount: Int {
            pushRequestIds.count + prReviewIds.count + mailDraftIds.count + calendarProposalIds.count + knowledgeReviewIds.count
        }
        public var totalClearableCount: Int { inboxCount + nonInboxClearableCount }
        public var isEmpty: Bool { totalClearableCount == 0 }
    }

    public static func clearSummary(_ s: Snapshot) -> ClearSummary {
        ClearSummary(
            inboxIds: s.inbox.map(\.id),
            pushRequestIds: s.pushRequests.filter { $0.state == .pending }.map(\.id),
            prReviewIds: s.prReviews.map(\.id),
            mailDraftIds: s.mailDrafts.map(\.id),
            calendarProposalIds: s.calendarProposals.map(\.id),
            knowledgeReviewIds: s.knowledgeReviews.map(\.id),
            skippedDecisionsCount: s.decisions.count
        )
    }

    // MARK: - Inbox

    public static func alert(for item: InboxItem) -> DesktopAlert {
        DesktopAlert(
            title: item.title,
            body: item.summary ?? "",
            href: item.href,
            signature: NotificationLogic.itemSignature(item),
            kind: item.kind,
            itemId: item.id,
            runId: item.runId.flatMap { $0.isEmpty ? nil : $0 },
            ticketKey: item.ticketKey.flatMap { $0.isEmpty ? nil : $0 },
            agentHandle: item.agent?.handle.flatMap { $0.isEmpty ? nil : $0 }
        )
    }

    /// Approve and Decline from the phone: only run approvals. Connector and API secret approvals
    /// are refused to companion tokens (`companionBlockedPrefixes`), so the phone only shows them.
    public static func canDecide(_ item: InboxItem) -> Bool {
        item.kind == "approval" && NotificationLogic.decisionRequest(alert(for: item), .approve) != nil
    }

    /// A reply box: a run's question that can be answered with a ticket comment to its agent.
    public static func canReply(_ item: InboxItem) -> Bool {
        InboxTray.action(kind: item.kind, hasRun: !(item.runId ?? "").isEmpty) == .reply
            && NotificationLogic.replyRequest(alert(for: item), "x") != nil
    }

    /// Where an item's link leads on the phone.
    public enum Destination: Sendable, Equatable {
        case chat(id: String)
        case run(id: String)
        case external(URL)
    }

    /// Chats and runs have phone screens and GitHub links open in the browser; tickets, wiki pages
    /// and the other desktop routes have nothing to open on the phone.
    public static func destination(forHref href: String) -> Destination? {
        if InboxTray.isExternalHref(href) { return URL(string: href).map(Destination.external) }
        if let chatId = InboxLogic.chatId(fromHref: href) { return .chat(id: chatId) }
        let parts = href.split(separator: "/").map(String.init)
        if parts.count == 2, parts[0] == "runs", !parts[1].isEmpty { return .run(id: parts[1]) }
        return nil
    }

    // MARK: - Knowledge

    /// A pending review with changes left to decide, or a whole-page wiki suggestion.
    public static func isKnowledgeActionable(_ review: PendingKnowledgeReview) -> Bool {
        !review.pendingChangeIndices.isEmpty || review.state == "suggested"
    }

    /// How accepting or rejecting a whole review is sent, as Mission Control does: per-change
    /// decisions when there are pending changes, else the wiki suggestion decision.
    public enum KnowledgeResolution: Sendable, Equatable {
        case changes([KnowledgeReviewDecision])
        case suggestion(accept: Bool)
    }

    public static func knowledgeResolution(_ review: PendingKnowledgeReview, accept: Bool) -> KnowledgeResolution? {
        let pending = review.pendingChangeIndices
        if !pending.isEmpty { return .changes(pending.map { KnowledgeReviewDecision(index: $0, accept: accept) }) }
        if review.state == "suggested" { return .suggestion(accept: accept) }
        return nil
    }

    // MARK: - PR reviews

    /// The inline comments a proposed review would post: the ones GitHub submission includes.
    public static func stagedComments(_ comments: [PRReviewCommentRecord], reviewId: String) -> [PRReviewCommentRecord] {
        comments.filter { $0.reviewId == reviewId && ($0.status == "draft" || $0.status == "promoted") }
    }

    // MARK: - Helpers

    private static func suffix(of id: String, after prefix: String) -> String? {
        guard id.hasPrefix(prefix) else { return nil }
        let rest = String(id.dropFirst(prefix.count))
        return rest.isEmpty ? nil : rest
    }

    /// Longest wait first, ties by id, as the Inbox orders a group.
    private static func olderFirst(_ a: String, _ aId: String, _ b: String, _ bId: String) -> Bool {
        let ta = APIDate.epoch(a), tb = APIDate.epoch(b)
        if ta != tb { return ta < tb }
        return aId < bId
    }
}
