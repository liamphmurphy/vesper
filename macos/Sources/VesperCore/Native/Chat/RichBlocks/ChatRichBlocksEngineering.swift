import Foundation

// MARK: - Engineering rich blocks
//
// Placeholder specs: each kind parses to a failure until its parser lands.

public struct ChatRunSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatRunSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("run blocks aren't drawn yet."))
    }
}

public struct ChatStacktraceSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatStacktraceSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("stacktrace blocks aren't drawn yet."))
    }
}

public struct ChatChangesetSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatChangesetSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("changeset blocks aren't drawn yet."))
    }
}

public struct ChatFlameSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatFlameSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("flame blocks aren't drawn yet."))
    }
}

public struct ChatLogsSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatLogsSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("logs blocks aren't drawn yet."))
    }
}

public struct ChatCronSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatCronSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("cron blocks aren't drawn yet."))
    }
}

public struct ChatCodeTourSpec: ChatRichBlockSpec {
    public var title: String?
    public var markdownFallback: String { "" }

    public static func parse(_ code: String) -> Result<ChatCodeTourSpec, ChatVisualizationError> {
        .failure(ChatVisualizationError("code-tour blocks aren't drawn yet."))
    }
}
