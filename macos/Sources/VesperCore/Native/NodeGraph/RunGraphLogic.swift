import Foundation
import VesperClient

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
