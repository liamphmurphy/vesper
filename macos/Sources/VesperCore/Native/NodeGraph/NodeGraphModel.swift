import Foundation
import VesperClient

// MARK: - Platform-Neutral Geometry

public struct GraphPoint: Codable, Sendable, Equatable, Hashable {
    public var x: Double
    public var y: Double

    public static let zero = GraphPoint(x: 0, y: 0)

    public init(x: Double, y: Double) {
        self.x = x
        self.y = y
    }

    public func distance(to other: GraphPoint) -> Double {
        hypot(x - other.x, y - other.y)
    }
}

public struct GraphSize: Codable, Sendable, Equatable, Hashable {
    public var width: Double
    public var height: Double

    public static let zero = GraphSize(width: 0, height: 0)

    public init(width: Double, height: Double) {
        self.width = width
        self.height = height
    }
}

public struct GraphRect: Codable, Sendable, Equatable, Hashable {
    public var origin: GraphPoint
    public var size: GraphSize

    public init(origin: GraphPoint, size: GraphSize) {
        self.origin = origin
        self.size = size
    }

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.origin = GraphPoint(x: x, y: y)
        self.size = GraphSize(width: width, height: height)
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

public struct NodeGraphViewport: Codable, Sendable, Equatable {
    public var offset: GraphPoint
    public var scale: Double
    public var velocity: GraphPoint

    public static let minScale: Double = 0.25
    public static let maxScale: Double = 2.5

    public init(offset: GraphPoint = .zero, scale: Double = 1.0, velocity: GraphPoint = .zero) {
        self.offset = offset
        self.scale = Self.clampScale(scale)
        self.velocity = velocity
    }

    public static func clampScale(_ value: Double) -> Double {
        ngViewportClampScale(value: value)
    }

    public func graphToScreen(_ point: GraphPoint) -> GraphPoint {
        GraphPoint(ngViewportGraphToScreen(vp: ngValue, point: point.ngValue))
    }

    public func screenToGraph(_ point: GraphPoint) -> GraphPoint {
        GraphPoint(ngViewportScreenToGraph(vp: ngValue, point: point.ngValue))
    }

    public mutating func pan(by delta: GraphPoint) {
        offset.x += delta.x
        offset.y += delta.y
    }

    /// Zooms by `factor` while keeping `screenAnchor` stationary on screen.
    public mutating func zoom(factor: Double, around screenAnchor: GraphPoint) {
        apply(ngViewportZoom(vp: ngValue, factor: factor, around: screenAnchor.ngValue))
    }

    public mutating func setZoom(_ newScale: Double, around screenAnchor: GraphPoint) {
        let target = Self.clampScale(newScale)
        zoom(factor: target / scale, around: screenAnchor)
    }

    /// Advances inertial pan momentum; returns true while velocity remains non-trivial.
    @discardableResult
    public mutating func stepMomentum(dt: Double, damping: Double = 0.90) -> Bool {
        let res = ngViewportStepMomentum(vp: ngValue, dt: dt, damping: damping)
        apply(res.viewport)
        return res.active
    }

    /// Centers and scales `contentBounds` inside `viewportSize` with `padding`.
    public mutating func fitToView(
        contentBounds: GraphRect,
        viewportSize: GraphSize,
        padding: Double = 36,
        maxFitScale: Double = 1.15
    ) {
        apply(ngViewportFitToView(
            vp: ngValue,
            contentBounds: contentBounds.ngValue,
            viewportSize: viewportSize.ngValue,
            padding: padding,
            maxFitScale: maxFitScale
        ))
    }
}

// MARK: - Graph Nodes, Ports, Edges & Document

public enum NodeGraphPortKind: String, Codable, Sendable, Equatable, Hashable {
    case input
    case output
}

public enum NodeGraphShape: String, Codable, Sendable, Equatable, Hashable {
    case card
    case diamond
    case pill
}

public enum NodeGraphTone: String, Codable, Sendable, Equatable, Hashable {
    case neutral
    case accent
    case done
    case human
    case blocked
}

public enum NodeGraphDiffKind: String, Codable, Sendable, Equatable, Hashable {
    case added
    case changed
    case removed
}

public struct NodeGraphNodeModel: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var eyebrow: String?
    public var title: String
    public var subtitle: String
    public var frame: GraphRect
    public var shape: NodeGraphShape
    public var tone: NodeGraphTone
    public var isLive: Bool
    public var isDashed: Bool
    public var diff: NodeGraphDiffKind?
    public var hasInputPort: Bool
    public var hasOutputPort: Bool
    public var deletable: Bool

    public init(
        id: String,
        eyebrow: String? = nil,
        title: String,
        subtitle: String = "",
        frame: GraphRect,
        shape: NodeGraphShape = .card,
        tone: NodeGraphTone = .neutral,
        isLive: Bool = false,
        isDashed: Bool = false,
        diff: NodeGraphDiffKind? = nil,
        hasInputPort: Bool = true,
        hasOutputPort: Bool = true,
        deletable: Bool = true
    ) {
        self.id = id
        self.eyebrow = eyebrow
        self.title = title
        self.subtitle = subtitle
        self.frame = frame
        self.shape = shape
        self.tone = tone
        self.isLive = isLive
        self.isDashed = isDashed
        self.diff = diff
        self.hasInputPort = hasInputPort
        self.hasOutputPort = hasOutputPort
        self.deletable = deletable
    }

    public var inputPortPosition: GraphPoint {
        GraphPoint(x: frame.minX, y: frame.midY)
    }

    public var outputPortPosition: GraphPoint {
        GraphPoint(x: frame.maxX, y: frame.midY)
    }
}

public struct NodeGraphEdgeModel: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var from: String
    public var to: String
    public var label: String?
    public var tone: NodeGraphTone
    public var isDashed: Bool
    public var points: [GraphPoint]

    public init(
        id: String,
        from: String,
        to: String,
        label: String? = nil,
        tone: NodeGraphTone = .neutral,
        isDashed: Bool = false,
        points: [GraphPoint] = []
    ) {
        self.id = id
        self.from = from
        self.to = to
        self.label = label
        self.tone = tone
        self.isDashed = isDashed
        self.points = points
    }
}

public enum NodeGraphHitTarget: Sendable, Equatable {
    case port(nodeId: String, kind: NodeGraphPortKind)
    case node(id: String)
    case edge(id: String)
    case none
}

/// Platform-neutral editable/viewable graph document with hit-testing, selection, drag-move,
/// cycle-safe connection, and add/delete operations.
public struct NodeGraphDocument: Sendable, Equatable {
    public var nodes: [NodeGraphNodeModel]
    public var edges: [NodeGraphEdgeModel]
    public var selectedNodeId: String?
    public var selectedEdgeId: String?

    public init(
        nodes: [NodeGraphNodeModel] = [],
        edges: [NodeGraphEdgeModel] = [],
        selectedNodeId: String? = nil,
        selectedEdgeId: String? = nil
    ) {
        self.nodes = nodes
        self.edges = edges
        self.selectedNodeId = selectedNodeId
        self.selectedEdgeId = selectedEdgeId
    }

    public var contentBounds: GraphRect? {
        ngDocumentContentBounds(doc: ngValue).map(GraphRect.init)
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
        NodeGraphHitTarget(ngDocumentHitTest(
            doc: ngValue,
            graphPoint: graphPoint.ngValue,
            interactive: interactive,
            portRadius: portRadius,
            edgeTolerance: edgeTolerance
        ))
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
        ngDocumentCanConnect(doc: ngValue, from: from, to: to)
    }

    @discardableResult
    public mutating func connect(from: String, to: String) -> NodeGraphEdgeModel? {
        guard canConnect(from: from, to: to) else { return nil }
        let edge = NodeGraphEdgeModel(id: "\(from)->\(to)", from: from, to: to)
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
        ngDocumentHasPath(doc: ngValue, start: start, goal: goal)
    }

    /// Applies ELK layout output coordinates and edge sections back onto this document.
    public mutating func applyELKLayout(_ layout: ELKGraph) {
        let posById = Dictionary(layout.children.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        for idx in nodes.indices {
            if let laid = posById[nodes[idx].id], let x = laid.x, let y = laid.y {
                nodes[idx].frame = GraphRect(x: x, y: y, width: laid.width, height: laid.height)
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
        ngDistanceToPolyline(point: point.ngValue, polyline: polyline.map(\.ngValue))
    }

    public static func distanceToSegment(point: GraphPoint, a: GraphPoint, b: GraphPoint) -> Double {
        ngDistanceToSegment(point: point.ngValue, a: a.ngValue, b: b.ngValue)
    }
}

// MARK: - Rust FFI Adapters (VesperClient)

extension GraphPoint {
    var ngValue: NgPoint { NgPoint(x: x, y: y) }
    init(_ ng: NgPoint) { self.init(x: ng.x, y: ng.y) }
}

extension GraphSize {
    var ngValue: NgSize { NgSize(width: width, height: height) }
    init(_ ng: NgSize) { self.init(width: ng.width, height: ng.height) }
}

extension GraphRect {
    var ngValue: NgRect { NgRect(origin: origin.ngValue, size: size.ngValue) }
    init(_ ng: NgRect) { self.init(origin: GraphPoint(ng.origin), size: GraphSize(ng.size)) }
}

extension NodeGraphViewport {
    var ngValue: NgViewport { NgViewport(offset: offset.ngValue, scale: scale, velocity: velocity.ngValue) }
    mutating func apply(_ ng: NgViewport) {
        offset = GraphPoint(ng.offset)
        scale = ng.scale
        velocity = GraphPoint(ng.velocity)
    }
}

extension NodeGraphPortKind {
    init(_ ng: NgPortKind) {
        switch ng {
        case .input: self = .input
        case .output: self = .output
        }
    }
}

extension NodeGraphShape {
    var ngValue: NgShape {
        switch self {
        case .card: .card
        case .diamond: .diamond
        case .pill: .pill
        }
    }
    init(_ ng: NgShape) {
        switch ng {
        case .card: self = .card
        case .diamond: self = .diamond
        case .pill: self = .pill
        }
    }
}

extension NodeGraphTone {
    var ngValue: NgTone {
        switch self {
        case .neutral: .neutral
        case .accent: .accent
        case .done: .done
        case .human: .human
        case .blocked: .blocked
        }
    }
    init(_ ng: NgTone) {
        switch ng {
        case .neutral: self = .neutral
        case .accent: self = .accent
        case .done: self = .done
        case .human: self = .human
        case .blocked: self = .blocked
        }
    }
}

extension NodeGraphDiffKind {
    var ngValue: NgDiffKind {
        switch self {
        case .added: .added
        case .changed: .changed
        case .removed: .removed
        }
    }
    init(_ ng: NgDiffKind) {
        switch ng {
        case .added: self = .added
        case .changed: self = .changed
        case .removed: self = .removed
        }
    }
}

extension NodeGraphNodeModel {
    var ngValue: NgNode {
        NgNode(
            id: id,
            eyebrow: eyebrow,
            title: title,
            subtitle: subtitle,
            frame: frame.ngValue,
            shape: shape.ngValue,
            tone: tone.ngValue,
            isLive: isLive,
            isDashed: isDashed,
            diff: diff?.ngValue,
            hasInputPort: hasInputPort,
            hasOutputPort: hasOutputPort,
            deletable: deletable
        )
    }
    init(_ ng: NgNode) {
        self.init(
            id: ng.id,
            eyebrow: ng.eyebrow,
            title: ng.title,
            subtitle: ng.subtitle,
            frame: GraphRect(ng.frame),
            shape: NodeGraphShape(ng.shape),
            tone: NodeGraphTone(ng.tone),
            isLive: ng.isLive,
            isDashed: ng.isDashed,
            diff: ng.diff.map(NodeGraphDiffKind.init),
            hasInputPort: ng.hasInputPort,
            hasOutputPort: ng.hasOutputPort,
            deletable: ng.deletable
        )
    }
}

extension NodeGraphEdgeModel {
    var ngValue: NgEdge {
        NgEdge(
            id: id,
            from: from,
            to: to,
            label: label,
            tone: tone.ngValue,
            isDashed: isDashed,
            points: points.map(\.ngValue)
        )
    }
    init(_ ng: NgEdge) {
        self.init(
            id: ng.id,
            from: ng.from,
            to: ng.to,
            label: ng.label,
            tone: NodeGraphTone(ng.tone),
            isDashed: ng.isDashed,
            points: ng.points.map(GraphPoint.init)
        )
    }
}

extension NodeGraphHitTarget {
    init(_ ng: NgHitTarget) {
        switch ng {
        case .port(let nodeId, let kind): self = .port(nodeId: nodeId, kind: NodeGraphPortKind(kind))
        case .node(let id): self = .node(id: id)
        case .edge(let id): self = .edge(id: id)
        case .none: self = .none
        }
    }
}

extension NodeGraphDocument {
    var ngValue: NgDocument {
        NgDocument(
            nodes: nodes.map(\.ngValue),
            edges: edges.map(\.ngValue),
            selectedNodeId: selectedNodeId,
            selectedEdgeId: selectedEdgeId
        )
    }
    init(_ ng: NgDocument) {
        self.init(
            nodes: ng.nodes.map(NodeGraphNodeModel.init),
            edges: ng.edges.map(NodeGraphEdgeModel.init),
            selectedNodeId: ng.selectedNodeId,
            selectedEdgeId: ng.selectedEdgeId
        )
    }
}
