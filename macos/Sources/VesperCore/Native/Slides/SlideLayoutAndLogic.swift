import CoreGraphics
import CoreText
import Foundation
import os
import VesperClient

// MARK: - Slide Display List & Layout Engine (parity with web/lib/slides/layout.ts)

public struct SlideRotation: Sendable, Equatable, Hashable {
    public var deg: Double
    public var cx: Double
    public var cy: Double

    public init(deg: Double, cx: Double, cy: Double) {
        self.deg = deg
        self.cx = cx
        self.cy = cy
    }
}

public enum SlideDrawOp: Sendable, Equatable {
    case rect(x: Double, y: Double, w: Double, h: Double, r: Double, fill: SlideResolvedPaint?, fillOpacity: Double?, stroke: String?, sw: Double, strokeOpacity: Double?, dash: [Double], rot: SlideRotation?, el: String?)
    case ellipse(x: Double, y: Double, w: Double, h: Double, fill: SlideResolvedPaint?, fillOpacity: Double?, stroke: String?, sw: Double, strokeOpacity: Double?, dash: [Double], rot: SlideRotation?, el: String)
    case path(segs: [SlidePathSeg], box: SlideFrame, fill: SlideResolvedPaint?, fillOpacity: Double?, stroke: String?, sw: Double, strokeOpacity: Double?, dash: [Double], rot: SlideRotation?, el: String)
    case line(x1: Double, y1: Double, x2: Double, y2: Double, stroke: String, sw: Double, strokeOpacity: Double?, dash: [Double], startArrow: Bool, endArrow: Bool, rot: SlideRotation?, el: String)
    case image(asset: String, x: Double, y: Double, w: Double, h: Double, src: SlideFrame, alt: String, opacity: Double?, rot: SlideRotation?, el: String)
    case highlight(x: Double, y: Double, w: Double, h: Double, fill: String, rot: SlideRotation?, el: String)
    case text(x: Double, y: Double, text: String, slot: SlideFontSlot, bold: Bool, italic: Bool, size: Double, color: String, underline: Bool, strike: Bool, w: Double, rot: SlideRotation?, el: String)
}

public struct LaidSlide: Sendable, Equatable {
    public var ops: [SlideDrawOp]
    public var overflow: Set<String>
}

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
        guard let json = SlideRustBridge.encodeJSON(p),
              let h = try? slLineHeight(paragraphJson: json) else {
            let maxRun = p.runs.map(\.size).max() ?? 44
            return maxRun * SlideConstants.lineHeightMultiplier * (p.lineSpacing ?? 1)
        }
        return h
    }

    public static func textFrame(for element: SlideElement) -> SlideFrame {
        guard let json = SlideRustBridge.encodeJSON(element),
              let f = try? slTextFrame(elementJson: json) else {
            return element.frame
        }
        return SlideFrame(sl: f)
    }

    public static func imageSource(for img: SlideImageElement, asset: SlideAsset) -> SlideFrame {
        SlideFrame(sl: slImageSource(
            frame: img.frame.slValue,
            crop: img.crop?.slValue,
            assetW: Int64(asset.w),
            assetH: Int64(asset.h)
        ))
    }

    public static func layoutText(
        theme: SlideTheme,
        box: SlideTextBox,
        frame: SlideFrame,
        measure: MeasureFn = coreTextMeasure,
        el: String,
        rot: SlideRotation?
    ) -> (ops: [SlideDrawOp], overflow: Bool, height: Double) {
        guard let boxJson = SlideRustBridge.encodeJSON(box) else {
            return ([], false, 0)
        }
        let measured = collectMeasuredWidths(theme: theme, boxes: [(box, frame)], measure: measure)
        guard let res = try? slLayoutText(
            theme: theme.slValue,
            boxJson: boxJson,
            frame: frame.slValue,
            measuredWidths: measured,
            el: el,
            rot: rot?.slValue
        ) else {
            return ([], false, 0)
        }
        return (res.ops.map(SlideDrawOp.init(sl:)), res.overflow, res.height)
    }

    public static func layoutSlide(deck: SlideDeck, slide: Slide, measure: MeasureFn = coreTextMeasure) -> LaidSlide {
        guard let deckJson = SlideRustBridge.encodeSafeDeckJSON(deck),
              let slideJson = SlideRustBridge.encodeSafeSlideJSON(slide) else {
            return LaidSlide(ops: [], overflow: [])
        }
        var boxes: [(SlideTextBox, SlideFrame)] = []
        for el in SlideArrangeLogic.flatten(slide.elements) {
            if let tb = el.textBox {
                boxes.append((tb, textFrame(for: el)))
            }
        }
        let measured = collectMeasuredWidths(theme: deck.theme, boxes: boxes, measure: measure)
        guard let laid = try? slLayoutSlide(deckJson: deckJson, slideJson: slideJson, measuredWidths: measured) else {
            return LaidSlide(ops: [], overflow: [])
        }
        return LaidSlide(ops: laid.ops.map(SlideDrawOp.init(sl:)), overflow: Set(laid.overflow))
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
                    slot: slot.slValue,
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

public struct SlideBox: Sendable, Equatable {
    public var l: Double
    public var t: Double
    public var r: Double
    public var b: Double

    public init(l: Double, t: Double, r: Double, b: Double) {
        self.l = l
        self.t = t
        self.r = r
        self.b = b
    }

    public var frame: SlideFrame { SlideFrame(x: l, y: t, w: r - l, h: b - t) }
}

public enum SlideZOrder: String, Sendable { case forward, backward, front, back }
public enum SlideAlignOp: String, Sendable { case left, center, right, top, middle, bottom }

public enum SlideArrangeLogic: Sendable {
    public static func boxOf(_ f: SlideFrame) -> SlideBox {
        SlideBox(sl: slBoxOf(frame: f.slValue))
    }

    public static func unionBox(_ frames: [SlideFrame]) -> SlideBox? {
        slUnionBox(frames: frames.map(\.slValue)).map(SlideBox.init(sl:))
    }

    public static func reorder(_ elements: [SlideElement], ids: Set<String>, op: SlideZOrder) -> [SlideElement] {
        guard let inJson = SlideRustBridge.encodeJSON(elements),
              let outJson = try? slReorderJson(elementsJson: inJson, ids: Array(ids), op: op.slValue),
              let decoded = SlideRustBridge.decodeJSON([SlideElement].self, from: outJson) else {
            return elements
        }
        return decoded
    }

    public static func duplicate(_ elements: [SlideElement], ids: Set<String>, offset: Double = 40) -> (elements: [SlideElement], ids: [String]) {
        guard let inJson = SlideRustBridge.encodeJSON(elements),
              let res = try? slDuplicateJson(elementsJson: inJson, ids: Array(ids), offset: offset),
              let decoded = SlideRustBridge.decodeJSON([SlideElement].self, from: res.elementsJson) else {
            return (elements, [])
        }
        return (decoded, res.ids)
    }

    public static func align(_ frames: [String: SlideFrame], op: SlideAlignOp, to target: SlideBox) -> [String: SlideFrame] {
        slAlignFrames(frames: frames.mapValues(\.slValue), op: op.slValue, target: target.slValue)
            .mapValues(SlideFrame.init(sl:))
    }

    public static func distribute(_ frames: [String: SlideFrame], horizontal: Bool) -> [String: SlideFrame] {
        slDistributeFrames(frames: frames.mapValues(\.slValue), horizontal: horizontal)
            .mapValues(SlideFrame.init(sl:))
    }

    public static func snapMove(box: SlideBox, slideWidth: Double, slideHeight: Double, others: [SlideFrame], threshold: Double = 14) -> (dx: Double, dy: Double, guidesX: [Double], guidesY: [Double]) {
        let res = slSnapMove(
            targetBox: box.slValue,
            slideWidth: slideWidth,
            slideHeight: slideHeight,
            others: others.map(\.slValue),
            threshold: threshold
        )
        return (res.dx, res.dy, res.guidesX, res.guidesY)
    }

    public static func fitGroup(_ g: SlideGroupElement) -> SlideGroupElement {
        guard let inJson = SlideRustBridge.encodeJSON(g),
              let outJson = try? slFitGroupJson(groupJson: inJson),
              let decoded = SlideRustBridge.decodeJSON(SlideGroupElement.self, from: outJson) else {
            return g
        }
        return decoded
    }

    public static func withFrame(_ element: SlideElement, frame: SlideFrame) -> SlideElement {
        guard let inJson = SlideRustBridge.encodeJSON(element),
              let outJson = try? slWithFrameJson(elementJson: inJson, frame: frame.slValue),
              let decoded = SlideRustBridge.decodeJSON(SlideElement.self, from: outJson) else {
            var copy = element
            copy.frame = frame
            return copy
        }
        return decoded
    }

    public static func groupElements(_ elements: [SlideElement], ids: Set<String>) -> (elements: [SlideElement], id: String)? {
        guard let inJson = SlideRustBridge.encodeJSON(elements),
              let res = try? slGroupElementsJson(elementsJson: inJson, ids: Array(ids)),
              let decoded = SlideRustBridge.decodeJSON([SlideElement].self, from: res.elementsJson) else {
            return nil
        }
        return (decoded, res.groupId)
    }

    public static func ungroupElements(_ elements: [SlideElement], ids: Set<String>) -> (elements: [SlideElement], ids: [String]) {
        guard let inJson = SlideRustBridge.encodeJSON(elements),
              let res = try? slUngroupElementsJson(elementsJson: inJson, ids: Array(ids)),
              let decoded = SlideRustBridge.decodeJSON([SlideElement].self, from: res.elementsJson) else {
            return (elements, [])
        }
        return (decoded, res.ids)
    }

    public static func removeDeep(_ elements: [SlideElement], ids: Set<String>) -> [SlideElement] {
        guard let inJson = SlideRustBridge.encodeJSON(elements),
              let outJson = try? slRemoveDeepJson(elementsJson: inJson, ids: Array(ids)),
              let decoded = SlideRustBridge.decodeJSON([SlideElement].self, from: outJson) else {
            return elements
        }
        return decoded
    }

    public static func mapDeep(_ elements: [SlideElement], ids: Set<String>, _ transform: (SlideElement) -> SlideElement) -> [SlideElement] {
        elements.map { el in
            var n = ids.contains(el.id) ? transform(el) : el
            if case .group(var g) = n {
                let kids = g.elements.map { ids.contains($0.id) ? transform($0) : $0 }
                if kids != g.elements {
                    g.elements = kids
                    n = .group(fitGroup(g))
                }
            }
            return n
        }
    }

    public static func flatten(_ elements: [SlideElement]) -> [SlideElement] {
        guard let inJson = SlideRustBridge.encodeJSON(elements),
              let outJson = try? slFlattenJson(elementsJson: inJson),
              let decoded = SlideRustBridge.decodeJSON([SlideElement].self, from: outJson) else {
            return elements
        }
        return decoded
    }

    /// Replaces a text box's paragraphs with plain newline-delimited lines, preserving per-paragraph
    /// formatting and falling back safely when the text box has zero paragraphs.
    public static func applyingPlainText(_ text: String, to box: SlideTextBox) -> [SlideParagraph] {
        guard let boxJson = SlideRustBridge.encodeJSON(box),
              let outJson = try? slApplyingPlainTextJson(text: text, boxJson: boxJson),
              let decoded = SlideRustBridge.decodeJSON([SlideParagraph].self, from: outJson) else {
            return box.paragraphs
        }
        return decoded
    }
}

// MARK: - Slides Review Diff & 3-Way Merge (parity with web/lib/slides/review.ts)

public struct SlideReviewChange: Sendable, Equatable, Identifiable {
    public enum Kind: String, Sendable { case added, removed, moved, modified, theme }
    public let id: Int
    public let kind: Kind
    public let slideId: String?
    public let before: Slide?
    public let after: Slide?
    public let position: Int
    public let title: String
    public let details: [String]
}

public enum SlideReviewLogic: Sendable {
    public static func deckChanges(base: SlideDeck, head: SlideDeck) -> [SlideReviewChange] {
        guard let baseJson = SlideRustBridge.encodeSafeDeckJSON(base),
              let headJson = SlideRustBridge.encodeSafeDeckJSON(head),
              let changes = try? slDeckChanges(baseJson: baseJson, headJson: headJson) else {
            return []
        }
        return changes.map(SlideReviewChange.init(sl:))
    }

    public static func resolveDeck(base: SlideDeck, head: SlideDeck, changes: [SlideReviewChange], decisions: [Int: DocReviewDecision]) -> SlideDeck {
        guard let baseJson = SlideRustBridge.encodeSafeDeckJSON(base),
              let headJson = SlideRustBridge.encodeSafeDeckJSON(head) else {
            return head
        }
        let slChanges = changes.map(\.slValue)
        let slDecisions = decisions.map { (id, decision) in
            SlReviewDecisionEntry(id: Int64(id), decision: decision == .reject ? .reject : .accept)
        }
        guard let outJson = try? slResolveDeck(
            baseJson: baseJson,
            headJson: headJson,
            changes: slChanges,
            decisions: slDecisions
        ),
              let decoded = SlideRustBridge.decodeJSON(SlideDeck.self, from: outJson) else {
            return head
        }
        return decoded
    }

    public static func mergeDecks(base: SlideDeck, mine: SlideDeck, theirs: SlideDeck) -> SlideDeck? {
        guard let baseJson = SlideRustBridge.encodeSafeDeckJSON(base),
              let mineJson = SlideRustBridge.encodeSafeDeckJSON(mine),
              let theirsJson = SlideRustBridge.encodeSafeDeckJSON(theirs),
              let outJson = try? slMergeDecks(baseJson: baseJson, mineJson: mineJson, theirsJson: theirsJson) else {
            return nil
        }
        return SlideRustBridge.decodeJSON(SlideDeck.self, from: outJson)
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
        guard let deckJson = SlideRustBridge.encodeSafeDeckJSON(deck) else {
            return Data()
        }
        let slAssets = assetBytes.map { SlAssetBytes(assetId: $0.key, bytes: $0.value) }
        guard let entries = try? slBuildPptxEntries(deckJson: deckJson, assets: slAssets) else {
            return Data()
        }
        return MinimalZipWriter.archive(entries.map { MinimalZipWriter.Entry(path: $0.path, data: $0.data) })
    }
}

// MARK: - Rust Layout/Arrange/Review FFI Conversions

private extension SlideRotation {
    var slValue: SlRotation { SlRotation(deg: deg, cx: cx, cy: cy) }
    init(sl: SlRotation) { self.init(deg: sl.deg, cx: sl.cx, cy: sl.cy) }
}

private extension SlideDrawOp {
    init(sl: SlDrawOp) {
        switch sl {
        case let .rect(x, y, w, h, r, fill, fillOpacity, stroke, sw, strokeOpacity, dash, rot, el):
            self = .rect(
                x: x, y: y, w: w, h: h, r: r,
                fill: fill.map(SlideResolvedPaint.init(sl:)),
                fillOpacity: fillOpacity, stroke: stroke, sw: sw, strokeOpacity: strokeOpacity,
                dash: dash, rot: rot.map(SlideRotation.init(sl:)), el: el
            )
        case let .ellipse(x, y, w, h, fill, fillOpacity, stroke, sw, strokeOpacity, dash, rot, el):
            self = .ellipse(
                x: x, y: y, w: w, h: h,
                fill: fill.map(SlideResolvedPaint.init(sl:)),
                fillOpacity: fillOpacity, stroke: stroke, sw: sw, strokeOpacity: strokeOpacity,
                dash: dash, rot: rot.map(SlideRotation.init(sl:)), el: el
            )
        case let .path(segs, frame, fill, fillOpacity, stroke, sw, strokeOpacity, dash, rot, el):
            self = .path(
                segs: segs.map(SlidePathSeg.init(sl:)),
                box: SlideFrame(sl: frame),
                fill: fill.map(SlideResolvedPaint.init(sl:)),
                fillOpacity: fillOpacity, stroke: stroke, sw: sw, strokeOpacity: strokeOpacity,
                dash: dash, rot: rot.map(SlideRotation.init(sl:)), el: el
            )
        case let .line(x1, y1, x2, y2, stroke, sw, strokeOpacity, dash, startArrow, endArrow, rot, el):
            self = .line(
                x1: x1, y1: y1, x2: x2, y2: y2,
                stroke: stroke, sw: sw, strokeOpacity: strokeOpacity, dash: dash,
                startArrow: startArrow, endArrow: endArrow,
                rot: rot.map(SlideRotation.init(sl:)), el: el
            )
        case let .image(asset, x, y, w, h, src, alt, opacity, rot, el):
            self = .image(
                asset: asset, x: x, y: y, w: w, h: h,
                src: SlideFrame(sl: src), alt: alt, opacity: opacity,
                rot: rot.map(SlideRotation.init(sl:)), el: el
            )
        case let .highlight(x, y, w, h, fill, rot, el):
            self = .highlight(
                x: x, y: y, w: w, h: h, fill: fill,
                rot: rot.map(SlideRotation.init(sl:)), el: el
            )
        case let .text(x, y, text, slot, bold, italic, size, color, underline, strike, w, rot, el):
            self = .text(
                x: x, y: y, text: text, slot: SlideFontSlot(sl: slot),
                bold: bold, italic: italic, size: size, color: color,
                underline: underline, strike: strike, w: w,
                rot: rot.map(SlideRotation.init(sl:)), el: el
            )
        }
    }
}

private extension SlideBox {
    var slValue: SlBox { SlBox(l: l, t: t, r: r, b: b) }
    init(sl: SlBox) { self.init(l: sl.l, t: sl.t, r: sl.r, b: sl.b) }
}

private extension SlideZOrder {
    var slValue: SlZOrder {
        switch self {
        case .forward: .forward
        case .backward: .backward
        case .front: .front
        case .back: .back
        }
    }
}

private extension SlideAlignOp {
    var slValue: SlAlignOp {
        switch self {
        case .left: .left
        case .center: .center
        case .right: .right
        case .top: .top
        case .middle: .middle
        case .bottom: .bottom
        }
    }
}

private extension SlideReviewChange.Kind {
    var slValue: SlReviewChangeKind {
        switch self {
        case .added: .added
        case .removed: .removed
        case .moved: .moved
        case .modified: .modified
        case .theme: .theme
        }
    }

    init(sl: SlReviewChangeKind) {
        switch sl {
        case .added: self = .added
        case .removed: self = .removed
        case .moved: self = .moved
        case .modified: self = .modified
        case .theme: self = .theme
        }
    }
}

private extension SlideReviewChange {
    init(sl: SlReviewChange) {
        self.init(
            id: Int(sl.id),
            kind: Kind(sl: sl.kind),
            slideId: sl.slideId,
            before: sl.beforeJson.flatMap { SlideRustBridge.decodeJSON(Slide.self, from: $0) },
            after: sl.afterJson.flatMap { SlideRustBridge.decodeJSON(Slide.self, from: $0) },
            position: Int(sl.position),
            title: sl.title,
            details: sl.details
        )
    }

    var slValue: SlReviewChange {
        SlReviewChange(
            id: Int64(id),
            kind: kind.slValue,
            slideId: slideId,
            beforeJson: before.flatMap(SlideRustBridge.encodeSafeSlideJSON),
            afterJson: after.flatMap(SlideRustBridge.encodeSafeSlideJSON),
            position: Int64(position),
            title: title,
            details: details
        )
    }
}
