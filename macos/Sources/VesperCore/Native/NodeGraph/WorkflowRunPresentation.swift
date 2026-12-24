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
