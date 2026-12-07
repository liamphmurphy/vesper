import CoreGraphics
import Foundation
import VesperClient

typealias MermaidGraphInput = EmGraphInput
typealias MermaidGraphLayout = EmGraphLayout

extension EmGraphDirection {
    var elkName: String {
        switch self {
        case .down: "DOWN"
        case .up: "UP"
        case .right: "RIGHT"
        case .left: "LEFT"
        }
    }
}

enum MermaidLayered {
    static func layout(_ g: EmGraphInput, diagram: String) throws(NativeMermaidError) -> EmGraphLayout {
        guard g.nodes.count + g.clusters.count <= NativeMermaid.maxNodes else { throw .tooLarge }
        guard g.edges.count <= NativeMermaid.maxEdges else { throw .tooLarge }

        // ELK ids are namespaced so a node and a cluster can't collide, and edges are numbered.
        func nid(_ id: String) -> String { "n\u{1F}" + id }
        func cid(_ id: String) -> String { "c\u{1F}" + id }
        let clusterIDs = Set(g.clusters.map(\.id))
        func ref(_ id: String) -> String { clusterIDs.contains(id) ? cid(id) : nid(id) }

        // Children keep their declaration order (nodes and clusters interleaved), which ELK's
        // model-order strategy then respects.
        var kids: [String: [(seq: Int64, node: Int?, cluster: Int?)]] = [:]
        for (i, n) in g.nodes.enumerated() { kids[n.parent ?? "", default: []].append((n.seq, i, nil)) }
        for (i, c) in g.clusters.enumerated() { kids[c.parent ?? "", default: []].append((c.seq, nil, i)) }
        var visiting: Set<String> = []
        func children(of parent: String) -> [ElkNode] {
            guard !visiting.contains(parent) else { return [] }
            visiting.insert(parent)
            defer { visiting.remove(parent) }
            return (kids[parent] ?? []).sorted { $0.seq < $1.seq }.map { item in
                if let i = item.node {
                    let n = g.nodes[i]
                    return ElkNode(
                        id: nid(n.id), x: nil, y: nil,
                        width: n.size.width.rounded(.up), height: n.size.height.rounded(.up),
                        ports: nil, children: nil, edges: nil, labels: nil, layoutOptions: nil
                    )
                }
                let c = g.clusters[item.cluster ?? 0]
                let inner = children(of: c.id)
                return ElkNode(
                    id: cid(c.id), x: nil, y: nil,
                    width: inner.isEmpty ? c.minWidth : nil,
                    height: inner.isEmpty ? c.header + 20 : nil,
                    ports: nil,
                    children: inner.isEmpty ? nil : inner,
                    edges: nil, labels: nil,
                    layoutOptions: [
                        "elk.padding": "[top=\(MermaidSVG.num(c.header)),left=14,bottom=14,right=14]",
                        "elk.nodeSize.constraints": "[MINIMUM_SIZE]",
                        "elk.nodeSize.minimum": "(\(MermaidSVG.num(c.minWidth)),\(MermaidSVG.num(c.header + 20)))",
                    ]
                )
            }
        }
        let edges = g.edges.map { e in
            ElkEdge(
                id: e.id, sources: [ref(e.source)], targets: [ref(e.target)],
                labels: e.label.map {
                    // elkjs only reserves room for a label that has text, and only centres
                    // it on the edge when `inline` is set on the label itself.
                    [ElkLabel(
                        width: $0.width.rounded(.up), height: $0.height.rounded(.up),
                        text: " ", layoutOptions: ["elk.edgeLabels.inline": "true"], x: nil, y: nil
                    )]
                },
                sections: nil, layoutOptions: nil
            )
        }
        let root = ElkGraph(
            id: "root", x: nil, y: nil, width: nil, height: nil,
            layoutOptions: [
                "elk.algorithm": "layered",
                "elk.direction": g.direction.elkName,
                "elk.hierarchyHandling": "INCLUDE_CHILDREN",
                "elk.edgeRouting": "ORTHOGONAL",
                "elk.json.shapeCoords": "ROOT",
                "elk.json.edgeCoords": "ROOT",
                "elk.padding": "[top=0,left=0,bottom=0,right=0]",
                "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
                "elk.layered.nodePlacement.bk.fixedAlignment": "BALANCED",
                "elk.edgeLabels.placement": "CENTER",
                "elk.edgeLabels.inline": "true",
                "elk.spacing.nodeNode": MermaidSVG.num(g.nodeSpacing),
                "elk.layered.spacing.nodeNodeBetweenLayers": MermaidSVG.num(g.layerSpacing),
                "elk.spacing.edgeNode": "16",
                "elk.spacing.edgeEdge": "12",
                "elk.layered.spacing.edgeNodeBetweenLayers": "18",
                "elk.layered.spacing.edgeEdgeBetweenLayers": "12",
                "elk.spacing.edgeLabel": "4",
                "elk.spacing.labelNode": "6",
                "elk.randomSeed": "1",
            ],
            children: children(of: ""),
            edges: edges
        )

        let laid: ElkGraph
        do {
            laid = try elkLayoutGraph(graph: root)
        } catch {
            throw .unsupportedDiagram(diagram)
        }

        var nodes: [EmLayoutRectEntry] = []
        var clusters: [EmLayoutRectEntry] = []
        func visit(_ n: ElkNode) {
            let r = EmMermaidRect(x: n.x ?? 0, y: n.y ?? 0, width: n.width ?? 0, height: n.height ?? 0)
            if n.id.hasPrefix("n\u{1F}") { nodes.append(EmLayoutRectEntry(id: String(n.id.dropFirst(2)), rect: r)) }
            if n.id.hasPrefix("c\u{1F}") { clusters.append(EmLayoutRectEntry(id: String(n.id.dropFirst(2)), rect: r)) }
            for c in n.children ?? [] { visit(c) }
        }
        for c in laid.children { visit(c) }

        var outEdges: [EmLayoutEdgeEntry] = []
        var outLabels: [EmLayoutRectEntry] = []
        for e in laid.edges {
            var pts: [CGPoint] = []
            for s in e.sections ?? [] {
                for p in [s.startPoint] + (s.bendPoints ?? []) + [s.endPoint] {
                    let q = CGPoint(x: p.x, y: p.y)
                    if pts.last != q { pts.append(q) }
                }
            }
            outEdges.append(EmLayoutEdgeEntry(id: e.id, points: pts.map { EmMermaidPoint(x: $0.x, y: $0.y) }))
            // ELK places each label in the room it reserved on the edge. A position that isn't on
            // the routed edge (a label at its container's origin) falls back to halfway along it,
            // as mermaid places labels.
            if let l = e.labels?.first {
                if let x = l.x, let y = l.y,
                   Self.distance(from: CGPoint(x: x + l.width / 2, y: y + l.height / 2), to: pts) <= max(l.width, l.height) / 2 + 2 {
                    outLabels.append(EmLayoutRectEntry(id: e.id, rect: EmMermaidRect(x: x, y: y, width: l.width, height: l.height)))
                } else if let mid = Self.midpoint(pts) {
                    outLabels.append(EmLayoutRectEntry(id: e.id, rect: EmMermaidRect(x: mid.x - l.width / 2, y: mid.y - l.height / 2, width: l.width, height: l.height)))
                }
            }
        }
        return EmGraphLayout(
            nodes: nodes,
            clusters: clusters,
            edges: outEdges,
            labels: outLabels,
            size: EmMermaidSize(width: laid.width ?? 0, height: laid.height ?? 0)
        )
    }

    /// The point halfway along a polyline by length; nil for one with no points.
    static func midpoint(_ pts: [CGPoint]) -> CGPoint? {
        guard let first = pts.first else { return nil }
        let lengths = zip(pts, pts.dropFirst()).map { hypot($1.x - $0.x, $1.y - $0.y) }
        var remaining = lengths.reduce(0, +) / 2
        for (i, len) in lengths.enumerated() {
            if remaining <= len, len > 0 {
                let t = remaining / len, a = pts[i], b = pts[i + 1]
                return CGPoint(x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t)
            }
            remaining -= len
        }
        return pts.last ?? first
    }

    /// The shortest distance from `p` to a polyline; infinite for one with no points.
    static func distance(from p: CGPoint, to pts: [CGPoint]) -> Double {
        guard let first = pts.first else { return .infinity }
        var best = hypot(p.x - first.x, p.y - first.y)
        for (a, b) in zip(pts, pts.dropFirst()) {
            let dx = b.x - a.x, dy = b.y - a.y, len2 = dx * dx + dy * dy
            let t = len2 > 0 ? max(0, min(1, ((p.x - a.x) * dx + (p.y - a.y) * dy) / len2)) : 0
            best = min(best, hypot(p.x - (a.x + dx * t), p.y - (a.y + dy * t)))
        }
        return best
    }
}
