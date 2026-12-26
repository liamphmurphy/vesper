import Foundation
import VesperClient

// MARK: - Models

extension WarRoomEphemeralPersonaInput {
    public init(from profile: WarRoomPersonaProfile) {
        self.init(
            id: profile.id.isEmpty ? UUID().uuidString.lowercased() : profile.id,
            name: profile.name,
            role: profile.role,
            instructions: profile.instructions,
            color: profile.color,
            model: profile.model
        )
    }
}

extension WarRoomSessionDetail: Identifiable {
    public var id: String { session.id }
}

// MARK: - API Operations (Rust `vesper-client-api`)

/// Endpoints for Blind War Room (`rust/crates/client/vesper-client-api/src/services/workbenches_small.rs`).
public enum WarRoomAPI {
    public static func deleteSession(id: String, using client: APIClient) async throws {
        try await apiWarRoomDeleteSession(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }
}
