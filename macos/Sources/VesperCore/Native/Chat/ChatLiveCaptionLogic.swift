import Foundation
import VesperClient

/// Where the text streaming right now renders in a running turn.
public typealias ChatLiveTextPlacement = CcChatLiveTextPlacement

/// Unified ordered text blocks rendered above the bottom activity diorama in a live turn
/// (Text-First + Bottom Diorama).
public typealias ChatLiveStreamBlocks = CcChatLiveStreamBlocks

extension CcChatLiveStreamBlocks {
    public var isEmpty: Bool { settled.isEmpty && !hasLive }
}

/// Everything a running turn has said or is saying, placed so that a tool call's reset never
/// moves or removes a line.
public typealias ChatLiveVoice = CcChatLiveVoice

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
        ccChatLiveCaptionVoice(
            closedSegments: closedSegments,
            liveText: liveText,
            confirmedOpening: confirmedOpening
        )
    }

    /// Builds the ordered text-first blocks rendered above the bottom activity diorama (3B).
    public static func streamBlocks(
        closedSegments: [String],
        liveText: String,
        confirmedOpening: String?
    ) -> ChatLiveStreamBlocks {
        ccChatLiveCaptionStreamBlocks(
            closedSegments: closedSegments,
            liveText: liveText,
            confirmedOpening: confirmedOpening
        )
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
