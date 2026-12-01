import Foundation

// Planning and design rich blocks, continued: palette, gauge and annotate. Shared helpers
// (`PlanParse`) are in ChatRichBlocksPlanning.swift.

// MARK: - palette

/// An sRGB color from a hex string, with what WCAG needs.
public struct ChatPaletteRGB: Sendable, Equatable, Hashable {
    /// Components 0–1.
    public var red: Double
    public var green: Double
    public var blue: Double

    public init(red: Double, green: Double, blue: Double) {
        self.red = red
        self.green = green
        self.blue = blue
    }

    /// "#RGB" or "#RRGGBB", any case, "#" optional; nil for anything else.
    public init?(hex raw: String) {
        var digits = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if digits.hasPrefix("#") { digits.removeFirst() }
        guard digits.count == 3 || digits.count == 6, digits.allSatisfy(\.isHexDigit) else { return nil }
        if digits.count == 3 { digits = digits.map { "\($0)\($0)" }.joined() }
        guard let value = UInt32(digits, radix: 16) else { return nil }
        self.init(
            red: Double((value >> 16) & 0xFF) / 255,
            green: Double((value >> 8) & 0xFF) / 255,
            blue: Double(value & 0xFF) / 255
        )
    }

    public static let white = ChatPaletteRGB(red: 1, green: 1, blue: 1)
    public static let black = ChatPaletteRGB(red: 0, green: 0, blue: 0)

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

public struct ChatPaletteColor: Sendable, Equatable, Hashable {
    public var name: String?
    public var role: String?
    public var light: ChatPaletteRGB
    public var dark: ChatPaletteRGB?

    public init(name: String? = nil, role: String? = nil, light: ChatPaletteRGB, dark: ChatPaletteRGB? = nil) {
        self.name = name
        self.role = role
        self.light = light
        self.dark = dark
    }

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
        ChatRichBlockJSON.object(code, kind: .palette).flatMap { obj in
            guard let raw = PlanParse.array(obj, "colors"), !raw.isEmpty else {
                return .failure(ChatVisualizationError("A palette block needs a colors list."))
            }
            let colors = raw.compactMap { entry -> ChatPaletteColor? in
                if let hex = entry.trimmedString {
                    return ChatPaletteRGB(hex: hex).map { ChatPaletteColor(light: $0) }
                }
                guard let color = entry.objectVal,
                      let light = ChatRichBlockJSON.string(color, "hex", "light", "color").flatMap(ChatPaletteRGB.init(hex:))
                else { return nil }
                return ChatPaletteColor(
                    name: ChatRichBlockJSON.string(color, "name"),
                    role: ChatRichBlockJSON.string(color, "role"),
                    light: light,
                    dark: ChatRichBlockJSON.string(color, "dark", "darkHex").flatMap(ChatPaletteRGB.init(hex:))
                )
            }
            guard !colors.isEmpty else {
                return .failure(ChatVisualizationError("None of the palette's colors has a valid hex (#RGB or #RRGGBB)."))
            }
            var spec = ChatPaletteSpec(title: PlanParse.title(obj), colors: colors)
            spec.pairs = (PlanParse.array(obj, "pairs") ?? []).compactMap { entry -> ChatPalettePair? in
                let names: [String]
                if let arr = entry.arrayVal {
                    names = arr.compactMap(\.trimmedString)
                } else if let pair = entry.objectVal,
                          let fg = ChatRichBlockJSON.string(pair, "fg", "foreground", "text"),
                          let bg = ChatRichBlockJSON.string(pair, "bg", "background") {
                    names = [fg, bg]
                } else {
                    return nil
                }
                guard names.count >= 2,
                      let fg = spec.colorIndex(named: names[0]),
                      let bg = spec.colorIndex(named: names[1])
                else { return nil }
                return ChatPalettePair(foreground: fg, background: bg)
            }
            return .success(spec)
        }
    }

    /// A color by name (any case), or by hex for a pair that names one directly.
    public func colorIndex(named name: String) -> Int? {
        let key = name.trimmingCharacters(in: .whitespaces).lowercased()
        if let i = colors.firstIndex(where: { $0.name?.lowercased() == key }) { return i }
        guard let rgb = ChatPaletteRGB(hex: name) else { return nil }
        return colors.firstIndex { $0.light == rgb }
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

public enum ChatGaugeFormat: String, Sendable, Equatable, Hashable {
    case number
    case percent
    case currency
}

public struct ChatGaugeItem: Sendable, Equatable, Hashable {
    public var label: String
    public var value: Double
    public var target: Double
    public var start: Double?
    public var lowerIsBetter: Bool
    public var unit: String?
    public var format: ChatGaugeFormat
    public var note: String?

    public init(
        label: String,
        value: Double,
        target: Double,
        start: Double? = nil,
        lowerIsBetter: Bool = false,
        unit: String? = nil,
        format: ChatGaugeFormat = .number,
        note: String? = nil
    ) {
        self.label = label
        self.value = value
        self.target = target
        self.start = start
        self.lowerIsBetter = lowerIsBetter
        self.unit = unit
        self.format = format
        self.note = note
    }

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

public struct ChatGaugeSpec: ChatRichBlockSpec {
    public var title: String?
    public var items: [ChatGaugeItem]

    public init(title: String? = nil, items: [ChatGaugeItem]) {
        self.title = title
        self.items = items
    }

    public static func parse(_ code: String) -> Result<ChatGaugeSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .gauge).flatMap { obj in
            let raw = ChatRichBlockJSON.objects(obj, "items")
            guard !raw.isEmpty else {
                return .failure(ChatVisualizationError("A gauge block needs an items list."))
            }
            let items = raw.compactMap { entry -> ChatGaugeItem? in
                guard let label = ChatRichBlockJSON.string(entry, "label", "name"),
                      let value = ChatRichBlockJSON.number(entry, "value", "current"),
                      let target = ChatRichBlockJSON.number(entry, "target", "goal")
                else { return nil }
                let start = ChatRichBlockJSON.number(entry, "start", "baseline")
                let format = ChatRichBlockJSON.string(entry, "format").flatMap { ChatGaugeFormat(rawValue: $0.lowercased()) }
                return ChatGaugeItem(
                    label: label,
                    value: value,
                    target: target,
                    start: start,
                    // A start above the target means the goal is to come down, even unstated.
                    lowerIsBetter: ChatRichBlockJSON.bool(entry, "lowerIsBetter") ?? (start.map { $0 > target } ?? false),
                    unit: ChatRichBlockJSON.string(entry, "unit"),
                    format: format ?? .number,
                    note: ChatRichBlockJSON.string(entry, "note")
                )
            }
            guard !items.isEmpty else {
                return .failure(ChatVisualizationError("Each gauge item needs a label, a value and a target."))
            }
            return .success(ChatGaugeSpec(title: PlanParse.title(obj), items: items))
        }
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

public struct ChatAnnotateMark: Sendable, Equatable, Hashable {
    /// Fractions of the image's width and height from the top left, clamped to 0–1.
    public var x: Double
    public var y: Double
    /// A box's size as fractions, clipped to the image; nil for a pin.
    public var w: Double?
    public var h: Double?
    public var label: String?
    public var note: String

    public init(x: Double, y: Double, w: Double? = nil, h: Double? = nil, label: String? = nil, note: String) {
        let cx = min(1, max(0, x))
        let cy = min(1, max(0, y))
        self.x = cx
        self.y = cy
        if let w, let h, w > 0, h > 0 {
            self.w = min(w, 1 - cx)
            self.h = min(h, 1 - cy)
        } else {
            self.w = nil
            self.h = nil
        }
        self.label = label
        self.note = note
    }

    /// Whether it's drawn as a box rather than a pin.
    public var isBox: Bool { (w ?? 0) > 0 && (h ?? 0) > 0 }

    /// What the pin or box tag says: its label, else its 1-based number.
    public func tag(at index: Int) -> String { label ?? "\(index + 1)" }
}

public struct ChatAnnotateSpec: ChatRichBlockSpec {
    public var title: String?
    /// The Library item or attachment id as written.
    public var image: String
    public var marks: [ChatAnnotateMark]

    public init(title: String? = nil, image: String, marks: [ChatAnnotateMark]) {
        self.title = title
        self.image = image
        self.marks = marks
    }

    public static func parse(_ code: String) -> Result<ChatAnnotateSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .annotate).flatMap { obj in
            guard let image = ChatRichBlockJSON.string(obj, "image", "imageId", "src") else {
                return .failure(ChatVisualizationError("An annotate block needs an image (a Library item or attachment id)."))
            }
            let raw = ChatRichBlockJSON.objects(obj, "marks")
            guard !raw.isEmpty else {
                return .failure(ChatVisualizationError("An annotate block needs a marks list."))
            }
            let marks = raw.compactMap { entry -> ChatAnnotateMark? in
                guard let x = ChatRichBlockJSON.number(entry, "x"),
                      let y = ChatRichBlockJSON.number(entry, "y"),
                      let note = ChatRichBlockJSON.string(entry, "note", "text")
                else { return nil }
                return ChatAnnotateMark(
                    x: x,
                    y: y,
                    w: ChatRichBlockJSON.number(entry, "w", "width"),
                    h: ChatRichBlockJSON.number(entry, "h", "height"),
                    label: ChatRichBlockJSON.string(entry, "label"),
                    note: note
                )
            }
            guard !marks.isEmpty else {
                return .failure(ChatVisualizationError("Each mark needs x, y and a note."))
            }
            return .success(ChatAnnotateSpec(title: PlanParse.title(obj), image: image, marks: marks))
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
