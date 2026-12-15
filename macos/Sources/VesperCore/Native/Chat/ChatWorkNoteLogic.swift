import Foundation
import VesperClient

/// Tells a persona's work notes (what it says between tool calls while it works) apart from its
/// reply, so the chat can draw notes quietly on a rail instead of as answer text.
public enum ChatWorkNoteLogic {
    /// Whether the segment streaming right now reads as the reply rather than a work note.
    public static func liveSegmentReadsAsReply(
        _ liveText: String,
        isSettling: Bool,
        timingPhase: ChatTurnTimingPhase
    ) -> Bool {
        ccChatWorkNoteLiveReadsAsReply(
            liveText: liveText,
            isSettling: isSettling,
            timingPhase: timingPhase
        )
    }

    /// A note's decision tag (`New approach:` / `Surprise:`) and the Markdown after it.
    public static func tagged(_ markdown: String) -> (tag: ChatIntentTag?, body: String) {
        let rust = ccChatWorkNoteTagged(markdown: markdown)
        return (rust.tag, rust.body)
    }

    /// The stored work notes in `messages`, keyed by the id of the reply they belong to.
    public static func notesByReply(in messages: [API.ChatMessage]) -> [String: [API.ChatMessage]] {
        let byId = Dictionary(messages.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let inputs = messages.map {
            CcChatWorkNoteMessageInput(
                id: $0.id,
                isAssistant: $0.role == .assistant,
                runId: $0.runId,
                turnSeq: $0.turnSeq.map(Int64.init)
            )
        }
        let groups = ccChatWorkNoteGroupByReply(messages: inputs)
        var out: [String: [API.ChatMessage]] = [:]
        for group in groups {
            let notes = group.noteIds.compactMap { byId[$0] }
            if !notes.isEmpty {
                out[group.replyId] = notes
            }
        }
        return out
    }
}
