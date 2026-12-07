import Foundation
import VesperClient

// MARK: - Security, Privacy & Proxy Configuration Models

public enum BrowserPermissionKind: String, Codable, Sendable, CaseIterable, Identifiable, Hashable {
    case camera
    case microphone
    case geolocation
    case downloads

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .camera: return "Camera"
        case .microphone: return "Microphone"
        case .geolocation: return "Location"
        case .downloads: return "Downloads"
        }
    }

    public var icon: String {
        switch self {
        case .camera: return "video"
        case .microphone: return "mic"
        case .geolocation: return "location"
        case .downloads: return "arrow.down.circle"
        }
    }
}

public enum BrowserPermissionSetting: String, Codable, Sendable, CaseIterable, Identifiable, Hashable {
    case ask
    case allow
    case deny

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .ask: return "Ask"
        case .allow: return "Allow"
        case .deny: return "Deny"
        }
    }
}

public enum BrowserProxyMode: String, Codable, Sendable, CaseIterable, Identifiable, Hashable {
    case none
    case httpConnect
    case socks5

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .none: return "System Default"
        case .httpConnect: return "HTTP CONNECT"
        case .socks5: return "SOCKS5"
        }
    }
}

public struct BrowserProxyConfig: Codable, Sendable, Equatable, Hashable {
    public var mode: BrowserProxyMode
    public var host: String
    public var port: Int
    public var applyToPrivateTabs: Bool

    public init(
        mode: BrowserProxyMode = .none,
        host: String = "",
        port: Int = 1080,
        applyToPrivateTabs: Bool = true
    ) {
        self.mode = mode
        self.host = host
        self.port = port
        self.applyToPrivateTabs = applyToPrivateTabs
    }

    public static let none = BrowserProxyConfig()

    public var isConfigured: Bool {
        brSecurityProxyIsConfigured(mode: mode.rawValue, host: host, port: Int64(port))
    }

    enum CodingKeys: String, CodingKey {
        case mode, host, port
        case applyToPrivateTabs = "apply_to_private_tabs"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        mode = try c.decodeIfPresent(BrowserProxyMode.self, forKey: .mode) ?? .none
        host = try c.decodeIfPresent(String.self, forKey: .host) ?? ""
        port = try c.decodeIfPresent(Int.self, forKey: .port) ?? 1080
        applyToPrivateTabs = try c.decodeIfPresent(Bool.self, forKey: .applyToPrivateTabs) ?? true
    }
}

public struct BrowserSecurityConfig: Codable, Sendable, Equatable, Hashable {
    public var httpsOnlyMode: Bool
    public var lockdownModeEnabled: Bool
    public var stripTrackingParameters: Bool
    public var requireTouchIDForAutofill: Bool
    public var confirmDownloads: Bool
    public var blockTopLevelDataNavigations: Bool

    public init(
        httpsOnlyMode: Bool = false,
        lockdownModeEnabled: Bool = false,
        stripTrackingParameters: Bool = true,
        requireTouchIDForAutofill: Bool = false,
        confirmDownloads: Bool = true,
        blockTopLevelDataNavigations: Bool = true
    ) {
        self.httpsOnlyMode = httpsOnlyMode
        self.lockdownModeEnabled = lockdownModeEnabled
        self.stripTrackingParameters = stripTrackingParameters
        self.requireTouchIDForAutofill = requireTouchIDForAutofill
        self.confirmDownloads = confirmDownloads
        self.blockTopLevelDataNavigations = blockTopLevelDataNavigations
    }

    public static let `default` = BrowserSecurityConfig()

    enum CodingKeys: String, CodingKey {
        case httpsOnlyMode = "https_only_mode"
        case lockdownModeEnabled = "lockdown_mode_enabled"
        case stripTrackingParameters = "strip_tracking_parameters"
        case requireTouchIDForAutofill = "require_touch_id_for_autofill"
        case confirmDownloads = "confirm_downloads"
        case blockTopLevelDataNavigations = "block_top_level_data_navigations"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        httpsOnlyMode = try c.decodeIfPresent(Bool.self, forKey: .httpsOnlyMode) ?? false
        lockdownModeEnabled = try c.decodeIfPresent(Bool.self, forKey: .lockdownModeEnabled) ?? false
        stripTrackingParameters = try c.decodeIfPresent(Bool.self, forKey: .stripTrackingParameters) ?? true
        requireTouchIDForAutofill = try c.decodeIfPresent(Bool.self, forKey: .requireTouchIDForAutofill) ?? false
        confirmDownloads = try c.decodeIfPresent(Bool.self, forKey: .confirmDownloads) ?? true
        blockTopLevelDataNavigations = try c.decodeIfPresent(Bool.self, forKey: .blockTopLevelDataNavigations) ?? true
    }
}

// MARK: - Connection Security & Certificate Summary

public enum BrowserConnectionSecurity: Sendable, Equatable {
    case internalPage
    case secure
    case mixedContent
    case localHTTP
    case insecureHTTP
    case tlsError(String)

    public var isWarning: Bool {
        switch self {
        case .mixedContent, .insecureHTTP, .tlsError: return true
        case .internalPage, .secure, .localHTTP: return false
        }
    }

    public var label: String {
        switch self {
        case .internalPage: return "Internal Page"
        case .secure: return "Connection is Secure"
        case .mixedContent: return "Mixed Content (Partially Encrypted)"
        case .localHTTP: return "Local Network (HTTP)"
        case .insecureHTTP: return "Not Secure (Unencrypted HTTP)"
        case .tlsError: return "Certificate Error"
        }
    }
}

public struct BrowserCertificateSummary: Sendable, Equatable {
    public var subject: String
    public var issuer: String
    public var validFrom: Date?
    public var validUntil: Date?
    public var chainCount: Int
    public var isTrusted: Bool

    public init(
        subject: String,
        issuer: String = "",
        validFrom: Date? = nil,
        validUntil: Date? = nil,
        chainCount: Int = 1,
        isTrusted: Bool = true
    ) {
        self.subject = subject
        self.issuer = issuer
        self.validFrom = validFrom
        self.validUntil = validUntil
        self.chainCount = chainCount
        self.isTrusted = isTrusted
    }
}

// MARK: - IDN / Punycode Homograph Guard

public typealias BrowserHostSecurityDisplay = BrHostSecurityDisplay

extension BrHostSecurityDisplay {
    public var isSuspiciousIDN: Bool { isSuspiciousIdn }

    public init(displayHost: String, isSuspiciousIDN: Bool = false, warningReason: String? = nil) {
        self.init(displayHost: displayHost, isSuspiciousIdn: isSuspiciousIDN, warningReason: warningReason)
    }
}

public enum BrowserIDNGuard {
    public static func inspect(urlString: String) -> BrowserHostSecurityDisplay {
        brSecurityIdnInspectUrl(urlString: urlString)
    }

    public static func inspect(host rawHost: String) -> BrowserHostSecurityDisplay {
        brSecurityIdnInspectHost(rawHost: rawHost)
    }
}

// MARK: - Link Tracking Parameter Stripping

public enum BrowserTrackingParamStripper {
    public static let exactTrackingParams: Set<String> = [
        "fbclid", "gclid", "gbraid", "wbraid", "dclid", "yclid", "msclkid",
        "mc_eid", "mc_cid", "igshid", "igsh",
        "_hsenc", "_hsmi", "hsctatracking", "mkt_tok",
        "vero_id", "vero_conv", "oly_enc_id", "oly_anon_id",
        "rb_clickid", "s_cid", "wickedid",
        "twclid", "ttclid", "li_fat_id", "scid", "epik",
        "spm", "ref_src", "ref_url", "yclid", "_openstat",
        "pk_campaign", "pk_kwd", "pk_source", "pk_medium", "pk_content",
        "mtm_campaign", "mtm_kwd", "mtm_source", "mtm_medium", "mtm_content",
        "icid", "ncid", "sr_share", "guccounter", "guce_referrer", "guce_referrer_sig",
    ]

    public static let trackingPrefixes: [String] = ["utm_"]

    public static func isTrackingParameter(_ name: String) -> Bool {
        brSecurityIsTrackingParameter(name: name)
    }

    public static func strip(from url: URL) -> (url: URL, removedCount: Int) {
        let res = brSecurityStripTrackingParams(urlString: url.absoluteString)
        guard res.removedCount > 0, let cleaned = URL(string: res.url) else {
            return (url, 0)
        }
        return (cleaned, Int(res.removedCount))
    }
}

// MARK: - HTTPS-Only, Navigation & Connection Guards

public enum BrowserHTTPSGuard {
    public static func isLocalOrPrivateHost(_ rawHost: String) -> Bool {
        brSecurityIsLocalOrPrivateHost(rawHost: rawHost)
    }

    public static func upgradedHTTPSURL(
        for url: URL,
        httpsOnlyEnabled: Bool,
        exceptions: [String]
    ) -> URL? {
        guard let upgraded = brSecurityUpgradedHttpsUrl(
            url: url.absoluteString,
            httpsOnlyEnabled: httpsOnlyEnabled,
            exceptions: exceptions
        ) else { return nil }
        return URL(string: upgraded)
    }

    public static func shouldBlockNavigation(
        url: URL,
        isMainFrame: Bool,
        blockTopLevelData: Bool
    ) -> Bool {
        brSecurityShouldBlockNavigation(
            url: url.absoluteString,
            isMainFrame: isMainFrame,
            blockTopLevelData: blockTopLevelData
        )
    }

    public static func connectionSecurity(
        urlString: String,
        hasOnlySecureContent: Bool,
        tlsError: String?
    ) -> BrowserConnectionSecurity {
        switch brSecurityConnectionSecurity(
            urlString: urlString,
            hasOnlySecureContent: hasOnlySecureContent,
            tlsError: tlsError
        ) {
        case .internalPage: return .internalPage
        case .secure: return .secure
        case .mixedContent: return .mixedContent
        case .localHttp: return .localHTTP
        case .insecureHttp: return .insecureHTTP
        case .tlsError(let message): return .tlsError(message)
        }
    }

    public static func isLockdownActive(
        for urlString: String,
        globalEnabled: Bool,
        enabledHosts: [String],
        disabledHosts: [String]
    ) -> Bool {
        brSecurityIsLockdownActive(
            urlString: urlString,
            globalEnabled: globalEnabled,
            enabledHosts: enabledHosts,
            disabledHosts: disabledHosts
        )
    }

    public static func isJavaScriptAllowed(
        for urlString: String,
        disabledHosts: [String]
    ) -> Bool {
        brSecurityIsJavascriptAllowed(urlString: urlString, disabledHosts: disabledHosts)
    }

    public static func isTLSError(domain: String, code: Int) -> Bool {
        brSecurityIsTlsError(domain: domain, code: Int64(code))
    }
}

// MARK: - Download Safety Guard

public enum BrowserDownloadGuard {
    public static let riskyExtensions: Set<String> = [
        "app", "dmg", "pkg", "mpkg", "command", "sh", "zsh", "bash", "csh",
        "mobileconfig", "jar", "jnlp", "exe", "msi", "scr", "bat", "cmd",
        "iso", "img", "scpt", "applescript", "workflow", "action", "terminal",
        "inetloc", "webloc", "pkgproj", "kext", "dylib",
    ]

    public static func isRiskyFilename(_ filename: String) -> Bool {
        brSecurityIsRiskyFilename(filename: filename)
    }

    public static func riskWarning(for filename: String) -> String? {
        brSecurityRiskWarning(filename: filename)
    }
}

// MARK: - Safari User-Agent Alignment

public enum BrowserUserAgent {
    public static func safariUserAgent(
        osVersion: OperatingSystemVersion = ProcessInfo.processInfo.operatingSystemVersion
    ) -> String {
        brSecuritySafariUserAgent(
            majorVersion: Int64(osVersion.majorVersion),
            minorVersion: Int64(osVersion.minorVersion)
        )
    }
}
