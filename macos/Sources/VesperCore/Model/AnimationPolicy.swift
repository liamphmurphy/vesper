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
    public typealias FrameRateProfile = ShNavFrameRateProfile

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

extension ShNavFrameRateProfile {
    /// Clamps this profile to the hardware refresh rate of the screen hosting the window
    /// (e.g. 60 Hz external monitor vs 120 Hz ProMotion panel) while preserving valid bounds.
    public func clamped(toScreenMaxFPS screenMaxFPS: Int) -> AnimationPolicy.FrameRateProfile {
        shNavAnimationClampFps(profile: self, screenMaxFps: Int64(screenMaxFPS))
    }
}
