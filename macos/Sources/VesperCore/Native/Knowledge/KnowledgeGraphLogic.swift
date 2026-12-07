import Foundation
import VesperClient

// MARK: - Graph Layout & Render Models

public typealias KnowledgeGraphInputNode = KlGraphInputNode

extension KlGraphInputNode: Codable {
    private enum CodingKeys: String, CodingKey { case id, group }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(id: try c.decode(String.self, forKey: .id), group: try c.decode(String.self, forKey: .group))
    }
    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(group, forKey: .group)
    }
}

public typealias KnowledgeGraphInputLink = KlGraphInputLink

extension KlGraphInputLink: Codable {
    private enum CodingKeys: String, CodingKey { case source, target }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(source: try c.decode(String.self, forKey: .source), target: try c.decode(String.self, forKey: .target))
    }
    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(source, forKey: .source)
        try c.encode(target, forKey: .target)
    }
}

public typealias KnowledgeGraphPlacedNode = KlGraphPlacedNode

extension KlGraphPlacedNode: Identifiable, Codable {
    private enum CodingKeys: String, CodingKey { case id, x, y, degree }

    public init(id: String, x: Double, y: Double, degree: Int) {
        self.init(id: id, x: x, y: y, degree: Int64(degree))
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            id: try c.decode(String.self, forKey: .id),
            x: try c.decode(Double.self, forKey: .x),
            y: try c.decode(Double.self, forKey: .y),
            degree: try c.decode(Int64.self, forKey: .degree)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(x, forKey: .x)
        try c.encode(y, forKey: .y)
        try c.encode(degree, forKey: .degree)
    }
}

public typealias KnowledgeGraphBounds = KlGraphBounds

extension KlGraphBounds: Codable {
    private enum CodingKeys: String, CodingKey { case x, y, width, height }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            x: try c.decode(Double.self, forKey: .x),
            y: try c.decode(Double.self, forKey: .y),
            width: try c.decode(Double.self, forKey: .width),
            height: try c.decode(Double.self, forKey: .height)
        )
    }
    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(x, forKey: .x)
        try c.encode(y, forKey: .y)
        try c.encode(width, forKey: .width)
        try c.encode(height, forKey: .height)
    }
}

public typealias KnowledgeGraphGroup = KlGraphGroup

extension KlGraphGroup: Identifiable, Codable {
    public var id: String { name }

    private enum CodingKeys: String, CodingKey { case name, colorHex, count }

    public init(name: String, colorHex: String, count: Int) {
        self.init(name: name, colorHex: colorHex, count: Int64(count))
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            name: try c.decode(String.self, forKey: .name),
            colorHex: try c.decode(String.self, forKey: .colorHex),
            count: try c.decode(Int64.self, forKey: .count)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(name, forKey: .name)
        try c.encode(colorHex, forKey: .colorHex)
        try c.encode(count, forKey: .count)
    }
}

public typealias KnowledgeGraphScope = KlGraphScope

extension KlGraphScope: RawRepresentable, CaseIterable, Identifiable {
    public static let allCases: [KlGraphScope] = [.global, .local]

    public var rawValue: String {
        switch self {
        case .global: "Global"
        case .local: "Local"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "Global": self = .global
        case "Local": self = .local
        default: return nil
        }
    }

    public var id: String { rawValue }
}

public struct KnowledgeGraphFilter: Sendable, Equatable {
    public var search: String
    public var showOrphans: Bool
    public var showUnresolved: Bool
    public var includeAgent: Bool
    public var audience: KnowledgeAudience?
    public var scope: KnowledgeGraphScope
    public var focusPageId: String?
    public var hops: Int

    public init(
        search: String = "",
        showOrphans: Bool = true,
        showUnresolved: Bool = false,
        includeAgent: Bool = false,
        audience: KnowledgeAudience? = nil,
        scope: KnowledgeGraphScope = .global,
        focusPageId: String? = nil,
        hops: Int = 1
    ) {
        self.search = search
        self.showOrphans = showOrphans
        self.showUnresolved = showUnresolved
        self.includeAgent = includeAgent
        self.audience = audience
        self.scope = scope
        self.focusPageId = focusPageId
        self.hops = max(1, min(3, hops))
    }
}

public typealias KnowledgeGraphViewport = KlGraphViewport

extension KlGraphViewport: Codable {
    public static let minScale: Double = 0.3
    public static let maxScale: Double = 6.0

    private enum CodingKeys: String, CodingKey { case panX, panY, scale }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            panX: try c.decode(Double.self, forKey: .panX),
            panY: try c.decode(Double.self, forKey: .panY),
            scale: Self.clampScale(try c.decode(Double.self, forKey: .scale))
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(panX, forKey: .panX)
        try c.encode(panY, forKey: .panY)
        try c.encode(scale, forKey: .scale)
    }

    public static func clampScale(_ value: Double) -> Double {
        min(maxScale, max(minScale, value))
    }

    public func zoomed(by factor: Double) -> KnowledgeGraphViewport {
        KnowledgeGraphViewport(panX: panX, panY: panY, scale: Self.clampScale(scale * factor))
    }

    /// Zooms by `factor` keeping the world point under screen `(anchorX, anchorY)` stationary.
    public func zoomed(
        by factor: Double,
        aroundX anchorX: Double,
        aroundY anchorY: Double,
        bounds: KnowledgeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> KnowledgeGraphViewport {
        klGraphViewportZoomAround(
            viewport: self,
            factor: factor,
            anchorX: anchorX,
            anchorY: anchorY,
            bounds: bounds,
            canvasWidth: canvasWidth,
            canvasHeight: canvasHeight
        )
    }

    public func panned(
        deltaX: Double,
        deltaY: Double,
        canvasWidth: Double,
        canvasHeight: Double,
        bounds: KnowledgeGraphBounds
    ) -> KnowledgeGraphViewport {
        klGraphViewportPan(
            viewport: self,
            deltaX: deltaX,
            deltaY: deltaY,
            canvasWidth: canvasWidth,
            canvasHeight: canvasHeight,
            bounds: bounds
        )
    }

    public func reset() -> KnowledgeGraphViewport {
        KnowledgeGraphViewport(panX: 0, panY: 0, scale: 1)
    }

    public func unitSize(for bounds: KnowledgeGraphBounds) -> Double {
        let w = bounds.width / scale
        let h = bounds.height / scale
        return max(w, h * 1.6) / 1200.0
    }

    public func worldToScreen(
        x: Double,
        y: Double,
        bounds: KnowledgeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> (x: Double, y: Double) {
        let pt = klGraphViewportWorldToScreen(
            viewport: self,
            x: x,
            y: y,
            bounds: bounds,
            canvasWidth: canvasWidth,
            canvasHeight: canvasHeight
        )
        return (pt.x, pt.y)
    }

    public func screenToWorld(
        x: Double,
        y: Double,
        bounds: KnowledgeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> (x: Double, y: Double) {
        let pt = klGraphViewportScreenToWorld(
            viewport: self,
            x: x,
            y: y,
            bounds: bounds,
            canvasWidth: canvasWidth,
            canvasHeight: canvasHeight
        )
        return (pt.x, pt.y)
    }

    public static func pixelsPerWorldUnit(
        bounds: KnowledgeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double,
        scale: Double
    ) -> Double {
        klGraphViewportPpu(bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight, scale: scale)
    }
}

public struct KnowledgeGraphRenderNode: Sendable, Equatable, Identifiable {
    public var id: String
    public var title: String
    public var path: String
    public var group: String
    public var audience: KnowledgeAudience
    public var isUnresolved: Bool
    public var x: Double
    public var y: Double
    public var degree: Int
    public var radius: Double
    public var colorHex: String?
    public var isDimmed: Bool
    public var isHighlighted: Bool
    public var showLabel: Bool

    public init(
        id: String,
        title: String,
        path: String,
        group: String,
        audience: KnowledgeAudience,
        isUnresolved: Bool,
        x: Double,
        y: Double,
        degree: Int,
        radius: Double,
        colorHex: String?,
        isDimmed: Bool,
        isHighlighted: Bool,
        showLabel: Bool
    ) {
        self.id = id
        self.title = title
        self.path = path
        self.group = group
        self.audience = audience
        self.isUnresolved = isUnresolved
        self.x = x
        self.y = y
        self.degree = degree
        self.radius = radius
        self.colorHex = colorHex
        self.isDimmed = isDimmed
        self.isHighlighted = isHighlighted
        self.showLabel = showLabel
    }
}

public typealias KnowledgeGraphRenderEdge = KlGraphRenderEdge

extension KlGraphRenderEdge: Codable {
    private enum CodingKeys: String, CodingKey {
        case source, target, isUnresolved, isHighlighted, isDimmed
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            source: try c.decode(String.self, forKey: .source),
            target: try c.decode(String.self, forKey: .target),
            isUnresolved: try c.decode(Bool.self, forKey: .isUnresolved),
            isHighlighted: try c.decode(Bool.self, forKey: .isHighlighted),
            isDimmed: try c.decode(Bool.self, forKey: .isDimmed)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(source, forKey: .source)
        try c.encode(target, forKey: .target)
        try c.encode(isUnresolved, forKey: .isUnresolved)
        try c.encode(isHighlighted, forKey: .isHighlighted)
        try c.encode(isDimmed, forKey: .isDimmed)
    }
}

public struct KnowledgeGraphSnapshot: Sendable, Equatable {
    public var placed: [KnowledgeGraphPlacedNode]
    public var nodes: [KnowledgeGraphRenderNode]
    public var edges: [KnowledgeGraphRenderEdge]
    public var groups: [KnowledgeGraphGroup]
    public var bounds: KnowledgeGraphBounds
    public var unresolvedCount: Int
    public var totalLinkCount: Int

    public init(
        placed: [KnowledgeGraphPlacedNode] = [],
        nodes: [KnowledgeGraphRenderNode] = [],
        edges: [KnowledgeGraphRenderEdge] = [],
        groups: [KnowledgeGraphGroup] = [],
        bounds: KnowledgeGraphBounds = KnowledgeGraphBounds(x: -100, y: -100, width: 200, height: 200),
        unresolvedCount: Int = 0,
        totalLinkCount: Int = 0
    ) {
        self.placed = placed
        self.nodes = nodes
        self.edges = edges
        self.groups = groups
        self.bounds = bounds
        self.unresolvedCount = unresolvedCount
        self.totalLinkCount = totalLinkCount
    }
}

// MARK: - Deterministic Force Layout & Graph Filtering

public enum KnowledgeGraphLogic: Sendable {
    public static let paletteHex: [String] = [
        "#9B8CFF", "#3FC1B0", "#F0BF4C", "#4EA7FC",
        "#F48A98", "#F59E5B", "#6FCF97", "#C89BFF",
    ]
    public static let fallbackColorHex = "#5E5B6E"
    public static let unresolvedNodePrefix = "unresolved:"

    /// Deterministic force layout matching `web/lib/knowledge-graph.ts`.
    public static func layoutGraph(
        nodes: [KnowledgeGraphInputNode],
        links: [KnowledgeGraphInputLink],
        iterations: Int = 220
    ) -> [KnowledgeGraphPlacedNode] {
        klGraphLayout(nodes: nodes, links: links, iterations: UInt32(max(0, iterations)))
    }

    public static func bounds(of placed: [KnowledgeGraphPlacedNode], margin: Double = 60) -> KnowledgeGraphBounds {
        klGraphBounds(placed: placed, margin: margin)
    }

    public static func groupName(for path: String) -> String {
        klGraphGroupName(path: path)
    }

    /// Breadth-first neighborhood of `nodeId` within `hops` undirected steps.
    public static func neighborhood(
        of nodeId: String,
        edges: [KnowledgeGraphInputLink],
        hops: Int = 1
    ) -> Set<String> {
        Set(klGraphNeighborhood(nodeId: nodeId, edges: edges, hops: UInt32(max(0, hops))))
    }

    /// Builds a filtered, laid-out graph snapshot ready for SwiftUI `Canvas` rendering.
    public static func buildSnapshot(
        network: KnowledgeNetwork,
        filter: KnowledgeGraphFilter,
        hoveredNodeId: String? = nil,
        selectedNodeId: String? = nil,
        viewport: KnowledgeGraphViewport = KnowledgeGraphViewport(),
        iterations: Int = 220
    ) -> KnowledgeGraphSnapshot {
        let snap = klGraphBuildSnapshot(
            nodes: network.nodes.map { KlGraphNetworkNode(id: $0.id, title: $0.title, path: $0.path, audience: $0.audience.rawValue) },
            links: network.links.map { KlGraphNetworkLink(source: $0.source, target: $0.target, unresolved: $0.unresolved) },
            filter: KlGraphFilterInput(
                search: filter.search,
                showOrphans: filter.showOrphans,
                showUnresolved: filter.showUnresolved,
                includeAgent: filter.includeAgent,
                audience: filter.audience?.rawValue,
                scope: filter.scope,
                focusPageId: filter.focusPageId,
                hops: Int64(filter.hops)
            ),
            hoveredNodeId: hoveredNodeId,
            selectedNodeId: selectedNodeId,
            viewport: viewport,
            iterations: UInt32(max(0, iterations))
        )
        let renderNodes = snap.nodes.map { n in
            KnowledgeGraphRenderNode(
                id: n.id,
                title: n.title,
                path: n.path,
                group: n.group,
                audience: KnowledgeAudience(rawValue: n.audience) ?? .private,
                isUnresolved: n.isUnresolved,
                x: n.x,
                y: n.y,
                degree: Int(n.degree),
                radius: n.radius,
                colorHex: n.colorHex,
                isDimmed: n.isDimmed,
                isHighlighted: n.isHighlighted,
                showLabel: n.showLabel
            )
        }
        return KnowledgeGraphSnapshot(
            placed: snap.placed,
            nodes: renderNodes,
            edges: snap.edges,
            groups: snap.groups,
            bounds: snap.bounds,
            unresolvedCount: Int(snap.unresolvedCount),
            totalLinkCount: Int(snap.totalLinkCount)
        )
    }

    /// Returns a compact, degree-scaled world radius so dense clusters stay readable.
    public static func nodeRadius(degree: Int, unit: Double) -> Double {
        klGraphNodeRadius(degree: Int64(degree), unit: unit)
    }

    /// Returns a smooth 0...1 label opacity based on zoom scale, graph size, and node importance.
    public static func labelOpacity(
        scale: Double,
        nodeCount: Int,
        degree: Int,
        isFocused: Bool,
        matchesSearch: Bool,
        hasSearch: Bool
    ) -> Double {
        klGraphLabelOpacity(
            scale: scale,
            nodeCount: UInt32(max(0, nodeCount)),
            degree: Int64(degree),
            isFocused: isFocused,
            matchesSearch: matchesSearch,
            hasSearch: hasSearch
        )
    }

    /// Runs one incremental force-directed relaxation step on `nodes` in place,
    /// keeping `pinnedNodeId` fixed (e.g. while the user drags it).
    @discardableResult
    public static func relaxStep(
        nodes: inout [KnowledgeGraphRenderNode],
        edges: [KnowledgeGraphRenderEdge],
        pinnedNodeId: String?,
        alpha: Double = 0.35
    ) -> Double {
        let res = klGraphRelaxStep(
            nodes: nodes.map { KlGraphRelaxNode(id: $0.id, x: $0.x, y: $0.y) },
            edges: edges.map { KlGraphRelaxEdge(source: $0.source, target: $0.target) },
            pinnedNodeId: pinnedNodeId,
            alpha: alpha
        )
        let count = min(nodes.count, res.nodes.count)
        for i in 0..<count {
            nodes[i].x = res.nodes[i].x
            nodes[i].y = res.nodes[i].y
        }
        return res.maxDisplacement
    }

    /// Returns the closest node whose hit circle contains `worldPoint`, preferring higher-degree nodes on ties.
    public static func hitTest(
        worldPoint: (x: Double, y: Double),
        nodes: [KnowledgeGraphRenderNode],
        minHitRadius: Double = 8.0
    ) -> KnowledgeGraphRenderNode? {
        guard let id = klGraphHitTest(
            worldX: worldPoint.x,
            worldY: worldPoint.y,
            nodes: nodes.map { KlGraphHitTestNode(id: $0.id, x: $0.x, y: $0.y, radius: $0.radius, degree: Int64($0.degree)) },
            minHitRadius: minHitRadius
        ) else { return nil }
        return nodes.first { $0.id == id }
    }
}
