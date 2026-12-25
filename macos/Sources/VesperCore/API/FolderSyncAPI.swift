import Foundation
import VesperClient

/// One mounted local Markdown / Obsidian folder synced two-way with a Knowledge subtree.
extension KnowledgeFolderSync {
    public var folderName: String {
        peSyncFolderName(localPath: localPath)
    }
}

/// Thin `QueryStore` shim for `GET /api/v1/knowledge/folder-syncs`; all direct calls use Rust `apiFolderSync*`.
public enum FolderSyncAPI {
    public static func list() -> APIRequest<KnowledgeFolderSyncsResponse> {
        .get(peSyncRoutePath(route: "syncs", id: nil) ?? "/knowledge/folder-syncs")
    }
}
