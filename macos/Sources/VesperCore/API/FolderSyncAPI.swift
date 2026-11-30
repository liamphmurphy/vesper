import Foundation

/// One mounted local Markdown / Obsidian folder synced two-way with a Knowledge subtree.
public struct KnowledgeFolderSync: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var localPath: String
    public var knowledgePrefix: String
    public var direction: String // bidirectional | pull_only | push_only
    public var conflictPolicy: String // keep_both | local_wins | vesper_wins
    public var enabled: Bool
    public var filesSynced: Int
    public var openConflicts: Int
    public var lastSyncedAt: String?
    public var lastError: String
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, direction, enabled
        case localPath = "local_path"
        case knowledgePrefix = "knowledge_prefix"
        case conflictPolicy = "conflict_policy"
        case filesSynced = "files_synced"
        case openConflicts = "open_conflicts"
        case lastSyncedAt = "last_synced_at"
        case lastError = "last_error"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        localPath: String,
        knowledgePrefix: String = "",
        direction: String = "bidirectional",
        conflictPolicy: String = "keep_both",
        enabled: Bool = true,
        filesSynced: Int = 0,
        openConflicts: Int = 0,
        lastSyncedAt: String? = nil,
        lastError: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.localPath = localPath
        self.knowledgePrefix = knowledgePrefix
        self.direction = direction
        self.conflictPolicy = conflictPolicy
        self.enabled = enabled
        self.filesSynced = filesSynced
        self.openConflicts = openConflicts
        self.lastSyncedAt = lastSyncedAt
        self.lastError = lastError
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        localPath = try c.decodeIfPresent(String.self, forKey: .localPath) ?? ""
        knowledgePrefix = try c.decodeIfPresent(String.self, forKey: .knowledgePrefix) ?? ""
        direction = try c.decodeIfPresent(String.self, forKey: .direction) ?? "bidirectional"
        conflictPolicy = try c.decodeIfPresent(String.self, forKey: .conflictPolicy) ?? "keep_both"
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        filesSynced = try c.decodeIfPresent(Int.self, forKey: .filesSynced) ?? 0
        openConflicts = try c.decodeIfPresent(Int.self, forKey: .openConflicts) ?? 0
        lastSyncedAt = try c.decodeIfPresent(String.self, forKey: .lastSyncedAt)
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }

    public var displayPath: String {
        let home = NSHomeDirectory()
        if !home.isEmpty && localPath.hasPrefix(home) {
            return "~" + localPath.dropFirst(home.count)
        }
        return localPath
    }

    public var folderName: String {
        let last = (localPath as NSString).lastPathComponent
        return last.isEmpty ? localPath : last
    }

    public var directionLabel: String {
        switch direction {
        case "pull_only": return "Disk → Vesper"
        case "push_only": return "Vesper → Disk"
        default: return "Two-Way"
        }
    }

    public var policyLabel: String {
        switch conflictPolicy {
        case "local_wins": return "Local wins"
        case "vesper_wins": return "Vesper wins"
        default: return "Keep both"
        }
    }
}

public struct KnowledgeFolderSyncsResponse: Codable, Sendable, Equatable {
    public var syncs: [KnowledgeFolderSync]

    public init(syncs: [KnowledgeFolderSync] = []) {
        self.syncs = syncs
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        syncs = try c.decodeIfPresent([KnowledgeFolderSync].self, forKey: .syncs) ?? []
    }

    enum CodingKeys: String, CodingKey { case syncs }
}

public struct FolderSyncReport: Codable, Sendable, Equatable {
    public var syncId: String
    public var pulled: Int
    public var pushed: Int
    public var conflicts: Int
    public var unchanged: Int
    public var skipped: Int
    public var total: Int
    public var errors: [String]

    enum CodingKeys: String, CodingKey {
        case syncId = "sync_id"
        case pulled, pushed, conflicts, unchanged, skipped, total, errors
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        syncId = try c.decodeIfPresent(String.self, forKey: .syncId) ?? ""
        pulled = try c.decodeIfPresent(Int.self, forKey: .pulled) ?? 0
        pushed = try c.decodeIfPresent(Int.self, forKey: .pushed) ?? 0
        conflicts = try c.decodeIfPresent(Int.self, forKey: .conflicts) ?? 0
        unchanged = try c.decodeIfPresent(Int.self, forKey: .unchanged) ?? 0
        skipped = try c.decodeIfPresent(Int.self, forKey: .skipped) ?? 0
        total = try c.decodeIfPresent(Int.self, forKey: .total) ?? 0
        errors = try c.decodeIfPresent([String].self, forKey: .errors) ?? []
    }
}

public struct FolderSyncMutationResponse: Codable, Sendable, Equatable {
    public var sync: KnowledgeFolderSync
    public var report: FolderSyncReport?
}

public struct FolderSyncConflict: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var syncId: String
    public var relPath: String
    public var conflictPath: String
    public var pageId: String?
    public var diskHash: String
    public var vesperHash: String
    public var status: String
    public var createdAt: String
    public var resolvedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, status
        case syncId = "sync_id"
        case relPath = "rel_path"
        case conflictPath = "conflict_path"
        case pageId = "page_id"
        case diskHash = "disk_hash"
        case vesperHash = "vesper_hash"
        case createdAt = "created_at"
        case resolvedAt = "resolved_at"
    }
}

public struct FolderSyncConflictsResponse: Codable, Sendable, Equatable {
    public var conflicts: [FolderSyncConflict]

    public init(conflicts: [FolderSyncConflict] = []) {
        self.conflicts = conflicts
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        conflicts = try c.decodeIfPresent([FolderSyncConflict].self, forKey: .conflicts) ?? []
    }

    enum CodingKeys: String, CodingKey { case conflicts }
}

public struct CreateFolderSyncBody: Encodable, Sendable, Equatable {
    public var localPath: String
    public var knowledgePrefix: String
    public var direction: String
    public var conflictPolicy: String
    public var enabled: Bool

    enum CodingKeys: String, CodingKey {
        case localPath = "local_path"
        case knowledgePrefix = "knowledge_prefix"
        case direction
        case conflictPolicy = "conflict_policy"
        case enabled
    }

    public init(
        localPath: String,
        knowledgePrefix: String,
        direction: String = "bidirectional",
        conflictPolicy: String = "keep_both",
        enabled: Bool = true
    ) {
        self.localPath = localPath
        self.knowledgePrefix = knowledgePrefix
        self.direction = direction
        self.conflictPolicy = conflictPolicy
        self.enabled = enabled
    }
}

public struct UpdateFolderSyncBody: Encodable, Sendable, Equatable {
    public var knowledgePrefix: String?
    public var direction: String?
    public var conflictPolicy: String?
    public var enabled: Bool?

    enum CodingKeys: String, CodingKey {
        case knowledgePrefix = "knowledge_prefix"
        case direction
        case conflictPolicy = "conflict_policy"
        case enabled
    }

    public init(
        knowledgePrefix: String? = nil,
        direction: String? = nil,
        conflictPolicy: String? = nil,
        enabled: Bool? = nil
    ) {
        self.knowledgePrefix = knowledgePrefix
        self.direction = direction
        self.conflictPolicy = conflictPolicy
        self.enabled = enabled
    }
}

public struct ResolveFolderSyncConflictBody: Encodable, Sendable, Equatable {
    public var resolution: String // use_local | use_vesper | dismiss

    public init(resolution: String) {
        self.resolution = resolution
    }
}

public enum FolderSyncAPI {
    public static func list() -> APIRequest<KnowledgeFolderSyncsResponse> {
        APIRequest(
            method: "GET",
            template: "/knowledge/folder-syncs",
            path: "/api/v1/knowledge/folder-syncs",
            decode: .json
        )
    }

    public static func create(_ body: CreateFolderSyncBody) -> APIRequest<FolderSyncMutationResponse> {
        APIRequest(
            method: "POST",
            template: "/knowledge/folder-syncs",
            path: "/api/v1/knowledge/folder-syncs",
            body: .json(body),
            decode: .json
        )
    }

    public static func update(id: String, body: UpdateFolderSyncBody) -> APIRequest<KnowledgeFolderSync> {
        APIRequest(
            method: "PATCH",
            template: "/knowledge/folder-syncs/{id}",
            path: "/api/v1/knowledge/folder-syncs/\(APIPath.escape(id))",
            body: .json(body),
            decode: .json
        )
    }

    public static func delete(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/knowledge/folder-syncs/{id}",
            path: "/api/v1/knowledge/folder-syncs/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    public static func syncNow(id: String) -> APIRequest<FolderSyncMutationResponse> {
        APIRequest(
            method: "POST",
            template: "/knowledge/folder-syncs/{id}/sync",
            path: "/api/v1/knowledge/folder-syncs/\(APIPath.escape(id))/sync",
            decode: .json
        )
    }

    public static func conflicts(syncId: String, status: String = "open") -> APIRequest<FolderSyncConflictsResponse> {
        var query: [URLQueryItem] = []
        if !status.isEmpty {
            query.append(URLQueryItem(name: "status", value: status))
        }
        return APIRequest(
            method: "GET",
            template: "/knowledge/folder-syncs/{id}/conflicts",
            path: "/api/v1/knowledge/folder-syncs/\(APIPath.escape(syncId))/conflicts",
            query: query,
            decode: .json
        )
    }

    public static func resolveConflict(conflictId: String, resolution: String) -> APIRequest<FolderSyncConflict> {
        APIRequest(
            method: "POST",
            template: "/knowledge/folder-syncs/conflicts/{conflict_id}/resolve",
            path: "/api/v1/knowledge/folder-syncs/conflicts/\(APIPath.escape(conflictId))/resolve",
            body: .json(ResolveFolderSyncConflictBody(resolution: resolution)),
            decode: .json
        )
    }
}
