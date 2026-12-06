import Foundation

/// Pure state, filtering, sorting, keyboard-stepping, and Mail Butler rule derivation
/// for the cross-space Mission Control cockpit (`/mission`).
public enum MissionControlLogic {

    // MARK: - Filters

    public enum QueueFilter: String, CaseIterable, Sendable, Hashable, Identifiable {
        case all
        case inbox
        case pushes
        case knowledge
        case mail

        public var id: String { rawValue }

        public var label: String {
            switch self {
            case .all: "All"
            case .inbox: "Inbox"
            case .pushes: "PR Pushes"
            case .knowledge: "Knowledge"
            case .mail: "Mail Butler"
            }
        }
    }

    public enum MailSubfilter: String, CaseIterable, Sendable, Hashable, Identifiable {
        case all
        case moved
        case kept
        case dryRun
        case undone

        public var id: String { rawValue }

        public var label: String {
            switch self {
            case .all: "To check"
            case .moved: "Moved"
            case .kept: "Kept"
            case .dryRun: "Dry-Run"
            case .undone: "Undone"
            }
        }
    }

    // MARK: - Urgency Lanes

    /// Where a queue item sits in the triage list, most urgent first. `QueueFilter` stays the
    /// server's clear scope; lanes are how the screen groups and narrows the queue.
    public enum QueueLane: String, CaseIterable, Sendable, Hashable, Identifiable {
        /// An agent is parked until you decide: open approvals and pending PR pushes.
        case unblock
        /// Knowledge edits and PR pushes already on their way.
        case review
        /// Mail Butler filings and due follow-ups.
        case mail
        /// Inbox items shared for your information.
        case later

        public var id: String { rawValue }

        /// The navigator row's title.
        public var label: String {
            switch self {
            case .unblock: "Unblock agents"
            case .review: "Reviews"
            case .mail: "Mail triage"
            case .later: "Later"
            }
        }

        /// The small-caps header above the lane's rows.
        public var sectionTitle: String {
            switch self {
            case .unblock: "BLOCKING AN AGENT"
            case .review: "REVIEWS"
            case .mail: "MAIL TRIAGE"
            case .later: "LATER"
            }
        }

        /// The navigator dot, row icon and header count colour.
        public var tone: Tone {
            switch self {
            case .unblock: .human
            case .review: .accent
            case .mail: .done
            case .later: .neutral
            }
        }

        /// The number key that shows this lane; `1` shows every lane.
        public var shortcutKey: String {
            switch self {
            case .unblock: "2"
            case .review: "3"
            case .mail: "4"
            case .later: "5"
            }
        }
    }

    public static func lane(for item: QueueItem) -> QueueLane {
        switch item.payload {
        case .inbox(let inboxItem):
            return inboxItem.needsYou ? .unblock : .later
        case .pushRequest(let req):
            return req.state == .pending ? .unblock : .review
        case .knowledgeReview:
            return .review
        case .mailTriage, .followup:
            return .mail
        }
    }

    /// The `buildQueue` filter that shows a lane: the Mail lane lists the whole Butler log
    /// (so its subfilters apply); every other lane narrows the "All" queue.
    public static func filter(for lane: QueueLane?) -> QueueFilter {
        lane == .mail ? .mail : .all
    }

    public struct LaneCounts: Sendable, Equatable {
        public let unblock: Int
        public let review: Int
        public let mail: Int
        public let later: Int
        /// Creation time of the oldest item outside Later, for the "oldest 2h" headline.
        public let oldestNeedsYouAt: String?

        public init(unblock: Int = 0, review: Int = 0, mail: Int = 0, later: Int = 0, oldestNeedsYouAt: String? = nil) {
            self.unblock = unblock
            self.review = review
            self.mail = mail
            self.later = later
            self.oldestNeedsYouAt = oldestNeedsYouAt
        }

        public var total: Int { unblock + review + mail + later }

        /// Everything but Later: what the "N need you" headline counts.
        public var needYou: Int { unblock + review + mail }

        /// `nil` is every lane.
        public func count(for lane: QueueLane?) -> Int {
            switch lane {
            case nil: total
            case .unblock: unblock
            case .review: review
            case .mail: mail
            case .later: later
            }
        }
    }

    public static func laneCounts(for items: [QueueItem]) -> LaneCounts {
        var counts: [QueueLane: Int] = [:]
        var oldest: (date: Date, iso: String)?
        for item in items {
            let itemLane = Self.lane(for: item)
            counts[itemLane, default: 0] += 1
            guard itemLane != .later, let date = APIDate.parse(item.createdAt) else { continue }
            if let current = oldest, current.date <= date { continue }
            oldest = (date, item.createdAt)
        }
        return LaneCounts(
            unblock: counts[.unblock] ?? 0,
            review: counts[.review] ?? 0,
            mail: counts[.mail] ?? 0,
            later: counts[.later] ?? 0,
            oldestNeedsYouAt: oldest?.iso
        )
    }

    public struct LaneGroup: Sendable, Equatable, Identifiable {
        public let lane: QueueLane
        public var items: [QueueItem]

        public var id: QueueLane { lane }
    }

    /// Consecutive runs of `items` that share a lane, in the order `buildQueue` sorted them.
    public static func groupedByLane(_ items: [QueueItem]) -> [LaneGroup] {
        var groups: [LaneGroup] = []
        for item in items {
            let itemLane = Self.lane(for: item)
            if let last = groups.indices.last, groups[last].lane == itemLane {
                groups[last].items.append(item)
            } else {
                groups.append(LaneGroup(lane: itemLane, items: [item]))
            }
        }
        return groups
    }

    /// The header row: "3 need you" with "1 blocking an agent · oldest 2h" beside it, or
    /// "All clear" with what's left for later.
    public static func headline(for counts: LaneCounts, now: Date = Date()) -> (title: String, detail: String) {
        guard counts.needYou > 0 else {
            let detail = counts.later > 0 ? "\(counts.later) saved for later" : "Nothing is waiting on you."
            return ("All clear", detail)
        }
        var parts: [String] = []
        if counts.unblock > 0 {
            parts.append("\(counts.unblock) blocking \(counts.unblock == 1 ? "an agent" : "agents")")
        }
        if let oldest = counts.oldestNeedsYouAt {
            parts.append("oldest \(APIDate.waited(oldest, now: now))")
        }
        return ("\(counts.needYou) \(counts.needYou == 1 ? "needs" : "need") you", parts.joined(separator: " · "))
    }

    /// The detail pane's "Blocking Judy" pill, for items in the Unblock lane only.
    public static func blockingLabel(for item: QueueItem) -> String? {
        guard lane(for: item) == .unblock else { return nil }
        let name: String? = switch item.payload {
        case .inbox(let inboxItem): inboxItem.agent?.name
        case .pushRequest(let req): req.persona?.name
        case .knowledgeReview, .mailTriage, .followup: nil
        }
        guard let name, !name.isEmpty else { return "Blocking an agent" }
        return "Blocking \(name)"
    }

    /// The key the selected row's keycap shows: what its main action is bound to.
    public static func primaryKey(for item: QueueItem) -> String? {
        if item.canApprove { return "A" }
        if item.canUndo { return "U" }
        switch item.payload {
        case .inbox, .followup: return "E"
        case .pushRequest, .knowledgeReview, .mailTriage: break
        }
        return item.openHref == nil ? nil : "\u{21B5}"
    }

    // MARK: - Why It's Here

    /// One sentence on why an item waits in the queue, for the detail pane's "Why it's here" card.
    public static func whyHere(_ item: QueueItem, now: Date = Date()) -> String {
        switch item.payload {
        case .inbox(let inboxItem):
            let summary = inboxItem.summary.trimmingCharacters(in: .whitespacesAndNewlines)
            if !summary.isEmpty { return summary }
            let who = inboxItem.agent?.name ?? "An agent"
            return inboxItem.needsYou ? "\(who) is waiting on you to decide." : "\(who) shared this for your information."
        case .pushRequest(let req):
            let who = req.persona?.name ?? "The agent"
            if req.state == .pending {
                return "\(who) finished the work and is waiting on you to approve the push. The pull request opens right after."
            }
            if req.state == .staging {
                return "\(who) is staging this branch. It moves to Unblock agents once the turn finishes."
            }
            return "Pushing to GitHub now. The pull request opens when the push lands."
        case .knowledgeReview(let rev):
            let count = max(rev.pendingChangeIndices.count, rev.changes.count)
            if count == 0 { return "A suggested edit to this page is waiting on your review." }
            return "An agent suggested \(count) \(count == 1 ? "edit" : "edits") to this page."
        case .mailTriage(let entry):
            let reason = entry.reason.trimmingCharacters(in: .whitespacesAndNewlines)
            let because = reason.isEmpty ? "" : " (\(reason))"
            if entry.undoneAt?.value != nil {
                return "You moved this back to \(entry.sourceFolder)."
            }
            if entry.action == .keep {
                return "Mail Butler kept this in \(entry.sourceFolder)\(because)."
            }
            if entry.dryRun {
                return "Mail Butler would file this to \(entry.targetFolder)\(because). Dry-run only: nothing moved."
            }
            return "Mail Butler filed this to \(entry.targetFolder)\(because). Undo if it belongs in your Inbox."
        case .followup(let followup):
            guard followup.isWaitingFor else { return "You snoozed this thread and it's due again." }
            let since = APIDate.parse(followup.createdAt) ?? APIDate.parse(followup.dueAt) ?? now
            let days = max(0, Int(now.timeIntervalSince(since) / 86_400))
            if days == 0 { return "Waiting on their reply since today." }
            return "Waiting \(days) \(days == 1 ? "day" : "days") on their reply."
        }
    }

    // MARK: - Shell Navigator

    /// What a click in Mission Control's sidebar asks for.
    public enum NavCommand: Sendable, Equatable {
        /// `nil` is every lane.
        case selectLane(QueueLane?)
        case openMailRules
    }

    public static let navId = "mission"
    public static let allLanesNavItemId = "lane:all"
    public static let mailRulesNavItemId = "mission:mail-rules"

    public static func laneNavItemId(_ lane: QueueLane?) -> String {
        lane.map { "lane:\($0.rawValue)" } ?? allLanesNavItemId
    }

    /// The sidebar: a QUEUE section with one row per lane (plus "All that needs you"), and an
    /// ALSO section that opens the Mail Butler rules.
    public static func navModel(lane: QueueLane?, counts: LaneCounts, mailRulesCount: Int) -> NavModel {
        let all = NavItem(
            id: allLanesNavItemId,
            title: "All that needs you",
            status: .accent,
            trailing: "\(counts.total)"
        )
        let lanes = QueueLane.allCases.map { lane in
            NavItem(
                id: laneNavItemId(lane),
                title: lane.label,
                status: lane.tone,
                trailing: "\(counts.count(for: lane))"
            )
        }
        let rules = NavItem(
            id: mailRulesNavItemId,
            title: "Mail rules (\(mailRulesCount))",
            icon: "mail"
        )
        return NavModel(
            id: navId,
            title: "Mission Control",
            sections: [
                NavSection(id: "mission-queue", title: "QUEUE", items: [all] + lanes),
                NavSection(id: "mission-also", title: "ALSO", items: [rules]),
            ],
            selectedId: laneNavItemId(lane)
        )
    }

    public static func navCommand(for command: NativeCommand) -> NavCommand? {
        guard case .navActivate(let navigatorId, let itemId, _) = command, navigatorId == navId else { return nil }
        if itemId == mailRulesNavItemId { return .openMailRules }
        if itemId == allLanesNavItemId { return .selectLane(nil) }
        guard itemId.hasPrefix("lane:"), let lane = QueueLane(rawValue: String(itemId.dropFirst("lane:".count))) else {
            return nil
        }
        return .selectLane(lane)
    }

    // MARK: - Live Fleet

    public enum FleetKind: Sendable, Equatable {
        case chat(API.ChatSession)
        case workflow(API.WorkflowRun)
    }

    public struct FleetItem: Sendable, Equatable, Identifiable {
        public let id: String
        public let kind: FleetKind
        public let title: String
        public let subtitle: String
        /// Who is doing the work, for the running strip's "Persona · title" chip; `nil` for workflows.
        public let personaName: String?
        public let spaceName: String?
        public let spaceColor: String?
        public let statusLabel: String
        public let needsAttention: Bool
        public let startedAt: String
        public let contextTokens: Int?
        public let href: String

        public var chatId: String? {
            if case .chat(let session) = kind { return session.id }
            return nil
        }

        public var workflowRunId: String? {
            if case .workflow(let run) = kind { return run.id }
            return nil
        }
    }

    /// Assembles active agents across every Space and standalone chat, plus active workflow runs.
    /// Items waiting on human input sort first, followed by most recently active.
    public static func buildFleet(
        chats: [API.ChatSession],
        workflowRuns: [API.WorkflowRun]
    ) -> [FleetItem] {
        var out: [FleetItem] = []

        for chat in chats where chat.state == .running && !chat.archived {
            let personaName = chat.speaker?.name ?? chat.persona?.name ?? chat.agent.name
            let repoName = chat.repoUrl.map { ChatCodeReviewLogic.repoName($0) }
            let subtitleParts = [personaName, repoName].compactMap { $0 }.filter { !$0.isEmpty }
            out.append(FleetItem(
                id: "chat:\(chat.id)",
                kind: .chat(chat),
                title: chat.title.isEmpty ? "Untitled chat" : chat.title,
                subtitle: subtitleParts.joined(separator: " · "),
                personaName: personaName,
                spaceName: chat.space?.name,
                spaceColor: chat.space?.color.rawValue,
                statusLabel: "Running",
                needsAttention: false,
                startedAt: chat.lastMessageAt ?? chat.updatedAt,
                contextTokens: chat.contextTokens,
                href: "/chat/\(chat.id)"
            ))
        }

        for run in workflowRuns where run.state == .running || run.state == .waiting {
            let activeStep = run.steps.last
            let stepSummary: String = {
                if run.state == .waiting { return "Waiting for gate approval" }
                if let step = activeStep {
                    return "Step \(step.nodeId) · attempt \(step.attempt)"
                }
                return "Running workflow"
            }()
            out.append(FleetItem(
                id: "workflow:\(run.id)",
                kind: .workflow(run),
                title: run.name.isEmpty ? "Workflow run" : run.name,
                subtitle: stepSummary,
                personaName: nil,
                spaceName: "Workflow",
                spaceColor: nil,
                statusLabel: run.state == .waiting ? "Waiting" : "Running",
                needsAttention: run.state == .waiting,
                startedAt: run.createdAt,
                contextTokens: nil,
                href: "/workflows/runs/\(run.id)"
            ))
        }

        return out.sorted { lhs, rhs in
            if lhs.needsAttention != rhs.needsAttention {
                return lhs.needsAttention && !rhs.needsAttention
            }
            let lDate = APIDate.parse(lhs.startedAt) ?? .distantPast
            let rDate = APIDate.parse(rhs.startedAt) ?? .distantPast
            if lDate != rDate { return lDate > rDate }
            return lhs.id < rhs.id
        }
    }

    public static func formatContextTokens(_ tokens: Int?) -> String? {
        guard let tokens, tokens > 0 else { return nil }
        if tokens >= 1_000_000 {
            return String(format: "%.1fM tok", Double(tokens) / 1_000_000.0)
        }
        if tokens >= 1_000 {
            return "\(tokens / 1_000)k tok"
        }
        return "\(tokens) tok"
    }

    // MARK: - Unified Decision Queue

    public enum QueuePayload: Sendable, Equatable {
        case inbox(API.InboxItem)
        case pushRequest(MissionPushRequest)
        case knowledgeReview(PendingKnowledgeReview)
        case mailTriage(API.MailTriageLogEntry)
        /// A due Mail follow-up: a thread waiting on someone's reply, or a snooze that ran out.
        case followup(MailFollowup)
    }

    public struct QueueItem: Sendable, Equatable, Identifiable {
        public let id: String
        public let filter: QueueFilter
        public let kindLabel: String
        public let tone: String
        public let title: String
        public let subtitle: String
        public let scope: String
        public let createdAt: String
        public let priority: Int
        public let canApprove: Bool
        public let canDeny: Bool
        public let canUndo: Bool
        public let openHref: String?
        public let payload: QueuePayload
    }

    public struct QueueCounts: Sendable, Equatable {
        public let all: Int
        public let inbox: Int
        public let pushes: Int
        public let knowledge: Int
        public let mail: Int
        /// Lane counts over the "All" queue, before search.
        public let lanes: LaneCounts

        public func count(for filter: QueueFilter) -> Int {
            switch filter {
            case .all: all
            case .inbox: inbox
            case .pushes: pushes
            case .knowledge: knowledge
            case .mail: mail
            }
        }
    }

    /// Combines open Inbox items, pending PR push requests, pending Knowledge reviews,
    /// recent Mail Butler triage entries and due Mail follow-ups into a single keyboard-navigable
    /// decision queue, sorted by urgency lane. `lane` narrows the result to one lane.
    public static func buildQueue(
        inboxItems: [API.InboxItem],
        pushRequests: [MissionPushRequest],
        knowledgeReviews: [PendingKnowledgeReview],
        mailEntries: [API.MailTriageLogEntry],
        followups: [MailFollowup] = [],
        filter: QueueFilter = .all,
        lane: QueueLane? = nil,
        mailSubfilter: MailSubfilter = .all,
        search: String = ""
    ) -> (items: [QueueItem], counts: QueueCounts) {
        let openInbox = inboxItems.filter(InboxLogic.isOpen)
        let inboxRows: [QueueItem] = openInbox.map { item in
            let kind = InboxLogic.kind(item.kind.rawValue)
            let tone: String = switch kind.tone {
            case .human: "human"
            case .blocked: "blocked"
            case .info: "review"
            }
            let canDecide = item.kind.rawValue == "approval"
            let priority = item.needsYou ? 0 : 2
            let sub = [item.agent?.name, item.summary].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
            return QueueItem(
                id: "inbox:\(item.id)",
                filter: .inbox,
                kindLabel: kind.label,
                tone: tone,
                title: item.title,
                subtitle: sub,
                scope: item.ticketKey.isEmpty ? item.project : item.ticketKey,
                createdAt: item.createdAt,
                priority: priority,
                canApprove: canDecide,
                canDeny: canDecide,
                canUndo: false,
                openHref: item.href.isEmpty ? nil : item.href,
                payload: .inbox(item)
            )
        }

        let pushRows: [QueueItem] = pushRequests.map { req in
            let repoName = ChatCodeReviewLogic.repoName(req.repository)
            let isPending = req.state == .pending
            let stateLabel = req.state == .staging ? "Staging PR" : req.state == .pushing ? "Pushing PR" : "PR Push"
            let fileSummary = req.files.isEmpty ? req.branch : "\(req.branch) · \(req.files.count) file\(req.files.count == 1 ? "" : "s")"
            return QueueItem(
                id: "push:\(req.id)",
                filter: .pushes,
                kindLabel: stateLabel,
                tone: isPending ? "human" : "review",
                title: req.title.isEmpty ? req.branch : req.title,
                subtitle: [req.persona?.name, fileSummary, req.chatTitle].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "),
                scope: repoName,
                createdAt: req.createdAt,
                priority: isPending ? 0 : 1,
                canApprove: isPending,
                canDeny: isPending,
                canUndo: false,
                openHref: "/chat/\(req.chatId)",
                payload: .pushRequest(req)
            )
        }

        let knowledgeRows: [QueueItem] = knowledgeReviews.map { rev in
            let pendingCount = max(rev.pendingChangeIndices.count, rev.changes.count)
            let changeSummary = pendingCount > 0 ? "\(pendingCount) change\(pendingCount == 1 ? "" : "s") pending" : "Review pending"
            let sub = [rev.note.isEmpty ? nil : rev.note, changeSummary].compactMap { $0 }.joined(separator: " · ")
            return QueueItem(
                id: "knowledge:\(rev.id)",
                filter: .knowledge,
                kindLabel: rev.state == "suggested" ? "Suggestion" : "Page Review",
                tone: "human",
                title: rev.pageTitle.isEmpty ? rev.pagePath : rev.pageTitle,
                subtitle: sub,
                scope: rev.pagePath,
                createdAt: rev.createdAt,
                priority: 1,
                canApprove: !rev.pendingChangeIndices.isEmpty,
                canDeny: !rev.pendingChangeIndices.isEmpty,
                canUndo: false,
                openHref: "/knowledge/\(rev.pageId)",
                payload: .knowledgeReview(rev)
            )
        }

        func mailRow(_ entry: API.MailTriageLogEntry) -> QueueItem {
            let isUndone = entry.undoneAt?.value != nil
            let isMoved = entry.action == .move
            let kindLabel: String = {
                if isUndone { return "Undone" }
                if entry.dryRun { return isMoved ? "Dry-Run Move" : "Dry-Run Keep" }
                return isMoved ? "Filed → \(entry.targetFolder)" : "Kept"
            }()
            let tone: String = {
                if isUndone { return "review" }
                if entry.dryRun { return "review" }
                return isMoved ? "human" : "done"
            }()
            let sender = entry.fromName.isEmpty ? entry.fromEmail : "\(entry.fromName) <\(entry.fromEmail)>"
            let canUndo = isMoved && !entry.dryRun && !isUndone
            return QueueItem(
                id: "mail:\(entry.id)",
                filter: .mail,
                kindLabel: kindLabel,
                tone: tone,
                title: entry.subject.isEmpty ? "(No subject)" : entry.subject,
                subtitle: [sender, entry.reason].filter { !$0.isEmpty }.joined(separator: " · "),
                scope: entry.tier.rawValue.uppercased(),
                createdAt: entry.createdAt,
                priority: 3,
                canApprove: false,
                canDeny: false,
                canUndo: canUndo,
                openHref: nil,
                payload: .mailTriage(entry)
            )
        }
        let mailRows = filterMailEntries(mailEntries, subfilter: mailSubfilter).map(mailRow)

        let followupRows: [QueueItem] = followups.map { followup in
            let sub = [followup.displayCounterparty, followup.note].filter { !$0.isEmpty }.joined(separator: " · ")
            return QueueItem(
                id: "followup:\(followup.id)",
                filter: .mail,
                kindLabel: followup.kindLabel,
                tone: "human",
                title: followup.subject.isEmpty ? "(No subject)" : followup.subject,
                subtitle: sub,
                scope: followup.folder,
                createdAt: followup.createdAt.isEmpty ? followup.dueAt : followup.createdAt,
                priority: 3,
                canApprove: false,
                canDeny: false,
                canUndo: false,
                openHref: "/mail",
                payload: .followup(followup)
            )
        }
        // Actionable Mail Butler moves (non-undone moves & dry-run moves): what the Mail lane counts and lists
        // by default, so the queue surfaces recent filings without flooding it with kept messages. Built from
        // the whole log so picking a history subfilter doesn't change the lane's count or the headline.
        let mailForAll = mailEntries
            .filter { $0.action == .move && $0.undoneAt?.value == nil }
            .map(mailRow)

        let allRows = inboxRows + pushRows + knowledgeRows + mailForAll + followupRows
        let counts = QueueCounts(
            all: allRows.count,
            inbox: inboxRows.count,
            pushes: pushRows.count,
            knowledge: knowledgeRows.count,
            mail: mailEntries.count + followupRows.count,
            lanes: laneCounts(for: allRows)
        )

        var selected: [QueueItem] = switch filter {
        case .all: allRows
        case .inbox: inboxRows
        case .pushes: pushRows
        case .knowledge: knowledgeRows
        // "To check" lists exactly what the lane counts; the other subfilters browse the log's history.
        case .mail: mailSubfilter == .all ? mailForAll + followupRows : mailRows
        }
        if let lane {
            selected = selected.filter { Self.lane(for: $0) == lane }
        }

        let needle = search.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if !needle.isEmpty {
            selected = selected.filter { item in
                item.title.lowercased().contains(needle)
                    || item.subtitle.lowercased().contains(needle)
                    || item.scope.lowercased().contains(needle)
                    || item.kindLabel.lowercased().contains(needle)
            }
        }

        let laneOrder = Dictionary(uniqueKeysWithValues: QueueLane.allCases.enumerated().map { ($1, $0) })
        selected.sort { lhs, rhs in
            let lLane = laneOrder[Self.lane(for: lhs)] ?? 0
            let rLane = laneOrder[Self.lane(for: rhs)] ?? 0
            if lLane != rLane { return lLane < rLane }
            if filter == .all && lhs.priority != rhs.priority {
                return lhs.priority < rhs.priority
            }
            let lDate = APIDate.parse(lhs.createdAt) ?? .distantPast
            let rDate = APIDate.parse(rhs.createdAt) ?? .distantPast
            if lDate != rDate { return lDate > rDate }
            return lhs.id < rhs.id
        }

        return (selected, counts)
    }

    public static func stepSelection(ids: [String], current: String?, delta: Int) -> String? {
        InboxLogic.step(ids, selected: current, by: delta)
    }

    public static func nextSelection(ids: [String], current: String?, lastIndex: Int) -> String? {
        InboxLogic.nextSelection(ids, selected: current, lastIndex: lastIndex)
    }

    // MARK: - Clear All Planning

    /// Exact breakdown of visible Mission Control queue items that "Clear All" will act on.
    public struct ClearPlan: Sendable, Equatable {
        public let scope: QueueFilter
        public let inboxIds: [String]
        public let pushRequestIds: [String]
        public let knowledgeReviewIds: [String]
        public let mailTriageIds: [String]

        public var totalCount: Int {
            inboxIds.count + pushRequestIds.count + knowledgeReviewIds.count + mailTriageIds.count
        }

        public var isEmpty: Bool { totalCount == 0 }

        /// True when clearing includes decisions (declining PR push requests or dismissing Knowledge reviews)
        /// that cannot be undone with a single Undo toast and should ask for confirmation first.
        public var requiresConfirmation: Bool {
            !pushRequestIds.isEmpty || !knowledgeReviewIds.isEmpty
        }

        public var confirmationTitle: String {
            let noun = totalCount == 1 ? "item" : "items"
            switch scope {
            case .all:
                return "Clear \(totalCount) Mission Control \(noun)?"
            case .inbox:
                return "Clear \(totalCount) Inbox \(noun)?"
            case .pushes:
                return "Decline \(totalCount) pending PR \(totalCount == 1 ? "push" : "pushes")?"
            case .knowledge:
                return "Dismiss \(totalCount) Knowledge \(totalCount == 1 ? "review" : "reviews")?"
            case .mail:
                return "Clear \(totalCount) Mail Butler \(totalCount == 1 ? "entry" : "entries")?"
            }
        }

        public var confirmationMessage: String {
            var parts: [String] = []
            if !inboxIds.isEmpty {
                parts.append("mark \(inboxIds.count) Inbox \(inboxIds.count == 1 ? "item" : "items") done")
            }
            if !pushRequestIds.isEmpty {
                parts.append("decline \(pushRequestIds.count) pending PR \(pushRequestIds.count == 1 ? "push" : "pushes")")
            }
            if !knowledgeReviewIds.isEmpty {
                parts.append("dismiss \(knowledgeReviewIds.count) Knowledge \(knowledgeReviewIds.count == 1 ? "review" : "reviews") (pages stay as-is)")
            }
            if !mailTriageIds.isEmpty {
                parts.append("dismiss \(mailTriageIds.count) Mail Butler \(mailTriageIds.count == 1 ? "entry" : "entries")")
            }
            guard !parts.isEmpty else { return "Nothing to clear." }
            let joined: String
            switch parts.count {
            case 1:
                joined = parts[0]
            case 2:
                joined = "\(parts[0]) and \(parts[1])"
            default:
                joined = parts.dropLast().joined(separator: ", ") + ", and " + (parts.last ?? "")
            }
            return "This will \(joined)."
        }

        /// Builds a `MissionClearRequest` targeting only the exact visible IDs so active search
        /// or subfilter selections never clear hidden items.
        public var clearRequest: MissionClearRequest {
            MissionClearRequest(
                scope: scope.rawValue,
                inboxIds: inboxIds,
                pushRequestIds: pushRequestIds,
                knowledgeReviewIds: knowledgeReviewIds,
                mailTriageIds: mailTriageIds
            )
        }
    }

    /// Computes what "Clear All" will clear for the currently visible queue items.
    /// In-flight push requests (`staging` / `pushing`) and Mail follow-ups are intentionally excluded.
    /// A lane view passes `filter(for: lane)` as the scope: the IDs are explicit either way.
    public static func clearPlan(for items: [QueueItem], filter: QueueFilter) -> ClearPlan {
        var inboxIds: [String] = []
        var pushRequestIds: [String] = []
        var knowledgeReviewIds: [String] = []
        var mailTriageIds: [String] = []

        for item in items {
            switch item.payload {
            case .inbox(let inboxItem):
                inboxIds.append(inboxItem.id)
            case .pushRequest(let req):
                if req.state == .pending {
                    pushRequestIds.append(req.id)
                }
            case .knowledgeReview(let rev):
                knowledgeReviewIds.append(rev.id)
            case .mailTriage(let entry):
                mailTriageIds.append(entry.id)
            case .followup:
                // Follow-ups aren't part of the server's clear request; E dismisses them one at a time.
                break
            }
        }

        return ClearPlan(
            scope: filter,
            inboxIds: inboxIds,
            pushRequestIds: pushRequestIds,
            knowledgeReviewIds: knowledgeReviewIds,
            mailTriageIds: mailTriageIds
        )
    }

    // MARK: - Mail Butler Filtering & Rule Suggestions

    public static func filterMailEntries(
        _ entries: [API.MailTriageLogEntry],
        subfilter: MailSubfilter
    ) -> [API.MailTriageLogEntry] {
        switch subfilter {
        case .all:
            return entries
        case .moved:
            return entries.filter { $0.action == .move && $0.undoneAt?.value == nil }
        case .kept:
            return entries.filter { $0.action == .keep }
        case .dryRun:
            return entries.filter { $0.dryRun }
        case .undone:
            return entries.filter { $0.undoneAt?.value != nil }
        }
    }

    /// Extracts the normalized domain from an email address (e.g. `"alice@example.com"` -> `"example.com"`).
    public static func senderDomain(from email: String) -> String? {
        let trimmed = email.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard let at = trimmed.lastIndex(of: "@") else { return nil }
        let domain = String(trimmed[trimmed.index(after: at)...]).trimmingCharacters(in: CharacterSet(charactersIn: "> "))
        guard !domain.isEmpty, domain.contains(".") else { return nil }
        return domain
    }

    /// One-click rule builder: always keep messages from this sender in Inbox.
    public static func keepSenderRule(for entry: API.MailTriageLogEntry) -> API.NewMailRule? {
        let email = entry.fromEmail.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !email.isEmpty else { return nil }
        let label = entry.fromName.isEmpty ? email : entry.fromName
        return API.NewMailRule(
            action: .keep,
            enabled: true,
            matchField: .fromEmail,
            matchValue: email,
            name: "Keep \(label)",
            priority: 10,
            targetFolder: ""
        )
    }

    /// One-click rule builder: always file messages from this sender's domain to `targetFolder`.
    public static func moveDomainRule(
        for entry: API.MailTriageLogEntry,
        targetFolder: String
    ) -> API.NewMailRule? {
        guard let domain = senderDomain(from: entry.fromEmail) else { return nil }
        let folder = targetFolder.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !folder.isEmpty else { return nil }
        return API.NewMailRule(
            action: .move,
            enabled: true,
            matchField: .fromDomain,
            matchValue: domain,
            name: "File @\(domain) → \(folder)",
            priority: 20,
            targetFolder: folder
        )
    }
}
