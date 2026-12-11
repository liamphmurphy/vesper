import Foundation

public enum WorkflowStepperNodeState: String, Sendable, Equatable {
    case done
    case running
    case waiting
    case failed
    case skipped
    case pending
}

public struct WorkflowStepperItem: Sendable, Equatable, Identifiable {
    public var id: String { node.id }
    public let node: API.WorkflowNode
    public let step: API.WorkflowStep?
    public let state: WorkflowStepperNodeState
    public let imageCount: Int
    public let durationSeconds: Int?

    public init(
        node: API.WorkflowNode,
        step: API.WorkflowStep?,
        state: WorkflowStepperNodeState,
        imageCount: Int,
        durationSeconds: Int?
    ) {
        self.node = node
        self.step = step
        self.state = state
        self.imageCount = imageCount
        self.durationSeconds = durationSeconds
    }
}

public struct WorkflowRunProgress: Sendable, Equatable {
    public let items: [WorkflowStepperItem]
    public let completedCount: Int
    public let totalCount: Int
    public let currentStepNumber: Int
    public let activeItem: WorkflowStepperItem?
    public let waitingGateNode: API.WorkflowNode?
    public let waitingGateStep: API.WorkflowStep?
    public let nextOnApproveTitle: String?
    public let nextOnApproveIsSave: Bool
    public let retryTargetTitle: String?
    public let passedGateCheckTitle: String?
    public let failedGateCheck: API.WorkflowNode?
    public let elapsedSeconds: Int?

    public init(
        items: [WorkflowStepperItem],
        completedCount: Int,
        totalCount: Int,
        currentStepNumber: Int,
        activeItem: WorkflowStepperItem?,
        waitingGateNode: API.WorkflowNode?,
        waitingGateStep: API.WorkflowStep?,
        nextOnApproveTitle: String?,
        nextOnApproveIsSave: Bool,
        retryTargetTitle: String?,
        passedGateCheckTitle: String?,
        failedGateCheck: API.WorkflowNode?,
        elapsedSeconds: Int?
    ) {
        self.items = items
        self.completedCount = completedCount
        self.totalCount = totalCount
        self.currentStepNumber = currentStepNumber
        self.activeItem = activeItem
        self.waitingGateNode = waitingGateNode
        self.waitingGateStep = waitingGateStep
        self.nextOnApproveTitle = nextOnApproveTitle
        self.nextOnApproveIsSave = nextOnApproveIsSave
        self.retryTargetTitle = retryTargetTitle
        self.passedGateCheckTitle = passedGateCheckTitle
        self.failedGateCheck = failedGateCheck
        self.elapsedSeconds = elapsedSeconds
    }
}

public extension WorkflowsLogic {
    static let runArtifactPrefix = "artifact:"

    /// API path for a generated workflow run image.
    static func imageContentPath(runId: String, imageId: String) -> String {
        "/api/v1/workflow-runs/\(APIPath.escape(runId))/images/\(APIPath.escape(imageId))/content"
    }

    /// Topologically orders nodes in execution order, breaking ties by canvas `x` position and original order.
    static func orderedNodes(in graph: API.WorkflowGraph) -> [API.WorkflowNode] {
        guard !graph.nodes.isEmpty else { return [] }
        let indexById = Dictionary(uniqueKeysWithValues: graph.nodes.enumerated().map { ($0.element.id, $0.offset) })
        let nodeById = Dictionary(uniqueKeysWithValues: graph.nodes.map { ($0.id, $0) })

        var inDegree: [String: Int] = Dictionary(uniqueKeysWithValues: graph.nodes.map { ($0.id, 0) })
        var outgoing: [String: [String]] = [:]
        for edge in graph.edges where nodeById[edge.from] != nil && nodeById[edge.to] != nil {
            outgoing[edge.from, default: []].append(edge.to)
            inDegree[edge.to, default: 0] += 1
        }

        func sortKey(_ id: String) -> (Int, Double, Int) {
            let n = nodeById[id]
            let isTrigger = n?.type == .trigger ? 0 : 1
            let x = n?.x ?? Double(indexById[id] ?? 0) * 100.0
            return (isTrigger, x, indexById[id] ?? 0)
        }

        var ready = inDegree.filter { $0.value == 0 }.map(\.key).sorted { sortKey($0) < sortKey($1) }
        var ordered: [API.WorkflowNode] = []
        var visited: Set<String> = []

        while !ready.isEmpty {
            let current = ready.removeFirst()
            guard !visited.contains(current), let node = nodeById[current] else { continue }
            visited.insert(current)
            ordered.append(node)
            for next in outgoing[current] ?? [] {
                guard !visited.contains(next) else { continue }
                inDegree[next, default: 0] -= 1
                if (inDegree[next] ?? 0) <= 0 {
                    ready.append(next)
                }
            }
            ready.sort { sortKey($0) < sortKey($1) }
        }

        // Append any nodes in cycles deterministically so no node is ever dropped.
        if ordered.count < graph.nodes.count {
            let remaining = graph.nodes
                .filter { !visited.contains($0.id) }
                .sorted { sortKey($0.id) < sortKey($1.id) }
            ordered.append(contentsOf: remaining)
        }
        return ordered
    }

    /// Counts images created directly by each node on its latest attempt.
    static func imageCountByNodeId(for run: API.WorkflowRun) -> [String: Int] {
        let stepAttemptByNode = Dictionary(
            run.steps.map { ($0.nodeId, $0.attempt) },
            uniquingKeysWith: { _, latest in latest }
        )
        var counts: [String: Int] = [:]
        for img in run.images ?? [] {
            if let latest = stepAttemptByNode[img.nodeId], img.attempt != latest {
                continue
            }
            counts[img.nodeId, default: 0] += 1
        }
        // Fallback: if run.images wasn't populated, inspect step.images matching nodeId.
        if counts.isEmpty {
            for step in run.steps {
                let ownCount = (step.images ?? []).filter { $0.nodeId == step.nodeId }.count
                if ownCount > 0 {
                    counts[step.nodeId] = ownCount
                }
            }
        }
        return counts
    }

    /// Deduplicated artifacts generated during the run, newest attempt first.
    static func runArtifacts(for run: API.WorkflowRun) -> [API.WorkflowImage] {
        var seen: Set<String> = []
        var collected: [API.WorkflowImage] = []
        for img in (run.images ?? []).reversed() {
            if seen.insert(img.id).inserted {
                collected.append(img)
            }
        }
        for step in run.steps.reversed() {
            for img in (step.images ?? []).reversed() {
                if seen.insert(img.id).inserted {
                    collected.append(img)
                }
            }
        }
        return collected
    }

    /// Images relevant to a waiting approval gate (the gate's carried images, else upstream source steps' images, else run artifacts).
    static func gateImages(
        run: API.WorkflowRun,
        gate: API.WorkflowNode,
        step: API.WorkflowStep
    ) -> [API.WorkflowImage] {
        var seen: Set<String> = []
        var result: [API.WorkflowImage] = []

        func appendUnique(_ list: [API.WorkflowImage]?) {
            for img in list ?? [] where seen.insert(img.id).inserted {
                result.append(img)
            }
        }

        appendUnique(step.images)
        if result.isEmpty {
            let sourceIds = gateSources(in: run.graph, gate: gate)
            for srcId in sourceIds {
                if let srcStep = run.steps.first(where: { $0.nodeId == srcId }) {
                    appendUnique(srcStep.images)
                }
            }
        }
        if result.isEmpty {
            let all = runArtifacts(for: run)
            let latestByNode = Dictionary(
                run.steps.map { ($0.nodeId, $0.attempt) },
                uniquingKeysWith: { _, latest in latest }
            )
            let latestOnly = all.filter { img in
                guard let latest = latestByNode[img.nodeId] else { return true }
                return img.attempt == latest
            }
            appendUnique(latestOnly.isEmpty ? all : latestOnly)
        }
        return result
    }

    /// Computes live step progress, active step, waiting gate details, and check verdicts for a workflow run.
    static func runProgress(for run: API.WorkflowRun, now: Date = Date()) -> WorkflowRunProgress {
        let ordered = orderedNodes(in: run.graph)
        let stepByNodeId = Dictionary(run.steps.map { ($0.nodeId, $0) }, uniquingKeysWith: { _, latest in latest })
        let imgCounts = imageCountByNodeId(for: run)

        let items: [WorkflowStepperItem] = ordered.map { node in
            let step = stepByNodeId[node.id]
            let state: WorkflowStepperNodeState = {
                guard let step else { return .pending }
                switch step.state {
                case .done: return .done
                case .running: return .running
                case .waiting: return .waiting
                case .failed: return .failed
                case .skipped: return .skipped
                case .stale: return .pending
                default: return .pending
                }
            }()
            let duration: Int? = {
                guard let step,
                      let start = parseWorkflowDate(step.createdAt) else { return nil }
                let end = step.finishedAt.flatMap(parseWorkflowDate) ?? (state == .running ? now : nil)
                guard let end else { return nil }
                return max(0, Int(end.timeIntervalSince(start)))
            }()
            return WorkflowStepperItem(
                node: node,
                step: step,
                state: state,
                imageCount: imgCounts[node.id] ?? 0,
                durationSeconds: duration
            )
        }

        let completedCount = items.filter { $0.state == .done || $0.state == .skipped }.count
        let totalCount = items.count
        let waitingItem = items.first { $0.state == .waiting }
        let runningItem = items.first { $0.state == .running }
        let failedItem = items.first { $0.state == .failed }
        let activeItem = waitingItem ?? runningItem ?? failedItem

        let currentStepNumber: Int = {
            guard totalCount > 0 else { return 0 }
            if let active = activeItem, let idx = items.firstIndex(where: { $0.id == active.id }) {
                return idx + 1
            }
            if run.state == .done {
                return totalCount
            }
            return min(totalCount, completedCount + 1)
        }()

        let waitingGateNode = waitingItem?.node
        let waitingGateStep = waitingItem?.step

        let nextOnApproveNode: API.WorkflowNode? = {
            guard let gate = waitingGateNode else { return nil }
            let nextIds = run.graph.edges.filter { $0.from == gate.id }.map(\.to)
            return ordered.first { nextIds.contains($0.id) }
        }()
        let nextOnApproveIsSave = nextOnApproveNode.map { $0.type == .library || $0.type == .wiki } ?? false

        let retryTargetTitle: String? = {
            guard let retryId = waitingGateNode?.config.retryFrom, !retryId.isEmpty else { return nil }
            return run.graph.nodes.first(where: { $0.id == retryId })?.title
        }()

        let failedCheck: API.WorkflowNode? = waitingGateNode.flatMap {
            failedGateCheck(in: run.graph, gate: $0, steps: run.steps)
        }

        let passedCheckTitle: String? = {
            guard let gate = waitingGateNode, failedCheck == nil else { return nil }
            let checks = parentChecks(in: run.graph, of: gate.id)
            for check in checks {
                if let st = stepByNodeId[check.id],
                   st.checkResult.lowercased() == "passed" || (st.state == .done && st.checkResult.isEmpty) {
                    return check.title
                }
            }
            return nil
        }()

        let elapsedSeconds: Int? = {
            guard let start = parseWorkflowDate(run.createdAt) else { return nil }
            let end = run.finishedAt.flatMap(parseWorkflowDate) ?? now
            return max(0, Int(end.timeIntervalSince(start)))
        }()

        return WorkflowRunProgress(
            items: items,
            completedCount: completedCount,
            totalCount: totalCount,
            currentStepNumber: currentStepNumber,
            activeItem: activeItem,
            waitingGateNode: waitingGateNode,
            waitingGateStep: waitingGateStep,
            nextOnApproveTitle: nextOnApproveNode?.title,
            nextOnApproveIsSave: nextOnApproveIsSave,
            retryTargetTitle: retryTargetTitle,
            passedGateCheckTitle: passedCheckTitle,
            failedGateCheck: failedCheck,
            elapsedSeconds: elapsedSeconds
        )
    }

    /// Selects the highest-priority active workflow run to surface in the pinned top-of-chat status strip.
    /// Prefers any run waiting for human approval over a running workflow; returns `nil` when none are active.
    static func bannerRun(in runs: [API.WorkflowRun]) -> API.WorkflowRun? {
        if let waiting = runs.last(where: { $0.state == .waiting }) {
            return waiting
        }
        return runs.last(where: { $0.state == .running })
    }

    /// Runs that started in this chat (for example via `/workflow` with `messageId == nil`) and are not
    /// already rendered by an inline ```workflow-run card on a visible message.
    static func unanchoredRuns(
        in runs: [API.WorkflowRun],
        anchoredRunIds: Set<String>
    ) -> [API.WorkflowRun] {
        runs.filter { !anchoredRunIds.contains($0.id) }
    }

    /// Human-readable elapsed clock ("0:42", "2:15", "1h 04m").
    static func formatElapsed(_ seconds: Int) -> String {
        let clamped = max(0, seconds)
        if clamped >= 3600 {
            let h = clamped / 3600
            let m = (clamped % 3600) / 60
            return String(format: "%dh %02dm", h, m)
        }
        let m = clamped / 60
        let s = clamped % 60
        return String(format: "%d:%02d", m, s)
    }

    /// Library delivery status label for an artifact inside the inspector.
    static func artifactLibraryStatus(run: API.WorkflowRun) -> (label: String, tone: Tone) {
        let hasLibraryNode = run.graph.nodes.contains { $0.type == .library }
        guard hasLibraryNode else {
            return ("Run artifact", .neutral)
        }
        let librarySteps = run.steps.filter { step in
            run.graph.nodes.first(where: { $0.id == step.nodeId })?.type == .library
        }
        if librarySteps.contains(where: { $0.state == .done }) {
            return ("Saved to Library", .done)
        }
        if librarySteps.contains(where: { $0.state == .failed }) {
            return ("Save failed", .blocked)
        }
        if run.state == .waiting {
            return ("Saves on approval", .human)
        }
        if run.state == .running {
            return ("Queued for Library", .accent)
        }
        return ("Not saved", .neutral)
    }

    private static func parseWorkflowDate(_ raw: String) -> Date? {
        guard !raw.isEmpty else { return nil }
        let withFrac = ISO8601DateFormatter()
        withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = withFrac.date(from: raw) { return d }
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        return plain.date(from: raw)
    }
}
