import Foundation
import VesperClient

/// Registry of all 71 native activity scenes (`68` unique definitions + `3` split aliases). The
/// scenes themselves live in the Rust client core (`rust/vesper-client/src/scenes/catalog`), ported
/// from the web's `activity-scene.tsx` and `globals.css`; this maps its records onto the Swift scene
/// model the renderer paints.
public enum ActivitySceneCatalog {
    public static let definitions: [ActivitySceneKind: ActivitySceneDefinition] = {
        var map: [ActivitySceneKind: ActivitySceneDefinition] = [:]
        for record in activitySceneDefinitions() {
            // A kind this build doesn't know yet (a newer core) has nothing to show it.
            guard let kind = ActivitySceneKind(rawValue: record.kind) else { continue }
            map[kind] = ActivitySceneDefinition(
                kind: kind,
                rootAnimation: record.rootAnimation.map(motionAnimation),
                nodes: record.nodes.map(sceneNode)
            )
        }
        return map
    }()

    public static func definition(for kind: ActivitySceneKind) -> ActivitySceneDefinition {
        let base = kind.resolvedScene
        return definitions[base] ?? ActivitySceneDefinition(kind: base, nodes: [])
    }

    // MARK: - Rust records → Swift scene model

    private static func sceneNode(_ node: ScNode) -> SceneNode {
        switch node {
        case let .rect(x, y, width, height, rx, ry, style):
            .rect(x: x, y: y, width: width, height: height, rx: rx, ry: ry, style: sceneStyle(style))
        case let .circle(cx, cy, r, style):
            .circle(cx: cx, cy: cy, r: r, style: sceneStyle(style))
        case let .ellipse(cx, cy, rx, ry, style):
            .ellipse(cx: cx, cy: cy, rx: rx, ry: ry, style: sceneStyle(style))
        case let .line(x1, y1, x2, y2, style):
            .line(x1: x1, y1: y1, x2: x2, y2: y2, style: sceneStyle(style))
        case let .polyline(points, style):
            .polyline(points: points.map { ScenePoint($0.x, $0.y) }, style: sceneStyle(style))
        case let .polygon(points, style):
            .polygon(points: points.map { ScenePoint($0.x, $0.y) }, style: sceneStyle(style))
        case let .path(d, style):
            .path(d: d, style: sceneStyle(style))
        case let .text(x, y, string, fontSize, fontWeight, anchor, fill, style):
            .text(
                x: x,
                y: y,
                string: string,
                fontSize: fontSize,
                fontWeight: Int(fontWeight),
                anchor: textAnchor(anchor),
                fill: colorToken(fill),
                style: sceneStyle(style)
            )
        case let .group(style, children):
            .group(style: sceneStyle(style), children: children.map(sceneNode))
        case let .viewport(x, y, width, height, children):
            .viewport(x: x, y: y, width: width, height: height, children: children.map(sceneNode))
        }
    }

    private static func sceneStyle(_ style: ScStyle) -> SceneStyle {
        SceneStyle(
            fill: style.fill.map(colorToken),
            fillOpacity: style.fillOpacity,
            stroke: style.stroke.map(colorToken),
            strokeOpacity: style.strokeOpacity,
            strokeWidth: style.strokeWidth,
            lineCap: lineCap(style.lineCap),
            lineJoin: lineJoin(style.lineJoin),
            dashArray: style.dashArray,
            pathLengthOne: style.pathLengthOne,
            opacity: style.opacity,
            baseDashOffset: style.baseDashOffset,
            baseTransform: motionTransform(style.baseTransform),
            transformOrigin: transformOrigin(style.transformOrigin),
            animation: style.animation.map(motionAnimation)
        )
    }

    private static func motionAnimation(_ animation: ScAnimation) -> MotionAnimation {
        MotionAnimation(
            name: animation.name,
            duration: animation.duration,
            delay: animation.delay,
            easing: motionEasing(animation.easing),
            direction: motionDirection(animation.direction),
            fillMode: motionFillMode(animation.fillMode),
            keyframes: animation.keyframes.map { keyframe in
                MotionKeyframe(
                    offset: keyframe.offset,
                    transform: keyframe.transform.map(motionTransform),
                    opacity: keyframe.opacity,
                    dashOffset: keyframe.dashOffset,
                    blur: keyframe.blur,
                    fill: keyframe.fill.map(colorToken)
                )
            }
        )
    }

    private static func motionTransform(_ t: ScTransform) -> MotionTransform {
        MotionTransform(tx: t.tx, ty: t.ty, rot: t.rot, sx: t.sx, sy: t.sy)
    }

    private static func motionEasing(_ easing: ScEasing) -> MotionEasing {
        switch easing {
        case .linear: .linear
        case .ease: .ease
        case .easeIn: .easeIn
        case .easeOut: .easeOut
        case .easeInOut: .easeInOut
        case let .cubicBezier(x1, y1, x2, y2): .cubicBezier(x1, y1, x2, y2)
        case let .steps(count): .steps(Int(count))
        }
    }

    private static func motionDirection(_ direction: ScDirection) -> MotionDirection {
        switch direction {
        case .normal: .normal
        case .reverse: .reverse
        case .alternate: .alternate
        case .alternateReverse: .alternateReverse
        }
    }

    private static func motionFillMode(_ fillMode: ScFillMode) -> MotionFillMode {
        switch fillMode {
        case .none: .none
        case .forwards: .forwards
        case .backwards: .backwards
        case .both: .both
        }
    }

    private static func colorToken(_ token: ScColorToken) -> SceneColorToken {
        switch token {
        case .accent: .accent
        case .stateDone: .stateDone
        case .stateProgress: .stateProgress
        case .text: .text
        case .textTertiary: .textTertiary
        case .surface: .surface
        case .surfaceRaised: .surfaceRaised
        case .surfaceSunken: .surfaceSunken
        case .borderSubtle: .borderSubtle
        case .borderStrong: .borderStrong
        }
    }

    private static func transformOrigin(_ origin: ScTransformOrigin) -> SceneTransformOrigin {
        switch origin {
        case .zero: .zero
        case .center: .center
        case .leftCenter: .leftCenter
        case .centerBottom: .centerBottom
        case .leftBottom: .leftBottom
        case let .point(x, y): .point(x: x, y: y)
        }
    }

    private static func lineCap(_ cap: ScLineCap) -> SceneLineCap {
        switch cap {
        case .butt: .butt
        case .round: .round
        case .square: .square
        }
    }

    private static func lineJoin(_ join: ScLineJoin) -> SceneLineJoin {
        switch join {
        case .miter: .miter
        case .round: .round
        case .bevel: .bevel
        }
    }

    private static func textAnchor(_ anchor: ScTextAnchor) -> SceneTextAnchor {
        switch anchor {
        case .start: .start
        case .middle: .middle
        case .end: .end
        }
    }
}
