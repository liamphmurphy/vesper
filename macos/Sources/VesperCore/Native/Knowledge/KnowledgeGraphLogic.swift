import Foundation
import VesperClient

// MARK: - Graph Layout & Render Models

public typealias KnowledgeGraphInputNode = KlGraphInputNode

public typealias KnowledgeGraphInputLink = KlGraphInputLink

public typealias KnowledgeGraphPlacedNode = KlGraphPlacedNode

extension KlGraphPlacedNode: Identifiable {
    public init(id: String, x: Double, y: Double, degree: Int) {
        self.init(id: id, x: x, y: y, degree: Int64(degree))
    }
}

public typealias KnowledgeGraphBounds = KlGraphBounds

public typealias KnowledgeGraphGroup = KlGraphGroup

extension KlGraphGroup: Identifiable {
    public var id: String { name }

    public init(name: String, colorHex: String, count: Int) {
        self.init(name: name, colorHex: colorHex, count: Int64(count))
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

extension KlGraphViewport {
    public static let minScale: Double = 0.3
    public static let maxScale: Double = 6.0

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

public typealias KnowledgeGraphRenderNode = KlGraphRenderNode

extension KlGraphRenderNode: Identifiable {}

public typealias KnowledgeGraphRenderEdge = KlGraphRenderEdge

public typealias KnowledgeGraphSnapshot = KlGraphSnapshot

extension KlGraphSnapshot {
    public init(
        placed: [KnowledgeGraphPlacedNode] = [],
        nodes: [KnowledgeGraphRenderNode] = [],
        edges: [KnowledgeGraphRenderEdge] = [],
        groups: [KnowledgeGraphGroup] = [],
        bounds: KnowledgeGraphBounds = KnowledgeGraphBounds(x: -100, y: -100, width: 200, height: 200),
        unresolvedCount: Int = 0,
        totalLinkCount: Int = 0
    ) {
        self.init(
            placed: placed,
            nodes: nodes,
            edges: edges,
            groups: groups,
            bounds: bounds,
            unresolvedCount: Int64(unresolvedCount),
            totalLinkCount: Int64(totalLinkCount)
        )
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

    /// Deterministic force layout.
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
        klGraphBuildSnapshot(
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
    }

    /// Returns a compact, degree-scaled world radius so dense clusters stay readable.
    public static func nodeRadius(degree: Int, unit: Double) -> Double {
        klGraphNodeRadius(degree: Int64(degree), unit: unit)
    }

    /// Returns a smooth 0...1 label opacity based on zoom scale, graph size, and node importance.
    public static func labelOpacity<D: BinaryInteger>(
        scale: Double,
        nodeCount: Int,
        degree: D,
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
            nodes: nodes.map { KlGraphHitTestNode(id: $0.id, x: $0.x, y: $0.y, radius: $0.radius, degree: $0.degree) },
            minHitRadius: minHitRadius
        ) else { return nil }
        return nodes.first { $0.id == id }
    }
}
