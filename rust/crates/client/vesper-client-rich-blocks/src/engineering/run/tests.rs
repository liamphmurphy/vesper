//! Ported from `ChatRichBlocksEngineeringTests.swift` (run), including the output-reading cases
//! that called Swift's `ChatRunSpec.analyze`.

use super::*;

fn summary(passed: i64, failed: i64, skipped: i64) -> Option<RbRunSummary> {
    Some(RbRunSummary {
        passed,
        failed,
        skipped,
    })
}

fn failure(name: &str, message: Option<&str>, location: Option<&str>) -> RbRunFailure {
    RbRunFailure {
        name: name.into(),
        message: message.map(Into::into),
        location: location.map(Into::into),
    }
}

fn err(source: &str) -> String {
    parse_rb_run(source.into()).unwrap_err().to_string()
}

fn close(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 0.001)
}

#[test]
fn parses_the_playbook_example() {
    let source = r#"{"title":"Reproduce, then fix","runs":[{"label":"Before","command":"go test ./internal/render -run TestFence","exitCode":1,"durationMs":2410,"summary":{"passed":14,"failed":1,"skipped":2},"failures":[{"name":"TestFenceParse/statblock","message":"got kind \"\", want \"statblock\"","location":"internal/render/fence_test.go:88"}],"output":"=== RUN   TestFenceParse/statblock\n    fence_test.go:88: got kind \"\", want \"statblock\"\n--- FAIL: TestFenceParse/statblock (0.02s)\nFAIL"},{"label":"After","command":"go test ./internal/render -run TestFence","exitCode":0,"durationMs":2380,"summary":{"passed":15,"skipped":2}}]}"#;
    let spec = parse_rb_run(source.into()).unwrap();
    assert_eq!(spec.title.as_deref(), Some("Reproduce, then fix"));
    assert_eq!(spec.runs.len(), 2);

    let before = &spec.runs[0];
    assert_eq!(before.label.as_deref(), Some("Before"));
    assert_eq!(before.command, "go test ./internal/render -run TestFence");
    assert_eq!(before.exit_code, Some(1));
    assert_eq!(before.duration_ms, Some(2410.0));
    assert_eq!(before.summary, summary(14, 1, 2));
    assert_eq!(
        before.failures,
        vec![failure(
            "TestFenceParse/statblock",
            Some(r#"got kind "", want "statblock""#),
            Some("internal/render/fence_test.go:88")
        )]
    );
    assert_eq!(text::lines(before.output.as_deref().unwrap()).len(), 4);

    let after = &spec.runs[1];
    assert_eq!(after.exit_code, Some(0));
    assert_eq!(after.summary, summary(15, 0, 2));
    assert_eq!(after.output, None);
}

#[test]
fn reads_the_playbook_raw_example() {
    let source = "$ go test ./internal/harness\n--- FAIL: TestReplyScanner (0.00s)\n    reply_blocks_test.go:20: tag \"run\": expected single reply_block event\nFAIL\nexit status 1";
    let spec = parse_rb_run(source.into()).unwrap();
    assert_eq!(spec.runs.len(), 1);
    let run = &spec.runs[0];
    assert_eq!(run.command, "go test ./internal/harness");
    assert_eq!(run.exit_code, Some(1));
    assert_eq!(run.summary, summary(0, 1, 0));
    assert_eq!(
        run.failures,
        vec![failure(
            "TestReplyScanner",
            Some(r#"tag "run": expected single reply_block event"#),
            Some("reply_blocks_test.go:20")
        )]
    );
    assert_eq!(text::lines(run.output.as_deref().unwrap()).len(), 4);
}

#[test]
fn raw_run_splits_on_each_dollar_line() {
    let spec =
        parse_rb_run("$ make test\nok  \tpkg\t0.10s\n\n$ make lint\nall clean\n".into()).unwrap();
    let commands: Vec<_> = spec.runs.iter().map(|r| r.command.as_str()).collect();
    assert_eq!(commands, ["make test", "make lint"]);
    assert_eq!(spec.runs[0].duration_ms, Some(100.0));
    assert_eq!(spec.runs[1].output.as_deref(), Some("all clean"));
}

#[test]
fn go_verbose_output_counts_leaves_and_attaches_earlier_messages() {
    let output = "=== RUN   TestA\n--- PASS: TestA (0.00s)\n=== RUN   TestB\n=== RUN   TestB/sub1\n    b_test.go:12: want 1\n        got 2\n=== RUN   TestB/sub2\n--- FAIL: TestB (0.01s)\n    --- FAIL: TestB/sub1 (0.00s)\n    --- PASS: TestB/sub2 (0.00s)\n=== RUN   TestC\n--- SKIP: TestC (0.00s)\nFAIL\nFAIL\texample.com/pkg\t0.123s";
    let result = analyze(output);
    assert_eq!(result.summary, summary(2, 1, 1));
    assert_eq!(
        result.failures,
        vec![failure(
            "TestB/sub1",
            Some("want 1\ngot 2"),
            Some("b_test.go:12")
        )]
    );
    assert!(close(result.duration_ms, 123.0));
    // The exit code is only taken when the output states it.
    assert_eq!(result.exit_code, None);
}

#[test]
fn xctest_output_uses_the_executed_totals() {
    let output = "Test Suite 'All tests' started at 2026-12-01 10:00:00.000.\nTest Case '-[VesperCoreTests.FooTests testA]' started.\nTest Case '-[VesperCoreTests.FooTests testA]' passed (0.001 seconds).\nTest Case '-[VesperCoreTests.FooTests testB]' started.\n/Users/me/Foo/FooTests.swift:42: error: -[VesperCoreTests.FooTests testB] : XCTAssertEqual failed: (\"1\") is not equal to (\"2\")\nTest Case '-[VesperCoreTests.FooTests testB]' failed (0.002 seconds).\nExecuted 12 tests, with 1 test skipped and 1 failure (0 unexpected) in 0.250 (0.260) seconds";
    let result = analyze(output);
    assert_eq!(result.summary, summary(10, 1, 1));
    assert_eq!(
        result.failures,
        vec![failure(
            "FooTests.testB",
            Some(r#"XCTAssertEqual failed: ("1") is not equal to ("2")"#),
            Some("/Users/me/Foo/FooTests.swift:42")
        )]
    );
    assert!(close(result.duration_ms, 250.0));
}

#[test]
fn xctest_counts_failed_tests_not_failed_assertions() {
    let output = "Test Case '-[VesperCoreTests.FooTests testA]' passed (0.001 seconds).\n/Users/me/Foo/FooTests.swift:42: error: -[VesperCoreTests.FooTests testB] : XCTAssertEqual failed: (\"1\") is not equal to (\"2\")\n/Users/me/Foo/FooTests.swift:43: error: -[VesperCoreTests.FooTests testB] : XCTAssertTrue failed\nTest Case '-[VesperCoreTests.FooTests testB]' failed (0.002 seconds).\nExecuted 12 tests, with 2 failures (0 unexpected) in 0.250 (0.260) seconds";
    let result = analyze(output);
    // Two assertions failing in one test are one failed test.
    assert_eq!(result.summary, summary(11, 1, 0));
    assert_eq!(result.failures.len(), 1);

    let one_test = "Test Case '-[S t]' failed (0.002 seconds).\nExecuted 1 test, with 3 failures (0 unexpected) in 0.010 (0.010) seconds";
    assert_eq!(analyze(one_test).summary, summary(0, 1, 0));

    // Without per-test lines the failures count is all there is.
    assert_eq!(
        analyze("Executed 5 tests, with 2 failures (0 unexpected) in 0.1 (0.1) seconds").summary,
        summary(3, 2, 0)
    );
}

#[test]
fn pytest_summary_and_short_failures() {
    let output = "============================= test session starts ==============================\nFAILED tests/test_api.py::test_create - AssertionError: assert 500 == 201\n==== 1 failed, 10 passed, 2 skipped in 0.42s ====";
    let result = analyze(output);
    assert_eq!(result.summary, summary(10, 1, 2));
    assert_eq!(
        result.failures,
        vec![failure(
            "test_create",
            Some("AssertionError: assert 500 == 201"),
            Some("tests/test_api.py")
        )]
    );
    assert!(close(result.duration_ms, 420.0));
}

#[test]
fn pytest_totals_with_nothing_passed_or_failed() {
    let skipped = analyze("==== 3 skipped in 0.02s ====");
    assert_eq!(skipped.summary, summary(0, 0, 3));
    assert!(close(skipped.duration_ms, 20.0));
    assert_eq!(
        analyze("==== 2 xfailed, 1 skipped in 0.10s ====").summary,
        summary(0, 0, 3)
    );
}

#[test]
fn jest_and_vitest_summaries() {
    let jest = analyze(
        "  ● Parser › handles fences\n\n    expect(received).toBe(expected)\n\nTests:       1 failed, 14 passed, 15 total\nTime:        1.234 s",
    );
    assert_eq!(jest.summary, summary(14, 1, 0));
    let names: Vec<_> = jest.failures.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Parser › handles fences"]);
    assert!(close(jest.duration_ms, 1234.0));

    let vitest =
        analyze(" Test Files  1 failed (1)\n      Tests  1 failed | 14 passed | 2 skipped (17)\n");
    assert_eq!(vitest.summary, summary(14, 1, 2));
}

#[test]
fn cargo_sums_every_test_binary_and_reads_panics() {
    let output = "running 3 tests\ntest parse::ok_case ... ok\ntest parse::bad_case ... FAILED\ntest parse::slow ... ignored\n\nfailures:\n\n---- parse::bad_case stdout ----\nthread 'parse::bad_case' panicked at src/parse.rs:42:9:\nassertion `left == right` failed\n\ntest result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\nrunning 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s";
    let result = analyze(output);
    assert_eq!(result.summary, summary(3, 1, 1));
    assert_eq!(
        result.failures,
        vec![failure(
            "parse::bad_case",
            Some("assertion `left == right` failed"),
            Some("src/parse.rs:42")
        )]
    );
    assert!(close(result.duration_ms, 30.0));
}

#[test]
fn old_cargo_panics_carry_their_message() {
    let result = analyze("thread 'a::b' panicked at 'boom', src/a.rs:3:5");
    assert_eq!(
        result.failures,
        vec![failure("a::b", Some("boom"), Some("src/a.rs:3"))]
    );
}

#[test]
fn clamps_extreme_numbers_instead_of_trapping() {
    for duration in ["1e300", r#""inf""#, r#""nan""#] {
        let spec = parse_rb_run(format!(
            r#"{{"runs":[{{"command":"x","durationMs":{duration}}}]}}"#
        ))
        .unwrap();
        assert_eq!(spec.runs[0].duration_ms, None, "{duration}");
    }
    let spec = parse_rb_run(r#"{"runs":[{"command":"x","durationMs":1e12}]}"#.into()).unwrap();
    assert_eq!(spec.runs[0].duration_ms, Some(1e12));

    let big = parse_rb_run(r#"{"runs":[{"command":"x","summary":{"passed":9223372036854775807,"failed":1,"skipped":9223372036854775807}}]}"#.into()).unwrap();
    assert_eq!(
        big.runs[0].summary,
        summary(1_000_000_000, 1, 1_000_000_000)
    );

    let xctest = analyze(
        "Executed 9223372036854775807 tests, with 9223372036854775807 tests skipped and 9223372036854775807 failures in 99999999999999999999999.5 (1.0) seconds",
    );
    assert_eq!(xctest.summary, summary(0, 1_000_000_000, 1_000_000_000));
    // A duration past the limit is dropped.
    assert_eq!(xctest.duration_ms, None);
    assert_eq!(
        analyze(
            "test result: ok. 9223372036854775807 passed; 9223372036854775807 failed; 0 ignored"
        )
        .summary
        .map(|s| s.total()),
        Some(2_000_000_000)
    );
}

#[test]
fn errors() {
    assert_eq!(
        err(r#"{"title":"x"}"#),
        "A run block needs a runs list, each run with a command."
    );
    assert_eq!(
        err(r#"{"runs":[{"label":"no command"}]}"#),
        "A run block needs a runs list, each run with a command."
    );
    assert_eq!(
        err("just some output"),
        "A run block needs a command: start raw text with a `$ ` line."
    );
    assert_eq!(err("$ \nout"), "A run block needs a command after `$ `.");
    // A run without a command is skipped while another remains.
    let spec = parse_rb_run(r#"{"runs":[{"label":"x"},{"command":"ls"}]}"#.into()).unwrap();
    assert_eq!(spec.runs.len(), 1);
    assert_eq!(spec.runs[0].command, "ls");
}

#[test]
fn output_fills_only_the_gaps() {
    let spec = parse_rb_run(
        r#"{"runs":[{"command":"x","exitCode":3,"output":"--- FAIL: TestA (0.00s)\nexit status 1"}]}"#.into(),
    )
    .unwrap();
    assert_eq!(spec.runs[0].exit_code, Some(3));
    assert_eq!(spec.runs[0].summary, summary(0, 1, 0));
    // A failure with only a message is labelled "Failure".
    let spec = parse_rb_run(r#"{"runs":[{"command":"x","failures":[{"message":"m"},{}]}]}"#.into())
        .unwrap();
    assert_eq!(
        spec.runs[0].failures,
        vec![failure("Failure", Some("m"), None)]
    );
}
