import Foundation
import VesperClient

/// Rolling main-thread VSync frame-time sampler for the opt-in macOS Performance HUD.
/// Uses a fixed-capacity ring buffer so per-frame sampling (`recordTick`) performs zero heap allocations,
/// while classification and rolling snapshot statistics delegate to Rust (`shell/settings/perf_hud.rs`).
public struct PerfHUDMetrics: Sendable {
    public enum FrameHealth: Equatable, Sendable {
        case smooth
        case caution
        case hitch

        init(ffi: String) {
            switch ffi {
            case "caution": self = .caution
            case "hitch": self = .hitch
            default: self = .smooth
            }
        }
    }

    public struct Snapshot: Equatable, Sendable {
        public var fps: Double
        public var onePercentLowFPS: Double
        public var avgFrameTimeMs: Double
        public var worstFrameTimeMs: Double
        public var hitchCount: Int
        public var targetFPS: Int
        public var targetFrameTimeMs: Double
        public var health: FrameHealth
        public var recentFrameTimesMs: [Double]
    }

    /// Gaps larger than this (occlusion, sleep, hidden window) reset timing rather than logging a fake hitch.
    public static let maxContinuousGapSeconds: Double = 0.5

    public let capacity: Int
    public private(set) var targetFPS: Int
    private var ring: [Double]
    private var writeIndex: Int = 0
    private var sampleCount: Int = 0
    private var lastTimestamp: Double?

    public init(capacity: Int = 60, targetFPS: Int = 120) {
        let safeCapacity = max(8, capacity)
        self.capacity = safeCapacity
        self.targetFPS = max(30, targetFPS)
        self.ring = Array(repeating: 0, count: safeCapacity)
    }

    public var count: Int { sampleCount }

    public mutating func setTargetFPS(_ fps: Int) {
        targetFPS = max(30, fps)
    }

    public mutating func reset() {
        writeIndex = 0
        sampleCount = 0
        lastTimestamp = nil
    }

    /// Records one VSync delivery timestamp (in seconds, e.g. `CADisplayLink.timestamp`).
    /// Performs O(1) work with zero heap allocations.
    public mutating func recordTick(timestamp: Double) {
        guard timestamp.isFinite else { return }
        guard let prev = lastTimestamp else {
            lastTimestamp = timestamp
            return
        }
        let delta = timestamp - prev
        lastTimestamp = timestamp
        guard delta > 0 else { return }
        if delta > Self.maxContinuousGapSeconds {
            return
        }
        ring[writeIndex] = delta * 1000.0
        writeIndex = (writeIndex + 1) % capacity
        if sampleCount < capacity {
            sampleCount += 1
        }
    }

    /// Classifies a single frame duration in milliseconds relative to `targetFPS`.
    public func classify(frameTimeMs: Double) -> FrameHealth {
        FrameHealth(ffi: shSetPerfClassifyFrame(frameTimeMs: frameTimeMs, targetFps: Int64(targetFPS)))
    }

    /// Aggregates rolling FPS, 1% low FPS, average/worst frame times, hitch count, and chronological
    /// sparkline samples. Designed to be called at HUD redraw cadence (~4 Hz), not every VSync.
    public func snapshot() -> Snapshot {
        var ordered: [Double] = []
        ordered.reserveCapacity(sampleCount)
        let startIndex = sampleCount < capacity ? 0 : writeIndex
        for offset in 0..<sampleCount {
            ordered.append(ring[(startIndex + offset) % capacity])
        }
        let s = shSetPerfSnapshot(recentFrameTimesMs: ordered, targetFps: Int64(targetFPS))
        return Snapshot(
            fps: s.fps,
            onePercentLowFPS: s.onePercentLowFps,
            avgFrameTimeMs: s.avgFrameTimeMs,
            worstFrameTimeMs: s.worstFrameTimeMs,
            hitchCount: Int(s.hitchCount),
            targetFPS: Int(s.targetFps),
            targetFrameTimeMs: s.targetFrameTimeMs,
            health: FrameHealth(ffi: s.health),
            recentFrameTimesMs: s.recentFrameTimesMs
        )
    }
}
