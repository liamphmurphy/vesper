import Foundation
import VesperClient

/// Turn-taking for Live Voice: the person speaks, a pause sends what they said, the persona works
/// and answers, and listening resumes once the answer has finished revealing and speaking. The
/// microphone is closed from the send until then, so the persona never hears itself.
public struct LiveVoiceTurn: Equatable, Sendable {
    public enum Phase: Equatable, Sendable {
        /// The microphone is open for the person's next utterance.
        case listening
        /// An utterance is on its way to the chat.
        case sending
        /// Sent; the turn hasn't produced an answer yet.
        case waiting
        /// The answer is revealing or being spoken.
        case replying
    }

    /// How long a settled transcript (the transcriber has finalized everything heard) must stay
    /// unchanged before it's sent. The transcriber only finalizes at a natural break, so this can
    /// be short.
    public static let endOfSettledUtterance: TimeInterval = 0.7
    /// How long a transcript still ending in a volatile guess must stay unchanged: the person may
    /// only be pausing mid-thought.
    public static let endOfUtterance: TimeInterval = 1.2
    /// Delay before reopening the microphone after spoken playback ends, so speaker output buffers
    /// and room echo finish decaying before listening resumes.
    public static let speakerEchoCooldown: TimeInterval = 0.35
    /// Brief grace window when a turn ends with no new reply ID yet (e.g. session state refetched
    /// ahead of the message list), giving `companion.observe` time to start playback.
    public static let idleTurnCooldown: TimeInterval = 0.45
    /// Brief grace window when a silent/unvoiced reply lands so `companion.observe` can claim the
    /// reply before the microphone opens.
    public static let silentReplyCooldown: TimeInterval = 0.15

    public var phase: Phase {
        switch rustState.phase {
        case .listening: .listening
        case .sending: .sending
        case .waiting: .waiting
        case .replying: .replying
        }
    }

    /// Cooldown to wait before opening the microphone after the last transition into `.listening`.
    public var resumeCooldown: TimeInterval {
        rustState.resumeCooldown
    }

    private var rustState: CcCompLiveVoiceTurnState

    public init() {
        self.rustState = ccCompLiveVoiceTurnNew()
    }

    /// Whether the person has finished speaking: something was said and the transcript has stayed
    /// unchanged for long enough, less when it's `settled` (no volatile tail).
    public static func utteranceEnded(transcript: String, lastChange: Date, now: Date, settled: Bool) -> Bool {
        ccCompLiveVoiceUtteranceEnded(
            transcript: transcript,
            lastChangeEpochSecs: lastChange.timeIntervalSince1970,
            nowEpochSecs: now.timeIntervalSince1970,
            settled: settled
        )
    }

    /// The first `words` words of a spoken reply, cut after whole words (and the whitespace after
    /// them) so captions never stop mid-word; `done` once all words are shown.
    public static func revealSlice(_ text: String, words: Int) -> (text: String, done: Bool) {
        let slice = ccCompLiveVoiceRevealSlice(text: text, words: Int64(words))
        return (slice.text, slice.done)
    }

    /// The person finished an utterance and it's being sent. `lastReplyId` is the chat's latest
    /// reply now, so the answer can be told apart from it.
    public mutating func send(lastReplyId: String?) {
        rustState = ccCompLiveVoiceTurnSend(state: rustState, lastReplyId: lastReplyId)
    }

    /// The chat accepted the utterance.
    public mutating func sent() {
        rustState = ccCompLiveVoiceTurnSent(state: rustState)
    }

    /// The chat refused the utterance, so listen again.
    public mutating func sendFailed() {
        rustState = ccCompLiveVoiceTurnSendFailed(state: rustState)
    }

    /// The person cut the answer short: listen again now.
    public mutating func interrupt() {
        rustState = ccCompLiveVoiceTurnInterrupt(state: rustState)
    }

    /// Follows the chat after a send. Listening resumes once nothing is running, revealing or
    /// speaking and either an answer arrived or the turn was seen busy (a stopped or failed turn
    /// has no answer). Before then the turn has not visibly started, so keep waiting.
    public mutating func update(turnRunning: Bool, lastReplyId: String?, revealing: Bool, speaking: Bool) {
        rustState = ccCompLiveVoiceTurnUpdate(
            state: rustState,
            turnRunning: turnRunning,
            lastReplyId: lastReplyId,
            revealing: revealing,
            speaking: speaking
        )
    }
}
