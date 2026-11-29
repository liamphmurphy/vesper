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
            case .all: "All"
            case .moved: "Moved"
            case .kept: "Kept"
            case .dryRun: "Dry-Run"
            case .undone: "Undone"
            }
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
    /// and recent Mail Butler triage entries into a single keyboard-navigable decision queue.
    public static func buildQueue(
        inboxItems: [API.InboxItem],
        pushRequests: [MissionPushRequest],
        knowledgeReviews: [PendingKnowledgeReview],
        mailEntries: [API.MailTriageLogEntry],
        filter: QueueFilter = .all,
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

        let filteredMail = filterMailEntries(mailEntries, subfilter: mailSubfilter)
        let mailRows: [QueueItem] = filteredMail.map { entry in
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

        // In "All", include actionable Mail Butler moves (non-undone moves & dry-run moves) so the unified
        // cockpit surfaces recent filings alongside Inbox/PRs/Knowledge without flooding it with kept messages.
        let mailForAll = mailRows.filter { row in
            guard case .mailTriage(let entry) = row.payload else { return false }
            return entry.action == .move && entry.undoneAt?.value == nil
        }

        let counts = QueueCounts(
            all: inboxRows.count + pushRows.count + knowledgeRows.count + mailForAll.count,
            inbox: inboxRows.count,
            pushes: pushRows.count,
            knowledge: knowledgeRows.count,
            mail: mailEntries.count
        )

        var selected: [QueueItem] = switch filter {
        case .all: inboxRows + pushRows + knowledgeRows + mailForAll
        case .inbox: inboxRows
        case .pushes: pushRows
        case .knowledge: knowledgeRows
        case .mail: mailRows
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

        selected.sort { lhs, rhs in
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
