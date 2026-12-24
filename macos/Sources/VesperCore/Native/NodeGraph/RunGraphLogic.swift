import Foundation
import VesperClient

/// Pure Swift run-graph model and layout.
/// Builds a DAG of turns, human gates, errors, delegated runs, and outcome from `API.RunDetail`,
/// lays it out into columns/branches, and exports both `NodeGraphDocument` and `ELKGraph`.
public enum RunGraphLogic {
    // MARK: - Graph Model

    public typealias GraphNode = NgRunGraphNode
    public typealias RunGraph = NgRunGraph

    // MARK: - Layout Model

    public typealias MainItem = NgMainItem
    public typealias BranchItem = NgBranchItem
    public typealias Column = NgColumn
    public typealias GraphLayout = NgRunGraphLayout
    public typealias ItemLabels = NgItemLabels

    // MARK: - Helpers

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
        return ngBuildRunGraph(detail: input)
    }

    // MARK: - Column & Branch Layout

    public static func labels(for item: MainItem) -> ItemLabels {
        ngRunGraphMainLabels(item: item)
    }

    public static func labels(for item: BranchItem) -> ItemLabels {
        ngRunGraphBranchLabels(item: item)
    }

    public static func labels(for node: GraphNode) -> ItemLabels {
        ngRunGraphNodeLabels(node: node)
    }

    /// Exports the laid-out run graph to an `ELKGraph` for `ELKLayoutEngine`.
    public static func toELKGraph(from layout: GraphLayout) -> ELKGraph {
        let doc = ngRunGraphBuildDocument(layout: layout)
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

extension NgGateKind {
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

extension NgTurnNode: Identifiable {}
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

extension NgRunGraph {
    public init() {
        self.init(nodes: [], edges: [])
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
