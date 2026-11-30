import Foundation

// MARK: - Positioned Graph Types

public struct CodeGraphPositionedNode: Sendable, Equatable, Hashable, Identifiable {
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

public struct CodeGraphBounds: Sendable, Equatable, Hashable {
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

public struct CodeGraphLayout: Sendable, Equatable {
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
        return max(minScale, min(maxScale, value))
    }

    public static func basePixelsPerUnit(bounds: CodeGraphBounds, canvasWidth: Double, canvasHeight: Double) -> Double {
        let usableW = max(120.0, canvasWidth - 88.0)
        let usableH = max(120.0, canvasHeight - 104.0)
        let fit = min(usableW / bounds.width, usableH / bounds.height)
        return max(0.18, min(1.35, fit))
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
        let s = effectiveScale(bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight)
        let sx = canvasWidth * 0.5 + (x - bounds.centerX) * s + offsetX
        let sy = canvasHeight * 0.5 + (y - bounds.centerY) * s + offsetY
        return (sx, sy)
    }

    public func screenToWorld(
        x: Double,
        y: Double,
        bounds: CodeGraphBounds,
        canvasWidth: Double,
        canvasHeight: Double
    ) -> (x: Double, y: Double) {
        let s = max(0.001, effectiveScale(bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight))
        let wx = (x - canvasWidth * 0.5 - offsetX) / s + bounds.centerX
        let wy = (y - canvasHeight * 0.5 - offsetY) / s + bounds.centerY
        return (wx, wy)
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
        let nextScale = Self.clampScale(scale * factor)
        let worldBefore = screenToWorld(x: anchorX, y: anchorY, bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight)
        var next = CodeGraphViewport(scale: nextScale, offsetX: offsetX, offsetY: offsetY)
        let screenAfter = next.worldToScreen(x: worldBefore.x, y: worldBefore.y, bounds: bounds, canvasWidth: canvasWidth, canvasHeight: canvasHeight)
        next.offsetX += anchorX - screenAfter.x
        next.offsetY += anchorY - screenAfter.y
        return next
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
        guard !nodes.isEmpty else {
            return CodeGraphLayout(nodes: [], edges: edges, bounds: CodeGraphBounds())
        }

        let sortedNodes = nodes.sorted { $0.id < $1.id }
        let nodeById = Dictionary(uniqueKeysWithValues: sortedNodes.map { ($0.id, $0) })
        let validEdges = edges.filter { nodeById[$0.from] != nil && nodeById[$0.to] != nil && $0.from != $0.to }

        var outgoing: [String: [String]] = [:]
        var incoming: [String: [String]] = [:]
        var inDegRemaining: [String: Int] = [:]
        for n in sortedNodes {
            outgoing[n.id] = []
            incoming[n.id] = []
            inDegRemaining[n.id] = 0
        }
        for e in validEdges {
            outgoing[e.from, default: []].append(e.to)
            incoming[e.to, default: []].append(e.from)
            inDegRemaining[e.to, default: 0] += 1
        }
        for id in sortedNodes.map(\.id) {
            outgoing[id]?.sort()
            incoming[id]?.sort()
        }

        // 1. Assign topological layers (cycle-safe Kahn pass + fallback for SCCs).
        var layerById: [String: Int] = [:]
        var queue = sortedNodes
            .filter { (inDegRemaining[$0.id] ?? 0) == 0 }
            .map(\.id)
        var visited = Set<String>()
        var head = 0
        while head < queue.count {
            let u = queue[head]
            head += 1
            if visited.contains(u) { continue }
            visited.insert(u)
            let currentLayer = layerById[u] ?? 0
            for v in outgoing[u] ?? [] {
                layerById[v] = max(layerById[v] ?? 0, currentLayer + 1)
                let nextIn = (inDegRemaining[v] ?? 1) - 1
                inDegRemaining[v] = nextIn
                if nextIn <= 0 && !visited.contains(v) {
                    queue.append(v)
                }
            }
        }

        // Assign any cycle members not reached by Kahn's algorithm deterministically.
        for n in sortedNodes where !visited.contains(n.id) {
            let parentLayers = (incoming[n.id] ?? []).compactMap { layerById[$0] }
            if let maxParent = parentLayers.max() {
                layerById[n.id] = maxParent + 1
            } else {
                layerById[n.id] = n.inDegree == 0 ? 0 : 1
            }
        }

        // Cap excessive layer depth so very long chains remain readable in landscape view.
        let maxRawLayer = layerById.values.max() ?? 0
        let maxAllowedLayers = 8
        if maxRawLayer >= maxAllowedLayers {
            for id in sortedNodes.map(\.id) {
                let raw = layerById[id] ?? 0
                layerById[id] = Int(round(Double(raw) * Double(maxAllowedLayers - 1) / Double(maxRawLayer)))
            }
        }

        // Group nodes by layer.
        let maxLayer = layerById.values.max() ?? 0
        var layers: [[String]] = Array(repeating: [], count: maxLayer + 1)
        for n in sortedNodes {
            let l = max(0, min(maxLayer, layerById[n.id] ?? 0))
            layers[l].append(n.id)
        }

        // Initial deterministic sort within each layer: subsystem -> cycles first -> symbol density -> id.
        let subsystemById = Dictionary(uniqueKeysWithValues: sortedNodes.map { ($0.id, subsystemKey(for: $0.dir)) })
        for l in 0..<layers.count {
            layers[l].sort { lhs, rhs in
                let subL = subsystemById[lhs] ?? ""
                let subR = subsystemById[rhs] ?? ""
                if subL != subR { return subL < subR }
                let nL = nodeById[lhs]!
                let nR = nodeById[rhs]!
                if nL.inCycle != nR.inCycle { return nL.inCycle }
                if nL.symbolCount != nR.symbolCount { return nL.symbolCount > nR.symbolCount }
                return lhs < rhs
            }
        }

        // 2. Barycenter crossing minimization (3 sweeps top-down & bottom-up).
        var orderIndex: [String: Double] = [:]
        func refreshOrderIndices() {
            for l in 0..<layers.count {
                for (idx, id) in layers[l].enumerated() {
                    orderIndex[id] = Double(idx)
                }
            }
        }
        refreshOrderIndices()

        for _ in 0..<3 {
            // Top-down sweep
            if layers.count > 1 {
                for l in 1..<layers.count {
                    layers[l].sort { lhs, rhs in
                        let bL = barycenter(of: lhs, neighbors: incoming[lhs] ?? [], orderIndex: orderIndex, fallback: orderIndex[lhs] ?? 0)
                        let bR = barycenter(of: rhs, neighbors: incoming[rhs] ?? [], orderIndex: orderIndex, fallback: orderIndex[rhs] ?? 0)
                        if abs(bL - bR) > 0.001 { return bL < bR }
                        return lhs < rhs
                    }
                    refreshOrderIndices()
                }
                // Bottom-up sweep
                for l in stride(from: layers.count - 2, through: 0, by: -1) {
                    layers[l].sort { lhs, rhs in
                        let bL = barycenter(of: lhs, neighbors: outgoing[lhs] ?? [], orderIndex: orderIndex, fallback: orderIndex[lhs] ?? 0)
                        let bR = barycenter(of: rhs, neighbors: outgoing[rhs] ?? [], orderIndex: orderIndex, fallback: orderIndex[rhs] ?? 0)
                        if abs(bL - bR) > 0.001 { return bL < bR }
                        return lhs < rhs
                    }
                    refreshOrderIndices()
                }
            }
        }

        // 3. Card sizing & initial centered row coordinates.
        var sizeById: [String: (w: Double, h: Double)] = [:]
        for n in sortedNodes {
            sizeById[n.id] = cardSize(for: n)
        }

        let horizontalGap = 38.0
        let verticalPitch = 132.0
        var posById: [String: (x: Double, y: Double)] = [:]

        for (l, row) in layers.enumerated() where !row.isEmpty {
            let widths = row.map { sizeById[$0]?.w ?? 188.0 }
            let totalW = widths.reduce(0, +) + Double(max(0, row.count - 1)) * horizontalGap
            var cursorX = -totalW * 0.5
            let y = Double(l) * verticalPitch
            for (idx, id) in row.enumerated() {
                let w = widths[idx]
                posById[id] = (cursorX + w * 0.5, y)
                cursorX += w + horizontalGap
            }
        }

        // 4. Deterministic horizontal spring relaxation with strict non-overlap enforcement.
        for _ in 0..<4 {
            for row in layers where !row.isEmpty {
                var targetX: [Double] = []
                targetX.reserveCapacity(row.count)
                for id in row {
                    let currentX = posById[id]?.x ?? 0
                    let neighbors = (incoming[id] ?? []) + (outgoing[id] ?? [])
                    if neighbors.isEmpty {
                        targetX.append(currentX)
                    } else {
                        let avg = neighbors.compactMap { posById[$0]?.x }.reduce(0, +) / Double(neighbors.count)
                        targetX.append(currentX * 0.55 + avg * 0.45)
                    }
                }
                // Enforce left-to-right minimum spacing so cards never collide.
                for i in 1..<row.count {
                    let prevW = sizeById[row[i - 1]]?.w ?? 188.0
                    let curW = sizeById[row[i]]?.w ?? 188.0
                    let minAllowed = targetX[i - 1] + (prevW + curW) * 0.5 + horizontalGap
                    if targetX[i] < minAllowed {
                        targetX[i] = minAllowed
                    }
                }
                // Re-center row around its midpoint to avoid horizontal drift.
                if let firstX = targetX.first, let lastX = targetX.last {
                    let shift = (firstX + lastX) * 0.5
                    for i in 0..<row.count {
                        let id = row[i]
                        if let cur = posById[id] {
                            posById[id] = (targetX[i] - shift, cur.y)
                        }
                    }
                }
            }
        }

        // 5. Build positioned nodes & bounds.
        var positioned: [CodeGraphPositionedNode] = []
        positioned.reserveCapacity(sortedNodes.count)
        var minX = Double.infinity
        var maxX = -Double.infinity
        var minY = Double.infinity
        var maxY = -Double.infinity

        for n in sortedNodes {
            let p = posById[n.id] ?? (0, 0)
            let s = sizeById[n.id] ?? (188, 62)
            let item = CodeGraphPositionedNode(
                node: n,
                x: p.x,
                y: p.y,
                width: s.w,
                height: s.h,
                layer: layerById[n.id] ?? 0,
                subsystem: subsystemById[n.id] ?? ""
            )
            positioned.append(item)
            minX = min(minX, item.minX)
            maxX = max(maxX, item.maxX)
            minY = min(minY, item.minY)
            maxY = max(maxY, item.maxY)
        }

        let padding = 64.0
        let bounds = CodeGraphBounds(
            minX: minX.isFinite ? minX - padding : -200,
            maxX: maxX.isFinite ? maxX + padding : 200,
            minY: minY.isFinite ? minY - padding : -150,
            maxY: maxY.isFinite ? maxY + padding : 150
        )

        let sortedEdges = validEdges.sorted { lhs, rhs in
            if lhs.from != rhs.from { return lhs.from < rhs.from }
            if lhs.to != rhs.to { return lhs.to < rhs.to }
            return lhs.kind < rhs.kind
        }
        return CodeGraphLayout(nodes: positioned, edges: sortedEdges, bounds: bounds)
    }

    /// Hit-tests a world coordinate against positioned package node cards.
    public static func hitTest(
        worldX: Double,
        worldY: Double,
        nodes: [CodeGraphPositionedNode],
        tolerance: Double = 6.0
    ) -> CodeGraphPositionedNode? {
        for item in nodes.reversed() {
            if worldX >= item.minX - tolerance && worldX <= item.maxX + tolerance &&
                worldY >= item.minY - tolerance && worldY <= item.maxY + tolerance {
                return item
            }
        }
        return nil
    }

    /// Computes 1-hop incoming and outgoing neighborhood for hover/selection spotlighting.
    public static func neighborhood(
        of nodeId: String,
        edges: [CodeGraphPackageEdge]
    ) -> CodeGraphNeighborhood {
        var incomingNodes = Set<String>()
        var outgoingNodes = Set<String>()
        var incomingEdges: [CodeGraphPackageEdge] = []
        var outgoingEdges: [CodeGraphPackageEdge] = []

        for edge in edges {
            if edge.to == nodeId {
                incomingNodes.insert(edge.from)
                incomingEdges.append(edge)
            }
            if edge.from == nodeId {
                outgoingNodes.insert(edge.to)
                outgoingEdges.append(edge)
            }
        }

        return CodeGraphNeighborhood(
            focusId: nodeId,
            incomingNodeIds: incomingNodes,
            outgoingNodeIds: outgoingNodes,
            incomingEdges: incomingEdges,
            outgoingEdges: outgoingEdges
        )
    }

    /// Returns all cycles (from `PackageGraphResult.cycles`) that include `nodeId`.
    public static func cycles(containing nodeId: String, in graph: PackageGraphResult) -> [[String]] {
        graph.cycles.filter { $0.contains(nodeId) }
    }

    /// Extracts a clean subsystem key (first 2 path segments) for grouping packages visually.
    public static func subsystemKey(for dir: String) -> String {
        let trimmed = dir.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        if trimmed.isEmpty || trimmed == "." { return "root" }
        let parts = trimmed.split(separator: "/").map(String.init)
        if parts.count >= 2 {
            return "\(parts[0])/\(parts[1])"
        }
        return parts[0]
    }

    /// Card dimensions scaled subtly by package name length and symbol density.
    public static func cardSize(for node: CodeGraphPackageNode) -> (w: Double, h: Double) {
        let nameBonus = min(46.0, Double(max(0, node.name.count - 8)) * 4.2)
        let symBonus = min(22.0, log10(Double(max(1, node.symbolCount))) * 8.0)
        let width = max(168.0, min(236.0, 168.0 + nameBonus + symBonus * 0.5))
        let height = max(58.0, min(72.0, 58.0 + symBonus * 0.55))
        return (width, height)
    }

    private static func barycenter(
        of id: String,
        neighbors: [String],
        orderIndex: [String: Double],
        fallback: Double
    ) -> Double {
        let vals = neighbors.compactMap { orderIndex[$0] }
        guard !vals.isEmpty else { return fallback }
        return vals.reduce(0, +) / Double(vals.count)
    }

    // MARK: - Risk, Role & Language Display Helpers

    public static func riskLabel(_ riskLevel: String) -> String {
        switch riskLevel.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "critical": return "CRITICAL"
        case "high": return "HIGH"
        case "medium": return "MEDIUM"
        default: return "LOW"
        }
    }

    public static func riskTone(_ riskLevel: String) -> Tone {
        switch riskLevel.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "critical": return .danger
        case "high": return .blocked
        case "medium": return .warning
        default: return .done
        }
    }

    public static func riskHex(_ riskLevel: String) -> String {
        switch riskLevel.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "critical": return "#DC2626"
        case "high": return "#EA580C"
        case "medium": return "#D97706"
        default: return "#16A34A"
        }
    }

    public static func roleLabel(_ role: String) -> String {
        switch role.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "handler": return "Handler"
        case "service": return "Service"
        case "ui": return "UI"
        case "test": return "Test"
        default: return "Other"
        }
    }

    public static func roleTone(_ role: String) -> Tone {
        switch role.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "handler": return .danger
        case "ui": return .accent
        case "service": return .warning
        case "test": return .done
        default: return .neutral
        }
    }

    public static func languageLabel(_ language: String) -> String {
        switch language.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "go": return "Go"
        case "swift": return "Swift"
        case "ts", "typescript": return "TypeScript"
        case "js", "javascript": return "JavaScript"
        default:
            let clean = language.trimmingCharacters(in: .whitespacesAndNewlines)
            return clean.isEmpty ? "Other" : clean.capitalized
        }
    }

    public static func languageAccentHex(_ language: String) -> String {
        switch language.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "go": return "#00ADD8"
        case "swift": return "#F05138"
        case "ts", "typescript": return "#3178C6"
        case "js", "javascript": return "#EAB308"
        default: return "#64748B"
        }
    }

    /// Generates a copyable test command hint for impacted test files (Go / Swift / JS).
    public static func suggestedTestCommand(for affectedTests: [String]) -> String? {
        guard !affectedTests.isEmpty else { return nil }
        let goDirs = Set(affectedTests.filter { $0.hasSuffix("_test.go") }.map { path -> String in
            let dir = (path as NSString).deletingLastPathComponent
            return dir.isEmpty ? "." : "./\(dir)"
        }).sorted()
        if !goDirs.isEmpty {
            let trimmed = goDirs.map { $0.hasPrefix("./server/") ? "./" + String($0.dropFirst("./server/".count)) : $0 }
            return "cd server && go test \(trimmed.joined(separator: " "))"
        }
        let swiftTests = affectedTests.filter { $0.hasSuffix(".swift") }
        if !swiftTests.isEmpty {
            let filters = Set(swiftTests.map { (($0 as NSString).lastPathComponent as NSString).deletingPathExtension }).sorted()
            return "cd macos && swift test --filter '\(filters.joined(separator: "|"))'"
        }
        return nil
    }

    // MARK: - Navigation Jump Helpers

    public static func devWorkspaceHref(repoPath: String? = nil) -> String {
        guard let repoPath, !repoPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return "/dev"
        }
        let encoded = APIPath.escape(repoPath.trimmingCharacters(in: .whitespacesAndNewlines))
        return "/dev?cwd=\(encoded)"
    }

    public static func prWorkbenchHref() -> String {
        "/prs"
    }
}
