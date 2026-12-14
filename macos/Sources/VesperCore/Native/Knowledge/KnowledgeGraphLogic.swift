import Foundation
import VesperClient

// MARK: - Graph Layout & Render Models

public typealias KnowledgeGraphInputNode = KlGraphInputNode

public typealias KnowledgeGraphInputLink = KlGraphInputLink

public typealias KnowledgeGraphPlacedNode = KlGraphPlacedNode

extension KlGraphPlacedNode: Identifiable {}

public typealias KnowledgeGraphBounds = KlGraphBounds

public typealias KnowledgeGraphGroup = KlGraphGroup

extension KlGraphGroup: Identifiable {
    public var id: String { name }
}

public typealias KnowledgeGraphScope = KlGraphScope

extension KlGraphScope: Identifiable {
    public var id: Self { self }
}

public typealias KnowledgeGraphFilter = KlGraphFilterInput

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
}

public typealias KnowledgeGraphRenderNode = KlGraphRenderNode

extension KlGraphRenderNode: Identifiable {}

public typealias KnowledgeGraphRenderEdge = KlGraphRenderEdge

public typealias KnowledgeGraphSnapshot = KlGraphSnapshot

extension KlGraphSnapshot {
    /// The empty graph shown before the network loads.
    public init() {
        self.init(
            placed: [],
            nodes: [],
            edges: [],
            groups: [],
            bounds: KnowledgeGraphBounds(x: -100, y: -100, width: 200, height: 200),
            unresolvedCount: 0,
            totalLinkCount: 0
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
            network: network,
            filter: filter,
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
