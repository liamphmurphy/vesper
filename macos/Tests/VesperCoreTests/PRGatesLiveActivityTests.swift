import Foundation
import XCTest
@testable import VesperCore

final class PRGatesLiveActivityTests: XCTestCase {
    func testFoldsLivePRGateLifecycleEventsAndToolStatuses() {
        let now = Date(timeIntervalSince1970: 1_700_000_020)
        let events: [ChatRunEvent] = [
            ChatRunEvent(
                seq: 1,
                type: "tool_call",
                at: "2023-11-14T22:13:25Z",
                payload: [
                    "id": .string("tc-1"),
                    "tool": .string("mcp__lazyagents__run_pr_gates"),
                    "input": .object(["branch": .string("feat/pr-gates")]),
                ]
            ),
            ChatRunEvent(
                seq: 2,
                type: "lifecycle",
                at: "2023-11-14T22:13:26Z",
                payload: [
                    "state": .string("pr_gates"),
                    "phase": .string("running"),
                    "status": .string("running"),
                    "preset": .string("strict"),
                    "persona_name": .string("Judy"),
                    "repository": .string("https://github.com/acme/vesper.git"),
                    "branch": .string("feat/pr-gates"),
                    "config_source": .string(".vesper/gates.yaml"),
                    "config_modified": .bool(true),
                    "passed_count": .int(1),
                    "failed_count": .int(0),
                    "skipped_count": .int(0),
                    "running_count": .int(1),
                    "total_count": .int(3),
                    "checks": .array([
                        .object([
                            "id": .string("pr_contract"),
                            "name": .string("PR contract enforced"),
                            "tier": .int(1),
                            "category": .string("structure"),
                            "status": .string("passed"),
                            "summary": .string("Title 32/72 chars"),
                            "duration_ms": .int(4),
                            "blocking": .bool(true),
                        ]),
                        .object([
                            "id": .string("lint"),
                            "name": .string("Lint & format clean"),
                            "tier": .int(2),
                            "category": .string("verification"),
                            "status": .string("running"),
                            "command": .string("go vet ./..."),
                            "source": .string(".vesper/gates.yaml"),
                            "blocking": .bool(true),
                        ]),
                        .object([
                            "id": .string("tests"),
                            "name": .string("Tests pass"),
                            "tier": .int(2),
                            "category": .string("verification"),
                            "status": .string("pending"),
                            "blocking": .bool(true),
                        ]),
                    ]),
                ]
            ),
        ]

        let folded = ChatTurnActivity.fold(events: events, since: "2023-11-14T22:13:20Z", now: now)
        XCTAssertEqual(folded.status.kind, .tests)
        XCTAssertEqual(folded.status.phrase, "verifying PR quality gates")
        XCTAssertEqual(folded.activeTarget, "Lint & format clean · go vet ./...")

        let live = try? XCTUnwrap(folded.prGateLive)
        XCTAssertEqual(live?.preset, "strict")
        XCTAssertEqual(live?.configSource, ".vesper/gates.yaml")
        XCTAssertEqual(live?.configModified, true)
        XCTAssertEqual(live?.isRunning, true)
        XCTAssertEqual(live?.checks.count, 3)
        XCTAssertEqual(live?.activeCheck?.id, "lint")
        XCTAssertEqual(live?.completedCount, 1)
    }

    func testPRGateMCPToolStatusAndTargets() {
        XCTAssertEqual(
            ChatTurnActivity.statusOf(tool: "infer_repo_gates", input: .object([:])).phrase,
            "analyzing repository for gates.yaml"
        )
        XCTAssertEqual(
            ChatTurnActivity.statusOf(tool: "propose_pr_gate_settings", input: .object([:])).phrase,
            "proposing PR quality gate settings"
        )
        XCTAssertEqual(
            ChatTurnActivity.targetOf(tool: "validate_gates_yaml", input: .object([:])),
            ".vesper/gates.yaml"
        )
        XCTAssertEqual(
            ChatTurnActivity.targetOf(tool: "propose_pr_gate_settings", input: .object(["persona": .string("Judy")])),
            "Judy"
        )
    }

    func testDecodesPushRequestWithGateReportAndPersonaPRGates() throws {
        let json = """
        {
          "id": "0194f000-0000-7000-8000-000000000001",
          "chat_id": "0194f000-0000-7000-8000-000000000002",
          "chat_title": "PR Gates",
          "repository": "https://github.com/acme/vesper.git",
          "branch": "feat/gates",
          "title": "Add PR gates",
          "body": "## Problem\\nX",
          "draft": false,
          "state": "pending",
          "auto": false,
          "created_at": "2026-12-03T07:00:00Z",
          "commits": [],
          "files": [],
          "gate_report": {
            "status": "failed",
            "preset": "standard",
            "config_source": ".vesper/gates.yaml",
            "config_modified": true,
            "passed_count": 7,
            "failed_count": 1,
            "skipped_count": 0,
            "running_count": 0,
            "total_count": 8,
            "block_auto_push": true,
            "require_override": true,
            "checks": [
              {
                "id": "tests",
                "name": "Tests pass",
                "tier": 2,
                "category": "verification",
                "status": "failed",
                "summary": "1 test failed",
                "blocking": true
              }
            ]
          }
        }
        """
        let decoded = try JSONDecoder().decode(MissionPushRequest.self, from: Data(json.utf8))
        XCTAssertEqual(decoded.gateReport?.status, .failed)
        XCTAssertEqual(decoded.gateReport?.failedCount, 1)
        XCTAssertEqual(decoded.gateReport?.configModified, true)
        XCTAssertEqual(decoded.gateReport?.requireOverride, true)
        XCTAssertEqual(decoded.gateReport?.checks.first?.id, "tests")
    }
}
