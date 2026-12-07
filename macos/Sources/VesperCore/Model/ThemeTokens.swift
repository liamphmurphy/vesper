import Foundation
import VesperClient

/// A colour as the page wrote it, "#RRGGBB" or "#RRGGBBAA", in 0…1 components.
/// Backed by the Rust core (`shell/nav/theme_tokens.rs`).
public struct RGBA: Sendable, Equatable {
    public var red: Double, green: Double, blue: Double, alpha: Double

    public init(red: Double, green: Double, blue: Double, alpha: Double = 1) {
        self.red = red; self.green = green; self.blue = blue; self.alpha = alpha
    }

    public init?(hex: String) {
        guard let parsed = shNavParseHexRgba(hex: hex) else { return nil }
        self.red = parsed.red
        self.green = parsed.green
        self.blue = parsed.blue
        self.alpha = parsed.alpha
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
            let m = shNavTextStyleMetrics(style: rawValue)
            return (m.size, Int(m.weight), m.lineHeight)
        }

        public var isMonospaced: Bool { self == .mono }
    }

    /// The point size of a style at the current interface text size (a CSS px is a point on macOS).
    public func pointSize(_ style: TextStyle) -> Double { style.metrics.size * typeScale }

    /// Extra space between lines, in points, for a style's CSS line-height at the interface text size.
    public func lineSpacing(_ style: TextStyle) -> Double {
        shNavTextLineSpacing(style: style.rawValue, scale: typeScale)
    }

    /// The point size of a style at the current content text size (independent of interface zoom).
    public func contentPointSize(_ style: TextStyle) -> Double { style.metrics.size * contentScale }

    /// Extra space between lines, in points, for a style's CSS line-height at the content text size.
    public func contentLineSpacing(_ style: TextStyle) -> Double {
        shNavTextLineSpacing(style: style.rawValue, scale: contentScale)
    }
}
