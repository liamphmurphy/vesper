import Foundation
import VesperClient

// MARK: - Platform-Neutral Geometry

public typealias GraphPoint = NgPoint
public typealias GraphSize = NgSize
public typealias GraphRect = NgRect

extension NgPoint {
    public static let zero = NgPoint(x: 0, y: 0)

    public func distance(to other: GraphPoint) -> Double {
        hypot(x - other.x, y - other.y)
    }
}

extension NgSize {
    public static let zero = NgSize(width: 0, height: 0)
}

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

public typealias NodeGraphViewport = NgViewport

extension NgViewport {
    public static let minScale: Double = 0.25
    public static let maxScale: Double = 2.5

    public init(offset: GraphPoint = .zero, scale: Double = 1.0) {
        self.init(offset: offset, scale: Self.clampScale(scale), velocity: .zero)
    }

    public static func clampScale(_ value: Double) -> Double {
        ngViewportClampScale(value: value)
    }

    public func graphToScreen(_ point: GraphPoint) -> GraphPoint {
        ngViewportGraphToScreen(vp: self, point: point)
    }

    public func screenToGraph(_ point: GraphPoint) -> GraphPoint {
        ngViewportScreenToGraph(vp: self, point: point)
    }

    public mutating func pan(by delta: GraphPoint) {
        offset.x += delta.x
        offset.y += delta.y
    }

    /// Zooms by `factor` while keeping `screenAnchor` stationary on screen.
    public mutating func zoom(factor: Double, around screenAnchor: GraphPoint) {
        self = ngViewportZoom(vp: self, factor: factor, around: screenAnchor)
    }

    public mutating func setZoom(_ newScale: Double, around screenAnchor: GraphPoint) {
        let target = Self.clampScale(newScale)
        zoom(factor: target / scale, around: screenAnchor)
    }

    /// Advances inertial pan momentum; returns true while velocity remains non-trivial.
    @discardableResult
    public mutating func stepMomentum(dt: Double, damping: Double = 0.90) -> Bool {
        let res = ngViewportStepMomentum(vp: self, dt: dt, damping: damping)
        self = res.viewport
        return res.active
    }

    /// Centers and scales `contentBounds` inside `viewportSize` with `padding`.
    public mutating func fitToView(
        contentBounds: GraphRect,
        viewportSize: GraphSize,
        padding: Double = 36,
        maxFitScale: Double = 1.15
    ) {
        self = ngViewportFitToView(
            vp: self,
            contentBounds: contentBounds,
            viewportSize: viewportSize,
            padding: padding,
            maxFitScale: maxFitScale
        )
    }
}

// MARK: - Graph Nodes, Ports, Edges & Document

public typealias NodeGraphPortKind = NgPortKind
public typealias NodeGraphShape = NgShape
public typealias NodeGraphTone = NgTone
public typealias NodeGraphDiffKind = NgDiffKind
public typealias NodeGraphNodeModel = NgNode
public typealias NodeGraphEdgeModel = NgEdge
public typealias NodeGraphHitTarget = NgHitTarget
public typealias NodeGraphDocument = NgDocument

extension NgNode: Identifiable {
    public var inputPortPosition: GraphPoint {
        GraphPoint(x: frame.minX, y: frame.midY)
    }

    public var outputPortPosition: GraphPoint {
        GraphPoint(x: frame.maxX, y: frame.midY)
    }
}

extension NgEdge: Identifiable {}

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

    public func edgePolyline(_ edge: NodeGraphEdgeModel) -> [GraphPoint] {
        if edge.points.count >= 2 { return edge.points }
        guard let source = node(id: edge.from), let target = node(id: edge.to) else { return [] }
        return [source.outputPortPosition, target.inputPortPosition]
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

    public mutating func selectNode(_ id: String?) {
        selectedNodeId = id
        selectedEdgeId = nil
    }

    public mutating func selectEdge(_ id: String?) {
        selectedNodeId = nil
        selectedEdgeId = id
    }

    public mutating func clearSelection() {
        selectedNodeId = nil
        selectedEdgeId = nil
    }

    public mutating func moveNode(id: String, to origin: GraphPoint) {
        guard let idx = nodes.firstIndex(where: { $0.id == id }) else { return }
        nodes[idx].frame.origin = origin
        // Clear cached routed points for incident edges so live rendering follows the dragged node.
        for i in edges.indices where edges[i].from == id || edges[i].to == id {
            edges[i].points = []
        }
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
    public mutating func disconnect(edgeId: String) -> Bool {
        let before = edges.count
        edges.removeAll { $0.id == edgeId }
        if selectedEdgeId == edgeId { selectedEdgeId = nil }
        return edges.count != before
    }

    public mutating func addNode(_ node: NodeGraphNodeModel) {
        nodes.append(node)
        selectNode(node.id)
    }

    @discardableResult
    public mutating func removeNode(id: String) -> Bool {
        guard let existing = node(id: id), existing.deletable else { return false }
        nodes.removeAll { $0.id == id }
        edges.removeAll { $0.from == id || $0.to == id }
        if selectedNodeId == id { selectedNodeId = nil }
        return true
    }

    public func hasPath(from start: String, to goal: String) -> Bool {
        ngDocumentHasPath(doc: self, start: start, goal: goal)
    }

    /// Applies ELK layout output coordinates and edge sections back onto this document.
    public mutating func applyELKLayout(_ layout: ELKGraph) {
        let posById = Dictionary(layout.children.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        for idx in nodes.indices {
            if let laid = posById[nodes[idx].id], let x = laid.x, let y = laid.y {
                nodes[idx].frame = GraphRect(
                    x: x,
                    y: y,
                    width: laid.width ?? nodes[idx].frame.size.width,
                    height: laid.height ?? nodes[idx].frame.size.height
                )
            }
        }
        let edgesById = Dictionary(layout.edges.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        for idx in edges.indices {
            if let laid = edgesById[edges[idx].id], let section = laid.sections?.first {
                edges[idx].points = section.polyline.map { GraphPoint(x: $0.x, y: $0.y) }
            }
        }
    }

    public static func distanceToPolyline(point: GraphPoint, polyline: [GraphPoint]) -> Double {
        ngDistanceToPolyline(point: point, polyline: polyline)
    }

    public static func distanceToSegment(point: GraphPoint, a: GraphPoint, b: GraphPoint) -> Double {
        ngDistanceToSegment(point: point, a: a, b: b)
    }
}
