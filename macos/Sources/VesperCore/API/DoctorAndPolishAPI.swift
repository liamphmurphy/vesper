import Foundation
import VesperClient

private func doctorRoutePath(_ route: String, fallback: String) -> String {
    peDocRoutePath(route: route) ?? fallback
}

// MARK: - Doctor / Runtime Health Models


public enum DoctorAPI {
    /// GET /api/v1/doctor
    public static func report() -> APIRequest<DoctorReport> {
        .get(doctorRoutePath("doctor_report", fallback: "/doctor"))
    }

    /// POST /api/v1/doctor/repair
    public static func repair(action: String) -> APIRequest<DoctorRepairResponse> {
        struct Body: Encodable, Sendable { let action: String }
        return .post(doctorRoutePath("doctor_repair", fallback: "/doctor/repair"), body: .json(Body(action: action)))
    }
}

// MARK: - Heartbeat Digest Models & API


extension HeartbeatSignal: Identifiable {
    public var id: String { "\(source):\(title)" }
}


public enum HeartbeatAPI {
    public static func getConfig() -> APIRequest<HeartbeatConfig> {
        .get(doctorRoutePath("heartbeat_config", fallback: "/heartbeat/config"))
    }

    public static func updateConfig(_ config: HeartbeatConfig) -> APIRequest<HeartbeatConfig> {
        .put(doctorRoutePath("heartbeat_config", fallback: "/heartbeat/config"), body: .json(config))
    }

    public static func runCheck() -> APIRequest<HeartbeatDigest> {
        .post(doctorRoutePath("heartbeat_run", fallback: "/heartbeat/run"))
    }

    public static func listDigests(limit: Int = 10) -> APIRequest<HeartbeatDigestsResponse> {
        .get(doctorRoutePath("heartbeat_digests", fallback: "/heartbeat/digests"), query: APIQuery.items(("limit", limit)))
    }
}

// MARK: - Capability Profiles Models & API


extension CapabilityProfileAssignment: Identifiable {
    public var id: String { "\(targetType):\(targetId)" }
}


public enum CapabilityProfilesAPI {
    public static func list() -> APIRequest<CapabilityProfilesResponse> {
        .get(doctorRoutePath("capability_profiles", fallback: "/capability-profiles"))
    }

    public static func assign(targetType: String, targetId: String, profile: String) -> APIRequest<APIEmpty> {
        struct Body: Encodable, Sendable {
            let target_type: String
            let target_id: String
            let profile: String
        }
        return .put(
            doctorRoutePath("capability_profiles_assign", fallback: "/capability-profiles/assign"),
            body: .json(Body(target_type: targetType, target_id: targetId, profile: profile)),
            decode: .empty
        )
    }
}
