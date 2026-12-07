import Foundation
import VesperClient

// MARK: - Compiled Output Models

/// A single chunk of WebKit `WKContentRuleList` JSON guaranteed to stay under WebKit's 150,000-rule limit.
public struct BrowserCompiledRuleChunk: Sendable, Equatable {
    public let id: String
    public let category: BrowserAdBlockCategory
    public let kind: Kind
    public let ruleCount: Int
    public let json: String
    public let contentHash: String

    public enum Kind: String, Sendable, Equatable {
        case network
        case cosmetic
    }

    public init(
        id: String,
        category: BrowserAdBlockCategory,
        kind: Kind,
        ruleCount: Int,
        json: String,
        contentHash: String
    ) {
        self.id = id
        self.category = category
        self.kind = kind
        self.ruleCount = ruleCount
        self.json = json
        self.contentHash = contentHash
    }
}

/// A parsed uBO (`##+js(...)`) or AdGuard (`#%#//scriptlet(...)`) scriptlet directive.
public struct BrowserScriptletRule: Codable, Sendable, Equatable {
    public let name: String
    public let args: [String]
    public let includeDomains: [String]
    public let excludeDomains: [String]

    public init(name: String, args: [String], includeDomains: [String] = [], excludeDomains: [String] = []) {
        self.name = name
        self.args = args
        self.includeDomains = includeDomains
        self.excludeDomains = excludeDomains
    }
}

/// A parsed extended/procedural cosmetic rule (e.g. `:has-text()`, `:upward()`, `:matches-css()`, `:remove()`, `:style()`).
public struct BrowserExtendedCSSRule: Codable, Sendable, Equatable {
    public let selector: String
    public let includeDomains: [String]
    public let excludeDomains: [String]
    public let removeNode: Bool
    public let styleCSS: String?

    public init(
        selector: String,
        includeDomains: [String] = [],
        excludeDomains: [String] = [],
        removeNode: Bool = false,
        styleCSS: String? = nil
    ) {
        self.selector = selector
        self.includeDomains = includeDomains
        self.excludeDomains = excludeDomains
        self.removeNode = removeNode
        self.styleCSS = styleCSS
    }
}

/// A CSS style injection rule (e.g. `##body.modal-open:style(overflow: auto !important;)`).
public struct BrowserInjectedStyleRule: Codable, Sendable, Equatable {
    public let selector: String
    public let cssBody: String
    public let includeDomains: [String]
    public let excludeDomains: [String]

    public init(
        selector: String,
        cssBody: String,
        includeDomains: [String] = [],
        excludeDomains: [String] = []
    ) {
        self.selector = selector
        self.cssBody = cssBody
        self.includeDomains = includeDomains
        self.excludeDomains = excludeDomains
    }
}

/// Phase B advanced rules executed by the `.atDocumentStart` page-world runtime.
public struct BrowserAdvancedBlockingBundle: Codable, Sendable, Equatable {
    public var scriptlets: [BrowserScriptletRule]
    public var extendedCSS: [BrowserExtendedCSSRule]
    public var injectedStyles: [BrowserInjectedStyleRule]
    public var cosmeticExceptionDomains: [String]
    public var youtubeAdShieldEnabled: Bool

    public init(
        scriptlets: [BrowserScriptletRule] = [],
        extendedCSS: [BrowserExtendedCSSRule] = [],
        injectedStyles: [BrowserInjectedStyleRule] = [],
        cosmeticExceptionDomains: [String] = [],
        youtubeAdShieldEnabled: Bool = true
    ) {
        self.scriptlets = scriptlets
        self.extendedCSS = extendedCSS
        self.injectedStyles = injectedStyles
        self.cosmeticExceptionDomains = cosmeticExceptionDomains
        self.youtubeAdShieldEnabled = youtubeAdShieldEnabled
    }

    public var isEmpty: Bool {
        scriptlets.isEmpty && extendedCSS.isEmpty && injectedStyles.isEmpty && !youtubeAdShieldEnabled
    }
}

/// Full compilation artifact across one or more filter lists.
public struct BrowserAdBlockCompilationResult: Sendable, Equatable {
    public var chunks: [BrowserCompiledRuleChunk]
    public var advanced: BrowserAdvancedBlockingBundle
    public var stats: Stats

    public struct Stats: Sendable, Equatable {
        public var networkBlockRules: Int = 0
        public var networkExceptionRules: Int = 0
        public var cosmeticRules: Int = 0
        public var scriptletRules: Int = 0
        public var extendedCSSRules: Int = 0
        public var injectedStyleRules: Int = 0
        public var skippedRules: Int = 0

        public var totalActiveRules: Int {
            networkBlockRules + networkExceptionRules + cosmeticRules + scriptletRules + extendedCSSRules + injectedStyleRules
        }

        public init(
            networkBlockRules: Int = 0,
            networkExceptionRules: Int = 0,
            cosmeticRules: Int = 0,
            scriptletRules: Int = 0,
            extendedCSSRules: Int = 0,
            injectedStyleRules: Int = 0,
            skippedRules: Int = 0
        ) {
            self.networkBlockRules = networkBlockRules
            self.networkExceptionRules = networkExceptionRules
            self.cosmeticRules = cosmeticRules
            self.scriptletRules = scriptletRules
            self.extendedCSSRules = extendedCSSRules
            self.injectedStyleRules = injectedStyleRules
            self.skippedRules = skippedRules
        }
    }

    public init(chunks: [BrowserCompiledRuleChunk], advanced: BrowserAdvancedBlockingBundle, stats: Stats) {
        self.chunks = chunks
        self.advanced = advanced
        self.stats = stats
    }
}

/// Input filter source passed into `BrowserAdBlockCompiler`.
public struct BrowserAdBlockFilterSource: Sendable {
    public let category: BrowserAdBlockCategory
    public let text: String

    public init(category: BrowserAdBlockCategory, text: String) {
        self.category = category
        self.text = text
    }
}

// MARK: - ABP / uBO / Hosts -> WebKit Content Blocker & Advanced Rules Compiler (Rust-backed)

/// Compiles Adblock Plus, uBlock Origin, AdGuard, and Hosts-file filter lists into:
/// 1. Chunked WebKit `WKContentRuleList` JSON payloads (staying safely under WebKit's 150,000-rule limit
///    and rejecting any regex/selector syntax WebKit's strict DFA compiler would fail on).
/// 2. Phase B advanced rules (scriptlets, procedural/extended CSS, and `:style(...)` injections).
public enum BrowserAdBlockCompiler {
    /// Stay comfortably below WebKit's hard 150,000-rule limit per `WKContentRuleList`.
    public static let defaultMaxRulesPerChunk = 120_000
    /// Batch pure generic cosmetic selectors into comma-separated CSS rules to stay fast and compact.
    public static let genericCosmeticBatchSize = 40

    private struct SourceDTO: Encodable {
        let category: BrowserAdBlockCategory
        let text: String
    }

    private struct CompileReq: Encodable {
        let sources: [SourceDTO]
        let youtubeAdShieldEnabled: Bool
        let maxRulesPerChunk: Int
    }

    private struct ChunkDTO: Decodable {
        let id: String
        let category: BrowserAdBlockCategory
        let kind: String
        let ruleCount: Int
        let json: String
        let contentHash: String
    }

    private struct StatsDTO: Decodable {
        let networkBlockRules: Int
        let networkExceptionRules: Int
        let cosmeticRules: Int
        let scriptletRules: Int
        let extendedCSSRules: Int
        let injectedStyleRules: Int
        let skippedRules: Int
    }

    private struct CompileResp: Decodable {
        let chunks: [ChunkDTO]
        let advanced: BrowserAdvancedBlockingBundle
        let stats: StatsDTO
    }

    private struct TextReq: Encodable {
        let text: String
    }

    private struct OptStrResp: Decodable {
        let value: String?
    }

    private struct BoolResp: Decodable {
        let value: Bool
    }

    private struct StrResp: Decodable {
        let value: String
    }

    /// Compiles multiple categorized filter sources into WebKit rule chunks and an advanced blocking bundle.
    public static func compile(
        sources: [BrowserAdBlockFilterSource],
        youtubeAdShieldEnabled: Bool = true,
        maxRulesPerChunk: Int = defaultMaxRulesPerChunk
    ) -> BrowserAdBlockCompilationResult {
        let req = CompileReq(
            sources: sources.map { SourceDTO(category: $0.category, text: $0.text) },
            youtubeAdShieldEnabled: youtubeAdShieldEnabled,
            maxRulesPerChunk: maxRulesPerChunk
        )
        let json = brAdblockCall(op: "compiler.compile", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(CompileResp.self, from: json) else {
            return BrowserAdBlockCompilationResult(
                chunks: [],
                advanced: BrowserAdvancedBlockingBundle(youtubeAdShieldEnabled: youtubeAdShieldEnabled),
                stats: BrowserAdBlockCompilationResult.Stats()
            )
        }
        let chunks = resp.chunks.compactMap { dto -> BrowserCompiledRuleChunk? in
            guard let kind = BrowserCompiledRuleChunk.Kind(rawValue: dto.kind) else { return nil }
            return BrowserCompiledRuleChunk(
                id: dto.id,
                category: dto.category,
                kind: kind,
                ruleCount: dto.ruleCount,
                json: dto.json,
                contentHash: dto.contentHash
            )
        }
        let stats = BrowserAdBlockCompilationResult.Stats(
            networkBlockRules: resp.stats.networkBlockRules,
            networkExceptionRules: resp.stats.networkExceptionRules,
            cosmeticRules: resp.stats.cosmeticRules,
            scriptletRules: resp.stats.scriptletRules,
            extendedCSSRules: resp.stats.extendedCSSRules,
            injectedStyleRules: resp.stats.injectedStyleRules,
            skippedRules: resp.stats.skippedRules
        )
        return BrowserAdBlockCompilationResult(chunks: chunks, advanced: resp.advanced, stats: stats)
    }

    /// Translates an ABP/uBO URL pattern (or raw `/regex/`) into a WebKit-validated ASCII `url-filter`.
    public static func compileURLPatternToWebKitRegex(_ rawPattern: String) -> String? {
        let json = brAdblockCall(
            op: "compiler.compile_url_pattern",
            inputJson: RustBridge.encode(TextReq(text: rawPattern))
        )
        return RustBridge.decode(OptStrResp.self, from: json)?.value
    }

    /// Validates that a regex string conforms to WebKit's strict `URLFilterParser` DFA grammar so
    /// compiling a 100,000-rule list never aborts with a single bad trigger.
    public static func isValidWebKitURLFilter(_ filter: String) -> Bool {
        let json = brAdblockCall(
            op: "compiler.is_valid_webkit_url_filter",
            inputJson: RustBridge.encode(TextReq(text: filter))
        )
        return RustBridge.decode(BoolResp.self, from: json, fallback: BoolResp(value: false)).value
    }

    /// Checks whether a CSS selector is safe to emit into a WebKit `css-display-none` rule
    /// (and safe to batch with commas without invalidating neighboring selectors).
    public static func isValidStandardCSSSelector(_ selector: String) -> Bool {
        let json = brAdblockCall(
            op: "compiler.is_valid_standard_css_selector",
            inputJson: RustBridge.encode(TextReq(text: selector))
        )
        return RustBridge.decode(BoolResp.self, from: json, fallback: BoolResp(value: false)).value
    }

    /// Deterministic 64-bit FNV-1a hex digest for stable `WKContentRuleListStore` cache identifiers.
    public static func stableFNV1aHex(_ string: String) -> String {
        let json = brAdblockCall(
            op: "compiler.stable_fnv1a_hex",
            inputJson: RustBridge.encode(TextReq(text: string))
        )
        return RustBridge.decode(StrResp.self, from: json, fallback: StrResp(value: "0000000000000000")).value
    }
}
