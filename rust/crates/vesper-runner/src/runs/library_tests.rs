//! Tests of `library.go` (the Go suite has none of its own).

use super::*;

const OK_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><rect/></svg>"#;

#[test]
fn titles_fall_back_and_clip() {
    assert_eq!(library_image_title("  "), "Generated image");
    assert_eq!(library_diagram_title(""), "Diagram");
    assert_eq!(library_image_title("  Fox chat "), "Fox chat");
    let long = "é".repeat(MAX_LIBRARY_TITLE_RUNES + 5);
    assert_eq!(
        library_diagram_title(&long).chars().count(),
        MAX_LIBRARY_TITLE_RUNES
    );
}

#[test]
fn checks_a_diagram_source() {
    assert_eq!(
        check_library_diagram(&format!("  {OK_SVG}\n")).unwrap(),
        OK_SVG.as_bytes()
    );
    for (name, src) in [
        ("empty", "   "),
        ("not xml", "hello"),
        ("not svg", r#"<html xmlns="http://www.w3.org/2000/svg"/>"#),
        ("no namespace", r#"<svg viewBox="0 0 1 1"/>"#),
        (
            "wrong namespace",
            r#"<svg xmlns="http://example.com/svg" viewBox="0 0 1 1"/>"#,
        ),
        (
            "prefixed namespace only",
            r#"<svg xmlns:s="http://www.w3.org/2000/svg"/>"#,
        ),
        (
            "broken first element",
            r#"<svg xmlns="http://www.w3.org/2000/svg"#,
        ),
        (
            "unknown entity",
            r#"&bogus;<svg xmlns="http://www.w3.org/2000/svg"/>"#,
        ),
    ] {
        assert!(
            matches!(check_library_diagram(src), Err(AppError::Invalid { .. })),
            "{name}"
        );
    }
    let big = format!("{OK_SVG}{}", " ".repeat(MAX_LIBRARY_DIAGRAM_BYTES));
    let too_big = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\">{}</svg>",
        "x".repeat(MAX_LIBRARY_DIAGRAM_BYTES)
    );
    assert!(
        check_library_diagram(&big).is_ok(),
        "trailing space is trimmed"
    );
    assert!(check_library_diagram(&too_big).is_err());
}

#[test]
fn only_the_root_is_checked() {
    // Whatever follows the root isn't read, as in Go.
    assert!(is_svg_document(
        br#"<?xml version="1.0"?><!-- c --><svg xmlns="http://www.w3.org/2000/svg"><oops></svg>"#
    ));
    // An entity before the root that Go's decoder knows is fine.
    assert!(is_svg_document(
        br#"&amp;<svg xmlns="http://www.w3.org/2000/svg"/>"#
    ));
    assert!(!is_svg_document(&[0xff, 0xfe]));
}

#[test]
fn diagram_keys_are_content_addressed() {
    let ws = Uuid::nil();
    let a = library_diagram_key(ws, ws, b"one");
    assert_eq!(a, library_diagram_key(ws, ws, b"one"));
    assert_ne!(a, library_diagram_key(ws, ws, b"two"));
    assert!(a.starts_with(&format!("library-diagrams/{ws}/{ws}/")));
    assert_eq!(a.len(), "library-diagrams///".len() + 36 * 2 + 64);
}
