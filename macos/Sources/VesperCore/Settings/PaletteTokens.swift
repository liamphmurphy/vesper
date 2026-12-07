import Foundation
import VesperClient

public enum AppearanceMode: String, Codable, Sendable, CaseIterable, Equatable {
    case system, dark, light
}

public enum AppearanceChatAvatarSize: String, Codable, Sendable, CaseIterable, Equatable {
    case small, medium, large

    /// Avatar diameter in points.
    public var points: Double {
        shSetChatAvatarMetrics(size: rawValue).points
    }

    /// Horizontal gap between the avatar and the message column.
    public var gutterSpacing: Double {
        shSetChatAvatarMetrics(size: rawValue).gutterSpacing
    }

    /// Leading inset for content aligned with the message column (avatar + gutter spacing).
    public var bodyLeadingInset: Double {
        shSetChatAvatarMetrics(size: rawValue).bodyLeadingInset
    }

    /// Clamps to `.medium` in narrow docked side-chat panels so the gutter doesn't crowd prose.
    public func resolved(docked: Bool) -> AppearanceChatAvatarSize {
        AppearanceChatAvatarSize(rawValue: shSetChatAvatarResolved(size: rawValue, docked: docked)) ?? self
    }
}

public enum AppearanceTextSize: String, Codable, Sendable, CaseIterable, Equatable {
    case xsmall, small, `default`, large, larger, xlarge, xxlarge, xxxlarge

    /// Type scale factor applied across native views (`ThemeTokens.typeScale`).
    public var scale: Double {
        shSetTextSizeScale(size: rawValue)
    }

    /// Percentage label for settings and tooltips (e.g. "100%", "125%").
    public var percentLabel: String {
        shSetTextSizePercentLabel(size: rawValue)
    }

    public var canStepIn: Bool { self != Self.allCases.last }
    public var canStepOut: Bool { self != Self.allCases.first }

    /// Next larger step, clamped at the maximum.
    public func steppedIn() -> AppearanceTextSize {
        AppearanceTextSize(rawValue: shSetTextSizeStepIn(size: rawValue)) ?? self
    }

    /// Next smaller step, clamped at the minimum.
    public func steppedOut() -> AppearanceTextSize {
        AppearanceTextSize(rawValue: shSetTextSizeStepOut(size: rawValue)) ?? self
    }
}

public struct CustomPaletteOverrides: Codable, Sendable, Equatable {
    public var base: String
    public var dark: [String: String]
    public var light: [String: String]

    public init(base: String = "neutral", dark: [String: String] = [:], light: [String: String] = [:]) {
        self.base = base
        self.dark = dark
        self.light = light
    }

    var ffiValue: ShSetCustomPaletteOverrides {
        ShSetCustomPaletteOverrides(base: base, dark: dark, light: light)
    }

    init(ffi: ShSetCustomPaletteOverrides) {
        self.base = ffi.base
        self.dark = ffi.dark
        self.light = ffi.light
    }
}

/// Persisted appearance settings: mirrors `la-theme` + `la-appearance` in `web/components/shell/theme.tsx`.
public struct AppearancePreference: Codable, Sendable, Equatable {
    public static let contentTextScaleRange: ClosedRange<Double> = 0.80...1.75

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
        self.contentTextScale = Self.clampContentTextScale(contentTextScale)
        self.chatAvatarSize = chatAvatarSize
        self.custom = custom
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        mode = try c.decodeIfPresent(AppearanceMode.self, forKey: .mode) ?? .system
        palette = try c.decodeIfPresent(String.self, forKey: .palette) ?? "macos"
        textSize = try c.decodeIfPresent(AppearanceTextSize.self, forKey: .textSize) ?? .default
        contentTextScale = Self.clampContentTextScale(try c.decodeIfPresent(Double.self, forKey: .contentTextScale) ?? 1.0)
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
        self.contentTextScale = Self.clampContentTextScale(ffi.contentTextScale)
        self.chatAvatarSize = AppearanceChatAvatarSize(rawValue: ffi.chatAvatarSize) ?? .medium
        self.custom = CustomPaletteOverrides(ffi: ffi.custom)
    }

    public static func clampContentTextScale(_ value: Double) -> Double {
        shSetClampContentTextScale(value: value)
    }

    /// Percentage label for `contentTextScale` (e.g. "100%", "125%").
    public var contentTextPercentLabel: String {
        shSetContentTextPercentLabel(value: contentTextScale)
    }

    public static let macOSDefault = AppearancePreference()

    /// The resolved color mode for a given system color scheme.
    public func effectiveColorMode(system: ColorMode) -> ColorMode {
        let resolved = shSetEffectiveColorMode(mode: mode.rawValue, systemMode: system == .dark ? "dark" : "light")
        return resolved == "dark" ? .dark : .light
    }

    /// Serializes the `la-appearance` localStorage JSON payload consumed by `web/lib/palettes.ts`.
    public func webAppearanceJSON() -> String {
        shSetWebAppearanceJson(pref: ffiValue)
    }

    /// Exports palette settings (`{ version: 1, palette, custom }`) matching `appearance-section.tsx`.
    public func exportPaletteJSON() throws -> Data {
        Data(shSetExportPaletteJson(pref: ffiValue).utf8)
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

    /// Parses an imported `vesper-palette.json` file with the 40 KB cap, preserving `mode`
    /// and `textSize` from `preserving`.
    public static func importPaletteJSON(_ data: Data, preserving current: AppearancePreference) throws -> AppearancePreference {
        switch shSetImportPaletteJson(rawBytes: data, preserving: current.ffiValue) {
        case .ok(let preference):
            return AppearancePreference(ffi: preference)
        case .tooLarge:
            throw ImportError.tooLarge
        case .invalidFormat:
            throw ImportError.invalidFormat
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

public struct PalettePreset: Sendable, Equatable, Identifiable {
    public let id: String
    public let name: String
    public let description: String
    public let source: String?
    public let dark: [String: String]
    public let light: [String: String]

    init(ffi: ShSetPalettePreset) {
        self.id = ffi.id
        self.name = ffi.name
        self.description = ffi.description
        self.source = ffi.source
        self.dark = ffi.dark
        self.light = ffi.light
    }
}

public struct ContrastWarning: Sendable, Equatable, Identifiable {
    public let id: String
    public let name: String
    public let ratio: Double

    public init(name: String, ratio: Double) {
        self.id = name
        self.name = name
        self.ratio = ratio
    }
}

/// Swift adapter backed by `rust/vesper-client/src/shell/settings/palette_tokens.rs`.
public enum PaletteTokens {
    /// Ordered entries from `DUSK.dark` (`web/lib/palette-defaults.ts`).
    public static let duskDarkEntries: [(String, String)] = shSetPaletteDuskDarkEntries().map { ($0.key, $0.value) }

    public static let duskDark: [String: String] = Dictionary(uniqueKeysWithValues: duskDarkEntries)

    public static let duskLight: [String: String] = shSetPaletteDuskLight()

    /// Ordered color token keys editable/exportable as `#RRGGBB(AA)` colors (`COLOR_KEYS`).
    public static let colorKeys: [String] = shSetPaletteColorKeys()

    public static let editorGroups: [(label: String, keys: [String])] = shSetPaletteEditorGroups().map { ($0.label, $0.keys) }

    public static let advancedColorKeys: [String] = shSetPaletteAdvancedColorKeys()

    public static func tokenTitle(_ key: String) -> String {
        shSetPaletteTokenTitle(key: key)
    }

    public static func isHex(_ value: String) -> Bool {
        shSetPaletteIsHex(value: value)
    }

    public static func isOpaqueHex(_ value: String) -> Bool {
        shSetPaletteIsOpaqueHex(value: value)
    }

    public static func colorTokens(_ tokens: [String: String]) -> [String: String] {
        shSetPaletteColorTokens(tokens: tokens)
    }

    public static func mix(_ a: String, _ b: String, weight: Double) -> String {
        shSetPaletteMix(a: a, b: b, weight: weight)
    }

    public static func luminance(_ hex: String) -> Double {
        shSetPaletteLuminance(hex: hex)
    }

    public static func contrast(_ a: String, _ b: String) -> Double {
        shSetPaletteContrast(a: a, b: b)
    }

    public static func readable(_ color: String, against backgrounds: [String], minimum: Double = 4.5) -> String {
        shSetPaletteReadable(color: color, backgrounds: backgrounds, minimum: minimum)
    }

    public static let presets: [PalettePreset] = shSetPalettePresets().map(PalettePreset.init(ffi:))

    public static func palette(id: String) -> PalettePreset? {
        shSetPaletteById(id: id).map(PalettePreset.init(ffi:))
    }

    public static func withSystemAccent(_ tokens: [String: String], accent: String, mode: ColorMode) -> [String: String] {
        shSetPaletteWithSystemAccent(tokens: tokens, accent: accent, mode: mode == .dark ? "dark" : "light")
    }

    public static func resolvedRawTokens(
        for preference: AppearancePreference,
        mode: ColorMode,
        systemAccent: String? = nil
    ) -> [String: String] {
        shSetPaletteResolvedRawTokens(
            preference: preference.ffiValue,
            mode: mode == .dark ? "dark" : "light",
            systemAccent: systemAccent
        )
    }

    public static func themeTokens(
        for preference: AppearancePreference,
        systemColorMode: ColorMode,
        systemAccent: String? = nil
    ) -> ThemeTokens {
        let mode = preference.effectiveColorMode(system: systemColorMode)
        let raw = resolvedRawTokens(for: preference, mode: mode, systemAccent: systemAccent)
        return ThemeTokens(
            mode: mode,
            colors: colorTokens(raw),
            textSize: preference.textSize.rawValue,
            contentTextScale: preference.contentTextScale,
            chatAvatarSize: preference.chatAvatarSize
        )
    }

    public static func contrastWarnings(for tokens: [String: String]) -> [ContrastWarning] {
        shSetPaletteContrastWarnings(tokens: tokens).map { ContrastWarning(name: $0.name, ratio: $0.ratio) }
    }
}
