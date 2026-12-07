import Foundation
import VesperClient

// MARK: - Positioned Graph Types

public struct CodeGraphPositionedNode: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var node: CodeGraphPackageNode
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double
    public var layer: Int
    public var subsystem: String

    public var id: String { node.id }

    public var minX: Double { x - width * 0.5 }
    public var maxX: Double { x + width * 0.5 }
    public var minY: Double { y - height * 0.5 }
    public var maxY: Double { y + height * 0.5 }

    public init(
        node: CodeGraphPackageNode,
        x: Double,
        y: Double,
        width: Double,
        height: Double,
        layer: Int = 0,
        subsystem: String = ""
    ) {
        self.node = node
        self.x = x
        self.y = y
        self.width = width
        self.height = height
        self.layer = layer
        self.subsystem = subsystem
    }
}

public typealias CodeGraphBounds = EnTlCgGraphBounds

extension EnTlCgGraphBounds: Codable {
    public var width: Double { max(1.0, maxX - minX) }
    public var height: Double { max(1.0, maxY - minY) }
    public var centerX: Double { (minX + maxX) * 0.5 }
    public var centerY: Double { (minY + maxY) * 0.5 }

    public init() {
        self.init(minX: -200, maxX: 200, minY: -150, maxY: 150)
    }

    enum CodingKeys: String, CodingKey {
        case minX, maxX, minY, maxY
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            minX: try c.decodeIfPresent(Double.self, forKey: .minX) ?? -200,
            maxX: try c.decodeIfPresent(Double.self, forKey: .maxX) ?? 200,
            minY: try c.decodeIfPresent(Double.self, forKey: .minY) ?? -150,
            maxY: try c.decodeIfPresent(Double.self, forKey: .maxY) ?? 150
        )
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(minX, forKey: .minX)
        try c.encode(maxX, forKey: .maxX)
        try c.encode(minY, forKey: .minY)
        try c.encode(maxY, forKey: .maxY)
    }
}

public struct CodeGraphLayout: Codable, Sendable, Equatable {
    public var nodes: [CodeGraphPositionedNode]
    public var edges: [CodeGraphPackageEdge]
    public var bounds: CodeGraphBounds

    public init(
        nodes: [CodeGraphPositionedNode] = [],
        edges: [CodeGraphPackageEdge] = [],
        bounds: CodeGraphBounds = CodeGraphBounds()
    ) {
        self.nodes = nodes
        self.edges = edges
        self.bounds = bounds
    }
}

public struct CodeGraphNeighborhood: Sendable, Equatable {
    public var focusId: String
    public var incomingNodeIds: Set<String>
    public var outgoingNodeIds: Set<String>
    public var incomingEdges: [CodeGraphPackageEdge]
    public var outgoingEdges: [CodeGraphPackageEdge]

    public var allNodeIds: Set<String> {
        incomingNodeIds.union(outgoingNodeIds).union([focusId])
    }

    public var allEdgeIds: Set<String> {
        Set(incomingEdges.map(\.id)).union(outgoingEdges.map(\.id))
    }

    public init(
        focusId: String,
        incomingNodeIds: Set<String> = [],
        outgoingNodeIds: Set<String> = [],
        incomingEdges: [CodeGraphPackageEdge] = [],
        outgoingEdges: [CodeGraphPackageEdge] = []
    ) {
        self.focusId = focusId
        self.incomingNodeIds = incomingNodeIds
        self.outgoingNodeIds = outgoingNodeIds
        self.incomingEdges = incomingEdges
        self.outgoingEdges = outgoingEdges
    }
}

// MARK: - Rust Converters

fileprivate func safeFinite(_ v: Double, fallback: Double = 0.0) -> Double {
    v.isFinite ? v : fallback
}

fileprivate func safeBounds(_ b: CodeGraphBounds) -> CodeGraphBounds {
    CodeGraphBounds(
        minX: safeFinite(b.minX, fallback: -200),
        maxX: safeFinite(b.maxX, fallback: 200),
        minY: safeFinite(b.minY, fallback: -150),
        maxY: safeFinite(b.maxY, fallback: 150)
    )
}

fileprivate func rustNode(_ n: CodeGraphPackageNode) -> EnTlCgPackageNode {
    EnTlCgPackageNode(
        id: n.id,
        name: n.name,
        dir: n.dir,
        language: n.language,
        fileCount: Int64(n.fileCount),
        symbolCount: Int64(n.symbolCount),
        exportedCount: Int64(n.exportedCount),
        inDegree: Int64(n.inDegree),
        outDegree: Int64(n.outDegree),
        inCycle: n.inCycle,
        sampleFiles: n.sampleFiles
    )
}

fileprivate func swiftNode(_ n: EnTlCgPackageNode) -> CodeGraphPackageNode {
    CodeGraphPackageNode(
        id: n.id,
        name: n.name,
        dir: n.dir,
        language: n.language,
        fileCount: Int(n.fileCount),
        symbolCount: Int(n.symbolCount),
        exportedCount: Int(n.exportedCount),
        inDegree: Int(n.inDegree),
        outDegree: Int(n.outDegree),
        inCycle: n.inCycle,
        sampleFiles: n.sampleFiles
    )
}

fileprivate func rustEdge(_ e: CodeGraphPackageEdge) -> EnTlCgPackageEdge {
    EnTlCgPackageEdge(from: e.from, to: e.to, weight: Int64(e.weight), kind: e.kind, inCycle: e.inCycle)
}

fileprivate func swiftEdge(_ e: EnTlCgPackageEdge) -> CodeGraphPackageEdge {
    CodeGraphPackageEdge(from: e.from, to: e.to, weight: Int(e.weight), kind: e.kind, inCycle: e.inCycle)
}

fileprivate func rustPositioned(_ p: CodeGraphPositionedNode) -> EnTlCgPositionedNode {
    EnTlCgPositionedNode(
        node: rustNode(p.node),
        x: p.x,
        y: p.y,
        width: p.width,
        height: p.height,
        layer: Int64(p.layer),
        subsystem: p.subsystem
    )
}

fileprivate func swiftPositioned(_ p: EnTlCgPositionedNode) -> CodeGraphPositionedNode {
    CodeGraphPositionedNode(
        node: swiftNode(p.node),
        x: p.x,
        y: p.y,
        width: p.width,
        height: p.height,
        layer: Int(p.layer),
        subsystem: p.subsystem
    )
}

// MARK: - Viewport Transform

public struct CodeGraphViewport: Sendable, Equatable {
    public static let minScale: Double = 0.22
    public static let maxScale: Double = 3.2

    public var scale: Double
    public var offsetX: Double
    public var offsetY: Double

    public init(scale: Double = 1.0, offsetX: Double = 0, offsetY: Double = 0) {
        self.scale = Self.clampScale(scale)
        self.offsetX = offsetX
        self.offsetY = offsetY
    }

    public static func clampScale(_ value: Double) -> Double {
        guard value.isFinite else { return 1.0 }
        return enTlCgClampScale(value: value)
    }

    public static func basePixelsPerUnit(bounds: CodeGraphBounds, canvasWidth: Double, canvasHeight: Double) -> Double {
        enTlCgBasePixelsPerUnit(
            bounds: safeBounds(bounds),
            canvasWidth: safeFinite(canvasWidth, fallback: 800),
            canvasHeight: safeFinite(canvasHeight, fallback: 600)
        )
    }

    public func effectiveScale(bounds: CodeGraphBounds, canvasWidth: Double, canvasHeight: Double) -> Double {
        Self.basePixelsPerUnit(bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight) * scale
    }

    public func worldToScreen(
        x: Double,
        y: Double,
        bounds: CodeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> (x: Double, y: Double) {
        let pt = enTlCgWorldToScreen(
            scale: safeFinite(scale, fallback: 1.0),
            offsetX: safeFinite(offsetX),
            offsetY: safeFinite(offsetY),
            x: safeFinite(x),
            y: safeFinite(y),
            bounds: safeBounds(bounds),
            canvasWidth: safeFinite(canvasWidth, fallback: 800),
            canvasHeight: safeFinite(canvasHeight, fallback: 600)
        )
        return (pt.x, pt.y)
    }

    public func screenToWorld(
        x: Double,
        y: Double,
        bounds: CodeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> (x: Double, y: Double) {
        let pt = enTlCgScreenToWorld(
            scale: safeFinite(scale, fallback: 1.0),
            offsetX: safeFinite(offsetX),
            offsetY: safeFinite(offsetY),
            x: safeFinite(x),
            y: safeFinite(y),
            bounds: safeBounds(bounds),
            canvasWidth: safeFinite(canvasWidth, fallback: 800),
            canvasHeight: safeFinite(canvasHeight, fallback: 600)
        )
        return (pt.x, pt.y)
    }

    public func panned(deltaX: Double, deltaY: Double) -> CodeGraphViewport {
        CodeGraphViewport(scale: scale, offsetX: offsetX + deltaX, offsetY: offsetY + deltaY)
    }

    public func zoomed(
        by factor: Double,
        aroundX anchorX: Double,
        aroundY anchorY: Double,
        bounds: CodeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> CodeGraphViewport {
        let next = enTlCgViewportZoomed(
            scale: safeFinite(scale, fallback: 1.0),
            offsetX: safeFinite(offsetX),
            offsetY: safeFinite(offsetY),
            factor: safeFinite(factor, fallback: 1.0),
            anchorX: safeFinite(anchorX),
            anchorY: safeFinite(anchorY),
            bounds: safeBounds(bounds),
            canvasWidth: safeFinite(canvasWidth, fallback: 800),
            canvasHeight: safeFinite(canvasHeight, fallback: 600)
        )
        return CodeGraphViewport(scale: next.scale, offsetX: next.offsetX, offsetY: next.offsetY)
    }
}

// MARK: - Pure Layout, Hit-Testing, Analysis & Navigation Helpers

public enum CodeGraphLogic: Sendable {
    /// Computes a deterministic layered + barycenter-ordered + horizontally relaxed 2D layout
    /// for the Architecture Map.
    public static func layout(
        nodes: [CodeGraphPackageNode],
        edges: [CodeGraphPackageEdge]
    ) -> CodeGraphLayout {
        let out = enTlCgLayout(nodes: nodes.map(rustNode), edges: edges.map(rustEdge))
        return CodeGraphLayout(
            nodes: out.nodes.map(swiftPositioned),
            edges: out.edges.map(swiftEdge),
            bounds: out.bounds
        )
    }

    /// Hit-tests a world coordinate against positioned package node cards.
    public static func hitTest(
        worldX: Double,
        worldY: Double,
        nodes: [CodeGraphPositionedNode],
        tolerance: Double = 6.0
    ) -> CodeGraphPositionedNode? {
        guard worldX.isFinite, worldY.isFinite, tolerance.isFinite else { return nil }
        return enTlCgHitTest(
            worldX: worldX,
            worldY: worldY,
            nodes: nodes.map(rustPositioned),
            tolerance: tolerance
        ).map(swiftPositioned)
    }

    /// Computes 1-hop incoming and outgoing neighborhood for hover/selection spotlighting.
    public static func neighborhood(
        of nodeId: String,
        edges: [CodeGraphPackageEdge]
    ) -> CodeGraphNeighborhood {
        let out = enTlCgNeighborhood(nodeId: nodeId, edges: edges.map(rustEdge))
        return CodeGraphNeighborhood(
            focusId: out.focusId,
            incomingNodeIds: Set(out.incomingNodeIds),
            outgoingNodeIds: Set(out.outgoingNodeIds),
            incomingEdges: out.incomingEdges.map(swiftEdge),
            outgoingEdges: out.outgoingEdges.map(swiftEdge)
        )
    }

    /// Returns all cycles (from `PackageGraphResult.cycles`) that include `nodeId`.
    public static func cycles(containing nodeId: String, in graph: PackageGraphResult) -> [[String]] {
        enTlCgCyclesContaining(nodeId: nodeId, cycles: graph.cycles)
    }

    /// Extracts a clean subsystem key (first 2 path segments) for grouping packages visually.
    public static func subsystemKey(for dir: String) -> String {
        enTlCgSubsystemKey(dir: dir)
    }

    /// Card dimensions scaled subtly by package name length and symbol density.
    public static func cardSize(for node: CodeGraphPackageNode) -> (w: Double, h: Double) {
        let size = enTlCgCardSize(name: node.name, symbolCount: Int64(node.symbolCount))
        return (size.w, size.h)
    }

    // MARK: - Risk, Role & Language Display Helpers

    public static func riskLabel(_ riskLevel: String) -> String {
        enTlCgRiskInfo(riskLevel: riskLevel).label
    }

    public static func riskTone(_ riskLevel: String) -> Tone {
        Tone(rawValue: enTlCgRiskInfo(riskLevel: riskLevel).tone) ?? .done
    }

    public static func riskHex(_ riskLevel: String) -> String {
        enTlCgRiskInfo(riskLevel: riskLevel).hex
    }

    public static func roleLabel(_ role: String) -> String {
        enTlCgRoleInfo(role: role).label
    }

    public static func roleTone(_ role: String) -> Tone {
        Tone(rawValue: enTlCgRoleInfo(role: role).tone) ?? .neutral
    }

    public static func languageLabel(_ language: String) -> String {
        enTlCgLanguageInfo(language: language).label
    }

    public static func languageAccentHex(_ language: String) -> String {
        enTlCgLanguageInfo(language: language).accentHex
    }

    /// Generates a copyable test command hint for impacted test files (Go / Swift / JS).
    public static func suggestedTestCommand(for affectedTests: [String]) -> String? {
        enTlCgSuggestedTestCommand(affectedTests: affectedTests)
    }

    // MARK: - Navigation Jump Helpers

    public static func devWorkspaceHref(repoPath: String? = nil) -> String {
        enTlCgDevWorkspaceHref(repoPath: repoPath)
    }

    public static func prWorkbenchHref() -> String {
        enTlCgPrWorkbenchHref()
    }
}
