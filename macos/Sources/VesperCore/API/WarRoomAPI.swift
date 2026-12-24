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

extension WarRoomCalibrationBucket: Identifiable {
    public var id: String { "\(minPct)-\(maxPct)-\(label)" }
}

extension WarRoomPersonaPrescienceStat: Identifiable {
    public var id: String { personaId }
}

// MARK: - API Operations (Rust `vesper-client-api` + QueryStore shims)

/// Endpoints for Blind War Room & Calibrated Decision Ledger (`rust/crates/client/vesper-client-api/src/services/workbenches_small.rs`).
public enum WarRoomAPI {
    // QueryStore shims (kept only where `QueryStore` requires `APIRequest`).

    /// `POST /api/v1/war-room/decisions` (for `QueryStore.mutate`)
    public static func createStandaloneDecision(_ body: CommitWarRoomDecisionRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest.post(peWrApiRoutePath(route: "decisions", id: nil) ?? "/war-room/decisions", body: .json(body))
    }

    /// `GET /api/v1/war-room/decisions/due` (for `QueryStore`)
    public static func listDueDecisions() -> APIRequest<WarRoomDecisionListResponse> {
        APIRequest.get(peWrApiRoutePath(route: "due_decisions", id: nil) ?? "/war-room/decisions/due")
    }

    // Rust `ApiHttpTransport` operations.

    public static func deleteSession(id: String, using client: APIClient) async throws {
        try await apiWarRoomDeleteSession(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }

    public static func createStandaloneDecision(_ body: CommitWarRoomDecisionRequest, using client: APIClient) async throws -> WarRoomDecisionEntry {
        try await apiWarRoomCreateStandaloneDecision(config: client.rustSessionConfig, transport: client.asRustTransport(), body: body)
    }

    public static func recordOutcome(decisionId: String, body: RecordWarRoomOutcomeRequest, using client: APIClient) async throws -> WarRoomDecisionEntry {
        try await apiWarRoomRecordOutcome(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            decisionId: decisionId,
            body: body
        )
    }
}
