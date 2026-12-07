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

public enum SlideFontSlot: String, Codable, Sendable, CaseIterable, Hashable {
    case sans, serif, mono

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

public enum SlideThemeColorKey: String, Codable, Sendable, CaseIterable, Hashable {
    case background, text, heading, accent, accent2, muted, surface
}

public struct SlideGradient: Codable, Sendable, Equatable, Hashable {
    public var type: String
    public var angle: Double
    public var stops: [String]

    public init(type: String = "linear", angle: Double = 90, stops: [String]) {
        self.type = type
        self.angle = angle
        self.stops = stops.count >= 2 ? Array(stops.prefix(2)) : ["#FFFFFF", "#000000"]
    }
}

public enum SlideFill: Codable, Sendable, Equatable, Hashable {
    case solid(String)
    case gradient(SlideGradient)

    public init(from decoder: any Decoder) throws {
        let single = try decoder.singleValueContainer()
        if let str = try? single.decode(String.self) {
            self = .solid(str)
        } else {
            self = .gradient(try single.decode(SlideGradient.self))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var single = encoder.singleValueContainer()
        switch self {
        case .solid(let s): try single.encode(s)
        case .gradient(let g): try single.encode(g)
        }
    }
}

public enum SlideResolvedPaint: Sendable, Equatable, Hashable {
    case solid(String)
    case gradient(angle: Double, start: String, end: String)
}

public enum SlideDash: String, Codable, Sendable, CaseIterable, Hashable {
    case solid, dash, dot, dashDot, longDash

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

public struct SlideRun: Codable, Sendable, Equatable, Hashable {
    public var text: String
    public var size: Double
    public var bold: Bool?
    public var italic: Bool?
    public var underline: Bool?
    public var strike: Bool?
    public var color: String?
    public var highlight: String?
    public var font: String?

    public init(
        text: String,
        size: Double = 44,
        bold: Bool? = nil,
        italic: Bool? = nil,
        underline: Bool? = nil,
        strike: Bool? = nil,
        color: String? = nil,
        highlight: String? = nil,
        font: String? = nil
    ) {
        self.text = text
        self.size = size
        self.bold = bold
        self.italic = italic
        self.underline = underline
        self.strike = strike
        self.color = color
        self.highlight = highlight
        self.font = font
    }
}

public struct SlideParagraph: Codable, Sendable, Equatable, Hashable {
    public var runs: [SlideRun]
    public var align: String?
    public var bullet: String?
    public var level: Int?
    public var spaceBefore: Double?
    public var lineSpacing: Double?

    public init(
        runs: [SlideRun],
        align: String? = nil,
        bullet: String? = nil,
        level: Int? = nil,
        spaceBefore: Double? = nil,
        lineSpacing: Double? = nil
    ) {
        self.runs = runs
        self.align = align
        self.bullet = bullet
        self.level = level
        self.spaceBefore = spaceBefore
        self.lineSpacing = lineSpacing
    }
}

public struct SlideTextBox: Codable, Sendable, Equatable, Hashable {
    public var paragraphs: [SlideParagraph]
    public var valign: String?

    public init(paragraphs: [SlideParagraph], valign: String? = nil) {
        self.paragraphs = paragraphs
        self.valign = valign
    }
}

public struct SlideFrame: Codable, Sendable, Equatable, Hashable {
    public var x: Double
    public var y: Double
    public var w: Double
    public var h: Double

    public init(x: Double, y: Double, w: Double, h: Double) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
    }

    public var cgRect: CGRect { CGRect(x: x, y: y, width: w, height: h) }
}

public struct SlideCrop: Codable, Sendable, Equatable, Hashable {
    public var l: Double
    public var t: Double
    public var r: Double
    public var b: Double

    public init(l: Double = 0, t: Double = 0, r: Double = 0, b: Double = 0) {
        self.l = l
        self.t = t
        self.r = r
        self.b = b
    }
}

public enum SlideShapeKind: String, Codable, Sendable, CaseIterable, Hashable {
    case rect, roundRect, ellipse
    case triangle, rtTriangle, diamond, pentagon, hexagon, octagon
    case rightArrow, leftArrow, upArrow, downArrow, chevron, homePlate
    case wedgeRectCallout, wedgeRoundRectCallout
    case star5, plus, donut, heart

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

public struct SlideTextElement: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var type: String
    public var frame: SlideFrame
    public var rotation: Double?
    public var placeholder: String?
    public var paragraphs: [SlideParagraph]
    public var valign: String?

    public init(
        id: String,
        frame: SlideFrame,
        rotation: Double? = nil,
        placeholder: String? = nil,
        paragraphs: [SlideParagraph],
        valign: String? = nil
    ) {
        self.id = id
        self.type = "text"
        self.frame = frame
        self.rotation = rotation
        self.placeholder = placeholder
        self.paragraphs = paragraphs
        self.valign = valign
    }

    public var textBox: SlideTextBox {
        SlideTextBox(paragraphs: paragraphs, valign: valign)
    }
}

public struct SlideShapeElement: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var type: String
    public var frame: SlideFrame
    public var rotation: Double?
    public var placeholder: String?
    public var shape: SlideShapeKind
    public var fill: SlideFill?
    public var fillOpacity: Double?
    public var stroke: String?
    public var strokeWidth: Double?
    public var strokeOpacity: Double?
    public var dash: SlideDash?
    public var radius: Double?
    public var text: SlideTextBox?

    public init(
        id: String,
        frame: SlideFrame,
        rotation: Double? = nil,
        placeholder: String? = nil,
        shape: SlideShapeKind,
        fill: SlideFill? = nil,
        fillOpacity: Double? = nil,
        stroke: String? = nil,
        strokeWidth: Double? = nil,
        strokeOpacity: Double? = nil,
        dash: SlideDash? = nil,
        radius: Double? = nil,
        text: SlideTextBox? = nil
    ) {
        self.id = id
        self.type = "shape"
        self.frame = frame
        self.rotation = rotation
        self.placeholder = placeholder
        self.shape = shape
        self.fill = fill
        self.fillOpacity = fillOpacity
        self.stroke = stroke
        self.strokeWidth = strokeWidth
        self.strokeOpacity = strokeOpacity
        self.dash = dash
        self.radius = radius
        self.text = text
    }
}

public struct SlideLineElement: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var type: String
    public var frame: SlideFrame
    public var rotation: Double?
    public var placeholder: String?
    public var stroke: String
    public var strokeWidth: Double
    public var strokeOpacity: Double?
    public var dash: SlideDash?
    public var endArrow: Bool?
    public var startArrow: Bool?

    public init(
        id: String,
        frame: SlideFrame,
        rotation: Double? = nil,
        placeholder: String? = nil,
        stroke: String = "accent",
        strokeWidth: Double = 6,
        strokeOpacity: Double? = nil,
        dash: SlideDash? = nil,
        endArrow: Bool? = nil,
        startArrow: Bool? = nil
    ) {
        self.id = id
        self.type = "line"
        self.frame = frame
        self.rotation = rotation
        self.placeholder = placeholder
        self.stroke = stroke
        self.strokeWidth = strokeWidth
        self.strokeOpacity = strokeOpacity
        self.dash = dash
        self.endArrow = endArrow
        self.startArrow = startArrow
    }
}

public struct SlideImageElement: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var type: String
    public var frame: SlideFrame
    public var rotation: Double?
    public var placeholder: String?
    public var asset: String
    public var crop: SlideCrop?
    public var alt: String?
    public var opacity: Double?

    public init(
        id: String,
        frame: SlideFrame,
        rotation: Double? = nil,
        placeholder: String? = nil,
        asset: String,
        crop: SlideCrop? = nil,
        alt: String? = nil,
        opacity: Double? = nil
    ) {
        self.id = id
        self.type = "image"
        self.frame = frame
        self.rotation = rotation
        self.placeholder = placeholder
        self.asset = asset
        self.crop = crop
        self.alt = alt
        self.opacity = opacity
    }
}

public struct SlideGroupElement: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var type: String
    public var frame: SlideFrame
    public var rotation: Double?
    public var placeholder: String?
    public var elements: [SlideElement]

    public init(id: String, frame: SlideFrame, elements: [SlideElement]) {
        self.id = id
        self.type = "group"
        self.frame = frame
        self.rotation = nil
        self.placeholder = nil
        self.elements = elements
    }
}

public enum SlideElement: Codable, Sendable, Equatable, Hashable, Identifiable {
    case text(SlideTextElement)
    case shape(SlideShapeElement)
    case line(SlideLineElement)
    case image(SlideImageElement)
    case group(SlideGroupElement)

    private enum DiscriminatorKeys: String, CodingKey { case type }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: DiscriminatorKeys.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "text": self = .text(try SlideTextElement(from: decoder))
        case "shape": self = .shape(try SlideShapeElement(from: decoder))
        case "line": self = .line(try SlideLineElement(from: decoder))
        case "image": self = .image(try SlideImageElement(from: decoder))
        case "group": self = .group(try SlideGroupElement(from: decoder))
        default:
            throw DecodingError.dataCorruptedError(forKey: .type, in: c, debugDescription: "Unknown slide element type: \(type)")
        }
    }

    public func encode(to encoder: any Encoder) throws {
        switch self {
        case .text(let e): try e.encode(to: encoder)
        case .shape(let e): try e.encode(to: encoder)
        case .line(let e): try e.encode(to: encoder)
        case .image(let e): try e.encode(to: encoder)
        case .group(let e): try e.encode(to: encoder)
        }
    }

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
            case .text(var e): e.frame = newValue; self = .text(e)
            case .shape(var e): e.frame = newValue; self = .shape(e)
            case .line(var e): e.frame = newValue; self = .line(e)
            case .image(var e): e.frame = newValue; self = .image(e)
            case .group(var e): e.frame = newValue; self = .group(e)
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
            case .text(var e): e.rotation = newValue; self = .text(e)
            case .shape(var e): e.rotation = newValue; self = .shape(e)
            case .line(var e): e.rotation = newValue; self = .line(e)
            case .image(var e): e.rotation = newValue; self = .image(e)
            case .group(var e): e.rotation = newValue; self = .group(e)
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
            case .text(var e): e.placeholder = newValue; self = .text(e)
            case .shape(var e): e.placeholder = newValue; self = .shape(e)
            case .line(var e): e.placeholder = newValue; self = .line(e)
            case .image(var e): e.placeholder = newValue; self = .image(e)
            case .group(var e): e.placeholder = newValue; self = .group(e)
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
            return .text(e)
        case .shape(var e):
            var tb = e.text ?? SlideTextBox(paragraphs: paragraphs, valign: "middle")
            tb.paragraphs = paragraphs
            e.text = tb
            return .shape(e)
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

public enum SlideLayoutKind: String, Codable, Sendable, CaseIterable, Hashable {
    case title
    case titleBody = "title-body"
    case twoColumn = "two-column"
    case imageRight = "image-right"
    case section
    case blank
    case quote
    case bigNumber = "big-number"
    case threeColumn = "three-column"
    case comparison
    case imageFull = "image-full"
    case imageLeft = "image-left"
    case agenda
    case closing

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

public struct SlideBackground: Codable, Sendable, Equatable, Hashable {
    public var color: SlideFill

    public init(color: SlideFill) {
        self.color = color
    }
}

public struct Slide: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var layout: SlideLayoutKind
    public var background: SlideBackground?
    public var notes: String?
    public var hidden: Bool?
    public var elements: [SlideElement]

    public init(
        id: String,
        layout: SlideLayoutKind,
        background: SlideBackground? = nil,
        notes: String? = nil,
        hidden: Bool? = nil,
        elements: [SlideElement]
    ) {
        self.id = id
        self.layout = layout
        self.background = background
        self.notes = notes
        self.hidden = hidden
        self.elements = elements
    }
}

public struct SlideThemeFonts: Codable, Sendable, Equatable, Hashable {
    public var heading: SlideFontSlot
    public var body: SlideFontSlot

    public init(heading: SlideFontSlot = .sans, body: SlideFontSlot = .sans) {
        self.heading = heading
        self.body = body
    }
}

public struct SlideThemeColors: Codable, Sendable, Equatable, Hashable {
    public var background: String
    public var text: String
    public var heading: String
    public var accent: String
    public var accent2: String
    public var muted: String
    public var surface: String

    public init(background: String, text: String, heading: String, accent: String, accent2: String, muted: String, surface: String) {
        self.background = background
        self.text = text
        self.heading = heading
        self.accent = accent
        self.accent2 = accent2
        self.muted = muted
        self.surface = surface
    }

    public subscript(key: SlideThemeColorKey) -> String {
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

public struct SlideTheme: Codable, Sendable, Equatable, Hashable {
    public var name: String
    public var fonts: SlideThemeFonts
    public var colors: SlideThemeColors

    public init(name: String, fonts: SlideThemeFonts, colors: SlideThemeColors) {
        self.name = name
        self.fonts = fonts
        self.colors = colors
    }
}

public struct SlideAsset: Codable, Sendable, Equatable, Hashable {
    public var mime: String
    public var w: Int
    public var h: Int
    public var alt: String?

    public init(mime: String, w: Int, h: Int, alt: String? = nil) {
        self.mime = mime
        self.w = w
        self.h = h
        self.alt = alt
    }
}

public struct SlideDeckSize: Codable, Sendable, Equatable, Hashable {
    public var w: Double
    public var h: Double

    public init(w: Double = SlideConstants.width, h: Double = SlideConstants.height) {
        self.w = w
        self.h = h
    }
}

public struct SlideDeck: Codable, Sendable, Equatable, Hashable {
    public var schema: Int
    public var size: SlideDeckSize
    public var theme: SlideTheme
    public var assets: [String: SlideAsset]
    public var slides: [Slide]

    public init(
        schema: Int = 1,
        size: SlideDeckSize = SlideDeckSize(),
        theme: SlideTheme = SlideSchema.builtInThemes["light"]!,
        assets: [String: SlideAsset] = [:],
        slides: [Slide]
    ) {
        self.schema = schema
        self.size = size
        self.theme = theme
        self.assets = assets
        self.slides = slides
    }
}

// MARK: - Schema Helpers, Built-in Themes & Layout Placeholders

public enum SlideSchema: Sendable {
    public static let themeOrder: [String] = slThemeOrder()

    public static let builtInThemes: [String: SlideTheme] = slBuiltInThemes().mapValues(SlideTheme.init(sl:))

    public static func newId(prefix: String) -> String {
        slNewId(prefix: prefix)
    }

    public static func parseDeck(_ json: String) throws -> SlideDeck {
        let canonical = try slParseDeckJson(json: json)
        return try JSONDecoder().decode(SlideDeck.self, from: Data(canonical.utf8))
    }

    public static func encodeDeck(_ deck: SlideDeck) throws -> String {
        let data = try JSONEncoder().encode(deck)
        let raw = String(decoding: data, as: UTF8.self)
        return try slParseDeckJson(json: raw)
    }

    public static func resolveColor(_ theme: SlideTheme, _ ref: String?, fallback: SlideThemeColorKey = .text) -> String {
        slResolveColor(theme: theme.slValue, colorRef: ref, fallback: fallback.slValue)
    }

    public static func resolvePaint(_ theme: SlideTheme, _ fill: SlideFill?, fallback: SlideThemeColorKey = .text) -> SlideResolvedPaint {
        SlideResolvedPaint(sl: slResolvePaint(theme: theme.slValue, fill: fill?.slValue, fallback: fallback.slValue))
    }

    public static func slotOf(_ theme: SlideTheme, font: String?) -> SlideFontSlot {
        SlideFontSlot(sl: slSlotOf(theme: theme.slValue, font: font))
    }

    public static func gradientLine(angle: Double, x: Double, y: Double, w: Double, h: Double) -> (x1: Double, y1: Double, x2: Double, y2: Double) {
        let g = slGradientLine(angle: angle, x: x, y: y, w: w, h: h)
        return (g.x1, g.y1, g.x2, g.y2)
    }

    public static func placeholders(for layout: SlideLayoutKind, title: String = "") -> [SlideElement] {
        guard let json = try? slPlaceholdersJson(layout: layout.slValue, title: title),
              let decoded = try? JSONDecoder().decode([SlideElement].self, from: Data(json.utf8)) else {
            return []
        }
        return decoded
    }

    public static func newSlide(layout: SlideLayoutKind) -> Slide {
        guard let json = try? slNewSlideJson(layout: layout.slValue),
              let decoded = try? JSONDecoder().decode(Slide.self, from: Data(json.utf8)) else {
            return Slide(id: newId(prefix: "s"), layout: layout, elements: [])
        }
        return decoded
    }

    public static func relayout(_ slide: Slide, to layout: SlideLayoutKind) -> Slide {
        guard let inJson = SlideRustBridge.encodeJSON(slide),
              let outJson = try? slRelayoutJson(slideJson: inJson, layout: layout.slValue),
              let decoded = SlideRustBridge.decodeJSON(Slide.self, from: outJson) else {
            var out = slide
            out.layout = layout
            return out
        }
        return decoded
    }

    public static func slideTitle(_ slide: Slide) -> String {
        guard let inJson = SlideRustBridge.encodeJSON(slide),
              let title = try? slSlideTitle(slideJson: inJson) else {
            return "Untitled slide"
        }
        return title
    }

    public static func contrastRatio(_ a: String, _ b: String) -> Double {
        slContrastRatio(a: a, b: b)
    }

    public static func contrastIssues(in theme: SlideTheme) -> [(fg: SlideThemeColorKey, bg: SlideThemeColorKey, ratio: Double)] {
        slContrastIssues(theme: theme.slValue).map {
            (SlideThemeColorKey(sl: $0.fg), SlideThemeColorKey(sl: $0.bg), $0.ratio)
        }
    }

    public static func parseHexRGBA(_ hex: String) -> (r: Double, g: Double, b: Double, a: Double) {
        let c = slParseHexRgba(hex: hex)
        return (c.r, c.g, c.b, c.a)
    }
}

// MARK: - Preset Shape Geometry (exact port of web/lib/slides/geometry.ts; shared with Designs)

public enum SlidePathSeg: Sendable, Equatable, Hashable {
    case move(Double, Double)
    case line(Double, Double)
    case curve(Double, Double, Double, Double, Double, Double)
    case close
}

public struct SlideShapeGeom: Sendable, Equatable {
    public var segs: [SlidePathSeg]
    public var text: SlideFrame
}

public enum SlideShapeGeometry: Sendable {
    public static func geometry(for shape: SlideShapeKind, in f: SlideFrame, radius: Double = 24) -> SlideShapeGeom {
        SlideShapeGeom(sl: slShapeGeometry(shape: shape.slValue, frame: f.slValue, radius: radius))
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
        slSvgPath(segs: segs.map(\.slValue))
    }
}

// MARK: - Rust FFI Bridge Helpers (internal to VesperCore)

enum SlideRustBridge {
    static func encodeJSON<T: Encodable>(_ value: T) -> String? {
        guard let data = try? JSONEncoder().encode(value) else { return nil }
        return String(decoding: data, as: UTF8.self)
    }

    static func decodeJSON<T: Decodable>(_ type: T.Type, from json: String) -> T? {
        try? JSONDecoder().decode(type, from: Data(json.utf8))
    }

    private static func finite(_ v: Double, fallback: Double = 0) -> Double {
        v.isFinite ? v : fallback
    }

    private static func finiteOpt(_ v: Double?) -> Double? {
        guard let v else { return nil }
        return v.isFinite ? v : 0
    }

    private static func sanitizeFrame(_ f: SlideFrame) -> SlideFrame {
        SlideFrame(x: finite(f.x), y: finite(f.y), w: finite(f.w), h: finite(f.h))
    }

    private static func sanitizeFill(_ fill: SlideFill?) -> SlideFill? {
        guard let fill else { return nil }
        switch fill {
        case .solid: return fill
        case .gradient(var g):
            g.angle = finite(g.angle, fallback: 90)
            return .gradient(g)
        }
    }

    private static func sanitizeParagraphs(_ paragraphs: [SlideParagraph]) -> [SlideParagraph] {
        paragraphs.map { p in
            var copy = p
            copy.spaceBefore = finiteOpt(p.spaceBefore)
            copy.lineSpacing = finiteOpt(p.lineSpacing)
            copy.runs = p.runs.map { r in
                var rc = r
                rc.size = finite(r.size, fallback: 44)
                return rc
            }
            return copy
        }
    }

    private static func sanitizeTextBox(_ tb: SlideTextBox?) -> SlideTextBox? {
        guard var tb else { return nil }
        tb.paragraphs = sanitizeParagraphs(tb.paragraphs)
        return tb
    }

    static func sanitizeElement(_ el: SlideElement) -> SlideElement {
        switch el {
        case .text(var t):
            t.frame = sanitizeFrame(t.frame)
            t.rotation = finiteOpt(t.rotation)
            t.paragraphs = sanitizeParagraphs(t.paragraphs)
            return .text(t)
        case .shape(var s):
            s.frame = sanitizeFrame(s.frame)
            s.rotation = finiteOpt(s.rotation)
            s.fill = sanitizeFill(s.fill)
            s.fillOpacity = finiteOpt(s.fillOpacity)
            s.strokeWidth = finiteOpt(s.strokeWidth)
            s.strokeOpacity = finiteOpt(s.strokeOpacity)
            s.radius = finiteOpt(s.radius)
            s.text = sanitizeTextBox(s.text)
            return .shape(s)
        case .line(var l):
            l.frame = sanitizeFrame(l.frame)
            l.rotation = finiteOpt(l.rotation)
            l.strokeWidth = finite(l.strokeWidth, fallback: 6)
            l.strokeOpacity = finiteOpt(l.strokeOpacity)
            return .line(l)
        case .image(var img):
            img.frame = sanitizeFrame(img.frame)
            img.rotation = finiteOpt(img.rotation)
            img.opacity = finiteOpt(img.opacity)
            if let c = img.crop {
                img.crop = SlideCrop(l: finite(c.l), t: finite(c.t), r: finite(c.r), b: finite(c.b))
            }
            return .image(img)
        case .group(var g):
            g.frame = sanitizeFrame(g.frame)
            g.rotation = finiteOpt(g.rotation)
            g.elements = g.elements.map(sanitizeElement)
            return .group(g)
        }
    }

    static func sanitizeSlide(_ slide: Slide) -> Slide {
        var copy = slide
        if let bg = copy.background, let clean = sanitizeFill(bg.color) {
            copy.background = SlideBackground(color: clean)
        }
        copy.elements = copy.elements.map(sanitizeElement)
        return copy
    }

    static func sanitizeDeck(_ deck: SlideDeck) -> SlideDeck {
        var copy = deck
        copy.size = SlideDeckSize(
            w: finite(deck.size.w, fallback: SlideConstants.width),
            h: finite(deck.size.h, fallback: SlideConstants.height)
        )
        copy.slides = copy.slides.map(sanitizeSlide)
        return copy
    }

    static func encodeSafeDeckJSON(_ deck: SlideDeck) -> String? {
        encodeJSON(deck) ?? encodeJSON(sanitizeDeck(deck))
    }

    static func encodeSafeSlideJSON(_ slide: Slide) -> String? {
        encodeJSON(slide) ?? encodeJSON(sanitizeSlide(slide))
    }
}

extension SlideFontSlot {
    var slValue: SlFontSlot {
        switch self {
        case .sans: .sans
        case .serif: .serif
        case .mono: .mono
        }
    }

    init(sl: SlFontSlot) {
        switch sl {
        case .sans: self = .sans
        case .serif: self = .serif
        case .mono: self = .mono
        }
    }
}

extension SlideThemeColorKey {
    var slValue: SlThemeColorKey {
        switch self {
        case .background: .background
        case .text: .text
        case .heading: .heading
        case .accent: .accent
        case .accent2: .accent2
        case .muted: .muted
        case .surface: .surface
        }
    }

    init(sl: SlThemeColorKey) {
        switch sl {
        case .background: self = .background
        case .text: self = .text
        case .heading: self = .heading
        case .accent: self = .accent
        case .accent2: self = .accent2
        case .muted: self = .muted
        case .surface: self = .surface
        }
    }
}

extension SlideGradient {
    var slValue: SlGradient {
        SlGradient(kind: type, angle: angle, stops: stops)
    }
}

extension SlideFill {
    var slValue: SlFill {
        switch self {
        case .solid(let s): .solid(color: s)
        case .gradient(let g): .gradient(gradient: g.slValue)
        }
    }
}

extension SlideResolvedPaint {
    init(sl: SlResolvedPaint) {
        switch sl {
        case .solid(let color): self = .solid(color)
        case .gradient(let angle, let start, let end): self = .gradient(angle: angle, start: start, end: end)
        }
    }
}

extension SlideFrame {
    var slValue: SlFrame { SlFrame(x: x, y: y, w: w, h: h) }
    init(sl: SlFrame) { self.init(x: sl.x, y: sl.y, w: sl.w, h: sl.h) }
}

extension SlideCrop {
    var slValue: SlCrop { SlCrop(l: l, t: t, r: r, b: b) }
}

extension SlideShapeKind {
    var slValue: SlShapeKind {
        switch self {
        case .rect: .rect
        case .roundRect: .roundRect
        case .ellipse: .ellipse
        case .triangle: .triangle
        case .rtTriangle: .rtTriangle
        case .diamond: .diamond
        case .pentagon: .pentagon
        case .hexagon: .hexagon
        case .octagon: .octagon
        case .rightArrow: .rightArrow
        case .leftArrow: .leftArrow
        case .upArrow: .upArrow
        case .downArrow: .downArrow
        case .chevron: .chevron
        case .homePlate: .homePlate
        case .wedgeRectCallout: .wedgeRectCallout
        case .wedgeRoundRectCallout: .wedgeRoundRectCallout
        case .star5: .star5
        case .plus: .plus
        case .donut: .donut
        case .heart: .heart
        }
    }
}

extension SlideLayoutKind {
    var slValue: SlLayoutKind {
        switch self {
        case .title: .title
        case .titleBody: .titleBody
        case .twoColumn: .twoColumn
        case .imageRight: .imageRight
        case .section: .section
        case .blank: .blank
        case .quote: .quote
        case .bigNumber: .bigNumber
        case .threeColumn: .threeColumn
        case .comparison: .comparison
        case .imageFull: .imageFull
        case .imageLeft: .imageLeft
        case .agenda: .agenda
        case .closing: .closing
        }
    }
}

extension SlideThemeFonts {
    var slValue: SlThemeFonts { SlThemeFonts(heading: heading.slValue, body: body.slValue) }
    init(sl: SlThemeFonts) { self.init(heading: SlideFontSlot(sl: sl.heading), body: SlideFontSlot(sl: sl.body)) }
}

extension SlideThemeColors {
    var slValue: SlThemeColors {
        SlThemeColors(
            background: background,
            text: text,
            heading: heading,
            accent: accent,
            accent2: accent2,
            muted: muted,
            surface: surface
        )
    }

    init(sl: SlThemeColors) {
        self.init(
            background: sl.background,
            text: sl.text,
            heading: sl.heading,
            accent: sl.accent,
            accent2: sl.accent2,
            muted: sl.muted,
            surface: sl.surface
        )
    }
}

extension SlideTheme {
    var slValue: SlTheme { SlTheme(name: name, fonts: fonts.slValue, colors: colors.slValue) }
    init(sl: SlTheme) { self.init(name: sl.name, fonts: SlideThemeFonts(sl: sl.fonts), colors: SlideThemeColors(sl: sl.colors)) }
}

extension SlidePathSeg {
    var slValue: SlPathSeg {
        switch self {
        case .move(let x, let y): .move(x: x, y: y)
        case .line(let x, let y): .line(x: x, y: y)
        case .curve(let x1, let y1, let x2, let y2, let x, let y):
            .curve(x1: x1, y1: y1, x2: x2, y2: y2, x: x, y: y)
        case .close: .close
        }
    }

    init(sl: SlPathSeg) {
        switch sl {
        case .move(let x, let y): self = .move(x, y)
        case .line(let x, let y): self = .line(x, y)
        case .curve(let x1, let y1, let x2, let y2, let x, let y):
            self = .curve(x1, y1, x2, y2, x, y)
        case .close: self = .close
        }
    }
}

extension SlideShapeGeom {
    init(sl: SlShapeGeom) {
        self.init(segs: sl.segs.map(SlidePathSeg.init(sl:)), text: SlideFrame(sl: sl.text))
    }
}
