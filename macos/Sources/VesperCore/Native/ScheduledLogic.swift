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

    public struct Counts: Sendable, Equatable {
        public var all: Int
        public var active: Int
        public var paused: Int

        public init(all: Int = 0, active: Int = 0, paused: Int = 0) {
            self.all = all; self.active = active; self.paused = paused
        }

        public subscript(_ filter: Filter) -> Int {
            switch filter {
            case .all: all
            case .active: active
            case .paused: paused
            }
        }
    }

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
        let c = shWsScheduledCounts(tasks: taskMeta(tasks))
        return Counts(all: Int(c.all), active: Int(c.active), paused: Int(c.paused))
    }

    public static func filter(_ tasks: [API.ScheduledTask], by filter: Filter) -> [API.ScheduledTask] {
        let byId = Dictionary(tasks.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return shWsScheduledFilterIds(tasks: taskMeta(tasks), filter: filter.rawValue).compactMap { byId[$0] }
    }

    /// Count of tasks whose latest run is waiting on the person.
    public static func tasksNeedingYou(_ tasks: [API.ScheduledTask]) -> Int {
        Int(shWsScheduledTasksNeedingYou(tasks: taskMeta(tasks)))
    }

    // MARK: - Formatting & Schedule Descriptions

    public static let weekdayButtons: [(day: Int, letter: String, full: String)] = [
        (1, "M", "Monday"),
        (2, "T", "Tuesday"),
        (3, "W", "Wednesday"),
        (4, "T", "Thursday"),
        (5, "F", "Friday"),
        (6, "S", "Saturday"),
        (0, "S", "Sunday"),
    ]

    public static func clockLabel(_ atTime: String) -> String {
        shWsScheduledClockLabel(atTime: atTime)
    }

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

    /// Relative countdown to an upcoming scheduled run (e.g. "14h", "25m", "3d", "now").
    public static func shortUntil(_ iso: String?, now: Date = Date()) -> String? {
        shWsScheduledShortUntil(iso: iso, nowEpoch: now.timeIntervalSince1970)
    }

    /// Compact duration between `startedAt` and `finishedAt` (or `now` if running), e.g. "38s", "2m 14s".
    public static func runDurationLabel(startedAt: String, finishedAt: String?, now: Date = Date()) -> String? {
        shWsScheduledRunDurationLabel(startedAt: startedAt, finishedAt: finishedAt, nowEpoch: now.timeIntervalSince1970)
    }

    public static func triggerLabel(_ rawTrigger: String) -> String {
        shWsScheduledTriggerLabel(rawTrigger: rawTrigger)
    }

    /// Human-friendly timestamp for a run divider or run history card ("Today · 8:00 AM", "Yesterday · 8:00 AM", "Nov 29 · 8:00 AM").
    public static func runTimestampLabel(
        _ iso: String,
        separator: String = " ",
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> String {
        guard let date = APIDate.parse(iso) else { return iso }
        let timeText = date.formatted(date: .omitted, time: .shortened)
        if calendar.isDate(date, inSameDayAs: now) {
            return "Today\(separator)\(timeText)"
        }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now),
           calendar.isDate(date, inSameDayAs: yesterday) {
            return "Yesterday\(separator)\(timeText)"
        }
        let dayText = date.formatted(.dateTime.month(.abbreviated).day())
        return "\(dayText)\(separator)\(timeText)"
    }

    /// Single-line caption for the briefing-style Run Divider inside a recurring chat transcript.
    public static func runDividerSummary(
        _ run: API.ChatMessageScheduledRun,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> String {
        var parts: [String] = []
        let lead: String
        switch run.trigger.rawValue {
        case "manual": lead = "Manual run"
        case "catchup": lead = "Catch-up run"
        default: lead = "Scheduled run"
        }
        parts.append(lead)
        parts.append(runTimestampLabel(run.startedAt, separator: " ", now: now, calendar: calendar))
        if run.freshContext {
            parts.append("Fresh context")
        }
        if run.state == .running {
            if let elapsed = runDurationLabel(startedAt: run.startedAt, finishedAt: nil, now: now) {
                parts.append("Running · \(elapsed)")
            } else {
                parts.append("Running")
            }
        } else if run.state == .waiting {
            parts.append("Waiting for approval")
        } else {
            if let dur = runDurationLabel(startedAt: run.startedAt, finishedAt: run.finishedAt, now: now) {
                parts.append(dur)
            }
            if run.costMicros > 0 {
                parts.append(moneyLabel(micros: run.costMicros))
            }
            if run.state == .failed {
                parts.append("Failed")
            }
        }
        return parts.joined(separator: " · ")
    }

    /// Counts user follow-up turns after each scheduled run trigger message (up to the next scheduled run).
    public static func followUpCountsByRunMessageId(messages: [API.ChatMessage]) -> [String: Int] {
        let inputs = messages.map {
            ShWsScheduledMessageInput(id: $0.id, role: $0.role.rawValue, hasScheduledRun: $0.scheduledRun != nil)
        }
        return shWsScheduledFollowUpCounts(messages: inputs).mapValues(Int.init)
    }

    public struct RunStats: Sendable, Equatable {
        public var totalRuns: Int
        public var passedRuns: Int
        public var totalCostMicros: Int

        public var passRatePercent: Int {
            guard totalRuns > 0 else { return 0 }
            return Int((Double(passedRuns) / Double(totalRuns) * 100.0).rounded())
        }

        public var footerLabel: String {
            guard totalRuns > 0 else { return "No runs in the last 30 days" }
            let noun = totalRuns == 1 ? "run" : "runs"
            var parts = ["30d: \(totalRuns) \(noun)", "\(passRatePercent)% passed"]
            if totalCostMicros > 0 {
                parts.append("\(ScheduledLogic.moneyLabel(micros: totalCostMicros)) total")
            }
            return parts.joined(separator: " · ")
        }
    }

    public static func recentRunStats(_ runs: [API.ScheduledRun], now: Date = Date()) -> RunStats {
        let inputs = runs.map {
            ShWsScheduledRunInput(startedAt: $0.startedAt, state: $0.state.rawValue, costMicros: Int64($0.costMicros))
        }
        let res = shWsScheduledRecentRunStats(runs: inputs, nowEpoch: now.timeIntervalSince1970)
        return RunStats(
            totalRuns: Int(res.totalRuns),
            passedRuns: Int(res.passedRuns),
            totalCostMicros: Int(res.totalCostMicros)
        )
    }

    public static func moneyLabel(micros: Int) -> String {
        shWsScheduledMoneyLabel(micros: Int64(micros))
    }

    public static func runStateLabel(_ state: API.ScheduledRun.State) -> String {
        shWsScheduledRunStateLabel(state: state.rawValue)
    }

    public static func runStateTone(_ state: API.ScheduledRun.State) -> String {
        shWsScheduledRunStateTone(state: state.rawValue)
    }

    // MARK: - Cron Validation & Helpers

    public struct CronValidation: Sendable, Equatable {
        public var isValid: Bool
        public var summary: String

        public init(isValid: Bool, summary: String) {
            self.isValid = isValid; self.summary = summary
        }
    }

    /// Validates a standard 5-field cron expression (`minute hour dom month dow`) and returns
    /// either a short description or a validation error.
    public static func validateCron(_ expression: String) -> CronValidation {
        let res = shWsScheduledValidateCron(expression: expression)
        return CronValidation(isValid: res.isValid, summary: res.summary)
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

        public func toInput(parsedArgs: [String: JSONValue]? = nil) -> API.ScheduledTaskInput {
            API.ScheduledTaskInput(
                atTime: atTime,
                chatId: kind == .prompt && !freshChatPerRun ? chatId : nil,
                connectorIds: connectorIds,
                cron: cron,
                customAppArgs: kind == .customApp ? (parsedArgs ?? [:]) : nil,
                customAppSlug: kind == .customApp ? customAppSlug : nil,
                customAppTool: kind == .customApp ? customAppTool : nil,
                enabled: enabled,
                frequency: frequency,
                freshChatPerRun: kind == .prompt ? freshChatPerRun : nil,
                freshContextPerRun: kind == .prompt ? freshContextPerRun : nil,
                instructions: instructions,
                kind: kind,
                maxCostMicros: kind == .customApp ? nil : maxCostMicros,
                maxMinutes: maxMinutes,
                monthDay: monthDay,
                name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                personaId: kind == .customApp ? nil : personaId,
                revision: revision,
                spaceId: kind == .customApp ? nil : spaceId,
                timezone: timezone.trimmingCharacters(in: .whitespacesAndNewlines),
                weekdays: weekdays,
                workflowId: kind == .workflow ? workflowId : nil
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
