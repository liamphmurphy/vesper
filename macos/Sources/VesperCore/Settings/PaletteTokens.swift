import Foundation
import VesperClient

extension AppearanceChatAvatarSize {
    public var points: Double {
        shSetChatAvatarMetrics(size: rawValue).points
    }
    public var gutterSpacing: Double {
        shSetChatAvatarMetrics(size: rawValue).gutterSpacing
    }
    public var bodyLeadingInset: Double {
        shSetChatAvatarMetrics(size: rawValue).bodyLeadingInset
    }
    public func resolved(docked: Bool) -> AppearanceChatAvatarSize {
        AppearanceChatAvatarSize(rawValue: shSetChatAvatarResolved(size: rawValue, docked: docked)) ?? self
    }
}

extension AppearanceTextSize {
    public var scale: Double {
        shSetTextSizeScale(size: rawValue)
    }
}

extension CustomPaletteOverrides {
    var ffiValue: ShSetCustomPaletteOverrides {
        ShSetCustomPaletteOverrides(base: base, dark: dark, light: light)
    }
    init(ffi: ShSetCustomPaletteOverrides) {
        self.init(base: ffi.base, dark: ffi.dark, light: ffi.light)
    }
}

/// Persisted appearance settings: stored as `la-theme` + `la-appearance`.
public struct AppearancePreference: Codable, Sendable, Equatable {
    public var mode: AppearanceMode
    public var palette: String
    public var textSize: AppearanceTextSize
    /// Independent scale factor for page/document content (Knowledge, Docs, Markdown, Chat), 0.80–1.75.
    public var contentTextScale: Double
    /// Size of persona profile pictures in chat transcripts (`small` 24pt, `medium` 36pt, `large` 48pt).
    public var chatAvatarSize: AppearanceChatAvatarSize
    public var custom: CustomPaletteOverrides

    public init(
        mode: AppearanceMode = .system,
        palette: String = "macos",
        textSize: AppearanceTextSize = .default,
        contentTextScale: Double = 1.0,
        chatAvatarSize: AppearanceChatAvatarSize = .medium,
        custom: CustomPaletteOverrides = CustomPaletteOverrides()
    ) {
        self.mode = mode
        self.palette = palette
        self.textSize = textSize
        self.contentTextScale = shSetClampContentTextScale(value: contentTextScale)
        self.chatAvatarSize = chatAvatarSize
        self.custom = custom
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        mode = try c.decodeIfPresent(AppearanceMode.self, forKey: .mode) ?? .system
        palette = try c.decodeIfPresent(String.self, forKey: .palette) ?? "macos"
        textSize = try c.decodeIfPresent(AppearanceTextSize.self, forKey: .textSize) ?? .default
        contentTextScale = shSetClampContentTextScale(value: try c.decodeIfPresent(Double.self, forKey: .contentTextScale) ?? 1.0)
        chatAvatarSize = try c.decodeIfPresent(AppearanceChatAvatarSize.self, forKey: .chatAvatarSize) ?? .medium
        custom = try c.decodeIfPresent(CustomPaletteOverrides.self, forKey: .custom) ?? CustomPaletteOverrides()
    }

    var ffiValue: ShSetAppearancePreference {
        ShSetAppearancePreference(
            mode: mode.rawValue,
            palette: palette,
            textSize: textSize.rawValue,
            contentTextScale: contentTextScale,
            chatAvatarSize: chatAvatarSize.rawValue,
            custom: custom.ffiValue
        )
    }

    init(ffi: ShSetAppearancePreference) {
        self.mode = AppearanceMode(rawValue: ffi.mode) ?? .system
        self.palette = ffi.palette
        self.textSize = AppearanceTextSize(rawValue: ffi.textSize) ?? .default
        self.contentTextScale = shSetClampContentTextScale(value: ffi.contentTextScale)
        self.chatAvatarSize = AppearanceChatAvatarSize(rawValue: ffi.chatAvatarSize) ?? .medium
        self.custom = CustomPaletteOverrides(ffi: ffi.custom)
    }

    public enum ImportError: Error, LocalizedError, Equatable {
        case tooLarge
        case invalidFormat

        public var errorDescription: String? {
            switch self {
            case .tooLarge: return "Use a palette JSON file smaller than 40 KB."
            case .invalidFormat: return "This file is not a Vesper palette."
            }
        }
    }

    /// Normalizes a partial/untrusted dictionary (for `NativeSettings.normalize`).
    public static func normalize(_ raw: Any?, base: AppearancePreference = AppearancePreference()) -> AppearancePreference {
        guard let raw, JSONSerialization.isValidJSONObject(raw),
              let data = try? JSONSerialization.data(withJSONObject: raw),
              let json = String(data: data, encoding: .utf8)
        else { return base }
        return AppearancePreference(ffi: shSetNormalizeAppearanceJson(rawJson: json, base: base.ffiValue))
    }
}

public typealias PalettePreset = ShSetPalettePreset

extension ShSetPalettePreset: Identifiable {}

extension ShSetContrastWarning: Identifiable {
    public var id: String { name }
}

/// Swift adapter backed by `rust/vesper-client/src/shell/settings/palette_tokens.rs`.
public enum PaletteTokens {
    public static let presets: [PalettePreset] = shSetPalettePresets()

    /// Every token (`bg`, `accent`, `state-done`, …) of a palette as `#RRGGBB[AA]` strings, the
    /// table the desktop paints from.
    public static func resolved(_ preference: AppearancePreference, dark: Bool) -> [String: String] {
        shSetPaletteResolvedRawTokens(preference: preference.ffiValue, mode: dark ? "dark" : "light", systemAccent: nil)
    }
}
