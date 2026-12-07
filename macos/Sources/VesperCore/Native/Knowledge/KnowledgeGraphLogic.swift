import Foundation
import VesperClient

// MARK: - Graph Layout & Render Models

public struct KnowledgeGraphInputNode: Sendable, Equatable, Hashable, Codable {
    public var id: String
    public var group: String

    public init(id: String, group: String) {
        self.id = id
        self.group = group
    }
}

public struct KnowledgeGraphInputLink: Sendable, Equatable, Hashable, Codable {
    public var source: String
    public var target: String

    public init(source: String, target: String) {
        self.source = source
        self.target = target
    }
}

public struct KnowledgeGraphPlacedNode: Sendable, Equatable, Hashable, Identifiable, Codable {
    public var id: String
    public var x: Double
    public var y: Double
    public var degree: Int

    public init(id: String, x: Double, y: Double, degree: Int) {
        self.id = id
        self.x = x
        self.y = y
        self.degree = degree
    }
}

public struct KnowledgeGraphBounds: Sendable, Equatable, Codable {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }
}

public struct KnowledgeGraphGroup: Sendable, Equatable, Hashable, Identifiable, Codable {
    public var id: String { name }
    public var name: String
    public var colorHex: String
    public var count: Int

    public init(name: String, colorHex: String, count: Int) {
        self.name = name
        self.colorHex = colorHex
        self.count = count
    }
}

public enum KnowledgeGraphScope: String, Sendable, Equatable, Hashable, CaseIterable, Identifiable {
    case global = "Global"
    case local = "Local"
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

public struct KnowledgeGraphViewport: Sendable, Equatable, Codable {
    public static let minScale: Double = 0.3
    public static let maxScale: Double = 6.0

    public var panX: Double
    public var panY: Double
    public var scale: Double

    public init(panX: Double = 0, panY: Double = 0, scale: Double = 1) {
        self.panX = panX
        self.panY = panY
        self.scale = Self.clampScale(scale)
    }

    public static func clampScale(_ value: Double) -> Double {
        min(maxScale, max(minScale, value))
    }

    public func zoomed(by factor: Double) -> KnowledgeGraphViewport {
        KnowledgeGraphViewport(panX: panX, panY: panY, scale: Self.clampScale(scale * factor))
    }

    private struct ZoomAroundReq: Encodable {
        let viewport: KnowledgeGraphViewport
        let factor: Double
        let anchorX: Double
        let anchorY: Double
        let bounds: KnowledgeGraphBounds
        let canvasWidth: Double
        let canvasHeight: Double
    }

    private struct PanReq: Encodable {
        let viewport: KnowledgeGraphViewport
        let deltaX: Double
        let deltaY: Double
        let canvasWidth: Double
        let canvasHeight: Double
        let bounds: KnowledgeGraphBounds
    }

    private struct PointReq: Encodable {
        let viewport: KnowledgeGraphViewport
        let x: Double
        let y: Double
        let bounds: KnowledgeGraphBounds
        let canvasWidth: Double
        let canvasHeight: Double
    }

    private struct PpuReq: Encodable {
        let bounds: KnowledgeGraphBounds
        let canvasWidth: Double
        let canvasHeight: Double
        let scale: Double
    }

    private struct PtRes: Decodable { let x: Double; let y: Double }
    private struct PpuRes: Decodable { let ppu: Double }

    /// Zooms by `factor` keeping the world point under screen `(anchorX, anchorY)` stationary.
    public func zoomed(
        by factor: Double,
        aroundX anchorX: Double,
        aroundY anchorY: Double,
        bounds: KnowledgeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> KnowledgeGraphViewport {
        let req = ZoomAroundReq(
            viewport: self,
            factor: factor,
            anchorX: anchorX,
            anchorY: anchorY,
            bounds: bounds,
            canvasWidth: canvasWidth,
            canvasHeight: canvasHeight
        )
        let json = knPanelsCall(op: "graph.viewport_zoom_around", inputJson: RustBridge.encode(req))
        return RustBridge.decode(KnowledgeGraphViewport.self, from: json, fallback: self)
    }

    public func panned(
        deltaX: Double,
        deltaY: Double,
        canvasWidth: Double,
        canvasHeight: Double,
        bounds: KnowledgeGraphBounds
    ) -> KnowledgeGraphViewport {
        let req = PanReq(
            viewport: self,
            deltaX: deltaX,
            deltaY: deltaY,
            canvasWidth: canvasWidth,
            canvasHeight: canvasHeight,
            bounds: bounds
        )
        let json = knPanelsCall(op: "graph.viewport_pan", inputJson: RustBridge.encode(req))
        return RustBridge.decode(KnowledgeGraphViewport.self, from: json, fallback: self)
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
        let req = PointReq(viewport: self, x: x, y: y, bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight)
        let json = knPanelsCall(op: "graph.viewport_world_to_screen", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(PtRes.self, from: json) else { return (0, 0) }
        return (res.x, res.y)
    }

    public func screenToWorld(
        x: Double,
        y: Double,
        bounds: KnowledgeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> (x: Double, y: Double) {
        let req = PointReq(viewport: self, x: x, y: y, bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight)
        let json = knPanelsCall(op: "graph.viewport_screen_to_world", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(PtRes.self, from: json) else { return (bounds.x, bounds.y) }
        return (res.x, res.y)
    }

    public static func pixelsPerWorldUnit(
        bounds: KnowledgeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double,
        scale: Double
    ) -> Double {
        let req = PpuReq(bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight, scale: scale)
        let json = knPanelsCall(op: "graph.viewport_ppu", inputJson: RustBridge.encode(req))
        return RustBridge.decode(PpuRes.self, from: json)?.ppu ?? 1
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

public struct KnowledgeGraphRenderEdge: Sendable, Equatable, Hashable, Codable {
    public var source: String
    public var target: String
    public var isUnresolved: Bool
    public var isHighlighted: Bool
    public var isDimmed: Bool

    public init(source: String, target: String, isUnresolved: Bool, isHighlighted: Bool, isDimmed: Bool) {
        self.source = source
        self.target = target
        self.isUnresolved = isUnresolved
        self.isHighlighted = isHighlighted
        self.isDimmed = isDimmed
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

    private struct LayoutReq: Encodable {
        let nodes: [KnowledgeGraphInputNode]
        let links: [KnowledgeGraphInputLink]
        let iterations: Int
    }

    private struct BoundsReq: Encodable {
        let placed: [KnowledgeGraphPlacedNode]
        let margin: Double
    }

    private struct GroupNameReq: Encodable { let path: String }
    private struct GroupNameRes: Decodable { let name: String }

    private struct NeighborhoodReq: Encodable {
        let nodeId: String
        let edges: [KnowledgeGraphInputLink]
        let hops: Int
    }
    private struct IdsRes: Decodable { let ids: [String] }

    private struct NetNodeDTO: Encodable {
        let id: String; let title: String; let path: String; let audience: String
    }
    private struct NetLinkDTO: Encodable {
        let source: String; let target: String?; let unresolved: String?
    }
    private struct FilterDTO: Encodable {
        let search: String
        let showOrphans: Bool
        let showUnresolved: Bool
        let includeAgent: Bool
        let audience: String?
        let scope: String
        let focusPageId: String?
        let hops: Int
    }
    private struct BuildSnapshotReq: Encodable {
        let nodes: [NetNodeDTO]
        let links: [NetLinkDTO]
        let filter: FilterDTO
        let hoveredNodeId: String?
        let selectedNodeId: String?
        let viewport: KnowledgeGraphViewport
        let iterations: Int
    }
    private struct RenderNodeDTO: Decodable {
        let id: String; let title: String; let path: String; let group: String
        let audience: String; let isUnresolved: Bool
        let x: Double; let y: Double; let degree: Int; let radius: Double
        let colorHex: String?; let isDimmed: Bool; let isHighlighted: Bool; let showLabel: Bool
    }
    private struct SnapshotDTO: Decodable {
        let placed: [KnowledgeGraphPlacedNode]
        let nodes: [RenderNodeDTO]
        let edges: [KnowledgeGraphRenderEdge]
        let groups: [KnowledgeGraphGroup]
        let bounds: KnowledgeGraphBounds
        let unresolvedCount: Int
        let totalLinkCount: Int
    }

    private struct NodeRadiusReq: Encodable { let degree: Int; let unit: Double }
    private struct NodeRadiusRes: Decodable { let radius: Double }

    private struct LabelOpacityReq: Encodable {
        let scale: Double; let nodeCount: Int; let degree: Int
        let isFocused: Bool; let matchesSearch: Bool; let hasSearch: Bool
    }
    private struct LabelOpacityRes: Decodable { let opacity: Double }

    private struct RelaxNodeDTO: Codable { let id: String; let x: Double; let y: Double }
    private struct RelaxEdgeDTO: Encodable { let source: String; let target: String }
    private struct RelaxReq: Encodable {
        let nodes: [RelaxNodeDTO]; let edges: [RelaxEdgeDTO]
        let pinnedNodeId: String?; let alpha: Double
    }
    private struct RelaxRes: Decodable { let nodes: [RelaxNodeDTO]; let maxDisplacement: Double }

    private struct HitNodeDTO: Encodable {
        let id: String; let x: Double; let y: Double; let radius: Double; let degree: Int
    }
    private struct HitReq: Encodable {
        let worldX: Double; let worldY: Double; let nodes: [HitNodeDTO]; let minHitRadius: Double
    }
    private struct HitRes: Decodable { let id: String? }

    /// Deterministic force layout matching `web/lib/knowledge-graph.ts`.
    public static func layoutGraph(
        nodes: [KnowledgeGraphInputNode],
        links: [KnowledgeGraphInputLink],
        iterations: Int = 220
    ) -> [KnowledgeGraphPlacedNode] {
        let json = knPanelsCall(
            op: "graph.layout",
            inputJson: RustBridge.encode(LayoutReq(nodes: nodes, links: links, iterations: max(0, iterations)))
        )
        return RustBridge.decode([KnowledgeGraphPlacedNode].self, from: json, fallback: [])
    }

    public static func bounds(of placed: [KnowledgeGraphPlacedNode], margin: Double = 60) -> KnowledgeGraphBounds {
        let json = knPanelsCall(
            op: "graph.bounds",
            inputJson: RustBridge.encode(BoundsReq(placed: placed, margin: margin))
        )
        return RustBridge.decode(
            KnowledgeGraphBounds.self,
            from: json,
            fallback: KnowledgeGraphBounds(x: -100, y: -100, width: 200, height: 200)
        )
    }

    public static func groupName(for path: String) -> String {
        let json = knPanelsCall(op: "graph.group_name", inputJson: RustBridge.encode(GroupNameReq(path: path)))
        return RustBridge.decode(GroupNameRes.self, from: json)?.name ?? "Top level"
    }

    /// Breadth-first neighborhood of `nodeId` within `hops` undirected steps.
    public static func neighborhood(
        of nodeId: String,
        edges: [KnowledgeGraphInputLink],
        hops: Int = 1
    ) -> Set<String> {
        let json = knPanelsCall(
            op: "graph.neighborhood",
            inputJson: RustBridge.encode(NeighborhoodReq(nodeId: nodeId, edges: edges, hops: max(0, hops)))
        )
        return Set(RustBridge.decode(IdsRes.self, from: json)?.ids ?? [nodeId])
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
        let req = BuildSnapshotReq(
            nodes: network.nodes.map { NetNodeDTO(id: $0.id, title: $0.title, path: $0.path, audience: $0.audience.rawValue) },
            links: network.links.map { NetLinkDTO(source: $0.source, target: $0.target, unresolved: $0.unresolved) },
            filter: FilterDTO(
                search: filter.search,
                showOrphans: filter.showOrphans,
                showUnresolved: filter.showUnresolved,
                includeAgent: filter.includeAgent,
                audience: filter.audience?.rawValue,
                scope: filter.scope.rawValue,
                focusPageId: filter.focusPageId,
                hops: filter.hops
            ),
            hoveredNodeId: hoveredNodeId,
            selectedNodeId: selectedNodeId,
            viewport: viewport,
            iterations: max(0, iterations)
        )
        let json = knPanelsCall(op: "graph.build_snapshot", inputJson: RustBridge.encode(req))
        guard let dto = RustBridge.decode(SnapshotDTO.self, from: json) else {
            return KnowledgeGraphSnapshot()
        }
        let renderNodes = dto.nodes.map { n in
            KnowledgeGraphRenderNode(
                id: n.id,
                title: n.title,
                path: n.path,
                group: n.group,
                audience: KnowledgeAudience(rawValue: n.audience) ?? .private,
                isUnresolved: n.isUnresolved,
                x: n.x,
                y: n.y,
                degree: n.degree,
                radius: n.radius,
                colorHex: n.colorHex,
                isDimmed: n.isDimmed,
                isHighlighted: n.isHighlighted,
                showLabel: n.showLabel
            )
        }
        return KnowledgeGraphSnapshot(
            placed: dto.placed,
            nodes: renderNodes,
            edges: dto.edges,
            groups: dto.groups,
            bounds: dto.bounds,
            unresolvedCount: dto.unresolvedCount,
            totalLinkCount: dto.totalLinkCount
        )
    }

    /// Returns a compact, degree-scaled world radius so dense clusters stay readable.
    public static func nodeRadius(degree: Int, unit: Double) -> Double {
        let json = knPanelsCall(
            op: "graph.node_radius",
            inputJson: RustBridge.encode(NodeRadiusReq(degree: degree, unit: unit))
        )
        return RustBridge.decode(NodeRadiusRes.self, from: json)?.radius ?? 0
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
        let req = LabelOpacityReq(
            scale: scale,
            nodeCount: nodeCount,
            degree: degree,
            isFocused: isFocused,
            matchesSearch: matchesSearch,
            hasSearch: hasSearch
        )
        let json = knPanelsCall(op: "graph.label_opacity", inputJson: RustBridge.encode(req))
        return RustBridge.decode(LabelOpacityRes.self, from: json)?.opacity ?? 0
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
        let req = RelaxReq(
            nodes: nodes.map { RelaxNodeDTO(id: $0.id, x: $0.x, y: $0.y) },
            edges: edges.map { RelaxEdgeDTO(source: $0.source, target: $0.target) },
            pinnedNodeId: pinnedNodeId,
            alpha: alpha
        )
        let json = knPanelsCall(op: "graph.relax_step", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(RelaxRes.self, from: json) else { return 0 }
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
        let req = HitReq(
            worldX: worldPoint.x,
            worldY: worldPoint.y,
            nodes: nodes.map { HitNodeDTO(id: $0.id, x: $0.x, y: $0.y, radius: $0.radius, degree: $0.degree) },
            minHitRadius: minHitRadius
        )
        let json = knPanelsCall(op: "graph.hit_test", inputJson: RustBridge.encode(req))
        guard let id = RustBridge.decode(HitRes.self, from: json)?.id else { return nil }
        return nodes.first { $0.id == id }
    }
}
