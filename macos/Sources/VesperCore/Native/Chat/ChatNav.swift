import Foundation
import VesperClient

/// Chat list sidebar `NavModel` builder and command mapper. Filtering, day grouping, the
/// scheduled-chat section and row/menu construction live in Rust (`shNavChatModel`); this
/// adapter precomputes the locale-bound strings (relative times, cadence) and maps the result.
public enum ChatNav {
    public static let id = "chats"
    public static let newChatAction = "new-chat"
    public static let newSpaceAction = "new-space"
    public static let newScheduledAction = "new-scheduled"
    public static let scheduledSectionId = "chats-scheduled"
    public static let allSchedulesItemId = "all-schedules"
    public static let personaPicker = "persona"
    public static let viewAction = "chats-view"
    public static let viewActive = "view-active"
    public static let viewArchived = "view-archived"
    public static let viewAllSchedules = "view-all-schedules"
    public static let searchId = "chat-search"
    public static let spaceFilter = "chat-space"
    public static let personaFilter = "chat-persona"
    public static let startWithPrefix = "start-with:"
    public static let hitPrefix = "hit:"
    public static let spacePrefix = "space:"

    public enum MenuAction {
        public static let openInNewTab = "open-new-tab"
        public static let rename = "rename"
        public static let pin = "pin"
        public static let unpin = "unpin"
        public static let archive = "archive"
        public static let restore = "restore"
        public static let delete = "delete"
        public static let runScheduledNow = "run-scheduled-now"
        public static let toggleScheduledEnabled = "toggle-scheduled-enabled"
        public static let editSchedule = "edit-schedule"
    }

    public typealias ViewMode = ShNavChatViewMode

    public enum RowMark: String, Sendable, Equatable, Hashable {
        case running
        case unread
    }

    public struct ChatRow: Sendable, Equatable {
        public var id: String
        public var title: String
        public var state: String
        public var unread: Int
        public var pinned: Bool
        public var temporary: Bool
        public var archived: Bool
        public var lastMessageAt: String?
        public var createdAt: String
        public var spaceId: String?
        public var spaceName: String?
        public var personaId: String?
        public var personaName: String?
        public var personaColor: String?
        public var personaAvatarUrl: String?
        public var participantNames: [String]
        public var scheduledTask: API.ChatScheduledTaskSummary?
        public var runsOnHost: Bool

        public init(
            id: String,
            title: String,
            state: String = "idle",
            unread: Int = 0,
            pinned: Bool = false,
            temporary: Bool = false,
            archived: Bool = false,
            lastMessageAt: String? = nil,
            createdAt: String,
            spaceId: String? = nil,
            spaceName: String? = nil,
            personaId: String? = nil,
            personaName: String? = nil,
            personaColor: String? = nil,
            personaAvatarUrl: String? = nil,
            participantNames: [String] = [],
            scheduledTask: API.ChatScheduledTaskSummary? = nil,
            runsOnHost: Bool = false
        ) {
            self.runsOnHost = runsOnHost
            self.id = id
            self.title = title
            self.state = state
            self.unread = unread
            self.pinned = pinned
            self.temporary = temporary
            self.archived = archived
            self.lastMessageAt = lastMessageAt
            self.createdAt = createdAt
            self.spaceId = spaceId
            self.spaceName = spaceName
            self.personaId = personaId
            self.personaName = personaName
            self.personaColor = personaColor
            self.personaAvatarUrl = personaAvatarUrl
            self.participantNames = participantNames
            self.scheduledTask = scheduledTask
        }

        public init(_ session: API.ChatSession, pinned: Bool = false) {
            self.init(
                id: session.id,
                title: session.title,
                state: session.state.rawValue,
                unread: session.unread,
                pinned: pinned,
                temporary: session.temporary ?? false,
                archived: session.archived,
                lastMessageAt: session.lastMessageAt,
                createdAt: session.createdAt,
                spaceId: session.space?.id,
                spaceName: session.space?.name,
                personaId: session.persona?.id,
                personaName: session.persona?.name,
                personaColor: session.persona?.color,
                personaAvatarUrl: session.persona?.avatarUrl,
                participantNames: (session.participants ?? []).map(\.name),
                scheduledTask: session.scheduledTask,
                runsOnHost: session.executionBackend.map { $0 != .microvm } == true
            )
        }
    }


    public typealias SearchHit = ShNavChatSearchHit
    public typealias SearchState = ShNavChatSearchState
    public typealias Action = ShNavChatAction

    public struct Input: Sendable {
        public var chats: [ChatRow] = []
        /// Persistent recurring scheduled chats (across all spaces/personas), merged and deduped into the `Scheduled` section.
        public var scheduledChats: [ChatRow] = []
        /// Total enabled scheduled tasks (including workflows/custom apps), shown on the `All Schedules` footer item.
        public var activeScheduledTaskCount: Int = 0
        public var activeGoalChatIds: Set<String> = []
        public var viewedChatId: String?
        public var selectedSpaceId: String = ""
        public var selectedPersonaId: String = ""
        public var view: ViewMode = .active
        public var query: String = ""
        public var searchState: SearchState?
        public var filteredToPersona: (id: String, name: String)?
        public var error: String?
        public var newChatDisabled: Bool = false
        public var now: Date = Date()
        public var calendar: Calendar = .current

        public init() {}
    }

    // MARK: - Helpers

    /// Running wins over unread; the currently open chat never shows an unread dot.
    public static func rowMark(state: String, unread: Int, isOpen: Bool) -> RowMark? {
        shNavChatRowMark(state: state, unread: Int64(unread), isOpen: isOpen).flatMap(RowMark.init(rawValue:))
    }

    public static func avatar(name: String, color: String?, imageUrl: String?, origin: URL?) -> Avatar {
        let literal = shNavChatAvatarColor(color: color)
        let resolvedImage = imageUrl.flatMap { raw -> String? in
            guard !raw.isEmpty else { return nil }
            return URL(string: raw, relativeTo: origin)?.absoluteURL.absoluteString
        }
        return Avatar(initials: shNavChatInitials(name: name), color: literal, imageUrl: resolvedImage)
    }

    /// Rust row with the strings that need the person's calendar and locale filled in.
    private static func rustRow(_ chat: ChatRow, now: Date, calendar: Calendar, goalChatIds: Set<String>) -> ShNavChatRow {
        let schedule = chat.scheduledTask.map { task -> ShNavChatSchedule in
            let running = task.lastRunState == .running
            return ShNavChatSchedule(
                enabled: task.enabled,
                isPersistentThread: task.isPersistentThread ?? false,
                lastRunState: task.lastRunState?.rawValue,
                lastRunError: task.lastRunError,
                lastRunAgo: task.lastRunAt.map { APIDate.shortAgo($0, now: now, calendar: calendar) },
                lastRunDuration: running
                    ? task.lastRunAt.flatMap { ScheduledLogic.runDurationLabel(startedAt: $0, finishedAt: nil, now: now) }
                    : nil,
                cadence: ScheduledLogic.compactCadence(task)
            )
        }
        return ShNavChatRow(
            id: chat.id,
            title: chat.title,
            state: chat.state,
            unread: Int64(chat.unread),
            pinned: chat.pinned,
            temporary: chat.temporary,
            lastMessageAt: chat.lastMessageAt,
            createdAt: chat.createdAt,
            ago: APIDate.shortAgo(chat.lastMessageAt ?? chat.createdAt, now: now, calendar: calendar),
            spaceId: chat.spaceId,
            spaceName: chat.spaceName,
            personaId: chat.personaId,
            personaName: chat.personaName,
            participantNames: chat.participantNames,
            schedule: schedule,
            runsOnHost: chat.runsOnHost,
            hasActiveGoal: goalChatIds.contains(chat.id)
        )
    }

    private static func menuItems(_ items: [ShNavChatMenuItem]) -> [MenuItem] {
        items.map {
            if $0.separator { return MenuItem(id: $0.id, separator: true) }
            return MenuItem(id: $0.id, label: $0.label, icon: $0.icon, destructive: $0.destructive ? true : nil, checked: $0.checked)
        }
    }

    private static func badge(_ b: ShNavChatBadge) -> NavBadge {
        NavBadge(text: b.text, tone: b.tone.flatMap(Tone.init(rawValue:)))
    }

    // MARK: - NavModel Builder

    public static func model(_ input: Input) -> NavModel {
        let built = shNavChatModel(input: ShNavChatInput(
            chats: input.chats.map {
                rustRow($0, now: input.now, calendar: input.calendar, goalChatIds: input.activeGoalChatIds)
            },
            scheduledChats: input.scheduledChats.map { rustRow($0, now: input.now, calendar: input.calendar, goalChatIds: []) },
            activeScheduledTaskCount: Int64(input.activeScheduledTaskCount),
            viewedChatId: input.viewedChatId,
            selectedSpaceId: input.selectedSpaceId,
            selectedPersonaId: input.selectedPersonaId,
            view: input.view,
            query: input.query,
            searchState: input.searchState,
            filteredToPersonaId: input.filteredToPersona?.id,
            filteredToPersonaName: input.filteredToPersona?.name,
            error: input.error,
            newChatDisabled: input.newChatDisabled,
            startTodayEpoch: dayStart(input, daysBack: 0),
            startYesterdayEpoch: dayStart(input, daysBack: 1),
            start7DaysEpoch: dayStart(input, daysBack: 7)
        ))

        let sections = built.sections.map { sec in
            NavSection(
                id: sec.id,
                title: sec.title,
                items: sec.items.map { item in
                    NavItem(
                        id: item.id,
                        title: item.title,
                        subtitle: item.subtitle,
                        icon: item.icon,
                        avatar: nil,
                        badge: item.badge.map(badge),
                        status: item.status.flatMap(Tone.init(rawValue:)),
                        trailing: item.trailing,
                        href: item.href,
                        contextMenu: item.contextMenu.isEmpty ? nil : menuItems(item.contextMenu),
                        hostExecution: item.hostExecution ? true : nil
                    )
                },
                actions: sec.actions.isEmpty ? nil : sec.actions.map {
                    NavAction(id: $0.id, label: $0.label, icon: $0.icon, showsLabel: $0.showsLabel ? true : nil)
                },
                collapsible: sec.collapsible ? true : nil,
                badge: sec.badge.map(badge),
                emptyText: sec.emptyText
            )
        }

        return NavModel(
            id: built.id,
            title: built.title,
            actions: [NavAction(id: built.viewActionId, label: "View", icon: "folder", menu: menuItems(built.viewMenu))],
            picker: nil,
            filters: nil,
            search: NavSearch(id: built.searchId, placeholder: built.searchPlaceholder, value: built.searchValue),
            sections: sections,
            selectedId: built.selectedId
        )
    }

    /// Start of the local day `daysBack` days before `input.now`, as epoch seconds (DST-safe via the calendar).
    private static func dayStart(_ input: Input, daysBack: Int) -> Double {
        let today = input.calendar.startOfDay(for: input.now)
        guard daysBack > 0 else { return today.timeIntervalSince1970 }
        let day = input.calendar.date(byAdding: .day, value: -daysBack, to: today)
            ?? today.addingTimeInterval(-Double(daysBack) * 86_400)
        return day.timeIntervalSince1970
    }

    // MARK: - Command Mapper

    public static func action(for command: NativeCommand) -> Action? {
        shNavChatRouteCommand(cmd: command.shNavInput)
    }
}

extension ShNavChatSearchHit {
    public init(_ hit: API.ChatSearchHit) {
        self.init(
            messageId: hit.messageId, chatId: hit.chatId, chatTitle: hit.chatTitle,
            role: hit.role.rawValue, archived: hit.archived, personaName: hit.personaName, snippet: hit.snippet
        )
    }
}
