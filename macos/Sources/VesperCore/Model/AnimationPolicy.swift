import Foundation
import VesperClient

/// Decides when character and activity animations should tick and what display-link refresh rate
/// range they should request from macOS ProMotion / VRR displays.
///
/// Active/working animations stay live whenever the window is visible (even side-by-side behind
/// another focused app). Idle animations pause when the host view is hidden or occluded, when
/// Vesper is in the background, or when macOS Low Power Mode is on.
/// Backed by the Rust core (`shell/nav/animation_policy.rs`).
public enum AnimationPolicy {
    /// Visibility and power conditions that govern whether character and activity animations tick.
    public struct Context: Equatable, Sendable {
        public var reduceMotion: Bool
        public var windowVisible: Bool
        public var appActive: Bool
        public var lowPowerMode: Bool

        public init(
            reduceMotion: Bool = false,
            windowVisible: Bool = true,
            appActive: Bool = true,
            lowPowerMode: Bool = false
        ) {
            self.reduceMotion = reduceMotion
            self.windowVisible = windowVisible
            self.appActive = appActive
            self.lowPowerMode = lowPowerMode
        }
    }

    /// Pure-Swift mirror of `CAFrameRateRange` (in frames per second) so refresh-rate policy
    /// stays unit-testable inside `VesperCore` without QuartzCore/AppKit dependencies.
    public struct FrameRateProfile: Equatable, Sendable {
        public var minimum: Float
        public var maximum: Float
        public var preferred: Float

        public init(minimum: Float, maximum: Float, preferred: Float) {
            self.minimum = minimum
            self.maximum = maximum
            self.preferred = preferred
        }

        fileprivate init(_ raw: ShNavFrameRateProfile) {
            self.minimum = raw.minimum
            self.maximum = raw.maximum
            self.preferred = raw.preferred
        }

        /// Clamps this profile to the hardware refresh rate of the screen hosting the window
        /// (e.g. 60 Hz external monitor vs 120 Hz ProMotion panel) while preserving valid bounds.
        public func clamped(toScreenMaxFPS screenMaxFPS: Int) -> FrameRateProfile {
            FrameRateProfile(shNavAnimationClampFps(
                profile: ShNavFrameRateProfile(minimum: minimum, maximum: maximum, preferred: preferred),
                screenMaxFps: Int64(screenMaxFPS)
            ))
        }
    }

    /// Target `CADisplayLink` frame-rate profile for continuous vector canvases (`ActivitySceneView`,
    /// `HarnessCharacterView`, `PersonaCharacterView`).
    public static func displayLinkFrameRate(working: Bool, lowPowerMode: Bool = false) -> FrameRateProfile {
        FrameRateProfile(shNavAnimationDisplayLinkFps(working: working, lowPowerMode: lowPowerMode))
    }

    /// Target `CADisplayLink` frame-rate profile for authored frame-based loops (Animated WebP/GIF)
    /// whose native cadence is slower than 120 Hz, keeping frame swaps phase-locked to VSync
    /// without beat judder or wasted intermediate wakeups.
    public static func displayLinkFrameRate(forTargetFPS targetFPS: Double, lowPowerMode: Bool = false) -> FrameRateProfile {
        FrameRateProfile(shNavAnimationTargetFps(targetFps: targetFPS, lowPowerMode: lowPowerMode))
    }

    /// Whether an animation should tick in the given visibility and power context.
    public static func shouldAnimate(working: Bool, context: Context) -> Bool {
        shNavAnimationShouldAnimate(
            working: working,
            reduceMotion: context.reduceMotion,
            windowVisible: context.windowVisible,
            appActive: context.appActive,
            lowPowerMode: context.lowPowerMode
        )
    }
}
