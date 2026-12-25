import Foundation
import VesperClient

/// Pure domain logic for Scheduled tasks: filtering, human-readable schedule & cron descriptions,
/// form draft & validation, and `NavModel` builder. Backed by Rust core (`shell/workspace/scheduled.rs`).
public enum ScheduledLogic {
    // MARK: - Filter & Counts

    public enum Filter: String, Sendable, CaseIterable, Equatable {
        case all
        case active
        case paused

        public var label: String {
            switch self {
            case .all: "All"
            case .active: "Active"
            case .paused: "Paused"
            }
        }
    }

    public typealias Counts = ShWsScheduledCounts

    private static func taskMeta(_ tasks: [API.ScheduledTask]) -> [ShWsScheduledTaskMetaInput] {
        tasks.map {
            ShWsScheduledTaskMetaInput(
                id: $0.id,
                enabled: $0.enabled,
                latestRunState: $0.runs.first?.state.rawValue
            )
        }
    }

    public static func counts(_ tasks: [API.ScheduledTask]) -> Counts {
        shWsScheduledCounts(tasks: taskMeta(tasks))
    }

    public static func filter(_ tasks: [API.ScheduledTask], by filter: Filter) -> [API.ScheduledTask] {
        let byId = Dictionary(tasks.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return shWsScheduledFilterIds(tasks: taskMeta(tasks), filter: filter.rawValue).compactMap { byId[$0] }
    }

    // MARK: - Formatting & Schedule Descriptions

    public static func ordinal(_ n: Int) -> String {
        shWsScheduledOrdinal(n: Int64(n))
    }

    public static func describeSchedule(
        frequency: API.ScheduledTask.Frequency,
        weekdays: [Int],
        monthDay: Int,
        atTime: String,
        cron: String
    ) -> String {
        shWsScheduledDescribeSchedule(
            frequency: frequency.rawValue,
            weekdays: weekdays.map(Int64.init),
            monthDay: Int64(monthDay),
            atTime: atTime,
            cron: cron
        )
    }

    public static func describeSchedule(_ task: API.ScheduledTask) -> String {
        describeSchedule(
            frequency: task.frequency,
            weekdays: task.weekdays,
            monthDay: task.monthDay,
            atTime: task.atTime,
            cron: task.cron
        )
    }

    /// Compact cadence label for sidebar rows, header pills, and inspector facts (e.g. "Daily 8:00 AM", "Weekdays 9:00 AM").
    public static func compactCadence(
        frequency: String,
        weekdays: [Int],
        monthDay: Int,
        atTime: String,
        cron: String
    ) -> String {
        shWsScheduledCompactCadence(
            frequency: frequency,
            weekdays: weekdays.map(Int64.init),
            monthDay: Int64(monthDay),
            atTime: atTime,
            cron: cron
        )
    }

    public static func compactCadence(_ task: API.ScheduledTask) -> String {
        compactCadence(
            frequency: task.frequency.rawValue,
            weekdays: task.weekdays,
            monthDay: task.monthDay,
            atTime: task.atTime,
            cron: task.cron
        )
    }

    public static func compactCadence(_ summary: API.ChatScheduledTaskSummary) -> String {
        compactCadence(
            frequency: summary.frequency.rawValue,
            weekdays: summary.weekdays,
            monthDay: summary.monthDay,
            atTime: summary.atTime,
            cron: summary.cron
        )
    }

    /// Compact duration between `startedAt` and `finishedAt` (or `now` if running), e.g. "38s", "2m 14s".
    public static func runDurationLabel(startedAt: String, finishedAt: String?, now: Date = Date()) -> String? {
        shWsScheduledRunDurationLabel(startedAt: startedAt, finishedAt: finishedAt, nowEpoch: now.timeIntervalSince1970)
    }

    public static func runStateLabel(_ state: API.ScheduledRun.State) -> String {
        shWsScheduledRunStateLabel(state: state.rawValue)
    }

    public static func runStateTone(_ state: API.ScheduledRun.State) -> String {
        shWsScheduledRunStateTone(state: state.rawValue)
    }

    // MARK: - Form Draft & Validation

    public struct TaskDraft: Sendable, Equatable {
        public var revision: Int?
        public var name: String
        public var kind: API.ScheduledTaskInput.Kind
        public var instructions: String
        public var workflowId: String?
        public var personaId: String?
        public var spaceId: String?
        public var chatId: String?
        public var connectorIds: [String]
        public var customAppSlug: String?
        public var customAppTool: String?
        public var customAppArgsText: String
        public var frequency: API.ScheduledTaskInput.Frequency
        public var weekdays: [Int]
        public var monthDay: Int
        public var atTime: String
        public var timezone: String
        public var cron: String
        public var enabled: Bool
        public var freshChatPerRun: Bool
        public var freshContextPerRun: Bool
        public var maxMinutes: Int?
        public var maxCostMicros: Int?

        public static func blank(timezone: String = TimeZone.current.identifier) -> TaskDraft {
            TaskDraft(
                revision: nil,
                name: "",
                kind: .prompt,
                instructions: "",
                workflowId: nil,
                personaId: nil,
                spaceId: nil,
                chatId: nil,
                connectorIds: [],
                customAppSlug: nil,
                customAppTool: nil,
                customAppArgsText: "",
                frequency: .daily,
                weekdays: [1, 2, 3, 4, 5],
                monthDay: 1,
                atTime: "08:00",
                timezone: timezone,
                cron: "",
                enabled: true,
                freshChatPerRun: false,
                freshContextPerRun: true,
                maxMinutes: nil,
                maxCostMicros: nil
            )
        }

        public static func from(_ task: API.ScheduledTask) -> TaskDraft {
            let argsText: String
            if let args = task.customAppArgs, !args.isEmpty,
               let data = try? JSONEncoder().encode(args),
               let str = String(data: data, encoding: .utf8) {
                argsText = str
            } else {
                argsText = ""
            }
            return TaskDraft(
                revision: task.revision,
                name: task.name,
                kind: API.ScheduledTaskInput.Kind(rawValue: task.kind.rawValue),
                instructions: task.instructions,
                workflowId: task.workflowId,
                personaId: task.personaId,
                spaceId: task.spaceId,
                chatId: task.chatId,
                connectorIds: task.connectorIds,
                customAppSlug: task.customAppSlug,
                customAppTool: task.customAppTool,
                customAppArgsText: argsText,
                frequency: API.ScheduledTaskInput.Frequency(rawValue: task.frequency.rawValue),
                weekdays: task.weekdays,
                monthDay: task.monthDay,
                atTime: task.atTime,
                timezone: task.timezone,
                cron: task.cron,
                enabled: task.enabled,
                freshChatPerRun: task.freshChatPerRun ?? false,
                freshContextPerRun: task.freshContextPerRun ?? true,
                maxMinutes: task.maxMinutes,
                maxCostMicros: task.maxCostMicros
            )
        }
    }

    public struct ValidationResult: Sendable, Equatable {
        public var isValid: Bool
        public var errors: [String]
        public var parsedArgs: [String: JSONValue]?

        public init(isValid: Bool, errors: [String], parsedArgs: [String: JSONValue]? = nil) {
            self.isValid = isValid; self.errors = errors; self.parsedArgs = parsedArgs
        }
    }

    public static func validate(_ draft: TaskDraft) -> ValidationResult {
        let res = shWsScheduledValidateDraft(draft: ShWsScheduledDraftInput(
            name: draft.name,
            kind: draft.kind.rawValue,
            workflowId: draft.workflowId,
            customAppSlug: draft.customAppSlug,
            customAppTool: draft.customAppTool,
            customAppArgsText: draft.customAppArgsText,
            frequency: draft.frequency.rawValue,
            weekdays: draft.weekdays.map(Int64.init),
            monthDay: Int64(draft.monthDay),
            cron: draft.cron,
            timezone: draft.timezone,
            maxMinutes: draft.maxMinutes.map(Int64.init),
            maxCostMicros: draft.maxCostMicros.map(Int64.init)
        ))
        var parsedArgs: [String: JSONValue]? = nil
        if draft.kind == .customApp {
            let trimmed = draft.customAppArgsText.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty,
               let data = trimmed.data(using: .utf8),
               let decoded = try? JSONDecoder().decode(JSONValue.self, from: data),
               case .object(let obj) = decoded {
                parsedArgs = obj
            }
        }
        return ValidationResult(isValid: res.isValid, errors: res.errors, parsedArgs: parsedArgs)
    }

    // MARK: - NavModel Builder

    public static let navId = "scheduled"
    public static let newActionId = "new-task"
    public static let filterPickerId = "filter"

    public static func navModel(
        tasks: [API.ScheduledTask],
        filter selectedFilter: Filter,
        selectedId: String?,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> NavModel {
        let c = counts(tasks)
        let rows = filter(tasks, by: selectedFilter)
        return NavModel(
            id: navId,
            title: "Scheduled",
            actions: [NavAction(id: newActionId, label: "Create scheduled task", icon: "plus", accent: true)],
            picker: NavPicker(id: filterPickerId, value: selectedFilter.rawValue, options: [
                NavPickerOption(value: Filter.all.rawValue, label: "All \(c.all)"),
                NavPickerOption(value: Filter.active.rawValue, label: "Active \(c.active)"),
                NavPickerOption(value: Filter.paused.rawValue, label: "Paused \(c.paused)"),
            ]),
            sections: [
                NavSection(
                    id: "tasks",
                    items: rows.map { task in
                        let latest = task.runs.first
                        let status: Tone?
                        let badge: NavBadge?
                        if latest?.state == .running {
                            status = .done
                            badge = NavBadge(text: "Live", tone: .done)
                        } else if latest?.state == .failed {
                            status = .danger
                            badge = NavBadge(text: "!", tone: .danger)
                        } else if latest?.state == .waiting {
                            status = .human
                            badge = NavBadge(text: "Needs you", tone: .human)
                        } else {
                            status = task.enabled ? .done : nil
                            badge = nil
                        }
                        var subParts = [compactCadence(task)]
                        if let latest {
                            let ago = APIDate.shortAgo(latest.startedAt, now: now, calendar: calendar)
                            subParts.insert(latest.state == .running ? "Running now" : "Ran \(ago)", at: 0)
                        } else if !task.enabled {
                            subParts.insert("Paused", at: 0)
                        }
                        return NavItem(
                            id: task.id,
                            title: task.name,
                            subtitle: subParts.joined(separator: " · "),
                            badge: badge,
                            status: status
                        )
                    },
                    emptyText: tasks.isEmpty ? "No scheduled tasks yet" : "Nothing matches this filter."
                ),
            ],
            selectedId: selectedId == "new" ? nil : selectedId
        )
    }

    public enum NavActionResult: Sendable, Equatable {
        case newTask
        case selectTask(String)
        case filter(Filter)
    }

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        let raw: ShWsScheduledNavAction?
        switch command {
        case .navAction(let nId, let actionId, _, _):
            raw = shWsScheduledNavAction(commandKind: "navAction", navigatorId: nId, controlId: actionId, value: "")
        case .navActivate(let nId, let itemId, _):
            raw = shWsScheduledNavAction(commandKind: "navActivate", navigatorId: nId, controlId: itemId, value: "")
        case .navPicker(let nId, let pickerId, let value):
            raw = shWsScheduledNavAction(commandKind: "navPicker", navigatorId: nId, controlId: pickerId, value: value)
        default:
            return nil
        }
        switch raw {
        case .newTask: return .newTask
        case .selectTask(let id): return .selectTask(id)
        case .filter(let f): return Filter(rawValue: f).map(NavActionResult.filter)
        case nil: return nil
        }
    }
}
