import CoreGraphics
import CoreText
import Foundation
import os
import VesperClient

// MARK: - Rust FFI JSON Helpers

func dsEncodeJSON<T: Encodable>(_ value: T) -> String? {
    guard let data = try? JSONEncoder().encode(value) else { return nil }
    return String(decoding: data, as: UTF8.self)
}

func dsDecodeJSON<T: Decodable>(_ type: T.Type, from json: String) -> T? {
    try? JSONDecoder().decode(type, from: Data(json.utf8))
}

// MARK: - Orthogonal Connector Router

public typealias DesignBox = DsBox

public extension DsBox {
    var cgRect: CGRect { CGRect(x: x, y: y, width: w, height: h) }
}

public extension DsPt {
    init(_ x: Double, _ y: Double) { self.init(x: x, y: y) }
}

public enum DesignConnectorRouter: Sendable {
    public static let clearance: Double = 14
}

// MARK: - Design Display List & Layout Engine

public typealias DesignDrawOp = DsDrawOp
public typealias DesignLaidPage = DsLaidPage

public extension DsLaidNode {
    var box: DesignBox {
        get { boxRect }
        set { boxRect = newValue }
    }

    init(id: String, box: DesignBox, renderBounds: DesignBox? = nil, ops: [DesignDrawOp]) {
        self.init(id: id, boxRect: box, renderBounds: renderBounds ?? box, ops: ops)
    }
}

public extension DsLaidPage {
    var box: DesignBox {
        get { boxRect }
        set { boxRect = newValue }
    }
}

public final class DesignLayoutEngine {
    public static let lineHeightFactor: Double = 1.2
    public static let bulletIndent: Double = 20
    public static let stickyText = "#1A1206"

    private let design: DesignDocument
    private let designJSON: String

    public init(design: DesignDocument) {
        self.design = design
        self.designJSON = dsEncodeJSON(design) ?? "{}"
    }

    public func resolveColor(_ c: String?, mode: DesignMode) -> String? {
        dsResolveColor(designJson: designJSON, color: c, mode: mode.rawValue)
    }

    public func resolvePaint(_ p: DesignPaint?, mode: DesignMode) -> DesignResolvedPaint? {
        guard let p, let pj = dsEncodeJSON(p) else { return nil }
        return dsResolvePaint(designJson: designJSON, paintJson: pj, mode: mode.rawValue)
    }

    public static func lineHeight(_ p: DesignParagraph) -> Double {
        (p.runs.map(\.size).max() ?? 16) * lineHeightFactor * (p.lineSpacing ?? 1)
    }

    public static func constrain(_ c: DesignNode, ow: Double, oh: Double, nw: Double, nh: Double) -> DesignNode {
        guard let nj = dsEncodeJSON(c),
              let out = try? dsConstrainNode(nodeJson: nj, ow: ow, oh: oh, nw: nw, nh: nh),
              let decoded = dsDecodeJSON(DesignNode.self, from: out) else {
            return c
        }
        return decoded
    }

    public func expand(_ n: DesignNode) -> DesignNode {
        guard let nj = dsEncodeJSON(n),
              let out = try? dsExpandNode(designJson: designJSON, nodeJson: nj),
              let decoded = dsDecodeJSON(DesignNode.self, from: out) else {
            return n
        }
        return decoded
    }

    public func hugW(_ node: DesignNode) -> Double {
        guard let nj = dsEncodeJSON(node),
              let v = try? dsHugW(designJson: designJSON, nodeJson: nj) else {
            return node.w
        }
        return v
    }

    public func widthOf(_ n: DesignNode) -> Double {
        guard let nj = dsEncodeJSON(n),
              let v = try? dsWidthOf(designJson: designJSON, nodeJson: nj) else {
            return n.w
        }
        return v
    }

    public func hugH(_ node: DesignNode, w: Double) -> Double {
        guard let nj = dsEncodeJSON(node),
              let v = try? dsHugH(designJson: designJSON, nodeJson: nj, w: w) else {
            return node.h
        }
        return v
    }

    public func layoutPage(_ page: DesignPage) -> DesignLaidPage {
        guard let pj = dsEncodeJSON(page),
              let laid = try? dsLayoutPage(designJson: designJSON, pageJson: pj) else {
            return DesignLaidPage(
                nodes: [],
                connectors: [],
                boxRect: DesignBox(x: 0, y: 0, w: 0, h: 0),
                background: nil,
                boxes: [:],
                rotations: [:],
                local: [:],
                overflow: []
            )
        }
        return laid
    }

    public static func settle(_ design: DesignDocument) -> DesignDocument {
        guard let dj = dsEncodeJSON(design),
              let out = try? dsSettleDocument(designJson: dj),
              let decoded = dsDecodeJSON(DesignDocument.self, from: out) else {
            return design
        }
        return decoded
    }
}

// MARK: - CoreGraphics Renderer for DesignDrawOps (120Hz Editor, Present Mode & PDF Export)

