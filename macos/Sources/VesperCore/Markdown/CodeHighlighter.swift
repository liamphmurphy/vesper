import Foundation
import VesperClient

/// One highlighted token with paired colours for the light and dark themes ("#RRGGBB").
public struct CodeToken: Sendable, Equatable {
    public var content: String
    public var light: String?
    public var dark: String?

    public init(content: String, light: String?, dark: String?) {
        self.content = content
        self.light = light
        self.dark = dark
    }
}

/// Native Rust (`syntect`) syntax highlighter exposed through `VesperClient`, running off the main
/// thread inside an actor with a bounded LRU cache.
public actor CodeHighlighter {
    public static let shared = CodeHighlighter()

    /// Retained for source compatibility with callers that inspect load failures; always nil for
    /// the compiled-in Rust highlighter.
    public private(set) var loadError: String?
    private var cache: [Key: [[CodeToken]]] = [:]
    private var cacheOrder: [Key] = []
    private var cacheBytes = 0
    private static let cacheLimit = 200
    private static let maxCacheBytes = 4 * 1024 * 1024

    /// Safety caps to keep highlighting fast and bounded on large diffs and minified files;
    /// inputs beyond these limits fall back cleanly to plain monospace text.
    public static let maxHighlightBytes = 128 * 1024
    public static let maxHighlightLines = 2_500
    public static let maxLineLength = 4_000

    private struct Key: Hashable {
        var code: String
        var language: String
    }

    /// `scriptURL` is ignored and kept only for source compatibility.
    public init(scriptURL: URL? = nil) {
        _ = scriptURL
    }

    /// Returns false for empty, oversized, or minified inputs exceeding the safety caps.
    public static func canHighlight(_ code: String) -> Bool {
        hlCanHighlight(code: code)
    }

    /// Tokens for each line of `code` (lines split on "\n", highlighted as one snippet so
    /// multi-line strings and comments work), or nil for an unsupported language or oversized
    /// input. Results are cached per (code, language); both themes' colours come back at once, so
    /// the mode needs no key.
    public func highlight(_ code: String, language: String) -> [[CodeToken]]? {
        guard Self.canHighlight(code) else { return nil }
        let key = Key(code: code, language: language)
        if let hit = cache[key] { return hit }
        guard let lines = hlHighlightCode(code: code, language: language) else { return nil }
        let tokens: [[CodeToken]] = lines.map { line in
            line.tokens.map { t in CodeToken(content: t.content, light: t.light, dark: t.dark) }
        }
        remember(key, tokens)
        return tokens
    }

    /// The 26 canonical language IDs supported by the highlighter (as `MarkdownSource.language(fromFence:)` returns).
    public func languages() -> [String] {
        hlSupportedLanguages()
    }

    private func remember(_ key: Key, _ tokens: [[CodeToken]]) {
        if cache[key] == nil {
            cacheOrder.append(key)
            cacheBytes += key.code.utf8.count
        }
        cache[key] = tokens
        while cacheOrder.count > Self.cacheLimit || (cacheBytes > Self.maxCacheBytes && cacheOrder.count > 1) {
            let evicted = cacheOrder.removeFirst()
            cache[evicted] = nil
            cacheBytes = max(0, cacheBytes - evicted.code.utf8.count)
        }
    }
}

/// The palette colours code tokens are drawn in: the page's chart colours (`--viz-*`), as
/// `useVizPalette` reads them, with lib/chat-svg.ts's defaults.
public struct CodePalette: Sendable, Equatable {
    public var ink: String
    public var muted: String
    /// `--viz-1` … `--viz-8`.
    public var series: [String]

    public init(ink: String, muted: String, series: [String]) {
        self.ink = ink
        self.muted = muted
        self.series = series
    }

    /// lib/chat-svg.ts `VIZ_LIGHT` / `VIZ_DARK`.
    public static let light = CodePalette(ink: "#17151F", muted: "#55526A", series: ["#2A78D6", "#EB6834", "#1BAF7A", "#EDA100", "#E87BA4", "#008300", "#6250D6", "#E34948"])
    public static let dark = CodePalette(ink: "#EEEDF3", muted: "#A4A1B3", series: ["#3987E5", "#D95926", "#199E70", "#C98500", "#D55181", "#008300", "#9085E9", "#E66767"])

    /// The page's palette from its tokens, falling back per colour to the mode's defaults.
    public init(theme: ThemeTokens) {
        let fallback = theme.mode == .dark ? CodePalette.dark : CodePalette.light
        let pick = { (name: String, value: String) in theme.colors["viz-\(name)"].flatMap { RGBA(hex: $0) != nil ? $0 : nil } ?? value }
        self.init(
            ink: pick("ink", fallback.ink),
            muted: pick("muted", fallback.muted),
            series: fallback.series.enumerated().map { pick(String($0.offset + 1), $0.element) }
        )
    }

    /// web/lib/code-colors.ts `tokenColor`: token colour re-hued onto the palette, greys to ink or muted.
    public func color(for source: String?) -> String {
        guard let source, source.count == 7, let rgba = RGBA(hex: source) else { return ink }
        let (h, s, l) = Self.hsl(rgba)
        if s < 0.2 { return l < 0.65 ? muted : ink }
        let slot = h < 15 || h >= 345 ? 7 : h < 45 ? 1 : h < 75 ? 3 : h < 160 ? 2 : h < 195 ? 5 : h < 255 ? 0 : h < 290 ? 6 : 4
        return slot < series.count ? series[slot] : ink
    }

    /// lib/persona-ui.ts `hexToHsl`.
    static func hsl(_ c: RGBA) -> (h: Double, s: Double, l: Double) {
        let maxC = max(c.red, c.green, c.blue)
        let minC = min(c.red, c.green, c.blue)
        let l = (maxC + minC) / 2
        let d = maxC - minC
        if d == 0 { return (0, 0, l) }
        let denom = 1 - abs(2 * l - 1)
        let s = denom > 0 ? d / denom : 0
        var h: Double
        if maxC == c.red { h = ((c.green - c.blue) / d).truncatingRemainder(dividingBy: 6) }
        else if maxC == c.green { h = (c.blue - c.red) / d + 2 }
        else { h = (c.red - c.green) / d + 4 }
        h *= 60
        if h < 0 { h += 360 }
        return (h, s, l)
    }
}
