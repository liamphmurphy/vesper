import Foundation
import Observation
import VesperCore

/// Drives adaptive cadence pacing for one mounted view of a chat's live `chat.delta` stream.
/// Kept view-local so background/unmounted chats run zero timers, and switching into an
/// already-streaming chat snaps existing text without replaying before smoothly pacing new deltas.
@MainActor
@Observable
final class ChatStreamingTextController {
    private(set) var display = StreamingMarkdownDisplay()
    private(set) var fadeInitialContent = true

    @ObservationIgnored private var pacer = ChatStreamingPacer()
    @ObservationIgnored private let displayBuffer = RbStreamingDisplayBuffer()
    @ObservationIgnored private var bufferedSegmentGeneration: Int?
    @ObservationIgnored private var bufferedRevealedUTF8Count = 0
    @ObservationIgnored private var activeChatId: String?
    @ObservationIgnored private var syncedTurnId: String?
    @ObservationIgnored private var syncedSegmentGeneration: Int?
    @ObservationIgnored private var paceTask: Task<Void, Never>?

    func isSynced(chatId: String, turn: ChatStreamingTurn) -> Bool {
        activeChatId == chatId
            && syncedTurnId == turn.turnId
            && syncedSegmentGeneration == turn.segmentGeneration
    }

    func sync(chatId: String, turn: ChatStreamingTurn, chatEnteredAt: Date, reduceMotion: Bool) {
        if activeChatId != chatId {
            stop()
            activeChatId = chatId
            syncedTurnId = nil
            syncedSegmentGeneration = nil
            fadeInitialContent = true
            pacer.reset()
            displayBuffer.reset()
            bufferedSegmentGeneration = nil
            bufferedRevealedUTF8Count = 0
            display = StreamingMarkdownDisplay()
        }

        let isNewSegment = syncedTurnId != turn.turnId || syncedSegmentGeneration != turn.segmentGeneration
        let rawIsEmpty = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty

        if rawIsEmpty {
            stop()
            syncedTurnId = turn.turnId
            syncedSegmentGeneration = turn.segmentGeneration
            fadeInitialContent = true
            pacer.sync(target: "", isDone: turn.isDone, segmentGeneration: turn.segmentGeneration, snapImmediately: true)
            displayBuffer.reset()
            bufferedSegmentGeneration = turn.segmentGeneration
            bufferedRevealedUTF8Count = 0
            if !display.isEmpty {
                display = StreamingMarkdownDisplay()
            }
            return
        }

        // A segment that started before the person entered this chat is already in progress:
        // snap its existing text at 100% opacity (no replay), then pace + softly fade new deltas.
        let joinedMidStream = isNewSegment && Self.wasAlreadyStreaming(turn: turn, chatEnteredAt: chatEnteredAt)
        let snapNow = reduceMotion || joinedMidStream

        if joinedMidStream {
            fadeInitialContent = false
        } else {
            fadeInitialContent = true
        }

        syncedTurnId = turn.turnId
        syncedSegmentGeneration = turn.segmentGeneration

        let changed = pacer.sync(
            target: turn.rawText,
            isDone: turn.isDone,
            segmentGeneration: turn.segmentGeneration,
            snapImmediately: snapNow
        )
        if changed || display.isEmpty {
            updateDisplayFromPacer()
        }

        if reduceMotion || !pacer.hasPendingText {
            stop()
        } else {
            startPacingIfNeeded()
        }
    }

    static func wasAlreadyStreaming(turn: ChatStreamingTurn, chatEnteredAt: Date) -> Bool {
        guard let startedAt = turn.segmentStartedAt else { return false }
        return startedAt < chatEnteredAt
    }

    static func initialPreview(for turn: ChatStreamingTurn, chatEnteredAt: Date, reduceMotion: Bool) -> (display: StreamingMarkdownDisplay, fadeInitial: Bool) {
        if reduceMotion || wasAlreadyStreaming(turn: turn, chatEnteredAt: chatEnteredAt) {
            return (turn.display, false)
        }
        var preview = ChatStreamingPacer()
        preview.sync(
            target: turn.rawText,
            isDone: turn.isDone,
            segmentGeneration: turn.segmentGeneration,
            snapImmediately: false
        )
        return (ChatStreamingMarkdownLogic.prepareForDisplay(preview.revealedText), true)
    }

    func stop() {
        paceTask?.cancel()
        paceTask = nil
    }

    private func startPacingIfNeeded() {
        guard paceTask == nil else { return }
        paceTask = Task { [weak self] in
            let clock = ContinuousClock()
            var lastTick = clock.now
            while !Task.isCancelled {
                let tickInterval: Duration = ProcessInfo.processInfo.isLowPowerModeEnabled
                    ? .milliseconds(33)
                    : .milliseconds(25)
                try? await Task.sleep(for: tickInterval)
                guard !Task.isCancelled, let self else { break }
                let now = clock.now
                let elapsed = lastTick.duration(to: now)
                lastTick = now
                let dt = Double(elapsed.components.seconds) + Double(elapsed.components.attoseconds) / 1e18
                if self.pacer.advance(dt: dt) {
                    self.updateDisplayFromPacer()
                }
                if !self.pacer.hasPendingText {
                    self.paceTask = nil
                    break
                }
            }
        }
    }

    private func updateDisplayFromPacer() {
        let revealed = pacer.revealedText
        let revealedUTF8 = revealed.utf8
        let prepared: RbStreamingMarkdownDisplay
        if bufferedSegmentGeneration == syncedSegmentGeneration,
           revealedUTF8.count >= bufferedRevealedUTF8Count {
            if revealedUTF8.count == bufferedRevealedUTF8Count {
                return
            }
            let startIdx = revealedUTF8.index(revealedUTF8.startIndex, offsetBy: bufferedRevealedUTF8Count)
            let chunk = String(revealed[startIdx...])
            prepared = displayBuffer.appendAndPrepare(chunk: chunk)
        } else {
            prepared = displayBuffer.replaceAndPrepare(raw: revealed)
        }
        bufferedSegmentGeneration = syncedSegmentGeneration
        bufferedRevealedUTF8Count = revealedUTF8.count
        let next = ChatStreamingMarkdownLogic.mapDisplay(prepared)
        if display != next {
            display = next
        }
    }
}
