import SwiftUI
import VesperCore

/// Visual framing for `ActivitySceneView`, mirroring the desktop's `ActivitySceneStageStyle`.
enum ActivitySceneStageStyle: Equatable {
    /// A bordered card around the scene, for standalone use (lists, sheets, the Activity tab).
    case boxed
    /// The scene alone, no background.
    case bare
    /// The live card's lit mini-diorama: sunken fill, dot grid, an ambient bloom tinted by `tint`
    /// and a top hairline. With `fillWidth` the stage takes whatever size its container proposes.
    case diorama(tint: Color, ambientPulse: Bool = true, fillWidth: Bool = false)
}

/// The animated tool scene for an `ActivitySceneKind`, drawn by VesperCore's
/// `ActivitySceneRenderer` like the desktop's: an 800ms hold before switching scenes, a 240ms
/// crossfade with a scale settle, and a 600ms wind-down when the turn stops. Reduce Motion
/// shows each scene's still pose; the canvas stops ticking while off screen.
struct ActivitySceneView: View {
    let kind: ActivitySceneKind
    var stopping: Bool = false
    var width: CGFloat = 112
    var height: CGFloat = 54
    var stageStyle: ActivitySceneStageStyle = .boxed

    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var box = TransitionerBox()

    var body: some View {
        let palette: ActivityScenePalette = colorScheme == .dark ? .dark : .light

        Group {
            switch stageStyle {
            case .boxed:
                sceneCanvas(palette: palette)
                    .padding(.horizontal, 4)
                    .padding(.vertical, 3)
                    .frame(width: width, height: height)
                    .background(Color(sceneRGBA: palette.surfaceSunken), in: RoundedRectangle(cornerRadius: 9))
                    .overlay(
                        RoundedRectangle(cornerRadius: 9)
                            .stroke(Color(sceneRGBA: palette.borderSubtle), lineWidth: 1)
                    )
                    .clipShape(RoundedRectangle(cornerRadius: 9))

            case .bare:
                sceneCanvas(palette: palette)
                    .frame(width: width, height: height)

            case .diorama(let tint, let ambientPulse, let fillWidth):
                ZStack {
                    Color(sceneRGBA: palette.surfaceSunken)
                    ActivitySceneDotGrid(isDark: colorScheme == .dark)
                        .equatable()
                    ActivitySceneAmbientBloom(
                        tint: tint,
                        isDark: colorScheme == .dark,
                        pulsing: ambientPulse && !reduceMotion && !stopping
                    )
                    sceneCanvas(palette: palette)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 6)
                }
                .frame(
                    minWidth: fillWidth ? 0 : width,
                    maxWidth: fillWidth ? .infinity : width,
                    minHeight: fillWidth ? 0 : height,
                    maxHeight: .infinity
                )
                .overlay(alignment: .top) {
                    Rectangle()
                        .fill(Color.white.opacity(colorScheme == .dark ? 0.06 : 0.5))
                        .frame(height: 1)
                }
            }
        }
        .opacity(stopping ? 0.55 : 1)
        .saturation(stopping ? 0.15 : 1)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.6), value: stopping)
        .accessibilityHidden(true)
        .onChange(of: kind) { _, next in
            box.request(next, stopping: stopping, at: Date().timeIntervalSinceReferenceDate)
        }
        .onChange(of: stopping) { _, next in
            box.setStopping(next, kind: kind, at: Date().timeIntervalSinceReferenceDate)
        }
    }

    private func sceneCanvas(palette: ActivityScenePalette) -> some View {
        let transitions = box
        let shownKind = kind
        let isStopping = stopping
        return ActivitySceneCanvas { cg, size, time, live in
            // A still scene skips the transitioner: there is no crossfade to show, and a held
            // switch would otherwise wait for a frame that never comes.
            guard live else {
                ActivitySceneRenderer.render(shownKind, at: 0, palette: palette, reduceMotion: true, in: cg, size: size)
                return
            }
            let tr = transitions.advanced(kind: shownKind, stopping: isStopping, to: time)
            if let previous = tr.previous {
                let fade = tr.previousOpacity(at: time)
                if fade > 0.001 {
                    ActivitySceneRenderer.render(
                        previous,
                        at: tr.previousClock,
                        palette: palette,
                        opacity: fade,
                        contentScale: tr.previousScale(at: time),
                        in: cg,
                        size: size
                    )
                }
            }
            ActivitySceneRenderer.render(
                tr.current,
                at: tr.currentClock,
                palette: palette,
                opacity: tr.currentOpacity(at: time),
                contentScale: tr.currentScale(at: time),
                in: cg,
                size: size
            )
        }
    }

    /// Holds the scene transitioner across frames without re-rendering the view per tick.
    private final class TransitionerBox {
        private var transitioner: ActivitySceneTransitioner?

        func request(_ kind: ActivitySceneKind, stopping: Bool, at now: Double) {
            if transitioner == nil {
                transitioner = Self.make(kind, stopping: stopping, at: now)
            } else {
                transitioner?.request(kind, at: now)
            }
        }

        func setStopping(_ stopping: Bool, kind: ActivitySceneKind, at now: Double) {
            if transitioner == nil {
                transitioner = Self.make(kind, stopping: false, at: now)
            }
            transitioner?.setStopping(stopping, at: now)
        }

        func advanced(kind: ActivitySceneKind, stopping: Bool, to now: Double) -> ActivitySceneTransitioner {
            var tr = transitioner ?? Self.make(kind, stopping: stopping, at: now)
            tr.advance(to: now)
            transitioner = tr
            return tr
        }

        private static func make(_ kind: ActivitySceneKind, stopping: Bool, at now: Double) -> ActivitySceneTransitioner {
            var tr = ActivitySceneTransitioner(initial: kind, at: now)
            if stopping { tr.setStopping(true, at: now) }
            return tr
        }
    }
}

/// The diorama's faint architectural dot grid, one batched path that only redraws on resize.
private struct ActivitySceneDotGrid: View, Equatable {
    let isDark: Bool

    var body: some View {
        Canvas { ctx, size in
            let step: CGFloat = 10
            let cols = Int(size.width / step)
            let rows = Int(size.height / step)
            let offsetX = (size.width - CGFloat(cols) * step) * 0.5
            let offsetY = (size.height - CGFloat(rows) * step) * 0.5
            var dots = Path()
            for row in 0...rows {
                let y = offsetY + CGFloat(row) * step - 0.5
                for col in 0...cols {
                    let x = offsetX + CGFloat(col) * step - 0.5
                    dots.addEllipse(in: CGRect(x: x, y: y, width: 1, height: 1))
                }
            }
            ctx.fill(dots, with: .color((isDark ? Color.white : Color.black).opacity(isDark ? 0.045 : 0.04)))
        }
    }
}

/// The diorama's tinted ambient glow, pulsed by Core Animation rather than per-frame redraws.
private struct ActivitySceneAmbientBloom: View {
    let tint: Color
    let isDark: Bool
    let pulsing: Bool

    @State private var atPeak = false

    var body: some View {
        let peak = isDark ? 0.26 : 0.16
        let low: Double = isDark ? 0.18 / 0.26 : 0.11 / 0.16
        let resting: Double = isDark ? 0.208 / 0.26 : 0.1275 / 0.16

        EllipticalGradient(
            colors: [tint.opacity(peak), tint.opacity(peak * 0.32), .clear],
            center: .center,
            startRadiusFraction: 0.02,
            endRadiusFraction: 0.72
        )
        .opacity(pulsing ? (atPeak ? 1 : low) : resting)
        .animation(
            pulsing ? .easeInOut(duration: 2.15).repeatForever(autoreverses: true) : .default,
            value: atPeak
        )
        .onAppear { if pulsing { atPeak = true } }
        .onChange(of: pulsing) { _, active in atPeak = active }
    }
}

/// Width-driven split for the live card's `[stage, divider, telemetry]`: side by side from
/// `breakpoint` up (landscape, iPad), stacked with a full-width stage below it (iPhone portrait).
/// Deciding from the proposed width alone keeps one `ActivitySceneView` identity across rotation.
struct ActivitySceneStageSplitLayout: Layout {
    var breakpoint: CGFloat = 400
    var sideStageWidth: CGFloat = 136
    var minSideHeight: CGFloat = 76
    var stackedStageHeight: CGFloat = 72
    var dividerThickness: CGFloat = 1

    private func isStacked(_ width: CGFloat?) -> Bool {
        guard let width, width.isFinite else { return false }
        return width < breakpoint
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard subviews.count == 3 else { return .zero }
        let telemetry = subviews[2]
        if isStacked(proposal.width), let width = proposal.width {
            let telemetrySize = telemetry.sizeThatFits(ProposedViewSize(width: width, height: nil))
            return CGSize(width: width, height: stackedStageHeight + dividerThickness + telemetrySize.height)
        }
        let finiteWidth = proposal.width.flatMap { $0.isFinite ? $0 : nil }
        let telemetryWidth = finiteWidth.map { max(1, $0 - sideStageWidth - dividerThickness) }
        let telemetrySize = telemetry.sizeThatFits(ProposedViewSize(width: telemetryWidth, height: nil))
        return CGSize(
            width: finiteWidth ?? (sideStageWidth + dividerThickness + telemetrySize.width),
            height: max(minSideHeight, telemetrySize.height)
        )
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard subviews.count == 3 else { return }
        let (stage, divider, telemetry) = (subviews[0], subviews[1], subviews[2])

        if isStacked(bounds.width) {
            stage.place(
                at: bounds.origin,
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: stackedStageHeight)
            )
            divider.place(
                at: CGPoint(x: bounds.minX, y: bounds.minY + stackedStageHeight),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: dividerThickness)
            )
            let top = stackedStageHeight + dividerThickness
            telemetry.place(
                at: CGPoint(x: bounds.minX, y: bounds.minY + top),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: max(0, bounds.height - top))
            )
            return
        }

        stage.place(
            at: bounds.origin,
            anchor: .topLeading,
            proposal: ProposedViewSize(width: sideStageWidth, height: bounds.height)
        )
        divider.place(
            at: CGPoint(x: bounds.minX + sideStageWidth, y: bounds.minY),
            anchor: .topLeading,
            proposal: ProposedViewSize(width: dividerThickness, height: bounds.height)
        )
        let telemetryWidth = max(1, bounds.width - sideStageWidth - dividerThickness)
        let telemetryHeight = min(bounds.height, telemetry.sizeThatFits(ProposedViewSize(width: telemetryWidth, height: nil)).height)
        telemetry.place(
            at: CGPoint(
                x: bounds.minX + sideStageWidth + dividerThickness,
                y: bounds.minY + max(0, (bounds.height - telemetryHeight) * 0.5)
            ),
            anchor: .topLeading,
            proposal: ProposedViewSize(width: telemetryWidth, height: telemetryHeight)
        )
    }
}
