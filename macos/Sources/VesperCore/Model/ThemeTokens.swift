import Foundation

/// A colour as the page wrote it, "#RRGGBB" or "#RRGGBBAA", in 0…1 components.
public struct RGBA: Sendable, Equatable {
    public var red: Double, green: Double, blue: Double, alpha: Double

    public init(red: Double, green: Double, blue: Double, alpha: Double = 1) {
        self.red = red; self.green = green; self.blue = blue; self.alpha = alpha
    }

    public init?(hex: String) {
        guard hex.hasPrefix("#"), hex.count == 7 || hex.count == 9,
              let value = UInt64(hex.dropFirst(), radix: 16) else { return nil }
        let hasAlpha = hex.count == 9
        let rgb = hasAlpha ? value >> 8 : value
        red = Double((rgb >> 16) & 0xff) / 255
        green = Double((rgb >> 8) & 0xff) / 255
        blue = Double(rgb & 0xff) / 255
        alpha = hasAlpha ? Double(value & 0xff) / 255 : 1
    }
}

/// The page's resolved palette and text size (its `appearance` message), so native screens draw
/// with exactly the colours and type the web screens do and follow Settings live.
public struct ThemeTokens: Sendable, Equatable {
    public var mode: ColorMode
    /// CSS variable names without "--" ("text", "accent", "state-done"…) to "#RRGGBB(AA)".
    public var colors: [String: String]
    /// Settings → Interface text size: `AppearanceTextSize` raw value (e.g. "small", "default", "large", "larger", "xlarge"…).
    public var textSize: String?
    /// Settings → Content text size: independent scale factor for page/document prose (0.80–1.75).
    public var contentTextScale: Double
    /// Settings → Chat avatar size: persona profile picture size in chat transcripts.
    public var chatAvatarSize: AppearanceChatAvatarSize

    public init(
        mode: ColorMode,
        colors: [String: String] = [:],
        textSize: String? = nil,
        contentTextScale: Double = 1.0,
        chatAvatarSize: AppearanceChatAvatarSize = .medium
    ) {
        self.mode = mode
        self.colors = colors
        self.textSize = textSize
        self.contentTextScale = AppearancePreference.clampContentTextScale(contentTextScale)
        self.chatAvatarSize = chatAvatarSize
    }

    public var typeScale: Double {
        AppearanceTextSize(rawValue: textSize ?? "default")?.scale ?? 1
    }

    /// Independent scale factor for page/document content (Knowledge, Docs, Markdown, Chat).
    public var contentScale: Double {
        AppearancePreference.clampContentTextScale(contentTextScale)
    }

    /// A named colour, nil when the page hasn't sent it (or sent something that isn't a hex colour).
    public func color(_ name: String) -> RGBA? {
        colors[name].flatMap(RGBA.init(hex:))
    }

    /// globals.css's type tokens (`--text-display` … `--text-mono`).
    public enum TextStyle: String, Sendable, CaseIterable {
        case display, title, heading, body, reading, chat, small, micro, mono

        /// Size in px at type scale 1, CSS weight, and line-height multiple.
        public var metrics: (size: Double, weight: Int, lineHeight: Double) {
            switch self {
            case .display: (26, 600, 1.2)
            case .title: (19, 600, 1.3)
            case .heading: (14, 600, 1.45)
            case .body: (13, 400, 1.45)
            case .reading: (14, 400, 1.65)
            case .chat: (15, 400, 1.6)
            case .small: (12, 400, 1.45)
            case .micro: (10, 600, 1.2)
            case .mono: (12, 400, 1.45)
            }
        }

        public var isMonospaced: Bool { self == .mono }
    }

    /// The point size of a style at the current interface text size (a CSS px is a point on macOS).
    public func pointSize(_ style: TextStyle) -> Double { style.metrics.size * typeScale }

    /// Extra space between lines, in points, for a style's CSS line-height at the interface text size.
    public func lineSpacing(_ style: TextStyle) -> Double {
        let size = pointSize(style)
        return max(0, size * style.metrics.lineHeight - size * 1.2)
    }

    /// The point size of a style at the current content text size (independent of interface zoom).
    public func contentPointSize(_ style: TextStyle) -> Double { style.metrics.size * contentScale }

    /// Extra space between lines, in points, for a style's CSS line-height at the content text size.
    public func contentLineSpacing(_ style: TextStyle) -> Double {
        let size = contentPointSize(style)
        return max(0, size * style.metrics.lineHeight - size * 1.2)
    }
}
