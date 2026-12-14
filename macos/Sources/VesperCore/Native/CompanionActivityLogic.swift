import Foundation
import VesperClient

/// The iPhone companion's Activity tab: Mission Control's fleet (running chats and workflows) plus
/// live agent runs and scheduled jobs, the controls each allows, and a run's changed files.
public enum CompanionActivityLogic {
    // MARK: - What's running

    /// Live runs other than chat turns (those are listed as running chats, which is how the
    /// person knows them), runs waiting on the person first, then the newest.
    public static func liveRuns(_ runs: [API.Run]) -> [API.Run] {
        let indices = ccCompActivityLiveRunIndices(runs: runs.map {
            CcCompActivityRunInput(
                id: $0.id,
                state: $0.state.rawValue,
                purpose: $0.purpose.rawValue,
                waitReason: $0.waitReason?.rawValue,
                startedAt: $0.startedAt
            )
        })
        return indices.map { runs[Int($0)] }
    }

    /// Chats with a turn in flight, most recently active first (Mission Control's fleet).
    public static func runningChats(_ chats: [API.ChatSession]) -> [API.ChatSession] {
        let indices = ccCompActivityRunningChatIndices(chats: chats.map {
            CcCompActivityChatInput(
                id: $0.id,
                state: $0.state.rawValue,
                archived: $0.archived,
                lastMessageAt: $0.lastMessageAt,
                updatedAt: $0.updatedAt
            )
        })
        return indices.map { chats[Int($0)] }
    }

    /// Running workflows and those waiting at a gate, waiting first.
    public static func activeWorkflows(_ runs: [API.WorkflowRun]) -> [API.WorkflowRun] {
        let indices = ccCompActivityActiveWorkflowIndices(runs: runs.map {
            CcCompActivityWorkflowInput(
                id: $0.id,
                state: $0.state.rawValue,
                createdAt: $0.createdAt
            )
        })
        return indices.map { runs[Int($0)] }
    }

    public struct ScheduledActivity: Sendable, Equatable, Identifiable {
        public var task: API.ScheduledTask
        public var run: API.ScheduledRun
        public var id: String { run.id }
    }

    /// Scheduled jobs with a run in flight now.
    public static func runningScheduled(_ tasks: [API.ScheduledTask]) -> [ScheduledActivity] {
        let flat: [ScheduledActivity] = tasks.flatMap { task in
            task.runs.map { ScheduledActivity(task: task, run: $0) }
        }
        let indices = ccCompActivityRunningScheduledIndices(runs: flat.map {
            CcCompActivityScheduledRunInput(state: $0.run.state.rawValue, startedAt: $0.run.startedAt)
        })
        return indices.map { flat[Int($0)] }
    }

    /// The next enabled jobs due, soonest first.
    public static func upcomingScheduled(_ tasks: [API.ScheduledTask], now: Date = Date(), limit: Int = 3) -> [API.ScheduledTask] {
        let indices = ccCompActivityUpcomingScheduledIndices(
            tasks: tasks.map {
                CcCompActivityScheduledTaskInput(enabled: $0.enabled, nextRunAt: $0.nextRunAt)
            },
            nowEpochSecs: now.timeIntervalSince1970,
            limit: Int64(limit)
        )
        return indices.map { tasks[Int($0)] }
    }

    // MARK: - Runs

    /// A run held for the person: an approval, a reply, a mockup review, or a pause.
    public static func needsAttention(_ run: API.Run) -> Bool {
        ccCompActivityNeedsAttention(state: run.state.rawValue, waitReason: run.waitReason?.rawValue)
    }

    public static func title(of run: API.Run) -> String {
        ccCompActivityRunTitle(workTitle: run.workTitle, purpose: run.purpose.rawValue)
    }

    public static func stateLabel(_ run: API.Run) -> String {
        ccCompActivityStateLabel(state: run.state.rawValue, waitReason: run.waitReason?.rawValue)
    }

    /// The controls the server accepts for a run in its state (`runs.Service.Control`): chat runs
    /// only cancel, a paused or quota-held run resumes, and only a top-level ticket run that
    /// failed or was cancelled retries.
    public static func controls(for run: API.Run) -> [API.ControlRunAction] {
        ccCompActivityControls(
            state: run.state.rawValue,
            purpose: run.purpose.rawValue,
            waitReason: run.waitReason?.rawValue
        ).map(API.ControlRunAction.init(rawValue:))
    }

    public static func controlLabel(_ action: API.ControlRunAction) -> String {
        ccCompActivityControlLabel(action: action.rawValue)
    }

    /// An SF Symbol per harness until the animated characters land.
    public static func harnessSymbol(_ harness: String) -> String {
        ccCompActivityHarnessSymbol(harness: harness)
    }

    public static func harnessLabel(_ harness: String) -> String {
        ccCompActivityHarnessLabel(harness: harness)
    }

    // MARK: - Changed files

    /// Files a run read and wrote, folded from its tool calls, changed files first. Paths are
    /// shown relative to the run's workspace. Line counts and hunks come from each edit's old and
    /// new text, and a whole-file write counts every line as added. Pass the `tool_result` events
    /// too: an edit's result is where its line numbers come from.
    public static func files(events: [API.RunEvent], workspacePath: String?) -> [RunFilesLogic.RunFileEntry] {
        let encoder = JSONEncoder()
        let inputs: [CcCompRunFileEventInput] = events.map { event in
            let payloadJSON = (try? encoder.encode(event.payload)).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
            return CcCompRunFileEventInput(eventType: event.type.rawValue, payloadJson: payloadJSON)
        }
        return ccCompActivityFoldFiles(events: inputs, workspacePath: workspacePath).map { entry in
            RunFilesLogic.RunFileEntry(
                path: entry.path,
                writes: Int(entry.writes),
                reads: Int(entry.reads),
                additions: Int(entry.additions),
                deletions: Int(entry.deletions),
                language: RunFilesLogic.language(forPath: entry.path),
                snippets: [],
                hunks: entry.hunks,
                isNewFile: entry.isNewFile
            )
        }
    }
}
