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
