//! Ported from `macos/Tests/VesperCoreTests/PersonaCharacterTests.swift`, plus the XML reader's
//! and the number formatting's edges.

use super::html::CHARACTER_CSS;
use super::sanitize::sanitize;
use super::*;

const SVG_NS: &str =
    r#"xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink""#;

fn wrap(body: &str) -> String {
    format!(r#"<svg {SVG_NS} viewBox="0 0 64 64">{body}</svg>"#)
}

fn flatten(node: &ScSvgNode) -> Vec<&ScSvgNode> {
    let mut out = vec![node];
    for c in &node.children {
        out.extend(flatten(c));
    }
    out
}

fn attrs(pairs: &[(&str, &str)]) -> Vec<ScAttr> {
    let mut v: Vec<ScAttr> = pairs
        .iter()
        .map(|(n, v)| ScAttr {
            name: (*n).to_owned(),
            value: (*v).to_owned(),
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn get<'a>(node: &'a ScSvgNode, name: &str) -> Option<&'a str> {
    attr(&node.attrs, name)
}

fn style(pairs: &[(&str, &str)], state: ScCharacterState) -> ScCharacterNodeStyle {
    resolve_node_style(&attrs(pairs), state)
}

fn tree(svg: &str) -> Option<ScSvgNode> {
    sanitize(svg, "pc-").tree
}

#[test]
fn drops_scripts_styles_images_nested_svg_and_counts_skipped() {
    let input = wrap(concat!(
        "<script>alert(1)</script>",
        "<style>rect{fill:red}</style>",
        r#"<foreignObject><div xmlns="http://www.w3.org/1999/xhtml"><b>x</b></div></foreignObject>"#,
        r#"<h:p xmlns:h="http://www.w3.org/1999/xhtml"/>"#,
        r#"<image href="data:image/png;base64,AAAA"/>"#,
        r#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="4"/></svg>"#,
        r#"<rect width="10"/>"#,
    ));
    let result = sanitize(&input, "pc-1-");
    let tree = result.tree.expect("tree");
    let tags: Vec<&str> = tree.children.iter().map(|c| c.tag.as_str()).collect();
    assert_eq!(tags, ["rect"]);
    assert_eq!(result.skipped, 1 + 1 + 3 + 1 + 1 + 2);
    // Paths count the dropped siblings.
    assert_eq!(tree.children[0].path, "6");
    assert_eq!(tree.path, "");
}

#[test]
fn rejects_missing_namespace_non_svg_root_and_doctypes() {
    assert!(tree("<svg><rect/></svg>").is_none());
    assert!(tree(r#"<div xmlns="http://www.w3.org/2000/svg"/>"#).is_none());
    assert!(tree(&format!("<!DOCTYPE svg><svg {SVG_NS}><rect/></svg>")).is_none());
    assert!(tree(&format!(r#"<!ENTITY x "y"><svg {SVG_NS}><rect/></svg>"#)).is_none());
    assert!(tree(&format!("<svg {SVG_NS}><unclosed")).is_none());
    assert!(tree("").is_none());
    assert!(tree("   \n").is_none());
    // The DTD check looks anywhere, case-insensitively, even inside a comment.
    assert!(tree(&wrap("<!-- <!doctype x> -->")).is_none());
    assert!(tree(&wrap("<!-- <!DOCTYPEx> -->")).is_some());
}

#[test]
fn drops_events_styles_javascript_urls_external_refs_and_prefixes_ids() {
    let input = wrap(concat!(
        r##"<defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient><clipPath id="c"/></defs>"##,
        r##"<rect onclick="x()" onload="y()" style="fill:red" class="a" data-x="1" fill="url(#g)" clip-path="url(#c)" id="r" width="5" stroke-width="2"/>"##,
        r##"<rect id="9bad id" fill="url(https://evil.test/a)" stroke="url(#g) red"/>"##,
        r#"<rect fill="java script:alert(1)" stroke="jav&#x61;script:alert(1)"/>"#,
        r##"<use xlink:href="#g"/>"##,
        r##"<use xlink:href="#g" href="#r"/>"##,
        r#"<use href="https://evil.test/x"/>"#,
        r#"<use href="data:image/png;base64,AAAA"/>"#,
        r#"<use href="javascript:alert(1)"/>"#,
    ));
    let tree = sanitize(&input, "pc-1-").tree.expect("tree");
    let nodes = flatten(&tree);

    let grad = nodes.iter().find(|n| n.tag == "linearGradient").unwrap();
    assert_eq!(get(grad, "id"), Some("pc-1-g"));

    let rects: Vec<_> = nodes.iter().filter(|n| n.tag == "rect").collect();
    assert_eq!(
        rects[0].attrs,
        attrs(&[
            ("clip-path", "url(#pc-1-c)"),
            ("fill", "url(#pc-1-g)"),
            ("id", "pc-1-r"),
            ("stroke-width", "2"),
            ("width", "5"),
        ])
    );
    assert_eq!(rects[1].attrs, vec![]);
    assert_eq!(rects[2].attrs, vec![]);

    let uses: Vec<Option<&str>> = nodes
        .iter()
        .filter(|n| n.tag == "use")
        .map(|n| get(n, "href"))
        .collect();
    assert_eq!(uses, [Some("#pc-1-g"), Some("#pc-1-r"), None, None, None]);
}

#[test]
fn validates_rig_attributes_and_resolves_node_style() {
    let input = wrap(concat!(
        r#"<g data-part="body" data-motion-idle="breathe" data-motion-coding="type" data-pivot="32 34" data-delay="-0.5" data-speed="fast" data-show="idle coding">"#,
        r#"<rect data-motion="explode" data-pivot="99 99" data-delay="99" data-speed="warp" data-show="nap" data-part="Bad!"/>"#,
        "</g>",
    ));
    let tree = tree(&input).expect("tree");
    let g = &tree.children[0];
    assert_eq!(get(g, "data-part"), Some("body"));
    assert_eq!(get(g, "data-motion-idle"), Some("breathe"));
    assert_eq!(get(g, "data-motion-coding"), Some("type"));
    assert_eq!(get(g, "data-pivot"), Some("32 34"));
    assert_eq!(get(g, "data-delay"), Some("-0.5"));
    assert_eq!(get(g, "data-speed"), Some("fast"));
    assert_eq!(get(g, "data-show"), Some("idle coding"));
    assert_eq!(g.children[0].attrs, vec![]);

    let a = [
        ("data-motion", "blink"),
        ("data-motion-idle", "breathe"),
        ("data-motion-working", "tap"),
        ("data-motion-coding", "type"),
        ("data-motion-reading", "none"),
        ("data-pivot", "32 34"),
        ("data-delay", "-0.5"),
        ("data-speed", "fast"),
    ];
    use ScCharacterState as S;
    let motion = |s| style(&a, s).motion;
    assert_eq!(motion(S::StaticState), None);
    assert_eq!(motion(S::Idle).as_deref(), Some("breathe"));
    assert_eq!(motion(S::Thinking).as_deref(), Some("tap"));
    assert_eq!(motion(S::Coding).as_deref(), Some("type"));
    assert_eq!(motion(S::Reading), None);

    let coding = style(&a, S::Coding);
    assert!(!coding.hidden);
    assert_eq!(coding.transform_origin.as_deref(), Some("32px 34px"));
    assert_eq!(coding.animation_delay.as_deref(), Some("-0.5s"));
    assert_eq!(coding.speed_multiplier.as_deref(), Some("0.65"));

    let spark = [("data-show", "coding creating"), ("data-motion", "spark")];
    assert!(style(&spark, S::StaticState).hidden);
    assert!(style(&spark, S::Idle).hidden);
    assert!(style(&spark, S::Reading).hidden);
    assert!(!style(&spark, S::Coding).hidden);
    assert_eq!(style(&spark, S::Coding).motion.as_deref(), Some("spark"));
    assert!(!style(&spark, S::Creating).hidden);

    let work = [("data-show", "working"), ("data-motion", "orbit")];
    assert!(style(&work, S::Idle).hidden);
    assert!(!style(&work, S::Reading).hidden);
    assert!(!style(&work, S::Coding).hidden);
    assert!(style(&work, S::NeedsYou).hidden);

    let alert = [("data-show", "needs-you"), ("data-motion", "pulse")];
    assert!(!style(&alert, S::NeedsYou).hidden);
    assert!(style(&alert, S::Idle).hidden);

    // A hidden node doesn't move; speed `normal` and no motion carry no delay or speed.
    let hidden = style(&[("data-show", "idle"), ("data-motion", "wave")], S::Coding);
    assert_eq!(hidden.motion, None);
    let normal = style(
        &[
            ("data-motion", "wave"),
            ("data-speed", "normal"),
            ("data-delay", "1S"),
        ],
        S::Idle,
    );
    assert_eq!(normal.speed_multiplier, None);
    assert_eq!(normal.animation_delay.as_deref(), Some("1s"));
    let still = style(&[("data-delay", "1"), ("data-speed", "slow")], S::Idle);
    assert_eq!(
        (still.animation_delay, still.speed_multiplier),
        (None, None)
    );
    assert_eq!(
        style(&[("data-motion", "wave"), ("data-speed", "slow")], S::Idle)
            .speed_multiplier
            .as_deref(),
        Some("1.5")
    );
    // needs-you falls back to working, then data-motion.
    assert_eq!(
        style(&[("data-motion-working", "nod")], S::NeedsYou)
            .motion
            .as_deref(),
        Some("nod")
    );
    assert_eq!(
        style(&[("data-motion", "nod")], S::Working)
            .motion
            .as_deref(),
        Some("nod")
    );
}

#[test]
fn detects_states() {
    let detected = detect_states(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g data-motion-idle="breathe" data-motion-coding="type"><path data-show="reading needs-you"/></g></svg>"#,
    );
    use ScCharacterState as S;
    assert_eq!(detected, [S::Idle, S::Reading, S::Coding, S::NeedsYou]);
    assert_eq!(
        detect_states("DATA-MOTION-WORKING = 'x' data-show='working nope'"),
        [S::Working]
    );
    assert_eq!(detect_states("xdata-motion-idle=1"), []);
}

#[test]
fn render_html_includes_strict_csp_keyframes_and_escaping() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 10 10"><g data-motion-coding="type" data-show="coding"><circle fill="currentColor" cx="32" cy="32" r="10"/></g><text>1 &lt; 2</text><script>evil()</script></svg>"#;
    let html = html::render(svg, "#a3a6ff", ScCharacterState::Coding, true, false).expect("html");
    assert!(html.contains("default-src 'none'; style-src 'unsafe-inline'; img-src 'none'; script-src 'none'; connect-src 'none'; frame-src 'none';"));
    assert!(html.contains(r#"viewBox="0 0 64 64""#));
    assert!(!html.contains(r#"width="128""#));
    assert!(!html.contains("<script>"));
    assert!(html.contains(r#"data-pc-state="coding""#));
    assert!(html.contains(r#"data-pc-clipped="true""#));
    assert!(html.contains(r#"data-pc-motion="type""#));
    assert!(html.contains("color: #a3a6ff;"));
    assert!(html.contains("1 &lt; 2"));
    assert!(html.contains("@keyframes pc-breathe"));
    assert!(html.contains("@keyframes pc-shadow"));

    let injected = html::render(
        svg,
        "red;}body{background:url(https://evil)",
        ScCharacterState::Idle,
        false,
        false,
    )
    .unwrap();
    assert!(injected.contains("color: #64748b;"));

    let reduced = html::render(svg, "#a3a6ff", ScCharacterState::Coding, false, true).unwrap();
    assert!(reduced.contains(r#"data-pc-state="static""#));
    assert!(reduced.contains(r#"data-pc-reduced-motion="true""#));

    assert_eq!(
        html::render("<svg/>", "#000000", ScCharacterState::Idle, false, false),
        None
    );
}

#[test]
fn render_html_page_is_byte_exact() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g data-show="coding" data-motion="spark" data-pivot="1.5 2" data-delay=".25s" data-speed="slow"><rect width="2" fill="a&quot;b"/></g><text>x</text></svg>"#;
    let html = html::render(svg, " #ABCDEF ", ScCharacterState::Coding, false, false).unwrap();
    let expected_svg = concat!(
        r#"<svg aria-hidden="true" viewBox="0 0 64 64" xmlns="http://www.w3.org/2000/svg">"#,
        r#"<g data-delay=".25s" data-motion="spark" data-pc-motion="spark" data-pivot="1.5 2" data-show="coding" data-speed="slow" style="transform-origin:1.5px 2px;animation-delay:0.25s;--pc-speed:1.5">"#,
        r#"<rect fill="a&quot;b" width="2"/></g><text>x</text></svg>"#,
    );
    let expected = format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src 'none'; script-src 'none'; connect-src 'none'; frame-src 'none';\">\n<style>\nhtml, body {{ margin: 0; padding: 0; width: 100%; height: 100%; background: transparent; overflow: hidden; }}\n.persona-character {{ display: grid; place-items: center; width: 100%; height: 100%; color: #ABCDEF; }}\n{CHARACTER_CSS}\n.persona-character[data-pc-reduced-motion=\"true\"] svg * {{ animation: none !important; transition: none !important; }}\n</style>\n</head>\n<body>\n<span aria-hidden=\"true\" class=\"persona-character\" data-pc-state=\"coding\">{expected_svg}</span>\n</body>\n</html>"
    );
    assert_eq!(html, expected);
    assert!(CHARACTER_CSS.starts_with(".persona-character svg { display: block;"));
    assert!(CHARACTER_CSS.ends_with("transition: none !important; }\n}"));
    assert_eq!(CHARACTER_CSS.matches("@keyframes").count(), 18);

    // Hidden nodes carry their marker and style.
    let hidden = html::render(svg, "#000000", ScCharacterState::Idle, false, false).unwrap();
    assert!(hidden.contains(r#"data-pc-hidden="true" data-pivot="1.5 2" data-show="coding" data-speed="slow" style="opacity:0;pointer-events:none;transform-origin:1.5px 2px">"#));
}

#[test]
fn text_nodes_merge_and_paths_count_text() {
    let t = tree(&wrap(
        "<text>a<script/>b<![CDATA[<c>]]>&amp;d<tspan>e</tspan>f</text><g>ignored</g>",
    ))
    .unwrap();
    let text = &t.children[0];
    assert_eq!(text.children.len(), 3);
    assert_eq!(text.children[0].tag, "#text");
    assert_eq!(text.children[0].text.as_deref(), Some("ab<c>&d"));
    assert_eq!(text.children[0].path, "0.0");
    assert_eq!(text.children[1].tag, "tspan");
    assert_eq!(text.children[1].path, "0.2");
    assert_eq!(text.children[1].children[0].path, "0.2.0");
    assert_eq!(text.children[2].text.as_deref(), Some("f"));
    assert_eq!(text.children[2].path, "0.3");
    assert!(t.children[1].children.is_empty());
    assert_eq!(t.children[1].text, None);
}

#[test]
fn xml_well_formedness() {
    let ok = |s: &str| tree(s).is_some();
    assert!(ok(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- hi --><svg {SVG_NS}/><!-- bye --><?pi x?>"
    )));
    assert!(ok(&format!("\u{FEFF}<svg {SVG_NS}/>")));
    assert!(ok(&format!("<svg {SVG_NS} ></svg >")));
    assert!(ok(
        "<s:svg xmlns:s='http://www.w3.org/2000/svg'><s:rect/></s:svg>"
    ));
    // Not well-formed.
    for bad in [
        format!("<svg {SVG_NS}/><svg {SVG_NS}/>"),
        format!("x<svg {SVG_NS}/>"),
        format!("<svg {SVG_NS}/>x"),
        format!("<svg {SVG_NS}><rect></g></svg>"),
        format!("<svg {SVG_NS} a='1' a='2'/>"),
        format!("<svg {SVG_NS} a='1'b='2'/>"),
        format!("<svg {SVG_NS} a=1/>"),
        format!("<svg {SVG_NS} a='<'/>"),
        format!("<svg {SVG_NS}>&nbsp;</svg>"),
        format!("<svg {SVG_NS}>&#0;</svg>"),
        format!("<svg {SVG_NS}>&#X41;</svg>"),
        format!("<svg {SVG_NS}>]]></svg>"),
        format!("<svg {SVG_NS}><!-- a -- b --></svg>"),
        format!("<svg {SVG_NS}><?xml x?></svg>"),
        format!("<svg {SVG_NS}><!ELEMENT x></svg>"),
        format!("<svg {SVG_NS}>\u{1}</svg>"),
        format!("<svg {SVG_NS}><u:rect/></svg>"),
        format!("<svg {SVG_NS} u:a='1'/>"),
        format!("<svg {SVG_NS} xmlns:p=''/>"),
        format!("<svg {SVG_NS} xmlns:a='{XLINK_NAMESPACE}' xlink:href='#a' a:href='#b'/>"),
        format!("<svg {SVG_NS}><a:/></svg>"),
        format!(" <?xml version='1.0'?><svg {SVG_NS}/> x"),
        "<!-- only a comment -->".to_owned(),
    ] {
        assert!(!ok(&bad), "{bad}");
    }
    // Nesting deeper than libxml2's limit fails; at the limit it parses.
    let deep = |n: usize| wrap(&format!("{}{}", "<g>".repeat(n), "</g>".repeat(n)));
    assert!(ok(&deep(256)));
    assert!(!ok(&deep(257)));
}

#[test]
fn xml_attribute_values_and_namespaces() {
    let t = tree(&format!(
        "<svg {SVG_NS}><rect fill='a\tb\r\nc&#10;d' stroke=\"&lt;&gt;&amp;&apos;&quot;\"/><use xmlns:q='{XLINK_NAMESPACE}' q:href='#x'/><use xml:href='#y'/></svg>"
    ))
    .unwrap();
    assert_eq!(get(&t.children[0], "fill"), Some("a b c\nd"));
    assert_eq!(get(&t.children[0], "stroke"), Some("<>&'\""));
    assert_eq!(get(&t.children[1], "href"), Some("#pc-x"));
    assert_eq!(get(&t.children[2], "href"), None);
    // A default namespace other than SVG's makes children foreign.
    let r = sanitize(
        &format!("<svg {SVG_NS}><g xmlns='urn:x'><rect/></g><rect xmlns=''/></svg>"),
        "pc-",
    );
    assert!(r.tree.unwrap().children.is_empty());
    assert_eq!(r.skipped, 3);
}

#[test]
fn clean_attribute_values() {
    let c = |k: &str, v: &str| clean_attribute_value(k, v, "p-");
    assert_eq!(c("fill", " JaVa\tScRiPt:x"), None);
    assert_eq!(c("fill", "java\u{1}script:x"), None);
    assert_eq!(c("fill", "red"), Some("red".into()));
    assert_eq!(
        c("fill", " URL( #a.b:c-d_ ) "),
        Some("url(#p-a.b:c-d_)".into())
    );
    assert_eq!(c("fill", "url(#9)"), None);
    assert_eq!(c("id", "_a"), Some("p-_a".into()));
    assert_eq!(c("id", "a b"), None);
    assert_eq!(c("href", "#a"), Some("#p-a".into()));
    assert_eq!(c("href", "a"), None);
    assert_eq!(c("data-motion", "wag-fast"), Some("wag-fast".into()));
    assert_eq!(c("data-motion", "none"), Some("none".into()));
    assert_eq!(c("data-motion", " wag"), None);
    assert_eq!(c("data-part", &"a".repeat(32)), Some("a".repeat(32)));
    assert_eq!(c("data-part", &"a".repeat(33)), None);
    assert_eq!(
        c("data-show", " idle  coding "),
        Some("idle  coding".into())
    );
    assert_eq!(c("data-show", " "), None);
    assert_eq!(c("data-pivot", " 0 64 "), Some("0 64".into()));
    assert_eq!(c("data-pivot", "0 64.1"), None);
    assert_eq!(c("data-delay", " 4s "), Some("4s".into()));
    assert_eq!(c("data-delay", "s"), None);
    assert_eq!(c("data-speed", "fast"), Some("fast".into()));
    assert_eq!(c("data-speed", "Fast"), None);
}

#[test]
fn pivot_delay_show_parsers() {
    assert_eq!(parse_pivot("32 34").as_deref(), Some("32px 34px"));
    assert_eq!(parse_pivot("0x10 1e1").as_deref(), Some("16px 10px"));
    assert_eq!(parse_pivot("1.25 .5").as_deref(), Some("1.25px 0.5px"));
    assert_eq!(parse_pivot("0.0000015 1").as_deref(), Some("1.5e-06px 1px"));
    // The Swift's trailing-zero trim reaches into the exponent.
    assert_eq!(parse_pivot("1.5e-10 1").as_deref(), Some("1.5e-1px 1px"));
    assert_eq!(parse_pivot("1 2 3"), None);
    assert_eq!(parse_pivot("nan 1"), None);
    assert_eq!(parse_pivot("-1 1"), None);
    assert_eq!(parse_pivot("1e-400 1"), None);
    assert_eq!(parse_delay("-0.5").as_deref(), Some("-0.5s"));
    assert_eq!(parse_delay("-0").as_deref(), Some("0s"));
    assert_eq!(parse_delay("0.1234567").as_deref(), Some("0.123457s"));
    assert_eq!(parse_delay("2S").as_deref(), Some("2s"));
    assert_eq!(parse_delay("2ss"), None);
    assert_eq!(parse_delay("inf"), None);
    assert_eq!(parse_delay("5"), None);
    assert!(is_valid_show("needs-you working"));
    assert!(!is_valid_show("needs_you"));
    assert!(!is_valid_show(""));
}

#[test]
fn swift_double_matches_double_init() {
    assert_eq!(swift_double("1"), Some(1.0));
    assert_eq!(swift_double("+.5"), Some(0.5));
    assert_eq!(swift_double("5."), Some(5.0));
    assert_eq!(swift_double("-1e2"), Some(-100.0));
    assert_eq!(swift_double("0x1p3"), Some(8.0));
    assert_eq!(swift_double("0X.8"), Some(0.5));
    assert_eq!(swift_double("1e310"), None);
    assert_eq!(swift_double("1e-400"), None);
    assert_eq!(swift_double("0e-400"), Some(0.0));
    assert_eq!(swift_double("-INF"), Some(f64::NEG_INFINITY));
    assert!(swift_double("nan").unwrap().is_nan());
    assert_eq!(swift_double(" 1"), None);
    assert_eq!(swift_double("1 "), None);
    assert_eq!(swift_double("1e"), None);
    assert_eq!(swift_double("0x"), None);
    assert_eq!(swift_double("."), None);
    assert_eq!(swift_double(""), None);
    assert_eq!(swift_double("2\0junk"), Some(2.0));
}

#[test]
fn formats_numbers_like_the_swift() {
    assert_eq!(format_js_number(32.0), "32");
    assert_eq!(format_js_number(-0.0), "0");
    assert_eq!(format_js_number(0.5), "0.5");
    assert_eq!(format_js_number(63.999999), "64"); // %.6g rounds to 6 significant digits
    assert_eq!(format_js_number(63.12345), "63.1234");
    assert_eq!(format_js_number(63.9999999), "64");
    assert_eq!(format_js_number(0.0001), "0.0001");
    assert_eq!(format_js_number(0.00001), "1e-05");
    assert_eq!(format_js_number(1234567.5), "1.23457e+06");
}

#[test]
fn safe_hex_colors() {
    assert_eq!(safe_hex_color(" #a3A6ff\n"), "#a3A6ff");
    assert_eq!(safe_hex_color("#a3a6f"), "#64748b");
    assert_eq!(safe_hex_color("red"), "#64748b");
    assert_eq!(safe_hex_color("#a3a6fg"), "#64748b");
}

#[test]
fn exports_wrap_the_internals() {
    assert_eq!(parse_persona_character_pivot(None), None);
    assert_eq!(
        parse_persona_character_delay(Some("1".into())).as_deref(),
        Some("1s")
    );
    assert!(is_valid_persona_character_show("idle".into()));
    let r = sanitize_persona_character_svg(wrap("<rect/>"), "x-".into());
    assert_eq!(r.tree.unwrap().children[0].tag, "rect");
    assert_eq!(
        ScError::Invalid {
            message: "nope".into()
        }
        .to_string(),
        "nope"
    );
}
