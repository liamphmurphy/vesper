import Foundation
import VesperClient

/// Pure Swift port of `web/lib/run-graph.ts` and `web/lib/run-graph-layout.ts`.
/// Builds a DAG of turns, human gates, errors, delegated runs, and outcome from `API.RunDetail`,
/// lays it out into columns/branches, and exports both `NodeGraphDocument` and `ELKGraph`.
public enum RunGraphLogic {
    public static let groupThreshold = 12
    public static let minGroup = 3

    // Layout geometry matching `web/app/(app)/runs/[id]/run-graph-view.tsx`.
    public static let columnStep: Double = 168
    public static let nodeWidth: Double = 148
    public static let nodeHeight: Double = 54
    public static let moreHeight: Double = 36
    public static let mainY: Double = 24
    public static let branchY: Double = mainY + nodeHeight + 36
    public static let rowStep: Double = 66
    public static let branchIndent: Double = 16

    // MARK: - Graph Model

    public enum NodeStatus: String, Sendable, Equatable, Hashable {
        case pending, running, waiting, done, failed, cancelled

        public var label: String { rawValue }

        public var tone: NodeGraphTone {
            switch self {
            case .done: .done
            case .running: .accent
            case .waiting: .human
            case .failed: .blocked
            case .pending, .cancelled: .neutral
            }
        }
    }

    public enum GateKind: String, Sendable, Equatable, Hashable, CaseIterable {
        case approval
        case humanReply = "human_reply"
        case mockupReview = "mockup_review"

        public var label: String {
            switch self {
            case .approval: "Approval"
            case .humanReply: "Reply"
            case .mockupReview: "Mockup review"
            }
        }
    }

    public enum GateState: String, Sendable, Equatable, Hashable {
        case pending, resolved
    }

    public struct TurnNode: Sendable, Equatable, Identifiable {
        public var id: String
        public var turn: Int
        public var trigger: String
        public var status: NodeStatus
        public var startedAt: String
        public var endedAt: String?
        public var durationMs: Double?
        public var costUsd: Double?
    }

    public struct SubagentNode: Sendable, Equatable, Identifiable {
        public var id: String
        public var runId: String
        public var agent: String
        public var status: NodeStatus
        public var costUsd: Double
        public var depth: Int
        public var childCount: Int
        public var expanded: Bool
    }

    public enum SubagentFlag: String, Sendable, Equatable, Hashable {
        case capped
        case spinning
        case queueBound = "queue_bound"
        case serial
        case failed

        public var label: String {
            switch self {
            case .capped: "capped ↓"
            case .spinning: "spinning"
            case .queueBound: "queue"
            case .serial: "serial!"
            case .failed: "failed"
            }
        }
    }

    public struct SubagentJobNode: Sendable, Equatable, Identifiable {
        public var id: String
        public var jobId: String
        public var turn: Int
        public var batchId: String?
        public var batchSize: Int
        public var agentType: String
        public var role: String
        public var reason: String
        public var requestedTier: String
        public var tier: String
        public var model: String
        public var effort: String
        public var status: NodeStatus
        public var toolCalls: Int
        public var inputTokens: Int
        public var outputTokens: Int
        public var cachedTokens: Int
        public var costUsd: Double?
        public var createdAt: String
        public var startedAt: String?
        public var completedAt: String?
        public var queuedMs: Double?
        public var durationMs: Double?
        public var prompt: String
        public var resultText: String
        public var error: String
        public var flags: [SubagentFlag]
    }

    public struct GateNode: Sendable, Equatable, Identifiable {
        public var id: String
        public var gate: GateKind
        public var state: GateState
        public var afterTurn: Int
        public var detail: String?
    }

    public struct ErrorNode: Sendable, Equatable, Identifiable {
        public var id: String
        public var turn: Int
        public var seq: Int
        public var message: String
    }

    public struct OutcomeNode: Sendable, Equatable, Identifiable {
        public var id: String
        public var status: NodeStatus
        public var text: String
    }

    public enum GraphNode: Sendable, Equatable, Identifiable {
        case turn(TurnNode)
        case subagentRun(SubagentNode)
        case subagentJob(SubagentJobNode)
        case gate(GateNode)
        case error(ErrorNode)
        case outcome(OutcomeNode)

        public var id: String {
            switch self {
            case .turn(let n): n.id
            case .subagentRun(let n): n.id
            case .subagentJob(let n): n.id
            case .gate(let n): n.id
            case .error(let n): n.id
            case .outcome(let n): n.id
            }
        }
    }

    public enum EdgeKind: String, Sendable, Equatable, Hashable {
        case sequence, delegation, resume
    }

    public struct GraphEdge: Sendable, Equatable, Identifiable {
        public var id: String
        public var kind: EdgeKind
        public var from: String
        public var to: String
    }

    public struct RunGraph: Sendable, Equatable {
        public var nodes: [GraphNode]
        public var edges: [GraphEdge]

        public init(nodes: [GraphNode] = [], edges: [GraphEdge] = []) {
            self.nodes = nodes
            self.edges = edges
        }
    }

    public enum NodeID {
        public static func turn(_ n: Int) -> String { "turn:\(n)" }
        public static func gate(afterTurn: Int) -> String { "gate:\(afterTurn)" }
        public static func run(_ id: String) -> String { "run:\(id)" }
        public static func job(_ id: String) -> String { "job:\(id)" }
        public static func error(_ seq: Int) -> String { "error:\(seq)" }
        public static let outcome = "outcome"
        public static func group(_ firstTurn: Int) -> String { "group:\(firstTurn)" }
        public static func more(_ runNode: String) -> String { "more:\(runNode)" }
    }

    // MARK: - Layout Model

    public struct GroupItem: Sendable, Equatable, Identifiable {
        public var id: String
        public var turns: [TurnNode]
        public var status: NodeStatus
    }

    public enum MainItem: Sendable, Equatable, Identifiable {
        case node(GraphNode)
        case group(GroupItem)

        public var id: String {
            switch self {
            case .node(let n): n.id
            case .group(let g): g.id
            }
        }
    }

    public enum BranchItem: Sendable, Equatable, Identifiable {
        case node(GraphNode, depth: Int)
        case more(id: String, parent: String, count: Int, depth: Int)

        public var id: String {
            switch self {
            case .node(let n, _): n.id
            case .more(let id, _, _, _): id
            }
        }

        public var depth: Int {
            switch self {
            case .node(_, let d): d
            case .more(_, _, _, let d): d
            }
        }
    }

    public struct Column: Sendable, Equatable {
        public var main: MainItem
        public var branch: [BranchItem]
    }

    public struct GraphLayout: Sendable, Equatable {
        public var columns: [Column]
        public var turnCount: Int
    }

    public struct ItemLabels: Sendable, Equatable {
        public var title: String
        public var subtitle: String
        public var status: NodeStatus
    }

    // MARK: - Helpers

    public static func runStatus(_ state: String) -> NodeStatus {
        NodeStatus(ngRunStatus(state: state))
    }

    public static func subagentJobStatus(_ status: String) -> NodeStatus {
        NodeStatus(ngSubagentJobStatus(status: status))
    }

    public static func subagentFlags(
        requestedTier: String,
        tier: String,
        status: String,
        toolCalls: Int,
        queuedMs: Double?,
        durationMs: Double?,
        serialInTurn: Bool
    ) -> [SubagentFlag] {
        ngSubagentFlags(
            requestedTier: requestedTier,
            tier: tier,
            status: status,
            toolCalls: Int64(toolCalls),
            queuedMs: queuedMs,
            durationMs: durationMs,
            serialInTurn: serialInTurn
        ).map(SubagentFlag.init)
    }

    private static func jsonString(_ value: JSONValue?) -> String {
        guard let value else { return "" }
        switch value {
        case .null: return ""
        case .string(let s): return s
        case .int(let i): return String(i)
        case .double(let d): return String(d)
        case .bool(let b): return b ? "true" : "false"
        case .array, .object:
            guard let data = try? JSONEncoder().encode(value),
                  let text = String(data: data, encoding: .utf8) else { return "" }
            return text
        }
    }

    private static func jsonDouble(_ value: JSONValue?) -> Double? {
        guard let value else { return nil }
        switch value {
        case .double(let d): return d
        case .int(let i): return Double(i)
        case .string(let s): return Double(s)
        default: return nil
        }
    }

    private static func jsonInt(_ value: JSONValue?) -> Int? {
        guard let value else { return nil }
        switch value {
        case .int(let i): return i
        case .double(let d): return Int(d)
        case .string(let s): return Int(s)
        default: return nil
        }
    }

    private static func projectEvent(_ e: API.RunEvent) -> NgRunEventInput {
        let hasKind = e.payload["kind"] != nil && e.payload["kind"] != .null
        let scope = jsonString(e.payload["scope"])
        let artifactId = jsonString(e.payload["artifact_id"])
        let message = jsonString(e.payload["message"])
        let error = jsonString(e.payload["error"])
        let text = jsonString(e.payload["text"])
        return NgRunEventInput(
            seq: Int64(e.seq),
            eventType: e.type.rawValue,
            at: e.at,
            state: e.payload["state"]?.stringValue,
            turn: jsonInt(e.payload["turn"]).map(Int64.init),
            reason: e.payload["reason"]?.stringValue,
            scope: scope.isEmpty ? nil : scope,
            artifactId: artifactId.isEmpty ? nil : artifactId,
            message: message.isEmpty ? nil : message,
            error: error.isEmpty ? nil : error,
            subagentId: e.payload["subagent_id"]?.stringValue,
            hasKind: hasKind,
            text: text.isEmpty ? nil : text
        )
    }

    public static func turnByEvent(_ events: [API.RunEvent]) -> [Int: Int] {
        var out: [Int: Int] = [:]
        for pair in ngTurnByEvent(events: events.map(projectEvent)) {
            out[Int(pair.seq)] = Int(pair.turn)
        }
        return out
    }

    public static func finalMessage(_ events: [API.RunEvent]) -> String? {
        ngFinalMessage(events: events.map(projectEvent))
    }

    // MARK: - Build Graph

    public static func buildRunGraph(detail: API.RunDetail, loaded: [API.RunDetail] = []) -> RunGraph {
        _ = loaded
        let input = NgRunDetailInput(
            run: NgRunInput(
                state: detail.run.state.rawValue,
                waitReason: detail.run.waitReason?.rawValue,
                startedAt: detail.run.startedAt,
                endedAt: detail.run.endedAt,
                outcome: detail.run.outcome
            ),
            turns: detail.turns.map { t in
                NgRunTurnInput(
                    seq: Int64(t.seq),
                    trigger: t.trigger.rawValue,
                    status: t.status.rawValue,
                    exitCode: t.exitCode.map(Int64.init),
                    startedAt: t.startedAt,
                    endedAt: t.endedAt,
                    costUsd: jsonDouble(t.usage?["cost_usd"])
                )
            },
            events: detail.events.map(projectEvent),
            subagentJobs: (detail.subagentJobs ?? []).map { j in
                NgSubagentJobInput(
                    id: j.id,
                    batchId: j.batchId?.value,
                    agentType: j.agentType.rawValue,
                    role: j.role,
                    reason: j.reason,
                    requestedTier: j.requestedTier,
                    tier: j.tier,
                    model: j.model,
                    effort: j.effort,
                    status: j.status.rawValue,
                    toolCalls: Int64(j.toolCalls),
                    inputTokens: Int64(j.inputTokens),
                    outputTokens: Int64(j.outputTokens),
                    cachedTokens: Int64(j.cachedTokens),
                    costUsd: j.costUsd?.value,
                    createdAt: j.createdAt,
                    startedAt: j.startedAt?.value,
                    completedAt: j.completedAt?.value,
                    prompt: j.prompt,
                    resultText: j.resultText,
                    error: j.error
                )
            }
        )
        return RunGraph(ngBuildRunGraph(detail: input))
    }

    // MARK: - Column & Branch Layout

    public static func groupStatus(_ turns: [TurnNode]) -> NodeStatus {
        NodeStatus(ngGroupStatus(turns: turns.map(\.ngValue)))
    }

    public static func layoutRunGraph(
        _ graph: RunGraph,
        expanded: Set<String> = [],
        keep: Set<String> = [],
        threshold: Int = groupThreshold
    ) -> GraphLayout {
        GraphLayout(ngLayoutRunGraph(
            graph: graph.ngValue,
            expanded: Array(expanded),
            keep: Array(keep),
            threshold: Int64(threshold)
        ))
    }

    public static func labels(for item: MainItem) -> ItemLabels {
        ItemLabels(ngRunGraphMainLabels(item: item.ngValue))
    }

    public static func labels(for item: BranchItem) -> ItemLabels {
        ItemLabels(ngRunGraphBranchLabels(item: item.ngValue))
    }

    public static func labels(for node: GraphNode) -> ItemLabels {
        ItemLabels(ngRunGraphNodeLabels(node: node.ngValue))
    }

    /// Builds a `NodeGraphDocument` using deterministic lane positions matching the web's RunGraphView.
    public static func buildDocument(from layout: GraphLayout, selectedId: String? = nil) -> NodeGraphDocument {
        NodeGraphDocument(ngRunGraphBuildDocument(layout: layout.ngValue, selectedId: selectedId))
    }

    /// Exports the laid-out run graph to an `ELKGraph` for `ELKLayoutEngine`.
    public static func toELKGraph(from layout: GraphLayout) -> ELKGraph {
        let doc = buildDocument(from: layout)
        let elkNodes = doc.nodes.map { ELKNode(id: $0.id, width: $0.frame.size.width, height: $0.frame.size.height) }
        let elkEdges = doc.edges.map { ELKEdge(id: $0.id, sources: [$0.from], targets: [$0.to]) }
        return ELKGraph(id: "run-graph", layoutOptions: ELKGraph.defaultLayeredOptions, children: elkNodes, edges: elkEdges)
    }
}

// MARK: - Rust FFI Adapters (VesperClient)

private extension RunGraphLogic.NodeStatus {
    var ngValue: NgNodeStatus {
        switch self {
        case .pending: .pending
        case .running: .running
        case .waiting: .waiting
        case .done: .done
        case .failed: .failed
        case .cancelled: .cancelled
        }
    }
    init(_ ng: NgNodeStatus) {
        switch ng {
        case .pending: self = .pending
        case .running: self = .running
        case .waiting: self = .waiting
        case .done: self = .done
        case .failed: self = .failed
        case .cancelled: self = .cancelled
        }
    }
}

private extension RunGraphLogic.GateKind {
    var ngValue: NgGateKind {
        switch self {
        case .approval: .approval
        case .humanReply: .humanReply
        case .mockupReview: .mockupReview
        }
    }
    init(_ ng: NgGateKind) {
        switch ng {
        case .approval: self = .approval
        case .humanReply: self = .humanReply
        case .mockupReview: self = .mockupReview
        }
    }
}

private extension RunGraphLogic.GateState {
    var ngValue: NgGateState {
        switch self {
        case .pending: .pending
        case .resolved: .resolved
        }
    }
    init(_ ng: NgGateState) {
        switch ng {
        case .pending: self = .pending
        case .resolved: self = .resolved
        }
    }
}

private extension RunGraphLogic.SubagentFlag {
    var ngValue: NgSubagentFlag {
        switch self {
        case .capped: .capped
        case .spinning: .spinning
        case .queueBound: .queueBound
        case .serial: .serial
        case .failed: .failed
        }
    }
    init(_ ng: NgSubagentFlag) {
        switch ng {
        case .capped: self = .capped
        case .spinning: self = .spinning
        case .queueBound: self = .queueBound
        case .serial: self = .serial
        case .failed: self = .failed
        }
    }
}

private extension RunGraphLogic.TurnNode {
    var ngValue: NgTurnNode {
        NgTurnNode(
            id: id, turn: Int64(turn), trigger: trigger, status: status.ngValue,
            startedAt: startedAt, endedAt: endedAt, durationMs: durationMs, costUsd: costUsd
        )
    }
    init(_ ng: NgTurnNode) {
        self.init(
            id: ng.id, turn: Int(ng.turn), trigger: ng.trigger, status: .init(ng.status),
            startedAt: ng.startedAt, endedAt: ng.endedAt, durationMs: ng.durationMs, costUsd: ng.costUsd
        )
    }
}

private extension RunGraphLogic.SubagentNode {
    var ngValue: NgSubagentNode {
        NgSubagentNode(
            id: id, runId: runId, agent: agent, status: status.ngValue,
            costUsd: costUsd, depth: Int64(depth), childCount: Int64(childCount), expanded: expanded
        )
    }
    init(_ ng: NgSubagentNode) {
        self.init(
            id: ng.id, runId: ng.runId, agent: ng.agent, status: .init(ng.status),
            costUsd: ng.costUsd, depth: Int(ng.depth), childCount: Int(ng.childCount), expanded: ng.expanded
        )
    }
}

private extension RunGraphLogic.SubagentJobNode {
    var ngValue: NgSubagentJobNode {
        NgSubagentJobNode(
            id: id, jobId: jobId, turn: Int64(turn), batchId: batchId, batchSize: Int64(batchSize),
            agentType: agentType, role: role, reason: reason, requestedTier: requestedTier, tier: tier,
            model: model, effort: effort, status: status.ngValue, toolCalls: Int64(toolCalls),
            inputTokens: Int64(inputTokens), outputTokens: Int64(outputTokens), cachedTokens: Int64(cachedTokens),
            costUsd: costUsd, createdAt: createdAt, startedAt: startedAt, completedAt: completedAt,
            queuedMs: queuedMs, durationMs: durationMs, prompt: prompt, resultText: resultText,
            error: error, flags: flags.map(\.ngValue)
        )
    }
    init(_ ng: NgSubagentJobNode) {
        self.init(
            id: ng.id, jobId: ng.jobId, turn: Int(ng.turn), batchId: ng.batchId, batchSize: Int(ng.batchSize),
            agentType: ng.agentType, role: ng.role, reason: ng.reason, requestedTier: ng.requestedTier, tier: ng.tier,
            model: ng.model, effort: ng.effort, status: .init(ng.status), toolCalls: Int(ng.toolCalls),
            inputTokens: Int(ng.inputTokens), outputTokens: Int(ng.outputTokens), cachedTokens: Int(ng.cachedTokens),
            costUsd: ng.costUsd, createdAt: ng.createdAt, startedAt: ng.startedAt, completedAt: ng.completedAt,
            queuedMs: ng.queuedMs, durationMs: ng.durationMs, prompt: ng.prompt, resultText: ng.resultText,
            error: ng.error, flags: ng.flags.map(RunGraphLogic.SubagentFlag.init)
        )
    }
}

private extension RunGraphLogic.GateNode {
    var ngValue: NgGateNode {
        NgGateNode(id: id, gate: gate.ngValue, state: state.ngValue, afterTurn: Int64(afterTurn), detail: detail)
    }
    init(_ ng: NgGateNode) {
        self.init(id: ng.id, gate: .init(ng.gate), state: .init(ng.state), afterTurn: Int(ng.afterTurn), detail: ng.detail)
    }
}

private extension RunGraphLogic.ErrorNode {
    var ngValue: NgErrorNode {
        NgErrorNode(id: id, turn: Int64(turn), seq: Int64(seq), message: message)
    }
    init(_ ng: NgErrorNode) {
        self.init(id: ng.id, turn: Int(ng.turn), seq: Int(ng.seq), message: ng.message)
    }
}

private extension RunGraphLogic.OutcomeNode {
    var ngValue: NgOutcomeNode {
        NgOutcomeNode(id: id, status: status.ngValue, text: text)
    }
    init(_ ng: NgOutcomeNode) {
        self.init(id: ng.id, status: .init(ng.status), text: ng.text)
    }
}

private extension RunGraphLogic.GraphNode {
    var ngValue: NgRunGraphNode {
        switch self {
        case .turn(let n): .turn(node: n.ngValue)
        case .subagentRun(let n): .subagentRun(node: n.ngValue)
        case .subagentJob(let n): .subagentJob(node: n.ngValue)
        case .gate(let n): .gate(node: n.ngValue)
        case .error(let n): .error(node: n.ngValue)
        case .outcome(let n): .outcome(node: n.ngValue)
        }
    }
    init(_ ng: NgRunGraphNode) {
        switch ng {
        case .turn(let n): self = .turn(.init(n))
        case .subagentRun(let n): self = .subagentRun(.init(n))
        case .subagentJob(let n): self = .subagentJob(.init(n))
        case .gate(let n): self = .gate(.init(n))
        case .error(let n): self = .error(.init(n))
        case .outcome(let n): self = .outcome(.init(n))
        }
    }
}

private extension RunGraphLogic.EdgeKind {
    var ngValue: NgEdgeKind {
        switch self {
        case .sequence: .sequence
        case .delegation: .delegation
        case .resume: .resume
        }
    }
    init(_ ng: NgEdgeKind) {
        switch ng {
        case .sequence: self = .sequence
        case .delegation: self = .delegation
        case .resume: self = .resume
        }
    }
}

private extension RunGraphLogic.GraphEdge {
    var ngValue: NgRunGraphEdge {
        NgRunGraphEdge(id: id, kind: kind.ngValue, from: from, to: to)
    }
    init(_ ng: NgRunGraphEdge) {
        self.init(id: ng.id, kind: .init(ng.kind), from: ng.from, to: ng.to)
    }
}

private extension RunGraphLogic.RunGraph {
    var ngValue: NgRunGraph {
        NgRunGraph(nodes: nodes.map(\.ngValue), edges: edges.map(\.ngValue))
    }
    init(_ ng: NgRunGraph) {
        self.init(nodes: ng.nodes.map(RunGraphLogic.GraphNode.init), edges: ng.edges.map(RunGraphLogic.GraphEdge.init))
    }
}

private extension RunGraphLogic.GroupItem {
    var ngValue: NgGroupItem {
        NgGroupItem(id: id, turns: turns.map(\.ngValue), status: status.ngValue)
    }
    init(_ ng: NgGroupItem) {
        self.init(id: ng.id, turns: ng.turns.map(RunGraphLogic.TurnNode.init), status: .init(ng.status))
    }
}

private extension RunGraphLogic.MainItem {
    var ngValue: NgMainItem {
        switch self {
        case .node(let n): .node(node: n.ngValue)
        case .group(let g): .group(group: g.ngValue)
        }
    }
    init(_ ng: NgMainItem) {
        switch ng {
        case .node(let n): self = .node(.init(n))
        case .group(let g): self = .group(.init(g))
        }
    }
}

private extension RunGraphLogic.BranchItem {
    var ngValue: NgBranchItem {
        switch self {
        case .node(let n, let d): .node(node: n.ngValue, depth: Int64(d))
        case .more(let id, let parent, let count, let d): .more(id: id, parent: parent, count: Int64(count), depth: Int64(d))
        }
    }
    init(_ ng: NgBranchItem) {
        switch ng {
        case .node(let n, let d): self = .node(.init(n), depth: Int(d))
        case .more(let id, let parent, let count, let d): self = .more(id: id, parent: parent, count: Int(count), depth: Int(d))
        }
    }
}

private extension RunGraphLogic.Column {
    var ngValue: NgColumn {
        NgColumn(main: main.ngValue, branch: branch.map(\.ngValue))
    }
    init(_ ng: NgColumn) {
        self.init(main: .init(ng.main), branch: ng.branch.map(RunGraphLogic.BranchItem.init))
    }
}

private extension RunGraphLogic.GraphLayout {
    var ngValue: NgRunGraphLayout {
        NgRunGraphLayout(columns: columns.map(\.ngValue), turnCount: Int64(turnCount))
    }
    init(_ ng: NgRunGraphLayout) {
        self.init(columns: ng.columns.map(RunGraphLogic.Column.init), turnCount: Int(ng.turnCount))
    }
}

private extension RunGraphLogic.ItemLabels {
    init(_ ng: NgItemLabels) {
        self.init(title: ng.title, subtitle: ng.subtitle, status: .init(ng.status))
    }
}
