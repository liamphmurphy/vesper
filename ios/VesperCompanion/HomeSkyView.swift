import SwiftUI
import UIKit
import VesperCore

/// Home's local-time landscape, the same seeded scene the desktop draws (`scSkyScene`): a glow
/// behind the sun or moon, stars outside the day, four hills, faded into the Dusk background on
/// the left and bottom. The scene is static, so SwiftUI only redraws it on resize, appearance or
/// phase changes. Phones crop the 900-wide canvas from the right, keeping the sun or moon in view;
/// the scene's own left fade keeps the greeting over it readable, so it isn't dimmed further.
struct HomeSkyView: View {
    let hour: Int

    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let scene = scSkyScene(phase: scSkyPhase(hour: Int8(clamping: hour)), dark: colorScheme == .dark)
        Canvas { ctx, size in
            // Fit the height; anchor the right edge so the orb stays on screen.
            let scale = size.height / scene.height
            ctx.translateBy(x: size.width - scene.width * scale, y: 0)
            ctx.scaleBy(x: scale, y: scale)
            Self.draw(scene, in: &ctx)
        }
        .accessibilityHidden(true)
    }

    private static func draw(_ scene: ScSkyScene, in ctx: inout GraphicsContext) {
        let rect = CGRect(x: 0, y: 0, width: scene.width, height: scene.height)
        let bg = Dusk.bg
        ctx.fill(Path(rect), with: .color(bg))
        ctx.fill(Path(rect), with: .radialGradient(
            Gradient(stops: [
                .init(color: rgb(scene.glowRgb), location: 0),
                .init(color: rgb(scene.haloRgb), location: 0.22),
                .init(color: Dusk.accent.opacity(0.43), location: 0.58),
                .init(color: bg, location: 1),
            ]),
            center: CGPoint(x: scene.glowX, y: scene.glowY),
            startRadius: 0,
            endRadius: scene.glowRadius
        ))
        var stars = Path()
        for star in scene.stars {
            stars.addEllipse(in: CGRect(x: star.x - star.r, y: star.y - star.r, width: star.r * 2, height: star.r * 2))
        }
        ctx.fill(stars, with: .color(.white.opacity(scene.starOpacity)))
        let orb = CGRect(
            x: scene.orbX - scene.orbRadius,
            y: scene.orbY - scene.orbRadius,
            width: scene.orbRadius * 2,
            height: scene.orbRadius * 2
        )
        ctx.fill(Path(ellipseIn: orb), with: .color(rgb(scene.orbRgb)))
        for hill in scene.hills {
            var ridge = Path()
            ridge.move(to: CGPoint(x: 0, y: scene.height))
            for (i, y) in hill.heights.enumerated() {
                ridge.addLine(to: CGPoint(x: Double(i) * hill.step, y: y))
            }
            ridge.addLine(to: CGPoint(x: scene.width, y: scene.height))
            ridge.closeSubpath()
            ctx.fill(ridge, with: .color(rgb(hill.colorRgb)))
        }
        ctx.fill(Path(rect), with: .linearGradient(
            Gradient(stops: [.init(color: bg, location: 0.12), .init(color: bg.opacity(0), location: 0.57)]),
            startPoint: .zero,
            endPoint: CGPoint(x: scene.width, y: 0)
        ))
        ctx.fill(Path(rect), with: .linearGradient(
            Gradient(stops: [.init(color: bg.opacity(0), location: 0.59), .init(color: bg, location: 1)]),
            startPoint: .zero,
            endPoint: CGPoint(x: 0, y: scene.height)
        ))
    }

    private static func rgb(_ hex: UInt32) -> Color {
        Color(
            .sRGB,
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255
        )
    }
}
