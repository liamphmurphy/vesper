import Foundation
import VesperClient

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
        let sortedCalendars = shNavCalendarCountNamed(names: activeEvents.map(\.calendarName), fallback: "Calendar")

        var scheduleItems: [NavItem] = [
            NavItem(
                id: allCalendarsItemId,
                title: "All Calendars",
                icon: "calendar",
                trailing: activeEvents.isEmpty ? nil : "\(activeEvents.count)"
            ),
        ]
        for entry in sortedCalendars {
            scheduleItems.append(
                NavItem(
                    id: "\(calendarPrefix)\(entry.name)",
                    title: entry.name,
                    icon: "calendar",
                    trailing: entry.count > 0 ? "\(entry.count)" : nil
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

        let sortedReminderLists = shNavCalendarCountNamed(
            names: (showCompletedReminders ? reminders : openReminders).map(\.listName),
            fallback: "Reminders"
        )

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
            for entry in sortedReminderLists {
                reminderItems.append(
                    NavItem(
                        id: "\(reminderListPrefix)\(entry.name)",
                        title: entry.name,
                        icon: "list",
                        trailing: entry.count > 0 ? "\(entry.count)" : nil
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

        let selectedId: String? = shNavCalendarSelectedId(
            selectedCalendarName: selectedCalendarName,
            selectedReminderList: selectedReminderList
        )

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
        guard let raw = shNavCalendarRouteCommand(cmd: command.shNavInput) else { return nil }
        switch raw {
        case .syncApple: return .syncApple
        case .newEvent: return .newEvent
        case .newReminder: return .newReminder
        case .openSources: return .openSources
        case .setRange(let range): return AgendaRange(rawValue: range).map(Action.setRange)
        case .shiftAnchor(let delta): return .shiftAnchor(Int(delta))
        case .jumpToday: return .jumpToday
        case .setFocus(let preset): return FocusPreset(rawValue: preset).map(Action.setFocus)
        case .search(let value): return .search(value)
        case .selectCalendar(let name): return .selectCalendar(name)
        case .toggleFreeSlots: return .toggleFreeSlots
        case .focusProposals: return .focusProposals
        case .selectReminderList(let name): return .selectReminderList(name)
        case .toggleCompletedReminders: return .toggleCompletedReminders
        }
    }
}
