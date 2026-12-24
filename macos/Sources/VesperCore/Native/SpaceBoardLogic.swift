import Foundation
import VesperClient

/// Pure logic for the Space hub's work board (`/spaces/:id`).
/// Backed by Rust core (`shell/workspace/space_board.rs`).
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

    public typealias Row = ShWsSpaceBoardRow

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

        public var doneCount: Int { doneThisWeek.count + doneTasks.count }

        public func rows(in section: Section) -> [Row] {
            switch section {
            case .waitingOnYou: waitingOnYou
            case .working: working
            case .readyForReview: readyForReview
            case .done: doneThisWeek
            }
        }
    }

    // MARK: - Build

    /// Folds a space's chats, Coordinator threads, inbox, branches and tasks into the board.
    public static func build(
        chats: [API.ChatSession],
        threads: [API.SpaceCoordinatorThread],
        branches: [API.ChatSpaceBranch],
        inbox: [API.InboxItem],
        tasks: [API.ChatSpaceTask],
        coordinatorChatId: String?,
        now: Date = Date()
    ) -> Board {
        let chatsById = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let tasksById = Dictionary(tasks.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let inboxById = Dictionary(inbox.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })

        let built = shWsSpaceBoardBuild(
            chats: chats.map {
                ShWsSpaceBoardChatInput(
                    id: $0.id,
                    title: $0.title,
                    state: $0.state.rawValue,
                    unread: Int64($0.unread),
                    personaId: $0.persona?.id,
                    personaName: $0.persona?.name,
                    preview: $0.preview,
                    error: $0.error,
                    workBranches: $0.workBranches ?? [],
                    lastMessageAt: $0.lastMessageAt,
                    updatedAt: $0.updatedAt,
                    createdAt: $0.createdAt
                )
            },
            threads: threads.map(projectThread),
            branches: branches.map(projectBranch),
            inbox: inbox.map {
                ShWsSpaceBoardInboxInput(
                    id: $0.id,
                    kind: $0.kind.rawValue,
                    chatId: $0.chatId,
                    title: $0.title,
                    summary: $0.summary,
                    createdAt: $0.createdAt,
                    needsYou: $0.needsYou,
                    read: $0.read,
                    resolved: $0.resolved
                )
            },
            tasks: tasks.map {
                ShWsSpaceBoardTaskInput(
                    id: $0.id,
                    done: $0.done,
                    position: Int64($0.position),
                    updatedAt: $0.updatedAt
                )
            },
            coordinatorChatId: coordinatorChatId,
            nowEpoch: now.timeIntervalSince1970
        )

        var board = Board()
        board.waitingOnYou = built.waitingOnYou
        board.working = built.working
        board.readyForReview = built.readyForReview
        board.doneThisWeek = built.doneThisWeek
        board.backlog = built.backlogTaskIds.compactMap { tasksById[$0] }
        board.doneTasks = built.doneTaskIds.compactMap { tasksById[$0] }
        board.conversations = built.conversationChatIds.compactMap { chatsById[$0] }
        board.unlinkedAttention = built.unlinkedAttentionIds.compactMap { inboxById[$0] }
        return board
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
        shWsSpaceBoardMetaLine(
            lead: lead,
            branch: branch,
            prNumber: prNumber.map(Int64.init),
            pendingApprovals: Int64(pendingApprovals),
            filesChanged: Int64(filesChanged),
            fallback: fallback
        )
    }

    private static func projectThread(_ t: API.SpaceCoordinatorThread) -> ShWsSpaceBoardThreadInput {
        ShWsSpaceBoardThreadInput(
            chatId: t.chatId,
            title: t.title,
            personaId: t.personaId,
            personaName: t.personaName,
            chatState: t.chatState.rawValue,
            coordinatorState: t.coordinatorState.rawValue,
            branches: t.branches ?? [],
            prNumber: t.prNumber.map(Int64.init),
            prState: t.prState,
            digestSummary: t.digest?.summary,
            resolutionNote: t.resolutionNote,
            brief: t.brief,
            filesChangedCount: Int64(t.digest?.filesChanged?.count ?? 0),
            pendingApprovals: Int64(t.pendingApprovals),
            budgetPausedReason: t.budgetPausedReason?.rawValue,
            tokensUsed: Int64(t.tokensUsed),
            tokenBudgetCap: t.tokenBudgetCap.map(Int64.init),
            updatedAt: t.updatedAt
        )
    }

    private static func projectBranch(_ b: API.ChatSpaceBranch) -> ShWsSpaceBoardBranchInput {
        ShWsSpaceBoardBranchInput(
            chatId: b.chatId,
            branch: b.branch,
            active: b.active,
            prNumber: b.prNumber.map(Int64.init),
            prState: b.prState?.rawValue,
            pushState: b.pushState,
            hasPrUrl: b.prUrl != nil,
            live: b.live,
            dirty: b.dirty,
            updatedAt: b.updatedAt
        )
    }

    // MARK: - Find

    /// The text the find bar matches for a board row, a conversation and an inbox item.
    public static func findText(_ row: Row) -> String { "\(row.title) \(row.meta) \(row.personaName)" }
    public static func findText(_ chat: API.ChatSession) -> String {
        [chat.title, chat.preview ?? "", chat.persona?.name ?? ""].joined(separator: " ")
    }
    public static func findText(_ item: API.InboxItem) -> String { "\(item.title) \(item.summary)" }
}

extension ShWsSpaceBoardRow: Identifiable {
    public var id: String { chatId }

    public var status: SpaceBoardLogic.Status {
        SpaceBoardLogic.Status(statusLabel, SpaceBoardLogic.Tone(rawValue: statusTone) ?? .neutral)
    }

    public var action: SpaceBoardLogic.Action {
        .forSection(SpaceBoardLogic.Section(rawValue: section) ?? .working)
    }

    public init(
        chatId: String,
        section: SpaceBoardLogic.Section,
        title: String,
        personaId: String?,
        personaName: String,
        running: Bool,
        status: SpaceBoardLogic.Status,
        meta: String,
        timestamp: String,
        budgetPaused: Bool = false,
        priority: Int = 0
    ) {
        self.init(
            chatId: chatId,
            section: section.rawValue,
            title: title,
            personaId: personaId,
            personaName: personaName,
            running: running,
            statusLabel: status.label,
            statusTone: status.tone.rawValue,
            meta: meta,
            timestamp: timestamp,
            budgetPaused: budgetPaused,
            priority: Int64(priority)
        )
    }
}

extension ShWsSpaceBoardBudgetSummary {
    public var label: String { SpaceCoordinatorLogic.budgetLabel(used: Int(used), cap: cap.map(Int.init)) }
    public var fraction: Double? { SpaceCoordinatorLogic.budgetFraction(used: Int(used), cap: cap.map(Int.init)) }
}
