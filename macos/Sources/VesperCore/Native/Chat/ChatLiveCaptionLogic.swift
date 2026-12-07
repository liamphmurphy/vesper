import Foundation
import VesperClient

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

/// Unified ordered text blocks rendered above the bottom activity diorama in a live turn
/// (Text-First + Bottom Diorama).
public struct ChatLiveStreamBlocks: Sendable, Equatable {
    /// Segments closed by tool resets (plus `confirmedOpening` on a mid-turn SSE reconnect when
    /// the client joined after the opening line closed), oldest first.
    public var settled: [String]
    /// True when `liveText` is non-empty and should render at index `settled.count`.
    public var hasLive: Bool

    public init(settled: [String] = [], hasLive: Bool = false) {
        self.settled = settled
        self.hasLive = hasLive
    }

    public var isEmpty: Bool { settled.isEmpty && !hasLive }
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
        ccChatLiveCaptionOutgrows(text: text)
    }

    /// Places a turn's text.
    public static func voice(closedSegments: [String], liveText: String, confirmedOpening: String?) -> ChatLiveVoice {
        let rust = ccChatLiveCaptionVoice(
            closedSegments: closedSegments,
            liveText: liveText,
            confirmedOpening: confirmedOpening
        )
        let placement: ChatLiveTextPlacement? = rust.live.map {
            switch $0 {
            case .opening: .opening
            case .caption: .caption
            case .reply: .reply
            }
        }
        return ChatLiveVoice(
            settledOpening: rust.settledOpening,
            settledCaption: rust.settledCaption,
            settledReplies: rust.settledReplies,
            live: placement
        )
    }

    /// Builds the ordered text-first blocks rendered above the bottom activity diorama (3B).
    public static func streamBlocks(
        closedSegments: [String],
        liveText: String,
        confirmedOpening: String?
    ) -> ChatLiveStreamBlocks {
        let rust = ccChatLiveCaptionStreamBlocks(
            closedSegments: closedSegments,
            liveText: liveText,
            confirmedOpening: confirmedOpening
        )
        return ChatLiveStreamBlocks(settled: rust.settled, hasLive: rust.hasLive)
    }

    /// Character count at which an active prose segment (without an explicit `writing_reply`
    /// lifecycle event) is considered substantive drafting rather than a brief opening line before
    /// a tool call.
    public static let draftingRibbonThreshold = 160

    /// Whether the bottom activity card should smoothly compact into its live mini-diorama ribbon
    /// beneath streaming prose instead of showing the full expanded diorama cockpit.
    public static func shouldCompactBottomDiorama(
        hasVisibleText: Bool,
        isDraftingProse: Bool = false,
        timingPhase: ChatTurnTimingPhase,
        isSettling: Bool,
        isStopping: Bool,
        awaitingApproval: Bool,
        hasSandboxPrep: Bool,
        hasSubagents: Bool,
        hasActiveScript: Bool,
        hasPRGateLive: Bool,
        hasAlertNotices: Bool,
        isQuietOrStuck: Bool,
        stepsExpandedByUser: Bool
    ) -> Bool {
        let phase: CcChatTimingPhase = switch timingPhase {
        case .thinking: .thinking
        case .tool: .tool
        case .writingReply: .writingReply
        }
        return ccChatLiveCaptionShouldCompactDiorama(input: CcChatCompactDioramaInput(
            hasVisibleText: hasVisibleText,
            isDraftingProse: isDraftingProse,
            timingPhase: phase,
            isSettling: isSettling,
            isStopping: isStopping,
            awaitingApproval: awaitingApproval,
            hasSandboxPrep: hasSandboxPrep,
            hasSubagents: hasSubagents,
            hasActiveScript: hasActiveScript,
            hasPrGateLive: hasPRGateLive,
            hasAlertNotices: hasAlertNotices,
            isQuietOrStuck: isQuietOrStuck,
            stepsExpandedByUser: stepsExpandedByUser
        ))
    }

    /// How a caption line renders: its decision tag and text, matching what
    /// `ChatTurnActivity.parseNarration` files once the line closes.
    public static func captionNarration(_ text: String) -> ChatDecisionNarration? {
        guard let rust = ccChatLiveCaptionNarration(text: text) else { return nil }
        let tag: ChatIntentTag? = rust.tag.map {
            switch $0 {
            case .approach: .approach
            case .surprise: .surprise
            }
        }
        return ChatDecisionNarration(text: rust.text, tag: tag)
    }
}
