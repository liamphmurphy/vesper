import Foundation
import VesperClient

/// Supported playback speed steps for on-demand message Read Aloud.
public enum ChatPlaybackRate: Double, CaseIterable, Sendable, Equatable, Hashable {
    case x1 = 1.0
    case x125 = 1.25
    case x15 = 1.5
    case x2 = 2.0

    private var rustRate: CcChatPlaybackRate {
        switch self {
        case .x1: .x1
        case .x125: .x125
        case .x15: .x15
        case .x2: .x2
        }
    }

    private init(_ rust: CcChatPlaybackRate) {
        switch rust {
        case .x1: self = .x1
        case .x125: self = .x125
        case .x15: self = .x15
        case .x2: self = .x2
        }
    }

    public var label: String {
        ccChatPlaybackRateLabel(rate: rustRate)
    }

    public var floatValue: Float { Float(rawValue) }

    public func next() -> ChatPlaybackRate {
        ChatPlaybackRate(ccChatPlaybackRateNext(rate: rustRate))
    }
}

public enum ChatReadAloudLogic {
    /// Builds a clean single-line snippet for the floating Read Aloud mini playback bar.
    public static func snippet(from markdown: String, maxLength: Int = 72) -> String {
        ccChatReadAloudSnippet(markdown: markdown, maxLength: Int64(maxLength))
    }
}
