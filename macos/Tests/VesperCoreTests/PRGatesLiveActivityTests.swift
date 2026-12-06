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

    func testPRGateConfigDisplayInspectionAndPresetDetection() throws {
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
        XCTAssertNil(PRGateConfigDisplay.skippedGatesNote(for: autoFixed))

        // Asking first changes how the persona behaves, not which gates run.
        var askFirst = API.PersonaPRGates(
            blockAutoPush: true, build: true, cleanWorktree: true, diffBudget: true, lint: true,
            noSecretsAndPatterns: true, prContract: true, requireOverride: true,
            testPaired: true, tests: true
        )
        askFirst.runMode = .ask
        XCTAssertEqual(PRGateConfigDisplay.detectedPreset(for: askFirst), .standard)

        let skipped = try JSONDecoder().decode(API.PRGateReport.self, from: Data("""
        {"status":"skipped","passed_count":1,"failed_count":0,"skipped_count":7,"running_count":0,
         "total_count":8,"block_auto_push":true,"require_override":true,"checks":[],
         "gates_skipped":true,"skip_reason":"  skip PR gates "}
        """.utf8))
        XCTAssertEqual(
            PRGateConfigDisplay.skippedGatesNote(for: skipped),
            "Gates skipped at your request. Only the secrets scan ran, so this push waits for you. You said: “skip PR gates”"
        )
        XCTAssertFalse(PRGateConfigDisplay.canRemediateGates(skipped))
    }

    func testFoldsStreamingPRGateProgressSubcommandsLivenessAndTail() throws {
        let lastOutputStr = "2026-12-05T03:00:00Z"
        let startedStr = "2026-12-05T02:58:00Z"
        let events: [ChatRunEvent] = [
            ChatRunEvent(
                seq: 1,
                type: "lifecycle",
                at: lastOutputStr,
                payload: [
                    "state": .string("pr_gates"),
                    "phase": .string("progress"),
                    "status": .string("running"),
                    "draft_pr_url": .string("https://github.com/acme/vesper/pull/820"),
                    "draft_pr_number": .int(820),
                    "passed_count": .int(1),
                    "failed_count": .int(0),
                    "skipped_count": .int(0),
                    "running_count": .int(1),
                    "total_count": .int(2),
                    "checks": .array([
                        .object([
                            "id": .string("build"),
                            "name": .string("Build / typecheck passes"),
                            "tier": .int(2),
                            "category": .string("verification"),
                            "status": .string("passed"),
                            "duration_ms": .int(56_000),
                            "blocking": .bool(true),
                            "subcommands": .array([
                                .object(["name": .string("Go server build"), "status": .string("passed"), "duration_ms": .int(8_000)]),
                                .object(["name": .string("macOS Swift build"), "status": .string("passed"), "duration_ms": .int(48_000)]),
                            ]),
                        ]),
                        .object([
                            "id": .string("tests"),
                            "name": .string("Tests pass"),
                            "tier": .int(2),
                            "category": .string("verification"),
                            "status": .string("running"),
                            "blocking": .bool(true),
                            "started_at": .string(startedStr),
                            "last_output_at": .string(lastOutputStr),
                            "progress_label": .string("47 / 62 Go pkgs"),
                            "progress_done": .int(47),
                            "progress_total": .int(62),
                            "active_detail": .string("In flight: internal/runner · internal/httpapi"),
                            "tail_lines": .array([
                                .string("ok\tinternal/prgates\t0.42s"),
                                .string("ok\tinternal/harness\t0.18s"),
                            ]),
                            "tail_total_lines": .int(94),
                            "subcommands": .array([
                                .object(["name": .string("Changed Go server tests"), "status": .string("running"), "duration_ms": .int(120_000)]),
                                .object(["name": .string("macOS Swift tests"), "status": .string("pending")]),
                            ]),
                        ]),
                    ]),
                ]
            ),
        ]

        let activeNow = try XCTUnwrap(APIDate.parse("2026-12-05T03:00:05Z"))
        let folded = ChatTurnActivity.fold(events: events, since: startedStr, now: activeNow)
        XCTAssertEqual(folded.activeTarget, "Tests pass · 47 / 62 Go pkgs")

        let live = try XCTUnwrap(folded.prGateLive)
        XCTAssertEqual(live.draftPRNumber, 820)
        XCTAssertEqual(live.draftPRURL, "https://github.com/acme/vesper/pull/820")
        XCTAssertEqual(live.checks[0].compactSubcommandBreakdown, "Go server 8s · macOS Swift 48s")

        let active = try XCTUnwrap(live.activeCheck)
        XCTAssertEqual(active.progressLabel, "47 / 62 Go pkgs")
        XCTAssertEqual(active.progressDone, 47)
        XCTAssertEqual(active.progressTotal, 62)
        XCTAssertEqual(active.activeDetail, "In flight: internal/runner · internal/httpapi")
        XCTAssertEqual(active.tailLines.count, 2)
        XCTAssertEqual(active.tailTotalLines, 94)
        XCTAssertEqual(active.subcommands.count, 2)
        XCTAssertEqual(active.liveness(now: activeNow), .active(secondsAgo: 5))
        XCTAssertEqual(active.liveness(now: activeNow)?.badgeLabel, "Active · output 5s ago")

        // Escalate at 2m 15s (amber) and 5m 18s (red stuck).
        let amberNow = try XCTUnwrap(APIDate.parse("2026-12-05T03:02:15Z"))
        XCTAssertEqual(active.liveness(now: amberNow), .quietAmber(secondsAgo: 135))
        XCTAssertEqual(active.liveness(now: amberNow)?.badgeLabel, "Quiet 2m 15s · still running")

        let stuckNow = try XCTUnwrap(APIDate.parse("2026-12-05T03:05:18Z"))
        XCTAssertEqual(active.liveness(now: stuckNow), .stuckRed(secondsAgo: 318))
        XCTAssertEqual(active.liveness(now: stuckNow)?.badgeLabel, "Quiet 5m 18s · may be stuck")
        XCTAssertTrue(active.liveness(now: stuckNow)?.isStuck == true)
    }

    func testFoldsRunnerNoticesAndSetPlanStepDetail() throws {
        let events: [ChatRunEvent] = [
            ChatRunEvent(
                seq: 1,
                type: "lifecycle",
                at: "2026-12-05T03:00:01Z",
                payload: [
                    "state": .string("services_recovered"),
                    "service": .string("postgres"),
                    "reason": .string("Removed stale container after restart conflict"),
                ]
            ),
            ChatRunEvent(
                seq: 2,
                type: "lifecycle",
                at: "2026-12-05T03:00:03Z",
                payload: [
                    "state": .string("services_ready"),
                    "services": .array([.string("postgres")]),
                    "ms": .int(2_100),
                ]
            ),
            ChatRunEvent(
                seq: 3,
                type: "lifecycle",
                at: "2026-12-05T03:00:04Z",
                payload: [
                    "state": .string("plan"),
                    "source": .string("set_plan"),
                    "steps": .array([
                        .object(["id": .string("1"), "title": .string("Fix runner bugs"), "status": .string("completed")]),
                        .object(["id": .string("2"), "title": .string("Run PR gates"), "status": .string("in_progress"), "detail": .string("Waiting on internal/runner Go suite")]),
                    ]),
                ]
            ),
        ]

        let now = try XCTUnwrap(APIDate.parse("2026-12-05T03:00:10Z"))
        let folded = ChatTurnActivity.fold(events: events, since: "2026-12-05T03:00:00Z", now: now)

        XCTAssertEqual(folded.runnerNotices.count, 2)
        XCTAssertEqual(folded.runnerNotices[0].kind, .serviceRecovered)
        XCTAssertEqual(folded.runnerNotices[0].tone, .warning)
        XCTAssertEqual(folded.runnerNotices[1].kind, .serviceReady)
        XCTAssertEqual(folded.runnerNotices[1].tone, .positive)
        XCTAssertEqual(folded.runnerNotices[1].title, "Postgres ready")

        let plan = try XCTUnwrap(ChatTurnActivity.planProgress(steps: folded.steps, planned: folded.planned))
        XCTAssertEqual(plan.activeStep?.title, "Run PR gates")
        XCTAssertEqual(plan.activeStep?.detail, "Waiting on internal/runner Go suite")
    }

    func testDecodesEnrichedPRGateReportWithSubcommandsAndReusedFlag() throws {
        let json = """
        {
          "status": "passed",
          "preset": "standard",
          "draft_pr_url": "https://github.com/acme/vesper/pull/820",
          "draft_pr_number": 820,
          "duration_ms": 400,
          "passed_count": 2,
          "failed_count": 0,
          "skipped_count": 0,
          "running_count": 0,
          "total_count": 2,
          "block_auto_push": true,
          "require_override": true,
          "checks": [
            {
              "id": "build",
              "name": "Build / typecheck passes",
              "tier": 2,
              "category": "verification",
              "status": "passed",
              "summary": "2/2 passed (reused from run_pr_gates)",
              "reused": true,
              "duration_ms": 2,
              "blocking": true,
              "subcommands": [
                { "name": "Go server build", "status": "passed", "duration_ms": 8000 },
                { "name": "macOS Swift build", "status": "passed", "duration_ms": 48000 }
              ]
            }
          ]
        }
        """
        let report = try JSONDecoder().decode(API.PRGateReport.self, from: Data(json.utf8))
        XCTAssertEqual(report.draftPrNumber, 820)
        let check = try XCTUnwrap(report.checks.first.map(ChatPRGateCheck.init(from:)))
        XCTAssertTrue(check.reused)
        XCTAssertEqual(check.subcommands.count, 2)
        XCTAssertEqual(check.compactSubcommandBreakdown, "Go server 8s · macOS Swift 48s")
    }

    func testFoldsParallelRunningPRGatesAndUsesFreshestLiveness() throws {
        let events: [ChatRunEvent] = [
            ChatRunEvent(
                seq: 1,
                type: "lifecycle",
                at: "2026-12-06T02:01:00Z",
                payload: [
                    "state": .string("pr_gates"),
                    "phase": .string("progress"),
                    "status": .string("running"),
                    "passed_count": .int(1),
                    "failed_count": .int(0),
                    "skipped_count": .int(0),
                    "running_count": .int(2),
                    "total_count": .int(3),
                    "checks": .array([
                        .object([
                            "id": .string("build"),
                            "name": .string("Build"),
                            "tier": .int(2),
                            "category": .string("verification"),
                            "status": .string("running"),
                            "started_at": .string("2026-12-06T02:00:00Z"),
                            "last_output_at": .string("2026-12-06T02:00:05Z"),
                            "blocking": .bool(true),
                        ]),
                        .object([
                            "id": .string("tests"),
                            "name": .string("Tests"),
                            "tier": .int(2),
                            "category": .string("verification"),
                            "status": .string("running"),
                            "started_at": .string("2026-12-06T02:00:10Z"),
                            "last_output_at": .string("2026-12-06T02:02:08Z"),
                            "blocking": .bool(true),
                        ]),
                    ]),
                ]
            ),
        ]

        let now = try XCTUnwrap(APIDate.parse("2026-12-06T02:02:10Z"))
        let folded = ChatTurnActivity.fold(events: events, since: "2026-12-06T02:00:00Z", now: now)
        let live = try XCTUnwrap(folded.prGateLive)
        XCTAssertEqual(live.runningChecks.count, 2)
        XCTAssertEqual(folded.activeTarget, "2 gates in parallel · Build, Tests")
        // Build has been silent for 125s (past quietAmber threshold), but Tests streamed 2s ago, so overall liveness is healthy.
        let liveness = try XCTUnwrap(folded.liveness)
        XCTAssertFalse(liveness.isQuiet)
        XCTAssertFalse(liveness.isStuck)
        XCTAssertEqual(liveness.secondsAgo, 2)
    }
}
