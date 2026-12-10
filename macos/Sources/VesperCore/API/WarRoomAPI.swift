import Foundation
import VesperClient

// MARK: - Models

/// Snapshot of a persona participating in a War Room deliberation (`rust/crates/vesper-dev/src/warroom/types.rs`).

/// Input payload for a session-scoped temporary persona created just for one War Room.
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


/// One candidate option compared in the Phase 3 synthesis trade-off matrix.

/// Minority or critical objection recorded in the Phase 3 Dissent Register.

/// Structured Phase 3 synthesis stored on a War Room session.

/// One War Room deliberation session.

/// One blind position paper (`phase == "blind"`) or red-team critique (`phase == "red_team"`).

/// An alternative option considered and not chosen when committing a decision.

/// One calibrated decision in the Calibrated Decision Ledger.

/// Full War Room session bundle with personas, blind papers, red-team critiques, and linked decisions.
extension WarRoomSessionDetail: Identifiable {
    public var id: String { session.id }
}

/// Reviewed decision aggregation for one stated confidence band (e.g. `50–59%` .. `90–99%`).
extension WarRoomCalibrationBucket: Identifiable {
    public var id: String { "\(minPct)-\(maxPct)-\(label)" }
}

/// Tracks how often a persona was credited as prescient across reviewed decisions.
extension WarRoomPersonaPrescienceStat: Identifiable {
    public var id: String { personaId }
}

/// Aggregate Brier calibration score, confidence buckets, and persona prescience leaderboard.

// MARK: - Envelope & Request Bodies


// MARK: - API Operations

/// Endpoints for Blind War Room & Calibrated Decision Ledger (`rust/crates/vesper-http/src/routes/dev_phase2.rs`).
public enum WarRoomAPI {
    public static let sessionsInvalidation = QueryInvalidation(prefixes: [["war-room", "sessions"]])
    public static let decisionsInvalidation = QueryInvalidation(prefixes: [
        ["war-room", "decisions"],
        ["war-room", "calibration"],
    ])
    public static let allInvalidation = QueryInvalidation(prefixes: [["war-room"]])

    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peWrApiRoutePath(route: route, id: id) ?? fallback
    }

    /// 1. `GET /api/v1/war-room/sessions`
    public static func listSessions() -> APIRequest<WarRoomSessionListResponse> {
        APIRequest.get(routePath("sessions", fallback: "/war-room/sessions"))
    }

    /// 2. `POST /api/v1/war-room/sessions`
    public static func createSession(_ body: CreateWarRoomSessionRequest) -> APIRequest<WarRoomSessionDetail> {
        APIRequest.post(routePath("sessions", fallback: "/war-room/sessions"), body: .json(body))
    }

    /// 3. `GET /api/v1/war-room/sessions/{id}`
    public static func getSession(id: String) -> APIRequest<WarRoomSessionDetail> {
        APIRequest.get(routePath("session", id: id, fallback: "/war-room/sessions/\(APIPath.escape(id))"), template: "/war-room/sessions/{id}")
    }

    /// 4. `DELETE /api/v1/war-room/sessions/{id}`
    public static func deleteSession(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete(routePath("session", id: id, fallback: "/war-room/sessions/\(APIPath.escape(id))"), template: "/war-room/sessions/{id}", decode: .empty)
    }

    /// 5. `POST /api/v1/war-room/sessions/{id}/run`
    public static func runSession(id: String, phase: String? = "all") -> APIRequest<WarRoomSessionDetail> {
        APIRequest.post(
            routePath("run_session", id: id, fallback: "/war-room/sessions/\(APIPath.escape(id))/run"),
            template: "/war-room/sessions/{id}/run",
            body: .json(RunWarRoomDeliberationRequest(phase: phase))
        )
    }

    /// 6. `POST /api/v1/war-room/sessions/{id}/commit`
    public static func commitDecision(sessionId: String, body: CommitWarRoomDecisionRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest.post(
            routePath("commit_decision", id: sessionId, fallback: "/war-room/sessions/\(APIPath.escape(sessionId))/commit"),
            template: "/war-room/sessions/{id}/commit",
            body: .json(body)
        )
    }

    /// 7. `GET /api/v1/war-room/decisions`
    public static func listDecisions(status: String? = nil) -> APIRequest<WarRoomDecisionListResponse> {
        let statusParam = peWrApiNormalizeStatusQuery(status: status)
        return APIRequest.get(routePath("decisions", fallback: "/war-room/decisions"), query: APIQuery.items(("status", statusParam)))
    }

    /// 8. `POST /api/v1/war-room/decisions`
    public static func createStandaloneDecision(_ body: CommitWarRoomDecisionRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest.post(routePath("decisions", fallback: "/war-room/decisions"), body: .json(body))
    }

    /// 9. `GET /api/v1/war-room/decisions/due`
    public static func listDueDecisions() -> APIRequest<WarRoomDecisionListResponse> {
        APIRequest.get(routePath("due_decisions", fallback: "/war-room/decisions/due"))
    }

    /// 10. `POST /api/v1/war-room/decisions/{id}/outcome`
    public static func recordOutcome(decisionId: String, body: RecordWarRoomOutcomeRequest) -> APIRequest<WarRoomDecisionEntry> {
        APIRequest.post(
            routePath("record_outcome", id: decisionId, fallback: "/war-room/decisions/\(APIPath.escape(decisionId))/outcome"),
            template: "/war-room/decisions/{id}/outcome",
            body: .json(body)
        )
    }

    /// 11. `GET /api/v1/war-room/calibration`
    public static func getCalibration() -> APIRequest<WarRoomCalibrationStats> {
        APIRequest.get(routePath("calibration", fallback: "/war-room/calibration"))
    }

    /// 12. `POST /api/v1/war-room/suggest-panel`
    public static func suggestPanel(_ body: SuggestWarRoomPanelRequest) -> APIRequest<SuggestWarRoomPanelResponse> {
        APIRequest.post(routePath("suggest_panel", fallback: "/war-room/suggest-panel"), body: .json(body))
    }
}
