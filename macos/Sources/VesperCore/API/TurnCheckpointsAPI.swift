import Foundation
import VesperClient

private struct CheckpointRouteReq: Encodable { let route: String; let id: String? }
private struct CheckpointPathResp: Decodable { let path: String }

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

public enum TurnCheckpointsAPI {
    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        let json = peAgentsCall(
            op: "checkpoints.route_path",
            inputJson: RustBridge.encode(CheckpointRouteReq(route: route, id: id))
        )
        return RustBridge.decode(CheckpointPathResp.self, from: json)?.path ?? fallback
    }

    public static func list(chatId: String) -> APIRequest<TurnCheckpointListResponse> {
        .get(routePath("list", id: chatId, fallback: "/chats/\(APIPath.escape(chatId))/checkpoints"), template: "/chats/{chatId}/checkpoints")
    }

    public static func preview(id: String) -> APIRequest<RollbackPreview> {
        .get(routePath("preview", id: id, fallback: "/checkpoints/\(APIPath.escape(id))/preview"), template: "/checkpoints/{id}/preview")
    }

    public static func executeRollback(id: String, selectedFiles: [String]) -> APIRequest<RollbackExecuteResponse> {
        struct Body: Encodable, Sendable {
            let selected_files: [String]
        }
        return .post(
            routePath("rollback", id: id, fallback: "/checkpoints/\(APIPath.escape(id))/rollback"),
            template: "/checkpoints/{id}/rollback",
            body: .json(Body(selected_files: selectedFiles))
        )
    }
}

extension APIClient {
    public func listTurnCheckpoints(chatId: String) async throws -> [TurnCheckpoint] {
        try await send(TurnCheckpointsAPI.list(chatId: chatId)).checkpoints
    }

    public func previewTurnCheckpoint(id: String) async throws -> RollbackPreview {
        try await send(TurnCheckpointsAPI.preview(id: id))
    }

    public func executeTurnRollback(id: String, selectedFiles: [String]) async throws -> RollbackExecuteResponse {
        try await send(TurnCheckpointsAPI.executeRollback(id: id, selectedFiles: selectedFiles))
    }
}
