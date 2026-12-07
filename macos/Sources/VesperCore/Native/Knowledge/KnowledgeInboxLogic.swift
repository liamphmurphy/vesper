import Foundation
import VesperClient

/// Pure helpers for identifying and filing Knowledge Inbox capture pages.
public enum KnowledgeInboxLogic {
    private struct IsInboxPageRequest: Encodable {
        let path: String?
    }

    private struct SanitizedFolderRequest: Encodable {
        let raw: String
    }

    private struct BoolResponse: Decodable {
        let value: Bool
    }

    private struct StringResponse: Decodable {
        let value: String
    }

    /// Returns true when a page's path lives inside the top-level `Inbox/` folder.
    public static func isInboxPage(path: String?) -> Bool {
        let json = knCoreCall(
            op: "inbox.is_inbox_page",
            inputJson: RustBridge.encode(IsInboxPageRequest(path: path))
        )
        return RustBridge.decode(BoolResponse.self, from: json)?.value ?? false
    }

    /// Normalizes a user-entered folder destination for `KnowledgeAPI.fileCapture`.
    public static func sanitizedFolder(_ raw: String) -> String {
        let json = knCoreCall(
            op: "inbox.sanitized_folder",
            inputJson: RustBridge.encode(SanitizedFolderRequest(raw: raw))
        )
        return RustBridge.decode(StringResponse.self, from: json)?.value ?? ""
    }
}
