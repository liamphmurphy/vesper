//! Tests of `workflow_images.rs`. The
//! engine and persona checks run in `workflow_tests.rs`.

use chrono::Utc;

use super::*;
use crate::runs::workflow_graph::{
    NODE_AGENT, NODE_CHAT, NODE_ENRICH, NODE_TRIGGER, WorkflowConfig, WorkflowEdge, WorkflowNode,
};

fn node(id: &str, typ: &str) -> WorkflowNode {
    WorkflowNode {
        id: id.to_owned(),
        typ: typ.to_owned(),
        title: id.to_owned(),
        ..WorkflowNode::default()
    }
}

fn graph() -> WorkflowGraph {
    // start -> gen -> (a, b) -> post
    let edge = |from: &str, to: &str| WorkflowEdge {
        from: from.into(),
        to: to.into(),
        ..Default::default()
    };
    WorkflowGraph {
        nodes: vec![
            node("start", NODE_TRIGGER),
            node("gen", NODE_AGENT),
            node("a", NODE_ENRICH),
            node("b", NODE_ENRICH),
            node("post", NODE_CHAT),
        ],
        edges: vec![
            edge("start", "gen"),
            edge("gen", "a"),
            edge("gen", "b"),
            edge("a", "post"),
            edge("b", "post"),
        ],
    }
}

fn step(node: &str, state: &str) -> LatestWorkflowStepsRow {
    LatestWorkflowStepsRow {
        id: Uuid::new_v4(),
        run_id: Uuid::nil(),
        node_id: node.to_owned(),
        attempt: 1,
        state: state.to_owned(),
        output: String::new(),
        agent_run_id: None,
        decision: String::new(),
        note: String::new(),
        created_at: Utc::now(),
        finished_at: None,
        image_calls: 0,
        check_result: String::new(),
        agent_run_state: String::new(),
        agent_run_outcome: String::new(),
    }
}

fn image(step: &LatestWorkflowStepsRow, name: &str) -> WorkflowImage {
    WorkflowImage {
        id: Uuid::new_v4(),
        step_id: step.id,
        run_id: Uuid::nil(),
        filename: name.to_owned(),
        content_type: "image/png".to_owned(),
        size_bytes: 1,
        blob_key: format!("k/{name}"),
        created_at: Utc::now(),
        node_id: step.node_id.clone(),
        attempt: step.attempt,
    }
}

#[test]
fn images_pass_through_steps_that_make_none() {
    let g = graph();
    let rows = vec![
        step("start", "done"),
        step("gen", "done"),
        step("a", "done"),
        step("b", "done"),
    ];
    let all = vec![image(&rows[1], "one.png"), image(&rows[1], "two.png")];
    let by = workflow_images_by_node(&g, &rows, &all);
    for n in ["gen", "a", "b"] {
        assert_eq!(by[n].len(), 2, "{n}");
    }
    assert!(!by.contains_key("start") || by["start"].is_empty());
    // The output node receives each image once, though two branches carry it.
    let got = workflow_input_images(&g, "post", &rows, &all);
    assert_eq!(
        got.iter().map(|i| i.filename.as_str()).collect::<Vec<_>>(),
        ["one.png", "two.png"]
    );
}

#[test]
fn a_stale_or_failed_node_carries_nothing() {
    let g = graph();
    let mut rows = vec![
        step("start", "done"),
        step("gen", "done"),
        step("a", "stale"),
        step("b", "failed"),
    ];
    let all = vec![image(&rows[1], "one.png")];
    let by = workflow_images_by_node(&g, &rows, &all);
    assert!(!by.contains_key("a") && !by.contains_key("b"));
    assert!(workflow_input_images(&g, "post", &rows, &all).is_empty());
    // A retry's newest attempt has its own images; an old attempt's don't leak.
    rows[1].attempt = 2;
    rows[1].id = Uuid::new_v4();
    let by = workflow_images_by_node(&g, &rows, &all);
    assert!(by["gen"].is_empty());
}

#[test]
fn an_input_is_capped() {
    let g = graph();
    let rows = vec![
        step("start", "done"),
        step("gen", "done"),
        step("a", "done"),
        step("b", "done"),
    ];
    let all: Vec<_> = (0..12)
        .map(|i| image(&rows[1], &format!("{i}.png")))
        .collect();
    assert_eq!(workflow_input_images(&g, "post", &rows, &all).len(), 8);
}

#[test]
fn image_links_to_local_files_are_dropped() {
    assert_eq!(
        strip_workflow_image_links("See ![map](/tmp/a.png) and ![ok](HTTPS://x.io/a.png) now"),
        "See  and ![ok](HTTPS://x.io/a.png) now"
    );
    assert_eq!(strip_workflow_image_links("  ![a](b.png)  "), "");
    assert_eq!(strip_workflow_image_links("plain"), "plain");
}

#[test]
fn image_titles_are_numbered_when_several() {
    assert_eq!(workflow_image_title("Map", 0, 1), "Map");
    assert_eq!(workflow_image_title("Map", 0, 3), "Map (1)");
    assert_eq!(workflow_image_title("Map", 2, 3), "Map (3)");
}

#[test]
fn instructions_name_the_limit() {
    assert!(workflow_image_instructions().contains("make at most 4,"));
    assert!(workflow_image_instructions().contains("outbox"));
    assert!(workflow_image_instructions_collected().contains("make at most 4;"));
    assert!(workflow_image_instructions_collected().contains("don't copy or move"));
    let _ = WorkflowConfig::default();
}

#[test]
fn auto_step_image_engine_inherits_persona_and_workspace_settings() {
    assert!(workflow_step_inherits_image_engine(""));
    assert!(workflow_step_inherits_image_engine("  "));
    assert!(workflow_step_inherits_image_engine("auto"));
    assert!(workflow_step_inherits_image_engine(" auto "));
    assert!(!workflow_step_inherits_image_engine("gemini"));
    assert!(!workflow_step_inherits_image_engine("codex"));
    assert!(!workflow_step_inherits_image_engine("antigravity"));
}
