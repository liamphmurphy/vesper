//! Tests of `visuals.go` (Go `visuals_test.go`).

use super::*;

const GOOD_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><title>Box</title><defs><marker id="m"><path d="M0 0" fill="var(--viz-line)"/></marker></defs><rect fill="var(--viz-1-soft)" stroke="var(--viz-1)"/><path stroke="var(--viz-line)" fill="none" marker-end="url(#m)"/><use href="#m"/></svg>"##;

fn expect(name: &str, got: Result<(), String>, want: &str) {
    if want.is_empty() {
        assert!(got.is_ok(), "{name}: {got:?}");
    } else {
        match got {
            Err(e) => assert!(e.contains(want), "{name}: got {e:?}, want {want:?}"),
            Ok(()) => panic!("{name}: accepted, want {want:?}"),
        }
    }
}

#[test]
fn check_lesson_diagram_cases() {
    let stepped = r#"<svg viewBox="0 0 9 9"><g data-step="1"/><g data-step="2-3"/></svg>"#;
    let too_big = format!(
        r#"<svg viewBox="0 0 1 1">{}</svg>"#,
        " ".repeat(VISUAL_MAX_SOURCE)
    );
    let cases: Vec<(&str, &str, usize, &str)> = vec![
        ("good", GOOD_SVG, 0, ""),
        ("stepped", stepped, 3, ""),
        (
            "malformed",
            r#"<svg viewBox="0 0 1 1"><rect></svg>"#,
            0,
            "well-formed",
        ),
        (
            "unclosed",
            r#"<svg viewBox="0 0 1 1"><g>"#,
            0,
            "well-formed",
        ),
        ("empty", "", 0, "root element"),
        ("not svg", r#"<div viewBox="0"/>"#, 0, "root element"),
        (
            "two roots",
            r#"<svg viewBox="0 0 1 1"/><svg viewBox="0 0 1 1"/>"#,
            0,
            "root element",
        ),
        (
            "text outside",
            r#"hi<svg viewBox="0 0 1 1"/>"#,
            0,
            "text outside",
        ),
        ("no viewBox", "<svg/>", 0, "viewBox"),
        (
            "script",
            r#"<svg viewBox="0 0 1 1"><script/></svg>"#,
            0,
            "isn't allowed",
        ),
        (
            "foreignObject",
            r#"<svg viewBox="0 0 1 1"><foreignObject/></svg>"#,
            0,
            "isn't allowed",
        ),
        (
            "handler",
            r#"<svg viewBox="0 0 1 1" onload="x()"/>"#,
            0,
            "event handlers",
        ),
        (
            "style element",
            r#"<svg viewBox="0 0 1 1"><style>rect{}</style></svg>"#,
            0,
            "<style>",
        ),
        (
            "external href",
            r#"<svg viewBox="0 0 1 1"><use href="http://x/y#z"/></svg>"#,
            0,
            "inside itself",
        ),
        (
            "external xlink",
            r#"<svg xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 1 1"><use xlink:href="http://x/y"/></svg>"#,
            0,
            "inside itself",
        ),
        (
            "external url",
            r#"<svg viewBox="0 0 1 1"><rect fill="url(http://x/y)"/></svg>"#,
            0,
            "inside itself",
        ),
        (
            "hex fill",
            r##"<svg viewBox="0 0 1 1"><rect fill="#fff"/></svg>"##,
            0,
            "palette color",
        ),
        (
            "named fill",
            r#"<svg viewBox="0 0 1 1"><rect stroke="red"/></svg>"#,
            0,
            "palette color",
        ),
        (
            "hex style",
            r##"<svg viewBox="0 0 1 1"><rect style="fill:#fff"/></svg>"##,
            0,
            "fixed color",
        ),
        (
            "unknown token",
            r#"<svg viewBox="0 0 1 1"><rect fill="var(--viz-9)"/></svg>"#,
            0,
            "no palette color",
        ),
        ("too big", &too_big, 0, "over"),
        ("step without steps", stepped, 0, "steps list"),
        ("steps without marks", GOOD_SVG, 2, "data-step on"),
        (
            "step out of range",
            r#"<svg viewBox="0 0 1 1"><g data-step="4"/></svg>"#,
            3,
            "outside",
        ),
        (
            "range out of range",
            r#"<svg viewBox="0 0 1 1"><g data-step="2-9"/></svg>"#,
            3,
            "outside",
        ),
        (
            "backward range",
            r#"<svg viewBox="0 0 1 1"><g data-step="3-2"/></svg>"#,
            3,
            "outside",
        ),
        (
            "step format",
            r#"<svg viewBox="0 0 1 1"><g data-step="one"/></svg>"#,
            3,
            "write a step",
        ),
        (
            "step too big for an int",
            r#"<svg viewBox="0 0 1 1"><g data-step="99999999999999999999999"/></svg>"#,
            3,
            "outside",
        ),
    ];
    for (name, src, steps, want) in cases {
        expect(name, check_lesson_diagram(src, steps), want);
    }
}

#[test]
fn check_lesson_chart_cases() {
    let cases = [
        (
            "bar",
            r#"{"type":"bar","title":"T","categories":["a","b"],"y":{"unit":"%"},"series":[{"name":"s","values":[1,null]}]}"#,
            "",
        ),
        (
            "scatter",
            r#"{"type":"scatter","series":[{"name":"s","points":[[1,2]]}]}"#,
            "",
        ),
        (
            "keys match case-insensitively",
            r#"{"Type":"bar","CATEGORIES":["a"],"series":[{"values":[1]}]}"#,
            "",
        ),
        (
            "trailing data is ignored",
            r#"{"type":"scatter","series":[{"name":"s","points":[[1,2]]}]} x"#,
            "",
        ),
        ("not json", "{", "valid spec"),
        ("empty", "", "valid spec"),
        (
            "unknown key",
            r#"{"type":"bar","colour":"red"}"#,
            "valid spec",
        ),
        (
            "unknown nested key",
            r#"{"type":"bar","y":{"colour":"red"}}"#,
            "valid spec",
        ),
        ("wrong shape", r#"[1]"#, "valid spec"),
        ("bad type", r#"{"type":"pie"}"#, "type must be"),
        ("null spec", "null", "type must be"),
        (
            "no cats",
            r#"{"type":"line","series":[{"name":"s","values":[]}]}"#,
            "categories",
        ),
        (
            "no series",
            r#"{"type":"bar","categories":["a"],"series":[]}"#,
            "series",
        ),
        (
            "short",
            r#"{"type":"bar","categories":["a","b"],"series":[{"name":"s","values":[1]}]}"#,
            "one value per category",
        ),
        (
            "all null",
            r#"{"type":"bar","categories":["a"],"series":[{"name":"s","values":[null]}]}"#,
            "one value per category",
        ),
        (
            "unnamed",
            r#"{"type":"bar","categories":["a"],"series":[{"values":[1]},{"name":"b","values":[1]}]}"#,
            "needs a name",
        ),
        (
            "no points",
            r#"{"type":"scatter","series":[{"name":"s","points":[]}]}"#,
            "points",
        ),
        (
            "bad point",
            r#"{"type":"scatter","series":[{"name":"s","points":[["a",2]]}]}"#,
            "valid spec",
        ),
        (
            "too scatter",
            r#"{"type":"scatter","series":[{"name":"a","points":[[1,1]]},{"name":"b","points":[[1,1]]},{"name":"c","points":[[1,1]]},{"name":"d","points":[[1,1]]}]}"#,
            "1 to 3",
        ),
    ];
    for (name, src, want) in cases {
        expect(name, check_lesson_chart(src), want);
    }
}

#[test]
fn checker_trait_delegates() {
    let c: &dyn LessonVisualChecker = &LessonVisuals;
    assert!(c.check_diagram(GOOD_SVG, 0).is_ok());
    assert!(c.check_chart("{").is_err());
}
