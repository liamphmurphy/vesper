import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for Apple Calendar, Reminders & Focus (`/calendar`).
public enum CalendarNav: Sendable {
    public static let navId = "calendar"
    public static let searchId = "calendar.search"
    public static let rangePickerId = "calendar.range"
    public static let focusFilterId = "calendar.focus"

    public static let syncActionId = "calendar.sync"
    public static let newMenuActionId = "calendar.new"
    public static let newEventMenuId = "calendar.new_event"
    public static let newReminderMenuId = "calendar.new_reminder"
    public static let sourcesActionId = "calendar.sources"
    public static let prevRangeActionId = "calendar.prev"
    public static let todayActionId = "calendar.today"
    public static let nextRangeActionId = "calendar.next"
    public static let toggleCompletedActionId = "calendar.toggle_completed"

    public static let allCalendarsItemId = "cal:all"
    public static let calendarPrefix = "cal:"
    public static let freeSlotsItemId = "view:free_slots"
    public static let proposalsItemId = "view:proposals"
    public static let allRemindersItemId = "rem:all"
    public static let reminderListPrefix = "rem:list:"
    public static let appleSourceItemId = "src:apple"
    public static let sourcePrefix = "src:"

    public enum AgendaRange: String, CaseIterable, Sendable, Equatable, Hashable {
        case day
        case week

        public var label: String {
            switch self {
            case .day: return "Day"
            case .week: return "Week"
            }
        }
    }

    public enum FocusPreset: String, CaseIterable, Sendable, Equatable, Hashable {
        case off = ""
        case deepWork = "Deep Work"
        case dnd = "Do Not Disturb"
        case personal = "Personal"
        case travel = "Travel"

        public var label: String {
            rawValue.isEmpty ? "Off" : rawValue
        }
    }

    public enum Action: Sendable, Equatable {
        case syncApple
        case newEvent
        case newReminder
        case openSources
        case setRange(AgendaRange)
        case shiftAnchor(Int)
        case jumpToday
        case setFocus(FocusPreset)
        case search(String)
        case selectCalendar(String?)
        case toggleFreeSlots
        case focusProposals
        case selectReminderList(String?)
        case toggleCompletedReminders
    }

    public static func navModel(
        range: AgendaRange,
        dateWindowLabel: String,
        focusState: CalendarFocusState,
        search: String,
        events: [CalendarEvent],
        reminders: [CalendarReminder],
        sources: [CalendarSource],
        pendingProposalsCount: Int,
        selectedCalendarName: String?,
        selectedReminderList: String?,
        showCompletedReminders: Bool,
        showingFreeSlots: Bool,
        appleAuthSummary: String,
        appleConnected: Bool,
        isSyncing: Bool = false,
        now: Date = Date()
    ) -> NavModel {
        let activeEvents = events.filter { $0.status.lowercased() != "cancelled" }
        var calendarCounts: [String: Int] = [:]
        for ev in activeEvents {
            let name = ev.calendarName.trimmingCharacters(in: .whitespacesAndNewlines)
            let key = name.isEmpty ? "Calendar" : name
            calendarCounts[key, default: 0] += 1
        }
        let sortedCalendars = calendarCounts.keys.sorted {
            $0.localizedCaseInsensitiveCompare($1) == .orderedAscending
        }

        var scheduleItems: [NavItem] = [
            NavItem(
                id: allCalendarsItemId,
                title: "All Calendars",
                icon: "calendar",
                trailing: activeEvents.isEmpty ? nil : "\(activeEvents.count)"
            ),
        ]
        for calName in sortedCalendars {
            let count = calendarCounts[calName] ?? 0
            scheduleItems.append(
                NavItem(
                    id: "\(calendarPrefix)\(calName)",
                    title: calName,
                    icon: "calendar",
                    trailing: count > 0 ? "\(count)" : nil
                )
            )
        }
        scheduleItems.append(
            NavItem(
                id: freeSlotsItemId,
                title: "Find Free Slots",
                icon: "clock",
                badge: showingFreeSlots ? NavBadge(text: "On", tone: .accent) : nil
            )
        )
        if pendingProposalsCount > 0 {
            scheduleItems.append(
                NavItem(
                    id: proposalsItemId,
                    title: "Pending Proposals",
                    icon: "sparkles",
                    badge: NavBadge(text: "\(pendingProposalsCount)", tone: .human)
                )
            )
        }

        let openReminders = reminders.filter { !$0.completed }
        let partitioned = CalendarLogic.partitionReminders(openReminders, now: now)
        let overdueCount = partitioned.overdue.count

        var reminderListCounts: [String: Int] = [:]
        for rem in (showCompletedReminders ? reminders : openReminders) {
            let name = rem.listName.trimmingCharacters(in: .whitespacesAndNewlines)
            let key = name.isEmpty ? "Reminders" : name
            reminderListCounts[key, default: 0] += 1
        }
        let sortedReminderLists = reminderListCounts.keys.sorted {
            $0.localizedCaseInsensitiveCompare($1) == .orderedAscending
        }

        var reminderItems: [NavItem] = [
            NavItem(
                id: allRemindersItemId,
                title: showCompletedReminders ? "All Reminders" : "Open Reminders",
                icon: "checklist",
                badge: overdueCount > 0 ? NavBadge(text: "\(overdueCount)", tone: .danger) : nil,
                trailing: "\(openReminders.count)"
            ),
        ]
        if sortedReminderLists.count > 1 {
            for listName in sortedReminderLists {
                let count = reminderListCounts[listName] ?? 0
                reminderItems.append(
                    NavItem(
                        id: "\(reminderListPrefix)\(listName)",
                        title: listName,
                        icon: "list",
                        trailing: count > 0 ? "\(count)" : nil
                    )
                )
            }
        }

        var sourceItems: [NavItem] = [
            NavItem(
                id: appleSourceItemId,
                title: "Apple Calendar & Reminders",
                subtitle: appleAuthSummary,
                icon: "sync",
                status: appleConnected ? .done : .neutral
            ),
        ]
        for src in sources where src.kind != "eventkit" {
            sourceItems.append(
                NavItem(
                    id: "\(sourcePrefix)\(src.id)",
                    title: src.name.isEmpty ? "CalDAV" : src.name,
                    subtitle: src.lastError.isEmpty ? "CalDAV" : src.lastError,
                    icon: "server",
                    status: !src.lastError.isEmpty ? .danger : (src.enabled ? .done : .neutral)
                )
            )
        }

        let currentFocusRaw = focusState.active ? focusState.mode : ""
        let focusOptions: [NavFilterOption] = FocusPreset.allCases.map { preset in
            NavFilterOption(
                value: preset.rawValue,
                label: preset.label,
                checked: currentFocusRaw.caseInsensitiveCompare(preset.rawValue) == .orderedSame
            )
        }

        let selectedId: String? = {
            if let cal = selectedCalendarName, !cal.isEmpty {
                return "\(calendarPrefix)\(cal)"
            }
            if let list = selectedReminderList, !list.isEmpty {
                return "\(reminderListPrefix)\(list)"
            }
            return allCalendarsItemId
        }()

        let newMenu: [MenuItem] = [
            MenuItem(id: newEventMenuId, label: "New Event", icon: "calendar"),
            MenuItem(id: newReminderMenuId, label: "New Reminder", icon: "checklist"),
            MenuItem(id: "sep-1", separator: true),
            MenuItem(id: sourcesActionId, label: "Manage Sources\u{2026}", icon: "server"),
        ]

        return NavModel(
            id: navId,
            title: "Calendar",
            actions: [
                NavAction(
                    id: syncActionId,
                    label: isSyncing ? "Syncing Apple Calendar\u{2026}" : "Sync Apple Calendar",
                    icon: "sync",
                    disabled: isSyncing
                ),
                NavAction(id: newMenuActionId, label: "New", icon: "plus", accent: true, menu: newMenu),
            ],
            picker: NavPicker(
                id: rangePickerId,
                value: range.rawValue,
                options: AgendaRange.allCases.map { NavPickerOption(value: $0.rawValue, label: $0.label) }
            ),
            filters: [
                NavFilterMenu(
                    id: focusFilterId,
                    label: "Focus",
                    icon: "moon",
                    options: focusOptions,
                    multiple: false
                ),
            ],
            search: NavSearch(id: searchId, placeholder: "Filter events & reminders\u{2026}", value: search),
            sections: [
                NavSection(
                    id: "schedule",
                    title: dateWindowLabel.isEmpty ? "Schedule" : dateWindowLabel,
                    items: scheduleItems,
                    actions: [
                        NavAction(id: prevRangeActionId, label: "Previous", icon: "chevl"),
                        NavAction(id: todayActionId, label: "Today", icon: "calendar"),
                        NavAction(id: nextRangeActionId, label: "Next", icon: "chevr"),
                    ]
                ),
                NavSection(
                    id: "reminders",
                    title: "Reminders",
                    items: reminderItems,
                    actions: [
                        NavAction(
                            id: toggleCompletedActionId,
                            label: showCompletedReminders ? "Hide Completed" : "Show Completed",
                            icon: "check",
                            accent: showCompletedReminders
                        ),
                        NavAction(id: newReminderMenuId, label: "New Reminder", icon: "plus"),
                    ]
                ),
                NavSection(
                    id: "sources",
                    title: "Sources",
                    items: sourceItems,
                    actions: [NavAction(id: sourcesActionId, label: "Manage Sources", icon: "gear")],
                    collapsible: true
                ),
            ],
            selectedId: selectedId
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, syncActionId, _, _):
            return .syncApple
        case .navAction(navId, newMenuActionId, _, let menuId):
            switch menuId {
            case newEventMenuId: return .newEvent
            case newReminderMenuId: return .newReminder
            case sourcesActionId: return .openSources
            default: return .newEvent
            }
        case .navAction(navId, newEventMenuId, _, _):
            return .newEvent
        case .navAction(navId, newReminderMenuId, _, _):
            return .newReminder
        case .navAction(navId, sourcesActionId, _, _):
            return .openSources
        case .navAction(navId, prevRangeActionId, _, _):
            return .shiftAnchor(-1)
        case .navAction(navId, todayActionId, _, _):
            return .jumpToday
        case .navAction(navId, nextRangeActionId, _, _):
            return .shiftAnchor(1)
        case .navAction(navId, toggleCompletedActionId, _, _):
            return .toggleCompletedReminders
        case .navPicker(navId, rangePickerId, let value):
            return AgendaRange(rawValue: value).map(Action.setRange)
        case .navFilter(navId, focusFilterId, let value, _):
            return FocusPreset(rawValue: value).map(Action.setFocus)
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, _):
            if itemId == allCalendarsItemId {
                return .selectCalendar(nil)
            }
            if itemId == freeSlotsItemId {
                return .toggleFreeSlots
            }
            if itemId == proposalsItemId {
                return .focusProposals
            }
            if itemId == allRemindersItemId {
                return .selectReminderList(nil)
            }
            if itemId.hasPrefix(reminderListPrefix) {
                return .selectReminderList(String(itemId.dropFirst(reminderListPrefix.count)))
            }
            if itemId == appleSourceItemId {
                return .syncApple
            }
            if itemId.hasPrefix(sourcePrefix) {
                return .openSources
            }
            if itemId.hasPrefix(calendarPrefix) {
                return .selectCalendar(String(itemId.dropFirst(calendarPrefix.count)))
            }
            return nil
        default:
            return nil
        }
    }
}
