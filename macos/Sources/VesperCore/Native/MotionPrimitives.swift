import Foundation
import VesperClient

/// Affine components of a CSS `transform` (`translate`, `rotate`, `scale`) before pivot application.
public struct MotionTransform: Sendable, Equatable {
    public var tx: Double
    public var ty: Double
    public var rot: Double
    public var sx: Double
    public var sy: Double

    public static let identity = MotionTransform()

    public init(tx: Double = 0, ty: Double = 0, rot: Double = 0, sx: Double = 1, sy: Double = 1) {
        self.tx = tx
        self.ty = ty
        self.rot = rot
        self.sx = sx
        self.sy = sy
    }

    init(_ sc: ScTransform) {
        self.tx = sc.tx
        self.ty = sc.ty
        self.rot = sc.rot
        self.sx = sc.sx
        self.sy = sc.sy
    }

    var scTransform: ScTransform {
        ScTransform(tx: tx, ty: ty, rot: rot, sx: sx, sy: sy)
    }

    public func mixed(with other: MotionTransform, _ f: Double) -> MotionTransform {
        MotionTransform(scMotionTransformMix(a: scTransform, b: other.scTransform, f: f))
    }
}

/// Full animated property state resolved for a scene node at a point in time.
public struct MotionPose: Sendable, Equatable {
    public var tx: Double
    public var ty: Double
    public var rot: Double
    public var sx: Double
    public var sy: Double
    public var opacity: Double
    public var dashOffset: Double
    public var blur: Double
    public var fillOverride: RGBA?

    public init(
        tx: Double = 0,
        ty: Double = 0,
        rot: Double = 0,
        sx: Double = 1,
        sy: Double = 1,
        opacity: Double = 1,
        dashOffset: Double = 0,
        blur: Double = 0,
        fillOverride: RGBA? = nil
    ) {
        self.tx = tx
        self.ty = ty
        self.rot = rot
        self.sx = sx
        self.sy = sy
        self.opacity = opacity
        self.dashOffset = dashOffset
        self.blur = blur
        self.fillOverride = fillOverride
    }

    public init(
        transform: MotionTransform,
        opacity: Double = 1,
        dashOffset: Double = 0,
        blur: Double = 0,
        fillOverride: RGBA? = nil
    ) {
        self.tx = transform.tx
        self.ty = transform.ty
        self.rot = transform.rot
        self.sx = transform.sx
        self.sy = transform.sy
        self.opacity = opacity
        self.dashOffset = dashOffset
        self.blur = blur
        self.fillOverride = fillOverride
    }

    init(_ sc: ScMotionPose) {
        self.tx = sc.tx
        self.ty = sc.ty
        self.rot = sc.rot
        self.sx = sc.sx
        self.sy = sc.sy
        self.opacity = sc.opacity
        self.dashOffset = sc.dashOffset
        self.blur = sc.blur
        self.fillOverride = sc.fillOverride
    }

    var scPose: ScMotionPose {
        ScMotionPose(
            tx: tx,
            ty: ty,
            rot: rot,
            sx: sx,
            sy: sy,
            opacity: opacity,
            dashOffset: dashOffset,
            blur: blur,
            fillOverride: fillOverride
        )
    }

    public var transform: MotionTransform {
        MotionTransform(tx: tx, ty: ty, rot: rot, sx: sx, sy: sy)
    }
}

/// CSS animation timing functions used across `globals.css`.
public enum MotionEasing: Sendable, Equatable {
    case linear
    case ease
    case easeIn
    case easeOut
    case easeInOut
    case cubicBezier(Double, Double, Double, Double)
    case steps(Int)

    /// Matches `--motion-ease: cubic-bezier(0.16, 1, 0.3, 1)` in `globals.css`.
    public static let motionEase = MotionEasing.cubicBezier(0.16, 1, 0.3, 1)

    var scEasing: ScEasing {
        switch self {
        case .linear: .linear
        case .ease: .ease
        case .easeIn: .easeIn
        case .easeOut: .easeOut
        case .easeInOut: .easeInOut
        case let .cubicBezier(x1, y1, x2, y2): .cubicBezier(x1: x1, y1: y1, x2: x2, y2: y2)
        case let .steps(count): .steps(count: Int64(count))
        }
    }

    /// Normalized CSS timing function string for parity checks against `protocol/activity-scenes/fixtures.json`.
    public var cssName: String {
        scMotionEasingCssName(easing: scEasing)
    }

    public func apply(_ rawX: Double) -> Double {
        scMotionEasingApply(easing: scEasing, rawX: rawX)
    }
}

public enum MotionDirection: String, Sendable, Equatable {
    case normal
    case reverse
    case alternate
    case alternateReverse = "alternate-reverse"

    var scDirection: ScDirection {
        switch self {
        case .normal: .normal
        case .reverse: .reverse
        case .alternate: .alternate
        case .alternateReverse: .alternateReverse
        }
    }
}

public enum MotionFillMode: String, Sendable, Equatable {
    case none
    case forwards
    case backwards
    case both

    var scFillMode: ScFillMode {
        switch self {
        case .none: .none
        case .forwards: .forwards
        case .backwards: .backwards
        case .both: .both
        }
    }
}

/// One CSS keyframe stop (`0...1`) setting zero or more animated property channels.
public struct MotionKeyframe: Sendable, Equatable {
    public var offset: Double
    public var transform: MotionTransform?
    public var opacity: Double?
    public var dashOffset: Double?
    public var blur: Double?
    public var fill: SceneColorToken?

    public init(
        offset: Double,
        transform: MotionTransform? = nil,
        opacity: Double? = nil,
        dashOffset: Double? = nil,
        blur: Double? = nil,
        fill: SceneColorToken? = nil
    ) {
        self.offset = offset
        self.transform = transform
        self.opacity = opacity
        self.dashOffset = dashOffset
        self.blur = blur
        self.fill = fill
    }

    var scKeyframe: ScKeyframe {
        ScKeyframe(
            offset: offset,
            transform: transform?.scTransform,
            opacity: opacity,
            dashOffset: dashOffset,
            blur: blur,
            fill: fill?.scColorToken
        )
    }

    /// Builds a keyframe; specifying any transform component (or `identityTransform: true`) populates `transform`.
    public static func at(
        _ offset: Double,
        tx: Double? = nil,
        ty: Double? = nil,
        rot: Double? = nil,
        sx: Double? = nil,
        sy: Double? = nil,
        scale: Double? = nil,
        identityTransform: Bool = false,
        opacity: Double? = nil,
        dashOffset: Double? = nil,
        blur: Double? = nil,
        fill: SceneColorToken? = nil
    ) -> MotionKeyframe {
        let hasTransform = identityTransform || tx != nil || ty != nil || rot != nil || sx != nil || sy != nil || scale != nil
        let transform: MotionTransform? = hasTransform
            ? MotionTransform(
                tx: tx ?? 0,
                ty: ty ?? 0,
                rot: rot ?? 0,
                sx: scale ?? sx ?? 1,
                sy: scale ?? sy ?? 1
            )
            : nil
        return MotionKeyframe(
            offset: offset,
            transform: transform,
            opacity: opacity,
            dashOffset: dashOffset,
            blur: blur,
            fill: fill
        )
    }
}

/// A CSS `@keyframes` animation binding (`duration`, `delay`, `easing`, `direction`, `fillMode`, and stops).
public struct MotionAnimation: Sendable, Equatable {
    public var name: String
    public var duration: Double
    public var delay: Double
    public var easing: MotionEasing
    public var direction: MotionDirection
    public var fillMode: MotionFillMode
    public var keyframes: [MotionKeyframe]

    public init(
        name: String,
        duration: Double,
        delay: Double = 0,
        easing: MotionEasing = .ease,
        direction: MotionDirection = .normal,
        alternate: Bool = false,
        fillMode: MotionFillMode = .none,
        keyframes: [MotionKeyframe]
    ) {
        self.name = name
        self.duration = duration
        self.delay = delay
        self.easing = easing
        self.direction = alternate ? .alternate : direction
        self.fillMode = fillMode
        self.keyframes = keyframes.sorted { $0.offset < $1.offset }
    }

    var scAnimation: ScAnimation {
        ScAnimation(
            name: name,
            duration: duration,
            delay: delay,
            easing: easing.scEasing,
            direction: direction.scDirection,
            fillMode: fillMode.scFillMode,
            keyframes: keyframes.map(\.scKeyframe)
        )
    }

    public func delayed(by seconds: Double) -> MotionAnimation {
        var copy = self
        copy.delay = seconds
        return copy
    }

    public func withDuration(_ seconds: Double) -> MotionAnimation {
        var copy = self
        copy.duration = seconds
        return copy
    }

    /// Sorted unique keyframe stops in CSS percentage (`0...100`) for parity assertions.
    public var keyframeStopsPercent: [Double] {
        scMotionKeyframeStopsPercent(keyframes: keyframes.map(\.scKeyframe))
    }

    /// Normalized `0...1` progress inside the keyframe timeline at virtual clock `t`, or `nil` when inactive during positive delay.
    public func phase(at t: Double) -> Double? {
        scMotionAnimationPhase(animation: scAnimation, t: t)
    }

    /// Evaluates the pose at virtual clock `t` using CSS per-property channel interpolation.
    public func pose(
        at t: Double,
        base: MotionPose = MotionPose(),
        baseFill: RGBA? = nil,
        palette: ActivityScenePalette? = nil
    ) -> MotionPose {
        MotionPose(
            scMotionAnimationPose(
                animation: scAnimation,
                t: t,
                base: base.scPose,
                baseFill: baseFill,
                palette: palette?.scPalette
            )
        )
    }
}

/// Pure state machine matching `activity-scene.tsx`'s hold (`800ms`), crossfade (`240ms`),
/// and stop wind-down (`600ms`) timings.
public struct ActivitySceneTransitioner: Sendable, Equatable {
    /// Minimum time a scene stays visible before switching (`HOLD_MS = 800`).
    public static let holdDuration: Double = 0.8
    /// Crossfade duration between outgoing and incoming scenes (`FADE_MS = 240`).
    public static let fadeDuration: Double = 0.24
    /// Duration to coast virtual animation rate linearly to 0 when stopping (`WIND_DOWN_MS = 600`).
    public static let windDownDuration: Double = 0.6

    private var state: ScTransitionerState

    public var current: ActivitySceneKind { ActivitySceneKind(rawValue: state.current) ?? .thinking }
    public var previous: ActivitySceneKind? { state.previous.flatMap(ActivitySceneKind.init(rawValue:)) }
    public var pending: ActivitySceneKind? { state.pending.flatMap(ActivitySceneKind.init(rawValue:)) }
    public var shownAt: Double { state.shownAt }
    public var fadeStartedAt: Double? { state.fadeStartedAt }
    public var currentClock: Double { state.currentClock }
    public var previousClock: Double { state.previousClock }
    public var isStopping: Bool { state.isStopping }
    public var windDownStartedAt: Double? { state.windDownStartedAt }
    public var lastTickAt: Double { state.lastTickAt }

    public init(initial: ActivitySceneKind, at now: Double = 0) {
        self.state = scTransitionerInit(initial: initial.rawValue, now: now)
    }

    public mutating func request(_ kind: ActivitySceneKind, at now: Double) {
        state = scTransitionerRequest(state: state, kind: kind.rawValue, now: now)
    }

    public mutating func setStopping(_ stopping: Bool, at now: Double) {
        state = scTransitionerSetStopping(state: state, stopping: stopping, now: now)
    }

    public mutating func advance(to now: Double) {
        state = scTransitionerAdvance(state: state, now: now)
    }

    /// Advances to `now` and returns all four crossfade blend values in a single FFI round-trip.
    public mutating func advanceFrame(to now: Double) -> (
        currentOpacity: Double,
        currentScale: Double,
        previousOpacity: Double,
        previousScale: Double
    ) {
        let frame = scTransitionerAdvanceFrame(state: state, now: now)
        state = frame.state
        return (
            currentOpacity: frame.currentOpacity,
            currentScale: frame.currentScale,
            previousOpacity: frame.previousOpacity,
            previousScale: frame.previousScale
        )
    }

    /// Playback speed in `0...1` at wall time `now`.
    public func playbackRate(at now: Double) -> Double {
        scTransitionerPlaybackRate(state: state, now: now)
    }

    /// Opacity `0...1` of the incoming `current` layer at wall time `now`.
    public func currentOpacity(at now: Double) -> Double {
        scTransitionerCurrentOpacity(state: state, now: now)
    }

    /// Opacity `0...1` of the outgoing `previous` layer at wall time `now`.
    public func previousOpacity(at now: Double) -> Double {
        scTransitionerPreviousOpacity(state: state, now: now)
    }

    /// Subtle scale settle (`0.95 -> 1.0`) for the incoming `current` layer during crossfade.
    public func currentScale(at now: Double) -> Double {
        scTransitionerCurrentScale(state: state, now: now)
    }

    /// Subtle scale recede (`1.0 -> 0.98`) for the outgoing `previous` layer during crossfade.
    public func previousScale(at now: Double) -> Double {
        scTransitionerPreviousScale(state: state, now: now)
    }
}

extension SceneColorToken {
    var scColorToken: ScColorToken {
        switch self {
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
}

extension ActivityScenePalette {
    var scPalette: ScScenePalette {
        ScScenePalette(
            accent: accent,
            stateDone: stateDone,
            stateProgress: stateProgress,
            text: text,
            textTertiary: textTertiary,
            surface: surface,
            surfaceRaised: surfaceRaised,
            surfaceSunken: surfaceSunken,
            borderSubtle: borderSubtle,
            borderStrong: borderStrong
        )
    }
}
