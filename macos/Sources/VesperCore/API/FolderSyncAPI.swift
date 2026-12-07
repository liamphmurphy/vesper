import Foundation
import VesperClient

/// One mounted local Markdown / Obsidian folder synced two-way with a Knowledge subtree.
extension KnowledgeFolderSync {
    public var displayPath: String {
        peSyncDisplayPath(localPath: localPath, homeDir: NSHomeDirectory())
    }
    public var folderName: String {
        peSyncFolderName(localPath: localPath)
    }
    public var directionLabel: String {
        peSyncDirectionLabel(direction: direction)
    }
    public var policyLabel: String {
        peSyncPolicyLabel(conflictPolicy: conflictPolicy)
    }
}


public enum FolderSyncAPI {
    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peSyncRoutePath(route: route, id: id) ?? fallback
    }

    public static func list() -> APIRequest<KnowledgeFolderSyncsResponse> {
        .get(routePath("syncs", fallback: "/knowledge/folder-syncs"))
    }

    public static func create(_ body: CreateFolderSyncBody) -> APIRequest<FolderSyncMutationResponse> {
        .post(routePath("syncs", fallback: "/knowledge/folder-syncs"), body: .json(body))
    }

    public static func update(id: String, body: UpdateFolderSyncBody) -> APIRequest<KnowledgeFolderSync> {
        .patch(routePath("sync", id: id, fallback: "/knowledge/folder-syncs/\(APIPath.escape(id))"), template: "/knowledge/folder-syncs/{id}", body: .json(body))
    }

    public static func delete(id: String) -> APIRequest<APIEmpty> {
        .delete(routePath("sync", id: id, fallback: "/knowledge/folder-syncs/\(APIPath.escape(id))"), template: "/knowledge/folder-syncs/{id}", decode: .empty)
    }

    public static func syncNow(id: String) -> APIRequest<FolderSyncMutationResponse> {
        .post(routePath("sync_now", id: id, fallback: "/knowledge/folder-syncs/\(APIPath.escape(id))/sync"), template: "/knowledge/folder-syncs/{id}/sync")
    }

    public static func conflicts(syncId: String, status: String = "open") -> APIRequest<FolderSyncConflictsResponse> {
        .get(
            routePath("conflicts", id: syncId, fallback: "/knowledge/folder-syncs/\(APIPath.escape(syncId))/conflicts"),
            template: "/knowledge/folder-syncs/{id}/conflicts",
            query: APIQuery.items(("status", status.isEmpty ? nil : status))
        )
    }

    public static func resolveConflict(conflictId: String, resolution: String) -> APIRequest<FolderSyncConflict> {
        .post(
            routePath("resolve_conflict", id: conflictId, fallback: "/knowledge/folder-syncs/conflicts/\(APIPath.escape(conflictId))/resolve"),
            template: "/knowledge/folder-syncs/conflicts/{conflict_id}/resolve",
            body: .json(ResolveFolderSyncConflictBody(resolution: resolution))
        )
    }
}
