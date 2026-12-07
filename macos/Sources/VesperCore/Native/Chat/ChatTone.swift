import Foundation
import VesperClient

/// A tone a chat card colors something with ("positive", "warning"…), from a block's `tone` field
/// or a card's own status.
public enum ChatTone: Sendable, Equatable {
    case positive, warning, negative, accent, neutral

    public init(_ name: String?) {
        switch ccChatToneParse(name: name) {
        case .positive: self = .positive
        case .warning: self = .warning
        case .negative: self = .negative
        case .accent: self = .accent
        case .neutral: self = .neutral
        }
    }

    private var rustTone: CcChatTone {
        switch self {
        case .positive: .positive
        case .warning: .warning
        case .negative: .negative
        case .accent: .accent
        case .neutral: .neutral
        }
    }

    /// The palette token the tone fills bars, dots and meters with.
    public var token: String {
        ccChatToneToken(tone: rustTone)
    }

    /// The tone as small text on a chat card, and on a pill tinted with it: its fill where that
    /// already reads at 4.5:1, otherwise mixed toward black (or white on a dark card) until it does.
    /// Status fills are tuned for bars, not text: Dusk light's amber is 2.5:1 on white.
    /// Nil when the theme hasn't sent the tone's token.
    public func textHex(in theme: ThemeTokens) -> String? {
        ccChatToneTextHex(tone: rustTone, isDark: theme.mode == .dark, themeColors: theme.colors)
    }

    /// The strongest tint a card puts behind tone text (`color.opacity(0.2)` in dark mode).
    static let pillTint = 0.2

    static func readable(_ fill: String, on ground: String) -> String {
        ccChatToneReadable(fill: fill, ground: ground)
    }
}
