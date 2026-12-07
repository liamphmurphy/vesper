import Foundation
import VesperClient

/// Smooths bursty SSE `chat.delta` arrivals into a steady, word-aligned stream for live chat
/// rendering. Automatically speeds up as queued text grows so fast models never lag noticeably,
/// and snaps immediately when Reduce Motion is enabled or when joining an already-streaming turn.
///
/// Backed by the Rust core (`store/chat_stream/pacer.rs`).
public struct ChatStreamingPacer: Sendable, Equatable {
    public private(set) var targetText: String = ""
    public private(set) var revealedText: String = ""
    public private(set) var segmentGeneration: Int = 0
    public private(set) var isDone: Bool = false

    private var revealedUTF8Offset: Int = 0
    private var fractionalBudget: Double = 0

    /// Base reveal speed on calm streams (characters/sec).
    public static let baseCharsPerSecond: Double = 140
    /// Proportional catch-up multiplier per queued character so bursts drain in ~80–120 ms.
    public static let backlogRateMultiplier: Double = 10.0
    /// Upper speed bound during active streaming so massive bursts still glide smoothly.
    public static let maxActiveCharsPerSecond: Double = 4200
    /// Floor speed once `isDone` arrives so the final tail settles quickly before handoff.
    public static let finishingMinCharsPerSecond: Double = 1400

    public init() {}

    public var hasPendingText: Bool {
        revealedUTF8Offset < targetText.utf8.count
    }

    public var pendingByteCount: Int {
        max(0, targetText.utf8.count - revealedUTF8Offset)
    }

    /// Synchronizes the pacer with the latest raw stream buffer from `ChatStreamingTurn`.
    /// Returns `true` when `revealedText` changed synchronously.
    @discardableResult
    public mutating func sync(
        target: String,
        isDone: Bool,
        segmentGeneration: Int,
        snapImmediately: Bool
    ) -> Bool {
        let result = csPacerSync(
            state: rustState,
            target: target,
            isDone: isDone,
            segmentGeneration: Int64(segmentGeneration),
            snapImmediately: snapImmediately
        )
        apply(result.state)
        return result.changed
    }

    /// Advances `revealedText` by one frame interval (`dt` in seconds) at a queue-adaptive rate.
    /// Returns `true` when `revealedText` changed.
    @discardableResult
    public mutating func advance(dt: TimeInterval) -> Bool {
        guard hasPendingText else { return false }
        let result = csPacerAdvance(state: rustState, dt: dt)
        apply(result.state)
        return result.changed
    }

    /// Immediately reveals all buffered text.
    public mutating func snapToEnd() {
        apply(csPacerSnapToEnd(state: rustState))
    }

    public mutating func reset() {
        apply(csPacerReset(state: rustState))
    }

    private var rustState: CsPacerState {
        CsPacerState(
            targetText: targetText,
            revealedText: revealedText,
            segmentGeneration: Int64(segmentGeneration),
            isDone: isDone,
            revealedUtf8Offset: UInt64(max(0, revealedUTF8Offset)),
            fractionalBudget: fractionalBudget
        )
    }

    private mutating func apply(_ state: CsPacerState) {
        targetText = state.targetText
        revealedText = state.revealedText
        segmentGeneration = Int(state.segmentGeneration)
        isDone = state.isDone
        revealedUTF8Offset = Int(state.revealedUtf8Offset)
        fractionalBudget = state.fractionalBudget
    }
}

/// One newly-revealed UTF-16 character range fading smoothly from 0 → 1 opacity.
public struct StreamingFadeRun: Sendable, Equatable {
    public var location: Int
    public var length: Int
    public var startedAt: TimeInterval
    public var duration: TimeInterval

    public init(location: Int, length: Int, startedAt: TimeInterval, duration: TimeInterval) {
        self.location = location
        self.length = length
        self.startedAt = startedAt
        self.duration = duration
    }

    public var upperBound: Int { location + length }

    public var nsRange: NSRange { NSRange(location: location, length: length) }
}

/// Pure, deterministic timeline for soft trailing text fades in `MarkdownTextView`.
/// Tracks only the newly appended UTF-16 ranges between renders so already-visible text preserves
/// its exact in-flight opacity and never flashes or replays.
///
/// Backed by the Rust core (`store/chat_stream/pacer.rs`).
public struct StreamingFadeTimeline: Sendable, Equatable {
    public static let defaultDuration: TimeInterval = 0.21

    public private(set) var lastText: String = ""
    public private(set) var activeRuns: [StreamingFadeRun] = []
    public var fadeDuration: TimeInterval

    public init(fadeDuration: TimeInterval = StreamingFadeTimeline.defaultDuration) {
        self.fadeDuration = fadeDuration
    }

    public var hasActiveRuns: Bool { !activeRuns.isEmpty }

    /// Smooth cubic ease-out curve (`0 → 1`) for natural ink-settling opacity.
    public static func easeOutCubic(_ progress: Double) -> Double {
        csFadeEaseOutCubic(progress: progress)
    }

    /// Computes the shared UTF-16 prefix length between two strings.
    public static func commonUTF16PrefixLength(_ lhs: String, _ rhs: String) -> Int {
        Int(csFadeCommonUtf16PrefixLength(lhs: lhs, rhs: rhs))
    }

    /// Records a newly rendered string at `now`.
    /// - Parameter fadeIfInitial: When `false` and `lastText` is empty, seeds `lastText` at full
    ///   opacity (used when mounting onto an already-streaming chat so existing text never replays).
    public mutating func recordRenderedText(_ newText: String, at now: TimeInterval, fadeIfInitial: Bool) {
        let next = csFadeRecordRenderedText(
            state: rustState,
            newText: newText,
            now: now,
            fadeIfInitial: fadeIfInitial
        )
        apply(next)
    }

    /// Removes runs whose fade has finished at `now`.
    public mutating func pruneExpired(at now: TimeInterval) {
        apply(csFadePruneExpired(state: rustState, now: now))
    }

    /// Returns `(run, alpha)` pairs for all currently fading ranges at `now`, after pruning
    /// completed runs. Alpha is clamped to `[0, 1]` via `easeOutCubic`.
    public mutating func activeAlphas(at now: TimeInterval) -> [(run: StreamingFadeRun, alpha: Double)] {
        let result = csFadeActiveAlphas(state: rustState, now: now)
        apply(result.state)
        return result.alphas.map { item in
            (
                run: StreamingFadeRun(
                    location: Int(item.run.location),
                    length: Int(item.run.length),
                    startedAt: item.run.startedAt,
                    duration: item.run.duration
                ),
                alpha: item.alpha
            )
        }
    }

    /// Clears all active fade runs while optionally retaining or resetting `lastText`.
    public mutating func clear(resetText: Bool = false) {
        apply(csFadeClear(state: rustState, resetText: resetText))
    }

    private var rustState: CsFadeTimelineState {
        CsFadeTimelineState(
            lastText: lastText,
            activeRuns: activeRuns.map {
                CsFadeRun(
                    location: Int64($0.location),
                    length: Int64($0.length),
                    startedAt: $0.startedAt,
                    duration: $0.duration
                )
            },
            fadeDuration: fadeDuration
        )
    }

    private mutating func apply(_ state: CsFadeTimelineState) {
        lastText = state.lastText
        activeRuns = state.activeRuns.map {
            StreamingFadeRun(
                location: Int($0.location),
                length: Int($0.length),
                startedAt: $0.startedAt,
                duration: $0.duration
            )
        }
        fadeDuration = state.fadeDuration
    }
}
