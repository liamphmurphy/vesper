import CoreGraphics
import CoreText
import Foundation
import os
import VesperClient

// MARK: - Rust FFI Conversion Helpers

extension DesignBox {
    var dsBox: DsBox { DsBox(x: x, y: y, w: w, h: h) }
    init(_ b: DsBox) { self.init(x: b.x, y: b.y, w: b.w, h: b.h) }
}

extension DesignPt {
    var dsPt: DsPt { DsPt(x: x, y: y) }
    init(_ p: DsPt) { self.init(p.x, p.y) }
}

extension DesignResolvedPaint {
    var dsPaint: DsResolvedPaint {
        switch self {
        case .color(let hex): .color(hex: hex)
        case .gradient(let angle, let start, let end): .gradient(angle: angle, start: start, end: end)
        }
    }

    init(_ p: DsResolvedPaint) {
        switch p {
        case .color(let hex): self = .color(hex)
        case .gradient(let angle, let start, let end): self = .gradient(angle: angle, start: start, end: end)
        }
    }
}

extension DesignDrawOp {
    var dsOp: DsDrawOp {
        switch self {
        case .rect(let x, let y, let w, let h, let r, let fill, let stroke, let sw, let dash, let opacity, let el):
            .rect(x: x, y: y, w: w, h: h, r: r, fill: fill?.dsPaint, stroke: stroke, sw: sw, dash: dash, opacity: opacity, el: el)
        case .ellipse(let x, let y, let w, let h, let fill, let stroke, let sw, let dash, let opacity, let el):
            .ellipse(x: x, y: y, w: w, h: h, fill: fill?.dsPaint, stroke: stroke, sw: sw, dash: dash, opacity: opacity, el: el)
        case .path(let d, let box, let fill, let stroke, let sw, let dash, let cap, let join, let opacity, let el):
            .path(d: d, boxRect: box.dsBox, fill: fill?.dsPaint, stroke: stroke, sw: sw, dash: dash, cap: cap, join: join, opacity: opacity, el: el)
        case .polyline(let points, let stroke, let sw, let dash, let join, let opacity, let el):
            .polyline(points: points.map(\.dsPt), stroke: stroke, sw: sw, dash: dash, join: join, opacity: opacity, el: el)
        case .image(let asset, let x, let y, let w, let h, let r, let src, let iw, let ih, let alt, let opacity, let el):
            .image(asset: asset, x: x, y: y, w: w, h: h, r: r, src: src.dsBox, iw: Int32(iw), ih: Int32(ih), alt: alt, opacity: opacity, el: el)
        case .text(let x, let y, let text, let weight, let italic, let size, let fill, let opacity, let el):
            .text(x: x, y: y, text: text, weight: Int32(weight), italic: italic, size: size, fill: fill, opacity: opacity, el: el)
        case .clip(let x, let y, let w, let h, let r):
            .clip(x: x, y: y, w: w, h: h, r: r)
        case .unclip:
            .unclip
        case .rotate(let deg, let cx, let cy):
            .rotate(deg: deg, cx: cx, cy: cy)
        case .unrotate:
            .unrotate
        }
    }

    init(_ op: DsDrawOp) {
        switch op {
        case .rect(let x, let y, let w, let h, let r, let fill, let stroke, let sw, let dash, let opacity, let el):
            self = .rect(x: x, y: y, w: w, h: h, r: r, fill: fill.map(DesignResolvedPaint.init), stroke: stroke, sw: sw, dash: dash, opacity: opacity, el: el)
        case .ellipse(let x, let y, let w, let h, let fill, let stroke, let sw, let dash, let opacity, let el):
            self = .ellipse(x: x, y: y, w: w, h: h, fill: fill.map(DesignResolvedPaint.init), stroke: stroke, sw: sw, dash: dash, opacity: opacity, el: el)
        case .path(let d, let boxRect, let fill, let stroke, let sw, let dash, let cap, let join, let opacity, let el):
            self = .path(d: d, box: DesignBox(boxRect), fill: fill.map(DesignResolvedPaint.init), stroke: stroke, sw: sw, dash: dash, cap: cap, join: join, opacity: opacity, el: el)
        case .polyline(let points, let stroke, let sw, let dash, let join, let opacity, let el):
            self = .polyline(points: points.map(DesignPt.init), stroke: stroke, sw: sw, dash: dash, join: join, opacity: opacity, el: el)
        case .image(let asset, let x, let y, let w, let h, let r, let src, let iw, let ih, let alt, let opacity, let el):
            self = .image(asset: asset, x: x, y: y, w: w, h: h, r: r, src: DesignBox(src), iw: Int(iw), ih: Int(ih), alt: alt, opacity: opacity, el: el)
        case .text(let x, let y, let text, let weight, let italic, let size, let fill, let opacity, let el):
            self = .text(x: x, y: y, text: text, weight: Int(weight), italic: italic, size: size, fill: fill, opacity: opacity, el: el)
        case .clip(let x, let y, let w, let h, let r):
            self = .clip(x: x, y: y, w: w, h: h, r: r)
        case .unclip:
            self = .unclip
        case .rotate(let deg, let cx, let cy):
            self = .rotate(deg: deg, cx: cx, cy: cy)
        case .unrotate:
            self = .unrotate
        }
    }
}

func dsEncodeJSON<T: Encodable>(_ value: T) -> String? {
    guard let data = try? JSONEncoder().encode(value) else { return nil }
    return String(decoding: data, as: UTF8.self)
}

func dsDecodeJSON<T: Decodable>(_ type: T.Type, from json: String) -> T? {
    try? JSONDecoder().decode(type, from: Data(json.utf8))
}

// MARK: - Orthogonal Connector Router (exact port of web/lib/designs/route.ts)

public struct DesignBox: Codable, Sendable, Equatable, Hashable {
    public var x: Double
    public var y: Double
    public var w: Double
    public var h: Double

    public init(x: Double, y: Double, w: Double, h: Double) {
        self.x = x; self.y = y; self.w = w; self.h = h
    }

    public var cgRect: CGRect { CGRect(x: x, y: y, width: w, height: h) }
}

public struct DesignPt: Sendable, Equatable, Hashable {
    public var x: Double
    public var y: Double

    public init(_ x: Double, _ y: Double) { self.x = x; self.y = y }
}

public enum DesignConnectorRouter: Sendable {
    public static let stubLen: Double = 20
    public static let clearance: Double = 14
    public static let bendPenalty: Double = 36

    public static func anchorPoint(_ b: DesignBox, _ anchor: String) -> DesignPt {
        DesignPt(dsAnchorPoint(b: b.dsBox, anchor: anchor))
    }

    public static func autoAnchor(from: DesignBox, to: DesignBox) -> String {
        dsAutoAnchor(from: from.dsBox, to: to.dsBox)
    }

    public static func simplify(_ pts: [DesignPt]) -> [DesignPt] {
        dsSimplifyPoints(pts: pts.map(\.dsPt)).map(DesignPt.init)
    }

    public static func simpleRoute(fb: DesignBox, fa: String, tb: DesignBox, ta: String) -> [DesignPt] {
        dsSimpleRoute(fb: fb.dsBox, fa: fa, tb: tb.dsBox, ta: ta).map(DesignPt.init)
    }

    public static func routeOrthogonal(fb: DesignBox, fa: String, tb: DesignBox, ta: String, obstacles: [DesignBox] = []) -> [DesignPt] {
        dsRouteOrthogonal(fb: fb.dsBox, fa: fa, tb: tb.dsBox, ta: ta, obstacles: obstacles.map(\.dsBox)).map(DesignPt.init)
    }

    public static func clipEnd(_ end: DesignPt, prev: DesignPt, box: DesignBox, outline: String) -> DesignPt {
        DesignPt(dsClipEnd(end: end.dsPt, prev: prev.dsPt, b: box.dsBox, outline: outline))
    }

    public static func connectorPath(
        fb: DesignBox,
        tb: DesignBox,
        fromAnchor: String?,
        toAnchor: String?,
        fromOutline: String = "box",
        toOutline: String = "box",
        straight: Bool = false,
        storedPoints: [DesignPt]? = nil,
        obstacles: [DesignBox] = []
    ) -> [DesignPt] {
        dsConnectorPath(
            fb: fb.dsBox,
            tb: tb.dsBox,
            fromAnchor: fromAnchor,
            toAnchor: toAnchor,
            fromOutline: fromOutline,
            toOutline: toOutline,
            straight: straight,
            storedPoints: storedPoints?.map(\.dsPt),
            obstacles: obstacles.map(\.dsBox)
        ).map(DesignPt.init)
    }
}

// MARK: - Design Display List & Layout Engine (exact port of web/lib/designs/layout.ts)

public enum DesignDrawOp: Sendable, Equatable {
    case rect(x: Double, y: Double, w: Double, h: Double, r: Double, fill: DesignResolvedPaint?, stroke: String?, sw: Double, dash: [Double], opacity: Double, el: String)
    case ellipse(x: Double, y: Double, w: Double, h: Double, fill: DesignResolvedPaint?, stroke: String?, sw: Double, dash: [Double], opacity: Double, el: String)
    case path(d: String, box: DesignBox, fill: DesignResolvedPaint?, stroke: String?, sw: Double, dash: [Double], cap: String?, join: String?, opacity: Double, el: String)
    case polyline(points: [DesignPt], stroke: String, sw: Double, dash: [Double], join: String?, opacity: Double, el: String)
    case image(asset: String, x: Double, y: Double, w: Double, h: Double, r: Double, src: DesignBox, iw: Int, ih: Int, alt: String, opacity: Double, el: String)
    case text(x: Double, y: Double, text: String, weight: Int, italic: Bool, size: Double, fill: String, opacity: Double, el: String)
    case clip(x: Double, y: Double, w: Double, h: Double, r: Double)
    case unclip
    case rotate(deg: Double, cx: Double, cy: Double)
    case unrotate
}

public struct DesignLaidNode: Sendable, Equatable {
    public var id: String
    public var box: DesignBox
    public var renderBounds: DesignBox
    public var ops: [DesignDrawOp]

    public init(id: String, box: DesignBox, renderBounds: DesignBox? = nil, ops: [DesignDrawOp]) {
        self.id = id
        self.box = box
        self.renderBounds = renderBounds ?? box
        self.ops = ops
    }
}

public struct DesignLaidPage: Sendable, Equatable {
    public var nodes: [DesignLaidNode]
    public var connectors: [DesignDrawOp]
    public var box: DesignBox
    public var background: String?
    public var boxes: [String: DesignBox]
    public var rotations: [String: Double]
    public var local: [String: DesignBox]
    public var overflow: Set<String>

    public var allOps: [DesignDrawOp] {
        nodes.flatMap(\.ops) + connectors
    }
}

public final class DesignLayoutEngine {
    public static let shapeInset: Double = 8
    public static let stickyInset: Double = 12
    public static let lineHeightFactor: Double = 1.2
    public static let bulletIndent: Double = 20
    public static let stickyText = "#1A1206"
    public static let stickyColors: [String: String] = [
        "yellow": "#FDE68A", "pink": "#FBCFE8", "green": "#BBF7D0",
        "blue": "#BFDBFE", "violet": "#DDD6FE", "grey": "#E5E7EB",
    ]
    public static let fallbackColors: [DesignMode: [String: String]] = [
        .light: ["text": "#16161D", "text-secondary": "#5E5E6E", "bg": "#FFFFFF", "surface": "#FFFFFF", "border": "#D9D9E3"],
        .dark: ["text": "#ECECF1", "text-secondary": "#9A9AAE", "bg": "#0C0C10", "surface": "#16161D", "border": "#2A2A36"],
    ]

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
        return dsResolvePaint(designJson: designJSON, paintJson: pj, mode: mode.rawValue).map(DesignResolvedPaint.init)
    }

    public static func dashLengths(_ dash: String?, sw: Double) -> [Double] {
        dsDashLengths(dash: dash, sw: sw)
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

    public func heightOf(_ n: DesignNode, w: Double) -> Double {
        guard let nj = dsEncodeJSON(n),
              let v = try? dsHeightOf(designJson: designJSON, nodeJson: nj, w: w) else {
            return n.h
        }
        return v
    }

    public func layoutPage(_ page: DesignPage) -> DesignLaidPage {
        guard let pj = dsEncodeJSON(page),
              let laid = try? dsLayoutPage(designJson: designJSON, pageJson: pj) else {
            return DesignLaidPage(
                nodes: [],
                connectors: [],
                box: DesignBox(x: 0, y: 0, w: 0, h: 0),
                background: nil,
                boxes: [:],
                rotations: [:],
                local: [:],
                overflow: []
            )
        }
        return DesignLaidPage(
            nodes: laid.nodes.map { n in
                DesignLaidNode(
                    id: n.id,
                    box: DesignBox(n.boxRect),
                    renderBounds: DesignBox(n.renderBounds),
                    ops: n.ops.map(DesignDrawOp.init)
                )
            },
            connectors: laid.connectors.map(DesignDrawOp.init),
            box: DesignBox(laid.boxRect),
            background: laid.background,
            boxes: laid.boxes.mapValues(DesignBox.init),
            rotations: laid.rotations,
            local: laid.local.mapValues(DesignBox.init),
            overflow: Set(laid.overflow)
        )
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

public enum DesignCGDrawer {
    private struct SendableFontBox: @unchecked Sendable {
        let font: CTFont
    }

    private struct SendableLineBox: @unchecked Sendable {
        let line: CTLine
    }

    private struct FontCacheKey: Hashable {
        let weight: Int
        let italic: Bool
        let sizeBits: UInt64
    }

    private struct TextLineCacheKey: Hashable {
        let text: String
        let weight: Int
        let italic: Bool
        let sizeBits: UInt64
        let fill: String
    }

    private static let fontCache = OSAllocatedUnfairLock<[FontCacheKey: SendableFontBox]>(initialState: [:])
    private static let lineCache = OSAllocatedUnfairLock<[TextLineCacheKey: SendableLineBox]>(initialState: [:])
    private static let rgbColorSpace = CGColorSpaceCreateDeviceRGB()

    /// Draws the infinite-canvas dot grid using a single tiled `CGPattern` fill rather than
    /// thousands of individual `CGContext.fill(CGRect)` calls per frame.
    public static func drawDotGrid(
        in ctx: CGContext,
        size: CGSize,
        camera: DesignCamera,
        dotColor: CGColor
    ) {
        let step = 20.0 * camera.z
        guard step.isFinite, step >= 8, size.width > 0, size.height > 0 else { return }
        let rawOffX = (-camera.x * camera.z).truncatingRemainder(dividingBy: step)
        let rawOffY = (-camera.y * camera.z).truncatingRemainder(dividingBy: step)
        let offX = rawOffX < 0 ? rawOffX + step : rawOffX
        let offY = rawOffY < 0 ? rawOffY + step : rawOffY

        var callbacks = CGPatternCallbacks(
            version: 0,
            drawPattern: { _, patternCtx in
                patternCtx.fill(CGRect(x: 0, y: 0, width: 1.5, height: 1.5))
            },
            releaseInfo: nil
        )
        let patternMatrix = ctx.ctm.translatedBy(x: offX, y: offY)
        let rgb = dotColor.converted(to: rgbColorSpace, intent: .defaultIntent, options: nil) ?? dotColor
        guard let components = rgb.components,
              let baseSpace = rgb.colorSpace,
              let patternSpace = CGColorSpace(patternBaseSpace: baseSpace),
              let pattern = CGPattern(
                info: nil,
                bounds: CGRect(x: 0, y: 0, width: step, height: step),
                matrix: patternMatrix,
                xStep: step,
                yStep: step,
                tiling: .constantSpacingMinimalDistortion,
                isColored: false,
                callbacks: &callbacks
              ) else {
            var rects: [CGRect] = []
            var x = offX
            while x < size.width {
                var y = offY
                while y < size.height {
                    rects.append(CGRect(x: x, y: y, width: 1.5, height: 1.5))
                    y += step
                }
                x += step
            }
            ctx.saveGState()
            ctx.setFillColor(dotColor)
            ctx.fill(rects)
            ctx.restoreGState()
            return
        }

        ctx.saveGState()
        ctx.setFillColorSpace(patternSpace)
        ctx.setFillPattern(pattern, colorComponents: components)
        ctx.fill(CGRect(origin: .zero, size: size))
        ctx.restoreGState()
    }

    /// Computes a conservative world-space bounding rect for a single leaf draw operation.
    /// Returns `nil` for gstate/transform directives (`.clip`, `.unclip`, `.rotate`, `.unrotate`).
    public static func opBounds(_ op: DesignDrawOp) -> CGRect? {
        switch op {
        case .rect(let x, let y, let w, let h, _, _, let stroke, let sw, _, _, _):
            guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { return nil }
            let pad = (stroke != nil && sw.isFinite && sw > 0) ? sw / 2 : 0
            return CGRect(x: x - pad, y: y - pad, width: max(0, w) + pad * 2, height: max(0, h) + pad * 2)
        case .ellipse(let x, let y, let w, let h, _, let stroke, let sw, _, _, _):
            guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { return nil }
            let pad = (stroke != nil && sw.isFinite && sw > 0) ? sw / 2 : 0
            return CGRect(x: x - pad, y: y - pad, width: max(0, w) + pad * 2, height: max(0, h) + pad * 2)
        case .path(_, let box, _, let stroke, let sw, _, _, _, _, _):
            guard box.x.isFinite, box.y.isFinite, box.w.isFinite, box.h.isFinite else { return nil }
            let pad = (stroke != nil && sw.isFinite && sw > 0) ? sw / 2 : 0
            return box.cgRect.standardized.insetBy(dx: -pad, dy: -pad)
        case .polyline(let pts, _, let sw, _, _, _, _):
            var minX = Double.infinity, minY = Double.infinity
            var maxX = -Double.infinity, maxY = -Double.infinity
            for p in pts where p.x.isFinite && p.y.isFinite {
                minX = min(minX, p.x); minY = min(minY, p.y)
                maxX = max(maxX, p.x); maxY = max(maxY, p.y)
            }
            guard minX.isFinite else { return nil }
            let pad = (sw.isFinite && sw > 0) ? sw / 2 : 0
            return CGRect(x: minX - pad, y: minY - pad, width: (maxX - minX) + pad * 2, height: (maxY - minY) + pad * 2)
        case .image(_, let x, let y, let w, let h, _, _, _, _, _, _, _):
            guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { return nil }
            return CGRect(x: x, y: y, width: max(0, w), height: max(0, h))
        case .text(let x, let y, let text, _, _, let size, _, _, _):
            guard x.isFinite, y.isFinite, size.isFinite, size > 0 else { return nil }
            let asc = size * 1.15
            let desc = size * 0.45
            let width = max(size, Double(text.count) * size * 0.85)
            return CGRect(x: x, y: y - asc, width: width, height: asc + desc)
        case .clip, .unclip, .rotate, .unrotate:
            return nil
        }
    }

    /// Computes a world-space bounding box covering all ops (including rotated subtrees and overflowing children).
    public static func renderBounds(of ops: [DesignDrawOp], fallback: DesignBox) -> DesignBox {
        DesignBox(dsRenderBounds(ops: ops.map(\.dsOp), fallback: fallback.dsBox))
    }

    /// Draws a laid-out page directly without allocating a flattened `allOps` array.
    /// When `visibleWorldRect` is provided, off-screen top-level nodes and off-screen leaf ops are skipped.
    public static func draw(
        laid: DesignLaidPage,
        images: [String: CGImage],
        visibleWorldRect: CGRect? = nil,
        in ctx: CGContext
    ) {
        if let vis = visibleWorldRect {
            for node in laid.nodes {
                guard node.renderBounds.cgRect.intersects(vis) else { continue }
                draw(ops: node.ops, images: images, visibleWorldRect: vis, in: ctx)
            }
            if !laid.connectors.isEmpty {
                draw(ops: laid.connectors, images: images, visibleWorldRect: vis, in: ctx)
            }
        } else {
            for node in laid.nodes {
                draw(ops: node.ops, images: images, visibleWorldRect: nil, in: ctx)
            }
            if !laid.connectors.isEmpty {
                draw(ops: laid.connectors, images: images, visibleWorldRect: nil, in: ctx)
            }
        }
    }

    public static func draw(ops: [DesignDrawOp], images: [String: CGImage], in ctx: CGContext) {
        draw(ops: ops, images: images, visibleWorldRect: nil, in: ctx)
    }

    public static func draw(
        ops: [DesignDrawOp],
        images: [String: CGImage],
        visibleWorldRect: CGRect?,
        in ctx: CGContext
    ) {
        var rotateDepth = 0
        for op in ops {
            if let vis = visibleWorldRect, rotateDepth == 0, let bounds = opBounds(op), !bounds.intersects(vis) {
                continue
            }
            switch op {
            case .clip(let x, let y, let w, let h, let r):
                ctx.saveGState()
                let rect = CGRect(x: x.isFinite ? x : 0, y: y.isFinite ? y : 0, width: max(0, w.isFinite ? w : 0), height: max(0, h.isFinite ? h : 0))
                if r.isFinite && r > 0 && rect.width > 0 && rect.height > 0 {
                    ctx.addPath(SlideCGDrawer.safeRoundedRectPath(rect, cornerWidth: r, cornerHeight: r))
                    ctx.clip()
                } else {
                    ctx.clip(to: rect)
                }
            case .unclip:
                ctx.restoreGState()
            case .unrotate:
                if rotateDepth > 0 { rotateDepth -= 1 }
                ctx.restoreGState()
            case .rotate(let deg, let cx, let cy):
                rotateDepth += 1
                ctx.saveGState()
                if deg.isFinite && cx.isFinite && cy.isFinite {
                    ctx.translateBy(x: cx, y: cy)
                    ctx.rotate(by: deg * .pi / 180)
                    ctx.translateBy(x: -cx, y: -cy)
                }
            case .rect(let x, let y, let w, let h, let r, let fill, let stroke, let sw, let dash, let opacity, _):
                guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { continue }
                ctx.saveGState()
                ctx.setAlpha(CGFloat(opacity.isFinite ? min(1, max(0, opacity)) : 1))
                let rect = CGRect(x: x, y: y, width: max(0, w), height: max(0, h))
                if !(r.isFinite && r > 0), case .color(let hex) = fill, stroke == nil || sw <= 0 {
                    ctx.setFillColor(SlideCGDrawer.cgColor(hex))
                    ctx.fill(rect)
                } else {
                    let path = SlideCGDrawer.safeRoundedRectPath(rect, cornerWidth: r, cornerHeight: r)
                    paint(path, bounds: rect, fill: fill, stroke: stroke, sw: sw, dash: dash, cap: nil, join: nil, in: ctx)
                }
                ctx.restoreGState()
            case .ellipse(let x, let y, let w, let h, let fill, let stroke, let sw, let dash, let opacity, _):
                guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { continue }
                ctx.saveGState()
                ctx.setAlpha(CGFloat(opacity.isFinite ? min(1, max(0, opacity)) : 1))
                let rect = CGRect(x: x, y: y, width: max(0, w), height: max(0, h))
                paint(CGPath(ellipseIn: rect, transform: nil), bounds: rect, fill: fill, stroke: stroke, sw: sw, dash: dash, cap: nil, join: nil, in: ctx)
                ctx.restoreGState()
            case .path(let d, let box, let fill, let stroke, let sw, let dash, let cap, let join, let opacity, _):
                ctx.saveGState()
                ctx.setAlpha(CGFloat(opacity.isFinite ? min(1, max(0, opacity)) : 1))
                let path = SVGPathParser.parse(d)
                paint(path, bounds: box.cgRect.standardized, fill: fill, stroke: stroke, sw: sw, dash: dash, cap: cap, join: join, in: ctx)
                ctx.restoreGState()
            case .polyline(let pts, let stroke, let sw, let dash, let join, let opacity, _):
                guard pts.count >= 2, sw.isFinite else { continue }
                let finitePts = pts.filter { $0.x.isFinite && $0.y.isFinite }
                guard finitePts.count >= 2 else { continue }
                ctx.saveGState()
                ctx.setAlpha(CGFloat(opacity.isFinite ? min(1, max(0, opacity)) : 1))
                ctx.setStrokeColor(SlideCGDrawer.cgColor(stroke))
                ctx.setLineWidth(sw)
                ctx.setLineJoin(join == "round" ? .round : join == "bevel" ? .bevel : .miter)
                if !dash.isEmpty { ctx.setLineDash(phase: 0, lengths: dash.map { CGFloat($0) }) }
                ctx.beginPath()
                ctx.move(to: CGPoint(x: finitePts[0].x, y: finitePts[0].y))
                for p in finitePts.dropFirst() { ctx.addLine(to: CGPoint(x: p.x, y: p.y)) }
                ctx.strokePath()
                ctx.restoreGState()
            case .image(let aid, let x, let y, let w, let h, let r, let src, let iw, let ih, _, let opacity, _):
                guard x.isFinite, y.isFinite, w.isFinite, h.isFinite, w > 0, h > 0,
                      src.x.isFinite, src.y.isFinite, src.w.isFinite, src.h.isFinite, iw > 0, ih > 0 else { continue }
                if let img = images[aid] {
                    ctx.saveGState()
                    ctx.setAlpha(CGFloat(opacity.isFinite ? min(1, max(0, opacity)) : 1))
                    let rect = CGRect(x: x, y: y, width: w, height: h)
                    if r.isFinite && r > 0 {
                        ctx.addPath(SlideCGDrawer.safeRoundedRectPath(rect, cornerWidth: r, cornerHeight: r))
                        ctx.clip()
                    } else {
                        ctx.clip(to: rect)
                    }
                    let sx = w / max(1, src.w), sy = h / max(1, src.h)
                    let drawRect = CGRect(x: x - src.x * sx, y: y - src.y * sy, width: Double(iw) * sx, height: Double(ih) * sy)
                    if drawRect.origin.x.isFinite && drawRect.origin.y.isFinite && drawRect.width > 0 && drawRect.height > 0 {
                        ctx.translateBy(x: 0, y: drawRect.minY + drawRect.maxY)
                        ctx.scaleBy(x: 1, y: -1)
                        ctx.draw(img, in: drawRect)
                    }
                    ctx.restoreGState()
                }
            case .text(let x, let y, let text, let weight, let italic, let size, let fill, let opacity, _):
                guard x.isFinite, y.isFinite, size.isFinite else { continue }
                ctx.saveGState()
                ctx.setAlpha(CGFloat(opacity.isFinite ? min(1, max(0, opacity)) : 1))
                if let line = makeCTLine(text: text, weight: weight, italic: italic, size: size, fill: fill) {
                    ctx.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
                    ctx.textPosition = CGPoint(x: x, y: y)
                    CTLineDraw(line, ctx)
                }
                ctx.restoreGState()
            }
        }
    }

    private static func makeCTLine(text: String, weight: Int, italic: Bool, size: Double, fill: String) -> CTLine? {
        let safeSize = (size.isFinite && size > 0) ? min(size, 2000) : 14
        let shouldCache = text.utf8.count <= 512
        let key = TextLineCacheKey(text: text, weight: weight, italic: italic, sizeBits: safeSize.bitPattern, fill: fill)
        if shouldCache, let hit = lineCache.withLock({ $0[key] }) {
            return hit.line
        }
        let font = makeInterCTFont(weight: weight, italic: italic, size: safeSize)
        let color = SlideCGDrawer.cgColor(fill)
        let attrs: [CFString: Any] = [kCTFontAttributeName: font, kCTForegroundColorAttributeName: color, kCTKernAttributeName: 0.0]
        guard let attr = CFAttributedStringCreate(nil, text as CFString, attrs as CFDictionary) else { return nil }
        let line = CTLineCreateWithAttributedString(attr)
        if shouldCache {
            let box = SendableLineBox(line: line)
            lineCache.withLock { cache in
                if cache.count >= 4096 { cache.removeAll(keepingCapacity: true) }
                cache[key] = box
            }
        }
        return line
    }

    private static func makeInterCTFont(weight: Int, italic: Bool, size: Double) -> CTFont {
        let safeSize = (size.isFinite && size > 0) ? min(size, 2000) : 14
        let key = FontCacheKey(weight: weight, italic: italic, sizeBits: safeSize.bitPattern)
        if let hit = fontCache.withLock({ $0[key] }) {
            return hit.font
        }
        let weightNum: CGFloat = switch weight {
        case 500: 0.23
        case 600: 0.30
        case 700...: 0.40
        default: 0.0
        }
        var traits: [CFString: Any] = [kCTFontWeightTrait: weightNum]
        if italic { traits[kCTFontSymbolicTrait] = CTFontSymbolicTraits.italicTrait.rawValue }
        let desc = CTFontDescriptorCreateWithAttributes([
            kCTFontFamilyNameAttribute: "Inter",
            kCTFontTraitsAttribute: traits,
        ] as CFDictionary)
        let candidate = CTFontCreateWithFontDescriptor(desc, CGFloat(safeSize), nil)
        let family = CTFontCopyFamilyName(candidate) as String
        let resolved = family.localizedCaseInsensitiveContains("Inter")
            ? candidate
            : SlideLayoutEngine.makeCTFont(slot: .sans, bold: weight >= 600, italic: italic, size: safeSize)
        let box = SendableFontBox(font: resolved)
        fontCache.withLock { cache in
            if cache.count >= 512 { cache.removeAll(keepingCapacity: true) }
            cache[key] = box
        }
        return resolved
    }

    private static func paint(_ path: CGPath, bounds: CGRect, fill: DesignResolvedPaint?, stroke: String?, sw: Double, dash: [Double], cap: String?, join: String?, in ctx: CGContext) {
        if let fill {
            ctx.saveGState()
            switch fill {
            case .color(let hex):
                ctx.setFillColor(SlideCGDrawer.cgColor(hex))
                ctx.addPath(path)
                ctx.fillPath()
            case .gradient(let angle, let start, let end):
                ctx.addPath(path)
                ctx.clip()
                let rad = angle * .pi / 180
                let cx = cos(rad), sy = sin(rad)
                let p0 = CGPoint(x: bounds.minX + (0.5 - cx / 2) * bounds.width, y: bounds.minY + (0.5 - sy / 2) * bounds.height)
                let p1 = CGPoint(x: bounds.minX + (0.5 + cx / 2) * bounds.width, y: bounds.minY + (0.5 + sy / 2) * bounds.height)
                let colors = [SlideCGDrawer.cgColor(start), SlideCGDrawer.cgColor(end)] as CFArray
                if let grad = CGGradient(colorsSpace: rgbColorSpace, colors: colors, locations: [0, 1]) {
                    ctx.drawLinearGradient(grad, start: p0, end: p1, options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
                }
            }
            ctx.restoreGState()
        }
        if let stroke, sw > 0 {
            ctx.saveGState()
            ctx.setStrokeColor(SlideCGDrawer.cgColor(stroke))
            ctx.setLineWidth(sw)
            ctx.setLineCap(cap == "round" ? .round : cap == "square" ? .square : .butt)
            ctx.setLineJoin(join == "round" ? .round : join == "bevel" ? .bevel : .miter)
            if !dash.isEmpty { ctx.setLineDash(phase: 0, lengths: dash.map { CGFloat($0) }) }
            ctx.addPath(path)
            ctx.strokePath()
            ctx.restoreGState()
        }
    }
}
