use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::edit_export::*;
use super::layout::{DesignLayoutEngine, DrawOp};
use super::metrics;
use super::router::{Box2D, Pt2D, connector_path};
use super::schema::*;
use super::*;

fn sample_doc(children: Vec<DesignNode>) -> DesignDocument {
    DesignDocument {
        schema: 1,
        mode: DesignMode::Dark,
        tokens_ref: None,
        token_sets: BTreeMap::new(),
        assets: BTreeMap::new(),
        pages: vec![DesignPage {
            id: "p_1".to_string(),
            name: "Page 1".to_string(),
            background: None,
            children,
        }],
        links: Vec::new(),
    }
}

#[test]
fn inter_metrics_embed_and_measure_deterministically() {
    let w400 = metrics::measure("Hello World", 400, false, 16.0);
    let w700 = metrics::measure("Hello World", 700, false, 16.0);
    assert!(w400 > 70.0 && w400 < 110.0, "w400={w400}");
    assert!(w700 >= w400, "w700={w700} < w400={w400}");
    let f400 = metrics::face(400, false);
    assert!(f400.asc > 0.9);
    assert!(f400.advances.len() > 100);
    // Fallback for unknown weight resolves to 400
    assert_eq!(metrics::face(999, true).asc, f400.asc);
}

#[test]
fn schema_helpers_and_canonical_round_trip() {
    assert_eq!(round2(1.234), 1.23);
    assert_eq!(round2(-0.0001), 0.0);
    assert!(!round2(-0.0001).is_sign_negative());
    assert_eq!(upper_hex("#aabbcc"), "#AABBCC");
    assert_eq!(upper_hex("#aabbcc80"), "#AABBCC80");
    assert_eq!(upper_hex("$text"), "$text");

    let id = new_id("n");
    assert!(id.starts_with("n_"));
    assert_eq!(id.len(), 12);

    let mut sticky = new_sticky(10.0, 20.0, "Note body", Some("Alice".to_string()));
    sticky.id = "n_sticky1".to_string();
    let doc = sample_doc(vec![sticky]);
    let json = encode_canonical(&doc).expect("encode");
    let decoded = parse_document(&json).expect("decode");
    assert_eq!(decoded, doc);
}

#[test]
fn auto_layout_positions_children_and_settle_writes_cached_boxes() {
    let mut c1 = DesignNode::empty("n_c1".to_string(), DesignNodeType::Shape);
    c1.w = 100.0;
    c1.h = 40.0;
    c1.fill = Some(DesignPaint::Color("#3B6FE0".to_string()));
    c1.shape = Some("rect".to_string());

    let mut c2 = DesignNode::empty("n_c2".to_string(), DesignNodeType::Shape);
    c2.w = 120.0;
    c2.h = 40.0;
    c2.fill = Some(DesignPaint::Color("#4CB782".to_string()));
    c2.shape = Some("rect".to_string());

    let mut frame = DesignNode::empty("n_frame1".to_string(), DesignNodeType::Frame);
    frame.name = Some("Card".to_string());
    frame.x = 10.0;
    frame.y = 20.0;
    frame.w = 200.0;
    frame.h = 200.0;
    frame.sizing = Some(DesignSizing {
        w: Some("hug".to_string()),
        h: Some("hug".to_string()),
    });
    frame.fill = Some(DesignPaint::Color("#FFFFFF".to_string()));
    frame.children = Some(vec![c1, c2]);
    frame.auto_layout = Some(DesignAutoLayout {
        direction: "vertical".to_string(),
        gap: Some(12.0),
        padding: Some(vec![16.0, 16.0, 16.0, 16.0]),
        align: None,
        justify: None,
    });

    let doc = sample_doc(vec![frame]);
    let settled = DesignLayoutEngine::settle(&doc);
    let f = &settled.pages[0].children[0];
    assert_eq!(f.w, 152.0); // 16 + 120 + 16
    assert_eq!(f.h, 124.0); // 16 + 40 + 12 + 40 + 16
    let kids = f.children.as_ref().unwrap();
    assert_eq!(kids[0].y, 16.0);
    assert_eq!(kids[1].y, 68.0); // 16 + 40 + 12

    let json = encode_canonical(&settled).expect("encode");
    let decoded = parse_document(&json).expect("decode");
    assert_eq!(decoded, settled);
}

#[test]
fn orthogonal_connector_router_avoids_obstacle_and_negative_dims() {
    let from = Box2D::new(0.0, 100.0, 100.0, 60.0);
    let to = Box2D::new(300.0, 100.0, 100.0, 60.0);
    let obstacle = Box2D::new(150.0, 80.0, 100.0, 100.0);
    let pts = connector_path(
        from,
        to,
        Some("right"),
        Some("left"),
        "box",
        "box",
        false,
        None,
        &[obstacle],
    );
    assert!(pts.len() >= 4);
    assert_eq!(pts.first(), Some(&Pt2D::new(100.0, 130.0)));
    assert_eq!(pts.last(), Some(&Pt2D::new(300.0, 130.0)));

    // Negative obstacle dimensions must not panic
    let neg_obs = Box2D::new(200.0, 180.0, -80.0, -90.0);
    let pts_neg = connector_path(
        from,
        to,
        Some("right"),
        Some("left"),
        "box",
        "box",
        false,
        None,
        &[neg_obs],
    );
    assert!(pts_neg.len() >= 2);
}

#[test]
fn render_bounds_covers_rotated_children() {
    let mut rotated = DesignNode::empty("n_rot".to_string(), DesignNodeType::Shape);
    rotated.x = 20.0;
    rotated.y = 50.0;
    rotated.w = 60.0;
    rotated.h = 10.0;
    rotated.rotation = Some(90.0);
    rotated.fill = Some(DesignPaint::Color("#00FF00".to_string()));
    rotated.shape = Some("rect".to_string());

    let doc = sample_doc(vec![rotated]);
    let mut eng = DesignLayoutEngine::new(&doc);
    let laid = eng.layout_page(&doc.pages[0]);
    let rot_node = laid.nodes.iter().find(|n| n.id == "n_rot").unwrap();
    assert!(rot_node.render_bounds.y <= 26.0);
    assert!(rot_node.render_bounds.y + rot_node.render_bounds.h >= 84.0);
}

#[test]
fn edit_group_ungroup_connect_and_plain_text() {
    let a = new_shape("rect", Box2D::new(10.0, 10.0, 40.0, 40.0));
    let b = new_shape("ellipse", Box2D::new(80.0, 30.0, 40.0, 40.0));
    let aid = a.id.clone();
    let bid = b.id.clone();
    let doc = sample_doc(vec![a, b]);

    let (grouped, gid) = group_nodes(&doc, &[aid.clone(), bid.clone()]).expect("group");
    assert_eq!(grouped.pages[0].children.len(), 1);
    assert_eq!(grouped.pages[0].children[0].id, gid);
    assert_eq!(grouped.pages[0].children[0].w, 110.0);

    let (ungrouped, freed) = ungroup_nodes(&grouped, &[gid]);
    assert_eq!(freed, vec![aid.clone(), bid.clone()]);
    assert_eq!(ungrouped.pages[0].children.len(), 2);

    let (connected, cid) = connect_nodes(&ungrouped, &aid, &bid).expect("connect");
    assert!(find_node(&connected, &cid).is_some());

    // Removing a node removes attached connector
    let mut rm = HashSet::new();
    rm.insert(aid);
    let after_rm = remove_nodes(&connected, &rm);
    assert!(find_node(&after_rm, &cid).is_none());

    let paras = with_plain_text(&[], "Hello\nWorld");
    assert_eq!(paras.len(), 2);
    assert_eq!(plain_text(&paras), "Hello\nWorld");
}

#[test]
fn three_way_merge_handles_disjoint_edits_and_conflicts() {
    let mut a = new_shape("rect", Box2D::new(0.0, 0.0, 50.0, 50.0));
    a.id = "n_a".to_string();
    let mut b = new_shape("rect", Box2D::new(60.0, 0.0, 50.0, 50.0));
    b.id = "n_b".to_string();
    let base = sample_doc(vec![a, b]);

    let mut mine = base.clone();
    mine.pages[0].children[0].x = 12.0;

    let mut theirs = base.clone();
    theirs.pages[0].children[1].y = 25.0;

    let merged = merge_designs(&base, &mine, &theirs).expect("disjoint merge");
    assert_eq!(merged.pages[0].children[0].x, 12.0);
    assert_eq!(merged.pages[0].children[1].y, 25.0);

    // Overlapping edit on same node returns None
    let mut conflict = base.clone();
    conflict.pages[0].children[0].x = 99.0;
    assert!(merge_designs(&base, &mine, &conflict).is_none());
}

#[test]
fn proposal_review_dependencies_cascade_and_classify() {
    let ops: Vec<Map<String, Value>> = vec![
        json!({"op": "add_node", "parent": "p_1", "node": {"id": "n_new1", "type": "text"}})
            .as_object()
            .unwrap()
            .clone(),
        json!({"op": "set_text", "id": "n_new1", "text": "Updated"})
            .as_object()
            .unwrap()
            .clone(),
    ];
    let deps = review_dependencies(&ops);
    assert_eq!(deps, vec![vec![], vec![0]]);

    let accepted = review_decide(&deps, &BTreeMap::new(), 1, "accepted", None);
    assert_eq!(accepted.get(&0).map(|d| d.state.as_str()), Some("accepted"));
    assert_eq!(accepted.get(&1).map(|d| d.state.as_str()), Some("accepted"));

    let rejected = review_decide(&deps, &accepted, 0, "rejected", Some("No thanks"));
    assert_eq!(rejected.get(&0).map(|d| d.state.as_str()), Some("rejected"));
    assert_eq!(
        rejected.get(&0).and_then(|d| d.reason.as_deref()),
        Some("No thanks")
    );
    assert_eq!(rejected.get(&1).map(|d| d.state.as_str()), Some("rejected"));

    let before = sample_doc(vec![]);
    let changes = review_classify(&before, &ops, Some(&deps));
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].kind, ReviewChangeKind::Added);
    assert_eq!(changes[1].kind, ReviewChangeKind::Changed);
}

#[test]
fn prototype_inspect_codegen_and_svg_export() {
    let f1 = new_frame(Box2D::new(0.0, 0.0, 320.0, 200.0), None, "Login Card");
    let f2 = new_frame(Box2D::new(400.0, 0.0, 320.0, 200.0), None, "Home");
    let f1_id = f1.id.clone();
    let doc = sample_doc(vec![f1.clone(), f2]);

    let (linked, _kid) = prototype_add_link(&doc, &f1_id).expect("add link");
    assert_eq!(prototype_hotspots_of(&linked, &f1_id).len(), 1);

    let mut eng = DesignLayoutEngine::new(&linked);
    let laid = eng.layout_page(&linked.pages[0]);

    let css = generate_inspect_code(&linked, &f1, *laid.boxes.get(&f1_id).unwrap(), "css");
    assert!(css.contains(".login-card"));
    assert!(css.contains("width: 320px;"));

    let tw = generate_inspect_code(&linked, &f1, *laid.boxes.get(&f1_id).unwrap(), "tailwind");
    assert!(tw.contains("w-[320px]"));

    let react = generate_inspect_code(&linked, &f1, *laid.boxes.get(&f1_id).unwrap(), "react");
    assert!(react.contains("export function LoginCard()"));

    let svg = export_svg(laid.box_, &laid.all_ops(), Some("#0C0C10"));
    assert!(svg.contains("<svg"));
    assert!(svg.contains("<rect"));
}

#[test]
fn uniffi_entry_points_round_trip() {
    let frame = new_frame(Box2D::new(0.0, 0.0, 200.0, 120.0), None, "Box");
    let doc = sample_doc(vec![frame]);
    let json = encode_canonical(&doc).unwrap();
    let page_json = serde_json::to_string(&doc.pages[0]).unwrap();

    let laid = ds_layout_page(json.clone(), page_json).expect("ds_layout_page");
    assert_eq!(laid.nodes.len(), 1);
    assert_eq!(laid.nodes[0].box_rect.w, 200.0);

    let settled = ds_settle_document(json).expect("ds_settle_document");
    assert!(settled.contains("\"Box\""));

    let svg = ds_export_svg(
        laid.box_rect,
        laid.nodes[0].ops.clone(),
        Some("#0C0C10".to_string()),
    );
    assert!(svg.contains("<svg"));
    assert!(matches!(laid.nodes[0].ops[0], DsDrawOp::Rect { .. }));
    assert!(ds_op_bounds(laid.nodes[0].ops[0].clone()).is_some());
    assert!(ds_measure_text("Hello".to_string(), 400, false, 16.0) > 30.0);
    let _ = HashMap::<String, DsBox>::new();
    let _ = DrawOp::Unclip;
}
