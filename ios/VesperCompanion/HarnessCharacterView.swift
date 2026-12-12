import CoreGraphics
import SwiftUI
import VesperCore

/// The harness characters (Claude Code's robot, Codex's comet, Antigravity's jet), drawn on the
/// same 64x64 grid and keyframes as the desktop's `HarnessCharacterView` via `vesper-client-scenes`
/// so they look and move alike on both. Working characters tap, streak or boost; idle ones breathe
/// and float. Motion pauses off screen and in the background, and Reduce Motion holds the t = 0 pose.
struct HarnessCharacterView: View {
    typealias Kind = ScHarnessKind

    let kind: Kind
    let working: Bool
    var size: CGFloat = 24

    /// A character acting out a persona state: the harness art has one working loop, so every
    /// work state (thinking, reading, coding, creating) runs it and idle or needs-you rests.
    init(kind: Kind, state: CharacterState, size: CGFloat = 24) {
        self.init(kind: kind, working: Self.isWorking(state), size: size)
    }

    init(kind: Kind, working: Bool, size: CGFloat = 24) {
        self.kind = kind
        self.working = working
        self.size = size
    }

    /// nil for a harness without a character (the caller keeps its avatar).
    static func kind(for harness: String) -> Kind? {
        scHarnessKindForId(harness: harness)
    }

    static func color(for kind: Kind) -> Color {
        let hex = scHarnessColorRgb(kind: kind)
        return Color(
            .sRGB,
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255
        )
    }

    static func isWorking(_ state: CharacterState) -> Bool {
        scHarnessIsWorking(state: state)
    }

    var body: some View {
        let characterKind = kind
        let isWorking = working
        ActivitySceneCanvas(animating: true, working: working) { cg, canvasSize, time, live in
            let frame = scHarnessCharacterFrame(
                kind: characterKind,
                working: isWorking,
                timeSec: live ? time : 0
            )
            let vb = CGFloat(frame.viewboxSize)
            let scale = min(canvasSize.width, canvasSize.height) / vb
            cg.saveGState()
            cg.translateBy(x: (canvasSize.width - vb * scale) * 0.5, y: (canvasSize.height - vb * scale) * 0.5)
            cg.scaleBy(x: scale, y: scale)
            HarnessFramePainter.paint(frame, in: cg)
            cg.restoreGState()
        }
        .frame(width: size, height: size)
    }
}

// MARK: - CoreGraphics Painter (Y-down 64x64 viewBox)

private enum HarnessFramePainter {
    private static func cgColor(_ hex: UInt32) -> CGColor {
        CGColor(
            srgbRed: CGFloat((hex >> 16) & 0xFF) / 255,
            green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255,
            alpha: 1
        )
    }

    private static func buildPath(_ ops: [ScHarnessPathOp]) -> CGPath {
        let path = CGMutablePath()
        for op in ops {
            switch op {
            case let .moveTo(x, y):
                path.move(to: CGPoint(x: x, y: y))
            case let .lineTo(x, y):
                path.addLine(to: CGPoint(x: x, y: y))
            case let .quadTo(cx, cy, x, y):
                path.addQuadCurve(to: CGPoint(x: x, y: y), control: CGPoint(x: cx, y: cy))
            case .close:
                path.closeSubpath()
            }
        }
        return path
    }

    static func paint(_ frame: ScHarnessFrame, in ctx: CGContext) {
        let pivotX = CGFloat(frame.pivotX)
        let pivotY = CGFloat(frame.pivotY)
        var alphaStack: [CGFloat] = [1]

        for cmd in frame.commands {
            switch cmd {
            case let .pushGroup(pose):
                let nextAlpha = (alphaStack.last ?? 1) * CGFloat(pose.opacity)
                alphaStack.append(nextAlpha)
                ctx.saveGState()
                ctx.translateBy(x: pose.tx, y: pose.ty)
                ctx.translateBy(x: pivotX, y: pivotY)
                ctx.rotate(by: pose.rotDeg * .pi / 180)
                ctx.scaleBy(x: pose.sx, y: pose.sy)
                ctx.translateBy(x: -pivotX, y: -pivotY)
                ctx.setAlpha(nextAlpha)

            case .popGroup:
                if alphaStack.count > 1 { alphaStack.removeLast() }
                ctx.restoreGState()

            case let .fillRoundedRect(x, y, w, h, r, colorRgb):
                ctx.setFillColor(cgColor(colorRgb))
                ctx.addPath(CGPath(
                    roundedRect: CGRect(x: x, y: y, width: w, height: h),
                    cornerWidth: r,
                    cornerHeight: r,
                    transform: nil
                ))
                ctx.fillPath()

            case let .fillEllipse(cx, cy, rx, ry, colorRgb):
                ctx.setFillColor(cgColor(colorRgb))
                ctx.fillEllipse(in: CGRect(x: cx - rx, y: cy - ry, width: rx * 2, height: ry * 2))

            case let .fillPath(ops, colorRgb):
                ctx.setFillColor(cgColor(colorRgb))
                ctx.addPath(buildPath(ops))
                ctx.fillPath()

            case let .strokePath(ops, colorRgb, width, roundCap):
                ctx.setStrokeColor(cgColor(colorRgb))
                ctx.setLineWidth(width)
                ctx.setLineCap(roundCap ? .round : .butt)
                ctx.addPath(buildPath(ops))
                ctx.strokePath()
            }
        }
    }
}
