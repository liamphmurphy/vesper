import Foundation
import XCTest
@testable import VesperCore

final class EvalsAPITests: XCTestCase {
    func testExecuteRunEncodesPersonaAndCodeModeOverride() throws {
        let req = EvalsAPI.executeRun(
            suiteId: "suite-123",
            label: "cm-off",
            harness: "claude-code",
            model: "claude-sonnet-4",
            effort: "medium",
            personaId: "persona-abc",
            codeMode: false
        )

        XCTAssertEqual(req.method, "POST")
        XCTAssertEqual(req.path, "/api/v1/evals/suites/suite-123/runs")

        let body = try XCTUnwrap(req.body)
        let (encoded, contentType) = try body.encode()
        XCTAssertEqual(contentType, "application/json")
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
        XCTAssertEqual(obj["label"] as? String, "cm-off")
        XCTAssertEqual(obj["harness"] as? String, "claude-code")
        XCTAssertEqual(obj["model"] as? String, "claude-sonnet-4")
        XCTAssertEqual(obj["effort"] as? String, "medium")
        XCTAssertEqual(obj["persona_id"] as? String, "persona-abc")
        XCTAssertEqual(obj["code_mode"] as? Bool, false)
    }

    func testEvalRunDecodesCodeMode() throws {
        let json = """
        {
          "id": "run-1",
          "suite_id": "suite-1",
          "label": "ab-on",
          "harness": "antigravity",
          "model": "gemini-2.5-pro",
          "effort": "high",
          "persona_id": "persona-1",
          "code_mode": true,
          "status": "completed",
          "summary": {
            "total_cases": 5,
            "passed_cases": 5,
            "failed_cases": 0,
            "pass_rate": 1.0,
            "avg_score": 1.0,
            "avg_latency_ms": 1200,
            "total_latency_ms": 6000,
            "total_input_tokens": 500,
            "total_output_tokens": 250,
            "total_cache_read_tokens": 1500,
            "total_tokens": 750,
            "cache_hit_rate": 0.75,
            "total_est_cost_usd": 0.012
          },
          "created_at": "2026-12-11T00:00:00Z"
        }
        """
        let run = try JSONDecoder().decode(EvalRun.self, from: Data(json.utf8))
        XCTAssertEqual(run.id, "run-1")
        XCTAssertEqual(run.harness, "antigravity")
        XCTAssertEqual(run.personaId, "persona-1")
        XCTAssertEqual(run.codeMode, true)
    }
}
