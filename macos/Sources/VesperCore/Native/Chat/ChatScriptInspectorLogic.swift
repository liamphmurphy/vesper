import Foundation
import VesperClient

/// Pure pieces of the Turn Inspector's "Scripts" section: which turn to read, the tool-call
/// timing chart, the result's JSON tree and the section's labels.
public enum ChatScriptInspectorLogic {

    // MARK: Which turn

    /// Where the inspector reads the latest turn's run events from.
    public struct TurnSource: Sendable, Equatable {
        public var runId: String
        public var outcome: ChatTurnOutcome
        public var since: String?
        public var until: String?
        public var end: TimeInterval?
        /// The turn is still running, so its events come from the live-events query the screen polls.
        public var live: Bool

        public init(
            runId: String, outcome: ChatTurnOutcome = .done, since: String? = nil, until: String? = nil,
            end: TimeInterval? = nil, live: Bool = false
        ) {
            self.runId = runId; self.outcome = outcome; self.since = since; self.until = until
            self.end = end; self.live = live
        }
    }

    /// The running turn, else the newest finished or ended turn, with the same window the
    /// transcript folds it with (so `ChatTurnActivity.finishedTurn(runId:…)` hits its memo).
    public static func latestTurnSource(
        messages: [API.ChatMessage], running: Bool, currentRunId: String?
    ) -> TurnSource? {
        if running, let runId = currentRunId, !runId.isEmpty {
            return TurnSource(runId: runId, since: ChatTurnActivity.runningSince(for: messages), live: true)
        }
        let windows = ChatTurnActivity.turnWindows(for: messages)
        let ended = ChatTurnActivity.endedTurns(for: messages, running: false)
        for message in messages.reversed() {
            guard let runId = message.runId, !runId.isEmpty else { continue }
            if let window = windows[message.id] {
                return TurnSource(
                    runId: runId, since: window.since, until: message.createdAt,
                    end: APIDate.epoch(message.createdAt)
                )
            }
            if let turn = ended[message.id] {
                return TurnSource(runId: runId, outcome: turn.outcome, since: turn.since, until: turn.until, end: turn.end)
            }
        }
        return nil
    }

    // MARK: Timing chart & result tree

    public typealias TimingRow = CcChatScriptTimingRow
    public typealias TimingChart = CcChatScriptTimingChart
    /// One visible row of the result's JSON tree; `id` is the value's path from the root.
    public typealias JSONTreeRow = CcChatJsonTreeRow
}

extension CcChatScriptTimingRow: Identifiable {}

extension CcChatJsonTreeRow: Identifiable {
    public typealias ScalarKind = CcChatJsonScalarKind
}
