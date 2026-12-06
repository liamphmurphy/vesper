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
        let pipeline = PRGatePipeline(report: r, pushState: .pending)
        XCTAssertTrue(pipeline.hasSelfCheck)
        XCTAssertNil(pipeline.missReason)
        XCTAssertEqual(pipeline.stages.map(\.tone), [.passed, .passed, .pending])
        XCTAssertEqual(pipeline.stages[0].detail, "run_pr_gates · 3/3 · 1.7s")
        XCTAssertEqual(pipeline.stages[1].title, "2 · Staging confirm")
        XCTAssertEqual(pipeline.stages[1].detail, "same commit · 2 reused · 40ms")
        XCTAssertEqual(pipeline.stages[2].detail, "waiting for your approval")

        XCTAssertEqual(pipeline.rows.map(\.id), ["pr_contract", "lint", "tests"])
        XCTAssertEqual(pipeline.rows[0].selfCheck?.label, "1ms")
        XCTAssertEqual(pipeline.rows[0].staging?.label, "re-checked · 2ms")
        XCTAssertEqual(pipeline.rows[2].selfCheck?.label, "1.5s")
        XCTAssertEqual(pipeline.rows[2].staging?.reused, true)
        XCTAssertEqual(pipeline.rows[2].staging?.label, "reused")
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
        let pipeline = PRGatePipeline(report: r, pushState: .staging)
        XCTAssertEqual(pipeline.missReason, "HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates")
        XCTAssertEqual(pipeline.stages[1].tone, .warning)
        XCTAssertEqual(pipeline.stages[1].title, "2 · Staging re-run")
        XCTAssertEqual(pipeline.stages[1].detail, "1/3 · HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates")
        XCTAssertEqual(pipeline.stages[2].detail, "after staging")
        XCTAssertEqual(pipeline.rows[1].staging?.label, "running…")
        XCTAssertEqual(pipeline.rows[2].staging?.label, "queued")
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
        let pipeline = PRGatePipeline(report: r, pushState: .pending)
        XCTAssertEqual(pipeline.stages[1].tone, .failed)
        XCTAssertEqual(pipeline.stages[1].detail, "1 of 2 failed")
        XCTAssertEqual(pipeline.stages[2].detail, "blocked by failed gates")
    }

    func testNoSelfCheckBuildsTwoStageStagingPipeline() throws {
        let r = try report("""
        {
          "status": "passed", "duration_ms": 950,
          "passed_count": 2, "failed_count": 0, "skipped_count": 0, "running_count": 0, "total_count": 2,
          "block_auto_push": false, "require_override": false,
          "checks": [
            { "id": "pr_contract", "name": "PR contract", "tier": 1, "category": "structure", "status": "passed", "duration_ms": 3, "blocking": true },
            { "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "passed", "duration_ms": 900, "blocking": true }
          ]
        }
        """)
        let pipeline = PRGatePipeline(report: r, pushState: .pushed)
        XCTAssertFalse(pipeline.hasSelfCheck)
        XCTAssertEqual(pipeline.stages.map(\.title), ["1 · Staging gates", "2 · Push"])
        XCTAssertEqual(pipeline.stages.map(\.tone), [.passed, .passed])
        XCTAssertEqual(pipeline.stages[0].detail, "2/2 passed · 950ms")
        XCTAssertEqual(pipeline.stages[1].detail, "pushed")
        XCTAssertNil(pipeline.rows[0].selfCheck)
        XCTAssertEqual(pipeline.rows[1].staging?.label, "900ms")
    }

    func testLiveSelfCheckPipelineDuringRunPRGates() {
        let running = ChatPRGateLiveState(
            phase: "progress",
            status: "running",
            preset: "custom",
            branch: "feat/unify-pr-gate-pipeline-card",
            passedCount: 1,
            failedCount: 0,
            runningCount: 1,
            totalCount: 3,
            checks: [
                ChatPRGateCheck(id: "pr_contract", name: "PR contract", tier: 1, status: .passed, durationMs: 4),
                ChatPRGateCheck(id: "tests", name: "Tests pass", tier: 2, status: .running, progressLabel: "2/5 pkgs"),
                ChatPRGateCheck(id: "lint", name: "Lint & format clean", tier: 2, status: .pending),
            ],
            stage: "self_check",
            headSHA: "a1b2c3d4e5f6"
        )
        let pipeline = PRGatePipeline(liveState: running)
        XCTAssertTrue(pipeline.hasSelfCheck)
        XCTAssertEqual(pipeline.stages.map(\.title), ["1 · Self-check", "2 · Staging confirm", "3 · Push"])
        XCTAssertEqual(pipeline.stages.map(\.tone), [.running, .pending, .pending])
        XCTAssertEqual(pipeline.stages[0].detail, "Tests pass · 2/5 pkgs")
        XCTAssertEqual(pipeline.stages[1].detail, "after self-check")
        XCTAssertEqual(pipeline.rows[0].selfCheck?.label, "4ms")
        XCTAssertEqual(pipeline.rows[1].selfCheck?.label, "2/5 pkgs")
        XCTAssertEqual(pipeline.rows[2].selfCheck?.label, "queued")
        XCTAssertNil(pipeline.rows[0].staging)

        let failed = ChatPRGateLiveState(
            phase: "finished",
            status: "failed",
            durationMs: 2400,
            passedCount: 1,
            failedCount: 1,
            totalCount: 2,
            checks: [
                ChatPRGateCheck(id: "pr_contract", name: "PR contract", tier: 1, status: .passed, durationMs: 4),
                ChatPRGateCheck(id: "tests", name: "Tests pass", tier: 2, status: .failed, durationMs: 2300),
            ],
            stage: "self_check"
        )
        let failedPipeline = PRGatePipeline(liveState: failed)
        XCTAssertEqual(failedPipeline.stages[0].tone, .failed)
        XCTAssertEqual(failedPipeline.stages[0].detail, "run_pr_gates · 1 of 2 failed · 2.4s")
        XCTAssertEqual(failedPipeline.stages[1].detail, "fix failed gates first")
    }

    func testLiveSelfCheckBridgesStagingBeforeReportPersistsSelfCheck() throws {
        // Initial push_request gate_report seeded by request_push has no self_check yet.
        let seededReport = try report("""
        {
          "status": "pending",
          "passed_count": 1, "failed_count": 0, "skipped_count": 0, "running_count": 0, "total_count": 3,
          "block_auto_push": false, "require_override": false,
          "checks": [
            { "id": "pr_contract", "name": "PR contract", "tier": 1, "category": "structure", "status": "passed", "duration_ms": 2, "blocking": true },
            { "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "pending", "blocking": true },
            { "id": "tests", "name": "Tests pass", "tier": 2, "category": "verification", "status": "pending", "blocking": true }
          ]
        }
        """)
        let finishedSelfCheck = ChatPRGateLiveState(
            phase: "finished",
            status: "passed",
            durationMs: 17_800,
            passedCount: 3,
            totalCount: 3,
            checks: [
                ChatPRGateCheck(id: "pr_contract", name: "PR contract", tier: 1, status: .passed, durationMs: 1),
                ChatPRGateCheck(id: "lint", name: "Lint & format clean", tier: 2, status: .passed, durationMs: 32),
                ChatPRGateCheck(id: "tests", name: "Tests pass", tier: 2, status: .passed, durationMs: 17_700),
            ],
            stage: "self_check",
            headSHA: "a1b2c3d4e5f6"
        )

        let pipeline = PRGatePipeline(report: seededReport, pushState: .staging, liveSelfCheck: finishedSelfCheck)
        XCTAssertTrue(pipeline.hasSelfCheck)
        XCTAssertEqual(pipeline.stages.map(\.tone), [.passed, .running, .pending])
        XCTAssertEqual(pipeline.stages[0].detail, "run_pr_gates · 3/3 · 17.8s")
        XCTAssertEqual(pipeline.stages[1].title, "2 · Staging confirm")
        XCTAssertEqual(pipeline.stages[1].detail, "confirming the self-check · 1/3")
        XCTAssertEqual(pipeline.rows[0].selfCheck?.label, "1ms")
        XCTAssertEqual(pipeline.rows[0].staging?.label, "re-checked · 2ms")
        XCTAssertEqual(pipeline.rows[2].selfCheck?.label, "17.7s")
        XCTAssertEqual(pipeline.rows[2].staging?.label, "queued")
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
