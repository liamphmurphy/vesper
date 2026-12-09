//! Port of `server/internal/design`: Designs body schema, validation,
//! normalisation, patch ops, net diff, prototype flows, components/tokens,
//! starters, and persona-facing views.

pub mod diff;
pub mod flows;
pub mod library;
pub mod ops;
pub mod schema;
pub mod starters;
pub mod view;

pub use diff::{NoNetDiff, diff};
pub use flows::{FlowFrame, FlowLink, Flows, flows_of};
pub use library::{Component, TOKENS_SOURCE, Tokens, components, tokens_hash, tokens_of};
pub use ops::{
    MAX_WHY, Op, apply, apply_each, check_op, creates, decode_ops, deps, frame_links, mint_ids,
    new_id, op_names, remint, summary, touches,
};
pub use schema::{
    Doc, MAX_ASSETS, MAX_BODY, MAX_DEPTH, MAX_LINKS, MAX_NODES, MAX_PAGES, MAX_TEXT_CHARS,
    MAX_TOKEN_SETS, MAX_TOKENS, NODE_TYPES, SCHEMA, SHAPE_PRESETS, encode, finish, is_container,
    normalize, parse, validate, walk,
};
pub use starters::{STARTERS, starter};
pub use view::{
    Box, MAX_READ_NODES, NodeSummary, OutlineNode, OutlinePage, Read, TokenValue, describe,
    has_node, has_page, label, node_of, outline, read_nodes,
};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::{Value, json};

    use super::*;

    fn op_from(v: Value) -> Op {
        v.as_object().expect("op object").clone()
    }

    #[test]
    fn starters_all_normalize_and_validate() {
        for &name in STARTERS {
            let body = starter(name).expect(name);
            let norm = normalize(&body).expect(name);
            assert_eq!(body, norm, "starter {name} should be canonical");
            let (pages, _frames) = summary(&body);
            assert_eq!(pages, 1, "starter {name}");
        }
        assert!(starter("unknown").is_err());
    }

    #[test]
    fn normalize_rounds_numbers_uppercases_hex_and_drops_defaults() {
        let raw = r##"{
            "schema": 1,
            "mode": "dark",
            "token_sets": {},
            "assets": {},
            "links": [],
            "pages": [{
                "id": "p_1",
                "name": "Page 1",
                "background": "#aabbcc",
                "children": [{
                    "id": "n_1",
                    "type": "text",
                    "x": 10.126,
                    "y": -0.001,
                    "w": 200,
                    "h": 40,
                    "rotation": 0,
                    "opacity": 1,
                    "visible": true,
                    "locked": false,
                    "absolute": false,
                    "paragraphs": [{
                        "level": 0,
                        "spaceBefore": 0,
                        "lineSpacing": 1,
                        "runs": [{"text": "Hi", "size": 16, "bold": true, "italic": false, "color": "#ff00aa"}]
                    }]
                }]
            }]
        }"##;
        let out = normalize(raw).expect("normalize");
        let d = parse(&out).expect("parse");
        let p = &d["pages"][0];
        assert_eq!(p["background"], "#AABBCC");
        let n = &p["children"][0];
        assert_eq!(n["x"], 10.13);
        assert_eq!(n["y"], 0);
        assert!(n.get("rotation").is_none());
        assert!(n.get("opacity").is_none());
        assert!(n.get("visible").is_none());
        let run = &n["paragraphs"][0]["runs"][0];
        assert!(run.get("bold").is_none());
        assert_eq!(run["weight"], 700);
        assert_eq!(run["color"], "#FF00AA");
    }

    #[test]
    fn ops_apply_lifecycle_components_links_and_diff() {
        let base = starter("blank").expect("blank");
        let d0 = parse(&base).expect("parse");
        let page_id = d0["pages"][0]["id"].as_str().expect("page id").to_owned();

        let ops = vec![
            op_from(json!({
                "op": "add_node",
                "parent": page_id,
                "node": {
                    "id": "n_frame1",
                    "type": "frame",
                    "name": "Card",
                    "x": 10, "y": 20, "w": 300, "h": 200,
                    "fill": "#ffffff",
                    "children": [{
                        "id": "n_txt1",
                        "type": "text",
                        "x": 12, "y": 12, "w": 200, "h": 24,
                        "paragraphs": [{"runs": [{"text": "Hello", "size": 16}]}]
                    }]
                },
                "why": "add card"
            })),
            op_from(json!({
                "op": "set_text",
                "id": "n_txt1",
                "text": "Updated\nSecond line",
                "why": "update copy"
            })),
            op_from(json!({
                "op": "link_ticket",
                "node": "n_frame1",
                "ticket": "VES-42",
                "why": "track ticket"
            })),
        ];

        assert_eq!(deps(&ops), vec![vec![], vec![0], vec![0]]);
        assert_eq!(touches(&ops), vec!["n_frame1", "n_txt1"]);

        let next = apply(&base, &ops).expect("apply");
        assert!(has_node(&next, "n_frame1"));
        assert!(has_page(&next, &page_id));
        assert_eq!(
            frame_links(&next).get("n_frame1"),
            Some(&vec!["VES-42".to_owned()])
        );

        let desc = describe(&next, "n_txt1").expect("describe");
        assert!(desc.found);
        assert_eq!(desc.r#box.expect("box").x, 22.0);

        // Net diff should collapse add + set_text + link_ticket into 1 add_node!
        let net = diff(&base, &next, Some(|_: &str| "net".to_owned())).expect("diff");
        assert_eq!(net.len(), 1);
        assert_eq!(net[0]["op"], "add_node");

        // Component + instance + detach
        let comp_ops = vec![
            op_from(json!({"op": "create_component", "id": "n_frame1", "name": "CardComp"})),
            op_from(json!({
                "op": "instantiate",
                "id": "n_inst1",
                "component": "n_frame1",
                "parent": page_id,
                "x": 400, "y": 20,
                "overrides": {"n_txt1": {"text": "Overridden"}}
            })),
        ];
        let with_comp = apply(&next, &comp_ops).expect("comp ops");
        let dc = parse(&with_comp).expect("parse");
        let comps = components(&dc);
        assert_eq!(comps.len(), 1);
        assert_eq!(comps[0].instances, vec!["n_inst1"]);

        let detached = apply(
            &with_comp,
            &[op_from(json!({"op": "detach", "id": "n_inst1"}))],
        )
        .expect("detach");
        let dn = node_of(&detached, "n_inst1").expect("detached frame");
        assert_eq!(dn["type"], "frame");
    }

    #[test]
    fn flows_and_views_and_remint() {
        let body = starter("mobile-flow").expect("mobile-flow");
        let d = parse(&body).expect("parse");
        let fl = flows_of(&d, "").expect("flows");
        assert_eq!(fl.frames.len(), 3);
        assert_eq!(fl.links.len(), 2);
        assert!(fl.mermaid.starts_with("flowchart LR"));

        let out = outline(&body, "", 2, &HashMap::new()).expect("outline");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].children.len(), 3);

        let pid = d["pages"][0]["id"].as_str().expect("pid");
        let read = read_nodes(&body, &[], pid).expect("read_nodes");
        assert_eq!(read.nodes.len(), 3);
        assert_eq!(read.links.len(), 2);

        let reminted = remint(&body).expect("remint");
        let dr = parse(&reminted).expect("parse remint");
        assert_ne!(dr["pages"][0]["id"], d["pages"][0]["id"]);
        assert!(!tokens_hash().is_empty());
        let toks = tokens_of(&d);
        assert!(toks.used.is_empty());
    }

    #[test]
    fn apply_each_skips_stale_op() {
        let base = starter("blank").expect("blank");
        let d0 = parse(&base).expect("parse");
        let pid = d0["pages"][0]["id"].as_str().expect("pid");
        let ops = vec![
            op_from(
                json!({"op": "add_sticky", "id": "n_s1", "page": pid, "x": 10, "y": 10, "text": "ok"}),
            ),
            op_from(json!({"op": "remove_node", "id": "n_missing"})),
        ];
        let (out, applied) = apply_each(&base, &ops).expect("apply_each");
        assert_eq!(applied, vec![true, false]);
        assert!(has_node(&out, "n_s1"));
    }
}
