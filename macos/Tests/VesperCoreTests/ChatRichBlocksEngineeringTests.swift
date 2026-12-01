import XCTest
@testable import VesperCore

/// The engineering rich blocks (run, stacktrace, changeset, flame, logs, cron, code-tour): every
/// playbook example, each raw-text mode, and the logic the cards draw from.
final class ChatRichBlocksEngineeringTests: XCTestCase {
    // MARK: - run

    func testRunParsesThePlaybookExample() throws {
        let source = #"{"title":"Reproduce, then fix","runs":[{"label":"Before","command":"go test ./internal/render -run TestFence","exitCode":1,"durationMs":2410,"summary":{"passed":14,"failed":1,"skipped":2},"failures":[{"name":"TestFenceParse/statblock","message":"got kind \"\", want \"statblock\"","location":"internal/render/fence_test.go:88"}],"output":"=== RUN   TestFenceParse/statblock\n    fence_test.go:88: got kind \"\", want \"statblock\"\n--- FAIL: TestFenceParse/statblock (0.02s)\nFAIL"},{"label":"After","command":"go test ./internal/render -run TestFence","exitCode":0,"durationMs":2380,"summary":{"passed":15,"skipped":2}}]}"#
        let spec = try ChatRunSpec.parse(source).get()
        XCTAssertEqual(spec.title, "Reproduce, then fix")
        XCTAssertEqual(spec.runs.count, 2)

        let before = spec.runs[0]
        XCTAssertEqual(before.label, "Before")
        XCTAssertEqual(before.command, "go test ./internal/render -run TestFence")
        XCTAssertEqual(before.exitCode, 1)
        XCTAssertEqual(before.outcome, .failed)
        XCTAssertEqual(before.outcomeLabel, "exit 1")
        XCTAssertEqual(before.durationText, "2.41 s")
        XCTAssertEqual(before.summary, ChatRunSpec.Summary(passed: 14, failed: 1, skipped: 2))
        XCTAssertEqual(before.failures, [ChatRunSpec.Failure(name: "TestFenceParse/statblock", message: #"got kind "", want "statblock""#, location: "internal/render/fence_test.go:88")])
        XCTAssertEqual(before.outputLineCount, 4)

        let after = spec.runs[1]
        XCTAssertEqual(after.outcome, .passed)
        XCTAssertEqual(after.summary?.text, "15 passed · 2 skipped")
        XCTAssertNil(after.output)

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("go test ./internal/render -run TestFence"))
        XCTAssertTrue(md.contains("TestFenceParse/statblock"))
        XCTAssertTrue(md.contains("14 passed · 1 failed · 2 skipped"))
        XCTAssertTrue(md.contains("exit 0"))
    }

    func testRunReadsThePlaybookRawExample() throws {
        let source = """
        $ go test ./internal/harness
        --- FAIL: TestReplyScanner (0.00s)
            reply_blocks_test.go:20: tag "run": expected single reply_block event
        FAIL
        exit status 1
        """
        let spec = try ChatRunSpec.parse(source).get()
        XCTAssertEqual(spec.runs.count, 1)
        let run = spec.runs[0]
        XCTAssertEqual(run.command, "go test ./internal/harness")
        XCTAssertEqual(run.exitCode, 1)
        XCTAssertEqual(run.summary, ChatRunSpec.Summary(failed: 1))
        XCTAssertEqual(run.failures, [ChatRunSpec.Failure(name: "TestReplyScanner", message: #"tag "run": expected single reply_block event"#, location: "reply_blocks_test.go:20")])
        XCTAssertEqual(run.outputLineCount, 4)
    }

    func testRawRunSplitsOnEachDollarLine() throws {
        let spec = try ChatRunSpec.parse("$ make test\nok  \tpkg\t0.10s\n\n$ make lint\nall clean\n").get()
        XCTAssertEqual(spec.runs.map(\.command), ["make test", "make lint"])
        XCTAssertEqual(spec.runs[0].durationMs, 100)
        XCTAssertEqual(spec.runs[1].output, "all clean")
    }

    func testGoVerboseOutputCountsLeavesAndAttachesEarlierMessages() {
        let output = """
        === RUN   TestA
        --- PASS: TestA (0.00s)
        === RUN   TestB
        === RUN   TestB/sub1
            b_test.go:12: want 1
                got 2
        === RUN   TestB/sub2
        --- FAIL: TestB (0.01s)
            --- FAIL: TestB/sub1 (0.00s)
            --- PASS: TestB/sub2 (0.00s)
        === RUN   TestC
        --- SKIP: TestC (0.00s)
        FAIL
        FAIL\texample.com/pkg\t0.123s
        """
        let result = ChatRunSpec.analyze(output: output)
        XCTAssertEqual(result.summary, ChatRunSpec.Summary(passed: 2, failed: 1, skipped: 1))
        XCTAssertEqual(result.failures, [ChatRunSpec.Failure(name: "TestB/sub1", message: "want 1\ngot 2", location: "b_test.go:12")])
        XCTAssertEqual(result.durationMs ?? 0, 123, accuracy: 0.001)
        XCTAssertNil(result.exitCode, "the exit code is only taken when the output states it")
    }

    func testXCTestOutputUsesTheExecutedTotals() {
        let output = """
        Test Suite 'All tests' started at 2026-12-01 10:00:00.000.
        Test Case '-[VesperCoreTests.FooTests testA]' started.
        Test Case '-[VesperCoreTests.FooTests testA]' passed (0.001 seconds).
        Test Case '-[VesperCoreTests.FooTests testB]' started.
        /Users/me/Foo/FooTests.swift:42: error: -[VesperCoreTests.FooTests testB] : XCTAssertEqual failed: ("1") is not equal to ("2")
        Test Case '-[VesperCoreTests.FooTests testB]' failed (0.002 seconds).
        Executed 12 tests, with 1 test skipped and 1 failure (0 unexpected) in 0.250 (0.260) seconds
        """
        let result = ChatRunSpec.analyze(output: output)
        XCTAssertEqual(result.summary, ChatRunSpec.Summary(passed: 10, failed: 1, skipped: 1))
        XCTAssertEqual(result.failures, [ChatRunSpec.Failure(name: "FooTests.testB", message: #"XCTAssertEqual failed: ("1") is not equal to ("2")"#, location: "/Users/me/Foo/FooTests.swift:42")])
        XCTAssertEqual(result.durationMs ?? 0, 250, accuracy: 0.001)
    }

    func testXCTestCountsFailedTestsNotFailedAssertions() {
        let output = """
        Test Case '-[VesperCoreTests.FooTests testA]' passed (0.001 seconds).
        /Users/me/Foo/FooTests.swift:42: error: -[VesperCoreTests.FooTests testB] : XCTAssertEqual failed: ("1") is not equal to ("2")
        /Users/me/Foo/FooTests.swift:43: error: -[VesperCoreTests.FooTests testB] : XCTAssertTrue failed
        Test Case '-[VesperCoreTests.FooTests testB]' failed (0.002 seconds).
        Executed 12 tests, with 2 failures (0 unexpected) in 0.250 (0.260) seconds
        """
        let result = ChatRunSpec.analyze(output: output)
        XCTAssertEqual(result.summary, ChatRunSpec.Summary(passed: 11, failed: 1), "two assertions failing in one test are one failed test")
        XCTAssertEqual(result.failures.count, 1)

        let oneTest = """
        Test Case '-[S t]' failed (0.002 seconds).
        Executed 1 test, with 3 failures (0 unexpected) in 0.010 (0.010) seconds
        """
        XCTAssertEqual(ChatRunSpec.analyze(output: oneTest).summary, ChatRunSpec.Summary(failed: 1))

        // Without per-test lines the failures count is all there is.
        XCTAssertEqual(ChatRunSpec.analyze(output: "Executed 5 tests, with 2 failures (0 unexpected) in 0.1 (0.1) seconds").summary, ChatRunSpec.Summary(passed: 3, failed: 2))
    }

    func testPytestSummaryAndShortFailures() {
        let output = """
        ============================= test session starts ==============================
        FAILED tests/test_api.py::test_create - AssertionError: assert 500 == 201
        ==== 1 failed, 10 passed, 2 skipped in 0.42s ====
        """
        let result = ChatRunSpec.analyze(output: output)
        XCTAssertEqual(result.summary, ChatRunSpec.Summary(passed: 10, failed: 1, skipped: 2))
        XCTAssertEqual(result.failures, [ChatRunSpec.Failure(name: "test_create", message: "AssertionError: assert 500 == 201", location: "tests/test_api.py")])
        XCTAssertEqual(result.durationMs ?? 0, 420, accuracy: 0.001)
    }

    func testPytestTotalsWithNothingPassedOrFailed() {
        let skipped = ChatRunSpec.analyze(output: "==== 3 skipped in 0.02s ====")
        XCTAssertEqual(skipped.summary, ChatRunSpec.Summary(skipped: 3))
        XCTAssertEqual(skipped.summary?.text, "3 skipped")
        XCTAssertEqual(skipped.durationMs ?? 0, 20, accuracy: 0.001)
        XCTAssertEqual(ChatRunSpec.analyze(output: "==== 2 xfailed, 1 skipped in 0.10s ====").summary, ChatRunSpec.Summary(skipped: 3))
    }

    func testJestAndVitestSummaries() {
        let jest = ChatRunSpec.analyze(output: """
          ● Parser › handles fences

            expect(received).toBe(expected)

        Tests:       1 failed, 14 passed, 15 total
        Time:        1.234 s
        """)
        XCTAssertEqual(jest.summary, ChatRunSpec.Summary(passed: 14, failed: 1))
        XCTAssertEqual(jest.failures.map(\.name), ["Parser › handles fences"])
        XCTAssertEqual(jest.durationMs ?? 0, 1234, accuracy: 0.001)

        let vitest = ChatRunSpec.analyze(output: " Test Files  1 failed (1)\n      Tests  1 failed | 14 passed | 2 skipped (17)\n")
        XCTAssertEqual(vitest.summary, ChatRunSpec.Summary(passed: 14, failed: 1, skipped: 2))
    }

    func testCargoSumsEveryTestBinaryAndReadsPanics() {
        let output = """
        running 3 tests
        test parse::ok_case ... ok
        test parse::bad_case ... FAILED
        test parse::slow ... ignored

        failures:

        ---- parse::bad_case stdout ----
        thread 'parse::bad_case' panicked at src/parse.rs:42:9:
        assertion `left == right` failed

        test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s

        running 2 tests
        test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s
        """
        let result = ChatRunSpec.analyze(output: output)
        XCTAssertEqual(result.summary, ChatRunSpec.Summary(passed: 3, failed: 1, skipped: 1))
        XCTAssertEqual(result.failures, [ChatRunSpec.Failure(name: "parse::bad_case", message: "assertion `left == right` failed", location: "src/parse.rs:42")])
        XCTAssertEqual(result.durationMs ?? 0, 30, accuracy: 0.001)
    }

    func testRunDurationsReadAsPeopleSayThem() {
        XCTAssertEqual(ChatRunSpec.formatDuration(ms: 850), "850 ms")
        XCTAssertEqual(ChatRunSpec.formatDuration(ms: 2410), "2.41 s")
        XCTAssertEqual(ChatRunSpec.formatDuration(ms: 72_000), "1 m 12 s")
        XCTAssertEqual(ChatRunSpec.formatDuration(ms: 3_840_000), "1 h 4 m")
    }

    func testRunClampsExtremeNumbersInsteadOfTrapping() throws {
        for duration in ["1e300", #""inf""#, #""nan""#] {
            let spec = try ChatRunSpec.parse(#"{"runs":[{"command":"x","durationMs":\#(duration)}]}"#).get()
            XCTAssertNil(spec.runs[0].durationMs, duration)
            XCTAssertFalse(spec.markdownFallback.isEmpty)
        }
        XCTAssertEqual(try ChatRunSpec.parse(#"{"runs":[{"command":"x","durationMs":1e12}]}"#).get().runs[0].durationText, "277777 h 46 m")
        XCTAssertEqual(ChatRunSpec.formatDuration(ms: .infinity), "277777 h 46 m")

        let big = try ChatRunSpec.parse(#"{"runs":[{"command":"x","summary":{"passed":9223372036854775807,"failed":1,"skipped":9223372036854775807}}]}"#).get()
        XCTAssertEqual(big.runs[0].summary, ChatRunSpec.Summary(passed: 1_000_000_000, failed: 1, skipped: 1_000_000_000))
        XCTAssertEqual(big.runs[0].summary?.total, 2_000_000_001)

        let xctest = ChatRunSpec.analyze(output: "Executed 9223372036854775807 tests, with 9223372036854775807 tests skipped and 9223372036854775807 failures in 99999999999999999999999.5 (1.0) seconds")
        XCTAssertEqual(xctest.summary, ChatRunSpec.Summary(failed: 1_000_000_000, skipped: 1_000_000_000))
        XCTAssertNil(xctest.durationMs, "a duration past the limit is dropped")
        XCTAssertEqual(ChatRunSpec.analyze(output: "test result: ok. 9223372036854775807 passed; 9223372036854775807 failed; 0 ignored").summary?.total, 2_000_000_000)
    }

    func testRunErrors() {
        XCTAssertEqual(ChatRunSpec.parse(#"{"title":"x"}"#).failureMessage, "A run block needs a runs list, each run with a command.")
        XCTAssertEqual(ChatRunSpec.parse(#"{"runs":[{"label":"no command"}]}"#).failureMessage, "A run block needs a runs list, each run with a command.")
        XCTAssertEqual(ChatRunSpec.parse("just some output").failureMessage, "A run block needs a command: start raw text with a `$ ` line.")
        // A run without a command is skipped while another remains.
        XCTAssertEqual(try ChatRunSpec.parse(#"{"runs":[{"label":"x"},{"command":"ls"}]}"#).get().runs.map(\.command), ["ls"])
    }

    // MARK: - stacktrace

    func testStacktraceParsesThePlaybookExample() throws {
        let source = #"{"title":"Panic in the fence parser","language":"go","error":"panic: runtime error: index out of range [3] with length 3","frames":[{"function":"runtime.goPanicIndex","file":"/usr/local/go/src/runtime/panic.go","line":115},{"function":"render.parseFence","file":"internal/render/fence.go","line":42,"inApp":true},{"function":"render.Segments","file":"internal/render/segments.go","line":18,"inApp":true}]}"#
        let spec = try ChatStacktraceSpec.parse(source).get()
        XCTAssertEqual(spec.title, "Panic in the fence parser")
        XCTAssertEqual(spec.language, "go")
        XCTAssertEqual(spec.error, "panic: runtime error: index out of range [3] with length 3")
        XCTAssertEqual(spec.frames.map(\.inApp), [false, true, true])
        XCTAssertEqual(spec.frames[1].location, "internal/render/fence.go:42")
        XCTAssertEqual(spec.highlightedFrameIndex, 1)
        // A lone library frame isn't worth folding.
        XCTAssertEqual(spec.rows(showAll: false), [.frame(0), .frame(1), .frame(2)])

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("index out of range"))
        XCTAssertTrue(md.contains("`render.parseFence` · `internal/render/fence.go:42` ← first frame in your code"))
    }

    func testStacktraceFoldsRunsOfLibraryFrames() throws {
        let source = #"{"frames":[{"function":"a","file":"/usr/lib/a.c"},{"function":"b","file":"node_modules/b.js"},{"function":"c","file":"vendor/c.go"},{"function":"mine","file":"src/mine.go"},{"function":"d","file":"site-packages/d.py"},{"function":"e","inApp":false}]}"#
        let spec = try ChatStacktraceSpec.parse(source).get()
        XCTAssertEqual(spec.frames.map(\.inApp), [false, false, false, true, false, false])
        XCTAssertEqual(spec.rows(showAll: false), [.folded(start: 0, count: 3), .frame(3), .folded(start: 4, count: 2)])
        XCTAssertEqual(spec.rows(showAll: false, expanded: [0]), [.frame(0), .frame(1), .frame(2), .frame(3), .folded(start: 4, count: 2)])
        XCTAssertEqual(spec.rows(showAll: true).count, 6)

        // With nothing of the person's own, folding would hide everything.
        let allLibrary = try ChatStacktraceSpec.parse(#"{"frames":[{"function":"a","file":"/usr/a"},{"function":"b","file":"/usr/b"}]}"#).get()
        XCTAssertEqual(allLibrary.rows(showAll: false), [.frame(0), .frame(1)])
        XCTAssertNil(allLibrary.highlightedFrameIndex)
    }

    func testStacktraceReadsAGoPanic() throws {
        let source = """
        panic: runtime error: index out of range [3] with length 3

        goroutine 1 [running]:
        runtime.gopanic({0x1234, 0xc0000})
        \t/usr/local/go/src/runtime/panic.go:770 +0x132
        example.com/app/internal/render.parseFence(...)
        \t/home/me/app/internal/render/fence.go:42 +0x1d
        example.com/app/internal/render.(*Parser).Segments(0xc000012345, {0x10})
        \t/home/me/app/internal/render/segments.go:18 +0x85
        main.main()
        \t/home/me/app/main.go:10 +0x25
        exit status 2
        """
        let spec = try ChatStacktraceSpec.parse(source).get()
        XCTAssertEqual(spec.language, "go")
        XCTAssertEqual(spec.error, "panic: runtime error: index out of range [3] with length 3")
        XCTAssertEqual(spec.frames.map(\.function), ["runtime.gopanic", "example.com/app/internal/render.parseFence", "example.com/app/internal/render.(*Parser).Segments", "main.main"])
        XCTAssertEqual(spec.frames.map(\.line), [770, 42, 18, 10])
        XCTAssertEqual(spec.frames.map(\.inApp), [false, true, true, true])
        XCTAssertEqual(spec.highlightedFrameIndex, 1)
    }

    func testStacktraceKeepsRelativeInternalAndGopathCodeInApp() throws {
        let go = try ChatStacktraceSpec.parse(#"{"frames":[{"function":"runtime.goPanicIndex","file":"/usr/local/go/src/runtime/panic.go","line":115},{"function":"render.parseFence","file":"internal/render/fence.go","line":42}]}"#).get()
        XCTAssertEqual(go.frames.map(\.inApp), [false, true])
        XCTAssertEqual(go.highlightedFrameIndex, 1)

        XCTAssertFalse(ChatStacktraceSpec.isLibraryFrame(function: "main.main", file: "/home/me/go/src/github.com/me/app/main.go"))
        XCTAssertFalse(ChatStacktraceSpec.isLibraryFrame(function: "main.main", file: "/go/src/app/main.go", language: "go"))
        XCTAssertTrue(ChatStacktraceSpec.isLibraryFrame(function: "fmt.Println", file: "/opt/homebrew/Cellar/go/1.23/libexec/src/fmt/print.go"))
        XCTAssertTrue(ChatStacktraceSpec.isLibraryFrame(function: "Module._compile", file: "internal/modules/cjs/loader.js", language: "javascript"))
    }

    func testStacktraceTreatsTrimpathGoStdlibAsLibrary() throws {
        let source = """
        panic: boom

        goroutine 7 [running]:
        runtime.gopanic({0x1234, 0xc0000})
        \truntime/panic.go:770 +0x132
        example.com/app/render.parseFence(...)
        \texample.com/app/render/fence.go:42 +0x1d
        testing.tRunner(0xc000102000, 0x1)
        \ttesting/testing.go:1689 +0xfb
        """
        let spec = try ChatStacktraceSpec.parse(source).get()
        XCTAssertEqual(spec.frames.map(\.inApp), [false, true, false])
        XCTAssertEqual(spec.highlightedFrameIndex, 1)
        XCTAssertTrue(ChatStacktraceSpec.isLibraryFrame(function: "sync.(*Once).Do", file: "sync/once.go", language: "go"))
        XCTAssertFalse(ChatStacktraceSpec.isLibraryFrame(function: "runtime.helper", file: "src/runtime.py", language: "python"))
    }

    func testStacktraceReadsAPythonTraceback() throws {
        let source = """
        Traceback (most recent call last):
          File "/app/main.py", line 10, in <module>
            main()
          File "/app/render.py", line 42, in parse_fence
            kind = parts[3]
                   ~~~~~^^^
          File "/usr/lib/python3.12/json/__init__.py", line 346, in loads
            return _default_decoder.decode(s)
        IndexError: list index out of range
        """
        let spec = try ChatStacktraceSpec.parse(source).get()
        XCTAssertEqual(spec.language, "python")
        XCTAssertEqual(spec.error, "IndexError: list index out of range")
        XCTAssertEqual(spec.frames.map(\.function), ["<module>", "parse_fence", "loads"])
        XCTAssertEqual(spec.frames[1].code, "kind = parts[3]")
        XCTAssertEqual(spec.frames.map(\.inApp), [true, true, false])
        // Python prints the innermost call last, so the frame to call out is the last of the person's.
        XCTAssertEqual(spec.highlightedFrameIndex, 1)
    }

    func testStacktraceReadsAJavaScriptError() throws {
        let source = """
        TypeError: Cannot read properties of undefined (reading 'kind')
            at parseFence (/app/src/fence.js:42:13)
            at Array.map (<anonymous>)
            at /app/src/segments.js:18:7
            at Object.<anonymous> (/app/node_modules/vitest/dist/index.js:1:200)
        """
        let spec = try ChatStacktraceSpec.parse(source).get()
        XCTAssertEqual(spec.language, "javascript")
        XCTAssertEqual(spec.error, "TypeError: Cannot read properties of undefined (reading 'kind')")
        XCTAssertEqual(spec.frames.count, 4)
        XCTAssertEqual(spec.frames[0].function, "parseFence")
        XCTAssertEqual(spec.frames[0].file, "/app/src/fence.js")
        XCTAssertEqual(spec.frames[0].line, 42)
        XCTAssertEqual(spec.frames[0].column, 13)
        XCTAssertEqual(spec.frames[1].function, "Array.map")
        XCTAssertNil(spec.frames[2].function)
        XCTAssertEqual(spec.frames[2].location, "/app/src/segments.js:18")
        XCTAssertEqual(spec.frames.map(\.inApp), [true, false, true, false])
    }

    func testStacktraceReadsAJavaExceptionWithACause() throws {
        let source = """
        Exception in thread "main" java.lang.IllegalStateException: fence not closed
        \tat com.example.render.Fence.parse(Fence.java:42)
        \tat com.example.render.Segments.build(Segments.java:18)
        \tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)
        Caused by: java.io.IOException: stream closed
        \tat com.example.io.Reader.read(Reader.java:7)
        \t... 3 more
        """
        let spec = try ChatStacktraceSpec.parse(source).get()
        XCTAssertEqual(spec.language, "java")
        XCTAssertEqual(spec.error, "java.lang.IllegalStateException: fence not closed")
        XCTAssertEqual(spec.frames.map(\.function), ["com.example.render.Fence.parse", "com.example.render.Segments.build", "java.util.ArrayList.forEach", "com.example.io.Reader.read"])
        XCTAssertEqual(spec.frames[0].location, "Fence.java:42")
        XCTAssertEqual(spec.frames.map(\.inApp), [true, true, false, true])
        XCTAssertEqual(spec.frames[3].cause, "Caused by: java.io.IOException: stream closed")
    }

    func testStacktraceReadsSwiftCrashes() throws {
        let classic = """
        Fatal error: Index out of range
        Stack dump:
        0  libswiftCore.dylib  0x000000019a1b2c3d $ss18_fatalErrorMessage + 120
        1  Vesper              0x0000000100a1b2c3 VesperCore.ChatFence.parse(_:) + 12
           at /Users/me/Vesper/Sources/VesperCore/ChatFence.swift:42
        2  Vesper              0x0000000100a1b400 Vesper.main() + 40
        """
        let spec = try ChatStacktraceSpec.parse(classic).get()
        XCTAssertEqual(spec.language, "swift")
        XCTAssertEqual(spec.error, "Fatal error: Index out of range")
        XCTAssertEqual(spec.frames.map(\.function), ["$ss18_fatalErrorMessage", "VesperCore.ChatFence.parse(_:)", "Vesper.main()"])
        XCTAssertEqual(spec.frames[1].location, "/Users/me/Vesper/Sources/VesperCore/ChatFence.swift:42")
        XCTAssertEqual(spec.frames.map(\.inApp), [false, true, true])
        XCTAssertEqual(spec.highlightedFrameIndex, 1)

        let backtracer = """
        *** Program crashed: Bad pointer dereference ***
        0 0x0000000100a1b2c3 fatalError(_:file:line:) + 140 in libswiftCore.dylib
        1 [ra] 0x0000000100a1b400 closure #1 in Foo.bar() + 12 in Vesper at /Users/me/Foo.swift:42:5
        """
        let modern = try ChatStacktraceSpec.parse(backtracer).get()
        XCTAssertEqual(modern.frames.map(\.function), ["fatalError(_:file:line:)", "closure #1 in Foo.bar()"])
        XCTAssertEqual(modern.frames[1].file, "/Users/me/Foo.swift")
        XCTAssertEqual(modern.frames[1].column, 5)
        XCTAssertEqual(modern.frames.map(\.inApp), [false, true])
    }

    func testStacktraceErrors() {
        XCTAssertEqual(ChatStacktraceSpec.parse(#"{"error":"boom","frames":[{"line":3}]}"#).failureMessage, "A stacktrace block needs frames, each with a function or file.")
        XCTAssertNotNil(ChatStacktraceSpec.parse("something went wrong, no frames here").failureMessage)
    }

    // MARK: - changeset

    func testChangesetParsesThePlaybookExample() throws {
        let source = #"{"title":"Rich block contract","files":[{"path":"macos/Sources/VesperCore/Native/Chat/RichBlocks/ChatRichBlock.swift","status":"added","additions":320,"note":"kinds and parse dispatch"},{"path":"macos/Sources/VesperCore/Native/Chat/ChatTranscriptLogic.swift","status":"modified","additions":14,"deletions":1},{"path":"docs/old-visuals.md","status":"deleted","deletions":40},{"path":"server/internal/harness/blocks.go","status":"renamed","from":"server/internal/harness/reply.go"}]}"#
        let spec = try ChatChangesetSpec.parse(source).get()
        XCTAssertEqual(spec.title, "Rich block contract")
        XCTAssertEqual(spec.files.map(\.status), [.added, .modified, .deleted, .renamed])
        XCTAssertEqual(spec.files[0].directory, "macos/Sources/VesperCore/Native/Chat/RichBlocks/")
        XCTAssertEqual(spec.files[0].fileName, "ChatRichBlock.swift")
        XCTAssertEqual(spec.files[0].note, "kinds and parse dispatch")
        XCTAssertEqual(spec.files[3].from, "server/internal/harness/reply.go")
        XCTAssertEqual(spec.summaryText, "4 files · +334 −41")
        XCTAssertEqual(spec.maxChangedLines, 320)

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("`server/internal/harness/reply.go` → `server/internal/harness/blocks.go`"))
        XCTAssertTrue(md.contains("(+320): kinds and parse dispatch"))
    }

    func testChangesetAcceptsStatusLetters() throws {
        let spec = try ChatChangesetSpec.parse(#"{"files":[{"path":"a","status":"A"},{"path":"b","status":"D"},{"path":"c","status":"R","from":"z"},{"path":"d"},{"path":"e","from":"f"}]}"#).get()
        XCTAssertEqual(spec.files.map(\.status), [.added, .deleted, .renamed, .modified, .renamed])
        XCTAssertEqual(spec.summaryText, "5 files")
    }

    func testChangesetReadsGitStatusShort() throws {
        let source = """
         M macos/Sources/A.swift
        M  server/b.go
        A  docs/new.md
        D  old.txt
        R  src/old.ts -> src/new.ts
        ?? scratch.txt
        !! ignored.log
        """
        let spec = try ChatChangesetSpec.parse(source).get()
        XCTAssertEqual(spec.files.map(\.path), ["macos/Sources/A.swift", "server/b.go", "docs/new.md", "old.txt", "src/new.ts", "scratch.txt"])
        XCTAssertEqual(spec.files.map(\.status), [.modified, .modified, .added, .deleted, .renamed, .added])
        XCTAssertEqual(spec.files[4].from, "src/old.ts")
        XCTAssertFalse(spec.hasLineCounts)
    }

    func testChangesetReadsGitDiffStat() throws {
        let source = """
         macos/Sources/VesperCore/ChatRichBlock.swift       | 320 ++++++++++++++++++
         docs/{old-visuals.md => visuals.md}                |   4 +++-
         server/harness/reply.go => server/harness/blocks.go |   0
         assets/logo.png                                    | Bin 0 -> 1234 bytes
         assets/old.png                                     | Bin 999 -> 0 bytes
         5 files changed, 323 insertions(+), 1 deletion(-)
        """
        let spec = try ChatChangesetSpec.parse(source).get()
        XCTAssertEqual(spec.files.count, 5)
        XCTAssertEqual(spec.files[0].additions, 320)
        XCTAssertEqual(spec.files[0].deletions, 0)
        XCTAssertEqual(spec.files[1].path, "docs/visuals.md")
        XCTAssertEqual(spec.files[1].from, "docs/old-visuals.md")
        XCTAssertEqual(spec.files[1].status, .renamed)
        XCTAssertEqual(spec.files[1].additions, 3)
        XCTAssertEqual(spec.files[1].deletions, 1)
        XCTAssertEqual(spec.files[2].path, "server/harness/blocks.go")
        XCTAssertEqual(spec.files[2].from, "server/harness/reply.go")
        XCTAssertEqual(spec.files[3].status, .added)
        XCTAssertTrue(spec.files[3].binary)
        XCTAssertEqual(spec.files[4].status, .deleted)
        XCTAssertEqual(spec.summaryText, "5 files · +323 −1")
    }

    func testChangesetReadsGitDiffNumstat() throws {
        let source = "320\t0\tmacos/Sources/VesperCore/ChatRichBlock.swift\n14\t1\tChatTranscriptLogic.swift\n-\t-\tassets/logo.png\n0\t0\tserver/{reply.go => blocks.go}\n"
        let spec = try ChatChangesetSpec.parse(source).get()
        XCTAssertEqual(spec.files.count, 4)
        XCTAssertEqual(spec.files[1].additions, 14)
        XCTAssertEqual(spec.files[1].deletions, 1)
        XCTAssertEqual(spec.files[1].directory, "")
        XCTAssertTrue(spec.files[2].binary)
        XCTAssertNil(spec.files[2].additions)
        XCTAssertEqual(spec.files[3].path, "server/blocks.go")
        XCTAssertEqual(spec.files[3].from, "server/reply.go")
        XCTAssertEqual(spec.files[3].status, .renamed)
    }

    func testChangesetMergesAFileListedByTwoFormats() throws {
        let spec = try ChatChangesetSpec.parse("""
         M a.go
        ?? new.go
         a.go | 3 ++-
        5\t0\tnew.go
        """).get()
        XCTAssertEqual(spec.files, [
            ChatChangesetSpec.File(path: "a.go", status: .modified, additions: 2, deletions: 1),
            ChatChangesetSpec.File(path: "new.go", status: .added, additions: 5, deletions: 0),
        ])
        XCTAssertEqual(spec.summaryText, "2 files · +7 −1")
    }

    func testChangesetClampsHugeLineCounts() throws {
        let json = try ChatChangesetSpec.parse(#"{"files":[{"path":"a","additions":9223372036854775807,"deletions":1}]}"#).get()
        XCTAssertEqual(json.files[0].additions, 1_000_000_000)
        XCTAssertEqual(json.maxChangedLines, 1_000_000_001)
        let raw = try ChatChangesetSpec.parse("9223372036854775807\t9223372036854775807\ta\n1\t1\tb").get()
        XCTAssertEqual(raw.totalAdditions, 1_000_000_001)
        XCTAssertFalse(raw.markdownFallback.isEmpty)
    }

    func testChangesetRenameSplitting() {
        XCTAssertTrue(ChatChangesetSpec.splitRename("src/{ => sub}/a.go", arrow: "=>") == ("src/sub/a.go", "src/a.go"))
        XCTAssertTrue(ChatChangesetSpec.splitRename("{a => b}/x.md", arrow: "=>") == ("b/x.md", "a/x.md"))
        XCTAssertTrue(ChatChangesetSpec.splitRename("plain.txt", arrow: "->") == ("plain.txt", nil))
    }

    func testChangesetErrors() {
        XCTAssertEqual(ChatChangesetSpec.parse(#"{"files":[{"status":"added"}]}"#).failureMessage, "A changeset block needs files, each with a path.")
        XCTAssertEqual(ChatChangesetSpec.parse("nothing to see").failureMessage, "A changeset block needs files: paste git status --short, git diff --stat or --numstat output.")
    }

    // MARK: - flame

    func testFlameParsesThePlaybookExample() throws {
        let source = #"{"title":"CPU: POST /api/v1/chats/{id}/messages","unit":"ms","root":{"name":"handler","value":120,"children":[{"name":"parseSegments","value":70,"children":[{"name":"JSONDecoder.decode","value":40},{"name":"flushMarkdown","value":12}]},{"name":"render","value":35}]}}"#
        let spec = try ChatFlameSpec.parse(source).get()
        XCTAssertEqual(spec.title, "CPU: POST /api/v1/chats/{id}/messages")
        XCTAssertEqual(spec.unit, "ms")
        XCTAssertEqual(spec.total, 120)
        XCTAssertEqual(spec.nodes.map(\.name), ["handler", "parseSegments", "JSONDecoder.decode", "flushMarkdown", "render"])
        XCTAssertEqual(spec.nodes.map(\.depth), [0, 1, 2, 2, 1])
        XCTAssertEqual(spec.nodes.map(\.selfValue), [15, 18, 40, 12, 35])
        XCTAssertEqual(spec.maxDepth, 2)
        XCTAssertEqual(spec.topSelfTime().map(\.name), ["JSONDecoder.decode", "render", "parseSegments", "handler", "flushMarkdown"])
        XCTAssertEqual(spec.formatValue(40), "40 ms")
        XCTAssertEqual(spec.percentText(40), "33%")
        XCTAssertEqual(spec.percentText(6), "5.0%")

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("`parseSegments`: 70 ms (58%)"))
        XCTAssertTrue(md.contains("Top self time: `JSONDecoder.decode` 40 ms"))
    }

    func testFlameRaisesFramesToTheirChildrensSum() throws {
        let spec = try ChatFlameSpec.parse(#"{"root":{"name":"root","value":10,"children":[{"name":"a","value":8},{"name":"b","children":[{"name":"c","value":7}]}]}}"#).get()
        XCTAssertEqual(spec.root.value, 15)
        XCTAssertEqual(spec.root.children[1].value, 7, "a frame without a value takes its children's")
        XCTAssertEqual(spec.nodes[0].selfValue, 0)
    }

    func testFlameRootWithOnlyChildrenTakesTheirSum() throws {
        let spec = try ChatFlameSpec.parse(#"{"root":{"name":"handler","children":[{"name":"parse","value":70},{"name":"render","value":35}]}}"#).get()
        XCTAssertEqual(spec.total, 105)
    }

    func testFlameMergesFoldedStacks() throws {
        let source = """
        main;handler;parse 70
        main;handler;render 35
        main;handler;parse 5
        main;idle 10
        not a stack line
        """
        let spec = try ChatFlameSpec.parse(source).get()
        XCTAssertEqual(spec.root.name, "all")
        XCTAssertEqual(spec.total, 120)
        let main = spec.root.children[0]
        XCTAssertEqual(main.name, "main")
        XCTAssertEqual(main.value, 120)
        XCTAssertEqual(main.children.map(\.name), ["handler", "idle"])
        XCTAssertEqual(main.children[0].children.map(\.name), ["parse", "render"])
        XCTAssertEqual(main.children[0].children.map(\.value), [75, 35])
    }

    func testFlameZoomPlacesAncestorsFullWidthAndScalesDescendants() throws {
        let spec = try ChatFlameSpec.parse("main;handler;parse 75\nmain;handler;render 35\nmain;idle 10\n").get()
        let handler = try XCTUnwrap(spec.nodes.first { $0.name == "handler" })
        let placements = spec.placements(zoom: handler.id)
        let byName = Dictionary(uniqueKeysWithValues: placements.map { (spec.nodes[$0.id].name, $0) })
        XCTAssertEqual(byName["all"]?.width, 1)
        XCTAssertEqual(byName["main"]?.width, 1)
        XCTAssertEqual(byName["handler"]?.x, 0)
        XCTAssertEqual(byName["handler"]?.width, 1)
        XCTAssertEqual(byName["parse"]?.width ?? 0, 75.0 / 110, accuracy: 1e-9)
        XCTAssertEqual(byName["render"]?.x ?? 0, 75.0 / 110, accuracy: 1e-9)
        XCTAssertNil(byName["idle"], "a sibling of the zoomed frame is hidden")
        XCTAssertEqual(spec.breadcrumb(zoom: handler.id).map(\.name), ["all", "main", "handler"])

        // Narrow frames are skipped; an unknown zoom falls back to the root.
        XCTAssertNil(spec.placements(zoom: 0, minWidth: 0.1).first { spec.nodes[$0.id].name == "idle" })
        XCTAssertEqual(spec.zoomTarget(999).id, 0)
    }

    func testFlameColorsAndLabels() {
        let a = ChatFlameSpec.colorIndex(for: "parseSegments", count: 8)
        XCTAssertEqual(a, ChatFlameSpec.colorIndex(for: "parseSegments", count: 8))
        XCTAssertTrue((0 ..< 8).contains(a))
        XCTAssertEqual(ChatFlameSpec.colorIndex(for: "x", count: 0), 0)
        XCTAssertEqual(ChatFlameSpec.label("parseSegments", maxChars: 6), "parse…")
        XCTAssertEqual(ChatFlameSpec.label("render", maxChars: 6), "render")
        XCTAssertNil(ChatFlameSpec.label("render", maxChars: 2))
    }

    func testFlameErrors() {
        XCTAssertEqual(ChatFlameSpec.parse(#"{"unit":"ms"}"#).failureMessage, "A flame block needs a root frame with a name and a value.")
        XCTAssertEqual(ChatFlameSpec.parse("no stacks here").failureMessage, "A flame block needs a root frame, or folded stacks like `main;handler 70`.")
    }

    // MARK: - logs

    func testLogsParsesThePlaybookExample() throws {
        let source = #"{"title":"api, last minute","lines":[{"time":"12:00:01.120","level":"info","source":"api","message":"listening on :8000"},{"time":"12:00:04.981","level":"warn","source":"runner","message":"turn 41 slow: 12.4s"},{"time":"12:00:05.002","level":"error","source":"api","message":"pq: connection refused"}]}"#
        let spec = try ChatLogsSpec.parse(source).get()
        XCTAssertEqual(spec.title, "api, last minute")
        XCTAssertEqual(spec.lines.map(\.level), [.info, .warn, .error])
        XCTAssertEqual(spec.lines[1].source, "runner")
        XCTAssertEqual(spec.levelCounts.map(\.key), ["error", "warn", "info"])
        XCTAssertEqual(spec.visibleIndices(hidden: ["info"], query: ""), [1, 2])
        XCTAssertEqual(spec.visibleIndices(hidden: [], query: "PQ:"), [2])
        XCTAssertEqual(spec.visibleIndices(hidden: [], query: "runner"), [1])

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("12:00:05.002 ERROR [api] pq: connection refused"))
        XCTAssertTrue(md.contains("1 error · 1 warn · 1 info"))
    }

    func testLogsReadsRawLinesOfEveryShape() throws {
        let source = """
        2026-12-01T12:00:01.120Z INFO  [api] listening on :8000
        12:00:04.981 WARN runner: turn 41 slow
        [ERROR] pq: connection refused
            at db.connect (db.go:10)
            at main
        level=debug msg="cache miss" key=abc
        {"level":"error","msg":"boom","ts":"12:00:06","logger":"api","err":"EOF"}
        {"level":50,"msg":"pino says hi"}
        just a plain line
        connection error occurred
        2026/12/01 12:00:07 Warning: disk nearly full
        """
        let spec = try ChatLogsSpec.parse(source).get()
        XCTAssertEqual(spec.lines.count, 9)
        let l = spec.lines

        XCTAssertEqual(l[0].time, "2026-12-01T12:00:01.120Z")
        XCTAssertEqual(l[0].level, .info)
        XCTAssertEqual(l[0].source, "api")
        XCTAssertEqual(l[0].message, "listening on :8000")

        XCTAssertEqual(l[1].time, "12:00:04.981")
        XCTAssertEqual(l[1].level, .warn)
        XCTAssertEqual(l[1].message, "runner: turn 41 slow")

        XCTAssertEqual(l[2].level, .error)
        XCTAssertTrue(l[2].message.hasPrefix("pq: connection refused\n"))
        XCTAssertTrue(l[2].message.contains("at db.connect (db.go:10)"), "indented continuation lines attach to the line before")

        XCTAssertEqual(l[3].level, .debug)
        XCTAssertEqual(l[3].message, "cache miss key=abc")

        XCTAssertEqual(l[4].level, .error)
        XCTAssertEqual(l[4].time, "12:00:06")
        XCTAssertEqual(l[4].source, "api")
        XCTAssertEqual(l[4].message, "boom err=EOF")

        XCTAssertEqual(l[5].level, .error)
        XCTAssertEqual(l[5].message, "pino says hi")

        XCTAssertNil(l[6].level)
        XCTAssertEqual(l[6].message, "just a plain line")

        XCTAssertEqual(l[7].level, .error)
        XCTAssertEqual(l[7].message, "connection error occurred", "a level word mid-sentence stays in the message")

        XCTAssertEqual(l[8].time, "2026/12/01 12:00:07")
        XCTAssertEqual(l[8].level, .warn)
        XCTAssertEqual(l[8].message, "disk nearly full")

        XCTAssertEqual(spec.levelCounts.map(\.key), ["error", "warn", "info", "debug", "other"])
        XCTAssertEqual(spec.levelCounts.first?.count, 4)
        XCTAssertEqual(spec.visibleIndices(hidden: ["other", "error"], query: "").count, 4)
    }

    func testLogsLevelWords() {
        for (word, level) in [("ERR", ChatLogsSpec.Level.error), ("Warning", .warn), ("CRITICAL", .fatal), ("panic", .fatal), ("TRACE", .trace), ("dbg", .debug), ("Info", .info)] {
            XCTAssertEqual(ChatLogsSpec.Level.from(word), level, word)
        }
        XCTAssertNil(ChatLogsSpec.Level.from("errors"))
        XCTAssertEqual(ChatLogsSpec.parseLine("[2026-12-01 10:00:00] [FATAL] out of memory").level, .fatal)
        XCTAssertEqual(ChatLogsSpec.parseLine("[2026-12-01 10:00:00] [FATAL] out of memory").time, "2026-12-01 10:00:00")
    }

    func testLogsReadPythonDefaultAndTabSeparatedLevels() {
        let python = ChatLogsSpec.parseLine("WARNING:root:disk almost full")
        XCTAssertEqual(python.level, .warn)
        XCTAssertEqual(python.message, "root:disk almost full")

        let zap = ChatLogsSpec.parseLine("2026-12-01T12:00:01.120Z\tERROR\tapi/server.go:42\tpq: connection refused")
        XCTAssertEqual(zap.time, "2026-12-01T12:00:01.120Z")
        XCTAssertEqual(zap.level, .error)
        XCTAssertEqual(zap.message, "api/server.go:42\tpq: connection refused")

        XCTAssertEqual(ChatLogsSpec.parseLine("ERROR: x").message, "x")
    }

    func testLogsTreatsJSONLogLinesAsRawText() throws {
        let many = try ChatLogsSpec.parse("{\"level\":\"info\",\"msg\":\"a\"}\n{\"level\":\"warn\",\"msg\":\"b\"}").get()
        XCTAssertEqual(many.lines.map(\.message), ["a", "b"])
        let one = try ChatLogsSpec.parse(#"{"severity":"ERROR","message":"only one"}"#).get()
        XCTAssertEqual(one.lines.map(\.level), [.error])
    }

    func testLogsErrors() {
        XCTAssertEqual(ChatLogsSpec.parse(#"{"lines":[{"level":"info"}]}"#).failureMessage, "A logs block needs lines, each with a message.")
        XCTAssertEqual(ChatLogsSpec.parse("   \n  ").failureMessage, "A logs block needs at least one line.")
    }

    // MARK: - cron

    private func utc(_ iso: String) -> Date {
        ISO8601DateFormatter().date(from: iso)!
    }

    private func runs(_ schedule: String, after iso: String, count: Int = 5, zone: String = "UTC") throws -> [String] {
        let parsed = try ChatCronSpec.Schedule.parse(schedule).get()
        let formatter = ISO8601DateFormatter()
        return parsed.nextRuns(after: utc(iso), count: count, timeZone: TimeZone(identifier: zone)!).map { formatter.string(from: $0) }
    }

    func testCronParsesThePlaybookExample() throws {
        let source = #"{"title":"Nightly jobs","timezone":"America/Los_Angeles","entries":[{"schedule":"0 3 * * *","label":"Back up","command":"vesper export --out /backups"},{"schedule":"*/15 9-17 * * MON-FRI","label":"Sync mail"}]}"#
        let spec = try ChatCronSpec.parse(source).get()
        XCTAssertEqual(spec.title, "Nightly jobs")
        XCTAssertEqual(spec.timeZone().identifier, "America/Los_Angeles")
        XCTAssertFalse(spec.hasUnknownTimeZone)
        XCTAssertEqual(spec.entries.map(\.heading), ["Back up", "Sync mail"])
        XCTAssertEqual(spec.entries[0].command, "vesper export --out /backups")
        XCTAssertEqual(spec.entries[0].description, "At 03:00 every day")
        XCTAssertEqual(spec.entries[1].description, "Every 15 minutes from 09:00 to 17:59, Monday through Friday")

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("Times in America/Los_Angeles."))
        XCTAssertTrue(md.contains("**Back up**: `0 3 * * *`: At 03:00 every day"))
        XCTAssertTrue(md.contains("`vesper export --out /backups`"))
    }

    func testCronDescriptions() throws {
        let cases: [(String, String)] = [
            ("* * * * *", "Every minute"),
            ("*/5 * * * *", "Every 5 minutes"),
            ("0 * * * *", "Every hour"),
            ("15 * * * *", "At 15 minutes past every hour"),
            ("0 */2 * * *", "Every 2 hours"),
            ("30 1/3 * * *", "Every 3 hours, starting at 01:30"),
            ("0 9-17 * * *", "Every hour from 09:00 to 17:00"),
            ("0,30 9 * * *", "At 09:00 and 09:30 every day"),
            ("*/10 9 * * *", "Every 10 minutes from 09:00 to 09:59"),
            ("0 22 * * 1-5", "At 22:00, Monday through Friday"),
            ("30 8 * * 1,3,5", "At 08:30 on Monday, Wednesday and Friday"),
            ("0 0 * * 5-7", "At 00:00 on Sunday, Friday and Saturday"),
            ("0 0 * * 0,7", "At 00:00 on Sunday"),
            ("15 14 1 * *", "At 14:15 on day 1 of every month"),
            ("0 0 1,15 * *", "At 00:00 on days 1 and 15 of every month"),
            ("0 0 1 * MON", "At 00:00 on day 1 or on Monday"),
            ("0 0 * JAN,JUL *", "At 00:00 every day in January and July"),
            ("0 0 * mar-may *", "At 00:00 every day from March through May"),
            ("@hourly", "Every hour"),
            ("@daily", "At 00:00 every day"),
            ("@midnight", "At 00:00 every day"),
            ("@weekly", "At 00:00 on Sunday"),
            ("@monthly", "At 00:00 on day 1 of every month"),
            ("@yearly", "At 00:00 on day 1 of January"),
            ("@annually", "At 00:00 on day 1 of January"),
            ("@reboot", "At startup"),
        ]
        for (schedule, expected) in cases {
            XCTAssertEqual(try ChatCronSpec.Schedule.parse(schedule).get().description, expected, schedule)
        }
    }

    func testCronFieldParsing() throws {
        let s = try ChatCronSpec.Schedule.parse("1-30/10 9-17/4 */10 FEB-APR SUN,SAT").get()
        XCTAssertEqual(s.minutes, [1, 11, 21])
        XCTAssertEqual(s.hours, [9, 13, 17])
        XCTAssertEqual(s.daysOfMonth, [1, 11, 21, 31])
        XCTAssertEqual(s.months, [2, 3, 4])
        XCTAssertEqual(s.daysOfWeek, [0, 6])
        XCTAssertTrue(s.domStar)
        XCTAssertFalse(s.dowStar)
        XCTAssertEqual(try ChatCronSpec.Schedule.parse("5/20 * * * *").get().minutes, [5, 25, 45])
    }

    func testCronScheduleErrors() {
        XCTAssertEqual(ChatCronSpec.Schedule.parse("61 * * * *").failureMessage, "61 is outside the minute field's 0–59.")
        XCTAssertEqual(ChatCronSpec.Schedule.parse("* * *").failureMessage, "A cron schedule has five fields (minute hour day month weekday); this one has 3.")
        XCTAssertEqual(ChatCronSpec.Schedule.parse("@sometimes").failureMessage, "@sometimes isn't a cron macro (use @hourly, @daily, @weekly, @monthly, @yearly or @reboot).")
        XCTAssertEqual(ChatCronSpec.Schedule.parse("5-2 * * * *").failureMessage, "The minute range 5-2 runs backwards.")
        XCTAssertEqual(ChatCronSpec.Schedule.parse("x * * * *").failureMessage, "Can't read \"x\" in the minute field.")
        XCTAssertEqual(ChatCronSpec.Schedule.parse("*/0 * * * *").failureMessage, "Can't read the step \"0\" in the minute field.")
    }

    func testCronNextRuns() throws {
        XCTAssertEqual(try runs("*/15 * * * *", after: "2026-12-01T10:07:00Z"), [
            "2026-12-01T10:15:00Z", "2026-12-01T10:30:00Z", "2026-12-01T10:45:00Z", "2026-12-01T11:00:00Z", "2026-12-01T11:15:00Z",
        ])
        // A run exactly at `now` is in the past.
        XCTAssertEqual(try runs("0 3 * * *", after: "2026-12-01T03:00:00Z", count: 2), ["2026-12-02T03:00:00Z", "2026-12-03T03:00:00Z"])
        XCTAssertEqual(try runs("@yearly", after: "2026-12-01T00:00:00Z", count: 1), ["2027-01-01T00:00:00Z"])
        XCTAssertEqual(try runs("0 0 30 2 *", after: "2026-01-01T00:00:00Z"), [], "February 30th never comes")
        XCTAssertEqual(try ChatCronSpec.Schedule.parse("@reboot").get().nextRuns(after: utc("2026-12-01T00:00:00Z"), count: 5, timeZone: .gmt), [])
    }

    func testCronMatchesEitherDayFieldWhenBothAreRestricted() throws {
        // 2026-01-01 is a Thursday: Fridays are the 2nd, 9th, 16th, 23rd; the 13th is a Tuesday.
        XCTAssertEqual(try runs("0 0 13 * 5", after: "2026-01-01T00:00:00Z"), [
            "2026-01-02T00:00:00Z", "2026-01-09T00:00:00Z", "2026-01-13T00:00:00Z", "2026-01-16T00:00:00Z", "2026-01-23T00:00:00Z",
        ])
        // A day field starting with `*` makes both apply: odd days that are Fridays.
        XCTAssertEqual(try runs("0 0 */2 * 5", after: "2026-01-01T00:00:00Z", count: 2), ["2026-01-09T00:00:00Z", "2026-01-23T00:00:00Z"])
    }

    func testCronFullRangeDayFieldWithoutStarMeansEveryDay() throws {
        for schedule in ["0 9 1-31 * MON", "0 9 15 * 0-6"] {
            XCTAssertEqual(try ChatCronSpec.Schedule.parse(schedule).get().description, "At 09:00 every day", schedule)
            // 2026-12-01 is a Tuesday: every day runs, in line with the description.
            XCTAssertEqual(try runs(schedule, after: "2026-12-01T10:00:00Z", count: 3), [
                "2026-12-02T09:00:00Z", "2026-12-03T09:00:00Z", "2026-12-04T09:00:00Z",
            ], schedule)
        }
    }

    func testCronNextRunsWalksMinutesInOrderAcrossMidnight() throws {
        XCTAssertEqual(try runs("* * * * *", after: "2026-12-31T23:57:30Z", count: 4), [
            "2026-12-31T23:58:00Z", "2026-12-31T23:59:00Z", "2027-01-01T00:00:00Z", "2027-01-01T00:01:00Z",
        ])
        XCTAssertEqual(try runs("5,50 3,22 * * *", after: "2026-12-01T03:30:00Z", count: 4, zone: "Asia/Kolkata"), [
            "2026-12-01T16:35:00Z", "2026-12-01T17:20:00Z", "2026-12-01T21:35:00Z", "2026-12-01T22:20:00Z",
        ])
    }

    func testCronNextRunsAcrossSpringForwardInLosAngeles() throws {
        // 2026-03-08 02:00 PST jumps to 03:00 PDT (10:00 UTC).
        // A fixed-time job in the skipped hour runs when the clock jumps.
        XCTAssertEqual(try runs("30 2 * * *", after: "2026-03-07T08:00:00Z", count: 3, zone: "America/Los_Angeles"), [
            "2026-03-07T10:30:00Z", "2026-03-08T10:00:00Z", "2026-03-09T09:30:00Z",
        ])
        // An hourly job steps straight from 01:00 PST to 03:00 PDT: an hour apart, as it should be.
        XCTAssertEqual(try runs("0 * * * *", after: "2026-03-08T08:30:00Z", count: 3, zone: "America/Los_Angeles"), [
            "2026-03-08T09:00:00Z", "2026-03-08T10:00:00Z", "2026-03-08T11:00:00Z",
        ])
        // A job with `*` in its minute field skips the missing hour entirely.
        XCTAssertEqual(try runs("* 2 * * *", after: "2026-03-08T08:00:00Z", count: 1, zone: "America/Los_Angeles"), ["2026-03-09T09:00:00Z"])
    }

    func testCronNextRunsAcrossFallBackInLosAngeles() throws {
        // 2026-11-01 01:59 PDT falls back to 01:00 PST: 01:30 happens twice.
        XCTAssertEqual(try runs("30 1 * * *", after: "2026-11-01T07:00:00Z", count: 2, zone: "America/Los_Angeles"), [
            "2026-11-01T08:30:00Z", "2026-11-02T09:30:00Z",
        ], "a fixed-time job runs once")
        XCTAssertEqual(try runs("30 * * * *", after: "2026-11-01T07:00:00Z", count: 4, zone: "America/Los_Angeles"), [
            "2026-11-01T07:30:00Z", "2026-11-01T08:30:00Z", "2026-11-01T09:30:00Z", "2026-11-01T10:30:00Z",
        ], "an hourly job runs in both copies of the hour")
    }

    func testCronReadsACrontab() throws {
        let source = """
        # m h dom mon dow command
        SHELL=/bin/bash
        CRON_TZ=America/New_York

        0 3 * * * /usr/local/bin/backup --full
        @hourly /usr/bin/sync-mail
        61 * * * * broken
        """
        let spec = try ChatCronSpec.parse(source).get()
        XCTAssertEqual(spec.timezone, "America/New_York")
        XCTAssertEqual(spec.entries.map(\.schedule), ["0 3 * * *", "@hourly", "61 * * * *"])
        XCTAssertEqual(spec.entries[0].command, "/usr/local/bin/backup --full")
        XCTAssertEqual(spec.entries[0].heading, "/usr/local/bin/backup --full")
        XCTAssertEqual(spec.entries[1].description, "Every hour")
        XCTAssertNil(spec.entries[2].parsed)
        XCTAssertEqual(spec.entries[2].error, "61 is outside the minute field's 0–59.")
        XCTAssertTrue(spec.markdownFallback.contains("61 is outside"))
    }

    func testCronTimeZoneFallback() throws {
        let spec = try ChatCronSpec.parse(#"{"timezone":"Mars/Olympus","entries":["0 3 * * *"]}"#).get()
        XCTAssertTrue(spec.hasUnknownTimeZone)
        XCTAssertEqual(spec.timeZone(fallback: .gmt), .gmt)
        XCTAssertEqual(spec.entries[0].heading, "0 3 * * *")
    }

    func testCronRelativeAndAbsoluteTimes() {
        let now = utc("2026-12-01T08:00:00Z")
        XCTAssertEqual(ChatCronSpec.relativeText(from: now, to: now.addingTimeInterval(30)), "in under a minute")
        XCTAssertEqual(ChatCronSpec.relativeText(from: now, to: now.addingTimeInterval(12 * 60)), "in 12 min")
        XCTAssertEqual(ChatCronSpec.relativeText(from: now, to: now.addingTimeInterval(3 * 3600)), "in 3 h")
        XCTAssertEqual(ChatCronSpec.relativeText(from: now, to: now.addingTimeInterval(2 * 86_400)), "in 2 d")
        let la = TimeZone(identifier: "America/Los_Angeles")!
        XCTAssertEqual(ChatCronSpec.absoluteText(utc("2026-12-01T11:00:00Z"), timeZone: la, now: now), "Tue Dec 1, 03:00")
        XCTAssertEqual(ChatCronSpec.absoluteText(utc("2027-01-01T08:00:00Z"), timeZone: la, now: now), "Fri Jan 1 2027, 00:00")
    }

    func testCronErrors() {
        XCTAssertEqual(ChatCronSpec.parse(#"{"entries":[{"label":"no schedule"}]}"#).failureMessage, "A cron block needs entries, each with a schedule.")
        XCTAssertEqual(ChatCronSpec.parse("# only a comment\nPATH=/bin\n").failureMessage, "A cron block needs at least one schedule line.")
    }

    // MARK: - code-tour

    func testCodeTourParsesThePlaybookExample() throws {
        let source = #"{"title":"How a fence is classified","file":"macos/Sources/VesperCore/ChatEmbeds/EmbeddedBlock.swift","language":"swift","startLine":24,"code":"public static func classify(info: String?) -> EmbeddedBlockKind? {\n    let word = (info ?? \"\").trimmingCharacters(in: .whitespacesAndNewlines)\n        .split(whereSeparator: { $0.isWhitespace }).first.map { $0.lowercased() } ?? \"\"\n    switch word {\n    case \"math\": return .math\n    case \"mermaid\": return .mermaid\n    default: return nil\n    }\n}","steps":[{"lines":"25-26","note":"Only the first word of the info string counts, lowercased."},{"lines":[27,29],"note":"Each embed kind maps to one fence tag."},{"lines":30,"note":"Anything else stays an ordinary code block."}]}"#
        let spec = try ChatCodeTourSpec.parse(source).get()
        XCTAssertEqual(spec.title, "How a fence is classified")
        XCTAssertEqual(spec.file, "macos/Sources/VesperCore/ChatEmbeds/EmbeddedBlock.swift")
        XCTAssertEqual(spec.language, "swift")
        XCTAssertEqual(spec.startLine, 24)
        XCTAssertEqual(spec.lineCount, 9)
        XCTAssertEqual(spec.endLine, 32)
        XCTAssertEqual(spec.steps.map(\.lines), [25 ... 26, 27 ... 29, 30 ... 30])
        XCTAssertEqual(spec.stepCaption(1), "Step 2 of 3 · lines 27–29")
        XCTAssertEqual(spec.stepCaption(2), "Step 3 of 3 · line 30")
        XCTAssertEqual(spec.stepCaption(3), "")

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("  24  public static func classify"))
        XCTAssertTrue(md.contains("2. **Lines 27–29**: Each embed kind maps to one fence tag."))
    }

    func testCodeTourClampsAndDropsSteps() throws {
        let source = #"{"code":"a\nb\nc\nd\ne\n","startLine":10,"steps":[{"lines":"8-11","note":"clamped at the top"},{"lines":[13,20],"note":"clamped at the bottom"},{"lines":3,"note":"before the code"},{"lines":"15-18","note":"after the code"},{"lines":"12","note":"inside"},{"lines":"11","note":"   "},{"note":"no lines"}]}"#
        let spec = try ChatCodeTourSpec.parse(source).get()
        XCTAssertEqual(spec.lineCount, 5, "a trailing newline isn't a line")
        XCTAssertEqual(spec.steps.map(\.lines), [10 ... 11, 13 ... 14, 12 ... 12])
        XCTAssertEqual(spec.steps.map(\.note), ["clamped at the top", "clamped at the bottom", "inside"])
    }

    func testCodeTourClampsAHugeStartLine() throws {
        let spec = try ChatCodeTourSpec.parse(#"{"code":"a\nb","startLine":"9223372036854775807","steps":[{"lines":"1000000000-1000000001","note":"x"}]}"#).get()
        XCTAssertEqual(spec.startLine, 1_000_000_000)
        XCTAssertEqual(spec.endLine, 1_000_000_001)
        XCTAssertTrue(spec.markdownFallback.contains("1000000001  b"))
    }

    func testCodeTourLineRanges() {
        XCTAssertEqual(ChatCodeTourSpec.lineRange(.string("5–8")), 5 ... 8)
        XCTAssertEqual(ChatCodeTourSpec.lineRange(.string(" 7 ")), 7 ... 7)
        XCTAssertEqual(ChatCodeTourSpec.lineRange(.array([.int(8), .int(5)])), 5 ... 8)
        XCTAssertEqual(ChatCodeTourSpec.lineRange(.array([.int(4)])), 4 ... 4)
        XCTAssertEqual(ChatCodeTourSpec.lineRange(.double(3)), 3 ... 3)
        XCTAssertNil(ChatCodeTourSpec.lineRange(.string("x")))
        XCTAssertNil(ChatCodeTourSpec.lineRange(.array([])))
    }

    func testCodeTourErrors() {
        XCTAssertEqual(ChatCodeTourSpec.parse(#"{"steps":[{"lines":1,"note":"x"}]}"#).failureMessage, "A code-tour block needs code.")
        XCTAssertEqual(ChatCodeTourSpec.parse(#"{"code":"a"}"#).failureMessage, "A code-tour block needs steps, each with lines and a note.")
        XCTAssertEqual(ChatCodeTourSpec.parse(#"{"code":"a\nb","steps":[{"lines":9,"note":"x"}]}"#).failureMessage, "None of the code-tour steps point at lines 1–2 of the code.")
    }
}

private extension Result where Failure == ChatVisualizationError {
    var failureMessage: String? {
        if case .failure(let error) = self { return error.message }
        return nil
    }
}
