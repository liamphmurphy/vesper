import Foundation
import VesperClient

/// Platform-neutral ELK graph input and layout output types (matching ELK JSON schema).
public struct ELKPoint: Codable, Sendable, Equatable, Hashable {
    public var x: Double
    public var y: Double

    public init(x: Double, y: Double) {
        self.x = x
        self.y = y
    }
}

public struct ELKPort: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var x: Double?
    public var y: Double?
    public var width: Double?
    public var height: Double?
    public var layoutOptions: [String: String]?

    public init(
        id: String,
        x: Double? = nil,
        y: Double? = nil,
        width: Double? = nil,
        height: Double? = nil,
        layoutOptions: [String: String]? = nil
    ) {
        self.id = id
        self.x = x
        self.y = y
        self.width = width
        self.height = height
        self.layoutOptions = layoutOptions
    }
}

public struct ELKEdgeSection: Codable, Sendable, Equatable, Hashable {
    public var id: String?
    public var startPoint: ELKPoint
    public var endPoint: ELKPoint
    public var bendPoints: [ELKPoint]?

    public init(
        id: String? = nil,
        startPoint: ELKPoint,
        endPoint: ELKPoint,
        bendPoints: [ELKPoint]? = nil
    ) {
        self.id = id
        self.startPoint = startPoint
        self.endPoint = endPoint
        self.bendPoints = bendPoints
    }

    /// All points along this section in order: start -> bendPoints -> end.
    public var polyline: [ELKPoint] {
        var pts = [startPoint]
        if let bendPoints { pts.append(contentsOf: bendPoints) }
        pts.append(endPoint)
        return pts
    }
}

public struct ELKEdge: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var sources: [String]
    public var targets: [String]
    public var sections: [ELKEdgeSection]?
    public var layoutOptions: [String: String]?

    public init(
        id: String,
        sources: [String],
        targets: [String],
        sections: [ELKEdgeSection]? = nil,
        layoutOptions: [String: String]? = nil
    ) {
        self.id = id
        self.sources = sources
        self.targets = targets
        self.sections = sections
        self.layoutOptions = layoutOptions
    }
}

public struct ELKNode: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var x: Double?
    public var y: Double?
    public var width: Double
    public var height: Double
    public var ports: [ELKPort]?
    public var children: [ELKNode]?
    public var edges: [ELKEdge]?
    public var layoutOptions: [String: String]?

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
        self.id = id
        self.x = x
        self.y = y
        self.width = width
        self.height = height
        self.ports = ports
        self.children = children
        self.edges = edges
        self.layoutOptions = layoutOptions
    }
}

public struct ELKGraph: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var x: Double?
    public var y: Double?
    public var width: Double?
    public var height: Double?
    public var layoutOptions: [String: String]?
    public var children: [ELKNode]
    public var edges: [ELKEdge]

    public init(
        id: String = "root",
        x: Double? = nil,
        y: Double? = nil,
        width: Double? = nil,
        height: Double? = nil,
        layoutOptions: [String: String]? = ELKGraph.defaultLayeredOptions,
        children: [ELKNode],
        edges: [ELKEdge]
    ) {
        self.id = id
        self.x = x
        self.y = y
        self.width = width
        self.height = height
        self.layoutOptions = layoutOptions
        self.children = children
        self.edges = edges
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
        let encoded: String
        do {
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.sortedKeys]
            let data = try encoder.encode(graph)
            guard let text = String(data: data, encoding: .utf8) else {
                throw ELKLayoutError.encodingFailed("UTF-8 conversion failed")
            }
            encoded = text
        } catch let err as ELKLayoutError {
            throw err
        } catch {
            throw ELKLayoutError.encodingFailed(error.localizedDescription)
        }

        let resolvedJSON: String
        do {
            resolvedJSON = try elkLayoutJson(graphJson: encoded)
        } catch {
            throw ELKLayoutError.layoutFailed(error.localizedDescription)
        }

        guard let data = resolvedJSON.data(using: .utf8) else {
            throw ELKLayoutError.decodingFailed("UTF-8 conversion failed")
        }

        do {
            return try JSONDecoder().decode(ELKGraph.self, from: data)
        } catch {
            throw ELKLayoutError.decodingFailed(error.localizedDescription)
        }
    }
}
