import Foundation

// MARK: - Interactive and everyday rich blocks
//
// Placeholder specs: each kind parses to a failure until its parser lands.

public struct ChatAskSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatAskSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("ask blocks aren't drawn yet."))
    }
}

public struct ChatQuizSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatQuizSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("quiz blocks aren't drawn yet."))
    }
}

public struct ChatWeekSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatWeekSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("week blocks aren't drawn yet."))
    }
}

public struct ChatWorkoutSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatWorkoutSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("workout blocks aren't drawn yet."))
    }
}

public struct ChatRecipeSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatRecipeSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("recipe blocks aren't drawn yet."))
    }
}

public struct ChatItinerarySpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatItinerarySpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("itinerary blocks aren't drawn yet."))
    }
}
