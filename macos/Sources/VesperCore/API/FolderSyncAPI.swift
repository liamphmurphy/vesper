import Foundation
import VesperClient

/// Thin `QueryStore` shim for `GET /api/v1/knowledge/folder-syncs`; all direct calls use Rust `apiFolderSync*`.
public enum FolderSyncAPI {
    public static func list() -> APIRequest<KnowledgeFolderSyncsResponse> {
        .get(peSyncRoutePath(route: "syncs", id: nil) ?? "/knowledge/folder-syncs")
    }
}
