import XCTest
@testable import VesperCore

final class EvalsTests: XCTestCase {
    func testEvalsLogicFormattingAndHelpers() {
        // formatPercent
        XCTAssertEqual(EvalsLogic.formatPercent(0.875), "87.5%")
        XCTAssertEqual(EvalsLogic.formatPercent(0.0), "0.0%")
        XCTAssertEqual(EvalsLogic.formatPercent(1.0), "100.0%")
        XCTAssertEqual(EvalsLogic.formatPercent(1.5), "100.0%")
        XCTAssertEqual(EvalsLogic.formatPercent(-0.2), "0.0%")
        XCTAssertEqual(EvalsLogic.formatPercent(.nan), "0.0%")

        // formatDeltaPercent
        XCTAssertEqual(EvalsLogic.formatDeltaPercent(0.125), "+12.5%")
        XCTAssertEqual(EvalsLogic.formatDeltaPercent(-0.05), "-5.0%")
        XCTAssertEqual(EvalsLogic.formatDeltaPercent(0.0), "0.0%")
        XCTAssertEqual(EvalsLogic.formatDeltaPercent(-0.0001), "0.0%")
        XCTAssertEqual(EvalsLogic.formatDeltaPercent(.infinity), "0.0%")

        // formatLatency
        XCTAssertEqual(EvalsLogic.formatLatency(ms: 0), "0ms")
        XCTAssertEqual(EvalsLogic.formatLatency(ms: 420), "420ms")
        XCTAssertEqual(EvalsLogic.formatLatency(ms: 999), "999ms")
        XCTAssertEqual(EvalsLogic.formatLatency(ms: 1000), "1.00s")
        XCTAssertEqual(EvalsLogic.formatLatency(ms: 1420), "1.42s")
        XCTAssertEqual(EvalsLogic.formatDeltaLatency(ms: 120), "+120ms")
        XCTAssertEqual(EvalsLogic.formatDeltaLatency(ms: -1250), "-1.25s")
        XCTAssertEqual(EvalsLogic.formatDeltaLatency(ms: 0), "0ms")

        // formatCostUSD
        XCTAssertEqual(EvalsLogic.formatCostUSD(0.0), "$0.0000")
        XCTAssertEqual(EvalsLogic.formatCostUSD(0.0142), "$0.0142")
        XCTAssertEqual(EvalsLogic.formatCostUSD(-0.0025), "-$0.0025")
        XCTAssertEqual(EvalsLogic.formatCostUSD(.nan), "$0.0000")
        XCTAssertEqual(EvalsLogic.formatDeltaCostUSD(0.0042), "+$0.0042")
        XCTAssertEqual(EvalsLogic.formatDeltaCostUSD(-0.001), "-$0.0010")
        XCTAssertEqual(EvalsLogic.formatDeltaCostUSD(0.0), "$0.0000")

        // comparisonTone
        XCTAssertEqual(EvalsLogic.comparisonTone(for: "improved"), "done")
        XCTAssertEqual(EvalsLogic.comparisonTone(for: "regressed"), "blocked")
        XCTAssertEqual(EvalsLogic.comparisonTone(for: "new_case"), "accent")
        XCTAssertEqual(EvalsLogic.comparisonTone(for: "unchanged"), "muted")
        XCTAssertEqual(EvalsLogic.comparisonTone(for: "removed_case"), "muted")
        XCTAssertEqual(EvalsLogic.comparisonTone(for: "unknown"), "muted")

        // assertionKindLabel
        XCTAssertEqual(EvalsLogic.assertionKindLabel("contains"), "Contains")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("not_contains"), "Not Contains")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("regex"), "Regex")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("exact"), "Exact Match")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("json_valid"), "Valid JSON")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("json_path_equals"), "JSON Path")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("max_latency_ms"), "Max Latency")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("max_tokens"), "Max Tokens")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("min_length"), "Min Length")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("max_length"), "Max Length")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("word_count_range"), "Word Count")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("rubric"), "LLM Rubric")
        XCTAssertEqual(EvalsLogic.assertionKindLabel("custom_check"), "Custom Check")

        // availableHarnesses
        XCTAssertEqual(
            EvalsLogic.availableHarnesses,
            ["claude-code", "codex", "antigravity", "local", "dry-run"]
        )
    }

    func testEvalSuiteAndCaptureCodableRoundTrip() throws {
        let json = """
        {
          "suites": [
            {
              "id": "11111111-1111-1111-1111-111111111111",
              "workspace_id": "22222222-2222-2222-2222-222222222222",
              "user_id": "33333333-3333-3333-3333-333333333333",
              "name": "SQL Extraction",
              "description": "Checks JSON and latency budgets",
              "cases": [
                {
                  "id": "case_abc12345",
                  "name": "Select top customers",
                  "prompt": "Return JSON with status ok",
                  "system_prompt": "Respond strictly in JSON",
                  "source_chat_id": "44444444-4444-4444-4444-444444444444",
                  "source_message_seq": 4,
                  "expected_output": "{\\"status\\":\\"ok\\"}",
                  "assertions": [
                    {"kind": "json_valid", "weight": 1.0},
                    {"kind": "json_path_equals", "path": "$.status", "value": "ok", "weight": 2.0},
                    {"kind": "max_latency_ms", "max": 1500, "weight": 1.0}
                  ]
                }
              ],
              "created_at": "2026-11-29T10:00:00Z",
              "updated_at": "2026-11-29T10:05:00Z"
            }
          ]
        }
        """.data(using: .utf8)!

        let decoded = try JSONDecoder().decode(EvalSuitesResponse.self, from: json)
        XCTAssertEqual(decoded.suites.count, 1)
        let suite = decoded.suites[0]
        XCTAssertEqual(suite.name, "SQL Extraction")
        XCTAssertEqual(suite.cases.count, 1)
        XCTAssertEqual(suite.cases[0].sourceChatId, "44444444-4444-4444-4444-444444444444")
        XCTAssertEqual(suite.cases[0].sourceMessageSeq, 4)
        XCTAssertEqual(suite.cases[0].assertions.count, 3)
        XCTAssertEqual(suite.cases[0].assertions[1].path, "$.status")
        XCTAssertEqual(suite.cases[0].assertions[2].max, 1500)

        let encoded = try JSONEncoder().encode(suite)
        let roundTripped = try JSONDecoder().decode(EvalSuite.self, from: encoded)
        XCTAssertEqual(roundTripped, suite)

        // Capture response
        let captureJSON = """
        {
          "suite": {
            "id": "11111111-1111-1111-1111-111111111111",
            "name": "SQL Extraction",
            "cases": []
          },
          "case": {
            "id": "case_new1",
            "name": "Chat turn #6",
            "prompt": "Summarize this",
            "assertions": []
          }
        }
        """.data(using: .utf8)!
        let capture = try JSONDecoder().decode(EvalCaptureChatResponse.self, from: captureJSON)
        XCTAssertEqual(capture.suite.id, "11111111-1111-1111-1111-111111111111")
        XCTAssertEqual(capture.evalCase.id, "case_new1")
    }

    func testEvalRunDetailCodableRoundTrip() throws {
        let json = """
        {
          "run": {
            "id": "aaaa1111-1111-1111-1111-111111111111",
            "workspace_id": "22222222-2222-2222-2222-222222222222",
            "user_id": "33333333-3333-3333-3333-333333333333",
            "suite_id": "11111111-1111-1111-1111-111111111111",
            "label": "sonnet-v2",
            "harness": "claude-code",
            "model": "claude-sonnet-4",
            "effort": "medium",
            "status": "completed",
            "summary": {
              "total_cases": 2,
              "passed_cases": 1,
              "failed_cases": 1,
              "pass_rate": 0.5,
              "avg_score": 0.75,
              "avg_latency_ms": 620.5,
              "total_latency_ms": 1241,
              "total_input_tokens": 1200,
              "total_output_tokens": 350,
              "total_cache_read_tokens": 400,
              "total_tokens": 1550,
              "cache_hit_rate": 0.25,
              "total_est_cost_usd": 0.00897
            },
            "started_at": "2026-11-29T11:00:00Z",
            "completed_at": "2026-11-29T11:00:02Z",
            "created_at": "2026-11-29T11:00:00Z"
          },
          "case_results": [
            {
              "id": "bbbb1111-1111-1111-1111-111111111111",
              "run_id": "aaaa1111-1111-1111-1111-111111111111",
              "case_id": "case_1",
              "case_name": "JSON Check",
              "output_text": "{\\"status\\":\\"ok\\"}",
              "passed": true,
              "score": 1.0,
              "assertion_results": [
                {"kind": "json_valid", "passed": true, "score": 1.0, "detail": "valid JSON", "weight": 1.0}
              ],
              "latency_ms": 420,
              "input_tokens": 600,
              "output_tokens": 150,
              "cache_read_tokens": 200,
              "est_cost_usd": 0.00411,
              "created_at": "2026-11-29T11:00:01Z"
            }
          ]
        }
        """.data(using: .utf8)!

        let detail = try JSONDecoder().decode(EvalRunDetail.self, from: json)
        XCTAssertEqual(detail.run.label, "sonnet-v2")
        XCTAssertEqual(detail.run.summary.passRate, 0.5)
        XCTAssertEqual(detail.run.summary.cacheHitRate, 0.25)
        XCTAssertEqual(detail.run.summary.totalTokens, 1550)
        XCTAssertEqual(detail.caseResults.count, 1)
        XCTAssertEqual(detail.caseResults[0].assertionResults[0].kind, "json_valid")
        XCTAssertTrue(detail.caseResults[0].passed)

        let encoded = try JSONEncoder().encode(detail)
        let roundTripped = try JSONDecoder().decode(EvalRunDetail.self, from: encoded)
        XCTAssertEqual(roundTripped, detail)
    }

    func testEvalRunComparisonCodableRoundTrip() throws {
        let json = """
        {
          "baseline_run": {"id": "run-base", "label": "baseline", "harness": "local", "model": "qwen2.5:14b"},
          "candidate_run": {"id": "run-cand", "label": "candidate", "harness": "claude-code", "model": "claude-sonnet-4"},
          "baseline_summary": {
            "total_cases": 2, "passed_cases": 1, "failed_cases": 1,
            "pass_rate": 0.5, "avg_score": 0.6, "avg_latency_ms": 900,
            "total_latency_ms": 1800, "total_input_tokens": 500, "total_output_tokens": 200,
            "total_cache_read_tokens": 0, "total_tokens": 700, "cache_hit_rate": 0.0,
            "total_est_cost_usd": 0.0
          },
          "candidate_summary": {
            "total_cases": 2, "passed_cases": 2, "failed_cases": 0,
            "pass_rate": 1.0, "avg_score": 0.95, "avg_latency_ms": 500,
            "total_latency_ms": 1000, "total_input_tokens": 550, "total_output_tokens": 250,
            "total_cache_read_tokens": 100, "total_tokens": 800, "cache_hit_rate": 0.15,
            "total_est_cost_usd": 0.0142
          },
          "pass_rate_delta": 0.5,
          "avg_score_delta": 0.35,
          "avg_latency_ms_delta": -400.0,
          "total_tokens_delta": 100,
          "cache_hit_rate_delta": 0.15,
          "est_cost_usd_delta": 0.0142,
          "regressed_count": 0,
          "improved_count": 1,
          "unchanged_count": 1,
          "new_case_count": 0,
          "removed_case_count": 0,
          "cases": [
            {
              "case_id": "c1",
              "case_name": "Case 1",
              "status": "improved",
              "baseline_passed": false,
              "candidate_passed": true,
              "baseline_score": 0.2,
              "candidate_score": 0.9,
              "score_delta": 0.7,
              "latency_delta_ms": -300,
              "tokens_delta": 50,
              "est_cost_delta_usd": 0.0071
            },
            {
              "case_id": "c2",
              "case_name": "Case 2",
              "status": "new_case",
              "candidate_passed": true,
              "baseline_score": 0.0,
              "candidate_score": 1.0,
              "score_delta": 1.0,
              "latency_delta_ms": 400,
              "tokens_delta": 50,
              "est_cost_delta_usd": 0.0071
            }
          ]
        }
        """.data(using: .utf8)!

        let comp = try JSONDecoder().decode(EvalRunComparison.self, from: json)
        XCTAssertEqual(comp.baselineRun.id, "run-base")
        XCTAssertEqual(comp.candidateRun.id, "run-cand")
        XCTAssertEqual(comp.passRateDelta, 0.5)
        XCTAssertEqual(comp.avgLatencyMsDelta, -400.0)
        XCTAssertEqual(comp.improvedCount, 1)
        XCTAssertEqual(comp.cases.count, 2)
        XCTAssertEqual(comp.cases[0].baselinePassed, false)
        XCTAssertEqual(comp.cases[0].candidatePassed, true)
        XCTAssertNil(comp.cases[1].baselinePassed)
        XCTAssertEqual(comp.cases[1].status, "new_case")

        let encoded = try JSONEncoder().encode(comp)
        let roundTripped = try JSONDecoder().decode(EvalRunComparison.self, from: encoded)
        XCTAssertEqual(roundTripped, comp)
    }

    func testAllEvalsAPIRequestBuilders() throws {
        let listSuites = EvalsAPI.listSuites()
        XCTAssertEqual(listSuites.method, "GET")
        XCTAssertEqual(listSuites.path, "/api/v1/evals/suites")

        let createSuite = EvalsAPI.createSuite(name: "Smoke", description: "Desc", cases: [
            EvalCase(id: "c1", name: "Case 1", prompt: "Hi", assertions: [EvalAssertion(kind: "contains", value: "hello")])
        ])
        XCTAssertEqual(createSuite.method, "POST")
        XCTAssertEqual(createSuite.path, "/api/v1/evals/suites")
        XCTAssertNotNil(createSuite.body)

        let getSuite = EvalsAPI.getSuite(id: "s-1")
        XCTAssertEqual(getSuite.method, "GET")
        XCTAssertEqual(getSuite.path, "/api/v1/evals/suites/s-1")

        let updateSuite = EvalsAPI.updateSuite(id: "s-1", name: "Renamed")
        XCTAssertEqual(updateSuite.method, "PATCH")
        XCTAssertEqual(updateSuite.path, "/api/v1/evals/suites/s-1")
        XCTAssertNotNil(updateSuite.body)

        let deleteSuite = EvalsAPI.deleteSuite(id: "s-1")
        XCTAssertEqual(deleteSuite.method, "DELETE")
        XCTAssertEqual(deleteSuite.path, "/api/v1/evals/suites/s-1")
        XCTAssertEqual(try deleteSuite.decoding.decode(Data()), APIEmpty())

        let capture = EvalsAPI.captureFromChat(
            suiteId: "s-1",
            chatId: "chat-9",
            messageSeq: 3,
            name: "Captured",
            assertions: [EvalAssertion(kind: "json_valid")]
        )
        XCTAssertEqual(capture.method, "POST")
        XCTAssertEqual(capture.path, "/api/v1/evals/suites/s-1/capture-chat")
        XCTAssertNotNil(capture.body)

        let listRuns = EvalsAPI.listRuns(suiteId: "s-1")
        XCTAssertEqual(listRuns.method, "GET")
        XCTAssertEqual(listRuns.path, "/api/v1/evals/suites/s-1/runs")

        let executeRun = EvalsAPI.executeRun(
            suiteId: "s-1",
            label: "v1",
            harness: "local",
            model: "qwen2.5:14b",
            effort: "low"
        )
        XCTAssertEqual(executeRun.method, "POST")
        XCTAssertEqual(executeRun.path, "/api/v1/evals/suites/s-1/runs")
        XCTAssertNotNil(executeRun.body)

        let getRun = EvalsAPI.getRun(runId: "r-42")
        XCTAssertEqual(getRun.method, "GET")
        XCTAssertEqual(getRun.path, "/api/v1/evals/runs/r-42")

        let deleteRun = EvalsAPI.deleteRun(runId: "r-42")
        XCTAssertEqual(deleteRun.method, "DELETE")
        XCTAssertEqual(deleteRun.path, "/api/v1/evals/runs/r-42")
        XCTAssertEqual(try deleteRun.decoding.decode(Data()), APIEmpty())

        let compare = EvalsAPI.compareRuns(baselineId: "r-1", candidateId: "r-2")
        XCTAssertEqual(compare.method, "GET")
        XCTAssertEqual(compare.path, "/api/v1/evals/compare")
        XCTAssertTrue(compare.query.contains(URLQueryItem(name: "baseline", value: "r-1")))
        XCTAssertTrue(compare.query.contains(URLQueryItem(name: "candidate", value: "r-2")))
    }
}
