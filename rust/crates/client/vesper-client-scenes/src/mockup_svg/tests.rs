use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use super::MsError;
use super::document::{MsDocumentParseResult, parse_document};
use super::editing::{MsEditOp, MsShapeKind, apply_edit, format_number};
use super::normalizer::{CssCascade, normalize_svg};
use super::profile::{conforms_source, violations_source};
use super::simplifier::simplify_svg;
use super::tree::{Tree, ms_parse_tree, ms_serialize_tree};
use super::values::{
    MsColor, MsLength, MsPaint, MsPaintFallback, MsRect, MsRgba, is_valid_path_data,
    parse_aspect_ratio, parse_color, parse_dash_array, parse_font_weight, parse_fragment,
    parse_image_data, parse_length, parse_paint, parse_points, parse_reference, parse_transform,
    parse_view_box,
};

fn corpus_dir(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../testdata/mockup-svg")
        .join(sub)
}

fn corpus_files(sub: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(corpus_dir(sub))
        .expect("corpus dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("svg"))
        .collect();
    files.sort();
    files
}

// MARK: Tree tests

#[test]
fn tree_round_trip_keeps_order_comments_and_whitespace() {
    let src = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!-- header -->\n\
<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\" width=\"10\">\n\
  <rect y=\"1\" x=\"2\" fill=\"#fff\"/>\n\
  <text x=\"1\" y=\"2\">a &amp; b &lt;c&gt; &#x41;</text>\n\
</svg>\n";
    let tree = Tree::parse(src).unwrap();
    assert_eq!(tree.serialized(), src.replace("&#x41;", "A"));
    let rect = tree.node("1").unwrap();
    assert_eq!(rect.name, "rect");
    let attr_names: Vec<&str> = rect.attributes.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(attr_names, vec!["y", "x", "fill"]);
    assert_eq!(tree.node("3").unwrap().text_content(), "a & b <c> A");

    // Arena round-trip
    let ms = ms_parse_tree(src.to_string()).unwrap();
    assert_eq!(ms_serialize_tree(ms), src.replace("&#x41;", "A"));
}

#[test]
fn tree_rejects_malformed_and_reports_line() {
    let bad = [
        "<svg><rect></svg>",
        "<svg a=1/>",
        "<svg a=\"1\" a=\"2\"/>",
        "<!DOCTYPE svg><svg/>",
        "<svg>&nope;</svg>",
        "<svg/><svg/>",
        "text<svg/>",
        "<svg><?php ?></svg>",
        "",
    ];
    for src in bad {
        assert!(Tree::parse(src).is_err(), "expected error for {src}");
    }
    let err = Tree::parse("<svg>\n<g>\n</svg>").unwrap_err();
    assert_eq!(
        err,
        MsError::Parse {
            message: "</svg> doesn't close <g>".to_string(),
            line: 3
        }
    );
}

// MARK: Values tests

#[test]
fn values_parse_core_grammars() {
    assert_eq!(
        parse_length("12px", false),
        Some(MsLength::Number { value: 12.0 })
    );
    assert_eq!(
        parse_length("50%", true),
        Some(MsLength::Percent { value: 50.0 })
    );
    assert_eq!(parse_length("50%", false), None);
    assert_eq!(
        parse_view_box("0, 0 100 200"),
        Some(MsRect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 200.0
        })
    );
    assert_eq!(parse_points("0,0 10,20").unwrap().len(), 2);
    assert_eq!(parse_points("0,0 10"), None);
    assert_eq!(parse_dash_array("none"), Some(vec![]));
    assert_eq!(parse_dash_array("4, 2px"), Some(vec![4.0, 2.0]));
    assert_eq!(parse_font_weight("bold"), Some("bold".to_string()));
    assert_eq!(parse_font_weight("700"), Some("700".to_string()));
    assert_eq!(parse_font_weight("750"), None);
    assert!(parse_aspect_ratio("xMidYMid slice").unwrap().slice);
    assert_eq!(parse_aspect_ratio("none").unwrap().align_x, None);
    assert_eq!(parse_color("currentColor"), Some(MsColor::CurrentColor));
    assert_eq!(
        parse_color("#0f0"),
        Some(MsColor::Rgba {
            rgba: MsRgba {
                r: 0.0,
                g: 1.0,
                b: 0.0,
                a: 1.0
            }
        })
    );
    assert_eq!(
        parse_color("rgb(255, 0, 0, 0.5)"),
        Some(MsColor::Rgba {
            rgba: MsRgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 0.5
            }
        })
    );
    assert!(parse_color("hsl(120 100% 50% / 50%)").is_some());
    assert_eq!(
        parse_paint("url(#g) none"),
        Some(MsPaint::Url {
            id: "g".to_string(),
            fallback: Some(MsPaintFallback::None)
        })
    );
    assert_eq!(parse_reference("url('#clip')"), Some("clip".to_string()));
    assert_eq!(parse_fragment("#card"), Some("card".to_string()));
    assert!(parse_transform("translate(10 20) rotate(45 5 5) scale(2)").is_some());
    assert_eq!(
        parse_image_data("data:image/png;base64,SGVsbG8="),
        Some(b"Hello".to_vec())
    );
    for ok in [
        "",
        "M0 0",
        "M0,0L10,10z",
        "m10-20l.5.5",
        "M0 0 A10 10 0 1 0 20 20",
        "M0 0a5 5 0 1120 0",
        "M1e2 1E-2 L 3 4 5 6",
    ] {
        assert!(is_valid_path_data(ok), "should be valid: {ok}");
    }
    for bad in [
        "L0 0",
        "M0",
        "M0 0 X1 1",
        "M0 0 A10 10 0 2 0 1 1",
        "M0 0 C1 1 2 2",
    ] {
        assert!(!is_valid_path_data(bad), "should be invalid: {bad}");
    }
}

// MARK: Profile corpus tests

#[test]
fn profile_valid_corpus_conforms() {
    let files = corpus_files("valid");
    assert!(files.len() > 5);
    for f in files {
        let src = fs::read_to_string(&f).unwrap();
        let v = violations_source(&src);
        assert!(v.is_empty(), "{}: {:?}", f.display(), v);
    }
}

#[test]
fn profile_invalid_corpus_is_rejected() {
    let files = corpus_files("invalid");
    assert!(files.len() > 20);
    for f in files {
        let src = fs::read_to_string(&f).unwrap();
        let v = violations_source(&src);
        assert!(!v.is_empty(), "{} should be rejected", f.display());
    }
}

// MARK: Normalizer corpus & unit tests

#[test]
fn normalizer_corpus_matches() {
    let inputs: Vec<PathBuf> = corpus_files("normalize")
        .into_iter()
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .ends_with(".in.svg")
        })
        .collect();
    assert!(inputs.len() > 10);
    for f in inputs {
        let name = f.file_name().unwrap().to_str().unwrap();
        let want_path = f.with_file_name(name.replace(".in.svg", ".out.svg"));
        let want = fs::read_to_string(&want_path).unwrap();
        let got = normalize_svg(&fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(
            Tree::parse(&got).unwrap().serialized(),
            Tree::parse(&want).unwrap().serialized(),
            "{name}"
        );
        if Tree::parse(&want).unwrap().serialized() == want {
            assert_eq!(got, want, "{name} exact text");
        }
        for bad in ["<style", " class=", " style="] {
            assert!(!got.contains(bad), "{name} still contains {bad}");
        }
        assert!(violations_source(&got).is_empty(), "{name}");
    }
}

#[test]
fn normalizer_reject_corpus_names_the_rule() {
    let mentions = [
        (
            "attribute-selector",
            "\"rect[width]\" uses an attribute selector",
        ),
        ("child-combinator", "\"g > rect\" uses a child combinator"),
        (
            "descendant-selector",
            "\"g rect\" uses a descendant selector",
        ),
        ("media-query", "at-rule \"@media\""),
        (
            "pseudo-class",
            "\"rect:hover\" uses the pseudo-class \":hover\"",
        ),
        ("unknown-property", "the property \"filter\""),
        ("var-value", "\"var(--accent)\""),
    ];
    let files = corpus_files("normalize-reject");
    assert!(files.len() > 5);
    for f in files {
        let name = f.file_stem().unwrap().to_str().unwrap();
        let want = mentions
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| *v)
            .unwrap_or_else(|| panic!("missing expected message for {name}"));
        let err = normalize_svg(&fs::read_to_string(&f).unwrap()).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(want), "{name}: {msg} doesn't mention {want}");
    }
}

#[test]
fn normalizer_selector_and_stylesheet_errors() {
    let sel_cases = [
        ("g rect", "descendant selector"),
        ("g>rect", "child combinator"),
        ("a + b", "sibling combinator (+)"),
        ("a ~ b", "sibling combinator (~)"),
        ("rect::before", "pseudo-element \"::before\""),
        ("a:not(.b)", "pseudo-class \":not\""),
        (".a[x=y]", "attribute selector"),
        ("&.a", "nesting"),
        ("svg|rect", "namespace selector"),
        (".", "malformed selector"),
        ("rect,", "empty selector"),
    ];
    for (sel, want) in sel_cases {
        let mut css = CssCascade::new(true);
        let err = css.parse_selector_list(sel).unwrap_err();
        assert!(err.to_string().contains(want), "{sel}: {err}");
    }
    let sheet_cases = [
        ("@import url(a.css);", "at-rule \"@import\""),
        ("@font-face { font-family: x }", "at-rule \"@font-face\""),
        (".a { .b { fill: red } }", "nests rules"),
        (".a { fill: red", "missing its closing }"),
        (".a { fill: calc(1 + 2) }", "calc()"),
        (".a { --accent: red }", "the property \"--accent\""),
        (".a { fill }", "without a colon"),
        (".a { fill: }", "no value"),
        ("/* open", "unterminated /* comment"),
        (".a { fill: \\72 ed }", "CSS escape"),
    ];
    for (sheet, want) in sheet_cases {
        let mut css = CssCascade::new(true);
        let err = css.parse_stylesheet(sheet).unwrap_err();
        assert!(err.to_string().contains(want), "{sheet}: {err}");
    }
}

// MARK: Simplifier corpus tests

#[test]
fn simplifier_valid_corpus_is_unchanged() {
    let files = corpus_files("valid");
    assert!(files.len() > 5);
    for f in files {
        let src = fs::read_to_string(&f).unwrap();
        let s = simplify_svg(&src).unwrap();
        assert!(s.is_unchanged, "{}", f.display());
        assert_eq!(s.svg, src);
        assert!(s.dropped.is_empty());
    }
}

#[test]
fn simplifier_invalid_corpus_simplifies_or_refuses() {
    let unfixable: HashSet<&str> = HashSet::from([
        "no-viewbox-or-size",
        "percent-size-without-viewbox",
        "too-deep",
        "too-many-elements",
        "zero-viewbox",
    ]);
    let files = corpus_files("invalid");
    assert!(files.len() > 20);
    for f in files {
        let name = f.file_stem().unwrap().to_str().unwrap();
        let src = fs::read_to_string(&f).unwrap();
        let s = simplify_svg(&src);
        if unfixable.contains(name) {
            assert!(s.is_none(), "{name} should be refused");
            continue;
        }
        let got = s.unwrap_or_else(|| panic!("{name} should simplify"));
        assert!(!got.is_unchanged, "{name}");
        assert!(
            conforms_source(&got.svg),
            "{name} violations: {:?}",
            violations_source(&got.svg)
        );
    }
}

// MARK: Document tests

#[test]
fn document_parses_valid_and_extracts_meta() {
    let src = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 200 100\">\n\
  <rect x=\"10\" y=\"10\" width=\"40\" height=\"20\" fill=\"#ff0000\"/>\n\
  <g transform=\"translate(100 0)\">\n\
    <rect x=\"10\" y=\"10\" width=\"40\" height=\"20\" fill=\"#00ff00\"/>\n\
  </g>\n\
  <defs><g id=\"chip\"><rect width=\"10\" height=\"10\" fill=\"#123456\"/></g></defs>\n\
  <use href=\"#chip\" x=\"60\" y=\"60\"/>\n\
</svg>";
    match parse_document(src) {
        MsDocumentParseResult::Ok { document } => {
            assert_eq!(document.meta.view_box.width, 200.0);
            assert_eq!(document.meta.intrinsic_height, 100.0);
            assert_eq!(document.meta.drawable_paths, vec!["1", "3.1", "7"]);
            assert_eq!(document.meta.definition_paths.len(), 1);
            assert_eq!(document.meta.definition_paths[0].id, "chip");
        }
        MsDocumentParseResult::NotConforming { violations } => {
            panic!("unexpected violations: {violations:?}");
        }
    }
}

// MARK: Editing tests

#[test]
fn editing_number_formatting_and_ops() {
    assert_eq!(format_number(16.0, 2), "16");
    assert_eq!(format_number(16.5, 2), "16.5");
    assert_eq!(format_number(1.0 / 3.0, 2), "0.33");
    assert_eq!(format_number(-0.001, 2), "0");
    assert_eq!(format_number(-0.0, 2), "0");
    assert_eq!(format_number(1e21, 2), "1000000000000000000000");
    assert_eq!(format_number(2.0 / 3.0, 4), "0.6667");

    let src = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 400 300\">\n  <rect x=\"10\" y=\"20\" width=\"100\" height=\"50\"/>\n</svg>\n";
    let moved = apply_edit(
        src,
        MsEditOp::Translate {
            path: "1".to_string(),
            dx: 5.0,
            dy: -2.5,
        },
    )
    .unwrap();
    assert_eq!(moved.selection.as_deref(), Some("1"));
    assert!(moved.source.contains("transform=\"translate(5 -2.5)\""));

    let inserted = apply_edit(
        src,
        MsEditOp::Insert {
            kind: MsShapeKind::Rect,
            center_x: None,
            center_y: None,
        },
    )
    .unwrap();
    assert!(conforms_source(&inserted.source));

    let resized = apply_edit(
        src,
        MsEditOp::Resize {
            path: "1".to_string(),
            old_rect: MsRect {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 50.0,
            },
            new_rect: MsRect {
                x: 10.0,
                y: 20.0,
                width: 200.0,
                height: 75.5,
            },
        },
    )
    .unwrap();
    assert!(resized.source.contains("width=\"200\""));
    assert!(resized.source.contains("height=\"75.5\""));
}

#[test]
fn normalizer_cascade_order_matches_swift() {
    let cases = [
        (
            "css beats presentation attribute",
            "rect{fill:red}",
            "fill=\"blue\"",
            "fill=\"red\"",
        ),
        (
            "class beats type",
            ".c{fill:red} rect{fill:blue}",
            "",
            "fill=\"red\"",
        ),
        (
            "id beats class",
            "#r{fill:red} .c{fill:blue}",
            "",
            "fill=\"red\"",
        ),
        (
            "compound beats single",
            ".c{fill:blue} rect.c{fill:red}",
            "",
            "fill=\"red\"",
        ),
        (
            "later rule wins at equal specificity",
            ".c{fill:blue} .c{fill:red}",
            "",
            "fill=\"red\"",
        ),
        (
            "later declaration in a rule wins",
            ".c{fill:blue;fill:red}",
            "",
            "fill=\"red\"",
        ),
        (
            "most specific matching selector of a list",
            "#r, rect{fill:red} .c{fill:blue}",
            "",
            "fill=\"red\"",
        ),
        (
            "style beats id",
            "#r{fill:blue}",
            "style=\"fill:red\"",
            "fill=\"red\"",
        ),
        (
            "sheet important beats style",
            "rect{fill:red!important}",
            "style=\"fill:blue\"",
            "fill=\"red\"",
        ),
        (
            "important type beats id",
            "rect{fill:red !IMPORTANT} #r{fill:blue}",
            "",
            "fill=\"red\"",
        ),
        (
            "style important beats sheet important",
            "#r{fill:blue!important}",
            "style=\"fill:red!important\"",
            "fill=\"red\"",
        ),
        (
            "later style declaration wins",
            "",
            "style=\"fill:blue;fill:red\"",
            "fill=\"red\"",
        ),
        ("universal applies", "*{fill:red}", "", "fill=\"red\""),
        (
            "value escaped",
            "rect{font-family:\"A&lt;B\"&amp;x}",
            "",
            "font-family=\"&quot;A&lt;B&quot;&amp;x\"",
        ),
    ];
    for (name, css, attrs, want) in cases {
        let src = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><style>{css}</style><rect id=\"r\" class=\"c\" {attrs}/></svg>"
        );
        let got = normalize_svg(&src).unwrap();
        let expected_rect = format!("<rect id=\"r\" {want}/>");
        assert!(got.contains(&expected_rect), "{name}: got {got}");
    }
}

#[test]
fn simplifier_agent_svg_keeps_shapes_and_text() {
    let source = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 200 100\" width=\"200\" height=\"100\">\n\
  <style>\n\
    .card { fill: #fff; stroke: #ccc; }\n\
    .label { font-size: 14px; fill: #333; }\n\
    .card:hover { fill: #eee; }\n\
    #dot { fill: red; animation: pulse 1s infinite; }\n\
  </style>\n\
  <defs>\n\
    <filter id=\"shadow\"><feDropShadow dx=\"0\" dy=\"2\" stdDeviation=\"2\"/></filter>\n\
  </defs>\n\
  <rect class=\"card\" x=\"10\" y=\"10\" width=\"180\" height=\"80\" rx=\"6\" filter=\"url(#shadow)\" data-step=\"1\"/>\n\
  <text class=\"label\" x=\"20\" y=\"40\" data-step=\"2\">Hello</text>\n\
  <circle id=\"dot\" cx=\"170\" cy=\"30\" r=\"5\">\n\
    <animate attributeName=\"r\" values=\"5;8;5\" dur=\"1s\" repeatCount=\"indefinite\"/>\n\
  </circle>\n\
</svg>";
    assert!(!violations_source(source).is_empty());
    let s = simplify_svg(source).unwrap();
    assert!(!s.is_unchanged);
    assert!(violations_source(&s.svg).is_empty());
    for gone in ["<style", "<filter", "<animate", "filter=", " class="] {
        assert!(!s.svg.contains(gone), "still contains {gone}");
    }
    assert!(s.dropped.contains(&"<filter>".to_string()));
    assert!(s.dropped.contains(&"<animate>".to_string()));
}

#[test]
fn editing_duplicate_delete_reorder_and_text() {
    let wireframe = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 400 300\" width=\"400\" height=\"300\">\n\
  <!-- Background -->\n\
  <rect id=\"bg\" x=\"0\" y=\"0\" width=\"400\" height=\"300\" fill=\"#fff\"/>\n\
  <!-- Header -->\n\
  <g id=\"header\" data-vid=\"v1\" transform=\"translate(10 20)\">\n\
    <rect id=\"bar\" x=\"0\" y=\"0\" width=\"380\" height=\"40\" rx=\"4\" fill=\"#eee\"/>\n\
    <text x=\"12\" y=\"26\" font-size=\"16\">Menu</text>\n\
  </g>\n\
  <text x=\"20\" y=\"100\" font-size=\"20\" font-family=\"sans-serif\"><tspan x=\"20\">Title &amp; more</tspan></text>\n\
  <rect x=\"20\" y=\"120\" width=\"160\" height=\"100\" rx=\"6\" fill=\"url(#bg)\" stroke=\"#9CA3AF\"/>\n\
  <path d=\"M0 0 L10 10\" stroke=\"#000\"/>\n\
</svg>\n";

    // Duplicate & delete round-trip
    let dup = apply_edit(
        wireframe,
        MsEditOp::Duplicate {
            path: "7".to_string(),
        },
    )
    .unwrap();
    assert_eq!(dup.selection.as_deref(), Some("9"));
    let back = apply_edit(
        &dup.source,
        MsEditOp::Delete {
            path: "9".to_string(),
        },
    )
    .unwrap();
    assert_eq!(back.selection, None);
    assert_eq!(back.source, wireframe);

    // Delete refuses referenced id
    assert!(
        apply_edit(
            wireframe,
            MsEditOp::Delete {
                path: "3".to_string()
            }
        )
        .is_none()
    );

    // Bring forward then send backward restores
    let fwd = apply_edit(
        wireframe,
        MsEditOp::BringForward {
            path: "3".to_string(),
        },
    )
    .unwrap();
    assert_eq!(fwd.selection.as_deref(), Some("7"));
    let bwd = apply_edit(
        &fwd.source,
        MsEditOp::SendBackward {
            path: "7".to_string(),
        },
    )
    .unwrap();
    assert_eq!(bwd.selection.as_deref(), Some("3"));
    assert_eq!(bwd.source, wireframe);

    // Set text edits first tspan and escapes
    let txt = apply_edit(
        wireframe,
        MsEditOp::SetText {
            path: "9".to_string(),
            text: "New & <b>".to_string(),
        },
    )
    .unwrap();
    assert!(
        txt.source
            .contains("<tspan x=\"20\">New &amp; &lt;b&gt;</tspan>")
    );

    // Resize group merges trailing matrix
    let once = apply_edit(
        wireframe,
        MsEditOp::Resize {
            path: "7".to_string(),
            old_rect: MsRect {
                x: 0.0,
                y: 0.0,
                width: 380.0,
                height: 40.0,
            },
            new_rect: MsRect {
                x: 0.0,
                y: 0.0,
                width: 190.0,
                height: 80.0,
            },
        },
    )
    .unwrap();
    assert_eq!(
        Tree::parse(&once.source)
            .unwrap()
            .node("7")
            .unwrap()
            .attribute("transform"),
        Some("translate(10 20) matrix(0.5 0 0 2 0 0)")
    );
    let twice = apply_edit(
        &once.source,
        MsEditOp::Resize {
            path: "7".to_string(),
            old_rect: MsRect {
                x: 0.0,
                y: 0.0,
                width: 380.0,
                height: 40.0,
            },
            new_rect: MsRect {
                x: 10.0,
                y: 0.0,
                width: 380.0,
                height: 40.0,
            },
        },
    )
    .unwrap();
    assert_eq!(
        Tree::parse(&twice.source)
            .unwrap()
            .node("7")
            .unwrap()
            .attribute("transform"),
        Some("translate(10 20) matrix(0.5 0 0 2 5 0)")
    );
}
