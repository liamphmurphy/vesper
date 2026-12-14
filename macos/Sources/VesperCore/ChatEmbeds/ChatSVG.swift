import Foundation
import VesperClient

/// The colours every chat visual shares (lib/chat-svg.ts `VizPalette`): agent-written SVGs name them
/// as `var(--viz-*)`, swapped for real colours before drawing because an image can't see the page's
/// CSS; Mermaid is themed with them. Read from the page's `--viz-*` tokens like `useVizPalette`.
public typealias VizPalette = EmVizPalette

extension VizPalette {
    /// lib/chat-svg.ts `VIZ_LIGHT`.
    public static let light = emVizPaletteLight()

    /// lib/chat-svg.ts `VIZ_DARK`.
    public static let dark = emVizPaletteDark()

    /// The page's palette from its tokens, falling back per colour to the mode's defaults.
    public init(theme: ThemeTokens) {
        let fallback = theme.mode == .dark ? VizPalette.dark : VizPalette.light
        let pick = { (name: String, value: String) in theme.colors["viz-\(name)"].flatMap { RGBA(hex: $0) != nil ? $0 : nil } ?? value }
        self.init(
            surface: pick("surface", fallback.surface), panel: pick("panel", fallback.panel), ink: pick("ink", fallback.ink),
            muted: pick("muted", fallback.muted), line: pick("line", fallback.line), grid: pick("grid", fallback.grid),
            series: fallback.series.enumerated().map { pick(String($0.offset + 1), $0.element) }
        )
    }

    /// A stable string naming these colours, for cache keys.
    public var fingerprint: String { emVizPaletteFingerprint(palette: self) }

    /// Whether the surface is dark (mermaid-fence.tsx's `darkMode`: white reads better on it than black).
    public var isDark: Bool { emVizPaletteIsDark(palette: self) }
}

/// Ports of lib/chat-svg.ts: svg-image and svg-steps fences, themed and split into frames. Keep the
/// two in step.
public enum ChatSVG {
    public static let namespace = "http://www.w3.org/2000/svg"
    /// lib/chat-svg.ts `MAX_STEPS`.
    public static let maxSteps = 12

    /// A self-contained copy for downloads and the Library, readable wherever it ends up (`exportSvg`).
    public static func export(_ source: String, palette: VizPalette = .light) -> String {
        emSvgExport(source: source, palette: palette)
    }

    // MARK: Step-throughs

    /// A step-through fence: the SVG, then one numbered caption per step (`parseStepsFence`).
    public static func parseStepsFence(_ code: String) -> (svg: String, captions: [String]) {
        let parsed = emSvgParseStepsFence(code: code)
        return (parsed.svg, parsed.captions)
    }

    struct StepValue: Equatable {
        var value: String
        var from: Int
        /// nil: to the end.
        var to: Int?
    }

    /// The distinct `data-step` values, in order of first use, that parse as "N" or "N-M".
    static func stepValues(_ source: String) -> [StepValue] {
        emSvgStepValues(source: source).map {
            StepValue(value: $0.value, from: Int($0.from), to: $0.to.map(Int.init))
        }
    }

    /// How many frames a step-through has (`stepCount`): the captions or the highest step, at most 12.
    public static func stepCount(_ source: String, captions: [String]) -> Int {
        Int(emSvgStepCount(source: source, captions: captions))
    }

    /// Frame `step` (from 1): elements outside it hidden with CSS, so a frame is still just an image.
    public static func stepFrame(_ source: String, step: Int) -> String {
        emSvgStepFrame(source: source, step: Int64(step))
    }

    // MARK: Size

    /// The size an `<img>` gives an SVG, in CSS pixels: its `width`/`height` when they're plain numbers
    /// (or px), the missing one from the `viewBox`'s ratio, else the `viewBox` itself, else 300×150.
    /// Clamped to `limit` keeping the ratio, so one huge document can't make a huge render.
    public static func intrinsicSize(_ source: String, limit: Double = 4096) -> (width: Double, height: Double) {
        let size = emSvgIntrinsicSize(source: source, limit: limit)
        return (size.width, size.height)
    }
}
