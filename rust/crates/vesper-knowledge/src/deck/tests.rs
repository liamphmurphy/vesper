//! Ports of `deck_test.go`, `group_test.go`, `styles_test.go`,
//! `starters_test.go` and `themes_test.go`.

use serde_json::{Value, json};

use super::schema::{asset_id_ok, is_in};
use super::starters::STARTER_FILES;
use super::*;

const FIXTURE: &str = include_str!("../../../../../docs/slides/fixtures/acceptance-deck.json");

/// The shared acceptance deck, minus the PoC's local file names, in Go's
/// compact sorted-key form.
fn fixture() -> String {
    let mut m: Value = serde_json::from_str(FIXTURE).expect("fixture json");
    for a in m["assets"].as_object_mut().expect("assets").values_mut() {
        a.as_object_mut().expect("asset").remove("file");
    }
    serde_json::to_string(&m).expect("encode")
}

fn mk(op: &str, id: &str, after: &str, slide: &str, value: Value) -> Op {
    Op {
        op: op.to_owned(),
        id: id.to_owned(),
        after: after.to_owned(),
        slide: slide.to_owned(),
        value: match value {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        },
    }
}

fn norm(body: &str) -> String {
    normalize(body).expect("normalize")
}

fn parsed(body: &str) -> Deck {
    parse(body).expect("parse")
}

fn err_text<T>(r: Result<T, vesper_core::error::AppError>) -> String {
    match r {
        Ok(_) => String::new(),
        Err(e) => e.to_string(),
    }
}

#[test]
fn normalize_acceptance_deck() {
    let body = norm(&fixture());
    assert_eq!(norm(&body), body, "normalize isn't idempotent");
    let d = parsed(&body);
    assert_eq!(d.slides.len(), 18);
    assert_eq!(d.slides[2].elements[2].crop.expect("crop").l, 0.3);
}

#[test]
fn normalize_refuses() {
    let good = fixture();
    let cases: [(&str, &str, &str); 6] = [
        (
            "unknown field",
            r#""schema":1"#,
            r#""schema":1,"bogus":true"#,
        ),
        ("bad colour", r#""color":"accent""#, r#""color":"blue""#),
        (
            "missing asset",
            r#""asset":"a_landscape""#,
            r#""asset":"a_missing""#,
        ),
        ("duplicate id", r#""id":"e_t2""#, r#""id":"e_t1""#),
        ("newline in run", "Quarterly review", r"Quarterly\nreview"),
        ("wrong schema", r#""schema":1"#, r#""schema":2"#),
    ];
    for (name, from, to) in cases {
        let bad = good.replacen(from, to, 1);
        assert_ne!(bad, good, "{name}: mutation didn't apply");
        assert!(normalize(&bad).is_err(), "{name}: accepted");
    }
}

#[test]
fn apply_ops() {
    let body = norm(&fixture());
    let out = apply(
        &body,
        &[
            mk("insert_slide", "", "s_bullets", "", json!({"layout": "title-body"})),
            mk(
                "set_element",
                "e_t1",
                "",
                "",
                json!({"paragraphs": [{"runs": [{"text": "Q4 review", "size": 112, "bold": true}]}]}),
            ),
            mk("move_slide", "s_section", "", "", json!({})),
            mk("remove_element", "e_s5", "", "", json!({})),
            mk("set_slide", "s_image", "", "", json!({"layout": "section"})),
            mk("set_theme", "", "", "", json!({"preset": "dark"})),
        ],
    )
    .expect("apply");
    let d = parsed(&out);
    assert_eq!(d.slides.len(), 19);
    assert_eq!(d.slides[0].id, "s_section");
    assert_eq!(d.slides[3].layout, "title-body");
    assert_eq!(d.slides[3].elements.len(), 2);
    assert_eq!(
        d.slides[1].elements[0].paragraphs[0].runs[0].text,
        "Q4 review"
    );
    assert_eq!(d.theme.name, "Dark");
    assert!(
        apply(
            &body,
            &[mk("set_element", "e_t1", "", "", json!({"type": "image"}))]
        )
        .is_err(),
        "type change accepted"
    );
    assert!(
        apply(&body, &[mk("remove_slide", "s_nope", "", "", json!({}))]).is_err(),
        "unknown slide accepted"
    );
}

#[test]
fn new_deck_is_valid() {
    for t in THEMES {
        let mut d = new_deck("Hello", t.key);
        for l in LAYOUTS {
            d.slides.push(new_slide(l, ""));
        }
        d.validate().unwrap_or_else(|e| panic!("{}: {e}", t.key));
    }
}

#[test]
fn patches_cannot_exceed_the_body_cap() {
    let body = norm(&fixture());
    let notes = "n".repeat(MAX_NOTES_RUNES);
    let ops: Vec<Op> = (0..80)
        .map(|_| {
            mk(
                "insert_slide",
                "",
                "",
                "",
                json!({"layout": "blank", "notes": notes}),
            )
        })
        .collect();
    let e = err_text(apply(&body, &ops));
    assert!(e.contains("at most 512 KB"), "wrong error: {e:?}");
}

#[test]
fn fields_for_other_types_are_refused() {
    let good = fixture();
    let long_alt = format!(r#""alt":"{}Stylised"#, "x".repeat(600));
    let cases: [(&str, &str, String); 3] = [
        (
            "image with shape",
            r#""asset":"a_landscape""#,
            r#""asset":"a_landscape","shape":"rect""#.to_owned(),
        ),
        (
            "line with crop",
            r#""endArrow":true"#,
            r#""endArrow":true,"crop":{"l":0.1,"t":0,"r":0,"b":0}"#.to_owned(),
        ),
        ("long asset alt", r#""alt":"Stylised"#, long_alt),
    ];
    for (name, from, to) in cases {
        let bad = good.replacen(from, &to, 1);
        assert_ne!(bad, good, "{name}: mutation didn't apply");
        assert!(normalize(&bad).is_err(), "{name}: accepted");
    }
}

#[test]
fn text_style_fields() {
    let body = norm(&fixture());
    let d = parsed(&body);
    let p = &d.slides[6].elements[1].paragraphs[0];
    assert_eq!(d.slides[6].id, "s_text");
    assert_eq!(p.align, "justify");
    assert_eq!(p.line_spacing, 1.5);
    assert!(p.runs[1].strike);
    assert_eq!(p.runs[3].highlight, "#FDE68A");
    assert_eq!(p.runs[5].highlight, "surface");
    // Single spacing is the default, so it isn't stored; spacing rounds like every number.
    for (src, want) in [
        (r#""lineSpacing":1,"#, 0.0),
        (r#""lineSpacing":1.234,"#, 1.23),
    ] {
        let out = norm(&fixture().replacen(r#""lineSpacing":2,"#, src, 1));
        let d = parsed(&out);
        assert_eq!(
            d.slides[6].elements[2].paragraphs[0].line_spacing, want,
            "{src}"
        );
    }
    let cases = [
        (
            "spacing too tight",
            r#""lineSpacing":2,"#,
            r#""lineSpacing":0.5,"#,
        ),
        (
            "spacing too loose",
            r#""lineSpacing":2,"#,
            r#""lineSpacing":3.5,"#,
        ),
        (
            "spacing negative",
            r#""lineSpacing":2,"#,
            r#""lineSpacing":-1,"#,
        ),
        ("bad align", r#""align":"justify""#, r#""align":"full""#),
        (
            "bad highlight",
            r##""highlight":"#FDE68A""##,
            r#""highlight":"yellow""#,
        ),
        (
            "short hex highlight",
            r##""highlight":"#FDE68A""##,
            r##""highlight":"#FDE""##,
        ),
        (
            "strike as string",
            r#""strike":true"#,
            r#""strike":"sngStrike""#,
        ),
    ];
    for (name, from, to) in cases {
        let good = fixture();
        let bad = good.replacen(from, to, 1);
        assert_ne!(bad, good, "{name}: mutation didn't apply");
        assert!(normalize(&bad).is_err(), "{name}: accepted");
    }
}

#[test]
fn new_layouts_and_roles_validate() {
    let body = norm(&fixture());
    for l in [
        "quote",
        "big-number",
        "three-column",
        "comparison",
        "image-full",
        "image-left",
        "agenda",
        "closing",
    ] {
        let out = apply(
            &body,
            &[mk("insert_slide", "", "", "", json!({"layout": l}))],
        )
        .unwrap_or_else(|e| panic!("{l}: {e}"));
        let d = parsed(&out);
        let s = &d.slides[0];
        assert_eq!(s.layout, l);
        assert!(!s.elements.is_empty(), "{l}");
    }
    for role in ["body3", "label", "label2"] {
        let b = body.replacen(
            r#""placeholder":"subtitle""#,
            &format!(r#""placeholder":"{role}""#),
            1,
        );
        assert!(normalize(&b).is_ok(), "{role} refused");
    }
    for (name, from, to) in [
        (
            "unknown layout",
            r#""layout":"quote""#,
            r#""layout":"pull-quote""#,
        ),
        (
            "unknown role",
            r#""placeholder":"label2""#,
            r#""placeholder":"label3""#,
        ),
    ] {
        let bad = body.replacen(from, to, 1);
        assert_ne!(bad, body, "{name}: mutation didn't apply");
        assert!(normalize(&bad).is_err(), "{name}: accepted");
    }
}

fn roles(s: &Slide) -> std::collections::HashMap<String, Frame> {
    s.elements
        .iter()
        .map(|e| (format!("{}:{}", e.placeholder, e.kind), e.frame))
        .collect()
}

#[test]
fn relayout_to_new_layouts() {
    let body = norm(&fixture());
    // Two columns → three: both bodies keep their text and move; body3 is added.
    let out = apply(
        &body,
        &[
            mk(
                "set_slide",
                "s_three",
                "",
                "",
                json!({"layout": "two-column"}),
            ),
            mk(
                "set_slide",
                "s_three",
                "",
                "",
                json!({"layout": "three-column"}),
            ),
        ],
    )
    .expect("apply");
    let d = parsed(&out);
    let s = &d.slides[9];
    assert_eq!(s.elements.len(), 4, "{:?}", roles(s));
    assert_eq!(s.elements[1].paragraphs[0].runs[0].text, "Plan");
    assert_eq!(s.elements[1].frame, Frame::new(120.0, 280.0, 520.0, 700.0));

    // A filled image moves with its role; an empty image slot is dropped
    // when the new layout has none.
    let out = apply(
        &body,
        &[
            mk(
                "set_slide",
                "s_imageleft",
                "",
                "",
                json!({"layout": "image-right"}),
            ),
            mk("insert_slide", "", "", "", json!({"layout": "image-left"})),
        ],
    )
    .expect("apply");
    let d = parsed(&out);
    let moved = d
        .slides
        .iter()
        .find(|s| s.id == "s_imageleft")
        .expect("slide");
    assert_eq!(
        roles(moved).get("image:image"),
        Some(&Frame::new(1000.0, 120.0, 800.0, 840.0))
    );
    let last = &d.slides[0];
    assert!(
        roles(last).contains_key("image:text"),
        "image-left has no image slot"
    );
    let out = apply(
        &out,
        &[mk(
            "set_slide",
            &last.id,
            "",
            "",
            json!({"layout": "agenda"}),
        )],
    )
    .expect("apply");
    let d = parsed(&out);
    let r = roles(&d.slides[0]);
    assert!(!r.contains_key("image:text") && r.len() == 2, "{r:?}");
}

/// Every preset shape is accepted through the persona's insert_element op
/// with fill, outline, rotation and text; anything else is refused.
#[test]
fn shape_enum() {
    let body = norm(&fixture());
    let shape = |name: &str| {
        mk(
            "insert_element",
            "",
            "",
            "s_bullets",
            json!({
                "type": "shape", "shape": name, "frame": {"x": 100, "y": 100, "w": 400, "h": 300},
                "rotation": 15, "fill": "accent", "stroke": "text", "strokeWidth": 4,
                "text": {"valign": "middle", "paragraphs": [{"runs": [{"text": name, "size": 40}]}]},
            }),
        )
    };
    assert_eq!(SHAPES.len(), 21);
    let ops: Vec<Op> = SHAPES.iter().map(|s| shape(s)).collect();
    let out = apply(&body, &ops).expect("apply");
    let d = parsed(&out);
    let got: std::collections::HashSet<&str> = d
        .slides
        .iter()
        .flat_map(|s| s.elements.iter())
        .map(|e| e.shape.as_str())
        .collect();
    for s in SHAPES {
        assert!(got.contains(s), "{s}: lost after insert");
    }
    for bad in ["star", "Triangle", "rightarrow", "cloud", ""] {
        let e = err_text(apply(&body, &[shape(bad)]));
        assert!(e.contains("shape must be one of"), "{bad:?}: {e:?}");
    }
}

/// A one-slide deck whose single element (or background) is `el`.
fn styled(background: &str, el: &str) -> String {
    let mut d = new_deck("", "light");
    d.assets.insert(
        "a_pic".to_owned(),
        Asset {
            mime: "image/png".to_owned(),
            w: 10,
            h: 10,
            alt: String::new(),
        },
    );
    let body = d.encode().expect("encode");
    let mut m: Value = serde_json::from_str(&body).expect("json");
    let mut s = json!({"id": "s_x", "layout": "blank", "elements": []});
    if !background.is_empty() {
        s["background"] = serde_json::from_str(background).expect("bg");
    }
    if !el.is_empty() {
        s["elements"] = json!([serde_json::from_str::<Value>(el).expect("el")]);
    }
    m["slides"] = json!([s]);
    serde_json::to_string(&m).expect("encode")
}

const FRAME: &str = r#""frame":{"x":0,"y":0,"w":100,"h":100}"#;

#[test]
fn style_fields_normalize() {
    let shape =
        |extra: &str| format!(r#"{{"id":"e_a","type":"shape","shape":"rect",{FRAME},{extra}}}"#);
    let cases: Vec<(&str, &str, String, &str)> = vec![
        (
            "v1 string fill stays a string",
            "",
            shape(r#""fill":"accent""#),
            r#""fill":"accent""#,
        ),
        (
            "gradient fill",
            "",
            shape(
                r##""fill":{"type":"linear","angle":45.004,"stops":["accent","#00ff00"]},"fillOpacity":0.5"##,
            ),
            r##""fill":{"type":"linear","angle":45,"stops":["accent","#00ff00"]},"fillOpacity":0.5"##,
        ),
        (
            "angle 360 is 0",
            "",
            shape(r#""fill":{"type":"linear","angle":360,"stops":["accent","muted"]}"#),
            r#""angle":0,"#,
        ),
        (
            "opaque is left out",
            "",
            shape(
                r#""fill":"accent","fillOpacity":1,"stroke":"text","strokeWidth":4,"strokeOpacity":1,"dash":"solid""#,
            ),
            r#""fill":"accent","stroke":"text","strokeWidth":4}"#,
        ),
        (
            "transparent is kept",
            "",
            format!(
                r#"{{"id":"e_a","type":"shape","shape":"ellipse",{FRAME},"fill":"accent","fillOpacity":0}}"#
            ),
            r#""fillOpacity":0"#,
        ),
        (
            "dashed line",
            "",
            format!(
                r#"{{"id":"e_a","type":"line",{FRAME},"stroke":"text","strokeWidth":4,"strokeOpacity":0.25,"dash":"dashDot"}}"#
            ),
            r#""strokeOpacity":0.25,"dash":"dashDot""#,
        ),
        (
            "image opacity",
            "",
            format!(r#"{{"id":"e_a","type":"image",{FRAME},"asset":"a_pic","opacity":0.4}}"#),
            r#""opacity":0.4"#,
        ),
        (
            "gradient background",
            r#"{"color":{"type":"linear","angle":90,"stops":["background","surface"]}}"#,
            String::new(),
            r#""background":{"color":{"type":"linear","angle":90,"stops":["background","surface"]}}"#,
        ),
        (
            "v1 colour background",
            r#"{"color":"surface"}"#,
            String::new(),
            r#""background":{"color":"surface"}"#,
        ),
    ];
    for (name, bg, el, want) in cases {
        let out = normalize(&styled(bg, &el)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(out.contains(want), "{name}: want {want} in {out}");
        assert_eq!(norm(&out), out, "{name}: not idempotent");
    }
}

#[test]
fn style_fields_refused() {
    let shape =
        |extra: &str| format!(r#"{{"id":"e_a","type":"shape","shape":"rect",{FRAME},{extra}}}"#);
    let cases: Vec<(&str, &str, String)> = vec![
        ("opacity above 1", "", shape(r#""fillOpacity":1.5"#)),
        ("negative opacity", "", shape(r#""strokeOpacity":-0.1"#)),
        ("unknown dash", "", shape(r#""dash":"wavy""#)),
        (
            "radial gradient",
            "",
            shape(r#""fill":{"type":"radial","angle":0,"stops":["accent","muted"]}"#),
        ),
        (
            "three stops",
            "",
            shape(r#""fill":{"type":"linear","angle":0,"stops":["accent","muted","text"]}"#),
        ),
        (
            "one stop",
            "",
            shape(r#""fill":{"type":"linear","angle":0,"stops":["accent"]}"#),
        ),
        (
            "bad stop colour",
            "",
            shape(r#""fill":{"type":"linear","angle":0,"stops":["accent","blue"]}"#),
        ),
        (
            "angle out of range",
            "",
            shape(r#""fill":{"type":"linear","angle":400,"stops":["accent","muted"]}"#),
        ),
        (
            "unknown gradient field",
            "",
            shape(r#""fill":{"type":"linear","angle":0,"stops":["accent","muted"],"spread":1}"#),
        ),
        ("fill is a number", "", shape(r#""fill":3"#)),
        ("opacity on a shape", "", shape(r#""opacity":0.5"#)),
        (
            "fillOpacity on a line",
            "",
            format!(
                r#"{{"id":"e_a","type":"line",{FRAME},"stroke":"text","strokeWidth":4,"fillOpacity":0.5}}"#
            ),
        ),
        (
            "dash on an image",
            "",
            format!(r#"{{"id":"e_a","type":"image",{FRAME},"asset":"a_pic","dash":"dot"}}"#),
        ),
        (
            "opacity on text",
            "",
            format!(
                r#"{{"id":"e_a","type":"text",{FRAME},"paragraphs":[{{"runs":[{{"text":"x","size":40}}]}}],"fillOpacity":0.5}}"#
            ),
        ),
        (
            "bad background stop",
            r##"{"color":{"type":"linear","angle":0,"stops":["#12345","muted"]}}"##,
            String::new(),
        ),
    ];
    for (name, bg, el) in cases {
        assert!(normalize(&styled(bg, &el)).is_err(), "{name}: accepted");
    }
}

// ---- group_test.go ----

fn group_slide(d: &Deck) -> &Slide {
    let i = d
        .slide_index("s_group")
        .expect("no group slide in the fixture");
    &d.slides[i]
}

#[test]
fn group_frame_is_children_box() {
    // A stale group frame is replaced by the children's box.
    let mut d = parsed(&fixture());
    let i = d.slide_index("s_group").expect("slide");
    d.slides[i].elements[1].frame = Frame {
        w: 1.0,
        h: 1.0,
        ..Frame::default()
    };
    let body = d.encode().expect("encode");
    let out = norm(&body);
    let d = parsed(&out);
    let g = &group_slide(&d).elements[1];
    assert_eq!(g.kind, "group");
    assert_eq!(g.frame, Frame::new(120.0, 300.0, 760.0, 240.0));
    assert_eq!(g.elements.len(), 2);
    // Lines with a negative height count from both ends.
    let b = bounds(&[
        Element {
            frame: Frame::new(10.0, 100.0, 50.0, -80.0),
            ..Element::default()
        },
        Element {
            frame: Frame::new(0.0, 50.0, 5.0, 5.0),
            ..Element::default()
        },
    ]);
    assert_eq!(b, Frame::new(0.0, 20.0, 60.0, 80.0));
}

#[test]
fn group_rules() {
    let good = fixture();
    let line2 = r#"[{"id":"e_n1","type":"line","frame":{"x":0,"y":0,"w":10,"h":0},"stroke":"text","strokeWidth":2},{"id":"e_n2","type":"line","frame":{"x":0,"y":0,"w":10,"h":0},"stroke":"text","strokeWidth":2}]"#;
    let cases: Vec<(&str, &str, String)> = vec![
        (
            "one child",
            r#"{"fill":"accent","frame":{"h":240,"w":240,"x":120,"y":300},"id":"e_gp2","shape":"ellipse","type":"shape"},"#,
            String::new(),
        ),
        (
            "nested group",
            r#""id":"e_gp2","shape":"ellipse","type":"shape""#,
            format!(r#""id":"e_gp2","type":"group","elements":{line2}"#),
        ),
        (
            "child id reused at top level",
            r#""id":"e_gp3""#,
            r#""id":"e_gp0""#.into(),
        ),
        (
            "child id reused in another group",
            r#""id":"e_gp5""#,
            r#""id":"e_gp2""#.into(),
        ),
        (
            "group id reused by a child",
            r#""id":"e_gp2""#,
            r#""id":"e_gp1""#.into(),
        ),
        (
            "rotated group",
            r#""id":"e_gp1","#,
            r#""id":"e_gp1","rotation":10,"#.into(),
        ),
        (
            "styled group",
            r#""id":"e_gp1","#,
            r#""id":"e_gp1","fill":"accent","#.into(),
        ),
        (
            "placeholder child",
            r#""id":"e_gp3","#,
            r#""id":"e_gp3","placeholder":"body","#.into(),
        ),
        (
            "bad child",
            r#""id":"e_gp2","shape":"ellipse""#,
            r#""id":"e_gp2","shape":"star""#.into(),
        ),
        (
            "elements on a shape",
            r#""id":"e_gp8","#,
            r#""id":"e_gp8","elements":[{"id":"e_n1","type":"line","frame":{"x":0,"y":0,"w":10,"h":0},"stroke":"text","strokeWidth":2}],"#.to_owned(),
        ),
    ];
    for (name, from, to) in cases {
        let bad = good.replacen(from, &to, 1);
        assert_ne!(bad, good, "{name}: mutation didn't apply");
        assert!(normalize(&bad).is_err(), "{name}: accepted");
    }
}

fn line_el() -> Element {
    Element {
        id: new_id("e"),
        kind: "line".into(),
        frame: Frame {
            w: 10.0,
            ..Frame::default()
        },
        stroke: "text".into(),
        stroke_width: 2.0,
        ..Element::default()
    }
}

#[test]
fn group_children_count_toward_max_elements() {
    let mut d = parsed(&fixture());
    let i = d.slide_index("s_group").expect("slide");
    // 4 top-level elements, 5 in groups: 9. Fill up to MAX_ELEMENTS, then one more.
    while count_elements(&d.slides[i].elements) < MAX_ELEMENTS {
        d.slides[i].elements.push(line_el());
    }
    assert_eq!(d.slides[i].elements.len(), MAX_ELEMENTS - 5);
    d.validate().expect("at the limit");
    d.slides[i].elements.push(line_el());
    let e = err_text(d.validate());
    assert!(
        e.contains("counting those in groups"),
        "over the limit: {e:?}"
    );
}

#[test]
fn group_ops() {
    let body = norm(&fixture());
    let line = |y: i64| json!({"type": "line", "frame": {"x": 0, "y": y, "w": 100, "h": 0}, "stroke": "text", "strokeWidth": 2});
    let out = apply(
        &body,
        &[
            // A child is found by id wherever it is.
            mk(
                "set_element",
                "e_gp3",
                "",
                "",
                json!({"paragraphs": [{"runs": [{"text": "Renamed", "size": 56}]}]}),
            ),
            // Inserting after a child puts the new element in that group.
            mk(
                "insert_element",
                "",
                "e_gp5",
                "s_group",
                json!({"id": "e_gp9", "type": "line", "frame": {"x": 1000, "y": 900, "w": 900, "h": 0}, "stroke": "text", "strokeWidth": 2}),
            ),
            // Setting a group's frame scales its children.
            mk(
                "set_element",
                "e_gp1",
                "",
                "",
                json!({"frame": {"x": 120, "y": 300, "w": 380, "h": 120}}),
            ),
            // A new group from scratch, children's ids assigned.
            mk(
                "insert_element",
                "",
                "",
                "s_shapes",
                json!({"type": "group", "elements": [line(0), line(50)]}),
            ),
            // A style on a group styles its shapes and lines.
            mk("set_element", "e_gp4", "", "", json!({"style": "emphasis"})),
        ],
    )
    .expect("apply");
    let d = parsed(&out);
    let s = group_slide(&d);
    let g1 = &s.elements[1];
    assert_eq!(g1.elements[1].paragraphs[0].runs[0].text, "Renamed");
    assert_eq!(g1.frame, Frame::new(120.0, 300.0, 380.0, 120.0));
    assert_eq!(g1.elements[0].frame, Frame::new(120.0, 300.0, 120.0, 120.0));
    assert_eq!(g1.elements[1].frame, Frame::new(260.0, 330.0, 240.0, 60.0));
    let g4 = &s.elements[2];
    assert_eq!(g4.elements.len(), 4);
    assert_eq!(g4.elements[1].id, "e_gp9");
    assert_eq!(g4.frame.w, 900.0);
    assert_eq!(g4.frame.h, 600.0);
    assert_eq!(
        g4.elements[0].fill.as_ref().map(|f| f.color.as_str()),
        Some("heading")
    );
    assert_eq!(g4.elements[2].stroke, "heading");
    let shapes = &d.slides[d.slide_index("s_shapes").expect("slide")].elements;
    let n = shapes.last().expect("element");
    assert_eq!(n.kind, "group");
    assert_eq!(n.frame, Frame::new(0.0, 0.0, 100.0, 50.0));
    assert!(n.elements[1].id.starts_with("e_") && !n.elements[1].id.is_empty());

    // Removing a group's child; a group left with one element dissolves into it.
    let out = apply(
        &out,
        &[
            mk("remove_element", "e_gp9", "", "", json!({})),
            mk("remove_element", "e_gp2", "", "", json!({})),
        ],
    )
    .expect("apply");
    let d = parsed(&out);
    let s = group_slide(&d);
    assert_eq!(s.elements[1].id, "e_gp3");
    assert_eq!(s.elements[1].kind, "text");
    assert_eq!(s.elements[2].elements.len(), 3);
    // A group can't be rotated or have its type changed.
    for v in [json!({"rotation": 15}), json!({"type": "shape"})] {
        assert!(
            apply(&out, &[mk("set_element", "e_gp4", "", "", v.clone())]).is_err(),
            "{v}: accepted"
        );
    }
}

#[test]
fn insert_slide_with_group_assigns_child_ids() {
    let body = norm(&fixture());
    let line = |y: i64| json!({"type": "line", "frame": {"x": 0, "y": y, "w": 100, "h": 0}, "stroke": "text", "strokeWidth": 2});
    let out = apply(
        &body,
        &[mk(
            "insert_slide",
            "",
            "",
            "",
            json!({"id": "s_new", "layout": "blank", "elements": [{"type": "group", "elements": [line(0), line(50)]}]}),
        )],
    )
    .expect("apply");
    let d = parsed(&out);
    let s = d
        .slides
        .iter()
        .find(|s| s.id == "s_new")
        .expect("slide not inserted");
    let g = &s.elements[0];
    assert!(g.is_group());
    assert!(!g.elements[0].id.is_empty() && !g.elements[1].id.is_empty());
    assert_ne!(g.elements[0].id, g.elements[1].id);
}

// ---- styles_test.go ----

#[test]
fn apply_style_maps_presets_to_properties() {
    // (id, fill, stroke, text, dash, width)
    let cases: [(&str, &str, &str, &str, &str, f64); 6] = [
        ("filled-accent", "accent", "", "background", "", 0.0),
        ("filled-accent2", "accent2", "", "background", "", 0.0),
        ("outline-accent", "", "accent", "accent", "", 6.0),
        ("subtle", "surface", "muted", "text", "", 3.0),
        ("emphasis", "heading", "", "background", "", 0.0),
        ("ghost", "", "muted", "muted", "dash", 3.0),
    ];
    assert_eq!(cases.len(), STYLE_IDS.len());
    assert_eq!(STYLES.len(), STYLE_IDS.len());
    for (id, fill, stroke, text, dash, width) in cases {
        let mut e = Element {
            kind: "shape".into(),
            fill: Some(Paint {
                color: String::new(),
                gradient: Some(Gradient {
                    kind: "linear".into(),
                    angle: 0.0,
                    stops: vec!["accent".into(), "muted".into()],
                }),
            }),
            fill_opacity: Some(0.5),
            stroke_opacity: Some(0.5),
            dash: "dot".into(),
            stroke: "#654321".into(),
            stroke_width: 9.0,
            text: Some(TextBox {
                paragraphs: vec![Paragraph {
                    runs: vec![
                        Run {
                            text: "a".into(),
                            color: "#FFFFFF".into(),
                            ..Run::default()
                        },
                        Run {
                            text: "b".into(),
                            ..Run::default()
                        },
                    ],
                    ..Paragraph::default()
                }],
                valign: String::new(),
            }),
            ..Element::default()
        };
        apply_style(&mut e, id).expect("style");
        let got_fill = e.fill.as_ref().map(|f| f.color.clone()).unwrap_or_default();
        assert!(
            got_fill == fill
                && e.fill.as_ref().is_none_or(|f| f.gradient.is_none())
                && e.stroke == stroke
                && e.stroke_width == width
                && e.dash == dash
                && e.fill_opacity.is_none()
                && e.stroke_opacity.is_none(),
            "{id}: {e:?}"
        );
        for r in &e.text.as_ref().expect("text").paragraphs[0].runs {
            assert_eq!(r.color, text, "{id}: run colour");
        }
        let mut l = Element {
            kind: "line".into(),
            stroke: "#000000".into(),
            stroke_width: 1.0,
            dash: "dot".into(),
            stroke_opacity: Some(0.5),
            ..Element::default()
        };
        apply_style(&mut l, id).expect("line style");
        let s = style_named(id).expect("style");
        assert!(
            l.stroke == s.line_stroke
                && l.stroke_width > 0.0
                && l.dash == dash
                && l.stroke_opacity.is_none(),
            "{id} on a line: {l:?}"
        );
    }
    // Only theme names, so styled elements follow the theme.
    for (id, s) in STYLES {
        for c in [s.fill, s.stroke, s.text, s.line_stroke] {
            assert!(
                c.is_empty() || is_in(c, THEME_COLORS),
                "{id} uses {c:?}, not a theme colour"
            );
        }
    }
    let shape = || Element {
        kind: "shape".into(),
        ..Element::default()
    };
    assert!(
        apply_style(&mut shape(), "neon").is_err(),
        "unknown style accepted"
    );
    let mut t = Element {
        kind: "text".into(),
        ..Element::default()
    };
    assert!(
        apply_style(&mut t, "subtle").is_err(),
        "style applied to a text box"
    );
}

#[test]
fn set_element_style_op() {
    let body = norm(&fixture());
    let out = apply(
        &body,
        &[
            mk(
                "set_element",
                "e_s1",
                "",
                "",
                json!({"style": "outline-accent"}),
            ),
            mk(
                "set_element",
                "e_s2",
                "",
                "",
                json!({"style": "ghost", "radius": 20}),
            ),
            mk("set_element", "e_s4", "", "", json!({"style": "emphasis"})),
        ],
    )
    .expect("apply");
    let mut d = parsed(&out);
    let get = |d: &mut Deck, id: &str| {
        let f = d.find_element(id).expect("element");
        d.slides[f.slide].elements[f.element].clone()
    };
    let s1 = get(&mut d, "e_s1");
    assert!(
        s1.fill.is_none() && s1.stroke == "accent" && s1.stroke_width == 6.0,
        "{s1:?}"
    );
    assert_eq!(s1.text.expect("text").paragraphs[0].runs[0].color, "accent");
    let s2 = get(&mut d, "e_s2");
    assert!(
        s2.stroke == "muted" && s2.fill.is_none() && s2.dash == "dash" && s2.radius == 20.0,
        "{s2:?}"
    );
    let s4 = get(&mut d, "e_s4");
    assert!(s4.stroke == "heading" && s4.stroke_width == 10.0, "{s4:?}");
    for v in [json!("neon"), json!(3)] {
        assert!(
            apply(
                &body,
                &[mk("set_element", "e_s1", "", "", json!({"style": v}))]
            )
            .is_err(),
            "style {v} accepted"
        );
    }
}

// ---- starters_test.go ----

fn text_box_paras(t: &Option<TextBox>) -> Vec<Paragraph> {
    t.as_ref().map(|t| t.paragraphs.clone()).unwrap_or_default()
}

/// Every starter fixture is listed, is a valid deck that survives a
/// canonical round trip unchanged, has 5–8 slides of real content using a mix
/// of layouts and shapes, and uses theme colour names only.
#[test]
fn starter_fixtures_validate() {
    assert!(STARTER_FILES.len() == STARTERS.len() && STARTERS.len() >= 5);
    for st in STARTERS {
        let raw = STARTER_FILES
            .iter()
            .find(|(k, _)| *k == st.key)
            .expect("fixture")
            .1;
        let canon = norm(raw);
        assert_eq!(
            norm(&canon),
            canon,
            "{}: not stable in canonical form",
            st.key
        );
        for key in ["color", "fill", "stroke", "highlight"] {
            assert!(
                !canon.contains(&format!(r##""{key}":"#"##)),
                "{}: uses a hex colour in {key}; use theme colour names so it follows the theme",
                st.key
            );
        }
        let d = parsed(&canon);
        let n = d.slides.len();
        assert!((5..=8).contains(&n), "{}: {n} slides, want 5–8", st.key);
        let mut layouts = std::collections::HashSet::new();
        let mut shapes = 0;
        for (i, s) in d.slides.iter().enumerate() {
            layouts.insert(s.layout.clone());
            let mut text = String::new();
            for e in &s.elements {
                if e.kind == "shape" {
                    shapes += 1;
                }
                assert_ne!(
                    e.placeholder,
                    "image",
                    "{} slide {}: an empty image slot; starters carry no images",
                    st.key,
                    i + 1
                );
                for p in e.paragraphs.iter().cloned().chain(text_box_paras(&e.text)) {
                    for r in &p.runs {
                        text.push_str(&r.text);
                    }
                }
            }
            assert!(
                !text.trim().is_empty(),
                "{} slide {}: no placeholder content",
                st.key,
                i + 1
            );
        }
        assert!(
            layouts.len() >= 4 && shapes > 0,
            "{}: {} layouts and {shapes} shapes; want a mix",
            st.key,
            layouts.len()
        );
    }
}

/// A starter is created valid in every built-in theme, with ids no other deck
/// from the same starter shares, and the title replaces the first title.
#[test]
fn from_starter_test() {
    for st in STARTERS {
        for theme in THEME_ORDER {
            let d = from_starter(st.key, theme_named(theme), "")
                .unwrap_or_else(|e| panic!("{} in {theme}: {e}", st.key));
            assert_eq!(d.theme.name, theme_preset(theme).expect("theme").name);
        }
        let fixture = starter_deck(st.key).expect("fixture");
        let a = from_starter(st.key, theme_named("dark"), "Our own title").expect("a");
        let b = from_starter(st.key, theme_named("dark"), "").expect("b");
        let mut old = std::collections::HashSet::new();
        for d in [&fixture, &b] {
            for s in &d.slides {
                old.insert(s.id.clone());
                for e in &s.elements {
                    old.insert(e.id.clone());
                }
            }
        }
        for s in &a.slides {
            assert!(!old.contains(&s.id), "{}: slide id {} reused", st.key, s.id);
            for e in &s.elements {
                assert!(
                    !old.contains(&e.id),
                    "{}: element id {} reused",
                    st.key,
                    e.id
                );
            }
        }
        assert_eq!(
            a.slides[0].elements[0].paragraphs[0].runs[0].text,
            "Our own title"
        );
        assert_eq!(
            b.slides[0].elements[0].paragraphs[0].runs[0].text,
            fixture.slides[0].elements[0].paragraphs[0].runs[0].text
        );
    }
    assert!(from_starter("nope", theme_named(""), "").is_err());
}

/// New decks use the public research starter; the retired personal preset
/// must no longer be offered or accepted for creation.
#[test]
fn research_replaces_session_recap() {
    assert!(
        starter_named("dnd-recap").is_none(),
        "retired session recap is still offered"
    );
    assert!(from_starter("dnd-recap", theme_named("light"), "").is_err());
    let st = starter_named("research-findings").expect("research starter");
    assert_eq!(st.name, "Research findings");
    let d = from_starter(st.key, theme_named("light"), "").expect("deck");
    assert_eq!(
        d.slides[0].elements[0].paragraphs[0].runs[0].text,
        "Research findings"
    );
}

// ---- themes_test.go ----

/// Every built-in theme's text, heading and muted colours meet WCAG AA
/// (4.5:1) on both its background and its surface.
#[test]
fn built_in_themes_meet_aa_contrast() {
    assert!(THEMES.len() >= 10 && THEME_ORDER.len() == THEMES.len());
    for key in THEME_ORDER {
        let th =
            theme_preset(key).unwrap_or_else(|| panic!("ThemeOrder names unknown theme {key:?}"));
        let t = th.to_theme();
        assert_eq!(t.colors.len(), THEME_COLORS.len(), "{key}");
        assert!(
            is_in(&t.fonts["heading"], SLOTS) && is_in(&t.fonts["body"], SLOTS),
            "{key}"
        );
        for fg in ["text", "heading", "muted"] {
            for bg in ["background", "surface"] {
                let r = contrast(&t.colors[fg], &t.colors[bg]);
                assert!(r >= 4.5, "{key}: {fg} on {bg} is {r:.2}:1, below 4.5:1");
            }
        }
    }
}

#[test]
fn contrast_ratios() {
    let r = contrast("#000000", "#FFFFFF");
    assert!((20.99..=21.01).contains(&r), "black on white = {r}");
    let r = contrast("#777777", "#FFFFFF");
    assert!((4.47..=4.49).contains(&r), "#777 on white = {r}");
}

#[test]
fn built_in_themes_validate_and_ids() {
    for t in THEMES {
        let mut th = t.to_theme();
        th.validate().unwrap_or_else(|e| panic!("{}: {e}", t.key));
    }
    assert!(asset_id_ok("a_landscape") && !asset_id_ok("a_") && !asset_id_ok("x_1"));
    assert!(saved_theme("x", br#"{"heading":"sans","body":"serif"}"#, b"{}").is_err());
}
