import Foundation

/// Pure logic for the Space hub's work board (`/spaces/:id`): which chat lands in which section,
/// in what order, with what status pill and meta line, and which recent chats are left over as
/// plain conversations. Coordinator threads, the space's inbox, its branches and its chats are
/// folded together so every chat appears in exactly one place.
public enum SpaceBoardLogic {
    public enum Section: String, CaseIterable, Sendable {
        case waitingOnYou
        case working
        case readyForReview
        case done
    }

    public enum Tone: String, Sendable {
        case waiting
        case working
        case review
        case done
        case failed
        case neutral
    }

    /// The one button on a board row; every action opens the chat.
    public enum Action: String, Sendable {
        case answer
        case steer
        case review
        case open

        public var label: String {
            switch self {
            case .answer: "Answer"
            case .steer: "Steer"
            case .review: "Review"
            case .open: "Open"
            }
        }

        public static func forSection(_ section: Section) -> Action {
            switch section {
            case .waitingOnYou: .answer
            case .working: .steer
            case .readyForReview: .review
            case .done: .open
            }
        }
    }

    public struct Status: Equatable, Sendable {
        public let label: String
        public let tone: Tone

        public init(_ label: String, _ tone: Tone) {
            self.label = label
            self.tone = tone
        }
    }

    public struct Row: Equatable, Sendable, Identifiable {
        public var id: String { chatId }
        public let chatId: String
        public let section: Section
        public let title: String
        public let personaId: String?
        public let personaName: String
        public let running: Bool
        public let status: Status
        public let meta: String
        /// When the row last changed (or, for something waiting on you, when the wait began).
        public let timestamp: String
        /// A coordinator thread paused on its token budget; the row offers the budget decisions.
        public let budgetPaused: Bool
        /// Lower sorts first within Waiting on You.
        public let priority: Int

        public var action: Action { Action.forSection(section) }

        public init(
            chatId: String,
            section: Section,
            title: String,
            personaId: String?,
            personaName: String,
            running: Bool,
            status: Status,
            meta: String,
            timestamp: String,
            budgetPaused: Bool = false,
            priority: Int = 0
        ) {
            self.chatId = chatId
            self.section = section
            self.title = title
            self.personaId = personaId
            self.personaName = personaName
            self.running = running
            self.status = status
            self.meta = meta
            self.timestamp = timestamp
            self.budgetPaused = budgetPaused
            self.priority = priority
        }
    }

    public struct Board: Equatable, Sendable {
        public var waitingOnYou: [Row] = []
        public var working: [Row] = []
        public var readyForReview: [Row] = []
        public var doneThisWeek: [Row] = []
        /// Open tasks, in the space's task order.
        public var backlog: [API.ChatSpaceTask] = []
        /// Tasks checked off in the last week, newest first.
        public var doneTasks: [API.ChatSpaceTask] = []
        /// Space chats in no other section, newest first; the Coordinator chat leads.
        public var conversations: [API.ChatSession] = []
        /// Needs-you inbox items for this space that no board row carries (no chat, or a chat
        /// outside this space's list), newest first.
        public var unlinkedAttention: [API.InboxItem] = []

        public init() {}

        public var waitingCount: Int { waitingOnYou.count + unlinkedAttention.count }
        public var doneCount: Int { doneThisWeek.count + doneTasks.count }

        public func rows(in section: Section) -> [Row] {
            switch section {
            case .waitingOnYou: waitingOnYou
            case .working: working
            case .readyForReview: readyForReview
            case .done: doneThisWeek
            }
        }

        /// Every chat id shown in a bucket section.
        public var bucketedChatIds: Set<String> {
            Set((waitingOnYou + working + readyForReview + doneThisWeek).map(\.chatId))
        }
    }

    /// UserDefaults key for whether the hub's Context panel is open (when the window is wide).
    public static let contextPanelOpenDefaultsKey = "spaceHub.contextPanelOpen"

    /// What a backlog task mutation invalidates. The task list lives under `/chat-spaces/{id}/tasks`, so its
    /// cache key's resources are `chat-spaces` and `tasks`; `spaces` alone never refreshed the board.
    public static let taskInvalidation = QueryInvalidation(resources: ["chat-spaces", "tasks", "spaces"])

    /// Where Done stops looking back.
    public static let doneWindow: TimeInterval = 7 * 24 * 60 * 60

    // MARK: - Build

    /// Folds a space's chats, Coordinator threads, inbox, branches and tasks into the board.
    /// - Parameters:
    ///   - threads: Coordinator child threads; pass none when the space has no Coordinator.
    ///   - inbox: The space's inbox; only open needs-you items count.
    public static func build(
        chats: [API.ChatSession],
        threads: [API.SpaceCoordinatorThread],
        branches: [API.ChatSpaceBranch],
        inbox: [API.InboxItem],
        tasks: [API.ChatSpaceTask],
        coordinatorChatId: String?,
        now: Date = Date()
    ) -> Board {
        let coordinatorId = coordinatorChatId.flatMap { $0.isEmpty ? nil : $0 }
        let chatsById = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let threadsById = Dictionary(threads.map { ($0.chatId, $0) }, uniquingKeysWith: { first, _ in first })
        let branchesByChat = Dictionary(grouping: branches, by: \.chatId)
        let attention = openAttention(inbox)
        let attentionByChat = Dictionary(grouping: attention.filter { $0.chatId?.isEmpty == false }, by: { $0.chatId ?? "" })
            .compactMapValues { items in items.min(by: attentionOrder) }

        var board = Board()
        var seen = Set<String>()
        // Threads first (they carry the richest state), then the rest of the space's chats.
        let candidateIds = threads.map(\.chatId) + chats.map(\.id)
        for chatId in candidateIds {
            guard seen.insert(chatId).inserted else { continue }
            // The Coordinator is the space's own chat, not tracked work: it takes a row only when it needs you.
            if chatId == coordinatorId, attentionByChat[chatId] == nil { continue }
            guard let row = classify(
                chatId: chatId,
                chat: chatsById[chatId],
                thread: threadsById[chatId],
                branches: branchesByChat[chatId] ?? [],
                attention: attentionByChat[chatId],
                now: now
            ) else { continue }
            switch row.section {
            case .waitingOnYou: board.waitingOnYou.append(row)
            case .working: board.working.append(row)
            case .readyForReview: board.readyForReview.append(row)
            case .done: board.doneThisWeek.append(row)
            }
        }

        board.waitingOnYou.sort { a, b in
            a.priority != b.priority ? a.priority < b.priority : newestFirst(a.timestamp, a.chatId, b.timestamp, b.chatId)
        }
        board.working.sort(by: rowNewestFirst)
        board.readyForReview.sort(by: rowNewestFirst)
        board.doneThisWeek.sort(by: rowNewestFirst)

        let knownIds = Set(candidateIds)
        board.unlinkedAttention = attention
            .filter { item in
                guard let chatId = item.chatId, !chatId.isEmpty else { return true }
                return !knownIds.contains(chatId)
            }
            .sorted { newestFirst($0.createdAt, $0.id, $1.createdAt, $1.id) }

        board.backlog = tasks.filter { !$0.done }.sorted { a, b in
            a.position != b.position ? a.position < b.position : a.id < b.id
        }
        board.doneTasks = tasks
            .filter { $0.done && withinDoneWindow($0.updatedAt, now: now) }
            .sorted { newestFirst($0.updatedAt, $0.id, $1.updatedAt, $1.id) }

        let bucketed = board.bucketedChatIds
        let leftover = SpacesLogic.sortChats(chats.filter { !bucketed.contains($0.id) }, sort: .newest)
        board.conversations = leftover.filter { $0.id == coordinatorId } + leftover.filter { $0.id != coordinatorId }
        return board
    }

    // MARK: - Classification

    private static func classify(
        chatId: String,
        chat: API.ChatSession?,
        thread: API.SpaceCoordinatorThread?,
        branches: [API.ChatSpaceBranch],
        attention: API.InboxItem?,
        now: Date
    ) -> Row? {
        let title = displayTitle(thread?.title ?? chat?.title ?? "")
        let personaId = thread?.personaId ?? chat?.persona?.id
        let personaName = thread?.personaName ?? chat?.persona?.name ?? "Assistant"
        let running = (thread?.chatState ?? chat?.state) == .running
        let activeBranches = branches.filter(\.active).sorted { newestFirst($0.updatedAt, $0.branch, $1.updatedAt, $1.branch) }
        let pr = prInfo(thread: thread, branches: activeBranches)
        let branchName = thread?.branches?.first(where: { !$0.isEmpty })
            ?? activeBranches.first?.branch
            ?? chat?.workBranches?.last(where: { !$0.isEmpty })
        let fallback = firstLine(thread?.digest?.summary) ?? firstLine(thread?.resolutionNote)
            ?? firstLine(thread?.brief) ?? firstLine(chat?.preview)
        let filesChanged = thread?.digest?.filesChanged?.count ?? 0
        let approvals = thread?.pendingApprovals ?? 0
        let chatTimestamp = thread?.updatedAt ?? chat.map { $0.lastMessageAt ?? $0.updatedAt } ?? ""

        func row(
            _ section: Section,
            _ status: Status,
            lead: String? = nil,
            timestamp: String? = nil,
            budgetPaused: Bool = false,
            priority: Int = 0
        ) -> Row {
            Row(
                chatId: chatId,
                section: section,
                title: title,
                personaId: personaId,
                personaName: personaName,
                running: running,
                status: status,
                meta: metaLine(
                    lead: lead,
                    branch: branchName,
                    prNumber: pr?.number,
                    pendingApprovals: approvals,
                    filesChanged: filesChanged,
                    fallback: fallback
                ),
                timestamp: timestamp ?? chatTimestamp,
                budgetPaused: budgetPaused,
                priority: priority
            )
        }

        // Something in the inbox asks for you: that wins over every other state.
        if let attention {
            let (status, priority) = attentionStatus(attention.kind)
            let lead = attention.kind == .question
                ? (firstLine(attention.summary) ?? firstLine(attention.title))
                : (firstLine(attention.title) ?? firstLine(attention.summary))
            return row(.waitingOnYou, status, lead: lead, timestamp: attention.createdAt, priority: priority)
        }

        if let thread {
            switch thread.coordinatorState {
            case .pausedBudget:
                return row(
                    .waitingOnYou,
                    Status(SpaceCoordinatorLogic.budgetPausedReasonLabel(thread.budgetPausedReason), .waiting),
                    lead: "Paused at \(SpaceCoordinatorLogic.budgetLabel(used: thread.tokensUsed, cap: thread.tokenBudgetCap))",
                    budgetPaused: true,
                    priority: WaitingPriority.budgetPaused
                )
            case .waitingOnYou:
                return thread.pendingApprovals > 0
                    ? row(.waitingOnYou, Status("Approval", .waiting), priority: WaitingPriority.approval)
                    : row(.waitingOnYou, Status("Needs you", .waiting), priority: WaitingPriority.needsYou)
            case .readyForReview:
                return row(.readyForReview, pr?.status ?? Status("Review", .review))
            case .resolved:
                guard withinDoneWindow(thread.updatedAt, now: now) else { return nil }
                return row(.done, pr?.state == .merged ? Status("Merged", .done) : Status("Resolved", .done))
            default:
                return row(.working, running ? Status("Running", .working) : Status("Working", .working))
            }
        }

        guard let chat else { return nil }
        if chat.state == .running {
            return row(.working, Status("Running", .working))
        }
        if chat.state == .failed {
            return row(.waitingOnYou, Status("Failed", .failed), lead: firstLine(chat.error) ?? "Last turn failed", priority: WaitingPriority.failed)
        }
        if let pending = activeBranches.first(where: { isPushPending($0.pushState) }) {
            return row(.waitingOnYou, Status("Approve push", .waiting), lead: "Asks to push", timestamp: pending.updatedAt, priority: WaitingPriority.approval)
        }
        if activeBranches.contains(where: { $0.pushState == "failed" }) {
            return row(.waitingOnYou, Status("Push failed", .failed), priority: WaitingPriority.failed)
        }
        if let pr, pr.state == .open || pr.state == .draft {
            return row(.readyForReview, pr.status)
        }
        if chat.unread > 0 {
            let lead = chat.unread == 1 ? "1 new reply" : "\(chat.unread) new replies"
            return row(.waitingOnYou, Status("New reply", .waiting), lead: lead, priority: WaitingPriority.unread)
        }
        if let branch = activeBranches.first {
            return row(.readyForReview, Status(SpacesLogic.branchStatusLabel(for: branch), .review), timestamp: branch.updatedAt)
        }
        let merged = branches
            .filter { !$0.active && $0.prState == .merged }
            .max { a, b in
                let ta: Date = APIDate.parse(a.updatedAt) ?? .distantPast
                let tb: Date = APIDate.parse(b.updatedAt) ?? .distantPast
                return ta < tb
            }
        if let merged, withinDoneWindow(merged.updatedAt, now: now) {
            return Row(
                chatId: chatId,
                section: .done,
                title: title,
                personaId: personaId,
                personaName: personaName,
                running: running,
                status: Status("Merged", .done),
                meta: metaLine(
                    lead: nil,
                    branch: merged.branch,
                    prNumber: merged.prNumber,
                    pendingApprovals: 0,
                    filesChanged: 0,
                    fallback: fallback
                ),
                timestamp: merged.updatedAt
            )
        }
        return nil
    }

    /// Waiting on You order: what blocks work outright first, plain unread replies last.
    enum WaitingPriority {
        static let budgetPaused = 0
        static let approval = 1
        static let question = 2
        static let failed = 3
        static let attention = 4
        static let needsYou = 5
        static let unread = 6
    }

    private static let approvalKinds: Set<API.InboxItem.Kind> = [.approval, .connectorApproval, .secretApproval, .vmDepApproval]

    /// Needs-you items the board shows. Budget pauses come from the thread itself and memory
    /// proposals live in the Context panel, so neither is repeated here.
    private static func openAttention(_ inbox: [API.InboxItem]) -> [API.InboxItem] {
        inbox.filter { item in
            !item.resolved && !item.read && item.needsYou
                && item.kind != .budgetPaused && item.kind != .spaceMemoryProposal
        }
    }

    private static func attentionOrder(_ a: API.InboxItem, _ b: API.InboxItem) -> Bool {
        let pa = attentionStatus(a.kind).priority
        let pb = attentionStatus(b.kind).priority
        if pa != pb { return pa < pb }
        return newestFirst(a.createdAt, a.id, b.createdAt, b.id)
    }

    /// The status pill and Waiting on You priority for an inbox item's kind.
    public static func attentionStatus(_ kind: API.InboxItem.Kind) -> (status: Status, priority: Int) {
        if approvalKinds.contains(kind) { return (Status("Approval", .waiting), WaitingPriority.approval) }
        switch kind {
        case .question: return (Status("Question", .waiting), WaitingPriority.question)
        case .blocked: return (Status("Failed", .failed), WaitingPriority.failed)
        case .prCiFailed: return (Status("CI failed", .failed), WaitingPriority.failed)
        case .stalled: return (Status("Stalled", .waiting), WaitingPriority.attention)
        case .prReviewComments: return (Status("Comments", .waiting), WaitingPriority.attention)
        default:
            return (Status(NotificationLogic.kindLabels[kind.rawValue] ?? "Needs you", .waiting), WaitingPriority.attention)
        }
    }

    private static func isPushPending(_ pushState: String?) -> Bool {
        pushState == "staging" || pushState == "pending"
    }

    private struct PRInfo {
        let number: Int?
        let state: API.PullRequestState
        var status: Status {
            switch state {
            case .draft: Status("Draft PR", .review)
            case .merged: Status("Merged", .done)
            case .closed: Status("PR closed", .neutral)
            default: Status("PR open", .review)
            }
        }
    }

    /// The thread's own PR when it has one, else the newest active branch's.
    private static func prInfo(thread: API.SpaceCoordinatorThread?, branches: [API.ChatSpaceBranch]) -> PRInfo? {
        if let thread, let number = thread.prNumber, number > 0 {
            return PRInfo(number: number, state: API.PullRequestState(rawValue: thread.prState ?? "open"))
        }
        if let branch = branches.first(where: { $0.prState != nil || $0.prNumber != nil }) {
            return PRInfo(number: branch.prNumber, state: branch.prState ?? .open)
        }
        return nil
    }

    // MARK: - Formatting

    /// A row's meta line: what it's waiting on, then its PR (or branch), pending approvals and
    /// changed files. Falls back to the newest reply or brief when there's nothing else to say.
    public static func metaLine(
        lead: String?,
        branch: String?,
        prNumber: Int?,
        pendingApprovals: Int,
        filesChanged: Int,
        fallback: String?
    ) -> String {
        var parts: [String] = []
        if let lead = firstLine(lead) { parts.append(lead) }
        if let prNumber, prNumber > 0 {
            parts.append("PR #\(prNumber)")
        } else if let branch = firstLine(branch) {
            parts.append(branch)
        }
        if pendingApprovals > 0 {
            parts.append("\(pendingApprovals) approval\(pendingApprovals == 1 ? "" : "s") pending")
        }
        if filesChanged > 0 {
            parts.append("\(filesChanged) file\(filesChanged == 1 ? "" : "s") changed")
        }
        if parts.isEmpty, let fallback = firstLine(fallback) { parts.append(fallback) }
        return parts.joined(separator: " \u{00B7} ")
    }

    /// A conversation row's meta: its persona, then the start of the newest reply.
    public static func conversationMeta(_ chat: API.ChatSession, isCoordinator: Bool) -> String {
        let persona = isCoordinator ? "Coordinator" : (chat.persona?.name ?? "Assistant")
        return "\(persona) \u{00B7} \(firstLine(chat.preview) ?? "No replies yet")"
    }

    /// The header's one secondary line: description, repositories and default persona.
    public static func headerSubtitle(description: String, repoUrls: [String], personaName: String?) -> String {
        var parts: [String] = []
        if let desc = firstLine(description) { parts.append(desc) }
        if !repoUrls.isEmpty { parts.append(repoUrls.map(ChatCodeReviewLogic.repoName).joined(separator: ", ")) }
        parts.append(firstLine(personaName) ?? "Default persona")
        return parts.joined(separator: " \u{00B7} ")
    }

    /// Branches with an open or draft pull request.
    public static func openPRCount(_ branches: [API.ChatSpaceBranch]) -> Int {
        branches.filter { $0.active && ($0.prState == .open || $0.prState == .draft) }.count
    }

    public struct BudgetSummary: Equatable, Sendable {
        public let used: Int
        /// Sum of the active threads' caps; nil when any of them is uncapped.
        public let cap: Int?

        public var label: String { SpaceCoordinatorLogic.budgetLabel(used: used, cap: cap) }
        public var fraction: Double? { SpaceCoordinatorLogic.budgetFraction(used: used, cap: cap) }
    }

    /// Token spend across the Coordinator's unresolved threads, or nil when it has none.
    public static func budgetSummary(_ threads: [API.SpaceCoordinatorThread]) -> BudgetSummary? {
        let active = threads.filter { $0.coordinatorState != .resolved }
        guard !active.isEmpty else { return nil }
        let used = active.reduce(0) { $0 + max(0, $1.tokensUsed) }
        let caps = active.compactMap { $0.tokenBudgetCap.flatMap { $0 > 0 ? $0 : nil } }
        return BudgetSummary(used: used, cap: caps.count == active.count ? caps.reduce(0, +) : nil)
    }

    // MARK: - Find

    public enum FindTarget: Equatable, Sendable {
        case row(Section, chatId: String)
        case attention(String)
        case task(String)
        case conversation(index: Int, chatId: String)
    }

    /// Find-bar entries in on-screen order, so a match index maps back to what to reveal.
    public static func findEntries(_ board: Board) -> [(target: FindTarget, text: String)] {
        var entries: [(target: FindTarget, text: String)] = []
        for item in board.unlinkedAttention {
            entries.append((FindTarget.attention(item.id), findText(item)))
        }
        for section in [Section.waitingOnYou, .working, .readyForReview] {
            for row in board.rows(in: section) {
                entries.append((FindTarget.row(section, chatId: row.chatId), findText(row)))
            }
        }
        for task in board.backlog {
            entries.append((FindTarget.task(task.id), task.title))
        }
        for (index, chat) in board.conversations.enumerated() {
            entries.append((FindTarget.conversation(index: index, chatId: chat.id), findText(chat)))
        }
        for row in board.doneThisWeek {
            entries.append((FindTarget.row(.done, chatId: row.chatId), findText(row)))
        }
        for task in board.doneTasks {
            entries.append((FindTarget.task(task.id), task.title))
        }
        return entries
    }

    /// The text the find bar matches for a board row, a conversation and an inbox item.
    public static func findText(_ row: Row) -> String { "\(row.title) \(row.meta) \(row.personaName)" }
    public static func findText(_ chat: API.ChatSession) -> String {
        [chat.title, chat.preview ?? "", chat.persona?.name ?? ""].joined(separator: " ")
    }
    public static func findText(_ item: API.InboxItem) -> String { "\(item.title) \(item.summary)" }

    // MARK: - Helpers

    private static func displayTitle(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Untitled chat" : trimmed
    }

    /// The first non-empty line, trimmed; nil for blank text.
    static func firstLine(_ text: String?) -> String? {
        guard let text else { return nil }
        for line in text.split(whereSeparator: \.isNewline) {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if !trimmed.isEmpty { return trimmed }
        }
        return nil
    }

    private static func withinDoneWindow(_ iso: String, now: Date) -> Bool {
        guard let date = APIDate.parse(iso) else { return false }
        return now.timeIntervalSince(date) <= doneWindow
    }

    private static func newestFirst(_ aTime: String, _ aId: String, _ bTime: String, _ bId: String) -> Bool {
        let ta = APIDate.parse(aTime) ?? .distantPast
        let tb = APIDate.parse(bTime) ?? .distantPast
        if ta != tb { return ta > tb }
        return aId < bId
    }

    private static func rowNewestFirst(_ a: Row, _ b: Row) -> Bool {
        newestFirst(a.timestamp, a.chatId, b.timestamp, b.chatId)
    }
}
