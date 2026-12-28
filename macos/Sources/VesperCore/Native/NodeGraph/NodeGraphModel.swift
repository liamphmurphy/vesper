import Foundation
import VesperClient

// MARK: - Platform-Neutral Geometry

public typealias GraphPoint = NgPoint
public typealias GraphSize = NgSize
public typealias GraphRect = NgRect

extension NgRect {
    public init(x: Double, y: Double, width: Double, height: Double) {
        self.init(origin: GraphPoint(x: x, y: y), size: GraphSize(width: width, height: height))
    }

    public var minX: Double { origin.x }
    public var minY: Double { origin.y }
    public var maxX: Double { origin.x + size.width }
    public var maxY: Double { origin.y + size.height }
    public var midX: Double { origin.x + size.width * 0.5 }
    public var midY: Double { origin.y + size.height * 0.5 }

    public func contains(_ point: GraphPoint, inset: Double = 0) -> Bool {
        point.x >= minX + inset && point.x <= maxX - inset
            && point.y >= minY + inset && point.y <= maxY - inset
    }

    public func union(_ other: GraphRect) -> GraphRect {
        let x0 = min(minX, other.minX)
        let y0 = min(minY, other.minY)
        let x1 = max(maxX, other.maxX)
        let y1 = max(maxY, other.maxY)
        return GraphRect(x: x0, y: y0, width: max(0, x1 - x0), height: max(0, y1 - y0))
    }
}

// MARK: - Viewport (Pan / Zoom / Momentum / Fit)

public typealias NodeGraphTone = NgTone
public typealias NodeGraphNodeModel = NgNode
public typealias NodeGraphEdgeModel = NgEdge
public typealias NodeGraphHitTarget = NgHitTarget

/// Platform-neutral editable/viewable graph document with hit-testing, selection, drag-move,
/// cycle-safe connection, and add/delete operations.
extension NgDocument {
    public init(nodes: [NodeGraphNodeModel] = [], edges: [NodeGraphEdgeModel] = []) {
        self.init(nodes: nodes, edges: edges, selectedNodeId: nil, selectedEdgeId: nil)
    }

    public var contentBounds: GraphRect? {
        ngDocumentContentBounds(doc: self)
    }

    public func node(id: String) -> NodeGraphNodeModel? {
        nodes.first { $0.id == id }
    }

    /// Hit-tests in priority order: ports (when `interactive`) -> topmost node -> edge.
    public func hitTest(
        graphPoint: GraphPoint,
        interactive: Bool,
        portRadius: Double = 10,
        edgeTolerance: Double = 8
    ) -> NodeGraphHitTarget {
        ngDocumentHitTest(
            doc: self,
            graphPoint: graphPoint,
            interactive: interactive,
            portRadius: portRadius,
            edgeTolerance: edgeTolerance
        )
    }

    /// Returns true if connecting `from -> to` is valid and does not introduce a cycle.
    public func canConnect(from: String, to: String) -> Bool {
        ngDocumentCanConnect(doc: self, from: from, to: to)
    }

    @discardableResult
    public mutating func connect(from: String, to: String) -> NodeGraphEdgeModel? {
        guard canConnect(from: from, to: to) else { return nil }
        let edge = NodeGraphEdgeModel(
            id: "\(from)->\(to)",
            from: from,
            to: to,
            label: nil,
            tone: .neutral,
            isDashed: false,
            points: []
        )
        edges.append(edge)
        return edge
    }

    @discardableResult
    public mutating func removeNode(id: String) -> Bool {
        guard let existing = node(id: id), existing.deletable else { return false }
        nodes.removeAll { $0.id == id }
        edges.removeAll { $0.from == id || $0.to == id }
        if selectedNodeId == id { selectedNodeId = nil }
        return true
    }
}
