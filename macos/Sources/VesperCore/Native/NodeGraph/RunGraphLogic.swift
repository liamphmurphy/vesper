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

    public typealias NodeStatus = NgNodeStatus
    public typealias GateKind = NgGateKind
    public typealias GateState = NgGateState
    public typealias SubagentNode = NgSubagentNode
    public typealias SubagentFlag = NgSubagentFlag
    public typealias SubagentJobNode = NgSubagentJobNode
    public typealias GateNode = NgGateNode
    public typealias ErrorNode = NgErrorNode
    public typealias OutcomeNode = NgOutcomeNode
    public typealias EdgeKind = NgEdgeKind
    public typealias GraphEdge = NgRunGraphEdge

    /// Kept as a thin Swift shim over `NgTurnNode` because `ChatActivityInspectorView` compares
    /// `turnMap[$0.seq] == t.turn` with `turnMap: [Int: Int]` while `NgTurnNode.turn` is `Int64`.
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

    public typealias GroupItem = NgGroupItem
    public typealias MainItem = NgMainItem
    public typealias BranchItem = NgBranchItem
    public typealias Column = NgColumn
    public typealias GraphLayout = NgRunGraphLayout
    public typealias ItemLabels = NgItemLabels

    // MARK: - Helpers

    public static func runStatus(_ state: String) -> NodeStatus {
        ngRunStatus(state: state)
    }

    public static func subagentJobStatus(_ status: String) -> NodeStatus {
        ngSubagentJobStatus(status: status)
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
        )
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
        ngGroupStatus(turns: turns.map(\.ngValue))
    }

    public static func layoutRunGraph(
        _ graph: RunGraph,
        expanded: Set<String> = [],
        keep: Set<String> = [],
        threshold: Int = groupThreshold
    ) -> GraphLayout {
        ngLayoutRunGraph(
            graph: graph.ngValue,
            expanded: Array(expanded),
            keep: Array(keep),
            threshold: Int64(threshold)
        )
    }

    public static func labels(for item: MainItem) -> ItemLabels {
        ngRunGraphMainLabels(item: item)
    }

    public static func labels(for item: BranchItem) -> ItemLabels {
        ngRunGraphBranchLabels(item: item)
    }

    public static func labels(for node: GraphNode) -> ItemLabels {
        ngRunGraphNodeLabels(node: node.ngValue)
    }

    /// Builds a `NodeGraphDocument` using deterministic lane positions matching the web's RunGraphView.
    public static func buildDocument(from layout: GraphLayout, selectedId: String? = nil) -> NodeGraphDocument {
        ngRunGraphBuildDocument(layout: layout, selectedId: selectedId)
    }

    /// Exports the laid-out run graph to an `ELKGraph` for `ELKLayoutEngine`.
    public static func toELKGraph(from layout: GraphLayout) -> ELKGraph {
        let doc = buildDocument(from: layout)
        let elkNodes = doc.nodes.map { ELKNode(id: $0.id, width: $0.frame.size.width, height: $0.frame.size.height) }
        let elkEdges = doc.edges.map { ELKEdge(id: $0.id, sources: [$0.from], targets: [$0.to]) }
        return ELKGraph(id: "run-graph", layoutOptions: ELKGraph.defaultLayeredOptions, children: elkNodes, edges: elkEdges)
    }
}

// MARK: - VesperClient Conformances & Helpers

extension NgNodeStatus {
    public var label: String {
        switch self {
        case .pending: "pending"
        case .running: "running"
        case .waiting: "waiting"
        case .done: "done"
        case .failed: "failed"
        case .cancelled: "cancelled"
        }
    }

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

extension NgGateKind: CaseIterable {
    public static let allCases: [NgGateKind] = [.approval, .humanReply, .mockupReview]

    public var label: String {
        switch self {
        case .approval: "Approval"
        case .humanReply: "Reply"
        case .mockupReview: "Mockup review"
        }
    }
}

extension NgGateState {
    public var rawValue: String {
        switch self {
        case .pending: "pending"
        case .resolved: "resolved"
        }
    }
}

extension NgSubagentFlag {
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

extension NgSubagentNode: Identifiable {}
extension NgSubagentJobNode: Identifiable {}
extension NgGateNode: Identifiable {}
extension NgErrorNode: Identifiable {}
extension NgOutcomeNode: Identifiable {}
extension NgRunGraphEdge: Identifiable {}
extension NgGroupItem: Identifiable {}

extension NgRunGraphNode: Identifiable {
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

extension NgMainItem: Identifiable {
    public var id: String {
        switch self {
        case .node(let n): n.id
        case .group(let g): g.id
        }
    }
}

extension NgBranchItem: Identifiable {
    public var id: String {
        switch self {
        case .node(let n, _): n.id
        case .more(let id, _, _, _): id
        }
    }

    public var depth: Int {
        switch self {
        case .node(_, let d): Int(d)
        case .more(_, _, _, let d): Int(d)
        }
    }
}

// MARK: - TurnNode / GraphNode / RunGraph Shim Adapters

private extension RunGraphLogic.TurnNode {
    var ngValue: NgTurnNode {
        NgTurnNode(
            id: id, turn: Int64(turn), trigger: trigger, status: status,
            startedAt: startedAt, endedAt: endedAt, durationMs: durationMs, costUsd: costUsd
        )
    }

    init(_ ng: NgTurnNode) {
        self.init(
            id: ng.id, turn: Int(ng.turn), trigger: ng.trigger, status: ng.status,
            startedAt: ng.startedAt, endedAt: ng.endedAt, durationMs: ng.durationMs, costUsd: ng.costUsd
        )
    }
}

private extension RunGraphLogic.GraphNode {
    var ngValue: NgRunGraphNode {
        switch self {
        case .turn(let n): .turn(node: n.ngValue)
        case .subagentRun(let n): .subagentRun(node: n)
        case .subagentJob(let n): .subagentJob(node: n)
        case .gate(let n): .gate(node: n)
        case .error(let n): .error(node: n)
        case .outcome(let n): .outcome(node: n)
        }
    }

    init(_ ng: NgRunGraphNode) {
        switch ng {
        case .turn(let n): self = .turn(.init(n))
        case .subagentRun(let n): self = .subagentRun(n)
        case .subagentJob(let n): self = .subagentJob(n)
        case .gate(let n): self = .gate(n)
        case .error(let n): self = .error(n)
        case .outcome(let n): self = .outcome(n)
        }
    }
}

private extension RunGraphLogic.RunGraph {
    var ngValue: NgRunGraph {
        NgRunGraph(nodes: nodes.map(\.ngValue), edges: edges)
    }

    init(_ ng: NgRunGraph) {
        self.init(nodes: ng.nodes.map(RunGraphLogic.GraphNode.init), edges: ng.edges)
    }
}
