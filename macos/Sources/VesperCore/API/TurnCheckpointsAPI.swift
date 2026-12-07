import Foundation
import VesperClient


extension RollbackFileChange: Identifiable {
    public var id: String { path }
}


public enum TurnCheckpointsAPI {
    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peCkptRoutePath(route: route, id: id) ?? fallback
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
