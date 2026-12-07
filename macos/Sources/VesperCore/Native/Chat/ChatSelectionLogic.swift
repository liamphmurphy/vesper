import Foundation
import VesperClient

/// Actions available from the floating text-selection popover and context menu in chat replies.
public enum ChatSelectionAction: String, CaseIterable, Sendable, Equatable, Identifiable {
    case quote
    case thread
    case explain
    case clipToKnowledge

    public var id: String { rawValue }

    private var rustAction: CcChatSelectionAction {
        switch self {
        case .quote: .quote
        case .thread: .thread
        case .explain: .explain
        case .clipToKnowledge: .clipToKnowledge
        }
    }

    public var label: String {
        ccChatSelectionActionMeta(action: rustAction).label
    }

    public var menuTitle: String {
        ccChatSelectionActionMeta(action: rustAction).menuTitle
    }

    public var systemImage: String {
        ccChatSelectionActionMeta(action: rustAction).systemImage
    }
}

public enum ChatSelectionLogic {
    public static let minChars = 2
    public static let maxExcerptChars = 1500

    public static func cleanSelection(_ raw: String) -> String? {
        ccChatSelectionClean(raw: raw)
    }

    public static func quotePrompt(selection: String, speakerName: String?, hostName: String?) -> String {
        ccChatSelectionQuotePrompt(selection: selection, speakerName: speakerName, hostName: hostName)
    }

    public static func threadPrefill(selection: String) -> String {
        ccChatSelectionThreadPrefill(selection: selection)
    }

    public static func explainPrompt(selection: String) -> String {
        ccChatSelectionExplainPrompt(selection: selection)
    }
}
