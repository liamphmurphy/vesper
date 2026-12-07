import Foundation
import VesperClient

// MARK: - Compiled Output Models

public typealias BrowserCompiledRuleChunk = BrCompiledRuleChunk
public typealias BrowserScriptletRule = BrScriptletRule
public typealias BrowserExtendedCSSRule = BrExtendedCssRule
public typealias BrowserInjectedStyleRule = BrInjectedStyleRule
public typealias BrowserAdvancedBlockingBundle = BrAdvancedBlockingBundle
public typealias BrowserAdBlockCompilationResult = BrAdBlockCompilationResult
public typealias BrowserAdBlockFilterSource = BrAdBlockFilterSource

extension BrCompiledRuleChunk {
    public typealias Kind = BrAdBlockChunkKind

    public var ruleCount: Int { Int(rawRuleCount) }

    public init(
        id: String,
        category: BrowserAdBlockCategory,
        kind: Kind,
        ruleCount: Int,
        json: String,
        contentHash: String
    ) {
        self.init(
            id: id,
            category: category,
            kind: kind,
            rawRuleCount: Int64(ruleCount),
            json: json,
            contentHash: contentHash
        )
    }
}

extension BrScriptletRule {
    public init(name: String, args: [String]) {
        self.init(name: name, args: args, includeDomains: [], excludeDomains: [])
    }
}

extension BrExtendedCssRule {
    public var styleCSS: String? { styleCss }

    public init(
        selector: String,
        includeDomains: [String] = [],
        excludeDomains: [String] = [],
        removeNode: Bool = false,
        styleCSS: String? = nil
    ) {
        self.init(
            selector: selector,
            includeDomains: includeDomains,
            excludeDomains: excludeDomains,
            removeNode: removeNode,
            styleCss: styleCSS
        )
    }
}

extension BrInjectedStyleRule {
    public init(selector: String, cssBody: String) {
        self.init(selector: selector, cssBody: cssBody, includeDomains: [], excludeDomains: [])
    }
}

extension BrAdvancedBlockingBundle {
    public var extendedCSS: [BrowserExtendedCSSRule] {
        get { extendedCss }
        set { extendedCss = newValue }
    }

    public var isEmpty: Bool {
        scriptlets.isEmpty && extendedCss.isEmpty && injectedStyles.isEmpty && !youtubeAdShieldEnabled
    }

    public init(
        scriptlets: [BrowserScriptletRule] = [],
        extendedCSS: [BrowserExtendedCSSRule] = [],
        injectedStyles: [BrowserInjectedStyleRule] = [],
        cosmeticExceptionDomains: [String] = [],
        youtubeAdShieldEnabled: Bool = true
    ) {
        self.init(
            scriptlets: scriptlets,
            extendedCss: extendedCSS,
            injectedStyles: injectedStyles,
            cosmeticExceptionDomains: cosmeticExceptionDomains,
            youtubeAdShieldEnabled: youtubeAdShieldEnabled
        )
    }
}

extension BrAdBlockCompilationResult {
    public typealias Stats = BrAdBlockCompilationStats
}

extension BrAdBlockCompilationStats {
    public var extendedCSSRules: Int64 {
        get { extendedCssRules }
        set { extendedCssRules = newValue }
    }

    public var totalActiveRules: Int {
        Int(networkBlockRules + networkExceptionRules + cosmeticRules + scriptletRules + extendedCssRules + injectedStyleRules)
    }

    public init(
        networkBlockRules: Int64 = 0,
        networkExceptionRules: Int64 = 0,
        cosmeticRules: Int64 = 0,
        scriptletRules: Int64 = 0,
        extendedCSSRules: Int64 = 0,
        injectedStyleRules: Int64 = 0,
        skippedRules: Int64 = 0
    ) {
        self.init(
            networkBlockRules: networkBlockRules,
            networkExceptionRules: networkExceptionRules,
            cosmeticRules: cosmeticRules,
            scriptletRules: scriptletRules,
            extendedCssRules: extendedCSSRules,
            injectedStyleRules: injectedStyleRules,
            skippedRules: skippedRules
        )
    }
}

// MARK: - ABP / uBO / Hosts -> WebKit Content Blocker & Advanced Rules Compiler (Rust-backed)

public enum BrowserAdBlockCompiler {
    public static let defaultMaxRulesPerChunk = 120_000
    public static let genericCosmeticBatchSize = 40

    public static func compile(
        sources: [BrowserAdBlockFilterSource],
        youtubeAdShieldEnabled: Bool = true,
        maxRulesPerChunk: Int = defaultMaxRulesPerChunk
    ) -> BrowserAdBlockCompilationResult {
        brAdblockCompile(
            sources: sources,
            youtubeAdShieldEnabled: youtubeAdShieldEnabled,
            maxRulesPerChunk: Int64(maxRulesPerChunk)
        )
    }

    public static func compileURLPatternToWebKitRegex(_ rawPattern: String) -> String? {
        brAdblockCompileUrlPattern(rawPattern: rawPattern)
    }

    public static func isValidWebKitURLFilter(_ filter: String) -> Bool {
        brAdblockIsValidWebkitUrlFilter(filter: filter)
    }

    public static func isValidStandardCSSSelector(_ selector: String) -> Bool {
        brAdblockIsValidStandardCssSelector(selector: selector)
    }

    public static func stableFNV1aHex(_ string: String) -> String {
        brAdblockStableFnv1aHex(input: string)
    }
}
