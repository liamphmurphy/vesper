import Foundation
import VesperClient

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
