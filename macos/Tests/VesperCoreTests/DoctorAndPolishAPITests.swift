import Foundation
import Testing
@testable import VesperCore

struct DoctorAndPolishAPITests {
    @Test func decodeDoctorReport() throws {
        let json = """
        {
          "overall": "warn",
          "checked_at": "2026-12-03T02:00:00Z",
          "host_os": "darwin/arm64",
          "go_version": "go1.24.0",
          "checks": [
            {
              "id": "postgres",
              "name": "Postgres & Schema",
              "category": "database",
              "status": "ok",
              "summary": "Connected (2ms) · migration v235"
            },
            {
              "id": "tailscale",
              "name": "Tailscale & Companion Network",
              "category": "network",
              "status": "warn",
              "summary": "Loopback only",
              "repair_action": "refresh_network",
              "repair_label": "Re-probe"
            }
          ]
        }
        """.data(using: .utf8)!

        let report = try JSONDecoder().decode(DoctorReport.self, from: json)
        #expect(report.overall == "warn")
        #expect(report.checks.count == 2)
        #expect(report.checks[1].repairAction == "refresh_network")
    }

    @Test func decodeHeartbeatDigestAndCapabilityProfiles() throws {
        let digestJSON = """
        {
          "id": "019a0000-0000-7000-8000-000000000001",
          "urgency_score": 75,
          "threshold": 60,
          "interrupted": true,
          "summary": "2 Needs You items · 1 meeting in 30m",
          "signals": [
            {
              "source": "needs_you",
              "title": "2 Needs You items",
              "detail": "Pending approvals",
              "urgency": 50,
              "count": 2,
              "action_url": "/inbox"
            }
          ],
          "created_at": "2026-12-03T02:05:00Z"
        }
        """.data(using: .utf8)!

        let digest = try JSONDecoder().decode(HeartbeatDigest.self, from: digestJSON)
        #expect(digest.interrupted)
        #expect(digest.urgencyScore == 75)
        #expect(digest.signals.count == 1)

        #expect(DoctorAPI.report().path == "/api/v1/doctor")
        #expect(HeartbeatAPI.runCheck().path == "/api/v1/heartbeat/run")
        #expect(CapabilityProfilesAPI.list().path == "/api/v1/capability-profiles")
    }
}
