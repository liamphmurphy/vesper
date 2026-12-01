import Foundation

// MARK: - Planning and design rich blocks
//
// Placeholder specs: each kind parses to a failure until its parser lands.

public struct ChatEstimateSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatEstimateSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("estimate blocks aren't drawn yet."))
    }
}

public struct ChatDecisionSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatDecisionSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("decision blocks aren't drawn yet."))
    }
}

public struct ChatPositionsSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatPositionsSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("positions blocks aren't drawn yet."))
    }
}

public struct ChatPaletteSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatPaletteSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("palette blocks aren't drawn yet."))
    }
}

public struct ChatGaugeSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatGaugeSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("gauge blocks aren't drawn yet."))
    }
}

public struct ChatAnnotateSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatAnnotateSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("annotate blocks aren't drawn yet."))
    }
}
