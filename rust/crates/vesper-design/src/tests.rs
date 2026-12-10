use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;

use crate::inspect::{InspectTarget, inspect};
use crate::layout::{DesignLayoutEngine, DrawOp};
use crate::mermaid::{import_flowchart, parse_flowchart};
use crate::router::{Box2D, Pt2D, points_still_fit, segment_hits};
use crate::schema::{
    DesignDocument, DesignMode, DesignNode, DesignNodeType, DesignPage, parse_document,
};
use crate::svg::{SvgOptions, to_svg};
use crate::svgimport::import_svg;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
}

fn read_fixture(rel: &str) -> String {
    let p = repo_root().join(rel);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

fn acceptance_doc() -> DesignDocument {
    parse_document(&read_fixture("docs/design/fixtures/acceptance-design.json"))
        .expect("parse acceptance-design.json")
}

fn blank_doc(mode: DesignMode) -> DesignDocument {
    DesignDocument {
        schema: 1,
        mode,
        tokens_ref: None,
        token_sets: BTreeMap::new(),
        assets: BTreeMap::new(),
        pages: vec![DesignPage {
            id: "p_one".to_string(),
            name: "One".to_string(),
            background: None,
            children: Vec::new(),
        }],
        links: Vec::new(),
    }
}

fn with_node(mut d: DesignDocument, node: DesignNode) -> DesignDocument {
    d.pages[0].children.push(node);
    d
}

fn walk_nodes<'a>(n: &'a DesignNode, f: &mut impl FnMut(&'a DesignNode)) {
    f(n);
    if let Some(kids) = &n.children {
        for c in kids {
            walk_nodes(c, f);
        }
    }
}

fn boxes_overlap(a: Box2D, b: Box2D) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[test]
fn svg_frames_box_and_disables_kerning() {
    let ops = vec![
        DrawOp::Rect {
            x: 1.0,
            y: 2.0,
            w: 30.0,
            h: 20.0,
            r: 4.0,
            fill: Some(crate::schema::DesignResolvedPaint::Color(
                "#FF000080".to_string(),
            )),
            stroke: Some("#000000".to_string()),
            sw: 2.0,
            dash: vec![4.0, 3.0],
            opacity: 1.0,
            el: "a".to_string(),
        },
        DrawOp::Text {
            x: 5.0,
            y: 15.0,
            text: "A & <B>".to_string(),
            weight: 600,
            italic: true,
            size: 12.0,
            fill: "#111111".to_string(),
            opacity: 1.0,
            el: "t".to_string(),
        },
        DrawOp::Clip {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            r: 0.0,
        },
        DrawOp::Rotate {
            deg: 30.0,
            cx: 5.0,
            cy: 5.0,
        },
        DrawOp::Ellipse {
            x: 0.0,
            y: 0.0,
            w: 8.0,
            h: 4.0,
            fill: Some(crate::schema::DesignResolvedPaint::Gradient {
                angle: 90.0,
                start: "#000000".to_string(),
                end: "#FFFFFF".to_string(),
            }),
            stroke: None,
            sw: 0.0,
            dash: Vec::new(),
            opacity: 1.0,
            el: "e".to_string(),
        },
    ];
    let assets = HashMap::new();
    let svg = to_svg(
        &ops,
        &SvgOptions {
            box_: Box2D::new(0.0, 0.0, 40.0, 30.0),
            background: Some("#FFFFFF"),
            assets: &assets,
            scale: 2.0,
            css: None,
            uid: "",
        },
    );
    assert!(svg.contains(r#"viewBox="0 0 40 30" width="80" height="60""#));
    assert!(svg.contains("font-kerning:none"));
    assert!(svg.contains(r##"fill="#FF0000" fill-opacity="0.502""##));
    assert!(svg.contains(r#"stroke-dasharray="4 3""#));
    assert!(svg.contains(">A &amp; &lt;B&gt;</text>"));
    assert!(svg.contains(r#"font-style="italic""#));
    assert!(svg.contains("<linearGradient"));
    assert_eq!(svg.matches("<g ").count(), svg.matches("</g>").count());
    assert!(!svg.contains("<script"));
}

#[test]
fn svg_images_use_asset_uri_or_empty() {
    let op = DrawOp::Image {
        asset: "a_x".to_string(),
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: 10.0,
        r: 0.0,
        src: Box2D::new(0.0, 0.0, 10.0, 10.0),
        iw: 10,
        ih: 10,
        alt: r#"say "hi""#.to_string(),
        opacity: 1.0,
        el: "i".to_string(),
    };
    let mut assets = HashMap::new();
    assets.insert("a_x".to_string(), "data:image/png;base64,AAAA".to_string());
    let s1 = to_svg(
        std::slice::from_ref(&op),
        &SvgOptions {
            box_: Box2D::new(0.0, 0.0, 10.0, 10.0),
            background: None,
            assets: &assets,
            scale: 1.0,
            css: None,
            uid: "",
        },
    );
    assert!(s1.contains(r#"href="data:image/png;base64,AAAA""#));
    let empty = HashMap::new();
    let s2 = to_svg(
        &[op],
        &SvgOptions {
            box_: Box2D::new(0.0, 0.0, 10.0, 10.0),
            background: None,
            assets: &empty,
            scale: 1.0,
            css: None,
            uid: "",
        },
    );
    assert!(s2.contains(r#"href="""#));
}

#[test]
fn svg_acceptance_page_converts() {
    let d = acceptance_doc();
    let laid = DesignLayoutEngine::new(&d).layout_page(&d.pages[0]);
    let mut ops = Vec::new();
    for n in &laid.nodes {
        ops.extend(n.ops.iter().cloned());
    }
    ops.extend(laid.connectors.iter().cloned());
    let assets = HashMap::new();
    let svg = to_svg(
        &ops,
        &SvgOptions {
            box_: laid.box_,
            background: laid.background.as_deref(),
            assets: &assets,
            scale: 1.0,
            css: None,
            uid: "",
        },
    );
    assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
    assert!(svg.contains("<text"));
}

#[test]
fn inspect_acceptance_node_tailwind_css_react() {
    let d = acceptance_doc();
    let tw = inspect(&d, "n_pay", InspectTarget::Tailwind).expect("inspect tailwind");
    assert_eq!(tw.node.id, "n_pay");
    assert!(tw.code.contains("bg-panel"), "code={}", tw.code);
    assert!(tw.tokens.iter().any(|t| t.name == "bg-panel"));

    let css = inspect(&d, "n_pay", InspectTarget::Css).expect("inspect css");
    assert!(css.code.contains("var(--bg-panel)"), "css={}", css.code);

    let react = inspect(&d, "n_pay", InspectTarget::React).expect("inspect react");
    assert!(
        react.code.contains("export function "),
        "react={}",
        react.code
    );

    assert!(inspect(&d, "n_nope", InspectTarget::React).is_err());
    assert!(InspectTarget::parse("swift").is_err());
}

#[test]
fn mermaid_checkout_fixture_imports_cleanly() {
    let src = read_fixture("docs/design/fixtures/checkout.mmd");
    let mut seq = 0u64;
    let (section, warnings) = import_flowchart(
        &src,
        &blank_doc(DesignMode::Light),
        || {
            seq += 1;
            format!("n_t{seq}")
        },
        100.0,
        50.0,
        None,
    )
    .expect("import checkout.mmd");

    let d = with_node(blank_doc(DesignMode::Light), section.clone());
    let mut shapes = Vec::new();
    let mut sections = Vec::new();
    let mut connectors = Vec::new();
    walk_nodes(&section, &mut |n| match n.node_type {
        DesignNodeType::Shape => shapes.push(n),
        DesignNodeType::Connector => connectors.push(n),
        DesignNodeType::Section if n.id != section.id => sections.push(n),
        _ => {}
    });
    assert_eq!(shapes.len(), 11);
    assert_eq!(
        sections
            .iter()
            .map(|s| s.name.as_deref().unwrap_or(""))
            .collect::<Vec<_>>(),
        vec!["Payment"]
    );
    assert_eq!(
        sections[0]
            .children
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|c| c.node_type == DesignNodeType::Shape)
            .count(),
        4
    );
    assert_eq!(connectors.len(), 11);
    let mut labels: Vec<&str> = connectors
        .iter()
        .filter_map(|c| c.label.as_deref())
        .collect();
    labels.sort();
    assert_eq!(labels, vec!["Checkout", "no", "retry", "yes"]);
    assert_eq!(connectors.iter().filter(|c| c.dash.is_some()).count(), 2);
    assert_eq!(
        connectors
            .iter()
            .filter(|c| c.end_arrow.as_deref() == Some("none"))
            .count(),
        1
    );
    assert_eq!(
        shapes
            .iter()
            .find(|s| s.name.as_deref() == Some("Card OK?"))
            .and_then(|s| s.shape.as_deref()),
        Some("diamond")
    );
    assert_eq!(
        shapes
            .iter()
            .find(|s| s.name.as_deref() == Some("Done"))
            .and_then(|s| s.shape.as_deref()),
        Some("ellipse")
    );
    assert!(warnings.iter().any(|w| w.contains("classDef")));
    assert!(warnings.iter().any(|w| w.contains("cylinder")));
    assert!(warnings.iter().any(|w| w.contains("asymmetric")));

    let laid = DesignLayoutEngine::new(&d).layout_page(&d.pages[0]);
    let boxes: Vec<(&str, Box2D)> = shapes
        .iter()
        .map(|s| (s.id.as_str(), *laid.boxes.get(&s.id).expect("shape box")))
        .collect();
    for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            assert!(
                !boxes_overlap(boxes[i].1, boxes[j].1),
                "{} overlaps {}",
                boxes[i].0,
                boxes[j].0
            );
        }
    }
    assert!(laid.overflow.is_empty(), "overflow={:?}", laid.overflow);
    let sec = *laid.boxes.get(&section.id).expect("section box");
    for c in &connectors {
        let from_id = c.from.as_ref().expect("from").node.as_str();
        let to_id = c.to.as_ref().expect("to").node.as_str();
        let pts: Vec<Pt2D> = c
            .points
            .as_deref()
            .expect("connector points")
            .iter()
            .map(|p| Pt2D::new(sec.x + p[0], sec.y + p[1]))
            .collect();
        let others: Vec<Box2D> = boxes
            .iter()
            .filter(|(id, _)| *id != from_id && *id != to_id)
            .map(|(_, b)| *b)
            .collect();
        assert!(
            points_still_fit(
                &pts,
                *laid.boxes.get(from_id).expect("from box"),
                *laid.boxes.get(to_id).expect("to box"),
                &others,
                None,
                None
            ),
            "{from_id} -> {to_id} doesn't fit: {pts:?}"
        );
        for p in &pts {
            assert!(
                p.x >= sec.x && p.x <= sec.x + sec.w && p.y >= sec.y && p.y <= sec.y + sec.h,
                "point {p:?} outside section {sec:?}"
            );
        }
    }
    let drawn: Vec<&DrawOp> = laid.nodes[0]
        .ops
        .iter()
        .filter(|o| matches!(o, DrawOp::Polyline { .. }))
        .collect();
    assert_eq!(drawn.len(), 11);
    let card_ok_id = shapes
        .iter()
        .find(|s| s.name.as_deref() == Some("Card OK?"))
        .expect("Card OK?")
        .id
        .as_str();
    let into = connectors
        .iter()
        .find(|c| c.to.as_ref().map(|e| e.node.as_str()) == Some(card_ok_id))
        .expect("into Card OK?");
    let end = drawn
        .iter()
        .find_map(|o| match o {
            DrawOp::Polyline { points, el, .. } if el == &into.id => points.last().copied(),
            _ => None,
        })
        .expect("drawn polyline end");
    let db = *laid.boxes.get(card_ok_id).expect("diamond box");
    assert!(segment_hits(
        end,
        Pt2D::new(db.x + db.w / 2.0, db.y + db.h / 2.0),
        db
    ));
}

#[test]
fn mermaid_uses_design_tokens_and_rejects_bad_input() {
    let mut seq = 0u64;
    let (sec_tok, _) = import_flowchart(
        "flowchart TD\n a --> b",
        &acceptance_doc(),
        || {
            seq += 1;
            format!("n_tok{seq}")
        },
        0.0,
        0.0,
        None,
    )
    .expect("import with tokens");
    let shape = sec_tok
        .children
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find(|n| n.node_type == DesignNodeType::Shape)
        .expect("shape");
    assert_eq!(
        shape.fill,
        Some(crate::schema::DesignPaint::Color("$surface".to_string()))
    );

    let bad_cases = [
        (
            "sequenceDiagram\n  A->>B: hi",
            "only flowcharts can be imported",
        ),
        ("flowchart LR\n  A -->", "the edge has no target node"),
        (
            "flowchart LR\n  A[open --> B",
            "opens [ but never closes it with ]",
        ),
        ("flowchart LR\n  A ~~> B", "expected an edge"),
        (
            "flowchart LR\n  subgraph x\n  A --> B",
            "subgraph x has no 'end'",
        ),
        ("flowchart LR\n  end", "'end' without a subgraph"),
        ("", "the text is empty"),
        ("%% only a comment", "the text is empty"),
    ];
    for (src, needle) in bad_cases {
        let err = parse_flowchart(src).expect_err(src);
        assert!(
            err.to_string().contains(needle),
            "src={src:?}, got={err}, expected needle={needle:?}"
        );
    }
}

#[test]
fn svg_import_elements_warnings_and_errors() {
    let svg = r##"<?xml version="1.0"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100">
  <defs><linearGradient id="g"><stop offset="0"/></linearGradient></defs>
  <g transform="translate(10, 5)" fill="#3366cc">
    <rect x="0" y="0" width="80" height="40" rx="6" stroke="#000" stroke-width="2"/>
    <circle cx="120" cy="20" r="20" fill="rgb(255, 0, 0)" fill-opacity="0.5"/>
  </g>
  <path d="M10 60 h50 v20 q10 10 20 0 c5 -5 10 -5 15 0 a5 5 0 0 1 10 0 z" fill="none" stroke="#333"/>
  <line x1="0" y1="95" x2="200" y2="95" stroke="#999"/>
  <text x="100" y="80" font-size="14" font-weight="bold" fill="#111">Hello &amp; welcome</text>
  <g transform="rotate(45)"><rect width="10" height="10"/></g>
  <image href="x.png" width="10" height="10"/>
</svg>"##;
    let mut seq = 0u64;
    let (node, warnings) = import_svg(
        svg,
        || {
            seq += 1;
            format!("n_s{seq}")
        },
        0.0,
        0.0,
        None,
    )
    .expect("import svg");
    let kids = node.children.as_deref().expect("children");
    let kinds: Vec<&str> = kids
        .iter()
        .map(|n| {
            if n.node_type == DesignNodeType::Shape {
                n.shape.as_deref().unwrap_or("")
            } else {
                n.node_type.as_str()
            }
        })
        .collect();
    assert_eq!(kinds, vec!["roundRect", "ellipse", "path", "path", "text"]);
    assert_eq!(
        kids[0].fill,
        Some(crate::schema::DesignPaint::Color("#3366CC".to_string()))
    );
    assert_eq!(kids[0].stroke.as_deref(), Some("#000000"));
    assert_eq!(
        kids[1].fill,
        Some(crate::schema::DesignPaint::Color("#FF000080".to_string()))
    );
    let d = kids[2].d.as_deref().expect("path d");
    assert!(d.starts_with('M') && !d.contains('H') && !d.contains('V') && !d.contains('A'));
    let run = &kids[4].paragraphs.as_ref().expect("paras")[0].runs[0];
    assert_eq!(run.text, "Hello & welcome");
    assert_eq!(run.weight, Some(700));
    assert!(warnings.iter().any(|w| w.contains("<defs>")));
    assert!(warnings.iter().any(|w| w.contains("rotate")));
    assert!(warnings.iter().any(|w| w.contains("<image>")));
    assert!(warnings.iter().any(|w| w.contains("arcs")));

    assert!(import_svg("<svg><rect></svg>", || "n_1".to_string(), 0.0, 0.0, None).is_err());
    assert!(import_svg("<div/>", || "n_1".to_string(), 0.0, 0.0, None).is_err());
    assert!(
        import_svg(
            "<svg><image href='a.png'/></svg>",
            || "n_1".to_string(),
            0.0,
            0.0,
            None
        )
        .is_err()
    );
    for cmd in ["Z", "z"] {
        let src = format!(r#"<svg><path d="M0 0 L10 10 {cmd} 1"/></svg>"#);
        let err = import_svg(&src, || "n_1".to_string(), 0.0, 0.0, None).expect_err(cmd);
        assert!(err.to_string().contains("needs a command before a number"));
    }
    let (ok, _) = import_svg(
        r#"<svg><path d="M0 0 L10 10 Z M20 20 L30 30 z"/></svg>"#,
        || "n_1".to_string(),
        0.0,
        0.0,
        None,
    )
    .expect("two subpaths");
    assert_eq!(ok.children.as_deref().map(<[_]>::len), Some(1));
}

#[cfg(feature = "render")]
mod render_tests {
    use super::*;
    use crate::render::{
        ImportInput, RenderError, RenderInput, import_node, inspect_node, layout_boxes, render_png,
    };

    #[test]
    fn resvg_renders_node_and_pages_to_valid_png() {
        let body = read_fixture("docs/design/fixtures/acceptance-design.json");
        let r1 = render_png(
            &RenderInput {
                body: body.clone(),
                node: Some("n_pay".to_string()),
                page: None,
                scale: 1.0,
                assets: HashMap::new(),
            },
            None,
        )
        .expect("render n_pay 1x");
        assert_eq!(&r1.png[1..4], b"PNG");
        let png_w = u32::from_be_bytes([r1.png[16], r1.png[17], r1.png[18], r1.png[19]]);
        let png_h = u32::from_be_bytes([r1.png[20], r1.png[21], r1.png[22], r1.png[23]]);
        assert_eq!(png_w, r1.width);
        assert_eq!(png_h, r1.height);

        let r2 = render_png(
            &RenderInput {
                body: body.clone(),
                node: Some("n_pay".to_string()),
                page: None,
                scale: 2.0,
                assets: HashMap::new(),
            },
            None,
        )
        .expect("render n_pay 2x");
        assert_eq!(r2.width, r1.width * 2);

        let first = render_png(
            &RenderInput {
                body: body.clone(),
                node: None,
                page: None,
                scale: 1.0,
                assets: HashMap::new(),
            },
            None,
        )
        .expect("render default page");
        assert_eq!(&first.png[1..4], b"PNG");
    }

    #[test]
    fn render_rejects_bad_requests_and_oversized_edges() {
        let body = read_fixture("docs/design/fixtures/acceptance-design.json");
        let bad = [
            RenderInput {
                body: "not json".to_string(),
                node: None,
                page: None,
                scale: 1.0,
                assets: HashMap::new(),
            },
            RenderInput {
                body: body.clone(),
                node: Some("n_nope".to_string()),
                page: None,
                scale: 1.0,
                assets: HashMap::new(),
            },
            RenderInput {
                body: body.clone(),
                node: Some("n_pay".to_string()),
                page: Some("p_x".to_string()),
                scale: 1.0,
                assets: HashMap::new(),
            },
            RenderInput {
                body: body.clone(),
                node: None,
                page: None,
                scale: 0.5,
                assets: HashMap::new(),
            },
            RenderInput {
                body: body.clone(),
                node: None,
                page: None,
                scale: 4.0,
                assets: HashMap::new(),
            },
            RenderInput {
                body: body.clone(),
                node: None,
                page: None,
                scale: 1.0,
                assets: HashMap::from([(
                    "a_1".to_string(),
                    "http://example.com/x.png".to_string(),
                )]),
            },
        ];
        for req in bad {
            assert!(matches!(
                render_png(&req, None),
                Err(RenderError::BadRequest(_))
            ));
        }

        let big = r##"{"schema":1,"mode":"light","token_sets":{},"assets":{},"links":[],"pages":[{"id":"p_a","name":"A","children":[{"id":"n_big","type":"frame","name":"Big","x":0,"y":0,"w":1500,"h":100,"fill":"#FFFFFF","children":[]}]}]}"##;
        let over = render_png(
            &RenderInput {
                body: big.to_string(),
                node: None,
                page: None,
                scale: 3.0,
                assets: HashMap::new(),
            },
            None,
        )
        .expect_err("over 4096");
        assert!(over.to_string().contains("4096"));
        assert!(
            render_png(
                &RenderInput {
                    body: big.to_string(),
                    node: None,
                    page: None,
                    scale: 2.0,
                    assets: HashMap::new(),
                },
                None,
            )
            .is_ok()
        );
    }

    #[test]
    fn layout_boxes_inspect_and_import_node_work_end_to_end() {
        let body = read_fixture("docs/design/fixtures/acceptance-design.json");
        let pages = layout_boxes(&body, None).expect("layout_boxes");
        assert!(!pages.is_empty());
        assert!(!pages[0].boxes.keys().any(|k| k.contains('/')));
        assert!(layout_boxes(&body, Some("p_nope")).is_err());

        let insp = inspect_node(&body, "n_pay", "tailwind").expect("inspect_node");
        assert_eq!(insp["node"]["id"], "n_pay");
        assert!(inspect_node(&body, "n_pay", "swift").is_err());

        let checkout = read_fixture("docs/design/fixtures/checkout.mmd");
        let page_id = acceptance_doc().pages[0].id.clone();
        let imp = import_node(&ImportInput {
            body: body.clone(),
            page: page_id.clone(),
            x: Some(10.0),
            y: Some(20.0),
            mermaid: Some(checkout),
            svg: None,
        })
        .expect("import_node");
        assert_eq!(imp.node["type"], "section");
        assert_eq!(imp.node["x"], 10);
        assert_eq!(imp.node["y"], 20);
    }
}
