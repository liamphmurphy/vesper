import Foundation
import VesperClient

/// What the iPhone companion's Needs You tab lists: every item waiting on the person that a paired
/// phone may act on, gathered from the desktop's separate queues (the Needs-you tray, Mission
/// Control's push and Knowledge queues, the PR Workbench approval strip, Calendar and Mail
/// proposals, and the War Room's due decision reviews).
public enum CompanionNeedsYouLogic {
    /// One group in the list, in the order the tab shows them (most urgent first).
    public enum Kind: String, CaseIterable, Sendable, Identifiable {
        case inbox, pushes, prReviews, mailDrafts, calendar, knowledge, decisions

        public var id: String { rawValue }

        fileprivate var rust: CcCompNeedsYouKind {
            switch self {
            case .inbox: .inbox
            case .pushes: .pushes
            case .prReviews: .prReviews
            case .mailDrafts: .mailDrafts
            case .calendar: .calendar
            case .knowledge: .knowledge
            case .decisions: .decisions
            }
        }

        fileprivate init(_ rust: CcCompNeedsYouKind) {
            switch rust {
            case .inbox: self = .inbox
            case .pushes: self = .pushes
            case .prReviews: self = .prReviews
            case .mailDrafts: self = .mailDrafts
            case .calendar: self = .calendar
            case .knowledge: self = .knowledge
            case .decisions: self = .decisions
            }
        }

        public var label: String {
            ccCompNeedsYouKindLabel(kind: rust)
        }

        public var systemImage: String {
            ccCompNeedsYouKindSymbol(kind: rust)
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
        let trayNeeds = InboxTray.items(s.inbox).needs
        let keptInboxIndices = ccCompNeedsYouDedupInboxIndices(
            items: trayNeeds.map { CcCompNeedsYouInboxInput(id: $0.id, kind: $0.kind) },
            actionableKnowledgeIds: knowledge.map(\.id)
        )
        let inbox = keptInboxIndices.map { trayNeeds[Int($0)] }

        let pushes = sortOlderFirst(s.pushRequests.filter { $0.state == .pending }, id: \.id, timestamp: \.createdAt)
        let prReviews = sortOlderFirst(s.prReviews.filter { $0.status == "pending_approval" }, id: \.id, timestamp: \.createdAt)
        let mailDrafts = sortOlderFirst(s.mailDrafts.filter { $0.draftStatus == .pendingApproval }, id: \.id, timestamp: \.createdAt)
        let calendar = sortOlderFirst(s.calendarProposals.filter { $0.status == "pending" }, id: \.id, timestamp: \.createdAt)
        let sortedKnowledge = sortOlderFirst(knowledge, id: \.id, timestamp: \.createdAt)
        let decisions = sortOlderFirst(
            s.decisions.filter { WarRoomLogic.isDecisionDue($0, now: now) },
            id: \.id,
            timestamp: \.reviewDueAt
        )

        return Snapshot(
            inbox: inbox,
            pushRequests: pushes,
            prReviews: prReviews,
            mailDrafts: mailDrafts,
            calendarProposals: calendar,
            knowledgeReviews: sortedKnowledge,
            decisions: decisions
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
        Int(ccCompNeedsYouTotal(counts: kindCounts(s)))
    }

    /// Groups with at least one item, in display order. Pass an `actionable` snapshot.
    public static func sections(_ s: Snapshot) -> [(kind: Kind, count: Int)] {
        ccCompNeedsYouSections(counts: kindCounts(s)).map { (Kind($0.kind), Int($0.count)) }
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
            agentHandle: item.agent?.handle.flatMap { $0.isEmpty ? nil : $0 }
        )
    }

    /// Approve and Decline from the phone: only run approvals. Connector and API secret approvals
    /// are refused to companion tokens (`companionBlockedPrefixes`), so the phone only shows them.
    public static func canDecide(_ item: InboxItem) -> Bool {
        ccCompNeedsYouCanDecide(kind: item.kind, itemId: item.id)
    }

    /// Inline ticket replies are no longer supported.
    public static func canReply(_ item: InboxItem) -> Bool {
        ccCompNeedsYouCanReply()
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
        guard let dest = ccCompNeedsYouDestination(href: href) else { return nil }
        switch dest {
        case .chat(let id): return .chat(id: id)
        case .run(let id): return .run(id: id)
        case .external(let url): return URL(string: url).map(Destination.external)
        }
    }

    // MARK: - Knowledge

    /// A pending review with changes left to decide, or a whole-page wiki suggestion.
    public static func isKnowledgeActionable(_ review: PendingKnowledgeReview) -> Bool {
        ccCompNeedsYouIsKnowledgeActionable(
            pendingChangeIndices: review.pendingChangeIndices.map(Int64.init),
            state: review.state
        )
    }

    /// How accepting or rejecting a whole review is sent, as Mission Control does: per-change
    /// decisions when there are pending changes, else the wiki suggestion decision.
    public enum KnowledgeResolution: Sendable, Equatable {
        case changes([KnowledgeReviewDecision])
        case suggestion(accept: Bool)
    }

    public static func knowledgeResolution(_ review: PendingKnowledgeReview, accept: Bool) -> KnowledgeResolution? {
        guard let res = ccCompNeedsYouKnowledgeResolution(
            pendingChangeIndices: review.pendingChangeIndices.map(Int64.init),
            state: review.state,
            accept: accept
        ) else {
            return nil
        }
        switch res {
        case .changes(let indices, let acc):
            return .changes(indices.map { KnowledgeReviewDecision(index: Int($0), accept: acc) })
        case .suggestion(let acc):
            return .suggestion(accept: acc)
        }
    }

    // MARK: - PR reviews

    /// The inline comments a proposed review would post: the ones GitHub submission includes.
    public static func stagedComments(_ comments: [PRReviewCommentRecord], reviewId: String) -> [PRReviewCommentRecord] {
        let indices = ccCompNeedsYouStagedCommentIndices(
            comments: comments.map { CcCompNeedsYouPrCommentInput(reviewId: $0.reviewId, status: $0.status) },
            reviewId: reviewId
        )
        return indices.map { comments[Int($0)] }
    }

    // MARK: - Helpers

    private static func kindCounts(_ s: Snapshot) -> [Int64] {
        Kind.allCases.map { Int64(count($0, in: s)) }
    }

    private static func sortOlderFirst<T>(_ items: [T], id: KeyPath<T, String>, timestamp: KeyPath<T, String>) -> [T] {
        let indices = ccCompNeedsYouSortOlderFirstIndices(
            items: items.map { CcCompNeedsYouSortableItem(id: $0[keyPath: id], timestamp: $0[keyPath: timestamp]) }
        )
        return indices.map { items[Int($0)] }
    }
}
