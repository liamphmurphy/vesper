import Foundation

/// Smooths bursty SSE `chat.delta` arrivals into a steady, word-aligned stream for live chat
/// rendering. Automatically speeds up as queued text grows so fast models never lag noticeably,
/// and snaps immediately when Reduce Motion is enabled or when joining an already-streaming turn.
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
    /// Maximum characters to peek ahead when snapping to a word boundary.
    private static let maxWordSnapLookahead = 16
    /// Maximum initial seed length for instant sub-frame TTFT on the first chunk of a segment.
    private static let initialSeedLimit = 14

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
        let previousRevealed = revealedText
        let segmentReset = segmentGeneration != self.segmentGeneration || !target.hasPrefix(revealedText)

        if segmentReset {
            self.segmentGeneration = segmentGeneration
            revealedUTF8Offset = 0
            revealedText = ""
            fractionalBudget = 0
        }

        targetText = target
        self.isDone = isDone

        if target.isEmpty {
            revealedUTF8Offset = 0
            revealedText = ""
            fractionalBudget = 0
            return revealedText != previousRevealed
        }

        if snapImmediately {
            snapToEnd()
            return revealedText != previousRevealed
        }

        // Seed the first word/phrase synchronously on an empty segment so TTFT never waits for a tick.
        if revealedUTF8Offset == 0 {
            if isDone && target.utf8.count <= 48 {
                snapToEnd()
            } else {
                advanceByCharacters(Self.initialSeedLimit)
            }
        }

        return revealedText != previousRevealed
    }

    /// Advances `revealedText` by one frame interval (`dt` in seconds) at a queue-adaptive rate.
    /// Returns `true` when `revealedText` changed.
    @discardableResult
    public mutating func advance(dt: TimeInterval) -> Bool {
        guard hasPendingText else { return false }
        let clampedDT = min(max(dt, 0), 0.05)
        guard clampedDT > 0 else { return false }

        let backlog = Double(pendingByteCount)
        let rate: Double
        if isDone {
            rate = max(Self.finishingMinCharsPerSecond, backlog * 20.0)
        } else {
            rate = min(Self.maxActiveCharsPerSecond, Self.baseCharsPerSecond + backlog * Self.backlogRateMultiplier)
        }

        fractionalBudget += rate * clampedDT
        guard fractionalBudget >= 1.0 else { return false }

        let step = Int(fractionalBudget.rounded(.down))
        fractionalBudget -= Double(step)

        let previousOffset = revealedUTF8Offset
        advanceByCharacters(step)
        return revealedUTF8Offset != previousOffset
    }

    /// Immediately reveals all buffered text.
    public mutating func snapToEnd() {
        revealedUTF8Offset = targetText.utf8.count
        revealedText = targetText
        fractionalBudget = 0
    }

    public mutating func reset() {
        targetText = ""
        revealedText = ""
        revealedUTF8Offset = 0
        fractionalBudget = 0
        isDone = false
    }

    private mutating func advanceByCharacters(_ count: Int) {
        guard count > 0, hasPendingText else { return }
        let utf8 = targetText.utf8
        let startUTF8 = utf8.index(utf8.startIndex, offsetBy: revealedUTF8Offset)
        let startIdx = startUTF8.samePosition(in: targetText) ?? targetText.index(after: startUTF8)
        let targetIdx = targetText.index(startIdx, offsetBy: count, limitedBy: targetText.endIndex) ?? targetText.endIndex

        var snappedIdx = snapToCompleteFenceLineIfNeeded(from: startIdx, candidate: targetIdx)
        snappedIdx = snapToWordBoundaryIfNeeded(candidate: snappedIdx)

        // Charge any extra lookahead characters gently against fractionalBudget so rate stays smooth.
        if snappedIdx > targetIdx {
            let extra = targetText.distance(from: targetIdx, to: snappedIdx)
            fractionalBudget = max(-12.0, fractionalBudget - Double(extra))
        }

        revealedUTF8Offset = utf8.distance(from: utf8.startIndex, to: snappedIdx.samePosition(in: utf8) ?? utf8.endIndex)
        revealedText = String(targetText[..<snappedIdx])
    }

    /// When the reveal cursor lands inside a markdown fence opener/closer line (e.g. ```` ```chart ````),
    /// advance to the newline if already buffered so `ChatStreamingMarkdownLogic` classifies rich
    /// blocks cleanly without flashing partial fence syntax.
    private func snapToCompleteFenceLineIfNeeded(from startIdx: String.Index, candidate: String.Index) -> String.Index {
        guard candidate < targetText.endIndex else { return candidate }
        let lineStart: String.Index
        if let nl = targetText[..<candidate].lastIndex(of: "\n") {
            lineStart = targetText.index(after: nl)
        } else {
            lineStart = targetText.startIndex
        }
        let linePrefix = targetText[lineStart..<candidate].drop(while: { $0 == " " || $0 == "\t" })
        guard let first = linePrefix.first, first == "`" || first == "~" else { return candidate }
        let leadingFenceChars = linePrefix.prefix(while: { $0 == first }).count
        guard leadingFenceChars >= 2 else { return candidate }
        // Advance through the end of the fence line if its newline has already arrived.
        if let lineEnd = targetText[candidate...].firstIndex(of: "\n") {
            return targetText.index(after: lineEnd)
        }
        // If we are still on the first two backticks of a potential fence opener, hold until either
        // the newline arrives or more text lands, unless we'd stall with zero progress on a non-fence.
        return candidate
    }

    /// Snaps forward to the end of the current word (up to `maxWordSnapLookahead` characters) so
    /// streaming glides on word boundaries instead of chopping words mid-glyph.
    private func snapToWordBoundaryIfNeeded(candidate: String.Index) -> String.Index {
        guard candidate < targetText.endIndex else { return candidate }
        let ch = targetText[candidate]
        if Self.isBreakBoundary(ch) {
            // Include a single trailing space if present so spacing doesn't lag behind its word.
            if ch == " " {
                return targetText.index(after: candidate)
            }
            return candidate
        }

        var cursor = candidate
        var steps = 0
        while cursor < targetText.endIndex && steps < Self.maxWordSnapLookahead {
            let c = targetText[cursor]
            if Self.isBreakBoundary(c) {
                return c == " " ? targetText.index(after: cursor) : cursor
            }
            cursor = targetText.index(after: cursor)
            steps += 1
        }
        if cursor == targetText.endIndex {
            return targetText.endIndex
        }
        // Very long token (URL, hash, identifier) with no nearby break: advance to candidate directly.
        return candidate
    }

    private static func isBreakBoundary(_ ch: Character) -> Bool {
        ch.isWhitespace || ch.isNewline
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
        let t = min(max(progress, 0), 1)
        let inv = 1.0 - t
        return 1.0 - inv * inv * inv
    }

    /// Computes the shared UTF-16 prefix length between two strings.
    public static func commonUTF16PrefixLength(_ lhs: String, _ rhs: String) -> Int {
        let a = lhs.utf16
        let b = rhs.utf16
        var ia = a.startIndex
        var ib = b.startIndex
        var count = 0
        while ia < a.endIndex && ib < b.endIndex && a[ia] == b[ib] {
            ia = a.index(after: ia)
            ib = b.index(after: ib)
            count += 1
        }
        return count
    }

    /// Records a newly rendered string at `now`.
    /// - Parameter fadeIfInitial: When `false` and `lastText` is empty, seeds `lastText` at full
    ///   opacity (used when mounting onto an already-streaming chat so existing text never replays).
    public mutating func recordRenderedText(_ newText: String, at now: TimeInterval, fadeIfInitial: Bool) {
        pruneExpired(at: now)
        let newLength = newText.utf16.count

        if lastText.isEmpty && !fadeIfInitial {
            lastText = newText
            activeRuns.removeAll()
            return
        }

        if newText == lastText {
            return
        }

        let prefixLen = Self.commonUTF16PrefixLength(lastText, newText)
        lastText = newText

        // Clip or discard any existing runs that extend past the unchanged prefix.
        var clipped: [StreamingFadeRun] = []
        clipped.reserveCapacity(activeRuns.count + 1)
        for var run in activeRuns {
            if run.location >= prefixLen { continue }
            if run.upperBound > prefixLen {
                run.length = prefixLen - run.location
            }
            if run.length > 0 {
                clipped.append(run)
            }
        }
        activeRuns = clipped

        let addedLength = newLength - prefixLen
        if addedLength > 0 && fadeDuration > 0 {
            activeRuns.append(StreamingFadeRun(
                location: prefixLen,
                length: addedLength,
                startedAt: now,
                duration: fadeDuration
            ))
        }
    }

    /// Removes runs whose fade has finished at `now`.
    public mutating func pruneExpired(at now: TimeInterval) {
        activeRuns.removeAll { run in
            run.duration <= 0 || (now - run.startedAt) >= run.duration
        }
    }

    /// Returns `(run, alpha)` pairs for all currently fading ranges at `now`, after pruning
    /// completed runs. Alpha is clamped to `[0, 1]` via `easeOutCubic`.
    public mutating func activeAlphas(at now: TimeInterval) -> [(run: StreamingFadeRun, alpha: Double)] {
        pruneExpired(at: now)
        return activeRuns.map { run in
            let progress = max(0, (now - run.startedAt) / run.duration)
            return (run, Self.easeOutCubic(progress))
        }
    }

    /// Clears all active fade runs while optionally retaining or resetting `lastText`.
    public mutating func clear(resetText: Bool = false) {
        activeRuns.removeAll()
        if resetText {
            lastText = ""
        }
    }
}
