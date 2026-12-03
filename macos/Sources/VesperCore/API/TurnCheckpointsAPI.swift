import Foundation

public struct TurnCheckpoint: Codable, Sendable, Equatable, Identifiable {
    public let id: String
    public let workspaceId: String
    public let chatId: String
    public let turnIndex: Int
    public let kind: String
    public let workspacePath: String
    public let gitTreeSha: String?
    public let snapshotPath: String?
    public let snapshotBytes: Int64
    public let fallbackReason: String?
    public let knowledgePageIds: [String]
    public let knowledgeVersionIds: [String]
    public let createdAt: String
    public let rolledBackAt: String?

    enum CodingKeys: String, CodingKey {
        case id, kind
        case workspaceId = "workspace_id"
        case chatId = "chat_id"
        case turnIndex = "turn_index"
        case workspacePath = "workspace_path"
        case gitTreeSha = "git_tree_sha"
        case snapshotPath = "snapshot_path"
        case snapshotBytes = "snapshot_bytes"
        case fallbackReason = "fallback_reason"
        case knowledgePageIds = "knowledge_page_ids"
        case knowledgeVersionIds = "knowledge_version_ids"
        case createdAt = "created_at"
        case rolledBackAt = "rolled_back_at"
    }
}

public struct TurnCheckpointListResponse: Codable, Sendable, Equatable {
    public let checkpoints: [TurnCheckpoint]
}

public struct RollbackFileChange: Codable, Sendable, Equatable, Identifiable {
    public var id: String { path }
    public let path: String
    public let status: String
    public let conflicted: Bool
    public let defaultSelected: Bool

    enum CodingKeys: String, CodingKey {
        case path, status, conflicted
        case defaultSelected = "default_selected"
    }
}

public struct RollbackPreview: Codable, Sendable, Equatable {
    public let checkpoint: TurnCheckpoint
    public let files: [RollbackFileChange]
    public let patch: String?
}

public struct RollbackExecuteResponse: Codable, Sendable, Equatable {
    public let rolledBack: Bool
    public let checkpointId: String

    enum CodingKeys: String, CodingKey {
        case rolledBack = "rolled_back"
        case checkpointId = "checkpoint_id"
    }
}

extension APIClient {
    public func listTurnCheckpoints(chatId: String) async throws -> [TurnCheckpoint] {
        let resp: TurnCheckpointListResponse = try await get("/api/v1/chats/\(chatId)/checkpoints")
        return resp.checkpoints
    }

    public func previewTurnCheckpoint(id: String) async throws -> RollbackPreview {
        try await get("/api/v1/checkpoints/\(id)/preview")
    }

    public func executeTurnRollback(id: String, selectedFiles: [String]) async throws -> RollbackExecuteResponse {
        struct Body: Encodable {
            let selected_files: [String]
        }
        let body = try JSONEncoder().encode(Body(selected_files: selectedFiles))
        let data = try await request("POST", "/api/v1/checkpoints/\(id)/rollback", body: body)
        return try JSONDecoder().decode(RollbackExecuteResponse.self, from: data)
    }
}
