import Foundation

/// Tells a persona's work notes (what it says between tool calls while it works) apart from its
/// reply, so the chat can draw notes quietly on a rail instead of as answer text.
public enum ChatWorkNoteLogic {
    /// Whether the segment streaming right now reads as the reply rather than a work note.
    ///
    /// A segment is only known to be a note once a tool call closes it, so while it streams this
    /// decides from signals every harness produces: the turn settling, the runner's
    /// `writing_reply` phase, or text that already outgrew a one-line remark. Anything else is
    /// drawn as a note, so a short opening line never flashes as reply text first.
    public static func liveSegmentReadsAsReply(
        _ liveText: String,
        isSettling: Bool,
        timingPhase: ChatTurnTimingPhase
    ) -> Bool {
        isSettling || timingPhase == .writingReply || ChatLiveCaptionLogic.outgrowsCaption(liveText)
    }

    /// A note's decision tag (`New approach:` / `Surprise:`) and the Markdown after it. The tag
    /// shows as a pill, so its words leave the text; an untagged note comes back unchanged.
    /// Unlike `ChatTurnActivity.parseNarration`, the body keeps its Markdown and length.
    public static func tagged(_ markdown: String) -> (tag: ChatIntentTag?, body: String) {
        let rest = markdown.drop(while: { $0.isWhitespace })
        for (tag, prefix) in [(ChatIntentTag.approach, "new approach:"), (.surprise, "surprise:")] {
            guard rest.lowercased().hasPrefix(prefix) else { continue }
            let body = rest.dropFirst(prefix.count).drop(while: { $0 == " " || $0 == "\t" })
            // A bare tag still streaming its first word stays plain text until the words arrive.
            guard !body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { break }
            return (tag, String(body))
        }
        return (nil, markdown)
    }

    /// The stored work notes in `messages`, keyed by the id of the reply they belong to.
    ///
    /// The runner stores a turn's opening line as its own assistant message just ahead of that
    /// turn's reply (`server/internal/runner/chat.go`). It's the only way two assistant messages
    /// share a run turn, so every assistant message followed by another from the same run turn
    /// is a note for the turn's last one. Messages without a run turn are never notes.
    public static func notesByReply(in messages: [API.ChatMessage]) -> [String: [API.ChatMessage]] {
        func turnKey(_ m: API.ChatMessage) -> String? {
            guard m.role == .assistant, let runId = m.runId, !runId.isEmpty, let seq = m.turnSeq else { return nil }
            return "\(runId):\(seq)"
        }
        var out: [String: [API.ChatMessage]] = [:]
        var pending: [API.ChatMessage] = []
        for (i, message) in messages.enumerated() {
            guard let key = turnKey(message) else {
                pending.removeAll()
                continue
            }
            let next = i + 1 < messages.count ? messages[i + 1] : nil
            if next.flatMap(turnKey) == key {
                pending.append(message)
            } else {
                if !pending.isEmpty { out[message.id] = pending }
                pending.removeAll()
            }
        }
        return out
    }
}
