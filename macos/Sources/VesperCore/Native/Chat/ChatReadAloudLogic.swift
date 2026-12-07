import Foundation
import VesperClient

/// Supported playback speed steps for on-demand message Read Aloud.
public typealias ChatPlaybackRate = CcChatPlaybackRate

extension CcChatPlaybackRate: CaseIterable {
    public static var allCases: [CcChatPlaybackRate] {
        [.x1, .x125, .x15, .x2]
    }

    public var rawValue: Double {
        switch self {
        case .x1: 1.0
        case .x125: 1.25
        case .x15: 1.5
        case .x2: 2.0
        }
    }

    public var label: String {
        ccChatPlaybackRateLabel(rate: self)
    }

    public var floatValue: Float { Float(rawValue) }

    public func next() -> ChatPlaybackRate {
        ccChatPlaybackRateNext(rate: self)
    }
}

public enum ChatReadAloudLogic {
    /// Builds a clean single-line snippet for the floating Read Aloud mini playback bar.
    public static func snippet(from markdown: String, maxLength: Int = 72) -> String {
        ccChatReadAloudSnippet(markdown: markdown, maxLength: Int64(maxLength))
    }
}
