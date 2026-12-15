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

public typealias KnowledgeGraphRenderNode = KlGraphRenderNode

extension KlGraphRenderNode: Identifiable {}

public typealias KnowledgeGraphRenderEdge = KlGraphRenderEdge

public typealias KnowledgeGraphSnapshot = KlGraphSnapshot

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
        let res = klGraphRelaxStep(nodes: nodes, edges: edges, pinnedNodeId: pinnedNodeId, alpha: alpha)
        nodes = res.nodes
        return res.maxDisplacement
    }
}
