import CoreGraphics
import SwiftUI
import UIKit
import VesperCore

/// The desktop's activity artwork for a tool kind, painted from `vesper-client-scenes`' shared
/// catalog (`scArtworkFrame`) so the phone shows the same 70 scenes and motion as the GPUI app.
/// Switching kinds holds the current scene briefly, then crossfades with a small scale settle, on
/// the shared transitioner clock. Reduce Motion, Low Power idle and off-screen canvases hold each
/// scene's still drawing. Kinds without art (generic thinking) draw nothing: callers check
/// `ArtworkStage.hasArt` and leave the slot out.
struct ArtworkStage: View {
    let kind: ActivitySceneKind
    var stopping: Bool = false

    @State private var clock = Clock()

    static func hasArt(_ kind: ActivitySceneKind) -> Bool {
        scArtworkHasScene(kind: kind.rawValue)
    }

    var body: some View {
        let clock = clock
        let shown = kind.rawValue
        ActivitySceneCanvas(animating: !stopping, working: true) { cg, size, time, live in
            let layers = live
                ? clock.layers(for: shown, at: time)
                : [ScArtLayer(kind: shown, clock: nil, opacity: 1, scale: 1)]
            ArtworkPainter.paint(scArtworkFrame(layers: layers), in: cg, size: size)
        }
        .aspectRatio(2, contentMode: .fit)
        .opacity(stopping ? 0.55 : 1)
        .saturation(stopping ? 0.15 : 1)
        .accessibilityHidden(true)
    }

    /// Holds the shared transitioner between frames without invalidating the view per tick.
    final class Clock {
        private var state: ScTransitionerState?

        func layers(for kind: String, at now: Double) -> [ScArtLayer] {
            var next = state.map { scTransitionerRequest(state: $0, kind: kind, now: now) }
                ?? scTransitionerInit(initial: kind, now: now)
            let frame = scTransitionerAdvanceFrame(state: next, now: now)
            next = frame.state
            state = next
            var layers: [ScArtLayer] = []
            if let previous = next.previous {
                layers.append(ScArtLayer(
                    kind: previous,
                    clock: next.previousClock,
                    opacity: frame.previousOpacity,
                    scale: frame.previousScale
                ))
            }
            layers.append(ScArtLayer(
                kind: next.current,
                clock: next.currentClock,
                opacity: frame.currentOpacity,
                scale: frame.currentScale
            ))
            return layers
        }
    }
}

/// Draws an `ScArtFrame` (stage units, Y down) centred and scaled to fit `size`.
enum ArtworkPainter {
    static func paint(_ frame: ScArtFrame, in cg: CGContext, size: CGSize) {
        let scale = min(size.width / frame.width, size.height / frame.height)
        cg.saveGState()
        cg.translateBy(x: (size.width - frame.width * scale) / 2, y: (size.height - frame.height * scale) / 2)
        cg.scaleBy(x: scale, y: scale)
        cg.setLineCap(.round)
        cg.setLineJoin(.round)
        // Group opacity composites the whole group, so overlapping strokes and fills don't show
        // through each other; a layer is only opened when the group is actually translucent.
        var layered: [Bool] = []
        for command in frame.commands {
            switch command {
            case let .pushGroup(m, opacity):
                cg.saveGState()
                cg.concatenate(CGAffineTransform(a: m.a, b: m.b, c: m.c, d: m.d, tx: m.tx, ty: m.ty))
                let translucent = opacity < 0.999
                if translucent {
                    cg.setAlpha(opacity)
                    cg.beginTransparencyLayer(auxiliaryInfo: nil)
                }
                layered.append(translucent)
            case .popGroup:
                if layered.popLast() == true { cg.endTransparencyLayer() }
                cg.restoreGState()
            case let .path(commands, paint):
                draw(path(commands), paint, in: cg)
            case let .circle(cx, cy, r, paint):
                draw(CGPath(ellipseIn: CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2), transform: nil), paint, in: cg)
            case let .rect(x, y, width, height, radius, paint):
                let rect = CGRect(x: x, y: y, width: width, height: height)
                let r = min(radius, width / 2, height / 2)
                draw(CGPath(roundedRect: rect, cornerWidth: r, cornerHeight: r, transform: nil), paint, in: cg)
            }
        }
        cg.restoreGState()
    }

    private static func draw(_ path: CGPath, _ paint: ScArtPaint, in cg: CGContext) {
        if let fill = paint.fill {
            cg.setFillColor(Dusk.ink(fill).cgColor)
            cg.addPath(path)
            cg.fillPath()
        }
        if let stroke = paint.stroke, paint.strokeWidth > 0 {
            cg.setStrokeColor(Dusk.ink(stroke).cgColor)
            cg.setLineWidth(paint.strokeWidth)
            cg.addPath(path)
            cg.strokePath()
        }
    }

    private static func path(_ commands: [ScPathCommand]) -> CGPath {
        let path = CGMutablePath()
        for command in commands {
            switch command {
            case let .moveTo(x, y): path.move(to: CGPoint(x: x, y: y))
            case let .lineTo(x, y): path.addLine(to: CGPoint(x: x, y: y))
            case let .quadTo(cx, cy, x, y): path.addQuadCurve(to: CGPoint(x: x, y: y), control: CGPoint(x: cx, y: cy))
            case let .cubicTo(c1x, c1y, c2x, c2y, x, y):
                path.addCurve(to: CGPoint(x: x, y: y), control1: CGPoint(x: c1x, y: c1y), control2: CGPoint(x: c2x, y: c2y))
            case .close: path.closeSubpath()
            }
        }
        return path
    }
}

/// Width-driven split for the live card's `[stage, divider, telemetry]`: side by side from
/// `breakpoint` up (landscape, iPad), stacked with a full-width stage below it (iPhone portrait).
/// Deciding from the proposed width alone keeps one `ArtworkStage` identity across rotation.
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
