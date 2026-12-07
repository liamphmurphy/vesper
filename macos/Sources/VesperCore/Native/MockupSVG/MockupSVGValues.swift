import CoreGraphics
import Foundation
import VesperClient

/// The value grammars of Mockup SVG profile v1 (`docs/dev/mockup-svg-profile.md`), backed by
/// `rust/vesper-client` (`scenes::mockup_svg::values`). Every parser returns nil for a value
/// outside the profile.
enum MockupSVGValues {
    enum Length: Equatable {
        case number(Double)
        case percent(Double)

        init(ms: MsLength) {
            switch ms {
            case .number(let v): self = .number(v)
            case .percent(let p): self = .percent(p)
            }
        }

        /// The value in user units; a percentage resolves against `base`.
        func resolve(_ base: Double) -> Double {
            switch self {
            case .number(let v): v
            case .percent(let p): p / 100 * base
            }
        }

        /// The value as a fraction of a bounding box: `0.5` and `50%` are the same.
        var fraction: Double {
            switch self {
            case .number(let v): v
            case .percent(let p): p / 100
            }
        }
    }

    struct RGBA: Equatable {
        var r: Double, g: Double, b: Double, a: Double

        static let black = RGBA(r: 0, g: 0, b: 0, a: 1)

        init(r: Double, g: Double, b: Double, a: Double) {
            self.r = r
            self.g = g
            self.b = b
            self.a = a
        }

        init(ms: MsRgba) {
            self.r = ms.r
            self.g = ms.g
            self.b = ms.b
            self.a = ms.a
        }
    }

    enum Color: Equatable {
        case rgba(RGBA)
        case currentColor

        init(ms: MsColor) {
            switch ms {
            case .rgba(let rgba): self = .rgba(RGBA(ms: rgba))
            case .currentColor: self = .currentColor
            }
        }
    }

    enum Paint: Equatable {
        case none
        case color(Color)
        /// A gradient or pattern; `fallback` paints when the reference can't (`url(#x) #fff`).
        case url(String, fallback: Fallback?)

        enum Fallback: Equatable {
            case none
            case color(Color)

            init(ms: MsPaintFallback) {
                switch ms {
                case .none: self = .none
                case .color(let c): self = .color(Color(ms: c))
                }
            }
        }

        init(ms: MsPaint) {
            switch ms {
            case .none: self = .none
            case .color(let c): self = .color(Color(ms: c))
            case .url(let id, let fb): self = .url(id, fallback: fb.map(Fallback.init(ms:)))
            }
        }
    }

    struct AspectRatio: Equatable {
        /// Alignment fractions (0 min, 0.5 mid, 1 max); nil is `none`.
        var align: (x: Double, y: Double)?
        var slice: Bool

        static let `default` = AspectRatio(align: (0.5, 0.5), slice: false)

        init(align: (x: Double, y: Double)?, slice: Bool) {
            self.align = align
            self.slice = slice
        }

        init(ms: MsAspectRatio) {
            if let x = ms.alignX, let y = ms.alignY {
                self.align = (x, y)
            } else {
                self.align = nil
            }
            self.slice = ms.slice
        }

        static func == (l: AspectRatio, r: AspectRatio) -> Bool {
            l.slice == r.slice && l.align?.x == r.align?.x && l.align?.y == r.align?.y
        }

        /// Maps `viewBox` into `viewport` (SVG's viewBox-to-viewport transform).
        func transform(viewBox vb: CGRect, into viewport: CGRect) -> CGAffineTransform {
            guard vb.width > 0, vb.height > 0 else { return .identity }
            var sx = viewport.width / vb.width
            var sy = viewport.height / vb.height
            var tx = viewport.minX - vb.minX * sx
            var ty = viewport.minY - vb.minY * sy
            if let align {
                let s = slice ? max(sx, sy) : min(sx, sy)
                sx = s
                sy = s
                tx = viewport.minX - vb.minX * s + (viewport.width - vb.width * s) * align.x
                ty = viewport.minY - vb.minY * s + (viewport.height - vb.height * s) * align.y
            }
            return CGAffineTransform(a: sx, b: 0, c: 0, d: sy, tx: tx, ty: ty)
        }
    }

    // MARK: Numbers and lengths

    static func number(_ raw: String) -> Double? {
        msParseNumber(raw: raw)
    }

    static func length(_ raw: String, percent: Bool) -> Length? {
        msParseLength(raw: raw, percent: percent).map(Length.init(ms:))
    }

    static func numberList(_ raw: String) -> [Double]? {
        msParseNumberList(raw: raw)
    }

    static func viewBox(_ raw: String) -> CGRect? {
        msParseViewBox(raw: raw).map { CGRect(x: $0.x, y: $0.y, width: $0.width, height: $0.height) }
    }

    static func points(_ raw: String) -> [CGPoint]? {
        msParsePoints(raw: raw)?.map { CGPoint(x: $0.x, y: $0.y) }
    }

    static func dashArray(_ raw: String) -> [Double]? {
        msParseDashArray(raw: raw)
    }

    // MARK: Keywords

    static func keyword(_ raw: String, _ allowed: Set<String>) -> String? {
        let k = raw.trimmingCharacters(in: .whitespaces).lowercased()
        return allowed.contains(k) ? k : nil
    }

    static func enumeration(_ raw: String, _ allowed: Set<String>) -> String? {
        let k = raw.trimmingCharacters(in: .whitespaces)
        return allowed.contains(k) ? k : nil
    }

    static func fontWeight(_ raw: String) -> String? {
        msParseFontWeight(raw: raw)
    }

    static func aspectRatio(_ raw: String) -> AspectRatio? {
        msParseAspectRatio(raw: raw).map(AspectRatio.init(ms:))
    }

    // MARK: Colours and paint

    static func color(_ raw: String) -> Color? {
        msParseColor(raw: raw).map(Color.init(ms:))
    }

    static func paint(_ raw: String) -> Paint? {
        msParsePaint(raw: raw).map(Paint.init(ms:))
    }

    static func reference(_ raw: String) -> String? {
        msParseReference(raw: raw)
    }

    static func fragment(_ raw: String) -> String? {
        msParseFragment(raw: raw)
    }

    // MARK: Transforms

    static func transform(_ raw: String) -> CGAffineTransform? {
        msParseTransform(raw: raw).map {
            CGAffineTransform(a: $0.a, b: $0.b, c: $0.c, d: $0.d, tx: $0.tx, ty: $0.ty)
        }
    }

    // MARK: Data URIs

    static func imageData(_ raw: String) -> Data? {
        msParseImageData(raw: raw)
    }
}
