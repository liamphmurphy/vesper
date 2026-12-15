use super::*;

#[test]
fn links_require_an_explicit_web_origin() {
    for url in [
        "https://example.org/a%20b?q=1",
        "http://[::1]:8080/path",
        "HTTPS://example.org",
    ] {
        assert!(safe_link(url), "{url}");
    }
    for url in [
        "javascript:alert(1)",
        "file:///tmp/a",
        "data:image/svg+xml,xx",
        "//example.org",
        "https:///foo",
        "https://",
        "https://a:b@example.org",
        "https://a\\b",
        "https://example.org\n",
        "https://a:99999",
        "https://a/\u{202e}txt",
    ] {
        assert!(!safe_link(url), "{url}");
    }
}

#[test]
fn code_group_cannot_break_out_of_nested_code() {
    let sample = "a\n```\n![x](file:///tmp/a)\n````";
    let text = controls::fenced(sample, Some("rust\nlink"));
    assert_eq!(text, format!("`````\n{sample}\n`````"));
    assert_eq!(controls::fenced("π", Some("c++")), "```c++\nπ\n```");
}

#[test]
fn partial_fences_are_only_stabilized_while_streaming() {
    let partial = "Text\n\n```chart\n{\"type\":\"bar\"";
    let (text, pending) = prepare(partial, true);
    assert_eq!(text, "Text");
    assert_eq!(pending.unwrap().kind, "chart");
    assert_eq!(prepare(partial, false), (partial.to_string(), None));
    assert_eq!(
        prepare("```rust\nlet x = 1;", true).0,
        "```rust\nlet x = 1;\n```"
    );
    assert!(
        !prepare("Text\n```followups\n- hidden", true)
            .0
            .contains("hidden")
    );
}
