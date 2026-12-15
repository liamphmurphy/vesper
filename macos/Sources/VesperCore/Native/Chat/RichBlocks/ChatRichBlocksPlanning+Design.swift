import Foundation
import VesperClient

// Planning and design rich blocks, continued: palette, gauge and annotate. The Rust core parses
// them and derives contrast, formatting and progress (`planning/design_cards.rs`).

// MARK: - palette

/// An sRGB color, with what WCAG needs.
public typealias ChatPaletteRGB = RbPaletteRgb

extension RbPaletteRgb {
    public static let white = RbPaletteRgb(red: 1, green: 1, blue: 1)
    public static let black = RbPaletteRgb(red: 0, green: 0, blue: 0)

    /// The WCAG contrast ratio against another color, 1–21.
    public func contrast(with other: ChatPaletteRGB) -> Double { contrast(other: other) }
}

/// The WCAG 2.x level a contrast ratio reaches for text.
public typealias ChatContrastLevel = RbContrastLevel

extension RbContrastLevel {
    public init(ratio: Double) { self = rbContrastLevel(ratio: ratio) }

    public var label: String { rbContrastLevelLabel(level: self) }

    public var tone: String { rbContrastLevelTone(level: self) }

    /// The ratio as the card shows it: one decimal, rounded down so "4.5" never labels a ratio
    /// that misses AA ("21", "4.5", "4.4").
    public static func formatRatio(_ ratio: Double) -> String { rbFormatContrastRatio(ratio: ratio) }
}

/// Light or dark appearance, for colors that have a dark variant.
extension ChatPaletteMode {
    public var label: String { self == .light ? "Light" : "Dark" }
}

public typealias ChatPaletteColor = RbPaletteColor

extension RbPaletteColor {
    /// The color in a mode: its dark hex in dark mode when it has one, else its light hex.
    public func rgb(_ mode: ChatPaletteMode) -> ChatPaletteRGB { rgbIn(dark: mode == .dark) }

    /// Its name, else its hex.
    public var displayName: String { nameOrHex() }

    public func contrastWithWhite(_ mode: ChatPaletteMode) -> Double { contrastWithWhite(dark: mode == .dark) }
    public func contrastWithBlack(_ mode: ChatPaletteMode) -> Double { contrastWithBlack(dark: mode == .dark) }
}

/// A text-on-background combination to check, as indexes into `colors`.
public typealias ChatPalettePair = RbPalettePair

public typealias ChatPaletteSpec = RbPalette

extension RbPalette {
    public func contrast(_ pair: ChatPalettePair, mode: ChatPaletteMode) -> Double {
        pairContrast(pair: pair, dark: mode == .dark)
    }
}

// MARK: - gauge

public typealias ChatGaugeFormat = RbGaugeFormat
public typealias ChatGaugeItem = RbGaugeItem
public typealias ChatGaugeSpec = RbGauge

// MARK: - annotate

public typealias ChatAnnotateMark = RbAnnotateMark

extension RbAnnotateMark {
    /// Whether it's drawn as a box rather than a pin.
    public var isBox: Bool { (w ?? 0) > 0 && (h ?? 0) > 0 }

    /// What the pin or box tag says: its label, else its 1-based number.
    public func tag(at index: Int) -> String { label ?? "\(index + 1)" }
}

public typealias ChatAnnotateSpec = RbAnnotate

extension RbAnnotate {
    /// Where the image loads from; nil when the id isn't one the app can resolve.
    public var imageRef: ChatImageRef? { ChatImageRef.resolve(image) }
}
