//! Ported from `ChatRichBlocksEngineeringTests.swift` (stacktrace), including the cases that
//! called Swift's `ChatStacktraceSpec.isLibraryFrame`.

use super::*;

fn parse(source: &str) -> RbStacktrace {
    parse_rb_stacktrace(source.into()).unwrap()
}

fn in_app(spec: &RbStacktrace) -> Vec<bool> {
    spec.frames.iter().map(|f| f.in_app).collect()
}

fn functions(spec: &RbStacktrace) -> Vec<Option<&str>> {
    spec.frames.iter().map(|f| f.function.as_deref()).collect()
}

#[test]
fn parses_the_playbook_example() {
    let spec = parse(
        r#"{"title":"Panic in the fence parser","language":"go","error":"panic: runtime error: index out of range [3] with length 3","frames":[{"function":"runtime.goPanicIndex","file":"/usr/local/go/src/runtime/panic.go","line":115},{"function":"render.parseFence","file":"internal/render/fence.go","line":42,"inApp":true},{"function":"render.Segments","file":"internal/render/segments.go","line":18,"inApp":true}]}"#,
    );
    assert_eq!(spec.title.as_deref(), Some("Panic in the fence parser"));
    assert_eq!(spec.language.as_deref(), Some("go"));
    assert_eq!(
        spec.error.as_deref(),
        Some("panic: runtime error: index out of range [3] with length 3")
    );
    assert_eq!(in_app(&spec), [false, true, true]);
    assert_eq!(
        spec.frames[1].file.as_deref(),
        Some("internal/render/fence.go")
    );
    assert_eq!(spec.frames[1].line, Some(42));
}

#[test]
fn library_paths_are_not_in_app() {
    let spec = parse(
        r#"{"frames":[{"function":"a","file":"/usr/lib/a.c"},{"function":"b","file":"node_modules/b.js"},{"function":"c","file":"vendor/c.go"},{"function":"mine","file":"src/mine.go"},{"function":"d","file":"site-packages/d.py"},{"function":"e","inApp":false}]}"#,
    );
    assert_eq!(in_app(&spec), [false, false, false, true, false, false]);
    let all_library =
        parse(r#"{"frames":[{"function":"a","file":"/usr/a"},{"function":"b","file":"/usr/b"}]}"#);
    assert_eq!(in_app(&all_library), [false, false]);
}

#[test]
fn reads_a_go_panic() {
    let spec = parse(
        "panic: runtime error: index out of range [3] with length 3\n\ngoroutine 1 [running]:\nruntime.gopanic({0x1234, 0xc0000})\n\t/usr/local/go/src/runtime/panic.go:770 +0x132\nexample.com/app/internal/render.parseFence(...)\n\t/home/me/app/internal/render/fence.go:42 +0x1d\nexample.com/app/internal/render.(*Parser).Segments(0xc000012345, {0x10})\n\t/home/me/app/internal/render/segments.go:18 +0x85\nmain.main()\n\t/home/me/app/main.go:10 +0x25\nexit status 2",
    );
    assert_eq!(spec.language.as_deref(), Some("go"));
    assert_eq!(
        spec.error.as_deref(),
        Some("panic: runtime error: index out of range [3] with length 3")
    );
    assert_eq!(
        functions(&spec),
        [
            Some("runtime.gopanic"),
            Some("example.com/app/internal/render.parseFence"),
            Some("example.com/app/internal/render.(*Parser).Segments"),
            Some("main.main")
        ]
    );
    let lines: Vec<_> = spec.frames.iter().map(|f| f.line).collect();
    assert_eq!(lines, [Some(770), Some(42), Some(18), Some(10)]);
    assert_eq!(in_app(&spec), [false, true, true, true]);
}

#[test]
fn reads_a_go_trace_without_a_goroutine_header() {
    let spec = parse(
        "panic: boom\nmain.run(0x1)\n\t/app/main.go:7 +0x1d\ncreated by main.start in goroutine 1\n\t/app/start.go:3 +0x2",
    );
    assert_eq!(spec.error.as_deref(), Some("panic: boom"));
    assert_eq!(
        functions(&spec),
        [Some("main.run"), Some("created by main.start")]
    );
}

#[test]
fn keeps_relative_internal_and_gopath_code_in_app() {
    let go = parse(
        r#"{"frames":[{"function":"runtime.goPanicIndex","file":"/usr/local/go/src/runtime/panic.go","line":115},{"function":"render.parseFence","file":"internal/render/fence.go","line":42}]}"#,
    );
    assert_eq!(in_app(&go), [false, true]);

    assert!(!is_library_frame(
        Some("main.main"),
        Some("/home/me/go/src/github.com/me/app/main.go"),
        None,
        None
    ));
    assert!(!is_library_frame(
        Some("main.main"),
        Some("/go/src/app/main.go"),
        None,
        Some("go")
    ));
    assert!(is_library_frame(
        Some("fmt.Println"),
        Some("/opt/homebrew/Cellar/go/1.23/libexec/src/fmt/print.go"),
        None,
        None
    ));
    assert!(is_library_frame(
        Some("Module._compile"),
        Some("internal/modules/cjs/loader.js"),
        None,
        Some("javascript")
    ));
}

#[test]
fn treats_trimpath_go_stdlib_as_library() {
    let spec = parse(
        "panic: boom\n\ngoroutine 7 [running]:\nruntime.gopanic({0x1234, 0xc0000})\n\truntime/panic.go:770 +0x132\nexample.com/app/render.parseFence(...)\n\texample.com/app/render/fence.go:42 +0x1d\ntesting.tRunner(0xc000102000, 0x1)\n\ttesting/testing.go:1689 +0xfb",
    );
    assert_eq!(in_app(&spec), [false, true, false]);
    assert!(is_library_frame(
        Some("sync.(*Once).Do"),
        Some("sync/once.go"),
        None,
        Some("go")
    ));
    assert!(!is_library_frame(
        Some("runtime.helper"),
        Some("src/runtime.py"),
        None,
        Some("python")
    ));
    assert!(is_library_frame(Some("runtime.x"), None, None, None));
    assert!(is_library_frame(
        None,
        None,
        Some("libswiftCore.dylib"),
        None
    ));
}

#[test]
fn reads_a_python_traceback() {
    let spec = parse(
        "Traceback (most recent call last):\n  File \"/app/main.py\", line 10, in <module>\n    main()\n  File \"/app/render.py\", line 42, in parse_fence\n    kind = parts[3]\n           ~~~~~^^^\n  File \"/usr/lib/python3.12/json/__init__.py\", line 346, in loads\n    return _default_decoder.decode(s)\nIndexError: list index out of range",
    );
    assert_eq!(spec.language.as_deref(), Some("python"));
    assert_eq!(
        spec.error.as_deref(),
        Some("IndexError: list index out of range")
    );
    assert_eq!(
        functions(&spec),
        [Some("<module>"), Some("parse_fence"), Some("loads")]
    );
    assert_eq!(spec.frames[1].code.as_deref(), Some("kind = parts[3]"));
    assert_eq!(in_app(&spec), [true, true, false]);
}

#[test]
fn python_chained_exceptions_start_a_section() {
    let spec = parse(
        "Traceback (most recent call last):\n  File \"/app/a.py\", line 1, in a\nKeyError: 'x'\n\nDuring handling of the above exception, another exception occurred:\n\nTraceback (most recent call last):\n  File \"/app/b.py\", line 2, in b\nValueError: y",
    );
    assert_eq!(
        spec.frames[1].cause.as_deref(),
        Some("KeyError: 'x' — During handling of the above exception, another exception occurred:")
    );
    assert_eq!(spec.error.as_deref(), Some("ValueError: y"));
}

#[test]
fn reads_a_javascript_error() {
    let spec = parse(
        "TypeError: Cannot read properties of undefined (reading 'kind')\n    at parseFence (/app/src/fence.js:42:13)\n    at Array.map (<anonymous>)\n    at /app/src/segments.js:18:7\n    at Object.<anonymous> (/app/node_modules/vitest/dist/index.js:1:200)",
    );
    assert_eq!(spec.language.as_deref(), Some("javascript"));
    assert_eq!(
        spec.error.as_deref(),
        Some("TypeError: Cannot read properties of undefined (reading 'kind')")
    );
    assert_eq!(spec.frames.len(), 4);
    assert_eq!(spec.frames[0].function.as_deref(), Some("parseFence"));
    assert_eq!(spec.frames[0].file.as_deref(), Some("/app/src/fence.js"));
    assert_eq!(spec.frames[0].line, Some(42));
    assert_eq!(spec.frames[0].column, Some(13));
    assert_eq!(spec.frames[1].function.as_deref(), Some("Array.map"));
    assert_eq!(spec.frames[2].function, None);
    assert_eq!(spec.frames[2].file.as_deref(), Some("/app/src/segments.js"));
    assert_eq!(spec.frames[2].line, Some(18));
    assert_eq!(in_app(&spec), [true, false, true, false]);
}

#[test]
fn reads_a_java_exception_with_a_cause() {
    let spec = parse(
        "Exception in thread \"main\" java.lang.IllegalStateException: fence not closed\n\tat com.example.render.Fence.parse(Fence.java:42)\n\tat com.example.render.Segments.build(Segments.java:18)\n\tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)\nCaused by: java.io.IOException: stream closed\n\tat com.example.io.Reader.read(Reader.java:7)\n\t... 3 more",
    );
    assert_eq!(spec.language.as_deref(), Some("java"));
    assert_eq!(
        spec.error.as_deref(),
        Some("java.lang.IllegalStateException: fence not closed")
    );
    assert_eq!(
        functions(&spec),
        [
            Some("com.example.render.Fence.parse"),
            Some("com.example.render.Segments.build"),
            Some("java.util.ArrayList.forEach"),
            Some("com.example.io.Reader.read")
        ]
    );
    assert_eq!(spec.frames[0].file.as_deref(), Some("Fence.java"));
    assert_eq!(spec.frames[0].line, Some(42));
    assert_eq!(in_app(&spec), [true, true, false, true]);
    assert_eq!(
        spec.frames[3].cause.as_deref(),
        Some("Caused by: java.io.IOException: stream closed")
    );
}

#[test]
fn reads_swift_crashes() {
    let classic = parse(
        "Fatal error: Index out of range\nStack dump:\n0  libswiftCore.dylib  0x000000019a1b2c3d $ss18_fatalErrorMessage + 120\n1  Vesper              0x0000000100a1b2c3 VesperCore.ChatFence.parse(_:) + 12\n   at /Users/me/Vesper/Sources/VesperCore/ChatFence.swift:42\n2  Vesper              0x0000000100a1b400 Vesper.main() + 40",
    );
    assert_eq!(classic.language.as_deref(), Some("swift"));
    assert_eq!(
        classic.error.as_deref(),
        Some("Fatal error: Index out of range")
    );
    assert_eq!(
        functions(&classic),
        [
            Some("$ss18_fatalErrorMessage"),
            Some("VesperCore.ChatFence.parse(_:)"),
            Some("Vesper.main()")
        ]
    );
    assert_eq!(
        classic.frames[1].file.as_deref(),
        Some("/Users/me/Vesper/Sources/VesperCore/ChatFence.swift")
    );
    assert_eq!(classic.frames[1].line, Some(42));
    assert_eq!(in_app(&classic), [false, true, true]);

    let modern = parse(
        "*** Program crashed: Bad pointer dereference ***\n0 0x0000000100a1b2c3 fatalError(_:file:line:) + 140 in libswiftCore.dylib\n1 [ra] 0x0000000100a1b400 closure #1 in Foo.bar() + 12 in Vesper at /Users/me/Foo.swift:42:5",
    );
    assert_eq!(
        functions(&modern),
        [
            Some("fatalError(_:file:line:)"),
            Some("closure #1 in Foo.bar()")
        ]
    );
    assert_eq!(
        modern.frames[1].file.as_deref(),
        Some("/Users/me/Foo.swift")
    );
    assert_eq!(modern.frames[1].column, Some(5));
    assert_eq!(in_app(&modern), [false, true]);
    assert_eq!(
        modern.error.as_deref(),
        Some("*** Program crashed: Bad pointer dereference ***")
    );
}

#[test]
fn errors() {
    assert_eq!(
        parse_rb_stacktrace(r#"{"error":"boom","frames":[{"line":3}]}"#.into())
            .unwrap_err()
            .to_string(),
        "A stacktrace block needs frames, each with a function or file."
    );
    assert!(parse_rb_stacktrace("something went wrong, no frames here".into()).is_err());
}
