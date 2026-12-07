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

public struct CodeGraphBounds: Codable, Sendable, Equatable, Hashable {
    public var minX: Double
    public var maxX: Double
    public var minY: Double
    public var maxY: Double

    public var width: Double { max(1.0, maxX - minX) }
    public var height: Double { max(1.0, maxY - minY) }
    public var centerX: Double { (minX + maxX) * 0.5 }
    public var centerY: Double { (minY + maxY) * 0.5 }

    public init(minX: Double = -200, maxX: Double = 200, minY: Double = -150, maxY: Double = 150) {
        self.minX = minX
        self.maxX = maxX
        self.minY = minY
        self.maxY = maxY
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

// MARK: - Wire DTOs

fileprivate struct CGValueReq: Encodable {
    let value: Double
}

fileprivate struct CGValueResp: Decodable {
    let value: Double
}

fileprivate struct CGBasePpuReq: Encodable {
    let bounds: CodeGraphBounds
    let canvasWidth: Double
    let canvasHeight: Double
}

fileprivate struct CGTransformReq: Encodable {
    let scale: Double
    let offsetX: Double
    let offsetY: Double
    let x: Double
    let y: Double
    let bounds: CodeGraphBounds
    let canvasWidth: Double
    let canvasHeight: Double
}

fileprivate struct CGPointResp: Decodable {
    let x: Double
    let y: Double
}

fileprivate struct CGZoomReq: Encodable {
    let scale: Double
    let offsetX: Double
    let offsetY: Double
    let factor: Double
    let anchorX: Double
    let anchorY: Double
    let bounds: CodeGraphBounds
    let canvasWidth: Double
    let canvasHeight: Double
}

fileprivate struct CGViewportResp: Decodable {
    let scale: Double
    let offsetX: Double
    let offsetY: Double
}

fileprivate struct CGLayoutReq: Encodable {
    let nodes: [CodeGraphPackageNode]
    let edges: [CodeGraphPackageEdge]
}

fileprivate struct CGHitTestReq: Encodable {
    let worldX: Double
    let worldY: Double
    let nodes: [CodeGraphPositionedNode]
    let tolerance: Double
}

fileprivate struct CGHitTestResp: Decodable {
    let node: CodeGraphPositionedNode?
}

fileprivate struct CGNeighborhoodReq: Encodable {
    let nodeId: String
    let edges: [CodeGraphPackageEdge]
}

fileprivate struct CGNeighborhoodResp: Decodable {
    let focusId: String
    let incomingNodeIds: [String]
    let outgoingNodeIds: [String]
    let incomingEdges: [CodeGraphPackageEdge]
    let outgoingEdges: [CodeGraphPackageEdge]
}

fileprivate struct CGCyclesReq: Encodable {
    let nodeId: String
    let cycles: [[String]]
}

fileprivate struct CGCyclesResp: Decodable {
    let cycles: [[String]]
}

fileprivate struct CGStringReq: Encodable {
    let value: String
}

fileprivate struct CGStringResp: Decodable {
    let value: String
}

fileprivate struct CGOptStringResp: Decodable {
    let value: String?
}

fileprivate struct CGCardSizeReq: Encodable {
    let name: String
    let symbolCount: Int
}

fileprivate struct CGSizeResp: Decodable {
    let w: Double
    let h: Double
}

fileprivate struct CGRiskInfoResp: Decodable {
    let label: String
    let tone: String
    let hex: String
}

fileprivate struct CGRoleInfoResp: Decodable {
    let label: String
    let tone: String
}

fileprivate struct CGLanguageInfoResp: Decodable {
    let label: String
    let accentHex: String
}

fileprivate struct CGSuggestedTestReq: Encodable {
    let affectedTests: [String]
}

fileprivate struct CGDevHrefReq: Encodable {
    let repoPath: String?
}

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
        let json = enToolsCall(op: "codegraph.clamp_scale", inputJson: RustBridge.encode(CGValueReq(value: value)))
        return RustBridge.decode(CGValueResp.self, from: json)?.value ?? max(minScale, min(maxScale, value))
    }

    public static func basePixelsPerUnit(bounds: CodeGraphBounds, canvasWidth: Double, canvasHeight: Double) -> Double {
        let req = CGBasePpuReq(
            bounds: safeBounds(bounds),
            canvasWidth: safeFinite(canvasWidth, fallback: 800),
            canvasHeight: safeFinite(canvasHeight, fallback: 600)
        )
        let json = enToolsCall(op: "codegraph.base_pixels_per_unit", inputJson: RustBridge.encode(req))
        return RustBridge.decode(CGValueResp.self, from: json)?.value ?? 1.0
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
        let req = CGTransformReq(
            scale: safeFinite(scale, fallback: 1.0),
            offsetX: safeFinite(offsetX),
            offsetY: safeFinite(offsetY),
            x: safeFinite(x),
            y: safeFinite(y),
            bounds: safeBounds(bounds),
            canvasWidth: safeFinite(canvasWidth, fallback: 800),
            canvasHeight: safeFinite(canvasHeight, fallback: 600)
        )
        let json = enToolsCall(op: "codegraph.world_to_screen", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(CGPointResp.self, from: json) {
            return (resp.x, resp.y)
        }
        return (0, 0)
    }

    public func screenToWorld(
        x: Double,
        y: Double,
        bounds: CodeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> (x: Double, y: Double) {
        let req = CGTransformReq(
            scale: safeFinite(scale, fallback: 1.0),
            offsetX: safeFinite(offsetX),
            offsetY: safeFinite(offsetY),
            x: safeFinite(x),
            y: safeFinite(y),
            bounds: safeBounds(bounds),
            canvasWidth: safeFinite(canvasWidth, fallback: 800),
            canvasHeight: safeFinite(canvasHeight, fallback: 600)
        )
        let json = enToolsCall(op: "codegraph.screen_to_world", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(CGPointResp.self, from: json) {
            return (resp.x, resp.y)
        }
        return (0, 0)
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
        let req = CGZoomReq(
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
        let json = enToolsCall(op: "codegraph.viewport_zoomed", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(CGViewportResp.self, from: json) {
            return CodeGraphViewport(scale: resp.scale, offsetX: resp.offsetX, offsetY: resp.offsetY)
        }
        return self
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
        let json = enToolsCall(
            op: "codegraph.layout",
            inputJson: RustBridge.encode(CGLayoutReq(nodes: nodes, edges: edges))
        )
        return RustBridge.decode(
            CodeGraphLayout.self,
            from: json,
            fallback: CodeGraphLayout(nodes: [], edges: edges, bounds: CodeGraphBounds())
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
        let json = enToolsCall(
            op: "codegraph.hit_test",
            inputJson: RustBridge.encode(CGHitTestReq(worldX: worldX, worldY: worldY, nodes: nodes, tolerance: tolerance))
        )
        return RustBridge.decode(CGHitTestResp.self, from: json)?.node
    }

    /// Computes 1-hop incoming and outgoing neighborhood for hover/selection spotlighting.
    public static func neighborhood(
        of nodeId: String,
        edges: [CodeGraphPackageEdge]
    ) -> CodeGraphNeighborhood {
        let json = enToolsCall(
            op: "codegraph.neighborhood",
            inputJson: RustBridge.encode(CGNeighborhoodReq(nodeId: nodeId, edges: edges))
        )
        if let resp = RustBridge.decode(CGNeighborhoodResp.self, from: json) {
            return CodeGraphNeighborhood(
                focusId: resp.focusId,
                incomingNodeIds: Set(resp.incomingNodeIds),
                outgoingNodeIds: Set(resp.outgoingNodeIds),
                incomingEdges: resp.incomingEdges,
                outgoingEdges: resp.outgoingEdges
            )
        }
        return CodeGraphNeighborhood(focusId: nodeId)
    }

    /// Returns all cycles (from `PackageGraphResult.cycles`) that include `nodeId`.
    public static func cycles(containing nodeId: String, in graph: PackageGraphResult) -> [[String]] {
        let json = enToolsCall(
            op: "codegraph.cycles_containing",
            inputJson: RustBridge.encode(CGCyclesReq(nodeId: nodeId, cycles: graph.cycles))
        )
        return RustBridge.decode(CGCyclesResp.self, from: json)?.cycles ?? []
    }

    /// Extracts a clean subsystem key (first 2 path segments) for grouping packages visually.
    public static func subsystemKey(for dir: String) -> String {
        let json = enToolsCall(
            op: "codegraph.subsystem_key",
            inputJson: RustBridge.encode(CGStringReq(value: dir))
        )
        return RustBridge.decode(CGStringResp.self, from: json)?.value ?? "root"
    }

    /// Card dimensions scaled subtly by package name length and symbol density.
    public static func cardSize(for node: CodeGraphPackageNode) -> (w: Double, h: Double) {
        let json = enToolsCall(
            op: "codegraph.card_size",
            inputJson: RustBridge.encode(CGCardSizeReq(name: node.name, symbolCount: node.symbolCount))
        )
        if let resp = RustBridge.decode(CGSizeResp.self, from: json) {
            return (resp.w, resp.h)
        }
        return (168.0, 58.0)
    }

    // MARK: - Risk, Role & Language Display Helpers

    private static func riskInfo(_ riskLevel: String) -> CGRiskInfoResp {
        let json = enToolsCall(
            op: "codegraph.risk_info",
            inputJson: RustBridge.encode(CGStringReq(value: riskLevel))
        )
        return RustBridge.decode(
            CGRiskInfoResp.self,
            from: json,
            fallback: CGRiskInfoResp(label: "LOW", tone: "done", hex: "#16A34A")
        )
    }

    public static func riskLabel(_ riskLevel: String) -> String {
        riskInfo(riskLevel).label
    }

    public static func riskTone(_ riskLevel: String) -> Tone {
        Tone(rawValue: riskInfo(riskLevel).tone) ?? .done
    }

    public static func riskHex(_ riskLevel: String) -> String {
        riskInfo(riskLevel).hex
    }

    private static func roleInfo(_ role: String) -> CGRoleInfoResp {
        let json = enToolsCall(
            op: "codegraph.role_info",
            inputJson: RustBridge.encode(CGStringReq(value: role))
        )
        return RustBridge.decode(
            CGRoleInfoResp.self,
            from: json,
            fallback: CGRoleInfoResp(label: "Other", tone: "neutral")
        )
    }

    public static func roleLabel(_ role: String) -> String {
        roleInfo(role).label
    }

    public static func roleTone(_ role: String) -> Tone {
        Tone(rawValue: roleInfo(role).tone) ?? .neutral
    }

    private static func languageInfo(_ language: String) -> CGLanguageInfoResp {
        let json = enToolsCall(
            op: "codegraph.language_info",
            inputJson: RustBridge.encode(CGStringReq(value: language))
        )
        return RustBridge.decode(
            CGLanguageInfoResp.self,
            from: json,
            fallback: CGLanguageInfoResp(label: "Other", accentHex: "#64748B")
        )
    }

    public static func languageLabel(_ language: String) -> String {
        languageInfo(language).label
    }

    public static func languageAccentHex(_ language: String) -> String {
        languageInfo(language).accentHex
    }

    /// Generates a copyable test command hint for impacted test files (Go / Swift / JS).
    public static func suggestedTestCommand(for affectedTests: [String]) -> String? {
        let json = enToolsCall(
            op: "codegraph.suggested_test_command",
            inputJson: RustBridge.encode(CGSuggestedTestReq(affectedTests: affectedTests))
        )
        return RustBridge.decode(CGOptStringResp.self, from: json)?.value
    }

    // MARK: - Navigation Jump Helpers

    public static func devWorkspaceHref(repoPath: String? = nil) -> String {
        let json = enToolsCall(
            op: "codegraph.dev_workspace_href",
            inputJson: RustBridge.encode(CGDevHrefReq(repoPath: repoPath))
        )
        return RustBridge.decode(CGStringResp.self, from: json)?.value ?? "/dev"
    }

    public static func prWorkbenchHref() -> String {
        let json = enToolsCall(op: "codegraph.pr_workbench_href", inputJson: "{}")
        return RustBridge.decode(CGStringResp.self, from: json)?.value ?? "/prs"
    }
}
