import Foundation

/// Where the text streaming right now renders in a running turn.
public enum ChatLiveTextPlacement: Sendable, Equatable {
    /// The turn's first line, above the working card. It lands there whichever way the turn
    /// goes: a tool call makes it the opening line (stored as its own message there), and a
    /// turn without tools makes it the reply.
    case opening
    /// A later line short enough for the card's character to say in its caption.
    case caption
    /// A later line that outgrew the caption, shown as reply text under the card.
    case reply
}

/// Everything a running turn has said or is saying, placed so that a tool call's reset never
/// moves or removes a line.
public struct ChatLiveVoice: Sendable, Equatable {
    /// The turn's first line after a tool call closed it.
    public var settledOpening: String?
    /// The newest closed mid-turn line that fit a caption. It stays in the card until a newer
    /// caption streams.
    public var settledCaption: String?
    /// Closed mid-turn lines that outgrew a caption, oldest first. They stay under the card for
    /// the rest of the turn.
    public var settledReplies: [String]
    /// Where the text streaming right now renders, or nil when nothing is streaming.
    public var live: ChatLiveTextPlacement?

    public init(
        settledOpening: String? = nil,
        settledCaption: String? = nil,
        settledReplies: [String] = [],
        live: ChatLiveTextPlacement? = nil
    ) {
        self.settledOpening = settledOpening
        self.settledCaption = settledCaption
        self.settledReplies = settledReplies
        self.live = live
    }
}

/// Places a running turn's streamed text: the first line above the card, later lines in the
/// card's caption, and anything too long for a caption under the card. Nothing it places
/// depends on a `chat.delta` reset, so a tool call starting never unmounts text.
public enum ChatLiveCaptionLogic {
    /// Longest line (trimmed characters) the caption holds before it moves under the card.
    public static let maxCaptionCharacters = 170

    /// True when `text` reads as a reply rather than a one-line remark: it's longer than a
    /// caption, or has a paragraph break, a fence, or a block (list, heading, quote, table).
    /// It only flips from false to true as text is appended, so a line graduates at most once.
    public static func outgrowsCaption(_ text: String) -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.count > maxCaptionCharacters { return true }
        if trimmed.contains("\n\n") || trimmed.contains("```") || trimmed.contains("~~~") { return true }
        return trimmed.split(separator: "\n").contains { startsMarkdownBlock($0) }
    }

    /// Places a turn's text.
    /// - Parameters:
    ///   - closedSegments: `ChatStreamingTurn.closedSegments`.
    ///   - liveText: `ChatStreamingTurn.rawText`, the segment streaming now.
    ///   - confirmedOpening: the run events' opening line (`ChatTurnActivity.openingLine`).
    ///     When the stream began after the opening line closed (an SSE reconnect mid-turn),
    ///     the events still know it, so the stream's first closed segment isn't mistaken for it.
    public static func voice(closedSegments: [String], liveText: String, confirmedOpening: String?) -> ChatLiveVoice {
        let confirmedOpening = confirmedOpening.flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : $0 }
        var voice = ChatLiveVoice()
        var midTurn = closedSegments[...]
        if let first = closedSegments.first, confirmedOpening.map({ isSameLine(first, $0) }) ?? true {
            voice.settledOpening = first
            midTurn = midTurn.dropFirst()
        }
        for line in midTurn {
            if outgrowsCaption(line) {
                voice.settledReplies.append(line)
            } else {
                voice.settledCaption = line
            }
        }

        let live = liveText.trimmingCharacters(in: .whitespacesAndNewlines)
        if !live.isEmpty {
            if closedSegments.isEmpty && confirmedOpening == nil {
                voice.live = .opening
            } else {
                voice.live = outgrowsCaption(live) ? .reply : .caption
            }
        }
        return voice
    }

    /// How a caption line renders: its decision tag and text, matching what
    /// `ChatTurnActivity.parseNarration` files once the line closes. A line still streaming
    /// that `parseNarration` can't read yet (such as a bare `Surprise:`) shows as plain text.
    public static func captionNarration(_ text: String) -> ChatDecisionNarration? {
        if let parsed = ChatTurnActivity.parseNarration(text) {
            return ChatDecisionNarration(text: parsed.text, tag: parsed.tag)
        }
        let collapsed = collapseWhitespace(text)
        return collapsed.isEmpty ? nil : ChatDecisionNarration(text: collapsed)
    }

    /// Whether a streamed line and a run event's copy of it are the same line. The events cap
    /// the opening line at 280 characters, so a prefix counts.
    static func isSameLine(_ streamed: String, _ event: String) -> Bool {
        let a = collapseWhitespace(streamed)
        let b = collapseWhitespace(event)
        guard !a.isEmpty, !b.isEmpty else { return false }
        return a.hasPrefix(b) || b.hasPrefix(a)
    }

    private static func collapseWhitespace(_ text: String) -> String {
        text.split(whereSeparator: { $0.isWhitespace || $0.isNewline }).joined(separator: " ")
    }

    private static func startsMarkdownBlock(_ line: Substring) -> Bool {
        let s = line.drop(while: { $0 == " " || $0 == "\t" })
        guard let first = s.first else { return false }
        switch first {
        case "#":
            let hashes = s.prefix(while: { $0 == "#" }).count
            return hashes <= 6 && s.dropFirst(hashes).first == " "
        case ">", "|":
            return true
        case "-", "*", "+":
            return s.dropFirst().first == " "
        case "0"..."9":
            let rest = s.drop(while: { $0.isNumber })
            return (rest.first == "." || rest.first == ")") && rest.dropFirst().first == " "
        default:
            return false
        }
    }
}
