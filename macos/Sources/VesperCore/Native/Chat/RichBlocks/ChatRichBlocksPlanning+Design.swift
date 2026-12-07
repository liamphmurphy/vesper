import Foundation
import VesperClient

// Planning and design rich blocks, continued: palette, gauge and annotate. The Rust core parses
// them; shared formatting helpers (`PlanParse`) are in ChatRichBlocksPlanning.swift.

// MARK: - palette

/// An sRGB color, with what WCAG needs.
public typealias ChatPaletteRGB = RbPaletteRgb

extension RbPaletteRgb {
    public static let white = RbPaletteRgb(red: 1, green: 1, blue: 1)
    public static let black = RbPaletteRgb(red: 0, green: 0, blue: 0)

    /// "#RRGGBB", uppercase.
    public var hex: String {
        func byte(_ c: Double) -> Int { PlanParse.whole(min(1, max(0, c)) * 255) }
        return String(format: "#%02X%02X%02X", byte(red), byte(green), byte(blue))
    }

    /// WCAG 2.x relative luminance.
    public var relativeLuminance: Double {
        func linear(_ c: Double) -> Double {
            c <= 0.03928 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
    }

    /// The WCAG contrast ratio against another color, 1–21.
    public func contrast(with other: ChatPaletteRGB) -> Double {
        let a = relativeLuminance
        let b = other.relativeLuminance
        return (max(a, b) + 0.05) / (min(a, b) + 0.05)
    }
}

/// The WCAG 2.x level a contrast ratio reaches for text.
public enum ChatContrastLevel: Sendable, Equatable, Hashable {
    case aaa
    case aa
    case aaLarge
    case fail

    public init(ratio: Double) {
        switch ratio {
        case 7...: self = .aaa
        case 4.5...: self = .aa
        case 3...: self = .aaLarge
        default: self = .fail
        }
    }

    public var label: String {
        switch self {
        case .aaa: "AAA"
        case .aa: "AA"
        case .aaLarge: "AA Large"
        case .fail: "Fail"
        }
    }

    public var tone: String {
        switch self {
        case .aaa, .aa: "positive"
        case .aaLarge: "warning"
        case .fail: "negative"
        }
    }

    /// The ratio as the card shows it: one decimal, rounded down so "4.5" never labels a ratio
    /// that misses AA ("21", "4.5", "4.4").
    public static func formatRatio(_ ratio: Double) -> String {
        let floored = (ratio * 10).rounded(.down) / 10
        return floored == floored.rounded() ? String(PlanParse.whole(floored)) : String(format: "%.1f", floored)
    }
}

/// Light or dark appearance, for colors that have a dark variant.
public enum ChatPaletteMode: String, Sendable, Equatable, Hashable, CaseIterable {
    case light
    case dark

    public var label: String { self == .light ? "Light" : "Dark" }
}

public typealias ChatPaletteColor = RbPaletteColor

extension RbPaletteColor {
    /// The color in a mode: its dark hex in dark mode when it has one, else its light hex.
    public func rgb(_ mode: ChatPaletteMode) -> ChatPaletteRGB {
        mode == .dark ? (dark ?? light) : light
    }

    /// Its name, else its hex.
    public var displayName: String { name ?? light.hex }

    public func contrastWithWhite(_ mode: ChatPaletteMode) -> Double { rgb(mode).contrast(with: .white) }
    public func contrastWithBlack(_ mode: ChatPaletteMode) -> Double { rgb(mode).contrast(with: .black) }
}

/// A text-on-background combination to check, as indexes into `colors`.
public struct ChatPalettePair: Sendable, Equatable, Hashable {
    public var foreground: Int
    public var background: Int

    public init(foreground: Int, background: Int) {
        self.foreground = foreground
        self.background = background
    }
}

public struct ChatPaletteSpec: ChatRichBlockSpec {
    public var title: String?
    public var colors: [ChatPaletteColor]
    public var pairs: [ChatPalettePair]

    public init(title: String? = nil, colors: [ChatPaletteColor], pairs: [ChatPalettePair] = []) {
        self.title = title
        self.colors = colors
        self.pairs = pairs
    }

    public static func parse(_ code: String) -> Result<ChatPaletteSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbPalette(source: code) }) { rb in
            ChatPaletteSpec(
                title: rb.title,
                colors: rb.colors,
                pairs: rb.pairs.map { ChatPalettePair(foreground: Int($0.foreground), background: Int($0.background)) }
            )
        }
    }

    /// Whether any color has its own dark hex, so the fallback adds the dark columns.
    public var hasDarkVariants: Bool { colors.contains { $0.dark != nil } }

    public func contrast(_ pair: ChatPalettePair, mode: ChatPaletteMode) -> Double {
        colors[pair.foreground].rgb(mode).contrast(with: colors[pair.background].rgb(mode))
    }

    public var markdownFallback: String {
        func badge(_ ratio: Double) -> String {
            "\(ChatContrastLevel.formatRatio(ratio)) \(ChatContrastLevel(ratio: ratio).label)"
        }
        let showDark = hasDarkVariants
        var lines: [String] = []
        if let title { lines += ["**\(title)**", ""] }
        var header = "| Color | Role | Hex | vs white | vs black |"
        var rule = "| --- | --- | --- | --- | --- |"
        if showDark {
            header += " Dark hex | Dark vs white | Dark vs black |"
            rule += " --- | --- | --- |"
        }
        lines += [header, rule]
        for color in colors {
            var row = "| \(PlanParse.cell(color.displayName)) | \(PlanParse.cell(color.role ?? "")) | `\(color.light.hex)` | \(badge(color.contrastWithWhite(.light))) | \(badge(color.contrastWithBlack(.light))) |"
            if showDark {
                row += " `\(color.rgb(.dark).hex)` | \(badge(color.contrastWithWhite(.dark))) | \(badge(color.contrastWithBlack(.dark))) |"
            }
            lines.append(row)
        }
        if !pairs.isEmpty {
            lines += ["", "**Pairs**", ""]
            for pair in pairs {
                var line = "- \(colors[pair.foreground].displayName) on \(colors[pair.background].displayName): \(badge(contrast(pair, mode: .light)))"
                if showDark { line += " (dark: \(badge(contrast(pair, mode: .dark))))" }
                lines.append(line)
            }
        }
        return lines.joined(separator: "\n")
    }
}

// MARK: - gauge

public typealias ChatGaugeFormat = RbGaugeFormat
public typealias ChatGaugeItem = RbGaugeItem

extension RbGaugeItem {

    /// How far it has come toward the target, 0–1. Higher-is-better runs from `start` (0 by
    /// default) up to the target; lower-is-better runs from `start` down to it, and without a start
    /// above the target the best it can say is target ÷ value.
    public var fraction: Double {
        let raw: Double
        if lowerIsBetter {
            if let start, start > target {
                raw = (start - value) / (start - target)
            } else if value <= target {
                raw = 1
            } else {
                raw = value > 0 ? target / value : 0
            }
        } else {
            let from = start ?? 0
            let span = target - from
            raw = span > 0 ? (value - from) / span : (value >= target ? 1 : 0)
        }
        return raw.isFinite ? min(1, max(0, raw)) : 0
    }

    /// Whether the target is reached.
    public var met: Bool { lowerIsBetter ? value <= target : value >= target }

    /// "77% complete".
    public var percentText: String { "\(PlanParse.whole((fraction * 100).rounded(.down)))% complete" }

    /// A value in the item's format and unit.
    public func formatted(_ amount: Double) -> String {
        switch format {
        case .currency:
            let formatter = NumberFormatter()
            formatter.locale = Locale(identifier: "en_US")
            formatter.numberStyle = .currency
            formatter.currencyCode = currencyCode
            let whole = value.rounded() == value && target.rounded() == target && (start.map { $0.rounded() == $0 } ?? true)
            if whole {
                formatter.minimumFractionDigits = 0
                formatter.maximumFractionDigits = 0
            }
            return formatter.string(from: NSNumber(value: amount)) ?? "\(PlanParse.grouped(amount)) \(currencyCode)"
        case .percent:
            return "\(PlanParse.grouped(amount))%"
        case .number:
            let number = PlanParse.grouped(amount)
            guard let unit else { return number }
            return unit == "%" ? "\(number)%" : "\(number) \(unit)"
        }
    }

    /// The ISO code a currency item uses: its unit when that looks like one, else USD.
    public var currencyCode: String {
        guard let unit, unit.count == 3, unit.allSatisfy(\.isLetter) else { return "USD" }
        return unit.uppercased()
    }

    /// "$18,500 / $24,000" going up, "18.5% → 15%" going down.
    public var progressText: String {
        lowerIsBetter ? "\(formatted(value)) → \(formatted(target))" : "\(formatted(value)) / \(formatted(target))"
    }
}

public typealias ChatGaugeSpec = RbGauge

extension RbGauge: ChatRichBlockSpec {
    public static func parse(_ code: String) -> Result<ChatGaugeSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbGauge(source: code) }
    }

    public var markdownFallback: String {
        var lines: [String] = []
        if let title { lines += ["**\(title)**", ""] }
        for item in items {
            var line = "- \(item.met ? "✓ " : "")**\(item.label)**: \(item.progressText) (\(item.percentText))"
            if let note = item.note { line += " — \(note)" }
            lines.append(line)
        }
        return lines.joined(separator: "\n")
    }
}

// MARK: - annotate

public typealias ChatAnnotateMark = RbAnnotateMark

extension RbAnnotateMark {
    /// Clamps `x`/`y` to `0...1` and clips a box's `w`/`h` to the image.
    func clamped() -> RbAnnotateMark {
        let cx = min(1, max(0, x))
        let cy = min(1, max(0, y))
        let cw: Double?
        let ch: Double?
        if let w, let h, w > 0, h > 0 {
            cw = min(w, 1 - cx)
            ch = min(h, 1 - cy)
        } else {
            cw = nil
            ch = nil
        }
        return RbAnnotateMark(x: cx, y: cy, w: cw, h: ch, label: label, note: note)
    }

    /// Whether it's drawn as a box rather than a pin.
    public var isBox: Bool { (w ?? 0) > 0 && (h ?? 0) > 0 }

    /// What the pin or box tag says: its label, else its 1-based number.
    public func tag(at index: Int) -> String { label ?? "\(index + 1)" }
}

public typealias ChatAnnotateSpec = RbAnnotate

extension RbAnnotate: ChatRichBlockSpec {
    public static func parse(_ code: String) -> Result<ChatAnnotateSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbAnnotate(source: code) }) { rb in
            // Rust passes coordinates as written; clamp each mark to the image here.
            RbAnnotate(title: rb.title, image: rb.image, marks: rb.marks.map { $0.clamped() })
        }
    }

    /// Where the image loads from; nil when the id isn't one the app can resolve.
    public var imageRef: ChatImageRef? { ChatImageRef.resolve(image) }

    public var markdownFallback: String {
        var lines: [String] = []
        if let title { lines += ["**\(title)**", ""] }
        lines += ["Image: `\(image)`", ""]
        for (i, mark) in marks.enumerated() {
            let position = "at \(PlanParse.whole(mark.x * 100))%, \(PlanParse.whole(mark.y * 100))%"
            let tag = mark.label.map { "**\($0)** " } ?? ""
            lines.append("\(i + 1). \(tag)\(mark.note) _(\(position))_")
        }
        return lines.joined(separator: "\n")
    }
}
