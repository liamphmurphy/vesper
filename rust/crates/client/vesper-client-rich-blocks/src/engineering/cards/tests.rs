use super::*;
use crate::engineering::{
    parse_rb_changeset, parse_rb_code_tour, parse_rb_cron, parse_rb_flame, parse_rb_logs,
    parse_rb_run, parse_rb_stacktrace,
};

#[test]
fn run_summaries_outcomes_and_fallback() {
    let spec = parse_rb_run(
        r#"{"title":"Repro","runs":[{"label":"Before","command":"go test ./...","exitCode":1,"durationMs":2410,"summary":{"passed":14,"failed":1},"failures":[{"name":"TestX","message":"want 1\ngot 2","location":"x_test.go:12"}],"output":"FAIL"},{"command":"go test ./...","summary":{"passed":3}}]}"#
            .into(),
    )
    .unwrap();
    let first = &spec.runs[0];
    assert_eq!(first.outcome(), Some(RbRunOutcome::Failed));
    assert_eq!(first.outcome_label().as_deref(), Some("exit 1"));
    assert_eq!(first.output_line_count(), 1);
    assert_eq!(first.summary.unwrap().text(), "14 passed · 1 failed");
    assert_eq!(spec.runs[1].outcome_label().as_deref(), Some("passed"));
    assert_eq!(RbRunSummary::default().text(), "No tests");
    assert_eq!(
        spec.markdown_fallback(),
        "**Repro**\n\n**Before** · exit 1 · 2.41 s\n\n```sh\n$ go test ./...\n```\n\n14 passed · 1 failed\n\n- **TestX**: want 1 got 2 (`x_test.go:12`)\n\n```text\nFAIL\n```\n\npassed\n\n```sh\n$ go test ./...\n```\n\n3 passed"
    );
}

#[test]
fn durations_read_at_every_scale() {
    assert_eq!(rb_format_duration(850.4), "850 ms");
    assert_eq!(rb_format_duration(2410.0), "2.41 s");
    assert_eq!(rb_format_duration(72_000.0), "1 m 12 s");
    assert_eq!(rb_format_duration(3_840_000.0), "1 h 4 m");
    assert_eq!(rb_format_duration(-5.0), "0 ms");
    assert_eq!(rb_format_duration(f64::NAN), "0 ms");
}

#[test]
fn changeset_totals_paths_and_fallback() {
    let spec = parse_rb_changeset(
        r#"{"files":[{"path":"src/a/b.rs","status":"modified","additions":10,"deletions":2},{"path":"new.md","from":"old.md","status":"renamed"},{"path":"img.png","status":"added","binary":true,"note":"logo"}]}"#
            .into(),
    )
    .unwrap();
    let file = &spec.files[0];
    assert_eq!(file.directory(), "src/a/");
    assert_eq!(file.file_name(), "b.rs");
    assert_eq!(spec.files[1].directory(), "");
    assert_eq!(spec.files[1].status.wire_name(), "renamed");
    assert_eq!(spec.max_changed_lines(), 12);
    assert_eq!(spec.summary_text(), "3 files · +10 −2");
    assert_eq!(
        spec.markdown_fallback(),
        "3 files · +10 −2\n\n- `M` `src/a/b.rs` (+10 −2)\n- `R` `old.md` → `new.md`\n- `A` `img.png` (binary): logo"
    );
}

#[test]
fn stacktrace_folds_library_runs_and_falls_back() {
    let spec = parse_rb_stacktrace(
        r#"{"error":"Boom","frames":[{"function":"main","file":"app/main.go","line":3,"inApp":true},{"function":"lib1","file":"/lib/a.go","inApp":false},{"function":"lib2","inApp":false},{"file":"/lib/c.go","line":9,"column":2,"inApp":false},{"function":"app2","inApp":true}]}"#
            .into(),
    )
    .unwrap();
    assert_eq!(spec.highlighted_frame_index(), Some(0));
    assert_eq!(
        spec.rows(false, vec![]),
        [
            RbStackRow::Frame { index: 0 },
            RbStackRow::Folded { start: 1, count: 3 },
            RbStackRow::Frame { index: 4 },
        ]
    );
    assert_eq!(spec.rows(false, vec![1]).len(), 5);
    assert_eq!(spec.rows(true, vec![]).len(), 5);
    assert_eq!(spec.frames[3].display_name(), "c.go");
    assert_eq!(
        spec.plain_text(),
        "Boom\n    at main (app/main.go:3)\n    at lib1 (/lib/a.go)\n    at lib2\n    at c.go (/lib/c.go:9:2)\n    at app2"
    );
    assert_eq!(
        spec.markdown_fallback(),
        "```text\nBoom\n```\n\n1. `main` · `app/main.go:3` ← first frame in your code\n2. `lib1` · `/lib/a.go` (library)\n3. `lib2` (library)\n4. `c.go` · `/lib/c.go:9` (library)\n5. `app2`"
    );
    assert_eq!(last_path_component("/a/b/"), "b");
    assert_eq!(last_path_component("/"), "/");
}

#[test]
fn flame_layout_and_fallback() {
    let spec = parse_rb_flame(
        r#"{"title":"CPU","unit":"ms","root":{"name":"handler","value":120,"children":[{"name":"parse","value":70,"children":[{"name":"decode","value":40}]},{"name":"render","value":35}]}}"#
            .into(),
    )
    .unwrap();
    assert_eq!(spec.max_depth(), 2);
    assert_eq!(spec.zoom_target(99).id, 0);
    let zoomed = spec.placements(1, 0.0);
    assert_eq!(
        zoomed[0],
        RbFlamePlacement {
            id: 0,
            depth: 0,
            x: 0.0,
            width: 1.0
        }
    );
    assert_eq!(zoomed.len(), 3);
    assert_eq!(
        spec.breadcrumb(2)
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["handler", "parse", "decode"]
    );
    assert_eq!(
        spec.top_self_time(5)
            .iter()
            .map(|t| (t.name.as_str(), t.value))
            .collect::<Vec<_>>(),
        [
            ("decode", 40.0),
            ("render", 35.0),
            ("parse", 30.0),
            ("handler", 15.0)
        ]
    );
    assert_eq!(spec.percent_text(40.0), "33%");
    assert_eq!(spec.percent_text(6.0), "5.0%");
    assert_eq!(spec.format_value(1250.0), "1,250 ms");
    assert_eq!(
        rb_flame_color_index("main".into(), 8),
        rb_flame_color_index("main".into(), 8)
    );
    assert_eq!(rb_flame_color_index("x".into(), 0), 0);
    assert_eq!(
        spec.markdown_fallback(),
        "**CPU**\n\n- `handler`: 120 ms (100%)\n  - `parse`: 70 ms (58%)\n    - `decode`: 40 ms (33%)\n  - `render`: 35 ms (29%)\n\nTop self time: `decode` 40 ms, `render` 35 ms, `parse` 30 ms, `handler` 15 ms"
    );
}

#[test]
fn logs_count_levels_and_fall_back() {
    let spec = parse_rb_logs(
        "2026-01-01T00:00:00Z ERROR [db] connection lost\n2026-01-01T00:00:01Z INFO started\nplain line"
            .into(),
    )
    .unwrap();
    let counts: Vec<(String, i64)> = spec
        .level_counts()
        .into_iter()
        .map(|c| (c.label, c.count))
        .collect();
    assert_eq!(
        counts,
        [
            ("ERROR".to_string(), 1),
            ("INFO".to_string(), 1),
            ("OTHER".to_string(), 1)
        ]
    );
    assert_eq!(spec.lines[2].filter_key(), "other");
    assert!(
        spec.markdown_fallback()
            .starts_with("1 error · 1 info · 1 other\n\n```text\n")
    );
    assert_eq!(spec.plain_text(vec![2, 99]), "plain line");
}

#[test]
fn code_tour_numbers_lines_and_captions_steps() {
    let spec = parse_rb_code_tour(
        r#"{"file":"main.go","language":"go","code":"a\nb\nc","startLine":9,"steps":[{"lines":[9,10],"note":"Setup"},{"line":11,"note":"Done"}]}"#
            .into(),
    )
    .unwrap();
    assert_eq!(spec.end_line(), 11);
    assert_eq!(spec.step_caption(0), "Step 1 of 2 · lines 9–10");
    assert_eq!(spec.step_caption(5), "");
    assert_eq!(
        spec.markdown_fallback(),
        "`main.go` · go\n\n```text\n   9  a\n  10  b\n  11  c\n```\n\n1. **Lines 9–10**: Setup\n2. **Line 11**: Done"
    );
}

#[test]
fn cron_headings_relative_times_and_fallback() {
    let spec = parse_rb_cron(
        r#"{"title":"Jobs","timezone":"UTC","entries":[{"schedule":"0 3 * * *","label":"Backup","command":"backup.sh"},{"schedule":"nope"}]}"#
            .into(),
    )
    .unwrap();
    assert_eq!(spec.entries[0].heading(), "Backup");
    assert_eq!(spec.entries[1].heading(), "nope");
    let fallback = spec.markdown_fallback();
    assert!(fallback.starts_with(
        "**Jobs**\n\nTimes in UTC.\n\n- **Backup**: `0 3 * * *`: At 03:00 every day\n  `backup.sh`\n- `nope` ("
    ));
    assert_eq!(rb_cron_relative_text(30.0), "in under a minute");
    assert_eq!(rb_cron_relative_text(61.0), "in 2 min");
    assert_eq!(rb_cron_relative_text(3.0 * 3600.0), "in 3 h");
    assert_eq!(rb_cron_relative_text(2.0 * 86_400.0), "in 2 d");
    assert_eq!(rb_cron_relative_text(90.0 * 86_400.0), "in 3 mo");
}
