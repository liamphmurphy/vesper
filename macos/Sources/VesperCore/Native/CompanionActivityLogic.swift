import Foundation

/// The iPhone companion's Activity tab: Mission Control's fleet (running chats and workflows) plus
/// live agent runs and scheduled jobs, the controls each allows, and a run's changed files.
public enum CompanionActivityLogic {
    // MARK: - What's running

    /// Live runs other than chat turns (those are listed as running chats, which is how the
    /// person knows them), runs waiting on the person first, then the newest.
    public static func liveRuns(_ runs: [API.Run]) -> [API.Run] {
        runs.filter { RunLogic.liveStates.contains($0.state.rawValue) && $0.purpose != .chat }
            .sorted { a, b in
                let wa = needsAttention(a), wb = needsAttention(b)
                if wa != wb { return wa }
                let ta = APIDate.epoch(a.startedAt), tb = APIDate.epoch(b.startedAt)
                if ta != tb { return ta > tb }
                return a.id < b.id
            }
    }

    /// Chats with a turn in flight, most recently active first (Mission Control's fleet).
    public static func runningChats(_ chats: [API.ChatSession]) -> [API.ChatSession] {
        chats.filter { $0.state == .running && !$0.archived }
            .sorted { a, b in
                let ta = APIDate.epoch(a.lastMessageAt ?? a.updatedAt), tb = APIDate.epoch(b.lastMessageAt ?? b.updatedAt)
                if ta != tb { return ta > tb }
                return a.id < b.id
            }
    }

    /// Running workflows and those waiting at a gate, waiting first.
    public static func activeWorkflows(_ runs: [API.WorkflowRun]) -> [API.WorkflowRun] {
        runs.filter { $0.state == .running || $0.state == .waiting }
            .sorted { a, b in
                if (a.state == .waiting) != (b.state == .waiting) { return a.state == .waiting }
                let ta = APIDate.epoch(a.createdAt), tb = APIDate.epoch(b.createdAt)
                if ta != tb { return ta > tb }
                return a.id < b.id
            }
    }

    public struct ScheduledActivity: Sendable, Equatable, Identifiable {
        public var task: API.ScheduledTask
        public var run: API.ScheduledRun
        public var id: String { run.id }
    }

    /// Scheduled jobs with a run in flight now.
    public static func runningScheduled(_ tasks: [API.ScheduledTask]) -> [ScheduledActivity] {
        tasks.flatMap { task in
            task.runs.filter { $0.state == .running || $0.state == .waiting }.map { ScheduledActivity(task: task, run: $0) }
        }
        .sorted { APIDate.epoch($0.run.startedAt) > APIDate.epoch($1.run.startedAt) }
    }

    /// The next enabled jobs due, soonest first.
    public static func upcomingScheduled(_ tasks: [API.ScheduledTask], now: Date = Date(), limit: Int = 3) -> [API.ScheduledTask] {
        let nowEpoch = now.timeIntervalSince1970
        return Array(
            tasks.filter { task in
                guard task.enabled, let next = APIDate.parse(task.nextRunAt) else { return false }
                return next.timeIntervalSince1970 >= nowEpoch
            }
            .sorted { APIDate.epoch($0.nextRunAt) < APIDate.epoch($1.nextRunAt) }
            .prefix(limit)
        )
    }

    // MARK: - Runs

    /// A run held for the person: an approval, a reply, a mockup review, or a pause.
    public static func needsAttention(_ run: API.Run) -> Bool {
        guard run.state == .waiting || run.state == .paused else { return false }
        guard let reason = run.waitReason else { return run.state == .paused }
        return reason != .delegation && reason != .checks
    }

    public static func title(of run: API.Run) -> String {
        if let work = run.workTitle, !work.isEmpty { return work }
        if !run.ticketKey.isEmpty { return run.ticketKey }
        return "\(run.purpose.rawValue.capitalized) run"
    }

    public static func stateLabel(_ run: API.Run) -> String {
        switch run.state {
        case .waitingForQuota: return "Waiting for quota"
        case .waiting:
            switch run.waitReason ?? API.Run.WaitReason(rawValue: "") {
            case .approval: return "Waiting for approval"
            case .humanReply: return "Waiting for your reply"
            case .mockupReview: return "Waiting for mockup review"
            case .delegation: return "Waiting on a delegated run"
            case .checks: return "Checking results"
            case .pause: return "Paused"
            default: return "Waiting"
            }
        default: return run.state.rawValue.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    /// The controls the server accepts for a run in its state (`runs.Service.Control`): chat runs
    /// only cancel, a paused or quota-held run resumes, and only a top-level ticket run that
    /// failed or was cancelled retries.
    public static func controls(for run: API.Run) -> [API.ControlRunAction] {
        let terminal = RunLogic.terminalStates.contains(run.state.rawValue)
        if run.purpose == .chat { return terminal ? [] : [.cancel] }
        if terminal {
            let canRetry = run.purpose == .ticket && run.parentRunId == nil && (run.state == .failed || run.state == .cancelled)
            return canRetry ? [.retry] : []
        }
        switch run.state {
        case .running: return [.pause, .cancel]
        case .waiting: return run.waitReason == .checks ? [.cancel] : [.pause, .cancel]
        case .paused, .waitingForQuota: return [.resume, .cancel]
        default: return [.cancel]
        }
    }

    public static func controlLabel(_ action: API.ControlRunAction) -> String {
        switch action {
        case .pause: "Pause"
        case .resume: "Resume"
        case .cancel: "Cancel"
        case .retry: "Retry"
        default: action.rawValue.capitalized
        }
    }

    /// An SF Symbol per harness until the animated characters land.
    public static func harnessSymbol(_ harness: String) -> String {
        switch harness {
        case "claude-code": "sparkle"
        case "codex": "chevron.left.forwardslash.chevron.right"
        case "antigravity": "arrow.up.circle"
        case "local": "desktopcomputer"
        default: "cpu"
        }
    }

    public static func harnessLabel(_ harness: String) -> String {
        switch harness {
        case "claude-code": "Claude Code"
        case "codex": "Codex"
        case "antigravity": "Antigravity"
        case "local": "Local"
        default: harness
        }
    }

    // MARK: - Changed files

    private static let writeTools: Set<String> = ["Edit", "edit", "MultiEdit", "Write", "write", "NotebookEdit"]
    private static let readTools: Set<String> = ["Read", "read", "read_file"]

    /// Files a run read and wrote, folded from its tool calls, changed files first. Paths are
    /// shown relative to the run's workspace. Line counts come from each edit's old and new text,
    /// and a whole-file write counts every line as added.
    public static func files(events: [API.RunEvent], workspacePath: String?) -> [RunFilesLogic.RunFileEntry] {
        struct Tally { var writes = 0, reads = 0, additions = 0, deletions = 0 }
        var order: [String] = []
        var tallies: [String: Tally] = [:]

        for event in events where event.type == .toolCall {
            let tool = ChatTurnActivity.bareTool(event.payload["tool"]?.stringValue ?? "")
            let isWrite = writeTools.contains(tool)
            guard isWrite || readTools.contains(tool) else { continue }
            let input = event.payload["input"] ?? .object([:])
            guard let raw = input["file_path"]?.stringValue ?? input["path"]?.stringValue ?? input["notebook_path"]?.stringValue,
                  !raw.isEmpty else { continue }
            let path = relativePath(raw, workspace: workspacePath)
            if tallies[path] == nil { order.append(path) }
            var tally = tallies[path] ?? Tally()
            if isWrite {
                tally.writes += 1
                let (added, removed) = lineCounts(tool: tool, input: input)
                tally.additions += added
                tally.deletions += removed
            } else {
                tally.reads += 1
            }
            tallies[path] = tally
        }

        let entries = order.map { path in
            let t = tallies[path] ?? Tally()
            return RunFilesLogic.RunFileEntry(
                path: path, writes: t.writes, reads: t.reads, additions: t.additions, deletions: t.deletions,
                language: RunFilesLogic.language(forPath: path), snippets: []
            )
        }
        return entries.enumerated().sorted { a, b in
            if a.element.isChanged != b.element.isChanged { return a.element.isChanged }
            return a.offset < b.offset
        }.map(\.element)
    }

    private static func lineCounts(tool: String, input: JSONValue) -> (Int, Int) {
        func count(old: String, new: String) -> (Int, Int) {
            let hunk = RunFilesLogic.synthesizeEditDiff(oldString: old, newString: new)
            return (hunk.rows.filter { $0.kind == .addition }.count, hunk.rows.filter { $0.kind == .deletion }.count)
        }
        switch tool {
        case "Edit", "edit":
            return count(old: input["old_string"]?.stringValue ?? "", new: input["new_string"]?.stringValue ?? "")
        case "MultiEdit":
            guard case .array(let edits) = input["edits"] else { return (0, 0) }
            return edits.reduce((0, 0)) { sum, edit in
                let c = count(old: edit["old_string"]?.stringValue ?? "", new: edit["new_string"]?.stringValue ?? "")
                return (sum.0 + c.0, sum.1 + c.1)
            }
        case "Write", "write":
            let content = input["content"]?.stringValue ?? ""
            if content.isEmpty { return (0, 0) }
            var lines = content.components(separatedBy: "\n")
            if lines.last == "" { lines.removeLast() }
            return (lines.count, 0)
        default:
            return (0, 0)
        }
    }

    private static func relativePath(_ path: String, workspace: String?) -> String {
        guard let workspace, !workspace.isEmpty else { return path }
        let root = workspace.hasSuffix("/") ? workspace : workspace + "/"
        return path.hasPrefix(root) ? String(path.dropFirst(root.count)) : path
    }
}
