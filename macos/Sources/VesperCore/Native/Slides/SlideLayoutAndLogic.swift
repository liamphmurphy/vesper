import CoreGraphics
import CoreText
import Foundation
import os
import VesperClient

// MARK: - Slide Display List & Layout Engine (parity with web/lib/slides/layout.ts)

public typealias SlideRotation = SlRotation

public typealias SlideDrawOp = SlDrawOp

public typealias LaidSlide = SlLaidSlide

public enum SlideLayoutEngine: Sendable {
    public typealias MeasureFn = @Sendable (_ text: String, _ slot: SlideFontSlot, _ bold: Bool, _ italic: Bool, _ size: Double) -> Double

    public static func coreTextMeasure(text: String, slot: SlideFontSlot, bold: Bool, italic: Bool, size: Double) -> Double {
        guard !text.isEmpty else { return 0 }
        let font = makeCTFont(slot: slot, bold: bold, italic: italic, size: size)
        guard let attr = CFAttributedStringCreate(nil, text as CFString, [kCTFontAttributeName: font] as CFDictionary) else {
            return 0
        }
        let line = CTLineCreateWithAttributedString(attr)
        let width = CTLineGetTypographicBounds(line, nil, nil, nil)
        return width.isFinite ? width : 0
    }

    public static func makeCTFont(slot: SlideFontSlot, bold: Bool, italic: Bool, size: Double) -> CTFont {
        let safeSize = (size.isFinite && size > 0) ? min(size, 2000) : 16
        let base = CTFontCreateWithName(slot.systemFontName as CFString, CGFloat(safeSize), nil)
        var traits: CTFontSymbolicTraits = []
        if bold { traits.insert(.boldTrait) }
        if italic { traits.insert(.italicTrait) }
        if !traits.isEmpty,
           let styled = CTFontCreateCopyWithSymbolicTraits(base, CGFloat(safeSize), nil, traits, traits) {
            return styled
        }
        return base
    }

    public static func lineHeight(for p: SlideParagraph) -> Double {
        slLineHeight(paragraph: p)
    }

    public static func textFrame(for element: SlideElement) -> SlideFrame {
        slTextFrame(element: element)
    }

    public static func imageSource(for img: SlideImageElement, asset: SlideAsset) -> SlideFrame {
        slImageSource(
            frame: img.frame,
            crop: img.crop,
            assetW: Int64(asset.w),
            assetH: Int64(asset.h)
        )
    }

    public static func layoutText(
        theme: SlideTheme,
        box: SlideTextBox,
        frame: SlideFrame,
        measure: MeasureFn = coreTextMeasure,
        el: String,
        rot: SlideRotation?
    ) -> (ops: [SlideDrawOp], overflow: Bool, height: Double) {
        let measured = collectMeasuredWidths(theme: theme, boxes: [(box, frame)], measure: measure)
        let res = slLayoutText(
            theme: theme,
            textBox: box,
            frame: frame,
            measuredWidths: measured,
            el: el,
            rot: rot
        )
        return (res.ops, res.overflow, res.height)
    }

    public static func layoutSlide(deck: SlideDeck, slide: Slide, measure: MeasureFn = coreTextMeasure) -> LaidSlide {
        var boxes: [(SlideTextBox, SlideFrame)] = []
        for el in SlideArrangeLogic.flatten(slide.elements) {
            if let tb = el.textBox {
                boxes.append((tb, textFrame(for: el)))
            }
        }
        let measured = collectMeasuredWidths(theme: deck.theme, boxes: boxes, measure: measure)
        return slLayoutSlide(deck: deck, slide: slide, measuredWidths: measured)
    }

    private struct MeasureCacheKey: Hashable {
        let text: String
        let slot: SlideFontSlot
        let bold: Bool
        let italic: Bool
        let sizeBits: UInt64
    }

    private static func collectMeasuredWidths(
        theme: SlideTheme,
        boxes: [(SlideTextBox, SlideFrame)],
        measure: MeasureFn
    ) -> [SlMeasuredWidth] {
        var seen = Set<MeasureCacheKey>()
        var out: [SlMeasuredWidth] = []

        func record(_ text: String, slot: SlideFontSlot, bold: Bool, italic: Bool, size: Double) -> Double {
            guard !text.isEmpty else { return 0 }
            let key = MeasureCacheKey(text: text, slot: slot, bold: bold, italic: italic, sizeBits: size.bitPattern)
            let w = measure(text, slot, bold, italic, size)
            if seen.insert(key).inserted {
                out.append(SlMeasuredWidth(
                    text: text,
                    slot: slot,
                    bold: bold,
                    italic: italic,
                    size: size,
                    width: w.isFinite ? w : 0
                ))
            }
            return w
        }

        for (box, frame) in boxes {
            let innerW = max(1, frame.w - 2 * SlideConstants.inset)
            for p in box.paragraphs {
                let left = p.bullet != nil ? SlideConstants.bulletIndent * Double((p.level ?? 0) + 1) : 0
                for r in p.runs {
                    let slot = SlideSchema.slotOf(theme, font: r.font)
                    let bold = r.bold ?? false
                    let italic = r.italic ?? false
                    for chunk in splitKeepingTrailingSpace(r.text) where !chunk.isEmpty {
                        _ = record(chunk, slot: slot, bold: bold, italic: italic, size: r.size)
                        let trimmed = trimTrailingSpaces(chunk)
                        let tw = record(trimmed, slot: slot, bold: bold, italic: italic, size: r.size)
                        if tw > innerW - left {
                            for ch in chunk {
                                _ = record(String(ch), slot: slot, bold: bold, italic: italic, size: r.size)
                            }
                        }
                    }
                }
            }
        }
        return out
    }

    private static func splitKeepingTrailingSpace(_ text: String) -> [String] {
        var out: [String] = []
        var cur = ""
        for ch in text {
            cur.append(ch)
            if ch == " " {
                out.append(cur)
                cur = ""
            }
        }
        if !cur.isEmpty { out.append(cur) }
        return out
    }

    private static func trimTrailingSpaces(_ s: String) -> String {
        var end = s.endIndex
        while end > s.startIndex && s[s.index(before: end)] == " " {
            end = s.index(before: end)
        }
        return String(s[..<end])
    }
}

// MARK: - Arrange, Snap & Group Logic (parity with arrange.ts & group.ts)

public typealias SlideBox = SlBox

public extension SlBox {
    var frame: SlideFrame { SlideFrame(x: l, y: t, w: r - l, h: b - t) }
}

public typealias SlideZOrder = SlZOrder

public extension SlZOrder {
    var rawValue: String {
        switch self {
        case .forward: "forward"
        case .backward: "backward"
        case .front: "front"
        case .back: "back"
        }
    }

    init?(rawValue: String) {
        switch rawValue {
        case "forward": self = .forward
        case "backward": self = .backward
        case "front": self = .front
        case "back": self = .back
        default: return nil
        }
    }
}

public typealias SlideAlignOp = SlAlignOp

public extension SlAlignOp {
    var rawValue: String {
        switch self {
        case .left: "left"
        case .center: "center"
        case .right: "right"
        case .top: "top"
        case .middle: "middle"
        case .bottom: "bottom"
        }
    }

    init?(rawValue: String) {
        switch rawValue {
        case "left": self = .left
        case "center": self = .center
        case "right": self = .right
        case "top": self = .top
        case "middle": self = .middle
        case "bottom": self = .bottom
        default: return nil
        }
    }
}

public enum SlideArrangeLogic: Sendable {
    public static func boxOf(_ f: SlideFrame) -> SlideBox {
        slBoxOf(frame: f)
    }

    public static func unionBox(_ frames: [SlideFrame]) -> SlideBox? {
        slUnionBox(frames: frames)
    }

    public static func reorder(_ elements: [SlideElement], ids: Set<String>, op: SlideZOrder) -> [SlideElement] {
        slReorder(elements: elements, ids: Array(ids), op: op)
    }

    public static func duplicate(_ elements: [SlideElement], ids: Set<String>, offset: Double = 40) -> (elements: [SlideElement], ids: [String]) {
        let res = slDuplicate(elements: elements, ids: Array(ids), offset: offset)
        return (res.elements, res.ids)
    }

    public static func align(_ frames: [String: SlideFrame], op: SlideAlignOp, to target: SlideBox) -> [String: SlideFrame] {
        slAlignFrames(frames: frames, op: op, target: target)
    }

    public static func distribute(_ frames: [String: SlideFrame], horizontal: Bool) -> [String: SlideFrame] {
        slDistributeFrames(frames: frames, horizontal: horizontal)
    }

    public static func snapMove(box: SlideBox, slideWidth: Double, slideHeight: Double, others: [SlideFrame], threshold: Double = 14) -> (dx: Double, dy: Double, guidesX: [Double], guidesY: [Double]) {
        let res = slSnapMove(
            targetBox: box,
            slideWidth: slideWidth,
            slideHeight: slideHeight,
            others: others,
            threshold: threshold
        )
        return (res.dx, res.dy, res.guidesX, res.guidesY)
    }

    public static func fitGroup(_ g: SlideGroupElement) -> SlideGroupElement {
        slFitGroup(group: g)
    }

    public static func withFrame(_ element: SlideElement, frame: SlideFrame) -> SlideElement {
        slWithFrame(element: element, frame: frame)
    }

    public static func groupElements(_ elements: [SlideElement], ids: Set<String>) -> (elements: [SlideElement], id: String)? {
        guard let res = slGroupElements(elements: elements, ids: Array(ids)) else { return nil }
        return (res.elements, res.groupId)
    }

    public static func ungroupElements(_ elements: [SlideElement], ids: Set<String>) -> (elements: [SlideElement], ids: [String]) {
        let res = slUngroupElements(elements: elements, ids: Array(ids))
        return (res.elements, res.ids)
    }

    public static func removeDeep(_ elements: [SlideElement], ids: Set<String>) -> [SlideElement] {
        slRemoveDeep(elements: elements, ids: Array(ids))
    }

    public static func mapDeep(_ elements: [SlideElement], ids: Set<String>, _ transform: (SlideElement) -> SlideElement) -> [SlideElement] {
        elements.map { el in
            var n = ids.contains(el.id) ? transform(el) : el
            if case .group(var g) = n {
                let kids = g.elements.map { ids.contains($0.id) ? transform($0) : $0 }
                if kids != g.elements {
                    g.elements = kids
                    n = .group(value: fitGroup(g))
                }
            }
            return n
        }
    }

    public static func flatten(_ elements: [SlideElement]) -> [SlideElement] {
        slFlatten(elements: elements)
    }

    /// Replaces a text box's paragraphs with plain newline-delimited lines, preserving per-paragraph
    /// formatting and falling back safely when the text box has zero paragraphs.
    public static func applyingPlainText(_ text: String, to box: SlideTextBox) -> [SlideParagraph] {
        slApplyingPlainText(text: text, textBox: box)
    }
}

// MARK: - Slides Review Diff & 3-Way Merge (parity with web/lib/slides/review.ts)

public typealias SlideReviewChange = SlDeckReviewChange

extension SlDeckReviewChange: Identifiable {
    public typealias Kind = SlReviewChangeKind

    public var id: Int { Int(idRaw) }
    public var position: Int { Int(positionRaw) }
}

public extension SlReviewChangeKind {
    var rawValue: String {
        switch self {
        case .added: "added"
        case .removed: "removed"
        case .moved: "moved"
        case .modified: "modified"
        case .theme: "theme"
        }
    }

    init?(rawValue: String) {
        switch rawValue {
        case "added": self = .added
        case "removed": self = .removed
        case "moved": self = .moved
        case "modified": self = .modified
        case "theme": self = .theme
        default: return nil
        }
    }
}

public enum SlideReviewLogic: Sendable {
    public static func deckChanges(base: SlideDeck, head: SlideDeck) -> [SlideReviewChange] {
        slDeckChanges(base: base, head: head)
    }

    public static func resolveDeck(base: SlideDeck, head: SlideDeck, changes: [SlideReviewChange], decisions: [Int: DocReviewDecision]) -> SlideDeck {
        let slDecisions = decisions.map { (id, decision) in
            SlReviewDecisionEntry(id: Int64(id), decision: decision == .reject ? .reject : .accept)
        }
        return slResolveDeck(base: base, head: head, changes: changes, decisions: slDecisions)
    }

    public static func mergeDecks(base: SlideDeck, mine: SlideDeck, theirs: SlideDeck) -> SlideDeck? {
        slMergeDecks(base: base, mine: mine, theirs: theirs)
    }
}

// MARK: - CoreGraphics Slide Drawer, Native PDF Exporter & Pure Swift PPTX Exporter

public enum SlideCGDrawer {
    /// Renders a laid slide into a CoreGraphics context in top-left y-down slide coordinates (0...1920, 0...1080).
    public static func draw(
        laid: LaidSlide,
        deck: SlideDeck,
        images: [String: CGImage],
        in ctx: CGContext,
        hideTextOf: String? = nil
    ) {
        for op in laid.ops {
            switch op {
            case .text(_, _, _, _, _, _, _, _, _, _, _, _, let el),
                 .highlight(_, _, _, _, _, _, let el):
                if let hide = hideTextOf, hide == el { continue }
            default:
                break
            }
            ctx.saveGState()
            applyRotation(op, in: ctx)

            switch op {
            case .rect(let x, let y, let w, let h, let r, let fill, let fo, let stroke, let sw, let so, let dash, _, _):
                guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { break }
                let rect = CGRect(x: x, y: y, width: w, height: h).standardized
                let path = safeRoundedRectPath(rect, cornerWidth: r, cornerHeight: r)
                paintPath(path, bounds: rect, fill: fill, fillOpacity: fo, stroke: stroke, sw: sw, strokeOpacity: so, dash: dash, in: ctx)

            case .ellipse(let x, let y, let w, let h, let fill, let fo, let stroke, let sw, let so, let dash, _, _):
                guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { break }
                let rect = CGRect(x: x, y: y, width: w, height: h).standardized
                let path = CGPath(ellipseIn: rect, transform: nil)
                paintPath(path, bounds: rect, fill: fill, fillOpacity: fo, stroke: stroke, sw: sw, strokeOpacity: so, dash: dash, in: ctx)

            case .path(let segs, let box, let fill, let fo, let stroke, let sw, let so, let dash, _, _):
                let path = SlideShapeGeometry.cgPath(from: segs)
                paintPath(path, bounds: box.cgRect.standardized, fill: fill, fillOpacity: fo, stroke: stroke, sw: sw, strokeOpacity: so, dash: dash, in: ctx)

            case .line(let x1, let y1, let x2, let y2, let stroke, let sw, let so, let dash, let startArrow, let endArrow, _, _):
                guard x1.isFinite, y1.isFinite, x2.isFinite, y2.isFinite, sw.isFinite else { break }
                let color = cgColor(stroke, alpha: so ?? 1)
                let dx = x2 - x1
                let dy = y2 - y1
                let len = max(1, hypot(dx, dy))
                let ux = dx / len
                let uy = dy / len
                let head = sw * 4
                let ax1 = startArrow ? x1 + ux * head : x1
                let ay1 = startArrow ? y1 + uy * head : y1
                let ax2 = endArrow ? x2 - ux * head : x2
                let ay2 = endArrow ? y2 - uy * head : y2
                ctx.setStrokeColor(color)
                ctx.setLineWidth(sw)
                if !dash.isEmpty { ctx.setLineDash(phase: 0, lengths: dash.map { CGFloat($0) }) }
                ctx.beginPath()
                ctx.move(to: CGPoint(x: ax1, y: ay1))
                ctx.addLine(to: CGPoint(x: ax2, y: ay2))
                ctx.strokePath()
                ctx.setLineDash(phase: 0, lengths: [])
                ctx.setFillColor(color)
                if endArrow { drawArrowHead(tip: CGPoint(x: x2, y: y2), ux: ux, uy: uy, head: head, in: ctx) }
                if startArrow { drawArrowHead(tip: CGPoint(x: x1, y: y1), ux: -ux, uy: -uy, head: head, in: ctx) }

            case .image(let assetId, let x, let y, let w, let h, let src, _, let opacity, _, _):
                guard x.isFinite, y.isFinite, w.isFinite, h.isFinite, w > 0, h > 0,
                      src.x.isFinite, src.y.isFinite, src.w.isFinite, src.h.isFinite else { break }
                if let img = images[assetId], let asset = deck.assets[assetId], asset.w > 0, asset.h > 0 {
                    ctx.setAlpha(CGFloat(min(1, max(0, opacity ?? 1))))
                    let dest = CGRect(x: x, y: y, width: w, height: h)
                    ctx.clip(to: dest)
                    let scale = w / max(1, src.w)
                    let drawRect = CGRect(x: x - src.x * scale, y: y - src.y * scale, width: Double(asset.w) * scale, height: Double(asset.h) * scale)
                    guard drawRect.origin.x.isFinite, drawRect.origin.y.isFinite,
                          drawRect.width.isFinite, drawRect.height.isFinite,
                          drawRect.width > 0, drawRect.height > 0 else { break }
                    // Flip locally so CGImage draws right-side up in y-down coordinates.
                    ctx.translateBy(x: 0, y: drawRect.minY + drawRect.maxY)
                    ctx.scaleBy(x: 1, y: -1)
                    ctx.draw(img, in: drawRect)
                }

            case .highlight(let x, let y, let w, let h, let fill, _, _):
                guard x.isFinite, y.isFinite, w.isFinite, h.isFinite else { break }
                ctx.setFillColor(cgColor(fill, alpha: 1))
                ctx.fill(CGRect(x: x, y: y, width: w, height: h).standardized)

            case .text(let x, let y, let text, let slot, let bold, let italic, let size, let colorHex, let underline, let strike, let w, _, _):
                guard x.isFinite, y.isFinite, size.isFinite, w.isFinite else { break }
                let font = SlideLayoutEngine.makeCTFont(slot: slot, bold: bold, italic: italic, size: size)
                let color = cgColor(colorHex, alpha: 1)
                let attrs: [CFString: Any] = [kCTFontAttributeName: font, kCTForegroundColorAttributeName: color]
                guard let attr = CFAttributedStringCreate(nil, text as CFString, attrs as CFDictionary) else { break }
                let line = CTLineCreateWithAttributedString(attr)
                ctx.saveGState()
                ctx.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
                ctx.textPosition = CGPoint(x: x, y: y)
                CTLineDraw(line, ctx)
                ctx.restoreGState()
                if underline {
                    ctx.setStrokeColor(color)
                    ctx.setLineWidth(max(0.5, size * 0.06))
                    let uy = y + size * 0.12
                    ctx.move(to: CGPoint(x: x, y: uy))
                    ctx.addLine(to: CGPoint(x: x + w, y: uy))
                    ctx.strokePath()
                }
                if strike {
                    ctx.setStrokeColor(color)
                    ctx.setLineWidth(max(0.5, size * 0.06))
                    let sy = y - size * SlideConstants.strikePosition
                    ctx.move(to: CGPoint(x: x, y: sy))
                    ctx.addLine(to: CGPoint(x: x + w, y: sy))
                    ctx.strokePath()
                }
            }
            ctx.restoreGState()
        }
    }

    private static func applyRotation(_ op: SlideDrawOp, in ctx: CGContext) {
        let rot: SlideRotation? = switch op {
        case .rect(_, _, _, _, _, _, _, _, _, _, _, let r, _): r
        case .ellipse(_, _, _, _, _, _, _, _, _, _, let r, _): r
        case .path(_, _, _, _, _, _, _, _, let r, _): r
        case .line(_, _, _, _, _, _, _, _, _, _, let r, _): r
        case .image(_, _, _, _, _, _, _, _, let r, _): r
        case .highlight(_, _, _, _, _, let r, _): r
        case .text(_, _, _, _, _, _, _, _, _, _, _, let r, _): r
        }
        guard let rot, rot.deg.isFinite, rot.cx.isFinite, rot.cy.isFinite, rot.deg != 0 else { return }
        ctx.translateBy(x: rot.cx, y: rot.cy)
        ctx.rotate(by: rot.deg * .pi / 180)
        ctx.translateBy(x: -rot.cx, y: -rot.cy)
    }

    /// Builds a rounded-rect CGPath without risking CoreGraphics' precondition trap when
    /// `2 * cornerWidth > rect.width` (e.g. float rounding), negative/zero dimensions, or NaN.
    public static func safeRoundedRectPath(_ rawRect: CGRect, cornerWidth: CGFloat, cornerHeight: CGFloat) -> CGPath {
        guard rawRect.origin.x.isFinite, rawRect.origin.y.isFinite,
              rawRect.size.width.isFinite, rawRect.size.height.isFinite else {
            return CGPath(rect: .zero, transform: nil)
        }
        let rect = rawRect.standardized
        guard rect.width > 0, rect.height > 0 else {
            return CGPath(rect: rect, transform: nil)
        }
        var cw = cornerWidth.isFinite ? max(0, cornerWidth) : 0
        var ch = cornerHeight.isFinite ? max(0, cornerHeight) : 0
        let maxW = rect.width * 0.5
        let maxH = rect.height * 0.5
        if cw > maxW { cw = maxW }
        if ch > maxH { ch = maxH }
        if cw * 2 > rect.width { cw = cw.nextDown }
        if ch * 2 > rect.height { ch = ch.nextDown }
        guard cw > 0, ch > 0 else {
            return CGPath(rect: rect, transform: nil)
        }
        return CGPath(roundedRect: rect, cornerWidth: cw, cornerHeight: ch, transform: nil)
    }

    private static func paintPath(_ path: CGPath, bounds: CGRect, fill: SlideResolvedPaint?, fillOpacity: Double?, stroke: String?, sw: Double, strokeOpacity: Double?, dash: [Double], in ctx: CGContext) {
        if let fill {
            ctx.saveGState()
            let alpha = fillOpacity ?? 1
            switch fill {
            case .solid(let hex):
                ctx.setFillColor(cgColor(hex, alpha: alpha))
                ctx.addPath(path)
                ctx.fillPath()
            case .gradient(let angle, let start, let end):
                ctx.addPath(path)
                ctx.clip()
                let g = SlideSchema.gradientLine(angle: angle, x: bounds.minX, y: bounds.minY, w: bounds.width, h: bounds.height)
                let colors = [cgColor(start, alpha: alpha), cgColor(end, alpha: alpha)] as CFArray
                if let grad = CGGradient(colorsSpace: CGColorSpaceCreateDeviceRGB(), colors: colors, locations: [0, 1]) {
                    ctx.drawLinearGradient(grad, start: CGPoint(x: g.x1, y: g.y1), end: CGPoint(x: g.x2, y: g.y2), options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
                }
            }
            ctx.restoreGState()
        }
        if let stroke, sw > 0 {
            ctx.saveGState()
            ctx.setStrokeColor(cgColor(stroke, alpha: strokeOpacity ?? 1))
            ctx.setLineWidth(sw)
            ctx.setLineJoin(.miter)
            if !dash.isEmpty { ctx.setLineDash(phase: 0, lengths: dash.map { CGFloat($0) }) }
            ctx.addPath(path)
            ctx.strokePath()
            ctx.restoreGState()
        }
    }

    private static func drawArrowHead(tip: CGPoint, ux: Double, uy: Double, head: Double, in ctx: CGContext) {
        let bx = tip.x - ux * head
        let by = tip.y - uy * head
        let px = -uy * head * 0.6
        let py = ux * head * 0.6
        ctx.beginPath()
        ctx.move(to: tip)
        ctx.addLine(to: CGPoint(x: bx + px, y: by + py))
        ctx.addLine(to: CGPoint(x: bx - px, y: by - py))
        ctx.closePath()
        ctx.fillPath()
    }

    private struct SendableColorBox: @unchecked Sendable {
        let color: CGColor
    }

    private struct ColorCacheKey: Hashable {
        let hex: String
        let alphaBits: UInt64
    }

    private static let colorCache = OSAllocatedUnfairLock<[ColorCacheKey: SendableColorBox]>(initialState: [:])

    public static func cgColor(_ hex: String, alpha: Double = 1) -> CGColor {
        let key = ColorCacheKey(hex: hex, alphaBits: alpha.isFinite ? alpha.bitPattern : UInt64.max)
        if let hit = colorCache.withLock({ $0[key] }) {
            return hit.color
        }
        let (r, g, b, a) = SlideSchema.parseHexRGBA(hex)
        let clampedAlpha = alpha.isFinite ? min(1, max(0, a * alpha)) : a
        let color = CGColor(red: r, green: g, blue: b, alpha: clampedAlpha)
        let box = SendableColorBox(color: color)
        colorCache.withLock { cache in
            if cache.count >= 1024 { cache.removeAll(keepingCapacity: true) }
            cache[key] = box
        }
        return color
    }
}

// MARK: - Native PDF & PPTX Exporters

public enum SlideExporters {
    /// Renders every visible slide to a crisp vector PDF (960 × 540 pt per page) using `CGPDFContext`.
    public static func exportPDF(deck: SlideDeck, images: [String: CGImage]) -> Data {
        let k = 0.5
        let safeW = (deck.size.w.isFinite && deck.size.w > 0) ? deck.size.w : SlideConstants.width
        let safeH = (deck.size.h.isFinite && deck.size.h > 0) ? deck.size.h : SlideConstants.height
        let pageW = safeW * k
        let pageH = safeH * k
        var mediaBox = CGRect(x: 0, y: 0, width: pageW, height: pageH)
        let data = NSMutableData()
        guard let consumer = CGDataConsumer(data: data as CFMutableData),
              let ctx = CGContext(consumer: consumer, mediaBox: &mediaBox, nil) else {
            return Data()
        }
        let shown = deck.slides.filter { !($0.hidden ?? false) }
        for slide in (shown.isEmpty ? deck.slides : shown) {
            ctx.beginPDFPage(nil)
            ctx.saveGState()
            // Flip PDF y-up into slide y-down and scale 1920×1080 -> 960×540 pt.
            ctx.translateBy(x: 0, y: pageH)
            ctx.scaleBy(x: k, y: -k)
            let laid = SlideLayoutEngine.layoutSlide(deck: deck, slide: slide)
            SlideCGDrawer.draw(laid: laid, deck: deck, images: images, in: ctx)
            ctx.restoreGState()
            ctx.endPDFPage()
        }
        ctx.closePDF()
        return data as Data
    }

    /// Builds a native, editable PowerPoint `.pptx` OpenXML archive (with `prstGeom` shapes,
    /// editable text runs, bullets, `a:gradFill` gradients, cropped media, speaker notes, and groups).
    public static func exportPPTX(deck: SlideDeck, assetBytes: [String: Data]) -> Data {
        let slAssets = assetBytes.map { SlAssetBytes(assetId: $0.key, bytes: $0.value) }
        let entries = slBuildPptxEntries(deck: deck, assets: slAssets)
        return MinimalZipWriter.archive(entries.map { MinimalZipWriter.Entry(path: $0.path, data: $0.data) })
    }
}
