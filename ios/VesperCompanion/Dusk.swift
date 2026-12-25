import SwiftUI
import UIKit
import VesperCore

/// Dusk, the desktop's palette, read from the shared token table (`vesper-client-shell`) so the
/// phone paints the same roles the GPUI app does. Every colour follows the system appearance and
/// Increase Contrast (secondary type and hairlines step up to full-strength roles).
enum Dusk {
    static let bg = role("bg")
    static let sidebar = role("bg-sidebar")
    static let panel = role("bg-panel")
    static let surface = role("surface")
    static let raised = role("surface-raised")
    static let sunken = role("surface-sunken")
    static let border = role("border", highContrast: "text-tertiary")
    static let line = role("border-subtle", highContrast: "border")
    static let hover = role("hover")
    static let selected = role("selected")
    static let text = role("text")
    static let muted = role("text-secondary", highContrast: "text")
    static let soft = role("text-tertiary", highContrast: "text-secondary")
    static let accent = role("accent")
    static let accentSoft = role("accent-soft")
    static let done = role("state-done")
    static let human = role("state-human")
    static let blocked = role("state-blocked")
    static let violet = role("brand-violet")
    static let pink = role("viz-7")
    /// The tinted fills behind done, needs-you and blocked chips.
    static let positive = mix("state-done", into: "surface", 0.16)
    static let caution = mix("state-human", into: "surface", 0.14)
    static let negative = mix("state-blocked", into: "surface", 0.14)

    /// The colour an artwork ink paints with: each names a shared palette token.
    static func ink(_ ink: ScArtInk) -> UIColor {
        uiRole(scArtworkInkToken(ink: ink))
    }

    /// Tab bar, navigation bar and window tint, set once before the first scene appears.
    static func applyChrome() {
        let nav = UINavigationBarAppearance()
        nav.configureWithDefaultBackground()
        nav.backgroundColor = UIColor(bg).withAlphaComponent(0.86)
        nav.titleTextAttributes = [.foregroundColor: UIColor(text)]
        nav.largeTitleTextAttributes = [.foregroundColor: UIColor(text)]
        UINavigationBar.appearance().standardAppearance = nav
        let edge = UINavigationBarAppearance()
        edge.configureWithTransparentBackground()
        edge.titleTextAttributes = nav.titleTextAttributes
        edge.largeTitleTextAttributes = nav.largeTitleTextAttributes
        UINavigationBar.appearance().scrollEdgeAppearance = edge
    }

    // MARK: - Resolution

    private static let tables: (dark: [String: String], light: [String: String]) = {
        let dusk = AppearancePreference(palette: "dusk")
        return (PaletteTokens.resolved(dusk, dark: true), PaletteTokens.resolved(dusk, dark: false))
    }()

    private static func rgba(_ token: String, dark: Bool) -> RGBA {
        let table = dark ? tables.dark : tables.light
        return table[token].flatMap(RGBA.init(hex:)) ?? RGBA(red: 0.5, green: 0.5, blue: 0.5)
    }

    private static func ui(_ c: RGBA) -> UIColor {
        UIColor(red: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
    }

    private static func uiRole(_ token: String, highContrast: String? = nil) -> UIColor {
        UIColor { traits in
            let dark = traits.userInterfaceStyle == .dark
            let name = traits.accessibilityContrast == .high ? (highContrast ?? token) : token
            return ui(rgba(name, dark: dark))
        }
    }

    private static func role(_ token: String, highContrast: String? = nil) -> Color {
        Color(uiColor: uiRole(token, highContrast: highContrast))
    }

    private static func mix(_ top: String, into base: String, _ weight: Double) -> Color {
        Color(uiColor: UIColor { traits in
            let dark = traits.userInterfaceStyle == .dark
            let (a, b) = (rgba(top, dark: dark), rgba(base, dark: dark))
            return UIColor(
                red: b.red + (a.red - b.red) * weight,
                green: b.green + (a.green - b.green) * weight,
                blue: b.blue + (a.blue - b.blue) * weight,
                alpha: 1
            )
        })
    }
}

extension View {
    /// A screen on the Dusk background: lists and scroll views drop their system backdrop.
    func duskScreen() -> some View {
        scrollContentBackground(.hidden)
            .background(Dusk.bg.ignoresSafeArea())
    }

    /// A Dusk card: raised surface, hairline border and the desktop's 12pt corners.
    func duskCard(radius: CGFloat = 12, fill: Color = Dusk.surface) -> some View {
        background(fill, in: RoundedRectangle(cornerRadius: radius, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: radius, style: .continuous)
                    .strokeBorder(Dusk.line, lineWidth: 1)
            )
    }
}
