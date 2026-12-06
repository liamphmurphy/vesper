import Foundation

/// Pure helpers for identifying and filing Knowledge Inbox capture pages.
public enum KnowledgeInboxLogic {
    /// Returns true when a page's path lives inside the top-level `Inbox/` folder.
    public static func isInboxPage(path: String?) -> Bool {
        guard let path else { return false }
        let trimmed = path
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard let slash = trimmed.firstIndex(of: "/") else { return false }
        return trimmed[..<slash].caseInsensitiveCompare("Inbox") == .orderedSame
    }

    /// Normalizes a user-entered folder destination for `KnowledgeAPI.fileCapture`.
    public static func sanitizedFolder(_ raw: String) -> String {
        raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
    }
}
