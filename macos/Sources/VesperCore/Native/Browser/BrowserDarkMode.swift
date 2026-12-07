import Foundation
import VesperClient

// MARK: - Auto Dark Mode Models

public typealias BrowserDarkModeMode = BrDarkModeMode
public typealias BrowserDarkModeTheme = BrDarkModeTheme
public typealias BrowserDarkModeSiteOverride = BrDarkModeSiteOverride
public typealias BrowserDarkModePageStatus = BrDarkModePageStatus
public typealias BrowserDarkModeConfig = BrDarkModeConfig
public typealias BrowserDarkModeEffectiveState = BrDarkModeEffectiveState

extension BrDarkModeMode: Codable, CaseIterable, Identifiable {
    public static let allCases: [BrDarkModeMode] = [.auto, .always, .off]

    public var rawValue: String {
        switch self {
        case .auto: "auto"
        case .always: "always"
        case .off: "off"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "auto": self = .auto
        case "always": self = .always
        case "off": self = .off
        default: return nil
        }
    }

    public init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        guard let v = Self(rawValue: raw) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Unknown BrDarkModeMode: \(raw)"))
        }
        self = v
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(rawValue)
    }

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .auto: "Auto"
        case .always: "Always"
        case .off: "Off"
        }
    }

    public var summary: String {
        switch self {
        case .auto: "Follows Vesper / macOS appearance"
        case .always: "Always darken light websites"
        case .off: "Disabled unless forced per site"
        }
    }
}

extension BrDarkModeTheme: Codable, CaseIterable, Identifiable {
    public static let allCases: [BrDarkModeTheme] = [.default, .midnight, .slate, .sepia]

    public var rawValue: String {
        switch self {
        case .default: "default"
        case .midnight: "midnight"
        case .slate: "slate"
        case .sepia: "sepia"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "default": self = .default
        case "midnight": self = .midnight
        case "slate": self = .slate
        case "sepia": self = .sepia
        default: return nil
        }
    }

    public init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        guard let v = Self(rawValue: raw) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Unknown BrDarkModeTheme: \(raw)"))
        }
        self = v
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(rawValue)
    }

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .default: "Default"
        case .midnight: "Midnight"
        case .slate: "Slate"
        case .sepia: "Warm"
        }
    }

    public var backgroundHex: String {
        switch self {
        case .default: "#181a1b"
        case .midnight: "#0b0d10"
        case .slate: "#191e26"
        case .sepia: "#1d1a16"
        }
    }

    public var swatchBorderHex: String {
        switch self {
        case .default: "#3a3e42"
        case .midnight: "#242933"
        case .slate: "#374357"
        case .sepia: "#4a3f32"
        }
    }

    public var baseBrightness: Double {
        switch self {
        case .default: 0.94
        case .midnight: 0.88
        case .slate: 0.92
        case .sepia: 0.92
        }
    }

    public var baseContrast: Double {
        switch self {
        case .default: 0.95
        case .midnight: 1.06
        case .slate: 0.96
        case .sepia: 0.94
        }
    }

    public var sepiaAmount: Double {
        switch self {
        case .default, .midnight, .slate: 0.0
        case .sepia: 0.18
        }
    }

    public var hueOffsetDegrees: Double {
        switch self {
        case .default, .midnight: 0
        case .slate: 8
        case .sepia: -4
        }
    }
}

extension BrDarkModeSiteOverride: Codable, CaseIterable, Identifiable {
    public static let allCases: [BrDarkModeSiteOverride] = [.inherit, .on, .off]

    public var rawValue: String {
        switch self {
        case .inherit: "inherit"
        case .on: "on"
        case .off: "off"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "inherit": self = .inherit
        case "on": self = .on
        case "off": self = .off
        default: return nil
        }
    }

    public init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        guard let v = Self(rawValue: raw) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Unknown BrDarkModeSiteOverride: \(raw)"))
        }
        self = v
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(rawValue)
    }

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .inherit: "Auto"
        case .on: "Force Dark"
        case .off: "Off"
        }
    }
}

extension BrDarkModePageStatus: Codable {
    public var rawValue: String {
        switch self {
        case .inactive: "inactive"
        case .applied: "applied"
        case .skippedNative: "skipped_native"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "inactive": self = .inactive
        case "applied": self = .applied
        case "skipped_native": self = .skippedNative
        default: return nil
        }
    }

    public init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        guard let v = Self(rawValue: raw) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Unknown BrDarkModePageStatus: \(raw)"))
        }
        self = v
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(rawValue)
    }
}

extension BrDarkModeConfig: Codable {
    public static let minBrightness: Double = 0.85
    public static let maxBrightness: Double = 1.15
    public static let minContrast: Double = 0.85
    public static let maxContrast: Double = 1.25

    public static let `default` = BrDarkModeConfig(
        mode: .auto,
        theme: .default,
        respectNativeDarkMode: true,
        dimImages: true,
        brightness: 1.0,
        contrast: 1.0
    )

    public static func clampBrightness(_ value: Double) -> Double {
        brDarkModeClampBrightness(value: value)
    }

    public static func clampContrast(_ value: Double) -> Double {
        brDarkModeClampContrast(value: value)
    }

    public var hasCustomAdjustments: Bool {
        brDarkModeHasCustomAdjustments(brightness: brightness, contrast: contrast)
    }

    enum CodingKeys: String, CodingKey {
        case mode, theme, brightness, contrast
        case respectNativeDarkMode = "respect_native_dark_mode"
        case dimImages = "dim_images"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            mode: try c.decodeIfPresent(BrowserDarkModeMode.self, forKey: .mode) ?? .auto,
            theme: try c.decodeIfPresent(BrowserDarkModeTheme.self, forKey: .theme) ?? .default,
            respectNativeDarkMode: try c.decodeIfPresent(Bool.self, forKey: .respectNativeDarkMode) ?? true,
            dimImages: try c.decodeIfPresent(Bool.self, forKey: .dimImages) ?? true,
            brightness: Self.clampBrightness(try c.decodeIfPresent(Double.self, forKey: .brightness) ?? 1.0),
            contrast: Self.clampContrast(try c.decodeIfPresent(Double.self, forKey: .contrast) ?? 1.0)
        )
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(mode, forKey: .mode)
        try c.encode(theme, forKey: .theme)
        try c.encode(respectNativeDarkMode, forKey: .respectNativeDarkMode)
        try c.encode(dimImages, forKey: .dimImages)
        try c.encode(brightness, forKey: .brightness)
        try c.encode(contrast, forKey: .contrast)
    }
}

extension BrDarkModeEffectiveState {
    public static let disabled = BrDarkModeEffectiveState(
        enabled: false,
        forceOverride: false,
        theme: .default,
        respectNativeDarkMode: true,
        dimImages: true,
        brightness: 1.0,
        contrast: 1.0
    )
}

// MARK: - Pure Resolution Logic

public enum BrowserDarkModeLogic {
    public static func siteOverride(
        for urlString: String,
        overrides: [String: BrowserDarkModeSiteOverride]
    ) -> BrowserDarkModeSiteOverride {
        brDarkModeSiteOverride(urlString: urlString, overrides: overrides)
    }

    public static func isGloballyActive(
        config: BrowserDarkModeConfig,
        systemIsDark: Bool
    ) -> Bool {
        brDarkModeIsGloballyActive(config: config, systemIsDark: systemIsDark)
    }

    public static func effectiveState(
        for urlString: String,
        config: BrowserDarkModeConfig,
        systemIsDark: Bool,
        siteOverrides: [String: BrowserDarkModeSiteOverride]
    ) -> BrowserDarkModeEffectiveState {
        brDarkModeEffectiveState(
            urlString: urlString,
            config: config,
            systemIsDark: systemIsDark,
            siteOverrides: siteOverrides
        )
    }

    public static func updatingSiteOverride(
        _ override: BrowserDarkModeSiteOverride,
        for rawHost: String,
        in overrides: [String: BrowserDarkModeSiteOverride]
    ) -> [String: BrowserDarkModeSiteOverride] {
        brDarkModeUpdatingSiteOverride(overrideVal: override, rawHost: rawHost, overrides: overrides)
    }

    public static func toggledSiteOverride(
        for urlString: String,
        config: BrowserDarkModeConfig,
        systemIsDark: Bool,
        siteOverrides: [String: BrowserDarkModeSiteOverride],
        currentStatus: BrowserDarkModePageStatus
    ) -> BrowserDarkModeSiteOverride {
        brDarkModeToggledSiteOverride(
            urlString: urlString,
            config: config,
            systemIsDark: systemIsDark,
            siteOverrides: siteOverrides,
            currentStatus: currentStatus
        )
    }
}
