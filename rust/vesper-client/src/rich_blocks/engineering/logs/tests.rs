//! Ported from `ChatRichBlocksEngineeringTests.swift` (logs), including the cases that called
//! Swift's `ChatLogsSpec.Level.from` and `ChatLogsSpec.parseLine`.

use super::line::parse_line;
use super::*;
use RbLogLevel::*;

fn parse(source: &str) -> RbLogs {
    parse_rb_logs(source.into()).unwrap()
}

#[test]
fn parses_the_playbook_example() {
    let spec = parse(
        r#"{"title":"api, last minute","lines":[{"time":"12:00:01.120","level":"info","source":"api","message":"listening on :8000"},{"time":"12:00:04.981","level":"warn","source":"runner","message":"turn 41 slow: 12.4s"},{"time":"12:00:05.002","level":"error","source":"api","message":"pq: connection refused"}]}"#,
    );
    assert_eq!(spec.title.as_deref(), Some("api, last minute"));
    let levels: Vec<_> = spec.lines.iter().map(|l| l.level).collect();
    assert_eq!(levels, [Some(Info), Some(Warn), Some(Error)]);
    assert_eq!(spec.lines[1].source.as_deref(), Some("runner"));
    assert_eq!(spec.lines[2].time.as_deref(), Some("12:00:05.002"));
    assert_eq!(spec.lines[2].message, "pq: connection refused");
}

#[test]
fn reads_raw_lines_of_every_shape() {
    let source = "2026-12-01T12:00:01.120Z INFO  [api] listening on :8000\n12:00:04.981 WARN runner: turn 41 slow\n[ERROR] pq: connection refused\n    at db.connect (db.go:10)\n    at main\nlevel=debug msg=\"cache miss\" key=abc\n{\"level\":\"error\",\"msg\":\"boom\",\"ts\":\"12:00:06\",\"logger\":\"api\",\"err\":\"EOF\"}\n{\"level\":50,\"msg\":\"pino says hi\"}\njust a plain line\nconnection error occurred\n2026/12/01 12:00:07 Warning: disk nearly full";
    let spec = parse(source);
    assert_eq!(spec.lines.len(), 9);
    let l = &spec.lines;

    assert_eq!(l[0].time.as_deref(), Some("2026-12-01T12:00:01.120Z"));
    assert_eq!(l[0].level, Some(Info));
    assert_eq!(l[0].source.as_deref(), Some("api"));
    assert_eq!(l[0].message, "listening on :8000");

    assert_eq!(l[1].time.as_deref(), Some("12:00:04.981"));
    assert_eq!(l[1].level, Some(Warn));
    assert_eq!(l[1].message, "runner: turn 41 slow");

    assert_eq!(l[2].level, Some(Error));
    // Indented continuation lines attach to the line before.
    assert_eq!(
        l[2].message,
        "pq: connection refused\n    at db.connect (db.go:10)\n    at main"
    );

    assert_eq!(l[3].level, Some(Debug));
    assert_eq!(l[3].message, "cache miss key=abc");

    assert_eq!(l[4].level, Some(Error));
    assert_eq!(l[4].time.as_deref(), Some("12:00:06"));
    assert_eq!(l[4].source.as_deref(), Some("api"));
    assert_eq!(l[4].message, "boom err=EOF");

    assert_eq!(l[5].level, Some(Error));
    assert_eq!(l[5].message, "pino says hi");

    assert_eq!(l[6].level, None);
    assert_eq!(l[6].message, "just a plain line");

    // A level word mid-sentence stays in the message.
    assert_eq!(l[7].level, Some(Error));
    assert_eq!(l[7].message, "connection error occurred");

    assert_eq!(l[8].time.as_deref(), Some("2026/12/01 12:00:07"));
    assert_eq!(l[8].level, Some(Warn));
    assert_eq!(l[8].message, "disk nearly full");
}

#[test]
fn level_words() {
    for (word, level) in [
        ("ERR", Error),
        ("Warning", Warn),
        ("CRITICAL", Fatal),
        ("panic", Fatal),
        ("TRACE", Trace),
        ("dbg", Debug),
        ("Info", Info),
    ] {
        assert_eq!(RbLogLevel::from_word(word), Some(level), "{word}");
    }
    assert_eq!(RbLogLevel::from_word("errors"), None);
    let fatal = parse_line("[2026-12-01 10:00:00] [FATAL] out of memory");
    assert_eq!(fatal.level, Some(Fatal));
    assert_eq!(fatal.time.as_deref(), Some("2026-12-01 10:00:00"));
    assert_eq!(fatal.message, "out of memory");
    assert_eq!(RbLogLevel::from_number(10.0), Trace);
    assert_eq!(RbLogLevel::from_number(30.0), Info);
    assert_eq!(RbLogLevel::from_number(60.0), Fatal);
}

#[test]
fn reads_python_default_and_tab_separated_levels() {
    let python = parse_line("WARNING:root:disk almost full");
    assert_eq!(python.level, Some(Warn));
    assert_eq!(python.message, "root:disk almost full");

    let zap =
        parse_line("2026-12-01T12:00:01.120Z\tERROR\tapi/server.go:42\tpq: connection refused");
    assert_eq!(zap.time.as_deref(), Some("2026-12-01T12:00:01.120Z"));
    assert_eq!(zap.level, Some(Error));
    assert_eq!(zap.message, "api/server.go:42\tpq: connection refused");

    assert_eq!(parse_line("ERROR: x").message, "x");
}

#[test]
fn a_timestamp_must_end_at_whitespace() {
    let line = parse_line("12:00:01x hello");
    assert_eq!(line.time, None);
    assert_eq!(line.message, "12:00:01x hello");
    // A bare level keeps the whole text as its message.
    let bare = parse_line("ERROR");
    assert_eq!(bare.level, Some(Error));
    assert_eq!(bare.message, "ERROR");
}

#[test]
fn json_lines_keep_extra_fields_and_numeric_times() {
    let line = parse_line(
        r#"{"t":1733054400.5,"severity":"WARN","path":"/a b","n":1.5,"ok":true,"tags":["x"]}"#,
    );
    assert_eq!(line.time.as_deref(), Some("1733054400.5"));
    assert_eq!(line.level, Some(Warn));
    assert_eq!(line.message, r#"n=1.5 ok=true path="/a b" tags=["x"]"#);
    // Nothing but known fields: the line itself is the message.
    let empty = parse_line(r#"{"level":"info"}"#);
    assert_eq!(empty.message, r#"{"level":"info"}"#);
}

#[test]
fn treats_json_log_lines_as_raw_text() {
    let many = parse("{\"level\":\"info\",\"msg\":\"a\"}\n{\"level\":\"warn\",\"msg\":\"b\"}");
    let messages: Vec<_> = many.lines.iter().map(|l| l.message.as_str()).collect();
    assert_eq!(messages, ["a", "b"]);
    let one = parse(r#"{"severity":"ERROR","message":"only one"}"#);
    let levels: Vec<_> = one.lines.iter().map(|l| l.level).collect();
    assert_eq!(levels, [Some(Error)]);
}

#[test]
fn errors() {
    let err = |s: &str| parse_rb_logs(s.into()).unwrap_err().to_string();
    assert_eq!(
        err(r#"{"lines":[{"level":"info"}]}"#),
        "A logs block needs lines, each with a message."
    );
    assert_eq!(err("   \n  "), "A logs block needs at least one line.");
}
