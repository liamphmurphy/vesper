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
                    "tool": .string("mcp__vesper__run_pr_gates"),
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
            "remediation_attempt": 2,
            "max_remediation_attempts": 2,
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
        XCTAssertEqual(decoded.gateReport?.remediationAttempt, 2)
        XCTAssertEqual(decoded.gateReport?.maxRemediationAttempts, 2)
        XCTAssertEqual(decoded.gateReport?.checks.first?.id, "tests")
        XCTAssertTrue(PRGateConfigDisplay.canRemediateGates(decoded.gateReport))
        XCTAssertEqual(
            decoded.gateReport.flatMap(PRGateConfigDisplay.remediationStatusLabel(for:)),
            "Auto-fix exhausted (2/2)"
        )
    }

    func testPRGateConfigDisplayInspectionAndPresetDetection() {
        let cfg = API.RepositoryGateConfig(
            commands: API.PRGateCommandSet(
                build: [API.PRGateCommandSpec(dir: "backend", name: "Go build", run: "go build ./...", whenChanged: ["backend/**"])],
                tests: [API.PRGateCommandSpec(name: "Go test", run: "go test ./...")]
            ),
            forbiddenPatterns: [
                API.PRGatePatternRule(id: "no-panic", name: "No panic", paths: ["**/*.go"], pattern: #"\bpanic\("#),
            ],
            testGlobs: ["**/*_test.go"]
        )
        XCTAssertTrue(PRGateConfigDisplay.hasInspectableRules(cfg))
        let cmdRows = PRGateConfigDisplay.commandRows(for: cfg)
        XCTAssertEqual(cmdRows.count, 2)
        XCTAssertEqual(cmdRows[0].category, "Build")
        XCTAssertEqual(cmdRows[0].dir, "backend")
        XCTAssertEqual(cmdRows[0].run, "go build ./...")
        XCTAssertEqual(PRGateConfigDisplay.patternRows(for: cfg).first?.pattern, #"\bpanic\("#)

        XCTAssertEqual(
            PRGateConfigDisplay.parseRequiredSections("Summary, summary, Testing, "),
            ["Summary", "Testing"]
        )
        XCTAssertEqual(PRGateConfigDisplay.parseRequiredSections(" , "), PRGateConfigDisplay.defaultRequiredSections)

        var std = API.PersonaPRGates(
            autoRemediate: true, blockAutoPush: true, build: true, cleanWorktree: true, codegenSync: false,
            diffBudget: true, draftExempt: true, lint: true, maxChangedFiles: 15, maxChangedLines: 600,
            maxRemediationAttempts: 2, maxTitleLength: 72, noSecretsAndPatterns: true, noUnwiredExports: false, prContract: true,
            requireOverride: true, requiredSections: PRGateConfigDisplay.defaultRequiredSections,
            testPaired: true, tests: true
        )
        XCTAssertEqual(PRGateConfigDisplay.detectedPreset(for: std), .standard)
        var disabledAuto = std
        disabledAuto.autoRemediate = false
        XCTAssertEqual(PRGateConfigDisplay.detectedPreset(for: disabledAuto), .custom)
        var higherCap = std
        higherCap.maxRemediationAttempts = 4
        XCTAssertEqual(PRGateConfigDisplay.detectedPreset(for: higherCap), .custom)
        std.requiredSections = ["Summary", "Testing"]
        XCTAssertEqual(PRGateConfigDisplay.detectedPreset(for: std), .custom)

        let autoFixed = API.PRGateReport(
            blockAutoPush: true, checks: [], failedCount: 0, maxRemediationAttempts: 2,
            passedCount: 3, remediationAttempt: 1, requireOverride: true, runningCount: 0,
            skippedCount: 0, status: .passed, totalCount: 3
        )
        XCTAssertFalse(PRGateConfigDisplay.canRemediateGates(autoFixed))
        XCTAssertEqual(PRGateConfigDisplay.remediationStatusLabel(for: autoFixed), "Auto-fixed (attempt 1/2)")
    }
}
