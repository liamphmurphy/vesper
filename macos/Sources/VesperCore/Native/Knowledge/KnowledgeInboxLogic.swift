import Foundation
import VesperClient

/// Pure helpers for identifying and filing Knowledge Inbox capture pages.
public enum KnowledgeInboxLogic {
    /// Returns true when a page's path lives inside the top-level `Inbox/` folder.
    public static func isInboxPage(path: String?) -> Bool {
        knInboxIsInboxPage(path: path)
    }

    /// Normalizes a user-entered folder destination for `KnowledgeAPI.fileCapture`.
    public static func sanitizedFolder(_ raw: String) -> String {
        knInboxSanitizedFolder(raw: raw)
    }
}
