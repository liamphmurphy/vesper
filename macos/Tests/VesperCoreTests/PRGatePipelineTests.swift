import Foundation
import XCTest
@testable import VesperCore

final class PRGatePipelineTests: XCTestCase {
    private func report(_ json: String) throws -> API.PRGateReport {
        try JSONDecoder().decode(API.PRGateReport.self, from: Data(json.utf8))
    }

    private let selfCheckJSON = """
      "self_check": {
        "head_sha": "a1b2c3d4e5f6",
        "status": "passed",
        "passed_count": 3, "failed_count": 0, "total_count": 3,
        "duration_ms": 1700,
        "checks": [
          { "id": "pr_contract", "tier": 1, "status": "passed", "duration_ms": 1 },
          { "id": "lint", "tier": 2, "status": "passed", "duration_ms": 30 },
          { "id": "tests", "tier": 2, "status": "passed", "duration_ms": 1500 }
        ]
      },
    """

    func testFullReuseShowsSameCommitConfirmation() throws {
        let r = try report("""
        {
          "status": "passed", "duration_ms": 40, "head_sha": "a1b2c3d4e5f6",
          \(selfCheckJSON)
          "passed_count": 3, "failed_count": 0, "skipped_count": 0, "running_count": 0, "total_count": 3,
          "block_auto_push": false, "require_override": false,
          "checks": [
            { "id": "pr_contract", "name": "PR contract", "tier": 1, "category": "structure", "status": "passed", "duration_ms": 2, "blocking": true },
            { "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "passed", "reused": true, "blocking": true },
            { "id": "tests", "name": "Tests pass", "tier": 2, "category": "verification", "status": "passed", "reused": true, "blocking": true }
          ]
        }
        """)
        let pipeline = try XCTUnwrap(PRGatePipeline(report: r, pushState: .pending))
        XCTAssertNil(pipeline.missReason)
        XCTAssertEqual(pipeline.stages.map(\.tone), [.passed, .passed, .pending])
        XCTAssertEqual(pipeline.stages[0].detail, "run_pr_gates · 3/3 · 1.7s")
        XCTAssertEqual(pipeline.stages[1].title, "2 · Staging confirm")
        XCTAssertEqual(pipeline.stages[1].detail, "same commit · 2 reused · 40ms")
        XCTAssertEqual(pipeline.stages[2].detail, "waiting for your approval")

        XCTAssertEqual(pipeline.rows.map(\.id), ["pr_contract", "lint", "tests"])
        XCTAssertEqual(pipeline.rows[0].selfCheck?.label, "1ms")
        XCTAssertEqual(pipeline.rows[0].staging.label, "re-checked · 2ms")
        XCTAssertEqual(pipeline.rows[2].selfCheck?.label, "1.5s")
        XCTAssertTrue(pipeline.rows[2].staging.reused)
        XCTAssertEqual(pipeline.rows[2].staging.label, "reused")
    }

    func testReuseMissIsExplainedOnTheStagingStage() throws {
        let r = try report("""
        {
          "status": "running", "head_sha": "e4f5a6b7c8d9",
          "reuse_miss_reason": "HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates",
          \(selfCheckJSON)
          "passed_count": 1, "failed_count": 0, "skipped_count": 0, "running_count": 1, "total_count": 3,
          "block_auto_push": false, "require_override": false,
          "checks": [
            { "id": "pr_contract", "name": "PR contract", "tier": 1, "category": "structure", "status": "passed", "blocking": true },
            { "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "running", "blocking": true },
            { "id": "tests", "name": "Tests pass", "tier": 2, "category": "verification", "status": "pending", "blocking": true }
          ]
        }
        """)
        let pipeline = try XCTUnwrap(PRGatePipeline(report: r, pushState: .staging))
        XCTAssertEqual(pipeline.missReason, "HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates")
        XCTAssertEqual(pipeline.stages[1].tone, .warning)
        XCTAssertEqual(pipeline.stages[1].title, "2 · Staging re-run")
        XCTAssertEqual(pipeline.stages[1].detail, "1/3 · HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates")
        XCTAssertEqual(pipeline.stages[2].detail, "after staging")
        XCTAssertEqual(pipeline.rows[1].staging.label, "running…")
        XCTAssertEqual(pipeline.rows[2].staging.label, "queued")
    }

    func testFailedStagingBlocksThePush() throws {
        let r = try report("""
        {
          "status": "failed",
          \(selfCheckJSON)
          "passed_count": 1, "failed_count": 1, "skipped_count": 0, "running_count": 0, "total_count": 2,
          "block_auto_push": true, "require_override": true,
          "checks": [
            { "id": "pr_contract", "name": "PR contract", "tier": 1, "category": "structure", "status": "passed", "blocking": true },
            { "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "failed", "blocking": true }
          ]
        }
        """)
        let pipeline = try XCTUnwrap(PRGatePipeline(report: r, pushState: .pending))
        XCTAssertEqual(pipeline.stages[1].tone, .failed)
        XCTAssertEqual(pipeline.stages[1].detail, "1 of 2 failed")
        XCTAssertEqual(pipeline.stages[2].detail, "blocked by failed gates")
    }

    func testNoSelfCheckFallsBackToTheChecklist() throws {
        let r = try report("""
        {
          "status": "passed", "passed_count": 1, "failed_count": 0, "skipped_count": 0, "running_count": 0, "total_count": 1,
          "block_auto_push": false, "require_override": false,
          "checks": [
            { "id": "pr_contract", "name": "PR contract", "tier": 1, "category": "structure", "status": "passed", "blocking": true }
          ]
        }
        """)
        XCTAssertNil(PRGatePipeline(report: r, pushState: .pushed))
    }

    func testStagingEventsFoldApartFromTheSelfCheck() {
        func gates(_ seq: Int, stage: String, phase: String, status: String, lint: String) -> ChatRunEvent {
            ChatRunEvent(
                seq: seq,
                type: "lifecycle",
                at: "2023-11-14T22:13:2\(seq)Z",
                payload: [
                    "state": .string("pr_gates"),
                    "stage": .string(stage),
                    "phase": .string(phase),
                    "status": .string(status),
                    "head_sha": .string("a1b2c3d4e5f6"),
                    "passed_count": .int(lint == "passed" ? 1 : 0),
                    "running_count": .int(lint == "running" ? 1 : 0),
                    "total_count": .int(1),
                    "checks": .array([
                        .object([
                            "id": .string("lint"),
                            "name": .string("Lint & format clean"),
                            "tier": .int(2),
                            "status": .string(lint),
                        ]),
                    ]),
                ]
            )
        }
        let events = [
            gates(1, stage: "self_check", phase: "finished", status: "passed", lint: "passed"),
            gates(2, stage: "staging", phase: "running", status: "running", lint: "running"),
        ]
        let folded = ChatTurnActivity.fold(
            events: events,
            since: "2023-11-14T22:13:20Z",
            now: Date(timeIntervalSince1970: 1_700_000_010)
        )
        let selfCheck = try? XCTUnwrap(folded.prGateLive)
        XCTAssertEqual(selfCheck?.stage, "self_check")
        XCTAssertEqual(selfCheck?.isRunning, false, "staging must not overwrite the finished self-check")
        XCTAssertEqual(selfCheck?.headSHA, "a1b2c3d4e5f6")
        XCTAssertEqual(folded.prGateStaging?.isRunning, true)
        XCTAssertEqual(folded.status.phrase, "verifying PR quality gates")
    }

    func testPushSummaryHidesUncountedChanges() {
        XCTAssertEqual(ChatCardDisplay.pushSummary(branch: "feat/x", commitCount: 0, fileCount: 0), "feat/x")
        XCTAssertEqual(ChatCardDisplay.pushSummary(branch: "feat/x", commitCount: 1, fileCount: 4), "feat/x · 1 commit · 4 files")
    }
}
