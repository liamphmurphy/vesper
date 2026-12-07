import CoreGraphics
import Foundation
import VesperClient

// MARK: - Slides Schema (parity with server/internal/deck and web/lib/slides/schema.ts)

public enum SlideConstants {
    public static let width: Double = 1920
    public static let height: Double = 1080
    public static let inset: Double = 16
    public static let lineHeightMultiplier: Double = 1.2
    public static let bulletIndent: Double = 60
    public static let strikePosition: Double = 0.26
}

public typealias SlideFontSlot = SlFontSlot

extension SlFontSlot: CaseIterable {
    public static var allCases: [SlFontSlot] { [.sans, .serif, .mono] }

    public var rawValue: String {
        switch self {
        case .sans: "sans"
        case .serif: "serif"
        case .mono: "mono"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "sans": self = .sans
        case "serif": self = .serif
        case "mono": self = .mono
        default: return nil
        }
    }

    public var displayName: String {
        switch self {
        case .sans: "Sans"
        case .serif: "Serif"
        case .mono: "Mono"
        }
    }

    public var systemFontName: String {
        switch self {
        case .sans: "Helvetica Neue"
        case .serif: "Georgia"
        case .mono: "Menlo"
        }
    }

    public var officeFontName: String {
        switch self {
        case .sans: "Arial"
        case .serif: "Georgia"
        case .mono: "Courier New"
        }
    }

    public var metrics: (asc: Double, desc: Double) {
        switch self {
        case .sans: (0.9053, 0.2119)
        case .serif: (0.8911, 0.2163)
        case .mono: (0.8325, 0.3003)
        }
    }
}

public typealias SlideThemeColorKey = SlThemeColorKey

extension SlThemeColorKey: CaseIterable {
    public static var allCases: [SlThemeColorKey] {
        [.background, .text, .heading, .accent, .accent2, .muted, .surface]
    }

    public var rawValue: String {
        switch self {
        case .background: "background"
        case .text: "text"
        case .heading: "heading"
        case .accent: "accent"
        case .accent2: "accent2"
        case .muted: "muted"
        case .surface: "surface"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "background": self = .background
        case "text": self = .text
        case "heading": self = .heading
        case "accent": self = .accent
        case "accent2": self = .accent2
        case "muted": self = .muted
        case "surface": self = .surface
        default: return nil
        }
    }
}

public typealias SlideGradient = SlGradient

public extension SlGradient {
    var type: String {
        get { kind }
        set { kind = newValue }
    }

    init(type: String = "linear", angle: Double = 90, stops: [String]) {
        self.init(
            kind: type,
            angle: angle,
            stops: stops.count >= 2 ? Array(stops.prefix(2)) : ["#FFFFFF", "#000000"]
        )
    }
}

public typealias SlideFill = SlFill

public extension SlFill {
    static func solid(_ color: String) -> SlFill { .solid(color: color) }
    static func gradient(_ gradient: SlGradient) -> SlFill { .gradient(gradient: gradient) }
}

public typealias SlideResolvedPaint = SlResolvedPaint

public typealias SlideDash = SlDash

extension SlDash: CaseIterable {
    public static var allCases: [SlDash] { [.solid, .dash, .dot, .dashDot, .longDash] }

    public var rawValue: String {
        switch self {
        case .solid: "solid"
        case .dash: "dash"
        case .dot: "dot"
        case .dashDot: "dashDot"
        case .longDash: "longDash"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "solid": self = .solid
        case "dash": self = .dash
        case "dot": self = .dot
        case "dashDot": self = .dashDot
        case "longDash": self = .longDash
        default: return nil
        }
    }

    public var label: String {
        switch self {
        case .solid: "Solid"
        case .dash: "Dash"
        case .dot: "Dot"
        case .dashDot: "Dash-dot"
        case .longDash: "Long dash"
        }
    }

    public var patternMultipliers: [Double] {
        switch self {
        case .solid: []
        case .dash: [4, 3]
        case .dot: [1, 1]
        case .dashDot: [4, 3, 1, 3]
        case .longDash: [8, 3]
        }
    }

    public var pptxValue: String {
        switch self {
        case .solid: "solid"
        case .dash: "dash"
        case .dot: "sysDot"
        case .dashDot: "dashDot"
        case .longDash: "lgDash"
        }
    }

    public func lengths(strokeWidth: Double) -> [Double] {
        patternMultipliers.map { $0 * strokeWidth }
    }
}

public typealias SlideRun = SlRun

public typealias SlideParagraph = SlParagraph

public extension SlParagraph {
    var level: Int? {
        get { levelRaw.map(Int.init) }
        set { levelRaw = newValue.map(Int64.init) }
    }

    init(
        runs: [SlideRun],
        align: String? = nil,
        bullet: String? = nil,
        level: Int? = nil,
        spaceBefore: Double? = nil,
        lineSpacing: Double? = nil
    ) {
        self.init(
            runs: runs,
            align: align,
            bullet: bullet,
            levelRaw: level.map(Int64.init),
            spaceBefore: spaceBefore,
            lineSpacing: lineSpacing
        )
    }
}

public typealias SlideTextBox = SlTextBox

public typealias SlideFrame = SlFrame

public extension SlFrame {
    var cgRect: CGRect { CGRect(x: x, y: y, width: w, height: h) }
}

public typealias SlideCrop = SlCrop

extension SlCrop: Codable {
    private enum CodingKeys: String, CodingKey { case l, t, r, b }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            l: try c.decodeIfPresent(Double.self, forKey: .l) ?? 0,
            t: try c.decodeIfPresent(Double.self, forKey: .t) ?? 0,
            r: try c.decodeIfPresent(Double.self, forKey: .r) ?? 0,
            b: try c.decodeIfPresent(Double.self, forKey: .b) ?? 0
        )
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(l, forKey: .l)
        try c.encode(t, forKey: .t)
        try c.encode(r, forKey: .r)
        try c.encode(b, forKey: .b)
    }
}

public typealias SlideShapeKind = SlShapeKind

extension SlShapeKind: CaseIterable {
    public static var allCases: [SlShapeKind] {
        [
            .rect, .roundRect, .ellipse,
            .triangle, .rtTriangle, .diamond, .pentagon, .hexagon, .octagon,
            .rightArrow, .leftArrow, .upArrow, .downArrow, .chevron, .homePlate,
            .wedgeRectCallout, .wedgeRoundRectCallout,
            .star5, .plus, .donut, .heart,
        ]
    }

    public var rawValue: String {
        switch self {
        case .rect: "rect"
        case .roundRect: "roundRect"
        case .ellipse: "ellipse"
        case .triangle: "triangle"
        case .rtTriangle: "rtTriangle"
        case .diamond: "diamond"
        case .pentagon: "pentagon"
        case .hexagon: "hexagon"
        case .octagon: "octagon"
        case .rightArrow: "rightArrow"
        case .leftArrow: "leftArrow"
        case .upArrow: "upArrow"
        case .downArrow: "downArrow"
        case .chevron: "chevron"
        case .homePlate: "homePlate"
        case .wedgeRectCallout: "wedgeRectCallout"
        case .wedgeRoundRectCallout: "wedgeRoundRectCallout"
        case .star5: "star5"
        case .plus: "plus"
        case .donut: "donut"
        case .heart: "heart"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "rect": self = .rect
        case "roundRect": self = .roundRect
        case "ellipse": self = .ellipse
        case "triangle": self = .triangle
        case "rtTriangle": self = .rtTriangle
        case "diamond": self = .diamond
        case "pentagon": self = .pentagon
        case "hexagon": self = .hexagon
        case "octagon": self = .octagon
        case "rightArrow": self = .rightArrow
        case "leftArrow": self = .leftArrow
        case "upArrow": self = .upArrow
        case "downArrow": self = .downArrow
        case "chevron": self = .chevron
        case "homePlate": self = .homePlate
        case "wedgeRectCallout": self = .wedgeRectCallout
        case "wedgeRoundRectCallout": self = .wedgeRoundRectCallout
        case "star5": self = .star5
        case "plus": self = .plus
        case "donut": self = .donut
        case "heart": self = .heart
        default: return nil
        }
    }

    public var label: String {
        switch self {
        case .rect: "Rectangle"
        case .roundRect: "Rounded rectangle"
        case .ellipse: "Ellipse"
        case .triangle: "Triangle"
        case .rtTriangle: "Right triangle"
        case .diamond: "Diamond"
        case .pentagon: "Pentagon"
        case .hexagon: "Hexagon"
        case .octagon: "Octagon"
        case .rightArrow: "Right arrow"
        case .leftArrow: "Left arrow"
        case .upArrow: "Up arrow"
        case .downArrow: "Down arrow"
        case .chevron: "Chevron"
        case .homePlate: "Pentagon arrow"
        case .wedgeRectCallout: "Rectangle callout"
        case .wedgeRoundRectCallout: "Rounded callout"
        case .star5: "Star"
        case .plus: "Plus"
        case .donut: "Donut"
        case .heart: "Heart"
        }
    }

    public var category: String {
        switch self {
        case .rect, .roundRect, .ellipse, .triangle, .rtTriangle, .diamond, .pentagon, .hexagon, .octagon:
            "Basics"
        case .rightArrow, .leftArrow, .upArrow, .downArrow, .chevron, .homePlate:
            "Arrows & flow"
        case .wedgeRectCallout, .wedgeRoundRectCallout:
            "Callouts"
        case .star5, .plus, .donut, .heart:
            "Accents"
        }
    }

    public var isPreset: Bool {
        self != .rect && self != .roundRect && self != .ellipse
    }
}

public typealias SlideTextElement = SlTextElement

public extension SlTextElement {
    var type: String { "text" }

    var textBox: SlideTextBox {
        SlideTextBox(paragraphs: paragraphs, valign: valign)
    }
}

public typealias SlideShapeElement = SlShapeElement

public extension SlShapeElement {
    var type: String { "shape" }
}

public typealias SlideLineElement = SlLineElement

public extension SlLineElement {
    var type: String { "line" }
}

public typealias SlideImageElement = SlImageElement

public extension SlImageElement {
    var type: String { "image" }
}

public typealias SlideGroupElement = SlGroupElement

public extension SlGroupElement {
    var type: String { "group" }
}

public typealias SlideElement = SlElement

extension SlElement: Identifiable {
    public static func text(_ value: SlTextElement) -> SlElement { .text(value: value) }
    public static func shape(_ value: SlShapeElement) -> SlElement { .shape(value: value) }
    public static func line(_ value: SlLineElement) -> SlElement { .line(value: value) }
    public static func image(_ value: SlImageElement) -> SlElement { .image(value: value) }
    public static func group(_ value: SlGroupElement) -> SlElement { .group(value: value) }

    public var id: String {
        switch self {
        case .text(let e): e.id
        case .shape(let e): e.id
        case .line(let e): e.id
        case .image(let e): e.id
        case .group(let e): e.id
        }
    }

    public var frame: SlideFrame {
        get {
            switch self {
            case .text(let e): e.frame
            case .shape(let e): e.frame
            case .line(let e): e.frame
            case .image(let e): e.frame
            case .group(let e): e.frame
            }
        }
        set {
            switch self {
            case .text(var e): e.frame = newValue; self = .text(value: e)
            case .shape(var e): e.frame = newValue; self = .shape(value: e)
            case .line(var e): e.frame = newValue; self = .line(value: e)
            case .image(var e): e.frame = newValue; self = .image(value: e)
            case .group(var e): e.frame = newValue; self = .group(value: e)
            }
        }
    }

    public var rotation: Double? {
        get {
            switch self {
            case .text(let e): e.rotation
            case .shape(let e): e.rotation
            case .line(let e): e.rotation
            case .image(let e): e.rotation
            case .group(let e): e.rotation
            }
        }
        set {
            switch self {
            case .text(var e): e.rotation = newValue; self = .text(value: e)
            case .shape(var e): e.rotation = newValue; self = .shape(value: e)
            case .line(var e): e.rotation = newValue; self = .line(value: e)
            case .image(var e): e.rotation = newValue; self = .image(value: e)
            case .group(var e): e.rotation = newValue; self = .group(value: e)
            }
        }
    }

    public var placeholder: String? {
        get {
            switch self {
            case .text(let e): e.placeholder
            case .shape(let e): e.placeholder
            case .line(let e): e.placeholder
            case .image(let e): e.placeholder
            case .group(let e): e.placeholder
            }
        }
        set {
            switch self {
            case .text(var e): e.placeholder = newValue; self = .text(value: e)
            case .shape(var e): e.placeholder = newValue; self = .shape(value: e)
            case .line(var e): e.placeholder = newValue; self = .line(value: e)
            case .image(var e): e.placeholder = newValue; self = .image(value: e)
            case .group(var e): e.placeholder = newValue; self = .group(value: e)
            }
        }
    }

    public var textBox: SlideTextBox? {
        switch self {
        case .text(let e): e.textBox
        case .shape(let e): e.text
        default: nil
        }
    }

    public var isImageSlot: Bool {
        if case .text(let e) = self, e.placeholder == "image" { return true }
        return false
    }

    public func withText(_ paragraphs: [SlideParagraph]) -> SlideElement {
        switch self {
        case .text(var e):
            e.paragraphs = paragraphs
            return .text(value: e)
        case .shape(var e):
            var tb = e.text ?? SlideTextBox(paragraphs: paragraphs, valign: "middle")
            tb.paragraphs = paragraphs
            e.text = tb
            return .shape(value: e)
        default:
            return self
        }
    }

    public var plainText: String {
        switch self {
        case .image(let img):
            return img.alt ?? ""
        default:
            return (textBox?.paragraphs ?? [])
                .map { $0.runs.map(\.text).joined() }
                .joined(separator: "\n")
        }
    }
}

public typealias SlideLayoutKind = SlLayoutKind

extension SlLayoutKind: CaseIterable {
    public static var allCases: [SlLayoutKind] {
        [
            .title, .titleBody, .twoColumn, .imageRight, .section, .blank, .quote,
            .bigNumber, .threeColumn, .comparison, .imageFull, .imageLeft, .agenda, .closing,
        ]
    }

    public var rawValue: String {
        switch self {
        case .title: "title"
        case .titleBody: "title-body"
        case .twoColumn: "two-column"
        case .imageRight: "image-right"
        case .section: "section"
        case .blank: "blank"
        case .quote: "quote"
        case .bigNumber: "big-number"
        case .threeColumn: "three-column"
        case .comparison: "comparison"
        case .imageFull: "image-full"
        case .imageLeft: "image-left"
        case .agenda: "agenda"
        case .closing: "closing"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "title": self = .title
        case "title-body": self = .titleBody
        case "two-column": self = .twoColumn
        case "image-right": self = .imageRight
        case "section": self = .section
        case "blank": self = .blank
        case "quote": self = .quote
        case "big-number": self = .bigNumber
        case "three-column": self = .threeColumn
        case "comparison": self = .comparison
        case "image-full": self = .imageFull
        case "image-left": self = .imageLeft
        case "agenda": self = .agenda
        case "closing": self = .closing
        default: return nil
        }
    }

    public var label: String {
        switch self {
        case .title: "Title"
        case .titleBody: "Title and body"
        case .twoColumn: "Two columns"
        case .imageRight: "Text and image"
        case .section: "Section"
        case .blank: "Blank"
        case .quote: "Quote"
        case .bigNumber: "Big number"
        case .threeColumn: "Three columns"
        case .comparison: "Comparison"
        case .imageFull: "Full-bleed image"
        case .imageLeft: "Image and text"
        case .agenda: "Agenda"
        case .closing: "Closing"
        }
    }
}

public typealias SlideBackground = SlBackground

public typealias Slide = SlSlide

extension SlSlide: Identifiable {}

public typealias SlideThemeFonts = SlThemeFonts

public typealias SlideThemeColors = SlThemeColors

public extension SlThemeColors {
    subscript(key: SlideThemeColorKey) -> String {
        get {
            switch key {
            case .background: background
            case .text: text
            case .heading: heading
            case .accent: accent
            case .accent2: accent2
            case .muted: muted
            case .surface: surface
            }
        }
        set {
            switch key {
            case .background: background = newValue
            case .text: text = newValue
            case .heading: heading = newValue
            case .accent: accent = newValue
            case .accent2: accent2 = newValue
            case .muted: muted = newValue
            case .surface: surface = newValue
            }
        }
    }
}

public typealias SlideTheme = SlTheme

public typealias SlideAsset = SlAsset

public extension SlAsset {
    var w: Int {
        get { Int(wRaw) }
        set { wRaw = Int64(newValue) }
    }

    var h: Int {
        get { Int(hRaw) }
        set { hRaw = Int64(newValue) }
    }

    init(mime: String, w: Int, h: Int, alt: String? = nil) {
        self.init(mime: mime, wRaw: Int64(w), hRaw: Int64(h), alt: alt)
    }
}

public typealias SlideDeckSize = SlDeckSize

public typealias SlideDeck = SlDeck

public extension SlDeck {
    var schema: Int {
        get { Int(schemaRaw) }
        set { schemaRaw = Int64(newValue) }
    }

    init(
        schema: Int = 1,
        size: SlideDeckSize = SlideDeckSize(),
        theme: SlideTheme = SlideSchema.builtInThemes["light"]!,
        assets: [String: SlideAsset] = [:],
        slides: [Slide]
    ) {
        self.init(
            schemaRaw: Int64(schema),
            size: size,
            theme: theme,
            assets: assets,
            slides: slides
        )
    }
}

// MARK: - Schema Helpers, Built-in Themes & Layout Placeholders

public enum SlideSchema: Sendable {
    public static let themeOrder: [String] = slThemeOrder()

    public static let builtInThemes: [String: SlideTheme] = slBuiltInThemes()

    public static func newId(prefix: String) -> String {
        slNewId(prefix: prefix)
    }

    public static func parseDeck(_ json: String) throws -> SlideDeck {
        try slParseDeck(json: json)
    }

    public static func encodeDeck(_ deck: SlideDeck) throws -> String {
        try slEncodeDeck(deck: deck)
    }

    public static func resolveColor(_ theme: SlideTheme, _ ref: String?, fallback: SlideThemeColorKey = .text) -> String {
        slResolveColor(theme: theme, colorRef: ref, fallback: fallback)
    }

    public static func resolvePaint(_ theme: SlideTheme, _ fill: SlideFill?, fallback: SlideThemeColorKey = .text) -> SlideResolvedPaint {
        slResolvePaint(theme: theme, fill: fill, fallback: fallback)
    }

    public static func slotOf(_ theme: SlideTheme, font: String?) -> SlideFontSlot {
        slSlotOf(theme: theme, font: font)
    }

    public static func gradientLine(angle: Double, x: Double, y: Double, w: Double, h: Double) -> (x1: Double, y1: Double, x2: Double, y2: Double) {
        let g = slGradientLine(angle: angle, x: x, y: y, w: w, h: h)
        return (g.x1, g.y1, g.x2, g.y2)
    }

    public static func placeholders(for layout: SlideLayoutKind, title: String = "") -> [SlideElement] {
        slPlaceholders(layout: layout, title: title)
    }

    public static func newSlide(layout: SlideLayoutKind) -> Slide {
        slNewSlide(layout: layout)
    }

    public static func relayout(_ slide: Slide, to layout: SlideLayoutKind) -> Slide {
        slRelayout(slide: slide, layout: layout)
    }

    public static func slideTitle(_ slide: Slide) -> String {
        slSlideTitle(slide: slide)
    }

    public static func contrastRatio(_ a: String, _ b: String) -> Double {
        slContrastRatio(a: a, b: b)
    }

    public static func contrastIssues(in theme: SlideTheme) -> [(fg: SlideThemeColorKey, bg: SlideThemeColorKey, ratio: Double)] {
        slContrastIssues(theme: theme).map { ($0.fg, $0.bg, $0.ratio) }
    }

    public static func parseHexRGBA(_ hex: String) -> (r: Double, g: Double, b: Double, a: Double) {
        let c = slParseHexRgba(hex: hex)
        return (c.r, c.g, c.b, c.a)
    }
}

// MARK: - Preset Shape Geometry (exact port of web/lib/slides/geometry.ts; shared with Designs)

public typealias SlidePathSeg = SlPathSeg

public typealias SlideShapeGeom = SlShapeGeom

public enum SlideShapeGeometry: Sendable {
    public static func geometry(for shape: SlideShapeKind, in f: SlideFrame, radius: Double = 24) -> SlideShapeGeom {
        slShapeGeometry(shape: shape, frame: f, radius: radius)
    }

    public static func cgPath(from segs: [SlidePathSeg]) -> CGPath {
        let path = CGMutablePath()
        for seg in segs {
            switch seg {
            case .move(let x, let y): path.move(to: CGPoint(x: x, y: y))
            case .line(let x, let y): path.addLine(to: CGPoint(x: x, y: y))
            case .curve(let x1, let y1, let x2, let y2, let x, let y):
                path.addCurve(to: CGPoint(x: x, y: y), control1: CGPoint(x: x1, y: y1), control2: CGPoint(x: x2, y: y2))
            case .close: path.closeSubpath()
            }
        }
        return path
    }

    public static func svgPath(from segs: [SlidePathSeg]) -> String {
        slSvgPath(segs: segs)
    }
}
