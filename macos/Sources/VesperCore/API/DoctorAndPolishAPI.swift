import Foundation
import VesperClient

private struct DoctorRouteReq: Encodable { let route: String }
private struct DoctorPathResp: Decodable { let path: String }

private func doctorRoutePath(_ route: String, fallback: String) -> String {
    let json = peAgentsCall(
        op: "doctor.route_path",
        inputJson: RustBridge.encode(DoctorRouteReq(route: route))
    )
    return RustBridge.decode(DoctorPathResp.self, from: json)?.path ?? fallback
}

// MARK: - Doctor / Runtime Health Models

public struct DoctorCheck: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var category: String
    public var status: String // "ok" | "warn" | "error"
    public var summary: String
    public var detail: String
    public var repairAction: String?
    public var repairLabel: String?

    enum CodingKeys: String, CodingKey {
        case id, name, category, status, summary, detail
        case repairAction = "repair_action"
        case repairLabel = "repair_label"
    }

    public init(
        id: String,
        name: String,
        category: String = "runtime",
        status: String = "ok",
        summary: String = "",
        detail: String = "",
        repairAction: String? = nil,
        repairLabel: String? = nil
    ) {
        self.id = id
        self.name = name
        self.category = category
        self.status = status
        self.summary = summary
        self.detail = detail
        self.repairAction = repairAction
        self.repairLabel = repairLabel
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        category = try c.decodeIfPresent(String.self, forKey: .category) ?? "runtime"
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "ok"
        summary = try c.decodeIfPresent(String.self, forKey: .summary) ?? ""
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
        repairAction = try c.decodeIfPresent(String.self, forKey: .repairAction)
        repairLabel = try c.decodeIfPresent(String.self, forKey: .repairLabel)
    }
}

public struct DoctorReport: Codable, Sendable, Equatable {
    public var overall: String
    public var checkedAt: String
    public var hostOS: String
    public var goVersion: String
    public var checks: [DoctorCheck]

    enum CodingKeys: String, CodingKey {
        case overall, checks
        case checkedAt = "checked_at"
        case hostOS = "host_os"
        case goVersion = "go_version"
    }

    public init(
        overall: String = "ok",
        checkedAt: String = "",
        hostOS: String = "",
        goVersion: String = "",
        checks: [DoctorCheck] = []
    ) {
        self.overall = overall
        self.checkedAt = checkedAt
        self.hostOS = hostOS
        self.goVersion = goVersion
        self.checks = checks
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        overall = try c.decodeIfPresent(String.self, forKey: .overall) ?? "ok"
        checkedAt = try c.decodeIfPresent(String.self, forKey: .checkedAt) ?? ""
        hostOS = try c.decodeIfPresent(String.self, forKey: .hostOS) ?? ""
        goVersion = try c.decodeIfPresent(String.self, forKey: .goVersion) ?? ""
        checks = try c.decodeIfPresent([DoctorCheck].self, forKey: .checks) ?? []
    }
}

public struct DoctorRepairResponse: Codable, Sendable, Equatable {
    public var message: String
    public var report: DoctorReport
}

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

public struct HeartbeatConfig: Codable, Sendable, Equatable {
    public var enabled: Bool
    public var intervalMinutes: Int
    public var urgencyThreshold: Int
    public var includeNeedsYou: Bool
    public var includeMail: Bool
    public var includePRChecks: Bool
    public var includeFSRS: Bool
    public var includeCalendar: Bool
    public var notifyBridge: Bool
    public var quietHoursEnabled: Bool
    public var quietHoursStart: String
    public var quietHoursEnd: String

    enum CodingKeys: String, CodingKey {
        case enabled
        case intervalMinutes = "interval_minutes"
        case urgencyThreshold = "urgency_threshold"
        case includeNeedsYou = "include_needs_you"
        case includeMail = "include_mail"
        case includePRChecks = "include_pr_checks"
        case includeFSRS = "include_fsrs"
        case includeCalendar = "include_calendar"
        case notifyBridge = "notify_bridge"
        case quietHoursEnabled = "quiet_hours_enabled"
        case quietHoursStart = "quiet_hours_start"
        case quietHoursEnd = "quiet_hours_end"
    }
}

public struct HeartbeatSignal: Codable, Sendable, Equatable, Identifiable {
    public var id: String { "\(source):\(title)" }
    public var source: String
    public var title: String
    public var detail: String
    public var urgency: Int
    public var count: Int
    public var actionUrl: String?

    enum CodingKeys: String, CodingKey {
        case source, title, detail, urgency, count
        case actionUrl = "action_url"
    }
}

public struct HeartbeatDigest: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var urgencyScore: Int
    public var threshold: Int
    public var interrupted: Bool
    public var summary: String
    public var signals: [HeartbeatSignal]
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id, threshold, interrupted, summary, signals
        case urgencyScore = "urgency_score"
        case createdAt = "created_at"
    }
}

public struct HeartbeatDigestsResponse: Codable, Sendable, Equatable {
    public var digests: [HeartbeatDigest]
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

public struct CapabilityProfile: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var summary: String
    public var rank: Int
    public var ticketEdits: String
    public var pageControl: String
    public var allowShell: Bool
    public var allowExternalWrites: Bool

    enum CodingKeys: String, CodingKey {
        case id, name, summary, rank
        case ticketEdits = "ticket_edits"
        case pageControl = "page_control"
        case allowShell = "allow_shell"
        case allowExternalWrites = "allow_external_writes"
    }
}

public struct CapabilityProfileAssignment: Codable, Sendable, Equatable, Identifiable {
    public var id: String { "\(targetType):\(targetId)" }
    public var targetType: String
    public var targetId: String
    public var targetName: String
    public var profile: String

    enum CodingKeys: String, CodingKey {
        case profile
        case targetType = "target_type"
        case targetId = "target_id"
        case targetName = "target_name"
    }
}

public struct CapabilityProfilesResponse: Codable, Sendable, Equatable {
    public var profiles: [CapabilityProfile]
    public var assignments: [CapabilityProfileAssignment]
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
