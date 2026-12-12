import CoreGraphics
import QuartzCore
import SwiftUI
import VesperCore

/// Animated harness characters drawn on a 64x64 grid for the chat composer's status strip and
/// usage button via `CADisplayLink` at native ProMotion refresh rates (120Hz active, 30Hz Low Power).
/// Reduce Motion, occluded/hidden hosts, backgrounded app (when idle), and Low Power Mode (when
/// idle) freeze the pose at t = 0 with no display link running.
struct HarnessCharacterView: View {
    typealias Kind = ScHarnessKind

    let kind: Kind
    let working: Bool
    var size: CGFloat = 24

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperWindowVisible) private var windowVisible

    /// nil for a harness without a character (the caller keeps the avatar).
    static func kind(for harness: String) -> Kind? {
        scHarnessKindForId(harness: harness)
    }

    nonisolated static func color(for kind: Kind) -> Color {
        Color(hex: scHarnessColorRgb(kind: kind))
    }

    var body: some View {
        let power = AppPowerState.shared
        let context = power.animationContext(
            reduceMotion: reduceMotion,
            windowVisible: windowVisible
        )
        let animate = AnimationPolicy.shouldAnimate(working: working, context: context)
        let frameRate = AnimationPolicy.displayLinkFrameRate(working: working, lowPowerMode: power.isLowPowerMode)
        let redrawToken: Int = {
            var hasher = Hasher()
            hasher.combine(kind)
            hasher.combine(working)
            return hasher.finalize()
        }()
        let characterKind = kind
        let isWorking = working

        DisplayLinkCanvasView(
            isAnimating: animate,
            frameRateProfile: frameRate,
            redrawToken: redrawToken
        ) { cg, canvasSize, timestamp in
            let frame = scHarnessCharacterFrame(
                kind: characterKind,
                working: isWorking,
                timeSec: animate ? timestamp : 0
            )
            let vb = CGFloat(frame.viewboxSize)
            let scale = min(canvasSize.width, canvasSize.height) / vb
            let dx = (canvasSize.width - vb * scale) * 0.5
            let dy = (canvasSize.height - vb * scale) * 0.5
            cg.saveGState()
            cg.translateBy(x: dx, y: dy)
            cg.scaleBy(x: scale, y: scale)
            HarnessFramePainter.paint(frame, in: cg)
            cg.restoreGState()
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

extension Color {
    init(hex: UInt32, opacity: Double = 1) {
        self.init(.sRGB, red: Double((hex >> 16) & 0xFF) / 255, green: Double((hex >> 8) & 0xFF) / 255,
                  blue: Double(hex & 0xFF) / 255, opacity: opacity)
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
