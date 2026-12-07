import Foundation
import VesperClient

/// Platform-neutral ELK graph input and layout output types (matching ELK JSON schema).
public typealias ELKPoint = ElkPoint
public typealias ELKPort = ElkPort
public typealias ELKEdgeSection = ElkEdgeSection
public typealias ELKEdge = ElkEdge
public typealias ELKNode = ElkNode
public typealias ELKGraph = ElkGraph

extension ElkPoint: Encodable, Decodable {
    private enum CodingKeys: String, CodingKey {
        case x, y
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            x: try c.decode(Double.self, forKey: .x),
            y: try c.decode(Double.self, forKey: .y)
        )
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(x, forKey: .x)
        try c.encode(y, forKey: .y)
    }
}

extension ElkEdgeSection: Encodable, Decodable {
    private enum CodingKeys: String, CodingKey {
        case id, startPoint, endPoint, bendPoints
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            id: try c.decodeIfPresent(String.self, forKey: .id),
            startPoint: try c.decode(ElkPoint.self, forKey: .startPoint),
            endPoint: try c.decode(ElkPoint.self, forKey: .endPoint),
            bendPoints: try c.decodeIfPresent([ElkPoint].self, forKey: .bendPoints)
        )
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeIfPresent(id, forKey: .id)
        try c.encode(startPoint, forKey: .startPoint)
        try c.encode(endPoint, forKey: .endPoint)
        try c.encodeIfPresent(bendPoints, forKey: .bendPoints)
    }

    /// All points along this section in order: start -> bendPoints -> end.
    public var polyline: [ELKPoint] {
        var pts = [startPoint]
        if let bendPoints { pts.append(contentsOf: bendPoints) }
        pts.append(endPoint)
        return pts
    }
}

extension ElkEdge {
    public init(
        id: String,
        sources: [String],
        targets: [String],
        sections: [ELKEdgeSection]? = nil,
        layoutOptions: [String: String]? = nil
    ) {
        self.init(
            id: id,
            sources: sources,
            targets: targets,
            labels: nil,
            sections: sections,
            layoutOptions: layoutOptions
        )
    }
}

extension ElkNode {
    public init(
        id: String,
        x: Double? = nil,
        y: Double? = nil,
        width: Double,
        height: Double,
        ports: [ELKPort]? = nil,
        children: [ELKNode]? = nil,
        edges: [ELKEdge]? = nil,
        layoutOptions: [String: String]? = nil
    ) {
        self.init(
            id: id,
            x: x,
            y: y,
            width: width,
            height: height,
            ports: ports,
            children: children,
            edges: edges,
            labels: nil,
            layoutOptions: layoutOptions
        )
    }
}

extension ElkGraph {
    public init(
        id: String = "root",
        layoutOptions: [String: String]? = ELKGraph.defaultLayeredOptions,
        children: [ELKNode],
        edges: [ELKEdge]
    ) {
        self.init(
            id: id,
            x: nil,
            y: nil,
            width: nil,
            height: nil,
            layoutOptions: layoutOptions,
            children: children,
            edges: edges
        )
    }

    public static let defaultLayeredOptions: [String: String] = [
        "elk.algorithm": "layered",
        "elk.direction": "RIGHT",
        "elk.spacing.nodeNode": "28",
        "elk.layered.spacing.nodeNodeBetweenLayers": "48",
        "elk.edgeRouting": "ORTHOGONAL",
    ]
}

public enum ELKLayoutError: Error, Sendable, Equatable, LocalizedError {
    case bundleMissing(String)
    case contextInitFailed(String)
    case encodingFailed(String)
    case layoutFailed(String)
    case decodingFailed(String)

    public var errorDescription: String? {
        switch self {
        case .bundleMissing(let msg): "ELK bundle missing: \(msg)"
        case .contextInitFailed(let msg): "ELK init failed: \(msg)"
        case .encodingFailed(let msg): "ELK input encoding failed: \(msg)"
        case .layoutFailed(let msg): "ELK layout failed: \(msg)"
        case .decodingFailed(let msg): "ELK output decoding failed: \(msg)"
        }
    }
}

/// Runs the native Rust Sugiyama layered DAG layout engine (`rust/vesper-client`, `layout` module)
/// offline off the main thread.
public actor ELKLayoutEngine {
    public static let shared = ELKLayoutEngine()

    /// Retained for source compatibility; always nil for the compiled-in Rust layout engine.
    public private(set) var loadError: String?

    /// `scriptURL` is ignored and kept only for source compatibility.
    public init(scriptURL: URL? = nil) {
        _ = scriptURL
    }

    /// Computes node coordinates (`x`, `y`) and routed edge sections for `graph`.
    public func layout(graph: ELKGraph) throws -> ELKGraph {
        do {
            return try elkLayoutGraph(graph: graph)
        } catch {
            throw ELKLayoutError.layoutFailed(error.localizedDescription)
        }
    }
}
