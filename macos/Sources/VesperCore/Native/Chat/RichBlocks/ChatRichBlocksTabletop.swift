import Foundation

// MARK: - Tabletop and story rich blocks
//
// Placeholder specs: each kind parses to a failure until its parser lands.

public struct ChatStatblockSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatStatblockSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("statblock blocks aren't drawn yet."))
    }
}

public struct ChatInitiativeSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatInitiativeSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("initiative blocks aren't drawn yet."))
    }
}

public struct ChatHandoutSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatHandoutSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("handout blocks aren't drawn yet."))
    }
}

public struct ChatSceneSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatSceneSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("scene blocks aren't drawn yet."))
    }
}
