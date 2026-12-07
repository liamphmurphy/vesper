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
        struct Req: Encodable { let mode: String; let host: String; let port: Int }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "security.proxy_is_configured",
            inputJson: RustBridge.encode(Req(mode: mode.rawValue, host: host, port: port))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    enum CodingKeys: String, CodingKey {
        case mode
        case host
        case port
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
    /// Strict HTTPS-Only mode upgrades all non-local HTTP navigations to HTTPS with a fallback prompt.
    /// (WebKit's `upgradeKnownHostsToHTTPS` is always enabled regardless of this toggle.)
    public var httpsOnlyMode: Bool
    /// Enables WebKit Lockdown Mode (`WKWebpagePreferences.isLockdownModeEnabled`) by default.
    public var lockdownModeEnabled: Bool
    /// Strips known cross-site tracking query parameters (`fbclid`, `gclid`, `utm_*`, etc.).
    public var stripTrackingParameters: Bool
    /// Requires Touch ID / macOS user verification before autofilling or copying saved credentials.
    public var requireTouchIDForAutofill: Bool
    /// Prompts before downloading files from a host without an `allow` permission (always warns on risky files).
    public var confirmDownloads: Bool
    /// Blocks web-initiated top-level `data:` navigations to prevent originless phishing pages.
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

public struct BrowserHostSecurityDisplay: Sendable, Equatable {
    public var displayHost: String
    public var isSuspiciousIDN: Bool
    public var warningReason: String?

    public init(displayHost: String, isSuspiciousIDN: Bool = false, warningReason: String? = nil) {
        self.displayHost = displayHost
        self.isSuspiciousIDN = isSuspiciousIDN
        self.warningReason = warningReason
    }
}

public enum BrowserIDNGuard {
    private struct StringReq: Encodable { let value: String }
    private struct DisplayResp: Decodable {
        let displayHost: String
        let isSuspiciousIdn: Bool
        let warningReason: String?
    }

    public static func inspect(urlString: String) -> BrowserHostSecurityDisplay {
        let json = brCoreCall(op: "security.idn_inspect_url", inputJson: RustBridge.encode(StringReq(value: urlString)))
        guard let resp = RustBridge.decode(DisplayResp.self, from: json) else {
            return BrowserHostSecurityDisplay(displayHost: "")
        }
        return BrowserHostSecurityDisplay(
            displayHost: resp.displayHost,
            isSuspiciousIDN: resp.isSuspiciousIdn,
            warningReason: resp.warningReason
        )
    }

    public static func inspect(host rawHost: String) -> BrowserHostSecurityDisplay {
        let json = brCoreCall(op: "security.idn_inspect_host", inputJson: RustBridge.encode(StringReq(value: rawHost)))
        guard let resp = RustBridge.decode(DisplayResp.self, from: json) else {
            return BrowserHostSecurityDisplay(displayHost: rawHost.lowercased())
        }
        return BrowserHostSecurityDisplay(
            displayHost: resp.displayHost,
            isSuspiciousIDN: resp.isSuspiciousIdn,
            warningReason: resp.warningReason
        )
    }
}

// MARK: - Link Tracking Parameter Stripping

public enum BrowserTrackingParamStripper {
    /// High-confidence cross-site tracking parameters safe to strip without breaking OAuth/session flows.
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

    public static let trackingPrefixes: [String] = [
        "utm_",
    ]

    public static func isTrackingParameter(_ name: String) -> Bool {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "security.is_tracking_parameter", inputJson: RustBridge.encode(Req(value: name)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    public static func strip(from url: URL) -> (url: URL, removedCount: Int) {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let url: String; let removedCount: Int }
        let json = brCoreCall(op: "security.strip_tracking_params", inputJson: RustBridge.encode(Req(value: url.absoluteString)))
        guard let resp = RustBridge.decode(Resp.self, from: json),
              resp.removedCount > 0,
              let cleaned = URL(string: resp.url)
        else {
            return (url, 0)
        }
        return (cleaned, resp.removedCount)
    }
}

// MARK: - HTTPS-Only, Navigation & Connection Guards

public enum BrowserHTTPSGuard {
    public static func isLocalOrPrivateHost(_ rawHost: String) -> Bool {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "security.is_local_or_private_host", inputJson: RustBridge.encode(Req(value: rawHost)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Returns an `https://` URL when `httpsOnlyEnabled` is active and `url` is a remote `http://`
    /// URL whose host is not in `exceptions`. Returns `nil` when no upgrade is needed.
    public static func upgradedHTTPSURL(
        for url: URL,
        httpsOnlyEnabled: Bool,
        exceptions: [String]
    ) -> URL? {
        struct Req: Encodable {
            let url: String
            let httpsOnlyEnabled: Bool
            let exceptions: [String]
        }
        struct Resp: Decodable { let value: String? }
        let json = brCoreCall(
            op: "security.upgraded_https_url",
            inputJson: RustBridge.encode(Req(
                url: url.absoluteString,
                httpsOnlyEnabled: httpsOnlyEnabled,
                exceptions: exceptions
            ))
        )
        guard let upgraded = RustBridge.decode(Resp.self, from: json)?.value else { return nil }
        return URL(string: upgraded)
    }

    /// Blocks web-initiated top-level `data:` navigations (classic originless phishing vector).
    public static func shouldBlockNavigation(
        url: URL,
        isMainFrame: Bool,
        blockTopLevelData: Bool
    ) -> Bool {
        struct Req: Encodable {
            let url: String
            let isMainFrame: Bool
            let blockTopLevelData: Bool
        }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "security.should_block_navigation",
            inputJson: RustBridge.encode(Req(
                url: url.absoluteString,
                isMainFrame: isMainFrame,
                blockTopLevelData: blockTopLevelData
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    public static func connectionSecurity(
        urlString: String,
        hasOnlySecureContent: Bool,
        tlsError: String?
    ) -> BrowserConnectionSecurity {
        struct Req: Encodable {
            let urlString: String
            let hasOnlySecureContent: Bool
            let tlsError: String?
        }
        struct Resp: Decodable {
            let kind: String
            let tlsError: String?
        }
        let json = brCoreCall(
            op: "security.connection_security",
            inputJson: RustBridge.encode(Req(
                urlString: urlString,
                hasOnlySecureContent: hasOnlySecureContent,
                tlsError: tlsError
            ))
        )
        guard let resp = RustBridge.decode(Resp.self, from: json) else { return .internalPage }
        switch resp.kind {
        case "secure": return .secure
        case "mixed_content": return .mixedContent
        case "local_http": return .localHTTP
        case "insecure_http": return .insecureHTTP
        case "tls_error": return .tlsError(resp.tlsError ?? "")
        default: return .internalPage
        }
    }

    public static func isLockdownActive(
        for urlString: String,
        globalEnabled: Bool,
        enabledHosts: [String],
        disabledHosts: [String]
    ) -> Bool {
        struct Req: Encodable {
            let urlString: String
            let globalEnabled: Bool
            let enabledHosts: [String]
            let disabledHosts: [String]
        }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "security.is_lockdown_active",
            inputJson: RustBridge.encode(Req(
                urlString: urlString,
                globalEnabled: globalEnabled,
                enabledHosts: enabledHosts,
                disabledHosts: disabledHosts
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? globalEnabled
    }

    public static func isJavaScriptAllowed(
        for urlString: String,
        disabledHosts: [String]
    ) -> Bool {
        struct Req: Encodable {
            let urlString: String
            let disabledHosts: [String]
        }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "security.is_javascript_allowed",
            inputJson: RustBridge.encode(Req(urlString: urlString, disabledHosts: disabledHosts))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? true
    }

    /// Returns `true` for NSError codes representing TLS/SSL certificate or handshake failures.
    public static func isTLSError(domain: String, code: Int) -> Bool {
        struct Req: Encodable { let domain: String; let code: Int }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "security.is_tls_error",
            inputJson: RustBridge.encode(Req(domain: domain, code: code))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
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
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "security.is_risky_filename", inputJson: RustBridge.encode(Req(value: filename)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    public static func riskWarning(for filename: String) -> String? {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String? }
        let json = brCoreCall(op: "security.risk_warning", inputJson: RustBridge.encode(Req(value: filename)))
        return RustBridge.decode(Resp.self, from: json)?.value
    }
}

// MARK: - Safari User-Agent Alignment

public enum BrowserUserAgent {
    /// Builds a standard macOS Safari User-Agent aligned with the host macOS Safari version
    /// (keeping `Intel Mac OS X 10_15_7` frozen per WebKit's standard UA freeze policy).
    public static func safariUserAgent(
        osVersion: OperatingSystemVersion = ProcessInfo.processInfo.operatingSystemVersion
    ) -> String {
        struct Req: Encodable { let majorVersion: Int; let minorVersion: Int }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "security.safari_user_agent",
            inputJson: RustBridge.encode(Req(
                majorVersion: osVersion.majorVersion,
                minorVersion: osVersion.minorVersion
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value
            ?? "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"
    }
}
