import Foundation
import VesperClient

/// Pure state, filtering, sorting, keyboard-stepping, and Mail Butler rule derivation
/// for the cross-space Mission Control cockpit (`/mission`).
/// Backed by Rust core (`shell/workspace/mission_control.rs`).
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

    public enum QueueLane: String, CaseIterable, Sendable, Hashable, Identifiable {
        case unblock
        case review
        case mail
        case later

        public var id: String { rawValue }

        public var label: String {
            switch self {
            case .unblock: "Unblock agents"
            case .review: "Reviews"
            case .mail: "Mail triage"
            case .later: "Later"
            }
        }

        public var sectionTitle: String {
            switch self {
            case .unblock: "BLOCKING AN AGENT"
            case .review: "REVIEWS"
            case .mail: "MAIL TRIAGE"
            case .later: "LATER"
            }
        }

        public var tone: Tone {
            switch self {
            case .unblock: .human
            case .review: .accent
            case .mail: .done
            case .later: .neutral
            }
        }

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
        let kind: String
        var inboxNeedsYou = false
        var pushState: String? = nil
        switch item.payload {
        case .inbox(let inboxItem):
            kind = "inbox"
            inboxNeedsYou = inboxItem.needsYou
        case .pushRequest(let req):
            kind = "pushRequest"
            pushState = req.state.rawValue
        case .knowledgeReview:
            kind = "knowledgeReview"
        case .mailTriage:
            kind = "mailTriage"
        case .followup:
            kind = "followup"
        }
        return QueueLane(rawValue: shWsMissionLaneForItem(
            payloadKind: kind,
            inboxNeedsYou: inboxNeedsYou,
            pushState: pushState
        )) ?? .later
    }

    public static func filter(for lane: QueueLane?) -> QueueFilter {
        lane == .mail ? .mail : .all
    }

    public struct LaneCounts: Sendable, Equatable {
        public let unblock: Int
        public let review: Int
        public let mail: Int
        public let later: Int
        public let oldestNeedsYouAt: String?

        public init(unblock: Int = 0, review: Int = 0, mail: Int = 0, later: Int = 0, oldestNeedsYouAt: String? = nil) {
            self.unblock = unblock
            self.review = review
            self.mail = mail
            self.later = later
            self.oldestNeedsYouAt = oldestNeedsYouAt
        }

        fileprivate init(_ raw: ShWsMissionLaneCounts) {
            self.unblock = Int(raw.unblock)
            self.review = Int(raw.review)
            self.mail = Int(raw.mail)
            self.later = Int(raw.later)
            self.oldestNeedsYouAt = raw.oldestNeedsYouAt
        }

        fileprivate var rust: ShWsMissionLaneCounts {
            ShWsMissionLaneCounts(
                unblock: Int64(unblock),
                review: Int64(review),
                mail: Int64(mail),
                later: Int64(later),
                oldestNeedsYouAt: oldestNeedsYouAt
            )
        }

        public var total: Int { unblock + review + mail + later }
        public var needYou: Int { unblock + review + mail }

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

    public static func headline(for counts: LaneCounts, now: Date = Date()) -> (title: String, detail: String) {
        let h = shWsMissionHeadline(counts: counts.rust, nowEpoch: now.timeIntervalSince1970)
        return (h.title, h.detail)
    }

    public static func blockingLabel(for item: QueueItem) -> String? {
        let name: String? = switch item.payload {
        case .inbox(let inboxItem): inboxItem.agent?.name
        case .pushRequest(let req): req.persona?.name
        case .knowledgeReview, .mailTriage, .followup: nil
        }
        return shWsMissionBlockingLabel(lane: lane(for: item).rawValue, actorName: name)
    }

    public static func primaryKey(for item: QueueItem) -> String? {
        let kind: String = switch item.payload {
        case .inbox: "inbox"
        case .pushRequest: "pushRequest"
        case .knowledgeReview: "knowledgeReview"
        case .mailTriage: "mailTriage"
        case .followup: "followup"
        }
        return shWsMissionPrimaryKey(
            canApprove: item.canApprove,
            canUndo: item.canUndo,
            payloadKind: kind,
            hasOpenHref: item.openHref != nil
        )
    }

    // MARK: - Why It's Here

    public static func whyHere(_ item: QueueItem, now: Date = Date()) -> String {
        switch item.payload {
        case .inbox(let inboxItem):
            return shWsMissionWhyHere(
                payloadKind: "inbox",
                summary: inboxItem.summary,
                actorName: inboxItem.agent?.name,
                needsYou: inboxItem.needsYou,
                pushState: nil,
                changeCount: 0,
                mailReason: "",
                mailSourceFolder: "",
                mailTargetFolder: "",
                mailAction: "",
                mailDryRun: false,
                mailUndone: false,
                followupIsWaitingFor: false,
                followupCreatedAt: "",
                followupDueAt: "",
                nowEpoch: now.timeIntervalSince1970
            )
        case .pushRequest(let req):
            return shWsMissionWhyHere(
                payloadKind: "pushRequest",
                summary: "",
                actorName: req.persona?.name,
                needsYou: false,
                pushState: req.state.rawValue,
                changeCount: 0,
                mailReason: "",
                mailSourceFolder: "",
                mailTargetFolder: "",
                mailAction: "",
                mailDryRun: false,
                mailUndone: false,
                followupIsWaitingFor: false,
                followupCreatedAt: "",
                followupDueAt: "",
                nowEpoch: now.timeIntervalSince1970
            )
        case .knowledgeReview(let rev):
            return shWsMissionWhyHere(
                payloadKind: "knowledgeReview",
                summary: "",
                actorName: nil,
                needsYou: false,
                pushState: nil,
                changeCount: Int64(max(rev.pendingChangeIndices.count, rev.changes.count)),
                mailReason: "",
                mailSourceFolder: "",
                mailTargetFolder: "",
                mailAction: "",
                mailDryRun: false,
                mailUndone: false,
                followupIsWaitingFor: false,
                followupCreatedAt: "",
                followupDueAt: "",
                nowEpoch: now.timeIntervalSince1970
            )
        case .mailTriage(let entry):
            return shWsMissionWhyHere(
                payloadKind: "mailTriage",
                summary: "",
                actorName: nil,
                needsYou: false,
                pushState: nil,
                changeCount: 0,
                mailReason: entry.reason,
                mailSourceFolder: entry.sourceFolder,
                mailTargetFolder: entry.targetFolder,
                mailAction: entry.action.rawValue,
                mailDryRun: entry.dryRun,
                mailUndone: entry.undoneAt?.value != nil,
                followupIsWaitingFor: false,
                followupCreatedAt: "",
                followupDueAt: "",
                nowEpoch: now.timeIntervalSince1970
            )
        case .followup(let followup):
            return shWsMissionWhyHere(
                payloadKind: "followup",
                summary: "",
                actorName: nil,
                needsYou: false,
                pushState: nil,
                changeCount: 0,
                mailReason: "",
                mailSourceFolder: "",
                mailTargetFolder: "",
                mailAction: "",
                mailDryRun: false,
                mailUndone: false,
                followupIsWaitingFor: followup.isWaitingFor,
                followupCreatedAt: followup.createdAt,
                followupDueAt: followup.dueAt,
                nowEpoch: now.timeIntervalSince1970
            )
        }
    }

    // MARK: - Shell Navigator

    public enum NavCommand: Sendable, Equatable {
        case selectLane(QueueLane?)
        case openMailRules
    }

    public static let navId = "mission"
    public static let allLanesNavItemId = "lane:all"
    public static let mailRulesNavItemId = "mission:mail-rules"

    public static func laneNavItemId(_ lane: QueueLane?) -> String {
        lane.map { "lane:\($0.rawValue)" } ?? allLanesNavItemId
    }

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
        guard case .navActivate(let navigatorId, let itemId, _) = command else { return nil }
        switch shWsMissionNavCommand(navigatorId: navigatorId, itemId: itemId) {
        case .openMailRules: return .openMailRules
        case .selectLane(let laneRaw): return .selectLane(laneRaw.flatMap(QueueLane.init(rawValue:)))
        case nil: return nil
        }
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

    public static func buildFleet(
        chats: [API.ChatSession],
        workflowRuns: [API.WorkflowRun]
    ) -> [FleetItem] {
        let chatsById = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let runsById = Dictionary(workflowRuns.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })

        let chatInputs = chats.map { c in
            ShWsMissionFleetChatInput(
                id: c.id,
                title: c.title,
                state: c.state.rawValue,
                archived: c.archived,
                personaName: c.speaker?.name ?? c.persona?.name ?? c.agent.name,
                repoUrl: c.repoUrl,
                spaceName: c.space?.name,
                spaceColor: c.space?.color.rawValue,
                startedAt: c.lastMessageAt ?? c.updatedAt,
                contextTokens: c.contextTokens.map(Int64.init)
            )
        }
        let wfInputs = workflowRuns.map { r in
            ShWsMissionFleetWorkflowInput(
                id: r.id,
                name: r.name,
                state: r.state.rawValue,
                lastStepNodeId: r.steps.last?.nodeId,
                lastStepAttempt: r.steps.last.map { Int64($0.attempt) },
                createdAt: r.createdAt
            )
        }

        return shWsMissionBuildFleet(chats: chatInputs, workflowRuns: wfInputs).compactMap { item in
            let kind: FleetKind
            if item.kind == "chat", let c = chatsById[item.sourceId] {
                kind = .chat(c)
            } else if item.kind == "workflow", let r = runsById[item.sourceId] {
                kind = .workflow(r)
            } else {
                return nil
            }
            return FleetItem(
                id: item.id,
                kind: kind,
                title: item.title,
                subtitle: item.subtitle,
                personaName: item.personaName,
                spaceName: item.spaceName,
                spaceColor: item.spaceColor,
                statusLabel: item.statusLabel,
                needsAttention: item.needsAttention,
                startedAt: item.startedAt,
                contextTokens: item.contextTokens.map(Int.init),
                href: item.href
            )
        }
    }

    public static func formatContextTokens(_ tokens: Int?) -> String? {
        shWsMissionFormatContextTokens(tokens: tokens.map(Int64.init))
    }

    // MARK: - Unified Decision Queue

    public enum QueuePayload: Sendable, Equatable {
        case inbox(API.InboxItem)
        case pushRequest(MissionPushRequest)
        case knowledgeReview(PendingKnowledgeReview)
        case mailTriage(API.MailTriageLogEntry)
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
        let inboxById = Dictionary(inboxItems.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let pushById = Dictionary(pushRequests.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let knById = Dictionary(knowledgeReviews.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let mailById = Dictionary(mailEntries.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let followupById = Dictionary(followups.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })

        let res = shWsMissionBuildQueue(
            inboxItems: inboxItems.map {
                ShWsMissionInboxInput(
                    id: $0.id,
                    kind: $0.kind.rawValue,
                    title: $0.title,
                    summary: $0.summary,
                    agentName: $0.agent?.name,
                    createdAt: $0.createdAt,
                    href: $0.href,
                    needsYou: $0.needsYou,
                    read: $0.read,
                    resolved: $0.resolved
                )
            },
            pushRequests: pushRequests.map {
                ShWsMissionPushInput(
                    id: $0.id,
                    chatId: $0.chatId,
                    chatTitle: $0.chatTitle,
                    repository: $0.repository,
                    branch: $0.branch,
                    title: $0.title,
                    state: $0.state.rawValue,
                    createdAt: $0.createdAt,
                    fileCount: Int64($0.files.count),
                    personaName: $0.persona?.name
                )
            },
            knowledgeReviews: knowledgeReviews.map {
                ShWsMissionKnowledgeInput(
                    id: $0.id,
                    pageId: $0.pageId,
                    pageTitle: $0.pageTitle,
                    pagePath: $0.pagePath,
                    state: $0.state,
                    note: $0.note,
                    createdAt: $0.createdAt,
                    pendingChangeCount: Int64($0.pendingChangeIndices.count),
                    totalChangeCount: Int64($0.changes.count)
                )
            },
            mailEntries: mailEntries.map {
                ShWsMissionMailInput(
                    id: $0.id,
                    action: $0.action.rawValue,
                    dryRun: $0.dryRun,
                    undone: $0.undoneAt?.value != nil,
                    sourceFolder: $0.sourceFolder,
                    targetFolder: $0.targetFolder,
                    fromName: $0.fromName,
                    fromEmail: $0.fromEmail,
                    subject: $0.subject,
                    reason: $0.reason,
                    tier: $0.tier.rawValue,
                    createdAt: $0.createdAt
                )
            },
            followups: followups.map {
                ShWsMissionFollowupInput(
                    id: $0.id,
                    kindLabel: $0.kindLabel,
                    subject: $0.subject,
                    displayCounterparty: $0.displayCounterparty,
                    note: $0.note,
                    folder: $0.folder,
                    createdAt: $0.createdAt,
                    dueAt: $0.dueAt,
                    isWaitingFor: $0.isWaitingFor
                )
            },
            filter: filter.rawValue,
            lane: lane?.rawValue,
            mailSubfilter: mailSubfilter.rawValue,
            search: search
        )

        let items: [QueueItem] = res.items.compactMap { row in
            let payload: QueuePayload
            switch row.payloadKind {
            case "inbox":
                guard let v = inboxById[row.payloadId] else { return nil }
                payload = .inbox(v)
            case "pushRequest":
                guard let v = pushById[row.payloadId] else { return nil }
                payload = .pushRequest(v)
            case "knowledgeReview":
                guard let v = knById[row.payloadId] else { return nil }
                payload = .knowledgeReview(v)
            case "mailTriage":
                guard let v = mailById[row.payloadId] else { return nil }
                payload = .mailTriage(v)
            case "followup":
                guard let v = followupById[row.payloadId] else { return nil }
                payload = .followup(v)
            default:
                return nil
            }
            return QueueItem(
                id: row.id,
                filter: QueueFilter(rawValue: row.filter) ?? .all,
                kindLabel: row.kindLabel,
                tone: row.tone,
                title: row.title,
                subtitle: row.subtitle,
                scope: row.scope,
                createdAt: row.createdAt,
                priority: Int(row.priority),
                canApprove: row.canApprove,
                canDeny: row.canDeny,
                canUndo: row.canUndo,
                openHref: row.openHref,
                payload: payload
            )
        }

        let counts = QueueCounts(
            all: Int(res.counts.all),
            inbox: Int(res.counts.inbox),
            pushes: Int(res.counts.pushes),
            knowledge: Int(res.counts.knowledge),
            mail: Int(res.counts.mail),
            lanes: LaneCounts(res.counts.lanes)
        )
        return (items, counts)
    }

    public static func stepSelection(ids: [String], current: String?, delta: Int) -> String? {
        InboxLogic.step(ids, selected: current, by: delta)
    }

    public static func nextSelection(ids: [String], current: String?, lastIndex: Int) -> String? {
        InboxLogic.nextSelection(ids, selected: current, lastIndex: lastIndex)
    }

    // MARK: - Clear All Planning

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

        public var requiresConfirmation: Bool {
            !pushRequestIds.isEmpty || !knowledgeReviewIds.isEmpty
        }

        public var confirmationTitle: String {
            shWsMissionClearConfirmationTitle(scope: scope.rawValue, totalCount: Int64(totalCount))
        }

        public var confirmationMessage: String {
            shWsMissionClearConfirmationMessage(
                inboxCount: Int64(inboxIds.count),
                pushCount: Int64(pushRequestIds.count),
                knowledgeCount: Int64(knowledgeReviewIds.count),
                mailCount: Int64(mailTriageIds.count)
            )
        }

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

    public static func senderDomain(from email: String) -> String? {
        shWsMissionSenderDomain(email: email)
    }

    public static func keepSenderRule(for entry: API.MailTriageLogEntry) -> API.NewMailRule? {
        guard let draft = shWsMissionKeepSenderRule(fromEmail: entry.fromEmail, fromName: entry.fromName) else {
            return nil
        }
        return API.NewMailRule(
            action: API.NewMailRule.Action(rawValue: draft.action),
            enabled: true,
            matchField: API.NewMailRule.MatchField(rawValue: draft.matchField),
            matchValue: draft.matchValue,
            name: draft.name,
            priority: Int(draft.priority),
            targetFolder: draft.targetFolder
        )
    }

    public static func moveDomainRule(
        for entry: API.MailTriageLogEntry,
        targetFolder: String
    ) -> API.NewMailRule? {
        guard let draft = shWsMissionMoveDomainRule(fromEmail: entry.fromEmail, targetFolder: targetFolder) else {
            return nil
        }
        return API.NewMailRule(
            action: API.NewMailRule.Action(rawValue: draft.action),
            enabled: true,
            matchField: API.NewMailRule.MatchField(rawValue: draft.matchField),
            matchValue: draft.matchValue,
            name: draft.name,
            priority: Int(draft.priority),
            targetFolder: draft.targetFolder
        )
    }
}
