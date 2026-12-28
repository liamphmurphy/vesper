import Foundation
import VesperClient

/// The palette colours code tokens are drawn in: the page's chart colours (`--viz-*`), as
/// `useVizPalette` reads them, with lib/chat-svg.ts's defaults.
extension CodePalette {
    public static let light = CodePalette(ink: "#17151F", muted: "#55526A", series: ["#2A78D6", "#EB6834", "#1BAF7A", "#EDA100", "#E87BA4", "#008300", "#6250D6", "#E34948"])
    public static let dark = CodePalette(ink: "#EEEDF3", muted: "#A4A1B3", series: ["#3987E5", "#D95926", "#199E70", "#C98500", "#D55181", "#008300", "#9085E9", "#E66767"])
    public init(theme: ThemeTokens) {
        let fallback = theme.mode == .dark ? CodePalette.dark : CodePalette.light
        let pick = { (name: String, value: String) in theme.colors["viz-\(name)"].flatMap { RGBA(hex: $0) != nil ? $0 : nil } ?? value }
        self.init(
            ink: pick("ink", fallback.ink),
            muted: pick("muted", fallback.muted),
            series: fallback.series.enumerated().map { pick(String($0.offset + 1), $0.element) }
        )
    }
    public func color(for source: String?) -> String {
        guard let source, source.count == 7, let rgba = RGBA(hex: source) else { return ink }
        let (h, s, l) = Self.hsl(rgba)
        if s < 0.2 { return l < 0.65 ? muted : ink }
        let slot = h < 15 || h >= 345 ? 7 : h < 45 ? 1 : h < 75 ? 3 : h < 160 ? 2 : h < 195 ? 5 : h < 255 ? 0 : h < 290 ? 6 : 4
        return slot < series.count ? series[slot] : ink
    }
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
