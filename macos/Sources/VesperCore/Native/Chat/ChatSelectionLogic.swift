import Foundation
import VesperClient

extension CcChatSelectionAction: Identifiable, RawRepresentable {
    public init?(rawValue: String) {
        switch rawValue {
        case "quote": self = .quote
        case "thread": self = .thread
        case "explain": self = .explain
        case "clipToKnowledge": self = .clipToKnowledge
        default: return nil
        }
    }

    public var rawValue: String {
        switch self {
        case .quote: "quote"
        case .thread: "thread"
        case .explain: "explain"
        case .clipToKnowledge: "clipToKnowledge"
        }
    }

    public var id: String { rawValue }

    public var label: String {
        ccChatSelectionActionMeta(action: self).label
    }

    public var menuTitle: String {
        ccChatSelectionActionMeta(action: self).menuTitle
    }

    public var systemImage: String {
        ccChatSelectionActionMeta(action: self).systemImage
    }
}

public enum ChatSelectionLogic {
}
