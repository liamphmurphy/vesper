import Combine
import SwiftUI
import VesperCore

/// The iPhone's counterpart to the desktop's `DisplayLinkCanvasView`: a `TimelineView` drives a
/// `Canvas` that hands VesperCore's platform-neutral renderers a Y-down `CGContext`, so scenes and
/// characters draw the same pixels as on the Mac.
///
/// `AnimationPolicy` decides whether anything moves: the timeline pauses (holding the last frame)
/// once the canvas scrolls out of view, the app leaves the foreground, or Reduce Motion is on.
/// Idle loops (`working == false`) also stop in Low Power Mode, which caps live ones to 30 fps.
struct ActivitySceneCanvas: View {
    /// Whether the content has anything to move; a still pose never starts the timeline.
    var animating: Bool = true
    /// Working loops keep running in Low Power Mode, idle ones don't (see `AnimationPolicy`).
    var working: Bool = true
    /// Draws one frame. `time` is seconds since the reference date; `live` is false when policy
    /// forbids motion, so the caller draws its still pose instead of a frozen mid-loop frame.
    let draw: (_ cg: CGContext, _ size: CGSize, _ time: Double, _ live: Bool) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase
    @State private var onScreen = true
    @State private var lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled

    var body: some View {
        let foreground = scenePhase == .active
        let live = AnimationPolicy.shouldAnimate(
            working: working,
            context: AnimationPolicy.Context(
                reduceMotion: reduceMotion,
                windowVisible: onScreen && foreground,
                appActive: foreground,
                lowPowerMode: lowPower
            )
        )
        TimelineView(.animation(minimumInterval: lowPower ? 1.0 / 30 : nil, paused: !(live && animating))) { timeline in
            let time = timeline.date.timeIntervalSinceReferenceDate
            Canvas { gc, size in
                gc.withCGContext { cg in
                    draw(cg, size, time, live)
                }
            }
        }
        .onScrollVisibilityChange(threshold: 0.01) { visible in
            onScreen = visible
        }
        .onAppear { onScreen = true }
        .onDisappear { onScreen = false }
        .onReceive(
            NotificationCenter.default
                .publisher(for: .NSProcessInfoPowerStateDidChange)
                .receive(on: DispatchQueue.main)
        ) { _ in
            lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled
        }
        .accessibilityHidden(true)
    }
}

extension Color {
    /// A VesperCore theme colour (scene palettes, persona colours) as a SwiftUI colour.
    init(sceneRGBA rgba: RGBA) {
        self.init(.sRGB, red: rgba.red, green: rgba.green, blue: rgba.blue, opacity: rgba.alpha)
    }

    /// A persona's colour as stored by the API, sanitized the way its character SVG is coloured.
    init(personaHex raw: String) {
        let rgba = RGBA(hex: PersonaCharacterSanitizer.safeHexColor(raw)) ?? RGBA(red: 0.55, green: 0.54, blue: 0.61)
        self.init(sceneRGBA: rgba)
    }
}
