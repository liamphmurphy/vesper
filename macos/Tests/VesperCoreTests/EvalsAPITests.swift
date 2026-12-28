import Foundation
import XCTest
@testable import VesperCore

final class EvalsAPITests: XCTestCase {
    /// An older server still sends the removed Code Mode override; the run
    /// must decode anyway.
    func testEvalRunDecodesWithTheRemovedCodeModeField() throws {
        let json = """
        {
          "id": "run-1",
          "suite_id": "suite-1",
          "label": "baseline",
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
        XCTAssertEqual(run.status, "completed")
    }
}
