import CoreGraphics
import Foundation
import os
import VesperClient

/// SVG path `d` parser (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`, `Z/z`)
/// and exact arc-length trimmer for `pathLength=1` `stroke-dashoffset` animations.
///
/// The grammar (arcs included) lives in the Rust client core (`rust/vesper-client`,
/// `scenes::svg_path`): one FFI call per distinct `d`, whose result `parse` caches, so drawing
/// never crosses FFI. Trimming stays here: it runs per frame on the cached `CGPath`.
public enum SVGPathParser {
    private struct SendablePathBox: @unchecked Sendable {
        let path: CGPath
    }

    private static let cache = OSAllocatedUnfairLock<[String: SendablePathBox]>(initialState: [:])

    /// Parses an SVG `d` string into an immutable `CGPath`, caching by source string.
    public static func parse(_ d: String) -> CGPath {
        if let hit = cache.withLock({ $0[d] }) { return hit.path }
        let raw = parseUncached(d)
        let box = SendablePathBox(path: raw.copy() ?? raw)
        cache.withLock { $0[d] = box }
        return box.path
    }

    /// Parses an SVG `d` string without touching the shared cache.
    public static func parseUncached(_ d: String) -> CGPath {
        let path = CGMutablePath()
        for command in parseSvgPath(d: d) {
            switch command {
            case .moveTo(let x, let y):
                path.move(to: CGPoint(x: x, y: y))
            case .lineTo(let x, let y):
                path.addLine(to: CGPoint(x: x, y: y))
            case .quadTo(let cx, let cy, let x, let y):
                path.addQuadCurve(to: CGPoint(x: x, y: y), control: CGPoint(x: cx, y: cy))
            case .cubicTo(let c1x, let c1y, let c2x, let c2y, let x, let y):
                path.addCurve(
                    to: CGPoint(x: x, y: y),
                    control1: CGPoint(x: c1x, y: c1y),
                    control2: CGPoint(x: c2x, y: c2y)
                )
            case .close:
                path.closeSubpath()
            }
        }
        return path
    }

    /// Total arc length across all subpaths in `path`.
    public static func totalLength(_ path: CGPath) -> CGFloat {
        flattenSegments(path).reduce(0) { $0 + $1.length }
    }

    /// Trims `path` by normalized `[start, end]` (`0...1`) over its combined length.
    public static func trimmedPath(_ path: CGPath, from start: CGFloat, to end: CGFloat) -> CGPath {
        let s = max(0, min(1, start))
        let e = max(0, min(1, end))
        if e <= s { return CGMutablePath() }
        if s <= 0 && e >= 1 { return path }

        let segments = flattenSegments(path)
        let total = segments.reduce(CGFloat(0)) { $0 + $1.length }
        guard total > 1e-6 else { return CGMutablePath() }

        let startDist = s * total
        let endDist = e * total
        let out = CGMutablePath()
        var acc: CGFloat = 0
        var cursor: CGPoint?

        for seg in segments {
            let nextAcc = acc + seg.length
            defer { acc = nextAcc }
            if seg.length <= 1e-7 || nextAcc <= startDist || acc >= endDist {
                continue
            }
            let localStart = max(0, startDist - acc)
            let localEnd = min(seg.length, endDist - acc)
            let u0 = seg.parameter(forDistance: localStart)
            let u1 = seg.parameter(forDistance: localEnd)
            guard u1 > u0 else { continue }
            seg.appendSlice(from: u0, to: u1, into: out, cursor: &cursor)
        }
        return out
    }

    // MARK: - Path Flattening & Trimming

    private enum Segment {
        case line(CGPoint, CGPoint, CGFloat)
        case quad(CGPoint, CGPoint, CGPoint, [CGFloat])
        case cubic(CGPoint, CGPoint, CGPoint, CGPoint, [CGFloat])

        var length: CGFloat {
            switch self {
            case .line(_, _, let len): len
            case .quad(_, _, _, let lut): lut.last ?? 0
            case .cubic(_, _, _, _, let lut): lut.last ?? 0
            }
        }

        func parameter(forDistance target: CGFloat) -> CGFloat {
            switch self {
            case .line(_, _, let len):
                return len > 0 ? min(max(target / len, 0), 1) : 1
            case .quad(_, _, _, let lut), .cubic(_, _, _, _, let lut):
                guard let total = lut.last, total > 0 else { return 1 }
                if target <= 0 { return 0 }
                if target >= total { return 1 }
                let steps = lut.count - 1
                for i in 1...steps {
                    if target <= lut[i] {
                        let d0 = lut[i - 1]
                        let d1 = lut[i]
                        let span = d1 - d0
                        let frac = span > 0 ? (target - d0) / span : 0
                        return (CGFloat(i - 1) + frac) / CGFloat(steps)
                    }
                }
                return 1
            }
        }

        func appendSlice(from u0: CGFloat, to u1: CGFloat, into out: CGMutablePath, cursor: inout CGPoint?) {
            func ensureStart(_ pt: CGPoint) {
                if let c = cursor, hypot(c.x - pt.x, c.y - pt.y) < 1e-3 { return }
                out.move(to: pt)
            }
            switch self {
            case .line(let a, let b, _):
                let p0 = lerp(a, b, u0)
                let p1 = lerp(a, b, u1)
                ensureStart(p0)
                out.addLine(to: p1)
                cursor = p1

            case .quad(let p0, let p1, let p2, _):
                let left = splitQuad(p0, p1, p2, at: u1).left
                let frac = u1 > 0 ? u0 / u1 : 0
                let seg = frac > 0 ? splitQuad(left.0, left.1, left.2, at: frac).right : left
                ensureStart(seg.0)
                out.addQuadCurve(to: seg.2, control: seg.1)
                cursor = seg.2

            case .cubic(let p0, let p1, let p2, let p3, _):
                let left = splitCubic(p0, p1, p2, p3, at: u1).left
                let frac = u1 > 0 ? u0 / u1 : 0
                let seg = frac > 0 ? splitCubic(left.0, left.1, left.2, left.3, at: frac).right : left
                ensureStart(seg.0)
                out.addCurve(to: seg.3, control1: seg.1, control2: seg.2)
                cursor = seg.3
            }
        }
    }

    private static func flattenSegments(_ path: CGPath) -> [Segment] {
        var segments: [Segment] = []
        var current = CGPoint.zero
        var subpathStart = CGPoint.zero

        path.applyWithBlock { elementPtr in
            let el = elementPtr.pointee
            switch el.type {
            case .moveToPoint:
                let pt = el.points[0]
                current = pt
                subpathStart = pt
            case .addLineToPoint:
                let pt = el.points[0]
                let len = hypot(pt.x - current.x, pt.y - current.y)
                segments.append(.line(current, pt, len))
                current = pt
            case .addQuadCurveToPoint:
                let cp = el.points[0]
                let end = el.points[1]
                let lut = quadLUT(current, cp, end)
                segments.append(.quad(current, cp, end, lut))
                current = end
            case .addCurveToPoint:
                let cp1 = el.points[0]
                let cp2 = el.points[1]
                let end = el.points[2]
                let lut = cubicLUT(current, cp1, cp2, end)
                segments.append(.cubic(current, cp1, cp2, end, lut))
                current = end
            case .closeSubpath:
                let len = hypot(subpathStart.x - current.x, subpathStart.y - current.y)
                if len > 1e-6 {
                    segments.append(.line(current, subpathStart, len))
                }
                current = subpathStart
            @unknown default:
                break
            }
        }
        return segments
    }

    private static let lutSamples = 32

    private static func quadLUT(_ p0: CGPoint, _ p1: CGPoint, _ p2: CGPoint) -> [CGFloat] {
        var lut = [CGFloat](repeating: 0, count: lutSamples + 1)
        var prev = p0
        var acc: CGFloat = 0
        for i in 1...lutSamples {
            let t = CGFloat(i) / CGFloat(lutSamples)
            let inv = 1 - t
            let pt = CGPoint(
                x: inv * inv * p0.x + 2 * inv * t * p1.x + t * t * p2.x,
                y: inv * inv * p0.y + 2 * inv * t * p1.y + t * t * p2.y
            )
            acc += hypot(pt.x - prev.x, pt.y - prev.y)
            lut[i] = acc
            prev = pt
        }
        return lut
    }

    private static func cubicLUT(_ p0: CGPoint, _ p1: CGPoint, _ p2: CGPoint, _ p3: CGPoint) -> [CGFloat] {
        var lut = [CGFloat](repeating: 0, count: lutSamples + 1)
        var prev = p0
        var acc: CGFloat = 0
        for i in 1...lutSamples {
            let t = CGFloat(i) / CGFloat(lutSamples)
            let inv = 1 - t
            let inv2 = inv * inv
            let t2 = t * t
            let pt = CGPoint(
                x: inv2 * inv * p0.x + 3 * inv2 * t * p1.x + 3 * inv * t2 * p2.x + t2 * t * p3.x,
                y: inv2 * inv * p0.y + 3 * inv2 * t * p1.y + 3 * inv * t2 * p2.y + t2 * t * p3.y
            )
            acc += hypot(pt.x - prev.x, pt.y - prev.y)
            lut[i] = acc
            prev = pt
        }
        return lut
    }

    private static func lerp(_ a: CGPoint, _ b: CGPoint, _ t: CGFloat) -> CGPoint {
        CGPoint(x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t)
    }

    private static func splitQuad(
        _ p0: CGPoint, _ p1: CGPoint, _ p2: CGPoint, at t: CGFloat
    ) -> (left: (CGPoint, CGPoint, CGPoint), right: (CGPoint, CGPoint, CGPoint)) {
        let p01 = lerp(p0, p1, t)
        let p12 = lerp(p1, p2, t)
        let p012 = lerp(p01, p12, t)
        return ((p0, p01, p012), (p012, p12, p2))
    }

    private static func splitCubic(
        _ p0: CGPoint, _ p1: CGPoint, _ p2: CGPoint, _ p3: CGPoint, at t: CGFloat
    ) -> (left: (CGPoint, CGPoint, CGPoint, CGPoint), right: (CGPoint, CGPoint, CGPoint, CGPoint)) {
        let p01 = lerp(p0, p1, t)
        let p12 = lerp(p1, p2, t)
        let p23 = lerp(p2, p3, t)
        let p012 = lerp(p01, p12, t)
        let p123 = lerp(p12, p23, t)
        let p0123 = lerp(p012, p123, t)
        return ((p0, p01, p012, p0123), (p0123, p123, p23, p3))
    }
}
