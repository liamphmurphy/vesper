import Foundation

/// A tone a chat card colors something with ("positive", "warning"…), from a block's `tone` field
/// or a card's own status.
public enum ChatTone: Sendable, Equatable {
    case positive, warning, negative, accent, neutral

    public init(_ name: String?) {
        switch name?.lowercased() {
        case "positive", "success", "done", "ok", "green": self = .positive
        case "warning", "progress", "amber", "yellow", "caution": self = .warning
        case "negative", "danger", "error", "blocked", "failed", "red": self = .negative
        case "accent", "info", "blue": self = .accent
        default: self = .neutral
        }
    }

    /// The palette token the tone fills bars, dots and meters with.
    public var token: String {
        switch self {
        case .positive: "state-done"
        case .warning: "state-progress"
        case .negative: "pill-blocked-fg"
        case .accent: "accent"
        case .neutral: "text-secondary"
        }
    }

    /// The tone as small text on a chat card, and on a pill tinted with it: its fill where that
    /// already reads at 4.5:1, otherwise mixed toward black (or white on a dark card) until it does.
    /// Status fills are tuned for bars, not text: Dusk light's amber is 2.5:1 on white.
    /// Nil when the theme hasn't sent the tone's token.
    public func textHex(in theme: ThemeTokens) -> String? {
        guard let fill = theme.colors[token], PaletteTokens.isHex(fill) else { return nil }
        let ground = [theme.colors["surface-sunken"], theme.colors["surface"]]
            .compactMap { $0 }
            .first(where: PaletteTokens.isHex) ?? (theme.mode == .dark ? "#000000" : "#ffffff")
        return Self.readable(String(fill.prefix(7)), on: String(ground.prefix(7)))
    }

    /// The strongest tint a card puts behind tone text (`color.opacity(0.2)` in dark mode).
    static let pillTint = 0.2

    static func readable(_ fill: String, on ground: String) -> String {
        let target = PaletteTokens.contrast("#ffffff", ground) > PaletteTokens.contrast("#000000", ground) ? "#ffffff" : "#000000"
        for step in 0...100 {
            let candidate = PaletteTokens.mix(fill, target, weight: Double(step) / 100)
            let pill = PaletteTokens.mix(ground, candidate, weight: pillTint)
            if [ground, pill].allSatisfy({ PaletteTokens.contrast(candidate, $0) >= 4.5 }) {
                return candidate
            }
        }
        return target
    }
}
